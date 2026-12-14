//! The audio engine: applies events, renders the voices, the network and the
//! outputs for each block.
use super::*;
use crate::Error;

/// The voice level's block and refresh period: the level is refreshed
/// once, then 16 blocks are skipped.
pub(crate) const LEVEL_BLOCK: u64 = 64;

pub(crate) const LEVEL_REFRESH: u64 = 17;

/// Frames by which the voices run ahead of the manager's key
/// dampers. None on one core, the only
/// deterministic mode and the one we match: there it renders bit for bit
/// the same run to run. With multicore on the voices run on worker threads
/// about 8 governor blocks ahead, the manager reads them mid-render, and
/// runs differ by −67 to −69 dB (SK-EX Warm, stress.mid).
pub(crate) const VOICE_LAG: u64 = 0;

/// Samples before a driven bank sounds: its state starts at zero and the
/// unit input reaches the summed old states on the third sample.
pub(crate) const DRIVEN_LATENCY: u64 = 2;

pub(crate) struct Output {
    /// One channel per active mic: the voices through their per-key mic
    /// delays when configured, else the mono mix copied into every mic.
    pub(crate) mics: Vec<Vec<f32>>,
    pub(crate) buses: Vec<Vec<f32>>,
    pub(crate) mixer: FinalMixer,
    pub(crate) gain: Exp,
    pub(crate) guard: OverloadGuard,
    pub limiter: PeakLimiter,
    pub(crate) reverb: Option<RoomReverb>,
    pub(crate) delays: Option<MicDelays>,
    /// The soundboard convolver (inputs: string group × mic, outputs: the
    /// mics), with the config's gains.
    pub(crate) soundboard: Option<(MtConvolver, Arc<SoundboardConfig>)>,
    /// Per group, per mic scratch for the soundboard path.
    pub(crate) group_mics: Vec<Vec<Vec<f32>>>,
    /// Per mic dry gain when there is no reverb (else the reverb mixes).
    pub(crate) dry: Vec<f32>,
    /// Per group, per mic: this block's diffused voices, already through
    /// their mic delays and group gains (added after [`MicDelays`]).
    pub(crate) voice_mics: Vec<Vec<Vec<f32>>>,
    /// Per mic: this block's second-source route, added to
    /// the mic channels after the soundboard.
    pub(crate) direct: Vec<Vec<f32>>,
    pub(crate) harp_diffusion: Option<HarpDiffusion>,
    /// The harp output buffer's delay mixer.
    pub(crate) harp_output: Option<HarpOutput>,
    pub(crate) effects: Option<effects::chain::AudioEffectChain>,
    /// One manager block per mic for the effects chain.
    pub(crate) fx_scratch: Vec<Vec<f32>>,
}

/// The manager's overload guard (0x10027fad0; the output peak from
/// 0x1001d55c4, the peak limiter's meter beside it), after the limiter:
/// in a 64-frame block whose output peaks above 4 on any channel, or while
/// the limiter's meter (its least gain over 100 ms) is below 0.25, the gain
/// drops at once to 1/(2·peak) (or stays lower) and ramps back to 1 over
/// 60 000 samples; while it is below 1 the output is clamped to ±0.1
/// (hooked on W2 BritRock Dyna, 30 notes under the sustain: the meter
/// falls to 0.2, the gain to 0.501 at a peak of 0.999, and 86 % of the
/// output then sits at ±0.1 for 2 s).
#[derive(Debug, Clone, Default)]
pub(crate) struct OverloadGuard {
    gain: Option<dsp::signal::ramp::Linear>,
}

impl OverloadGuard {
    const PEAK: f32 = 4.0;
    const METER: f32 = 0.25;
    const CLAMP: f32 = 0.1;
    const RECOVER_FRAMES: f32 = 60_000.0;

    /// The limiter and the guard over each 64-frame block of `buses`, one
    /// host block. The guard watches the loudest sample and the limiter's
    /// lowest meter since the host block began, as the trial's manager
    /// keeps them (0x10027fad0) until its status report takes and clears
    /// them at the end of the host block (0x1005f0bf4).
    fn process(&mut self, limiter: &mut PeakLimiter, buses: &mut [Vec<f32>], origin: u64) {
        let n = buses.first().map_or(0, Vec::len);
        let block = nfx::BLOCK as u64;
        let (mut peak, mut meter) = (0f32, 1f32);
        let mut start = 0;
        while start < n {
            let end = n.min(start + (block - (origin + start as u64) % block) as usize);
            limiter.process_range(buses, start..end);
            meter = meter.min(limiter.meter());
            peak = buses.iter().flat_map(|c| &c[start..end]).fold(peak, |m, v| m.max(v.abs()));
            if Self::PEAK < peak || meter < Self::METER {
                let cut = 1.0 / (peak + peak);
                let g = self.gain.get_or_insert(dsp::signal::ramp::Linear::new(1.0));
                g.set(cut.min(g.value), 0.0);
                g.set(1.0, Self::RECOVER_FRAMES);
            }
            if let Some(g) = self.gain.as_mut() {
                for i in start..end {
                    let v = g.next();
                    for c in buses.iter_mut() {
                        c[i] = (c[i] * v).clamp(-Self::CLAMP, Self::CLAMP);
                    }
                }
                if g.value == 1.0 && !g.is_ramping() {
                    self.gain = None;
                }
            }
            start = end;
        }
    }
}

/// One block's inputs to the output chain.
#[derive(Clone, Copy)]
struct OutputBlock<'a> {
    n: usize,
    /// The block's first absolute frame.
    origin: u64,
    /// The master gain.
    gain: f32,
    /// The mono mix, holding the string network's output when there is one.
    mix: &'a [f32],
    /// The pedal woosh samples' playing channels.
    pedals: &'a [Vec<f32>],
    harp: Option<&'a Harp>,
}

impl Output {
    /// The chain from the buses to the speakers: the harp output, the voices
    /// and soundboard to the mics, the harp's share, effects, room, mixer,
    /// master gain and limiter.
    #[inline]
    fn process(&mut self, b: OutputBlock, stages: &mut Option<StageEnergy>, left: &mut [f32], right: &mut [f32]) {
        let (n, gain) = (b.n, b.gain);
        if let Some(hp) = self.harp_output.as_mut() {
            hp.render(n, b.pedals, b.harp.and_then(|h| h.reverb_out(n)), gain);
        }
        let harp_done = match (self.delays.is_some(), self.soundboard.is_some()) {
            (true, true) => {
                self.feed_harp_source(b);
                self.delays_through_soundboard(b, stages);
                true
            }
            (true, false) => {
                self.feed_harp_source(b);
                self.delays_to_mics(b);
                false
            }
            (false, _) => {
                self.mix_to_mics(b);
                false
            }
        };
        if !harp_done {
            self.add_harp_share(b);
        }
        if let Some(st) = stages.as_mut() {
            add_energy(&mut st.dry, &self.mics, gain);
            st.frames += n as u64;
            capture(&mut st.effects_input, &self.mics, gain);
        }
        self.run_effects(n);
        if let Some(st) = stages.as_mut() {
            capture(&mut st.room_input, &self.mics, gain);
        }
        if let Some(r) = self.reverb.as_mut() {
            r.process(&mut self.mics);
        }
        for (c, g) in self.mics.iter_mut().zip(&self.dry) {
            if *g != 1.0 {
                for v in c.iter_mut() {
                    *v *= g;
                }
            }
        }
        for c in &mut self.buses {
            c.clear();
            c.resize(n, 0.);
        }
        if let Some(st) = stages.as_mut() {
            capture(&mut st.mixer_input, &self.mics, gain);
        }
        self.mixer.process(&self.mics, &mut self.buses);
        apply_gain(&mut self.gain, &mut self.buses);
        self.guard.process(&mut self.limiter, &mut self.buses, b.origin);
        let r = self.buses.len().min(2) - 1;
        left[..n].copy_from_slice(&self.buses[0]);
        right[..n].copy_from_slice(&self.buses[r]);
    }

    /// The soundboard output (what `mix` holds here) enters the per-key
    /// delays as the harp's source, diffused when the harp has a diffusion.
    #[inline]
    fn feed_harp_source(&mut self, b: OutputBlock) {
        let Some(d) = self.delays.as_mut() else { return };
        match self.harp_diffusion.as_mut() {
            Some(h) => {
                let gains = self.soundboard.as_ref().map_or(&[][..], |(_, cfg)| &cfg.gains[SOURCES - 1][..]);
                h.render(b.mix, &d.delay[SOURCES - 1], gains, &mut self.voice_mics);
            }
            None => d.bus(SOURCES - 1, 0)[..b.n].copy_from_slice(b.mix),
        }
    }

    /// The delayed sources and diffused voices enter the soundboard, group by
    /// group; its convolutions add onto the harp output in the mics, and the
    /// second-source route joins after them.
    #[inline]
    fn delays_through_soundboard(&mut self, b: OutputBlock, stages: &mut Option<StageEnergy>) {
        let Output {
            delays: Some(d),
            soundboard: Some((conv, cfg)),
            group_mics,
            voice_mics,
            mics,
            direct,
            harp_output,
            harp_diffusion,
            ..
        } = self
        else {
            return;
        };
        let (n, gain) = (b.n, b.gain);
        d.process(n, gain, group_mics, Some(&cfg.gains));
        for (dst, src) in group_mics.iter_mut().flatten().zip(voice_mics.iter().flatten()) {
            for (o, v) in dst.iter_mut().zip(&src[..n]) {
                *o += gain * v;
            }
        }
        if let Some(st) = stages.as_mut() {
            st.add_group_inputs(group_mics, gain, n);
        }
        // The mic buffer holds the harp output when the soundboard adds in.
        for c in mics.iter_mut() {
            c.clear();
            c.resize(n, 0.);
        }
        add_harp_output(mics, harp_output.as_ref(), harp_diffusion.as_ref().filter(|_| cfg.harp_direct), gain);
        let before = stages.is_some().then(|| mics.clone());
        if let Some(st) = stages.as_mut() {
            capture(&mut st.mic_base_samples, mics, gain);
        }
        convolve_add(conv, group_mics, mics, n);
        if let (Some(st), Some(before)) = (stages.as_mut(), before) {
            let sb: Vec<Vec<f32>> =
                mics.iter().zip(&before).map(|(a, b)| a.iter().zip(b).map(|(x, y)| x - y).collect()).collect();
            add_energy(&mut st.soundboard, &sb, gain);
        }
        add_direct(mics, direct, gain, n);
    }

    /// No soundboard: the delayed sources and diffused voices go straight to
    /// the mics.
    #[inline]
    fn delays_to_mics(&mut self, b: OutputBlock) {
        let Output { delays: Some(d), mics, voice_mics, direct, .. } = self else { return };
        let (n, gain) = (b.n, b.gain);
        d.process(n, gain, std::slice::from_mut(mics), None);
        for (dst, src) in mics.iter_mut().zip(voice_mics.iter().flatten()) {
            for (o, v) in dst.iter_mut().zip(&src[..n]) {
                *o += gain * v;
            }
        }
        add_direct(mics, direct, gain, n);
    }

    /// No per-key buses: the mix in every mic, or, with a soundboard, the
    /// mix's share of each group through it.
    #[inline]
    fn mix_to_mics(&mut self, b: OutputBlock) {
        let (n, gain) = (b.n, b.gain);
        for c in &mut self.mics {
            c.clear();
            c.extend(b.mix.iter().map(|s| s * gain));
        }
        if let Some((conv, cfg)) = self.soundboard.as_mut() {
            for c in &mut self.mics {
                c.fill(0.);
            }
            for (g, mics) in self.group_mics.iter_mut().enumerate() {
                let k = gain * cfg.gains[SOURCES - 1][g];
                for dst in mics.iter_mut() {
                    dst.clear();
                    dst.extend(b.mix.iter().map(|v| v * k));
                }
            }
            convolve_add(conv, &self.group_mics, &mut self.mics, n);
        }
    }

    /// Without a soundboard the harp output buffer joins the mic channels
    /// here: through its delay mixer with the mic delays; else its share (the
    /// harp bus after diffusion and delays, per mic, without the group gain),
    /// the pedal woosh samples, mic m taking the sample's channel m mod the
    /// channel count, and the harp reverb (min(mics, 2) channels), repeated
    /// over further mics.
    #[inline]
    fn add_harp_share(&mut self, b: OutputBlock) {
        let (n, gain) = (b.n, b.gain);
        let direct = self.soundboard.as_ref().is_none_or(|(_, cfg)| cfg.harp_direct);
        if self.harp_output.is_some() {
            add_harp_output(
                &mut self.mics,
                self.harp_output.as_ref(),
                self.harp_diffusion.as_ref().filter(|_| direct),
                gain,
            );
            return;
        }
        if let Some(h) = self.harp_diffusion.as_ref().filter(|_| direct) {
            for (c, d) in self.mics.iter_mut().zip(&h.direct) {
                for (o, v) in c.iter_mut().zip(d) {
                    *o += v * gain;
                }
            }
        }
        for (m, c) in self.mics.iter_mut().enumerate() {
            let p = &b.pedals[m % b.pedals.len()];
            for (o, v) in c.iter_mut().zip(&p[..n]) {
                *o += v * gain;
            }
        }
        if let Some((r0, r1, nch)) = b.harp.and_then(|h| h.reverb_out(n)) {
            for (m, c) in self.mics.iter_mut().enumerate() {
                let r = if m % nch == 0 { r0 } else { r1 };
                for (o, v) in c.iter_mut().zip(r) {
                    *o += v * gain;
                }
            }
        }
    }

    /// Effects run per manager block (64 frames): their smoothers count
    /// calls, so the wah's 512-call depth ramp, the mix fades and the rate
    /// ramps take their times only at this block size.
    #[inline]
    fn run_effects(&mut self, n: usize) {
        let Some(fx) = self.effects.as_mut() else { return };
        let scratch = &mut self.fx_scratch;
        let mut s0 = 0;
        while s0 < n {
            let s1 = (s0 + lc::GLIDE_BLOCK as usize).min(n);
            for (dst, src) in scratch.iter_mut().zip(self.mics.iter()) {
                dst.clear();
                dst.extend_from_slice(&src[s0..s1]);
            }
            fx.process(scratch, &effects::ProcessContext::default());
            for (dst, src) in self.mics.iter_mut().zip(scratch.iter()) {
                dst[s0..s1].copy_from_slice(src);
            }
            s0 = s1;
        }
    }

    /// A diffused voice's own mic buffers join the shared ones.
    #[inline]
    fn add_diffused_voice(&mut self, w: &VoiceScratch, start: usize, len: usize) {
        for (shared, own) in self
            .voice_mics
            .iter_mut()
            .flatten()
            .zip(w.mics.iter().flatten())
            .chain(self.direct.iter_mut().zip(&w.direct))
        {
            for (a, b) in shared[start..start + len].iter_mut().zip(&own[..len]) {
                *a += b;
            }
        }
    }

    /// An undiffused voice enters the per-key delays: the second source
    /// splits per mic as after the diffusion; without a spatap its mic mean
    /// joins the first plane.
    #[inline]
    fn add_delayed_voice(&mut self, v: &mut Voice, w: &mut VoiceScratch, start: usize, len: usize) {
        let Output { delays: Some(d), voice_mics, soundboard, direct, .. } = self else { return };
        let ns = v.second_channels;
        let k = v.record as usize;
        let gains = soundboard.as_ref().map_or(&[][..], |(_, cfg)| &cfg.gains[k][..]);
        let mean = match v.spatap.as_mut() {
            Some(s) if ns > 0 => {
                s.render_second(
                    &w.second[..ns],
                    SecondShare { pan: v.second_pan, square: v.quadratic.0 },
                    len,
                    &d.delay[k],
                    v.plane_groups[0],
                    gains,
                    voice_mics,
                    direct,
                    start,
                );
                0.0
            }
            _ => 1.0,
        };
        if ns > 0 && mean != 0.0 {
            let weight = mean / ns as f32;
            let (first, second) = (&mut w.planes[0], &w.second);
            for c in &second[..ns] {
                for (p, x) in first[..len].iter_mut().zip(&c[..len]) {
                    *p += weight * x;
                }
            }
        }
        for (p, plane) in w.planes[..v.planes()].iter().enumerate() {
            for (m, s) in
                d.bus(k, 1 + v.plane_groups[p.min(MAX_PLANES - 1)])[start..start + len].iter_mut().zip(&plane[..len])
            {
                *m += s;
            }
        }
    }
}

/// The soundboard convolver over the group inputs, adding into the mics.
#[inline]
fn convolve_add(conv: &mut MtConvolver, group_mics: &[Vec<Vec<f32>>], mics: &mut [Vec<f32>], n: usize) {
    let ins: effects::mtconvolver::Channels<&[f32]> = group_mics.iter().flatten().map(|c| &c[..n]).collect();
    let mut outs: effects::mtconvolver::Channels<&mut [f32]> = mics.iter_mut().map(|c| &mut c[..n]).collect();
    conv.process_add(&ins, &mut outs);
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyState {
    pub(crate) damper: Option<Damper>,
    pub(crate) limits: KeyLimits,
    /// The sostenuto holds this key's dampers up.
    pub(crate) sostenuto: bool,
    /// The super sostenuto holds them (lift 1).
    pub(crate) super_sostenuto: bool,
}

/// Channels of the pedal sample mix (the packages record them in stereo).
pub(crate) const PEDAL_CHANNELS: usize = 2;

/// Opt-in diagnostic: summed squared samples at the soundboard stages, at
/// unit master gain: the polynet input, its output and the dry mic mix.
#[derive(Debug, Clone, Default)]
pub struct StageEnergy {
    pub frames: u64,
    /// `group_inputs[group][mic]`: the convolver inputs (after the delays).
    pub group_inputs: Vec<Vec<f64>>,
    /// Per mic: the summed soundboard convolutions.
    pub soundboard: Vec<f64>,
    /// Per mic: the dry mix before the room (soundboard plus harp output).
    pub dry: Vec<f64>,
    /// Per mic: the FinalMixer input (after the room stage), every sample.
    pub mixer_input: Vec<Vec<f32>>,
    /// Per mic: the mic buffer entering the effect chain, and leaving it for
    /// the room, every sample.
    pub effects_input: Vec<Vec<f32>>,
    pub room_input: Vec<Vec<f32>>,
    /// Per group and mic (group-major): the convolver inputs, every sample.
    pub group_input_samples: Vec<Vec<f32>>,
    /// Per mic: the mic buffer the soundboard convolver adds into (the
    /// harp output), every sample, at unit master gain.
    pub mic_base_samples: Vec<Vec<f32>>,
    /// The harp bus (network output and damper woosh) before its delays.
    pub harp_samples: Vec<f32>,
    /// The harp's first input bus (the voices times their
    /// sends), before the woosh joins it.
    pub harp_input: Vec<f32>,
}

pub(crate) fn add_energy(acc: &mut Vec<f64>, channels: &[Vec<f32>], scale: f32) {
    if acc.len() < channels.len() {
        acc.resize(channels.len(), 0.0);
    }
    for (a, c) in acc.iter_mut().zip(channels) {
        *a += c.iter().map(|v| ((v / scale) as f64).powi(2)).sum::<f64>();
    }
}

impl StageEnergy {
    /// The convolver inputs after the delays: energy per group and mic, and
    /// the samples, group-major.
    fn add_group_inputs(&mut self, group_mics: &[Vec<Vec<f32>>], gain: f32, n: usize) {
        if self.group_inputs.len() < group_mics.len() {
            self.group_inputs.resize(group_mics.len(), Vec::new());
        }
        for (acc, g) in self.group_inputs.iter_mut().zip(group_mics) {
            add_energy(acc, g, gain);
        }
        let chans = group_mics.iter().flatten().count();
        self.group_input_samples.resize(chans, Vec::new());
        for (a, c) in self.group_input_samples.iter_mut().zip(group_mics.iter().flatten()) {
            a.extend(c[..n].iter().map(|v| v / gain));
        }
    }
}

/// Appends each channel, at unit master gain, to its capture.
fn capture(acc: &mut Vec<Vec<f32>>, channels: &[Vec<f32>], gain: f32) {
    acc.resize(channels.len(), Vec::new());
    for (a, c) in acc.iter_mut().zip(channels) {
        a.extend(c.iter().map(|v| v / gain));
    }
}

/// The output level below which the engine counts a block as silent.
const SILENCE: f32 = 1e-6;

/// How long the engine stays awake after an event, seconds.
pub(crate) const AWAKE_SECONDS: f32 = 0.5;

/// The frames the engine stays awake after the 64-frame block it took an
/// event in, at `sample_rate`: the trial's dispatcher (0x100899d2c) sets
/// +0xf14 to 0.5 s in the event's block and its manager (0x10027fad0)
/// takes 64/rate off it at each later block, idling from the first block
/// it finds it spent: 1 + ⌈0.5·rate/64⌉ blocks on (hooked on Pianet N
/// Metalizer: a pedal in the block at 1552256, spent at the block at
/// 1576320, 376 blocks on at 48 kHz).
pub(crate) fn awake_frames(sample_rate: u32) -> u64 {
    let block = lc::GLIDE_BLOCK as u64;
    block * (1 + (AWAKE_SECONDS as f64 * sample_rate as f64 / block as f64).ceil() as u64)
}

pub struct AudioEngine {
    pub(crate) stages: Option<StageEnergy>,
    pub(crate) config: Config,
    pub(crate) events: Arc<ArrayQueue<Event>>,
    pub(crate) retired: Arc<ArrayQueue<Arc<VoiceBank>>>,
    pub(crate) bank: Option<Arc<VoiceBank>>,
    pub(crate) deferred: Vec<Arc<VoiceBank>>,
    pub(crate) voices: Vec<Box<Voice>>,
    pub(crate) keys: Vec<KeyState>,
    /// Frames rendered so far, and the key damper states the voices read
    /// [`VOICE_LAG`] frames later (see [`AudioEngine::update_dampers`]).
    pub(crate) frames_done: u64,
    /// Frames since the output last reached [`SILENCE`] or a voice last
    /// sounded (from the start the engine counts as long silent); past half
    /// a second the engine idles ([`AudioEngine::idle`]).
    pub(crate) silent_frames: u64,
    /// The first frame the engine may idle at: [`awake_frames`] past the
    /// 64-frame block of its last event (at load, as if one came in the block
    /// before the first).
    pub(crate) awake_until: u64,
    /// The engine's NFX LFO phase.
    pub(crate) nfx_phase: f32,
    /// The phase-coherence ring of recent strikes.
    pub(crate) coherence: physics::coherence::Coherence,
    /// The frame the host block being rendered starts at: the engine's
    /// 64-frame blocks lie on the grid of absolute frames, whatever the
    /// host's block length.
    pub(crate) origin: u64,
    /// The host-block offset of the event being applied.
    pub(crate) event_offset: u32,
    /// Monophonic mode's held notes, oldest first.
    pub(crate) mono_held: Vec<(u8, u8)>,
    /// The monophonic transition the next voice start takes. A strike
    /// that starts no voice leaves it for the next voice started, whatever
    /// its key.
    pub(crate) transition: Option<Transition>,
    pub(crate) damper_history: std::collections::VecDeque<(u64, f32, Vec<KeyState>)>,
    /// Key-state copies the history has let go of, reused for new entries
    /// so the audio thread does not allocate.
    pub(crate) damper_spare: Vec<Vec<KeyState>>,
    pub(crate) pedals: PedalState,
    /// The dispatcher applies a block's events before its pedal update.
    pub(crate) block_pedals: Vec<PedalState>,
    /// The harp stage's (pedal, floor) per 64-frame block.
    pub(crate) harp_floors: Vec<NetworkPedals>,
    /// leaves (after its events and its damper advance): the harp stage
    /// reads them block by block.
    pub(crate) block_keys: Vec<Vec<KeyState>>,
    pub(crate) pending: Vec<Event>,
    /// One work area per voice slot: voices render into their own (in
    /// parallel), then mix into the shared buses in slot order.
    pub(crate) voice_scratch: Vec<VoiceScratch>,
    /// Zeros, the drive of a driven voice without its own.
    pub(crate) silence: Arc<[f32]>,
    /// The threads that render the voices, the spare voices that hold a
    /// slot while its voice is out, and the block's jobs.
    pub(crate) pool: Option<pool::Pool<Job>>,
    pub(crate) spare_voices: Vec<Box<Voice>>,
    pub(crate) jobs: Vec<Job>,
    pub(crate) mix: Vec<f32>,
    /// The pedal woosh samples of this block: the harp stage mixes their
    /// players into its output buffer, which
    /// joins the mic channels after the soundboard, undiffused and
    /// undelayed.
    /// The pedal samples per recorded channel (`PEDAL_CHANNELS`) and how
    /// many channels the playing samples have.
    pub(crate) pedal_mix: [Vec<f32>; PEDAL_CHANNELS],
    pub(crate) pedal_channels: usize,
    pub(crate) output: Option<Output>,
    pub(crate) harp: Option<Harp>,
    pub(crate) master_gain: f32,
    pub(crate) clock: u64,
    pub(crate) noises: Vec<NoisePlayer>,
    /// The sustain pedal's travel, for its thumps.
    pub(crate) pedal_travel: lc::PedalTravel,
    /// Each channel's bend wheel, and the channel each key was last struck
    /// on.
    pub(crate) pitch_bend: PitchBend,
    pub(crate) key_channel: [u8; 128],
    /// Woosh trigger state (press, release).
    pub(crate) woosh: [WooshState; 2],
    /// Bounce entries, its generator and the last sustain state.
    pub(crate) bounces: Vec<BounceEntry>,
    /// This call's key releases (key, offset), applied to the entries
    /// after the step of the 64-frame block that holds them.
    pub(crate) bounce_releases: Vec<(u8, u32)>,
    /// This call's note-ons to arm (key, value, offset), each after the
    /// step of its 64-frame block ([`Self::update_bounces`]).
    pub(crate) bounce_arms: Vec<(u8, f32, u32)>,
    pub(crate) bounce_rng: Xorshift128,
    pub(crate) bounce_sustain: bool,
    /// The guitar's repeat articulation is on, so the
    /// bounce runs on [`BounceConfig::GUITAR_REPEAT`] instead of the preset's.
    pub(crate) bounce_repeat: bool,
    pub(crate) strike_rng: StrikeRng,
    /// The harpsichord registers on (bit r = register r): the bank's
    /// `registers_on` when installed, toggled by the switch keys.
    pub(crate) registers_on: Registers,
    /// Strikes whose per-strike voice could not be prepared and played a
    /// velocity layer instead ([`AudioEngine::strike_fallbacks`]).
    pub(crate) strike_fallbacks: u64,
    pub(crate) glissando: Glissando,
    /// Each key's sounding note-on; `None` once released.
    pub(crate) held_at: [Option<Held>; 128],
    /// The harp's seven pedals.
    pub(crate) harp_pedals: HarpPedals,
    /// Register toggles not yet in effect: (engine frame, register).
    pub(crate) register_toggles: [(u64, u8); REGISTER_TOGGLES],
    pub(crate) register_toggle_count: usize,
}

impl std::fmt::Debug for AudioEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioEngine").finish_non_exhaustive()
    }
}

pub fn new(config: Config) -> (EngineHandle, AudioEngine) {
    let events = Arc::new(ArrayQueue::new(config.queue_capacity.max(1)));
    let retired = Arc::new(ArrayQueue::new(16));
    let voices = Vec::from_fn(config.max_voices, |_| Box::new(Voice::new(config.max_modes, config.sample_rate)));
    let idle =
        KeyState { damper: None, limits: KeyLimits { lift: 1., mute: 0. }, sostenuto: false, super_sostenuto: false };
    let engine = AudioEngine {
        frames_done: 0,
        silent_frames: u64::MAX,
        awake_until: awake_frames(config.sample_rate) - lc::GLIDE_BLOCK as u64,
        nfx_phase: 0.,
        coherence: physics::coherence::Coherence::new(config.sample_rate as f32),
        origin: 0,
        event_offset: 0,
        mono_held: Vec::with_capacity(MONO_HELD),
        transition: None,
        damper_history: std::collections::VecDeque::with_capacity(64),
        damper_spare: Vec::from_fn(64, |_| Vec::with_capacity(128)),
        events: events.clone(),
        retired: retired.clone(),
        bank: None,
        deferred: Vec::with_capacity(64),
        voices,
        keys: vec![idle; 128],
        pedals: PedalState::default(),
        block_pedals: Vec::with_capacity(config.max_block / lc::GLIDE_BLOCK as usize + 1),
        harp_floors: Vec::with_capacity(config.max_block / lc::GLIDE_BLOCK as usize + 1),
        block_keys: vec![vec![idle; 128]; config.max_block / lc::GLIDE_BLOCK as usize + 1],
        pending: Vec::with_capacity(config.queue_capacity.max(1)),
        voice_scratch: Vec::from_fn(config.max_voices, |_| VoiceScratch::new(config.max_block)),
        silence: vec![0.; config.max_block].into(),
        pool: {
            let threads = if config.threads == 0 {
                std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(DEFAULT_THREADS)
            } else {
                config.threads
            };
            (threads > 1).then(|| pool::Pool::new(threads, config.max_voices, config.priority))
        },
        spare_voices: Vec::from_fn(config.max_voices, |_| Box::new(Voice::new(0, config.sample_rate))),
        jobs: Vec::with_capacity(config.max_voices),
        mix: vec![0.; config.max_block],
        pedal_mix: std::array::from_fn(|_| vec![0.; config.max_block]),
        pedal_channels: 1,
        output: None,
        harp: None,
        master_gain: 1.,
        stages: None,
        clock: 0,
        noises: Vec::with_capacity(NOISE_PLAYERS),
        pedal_travel: lc::PedalTravel::default(),
        pitch_bend: PitchBend::default(),
        key_channel: [0; 128],
        woosh: [WooshState::at_rest(0.), WooshState::at_rest(1.)],
        bounces: Vec::with_capacity(BOUNCE_ENTRIES),
        bounce_releases: Vec::with_capacity(config.queue_capacity.max(1)),
        bounce_arms: Vec::with_capacity(config.queue_capacity.max(1)),
        bounce_rng: BOUNCE_SEED,
        strike_rng: StrikeRng::seeded(0),
        registers_on: Registers::default(),
        register_toggles: [(0, 0); REGISTER_TOGGLES],
        strike_fallbacks: 0,
        glissando: Glissando {
            queue: Vec::with_capacity(GLISS_QUEUE),
            stroke: Stroke::Idle,
            side: StrokeSide::Highest,
        },
        held_at: [None; 128],
        harp_pedals: HarpPedals::default(),
        register_toggle_count: 0,
        bounce_sustain: false,
        bounce_repeat: false,
        config,
    };
    (EngineHandle { events, retired }, engine)
}

impl AudioEngine {
    /// Installs the output chain (allocates; call before handing the engine
    /// to the audio thread). Without it the mono mix goes to both channels.
    /// Starts (or resets) the [`StageEnergy`] diagnostic.
    pub fn enable_stage_energy(&mut self) {
        self.stages = Some(StageEnergy::default());
    }

    pub fn stage_energy(&self) -> Option<&StageEnergy> {
        self.stages.as_ref()
    }

    /// Builds the mic mix, room reverb, soundboard, delays, effects and limiter
    /// from `config`.
    ///
    /// # Errors
    ///
    /// [`Error::SoundboardGains`] when the soundboard's gains do not cover the
    /// 129 sources and every group; [`Error::MicDelayCoverage`] or
    /// [`Error::MicDelaysNotFinite`] for mic delays that miss a key or mic or
    /// are not finite; [`Error::Effect`] when the master gain is not finite,
    /// or the room reverb or soundboard convolver cannot be built (a room
    /// high-pass under 19.9 Hz, a mic gain of zero or less, a convolver
    /// thread that will not start).
    pub fn set_output(&mut self, config: OutputConfig) -> Result<(), Error> {
        let n = self.config.max_block;
        let mics = vec![Vec::with_capacity(n); config.mixer.sends.len().max(1)];
        let mixer = FinalMixer::new(config.mixer);
        let buses = vec![Vec::with_capacity(n); mixer.outputs().max(1)];
        let mut gain = Exp::new(1.);
        master_gain_update(
            &mut gain,
            config.gain_db,
            config.level,
            self.config.sample_rate as f32,
            effects::microphones::GainChange::Immediate,
        )?;
        let limiter = PeakLimiter::new(PeakLimiterConfig { channels: buses.len(), ..config.limiter });
        let reverb = match &config.reverb {
            Some(r) if !r.impulses.is_empty() => {
                let per_mic: Vec<Vec<f32>> =
                    (0..mics.len()).map(|i| r.impulses[i % r.impulses.len()].clone()).collect();
                Some(RoomReverb::new(
                    self.config.sample_rate as f32,
                    CONVOLVER_BLOCK,
                    &per_mic,
                    r.highpass_hz,
                    config.mic_mix.as_deref().unwrap_or(&[(1.0, 1.0)]),
                    self.config.priority,
                )?)
            }
            _ => None,
        };
        let delays = match &config.mic_delays {
            Some(d) => Some(MicDelays::new(d, mics.len(), self.config.sample_rate as f32, n)?),
            None => None,
        };
        let soundboard = match &config.soundboard {
            Some(sb) if !sb.impulses.is_empty() && sb.impulses.iter().all(|g| !g.is_empty()) => {
                if sb.gains.len() < SOURCES || sb.gains.iter().any(|g| g.len() < sb.impulses.len()) {
                    return Err(Error::SoundboardGains);
                }
                // One impulse per (group, mic), routed
                // group g mic m → mic m in that order.
                let m = mics.len();
                let impulses: Vec<Vec<f32>> =
                    sb.impulses.iter().flat_map(|ir| (0..m).map(move |i| ir[i % ir.len()].clone())).collect();
                let routes: Vec<_> = (0..impulses.len()).map(|r| (r, r % m, r, 1.0f32)).collect();
                let conv = MtConvolver::with_priority(
                    CONVOLVER_BLOCK,
                    &impulses,
                    &routes,
                    impulses.len(),
                    m,
                    self.config.priority,
                )?;
                Some((conv, sb.clone()))
            }
            _ => None,
        };
        let groups = soundboard.as_ref().map_or(1, |(_, sb)| sb.impulses.len());
        let group_mics = vec![vec![Vec::with_capacity(n); mics.len()]; groups];
        let dry = match (&reverb, &config.mic_mix) {
            (None, Some(g)) => (0..mics.len()).map(|m| g.get(m).or(g.last()).map_or(1.0, |v| v.0)).collect(),
            _ => Vec::new(),
        };
        let voice_mics = vec![vec![vec![0.; n]; mics.len()]; groups];
        let direct = vec![vec![0.; n]; mics.len()];
        // Voices diffuse per mic only with per-key delays to carry them.
        let longest = delays.as_ref().map(|d| d.delay.iter().flatten().fold(0f32, |a, &b| a.max(b)));
        for v in &mut self.voices {
            v.spatap = longest.map(|l| VoiceSpatap::new(mics.len(), l, self.config.sample_rate as f32, n));
        }
        let harp_diffusion = match (&config.harp_spatap, &delays) {
            (Some(f), Some(d)) if f.len() == mics.len() => {
                Some(HarpDiffusion::new(f.clone(), d.delay[SOURCES - 1].iter().fold(0f32, |a, &b| a.max(b))))
            }
            _ => None,
        };
        for w in &mut self.voice_scratch {
            w.second = vec![vec![0.; n]; mics.len().min(MAX_SECOND)];
            w.mics = vec![vec![vec![0.; n]; mics.len()]; groups];
            w.direct = vec![vec![0.; n]; mics.len()];
        }
        let effects = config.effects.as_ref().map(|e| {
            let mut chain = effects::chain::AudioEffectChain::new();
            // The chain runs per manager block (below), and its effects'
            // block setting is 64: the combo amp ramps its gains over it.
            // The tremolo's per-channel phase offsets are the harp path's
            // per-mic delays (Toy Piano for Amelie: 0, 85.3 µs, 7.56 ms, 8.12 ms).
            let offsets = match config.mic_delays.as_ref() {
                Some(d) if d.harp.len() == mics.len() => &d.harp[..],
                _ => &[],
            };
            chain.configure(
                self.config.sample_rate as f32,
                mics.len(),
                lc::GLIDE_BLOCK as usize,
                offsets,
                e.wah,
                &e.slots,
            );
            // The chain reaches its first process with the reset flag
            // set, so enabled effects start fully on instead of fading in over
            // 50 ms with the dry signal passing.
            chain.request_reset();
            chain
        });
        let fx_scratch = vec![Vec::with_capacity(lc::GLIDE_BLOCK as usize); mics.len()];
        let harp_output =
            config.mic_delays.as_ref().map(|d| HarpOutput::new(&d.harp, mics.len(), self.config.sample_rate as f32));
        self.output = Some(Output {
            mics,
            buses,
            mixer,
            gain,
            guard: OverloadGuard::default(),
            limiter,
            reverb,
            delays,
            soundboard,
            group_mics,
            dry,
            voice_mics,
            direct,
            harp_diffusion,
            harp_output,
            effects,
            fx_scratch,
        });
        Ok(())
    }

    /// Installs the sympathetic-string / soundboard network (allocates; call
    /// before handing the engine to the audio thread). It stays tied to the
    /// bank it was built from.
    ///
    /// # Errors
    ///
    /// [`Error::HarpKeys`] when the tables do not cover all 128 keys and
    /// every string, and [`Error::HarpNetwork`] when the string network's
    /// description is refused.
    pub fn set_harp(&mut self, setup: HarpSetup) -> Result<(), Error> {
        let channels = self.output.as_ref().map_or(1, |o| o.mics.len().min(2));
        self.harp = Some(Harp::new(setup, self.config.max_block, channels, self.config.sample_rate as f32)?);
        // Settings applied while the instrument plays wake the guitar's
        // squeaks; the ones it loads with leave them silent.
        if self.frames_done > 0
            && let Some(g) = self.harp.as_mut().and_then(|h| h.guitar.as_mut())
        {
            g.measure_activity();
        }
        self.retune_harp();
        Ok(())
    }

    /// Output delay of the limiter's look-ahead, in samples.
    pub fn latency(&self) -> usize {
        self.output.as_ref().map_or(0, |o| o.limiter.lookahead())
    }

    /// Strikes so far whose per-strike voice failed to prepare (an
    /// unported case) and fell back to a velocity layer.
    pub fn strike_fallbacks(&self) -> u64 {
        self.strike_fallbacks
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.is_live()).count()
    }

    pub fn voice_phases(&self) -> Vec<(u8, VoicePhase)> {
        self.voices.iter().filter(|v| v.is_live()).map(|v| (v.key, v.phase())).collect()
    }

    /// The start (s) of the 64-frame block the engine is in: the guitar
    /// driver stamps its events with it.
    pub(crate) fn block_time(&self) -> f64 {
        (self.frames_done - self.frames_done % nfx::BLOCK as u64) as f64 / self.config.sample_rate as f64
    }

    /// Render one block into `left`/`right` (to the shorter of the two).
    /// Events are applied at their sample offsets within the block. More
    /// than `max_block` frames are rendered as blocks of that length.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let max = self.config.max_block;
        if n > max {
            for (left, right) in left[..n].chunks_mut(max).zip(right[..n].chunks_mut(max)) {
                self.process(left, right);
            }
            return;
        }
        let began = std::time::Instant::now();
        self.origin = self.frames_done;
        self.flush_deferred();
        self.collect_events();
        // The manager tests for idling every 64-frame block: a block whose
        // awake time runs out inside it renders up to that block and idles
        // from there.
        let until = self.awake_until.saturating_sub(self.origin);
        if 0 < until && until < n as u64 && self.pending.iter().all(|e| e.start(self.origin) as u64 >= until) {
            let k = until as usize;
            self.process(&mut left[..k], &mut right[..k]);
            self.process(&mut left[k..n], &mut right[k..n]);
            return;
        }
        let woken = self.idle(n, left, right);
        if woken > 0 {
            voice_trace::block(woken, &self.voices);
            if woken < n {
                self.process(&mut left[woken..n], &mut right[woken..n]);
            }
            return;
        }
        voice_trace::block(n, &self.voices);
        if let Some(o) = self.output.as_mut() {
            for c in o.voice_mics.iter_mut().flatten().chain(o.direct.iter_mut()) {
                c[..n].fill(0.);
            }
        }
        self.track_bounces();
        self.update_bounces(n);
        // A bounce strikes in its 64-frame block's step, before the block's
        // events (U4 Bowed's chord: key 45's last bounce, then the note-offs,
        // both at 1.9 s on a block boundary).
        let origin = self.origin;
        self.pending.sort_by_key(|e| (e.start(origin), !matches!(e, Event::Bounce { .. })));
        self.render_voices_between_events(n);
        self.render_string_network(n);
        // The output chain is this thread's alone; live, the next block is
        // due one block after this one began.
        if let Some(pool) = self.pool.as_ref() {
            pool.rest(began + std::time::Duration::from_secs_f64(n as f64 / self.config.sample_rate as f64));
        }
        match self.output.as_mut() {
            None => self.write_mono_mix(n, left, right),
            Some(out) => {
                let block = OutputBlock {
                    n,
                    origin: self.origin,
                    gain: self.master_gain,
                    mix: &self.mix[..n],
                    pedals: &self.pedal_mix[..self.pedal_channels],
                    harp: self.harp.as_ref(),
                };
                out.process(block, &mut self.stages, left, right);
            }
        }
        let peak = left[..n].iter().chain(&right[..n]).fold(0f32, |m, v| m.max(v.abs()));
        let sounding = self.voices.iter().any(|v| v.is_live());
        self.silent_frames = if peak < SILENCE && !sounding { self.silent_frames.saturating_add(n as u64) } else { 0 };
    }

    /// The trial's manager (0x10027fad0) idles once its output has stayed
    /// below 1e-6 for half a second with no voice, and half a second has
    /// passed since its last event (it starts so: counter 1,000,000 frames,
    /// awake 0.5 s at load): it writes zeros and runs nothing, the effects
    /// included, so their LFOs and delay lines pick up where they stopped
    /// when the next event wakes it (a chorus's phase after a pause depends
    /// on it); only its clocks run on. The frames of this block before its
    /// first event idle: they are written as zeros and the frame count and
    /// the events move on past them. Returns how many frames idled.
    fn idle(&mut self, n: usize, left: &mut [f32], right: &mut [f32]) -> usize {
        let quiet = self.silent_frames > self.config.sample_rate as u64 / 2;
        if !quiet || self.origin < self.awake_until || self.voices.iter().any(|v| v.is_live()) {
            return 0;
        }
        let origin = self.origin;
        let k = self.pending.iter().map(|e| e.start(origin) as usize).min().unwrap_or(n).min(n);
        left[..k].fill(0.);
        right[..k].fill(0.);
        // Its clocks run on (it advances them before the idle test): the
        // keys' dampers, the coherence ring and the engine's LFO phase, so a
        // vibraphone's motor turns through a pause.
        let block = nfx::BLOCK as u64;
        let blocks = (self.frames_done + k as u64) / block - self.frames_done / block;
        self.frames_done += k as u64;
        for _ in 0..blocks {
            self.advance_key_dampers();
            self.advance_clocks();
        }
        for e in &mut self.pending {
            e.set_offset(e.offset() - k as u32);
        }
        k
    }

    /// Moves the queue's events to the pending list. A register switch key's
    /// note-on never reaches the note-on path (no dither draw, no bounce): it
    /// becomes a toggle.
    #[inline]
    fn collect_events(&mut self) {
        while let Some(e) = self.events.pop() {
            let switches = self.bank.as_ref().map_or(0, |b| b.register_switches);
            let e = match e {
                Event::NoteOn { key, velocity, offset, .. }
                    if velocity > 0 && key >= REGISTER_SWITCH_KEY && key - REGISTER_SWITCH_KEY < switches =>
                {
                    Event::Register { register: key - REGISTER_SWITCH_KEY, offset }
                }
                e => e,
            };
            if self.pending.len() < self.pending.capacity() {
                self.pending.push(e);
            }
        }
    }

    /// Applies the pending events at their offsets and renders the spans
    /// between them; events past the block's end apply after it.
    #[inline]
    fn render_voices_between_events(&mut self, n: usize) {
        let mut start = 0usize;
        let mut i = 0;
        self.block_pedals.clear();
        while start < n {
            while i < self.pending.len() && (self.pending[i].start(self.origin) as usize) <= start {
                let e = std::mem::replace(&mut self.pending[i], Event::MasterGain(self.master_gain));
                self.event_offset = e.offset();
                self.mark_block_pedals(e.start(self.origin) as usize);
                self.apply(e);
                i += 1;
            }
            let end = if i < self.pending.len() {
                (self.pending[i].start(self.origin) as usize).clamp(start + 1, n)
            } else {
                n
            };
            self.render_span(start, end);
            start = end;
        }
        self.mark_block_pedals(n + lc::GLIDE_BLOCK as usize - 1);
        while i < self.pending.len() {
            let e = std::mem::replace(&mut self.pending[i], Event::MasterGain(self.master_gain));
            self.apply(e);
            i += 1;
        }
        self.pending.clear();
    }

    /// The string network (and its guitar driver) over the block's buses,
    /// leaving the network's output in `mix`.
    #[inline]
    fn render_string_network(&mut self, n: usize) {
        let Some(h) = self.harp.as_mut() else { return };
        let blocks = GridBlocks::at(self.origin);
        let pedal = network_pedals(h, &self.block_pedals, &mut self.harp_floors, blocks, n, self.config.sample_rate);
        if let Some(g) = h.guitar.as_mut() {
            let keys = &self.keys;
            g.update(&self.voices, pedal, |k| keys[k as usize].damper.is_some_and(|d| d.held_by(KEY_HOLDER)));
        }
        if let Some(st) = self.stages.as_mut() {
            st.harp_input.extend_from_slice(&h.buses[0][h.carry..h.carry + n]);
        }
        h.process(n, self.origin, &self.block_keys, &self.harp_floors, &mut self.mix[..n], self.pool.as_ref());
        if let Some(st) = self.stages.as_mut() {
            st.harp_samples.extend_from_slice(&self.mix[..n]);
        }
    }

    /// Without an output chain: the mix, the network's reverb and the pedal
    /// channels averaged, at the master gain, on both sides.
    #[inline]
    fn write_mono_mix(&mut self, n: usize, left: &mut [f32], right: &mut [f32]) {
        if let Some((r0, _, _)) = self.harp.as_ref().and_then(|h| h.reverb_out(n)) {
            for (o, v) in self.mix[..n].iter_mut().zip(r0) {
                *o += v;
            }
        }
        let k = 1.0 / self.pedal_channels as f32;
        for ch in &self.pedal_mix[..self.pedal_channels] {
            for (o, v) in self.mix[..n].iter_mut().zip(&ch[..n]) {
                *o += v * k;
            }
        }
        let gain = self.master_gain;
        for i in 0..n {
            let s = self.mix[i] * gain;
            left[i] = s;
            right[i] = s;
        }
    }

    /// The manager advances the key dampers and each voice's
    /// governor once per 64-sample block (the lift falls by 64·speed/rate per
    /// call), so spans are rendered in
    /// pieces that end on the 64-sample grid of the host block.
    pub(crate) fn render_span(&mut self, start: usize, end: usize) {
        let mut at = start;
        while at < end {
            // `frames_done` is the absolute frame of `at`.
            let mut next = end.min(at + (lc::GLIDE_BLOCK - grid_phase(self.frames_done)) as usize);
            // A register voice waiting to start splits the piece where it does.
            if let Some(w) =
                self.voices.iter().filter(|v| v.is_live() && v.start.left() > 0).map(|v| v.start.left() as usize).min()
            {
                next = next.min(at + w);
            }
            if self.frames_done.is_multiple_of(lc::GLIDE_BLOCK as u64) {
                self.event_offset = at as u32;
                self.play_glissando();
            }
            self.render_piece(at, next);
            at = next;
        }
    }

    pub(crate) fn render_piece(&mut self, start: usize, end: usize) {
        let grid = grid_phase(self.frames_done) as usize;
        self.frames_done += (end - start) as u64;
        self.mix[start..end].fill(0.);
        for p in &mut self.pedal_mix {
            p[start..end].fill(0.);
        }
        // The guitar's hand noise joins the pedal noises, one block after
        // the driver rendered it.
        if let Some(g) = self.harp.as_ref().and_then(|h| h.guitar.as_ref()) {
            let noise = &g.noise[grid.min(g.noise.len())..];
            for p in &mut self.pedal_mix {
                for (o, v) in p[start..end].iter_mut().zip(noise) {
                    *o += v;
                }
            }
        }
        self.advance_guitar_driver();
        // The harp stage triggers the pedal wooshes once per 64-frame block,
        // with the block's events applied (the ones still pending here),
        // and plays them from the block's start. The dampers lift with the
        // sustain or the harmonic pedal, whichever is further down; the
        // sustain as its response maps it (0x100120244 reads the value the
        // dispatcher stored after its lookup 0x1004256b8: on U4 Small a
        // pedal at 0.25 reaches the woosh as 0.1, at 0.125 as 0, which
        // starts its fade).
        let block = lc::GLIDE_BLOCK as usize;
        if grid == 0 {
            let response = |v: f32| {
                let table = self.bank.as_ref().map_or(&SUSTAIN_RESPONSE, |b| &b.sustain_response);
                lc::response(table, v, ResponseKind::Sustain)
            };
            let (sustain, harmonic) = self
                .pending
                .iter()
                .filter(|e| (e.start(self.origin) as usize) < start + block)
                .fold((self.pedals.sustain, self.pedals.harmonic), |(s, h), e| match e {
                    Event::Pedal { input, value, .. } => match self.pedal_for(*input) {
                        Some(Pedal::Sustain) => (response(*value), h),
                        Some(Pedal::Harmonic) => (s, *value),
                        _ => (s, h),
                    },
                    _ => (s, h),
                });
            self.update_woosh(sustain.max(harmonic), block);
        }
        self.update_dampers(grid == 0);
        if let Some(b) = self.block_keys.get_mut(GridBlocks::at(self.origin).index(start)) {
            b.clone_from_slice(&self.keys);
        }
        self.render_noises(start, end);
        self.render_voices(start, end, grid);
        self.mix_voices(start, end);
        // The engine's NFX phase and the coherence clocks advance after the
        // block's voices.
        if self.frames_done.is_multiple_of(nfx::BLOCK as u64) {
            self.advance_clocks();
        }
    }

    /// One 64-frame block of the coherence clocks and the engine's NFX phase.
    #[inline]
    fn advance_clocks(&mut self) {
        self.coherence.advance(nfx::BLOCK as u32);
        if let Some(rate) = self.bank.as_ref().map(|b| b.nfx_rate).filter(|r| *r != 0.0) {
            self.nfx_phase = nfx::advance_global(self.nfx_phase, rate, self.config.sample_rate as f32);
        }
    }

    /// The guitar driver's update of a 64-frame block, after the block's
    /// events, at its start.
    #[inline]
    fn advance_guitar_driver(&mut self) {
        if self.frames_done.is_multiple_of(nfx::BLOCK as u64) {
            let rate = self.config.sample_rate;
            let block = nfx::BLOCK as u64;
            let time = (self.frames_done - block) as f64 / rate as f64;
            let (keys, voices) = (&self.keys, &self.voices);
            if let Some(g) = self.harp.as_mut().and_then(|h| h.guitar.as_mut()) {
                g.advance(block, time, rate, |s| {
                    voices.iter().any(|v| {
                        v.is_live()
                            && v.string == Some(s as u8)
                            && keys[v.key as usize].damper.is_some_and(|d| d.held_by(KEY_HOLDER))
                    })
                });
            }
        }
    }

    /// Every sounding voice renders into its own work area, on the worker
    /// threads (on this thread alone while a voice trace is on, which tags
    /// its output with the voice being rendered).
    #[inline]
    fn render_voices(&mut self, start: usize, end: usize, grid: usize) {
        let block = BlockInputs {
            start,
            end,
            grid,
            sample_rate: self.config.sample_rate,
            bank: self.bank.clone(),
            silence: self.silence.clone(),
            delays: self.output.as_ref().and_then(|o| o.delays.as_ref()).map(|d| d.delay.clone()),
            soundboard: self.output.as_ref().and_then(|o| o.soundboard.as_ref()).map(|(_, cfg)| cfg.clone()),
            rattle: self.pedals.rattle,
        };
        match self.pool.as_ref() {
            Some(pool) if !voice_trace::sequential() => {
                for (slot, (v, w)) in self.voices.iter_mut().zip(self.voice_scratch.iter_mut()).enumerate() {
                    if !v.is_live() {
                        w.state = VoiceRun::Idle;
                        continue;
                    }
                    let spare = self.spare_voices.pop().expect("a spare voice for every slot");
                    let voice = std::mem::replace(v, spare);
                    self.jobs.push(Job::Voice(VoiceJob {
                        slot,
                        voice,
                        scratch: std::mem::take(w),
                        block: block.clone(),
                    }));
                }
                pool.run(&mut self.jobs);
                for job in self.jobs.drain(..) {
                    let Job::Voice(job) = job else { unreachable!("only voices were sent") };
                    let spare = std::mem::replace(&mut self.voices[job.slot], job.voice);
                    self.spare_voices.push(spare);
                    self.voice_scratch[job.slot] = job.scratch;
                }
            }
            _ => {
                for (v, w) in self.voices.iter_mut().zip(self.voice_scratch.iter_mut()) {
                    render_voice(v, w, &block);
                }
            }
        }
    }

    /// The rendered voices join the shared buses in slot order, so every sum
    /// adds in the same order as a sequential render.
    #[inline]
    fn mix_voices(&mut self, start: usize, end: usize) {
        let len = end - start;
        for (v, w) in self.voices.iter_mut().zip(self.voice_scratch.iter_mut()) {
            let (alive, diffused) = match w.state {
                VoiceRun::Idle => continue,
                VoiceRun::Ended => {
                    v.free();
                    continue;
                }
                VoiceRun::Rendered { alive, diffused } => (alive, diffused),
            };
            // The damped level is copied after each render, and the
            // manager reads it from voices that have rendered VOICE_LAG frames
            // past it: the ramp those frames on at its current climb (exact
            // while the damper's time holds). A strike dispatched at the
            // next block's start takes its carry from this copy (hooked on
            // SK-EX Mix C4 re-strikes: copied before the render instead, the
            // level was one block's climb, 0.0019, under the trial's and
            // every carry 2 % over).
            v.damped = v.damped_now();
            match self.output.as_mut() {
                Some(out) if diffused => out.add_diffused_voice(w, start, len),
                Some(out) if out.delays.is_some() => out.add_delayed_voice(v, w, start, len),
                _ => add_voice_to_mix(&mut self.mix[start..end], w, v.second_channels, len),
            }
            if let Some(h) = self.harp.as_mut() {
                // The voice's harp input is its bus output: the planes plus
                // the second source's first channel at full weight, with the
                // quadratic term.
                let own = self.bank.as_ref().and_then(|b| b.network_send(v.register, v.key));
                h.send(v.key, own, v.strike, start, &w.send[..len]);
            }
            if !alive {
                v.free();
            }
        }
    }
}

/// A voice with no mic path: its output and its second source's mean.
#[inline]
fn add_voice_to_mix(mix: &mut [f32], w: &VoiceScratch, ns: usize, len: usize) {
    for (m, s) in mix.iter_mut().zip(w.out[..len].iter()) {
        *m += s;
    }
    if ns > 0 {
        let weight = 1.0 / ns as f32;
        for c in &w.second[..ns] {
            for (m, x) in mix.iter_mut().zip(&c[..len]) {
                *m += weight * x;
            }
        }
    }
}

/// The network's (pedal, floor) per 64-frame block: max(sustain, harmonic),
/// or max(sustain, 1) when the floor is held. When the sustain falls through
/// 0.5, the floor follows the sustain for 0.3 s, which is how the harps' pedal
/// (sustain 1 while up, 0 while down) damps their network: Concert Harp with
/// the pedal down reads floor 0 for 0.3 s, then 1 again. Returns the last
/// block's pedal.
#[inline]
fn network_pedals(
    h: &mut Harp,
    block_pedals: &[PedalState],
    floors: &mut Vec<NetworkPedals>,
    blocks: GridBlocks,
    n: usize,
    sample_rate: u32,
) -> f32 {
    floors.clear();
    let mut pedal = 0.0;
    for (j, p) in block_pedals.iter().enumerate() {
        let sustain = p.damper_sustain(physics::lifecycle::SustainKind::Continuous);
        pedal = sustain.max(p.harmonic);
        let mut floor = if h.floor_held { sustain.max(1.0) } else { pedal };
        if sustain <= HARP_FLOOR_THRESHOLD && h.sustain_above {
            h.floor_countdown = (sample_rate as f32 * HARP_FLOOR_FOLLOW) as u32;
        }
        h.sustain_above = HARP_FLOOR_THRESHOLD < sustain;
        let frames = blocks.range(j, n).len() as u32;
        if h.floor_countdown > 0 {
            floor = sustain;
            h.floor_countdown -= h.floor_countdown.min(frames);
        }
        // A soft re-take holds the network's own floor down while its hold
        // runs; the reverb's smoother still follows `floor`.
        let held = h.retake_left > 0;
        h.retake_left -= h.retake_left.min(frames);
        let network_floor = if held { floor.min(RETAKE_FLOOR) } else { floor };
        floors.push(NetworkPedals {
            pedal,
            floor,
            network_floor,
            held_after: h.retake_left > 0,
            celeste: p.celeste,
            starts_grid: blocks.starts_grid(j),
        });
    }
    pedal
}
