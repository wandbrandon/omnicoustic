//! The engine's parallel work. A voice renders into its own work area,
//! then diffuses towards the mics into its own buffers; a bank of the
//! string network filters its bus into its own output. Each reads only its
//! own state and read-only inputs, so it runs on any thread; the engine adds
//! the results to the shared buses in slot order.
use super::*;

/// One item of the engine's parallel work.
pub(crate) enum Job {
    Voice(VoiceJob),
    Bank(BankJob),
}

impl pool::Work for Job {
    fn run(&mut self) {
        match self {
            Job::Voice(j) => render_voice(&mut j.voice, &mut j.scratch, &j.block),
            Job::Bank(j) => j.run(),
        }
    }
}

/// A bank of the string network with this block's samples of its bus.
#[derive(Default)]
pub(crate) struct BankJob {
    pub(crate) slot: usize,
    pub(crate) bank: NetworkBank,
    pub(crate) input: Vec<f32>,
    pub(crate) output: Vec<f32>,
}

impl BankJob {
    fn run(&mut self) {
        self.output.clear();
        self.output.resize(self.input.len(), 0.0);
        self.bank.bank.process(&self.input, &mut self.output);
    }
}

/// The read-only inputs of one block that every voice shares.
#[derive(Clone)]
pub(crate) struct BlockInputs {
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Where `start` lies in its 64-frame grid block.
    pub(crate) grid: usize,
    pub(crate) sample_rate: u32,
    pub(crate) bank: Option<Arc<VoiceBank>>,
    /// Zeros, the drive of a driven voice without its own.
    pub(crate) silence: Arc<[f32]>,
    /// Per key and mic: the delay to the mic, in samples.
    pub(crate) delays: Option<Arc<[Vec<f32>]>>,
    /// Per key and soundboard group: the gain into the group.
    pub(crate) soundboard: Option<Arc<SoundboardConfig>>,
    /// The rattle pedal now, which every voice takes before its block.
    pub(crate) rattle: f32,
}

/// A voice and its work area, sent to a worker for one block.
pub(crate) struct VoiceJob {
    pub(crate) slot: usize,
    pub(crate) voice: Box<Voice>,
    pub(crate) scratch: VoiceScratch,
    pub(crate) block: BlockInputs,
}

/// Renders voice `v` for the block into `w`.
pub(crate) fn render_voice(v: &mut Voice, w: &mut VoiceScratch, b: &BlockInputs) {
    w.state = VoiceRun::Idle;
    if !v.is_live() {
        return;
    }
    let (start, end) = (b.start, b.end);
    let len = end - start;
    voice_trace::set_voice(v.order);
    // Every voice takes the rattle pedal before its block (0x10045f6a0).
    v.rattle_pedal = b.rattle;
    if let Some(r) = v.rattle.as_mut() {
        r.set_pedal(b.rattle);
    }
    let waiting = v.start.left() > 0;
    if waiting {
        v.govern_waiting(b.sample_rate);
        // The manager reads its damped level as the ramp climbs through the
        // wait, as it does after a sounding block ([`AudioEngine::mix_voices`]).
        v.damped = v.damped_now();
        v.wait_damper_noise(&mut w.planes[0][..len], &mut w.noise[..len]);
        v.start.advance(len as u32);
        v.skip_silent(len);
        if !v.onset_player.active() {
            // The voice still runs through its start delay (only the
            // resonators and the players wait), so its diffusion's
            // crossfade clock advances, and its silence counts: a voice
            // nothing holds ends in the wait (hooked on U4 Bowed, a bounce
            // the velocity curve maps to 0 ended within 1088 samples of its
            // strike, inside its 2912-sample wait, where ours ended only
            // after the wait and 1016 sounding samples, and the next strike
            // carried from it; a Blüthner Felt I C2 at velocity 1, its
            // release waiting for the note-off, lives through its flight).
            if let Some(s) = v.spatap.as_mut() {
                s.fade.skip(len);
            }
            if !v.finish(true, len) {
                w.state = VoiceRun::Ended;
            }
            return;
        }
    }
    let release = b.bank.as_ref().and_then(|b| b.key_release(v.register)).map_or(&[][..], |k| &k.samples[..]);
    let rendered = if waiting {
        v.render_waiting(&mut w.out[..len], &mut w.send[..len], &mut w.planes, &mut w.second, &mut w.noise[..len]);
        None
    } else {
        Some(v.render(
            &mut w.out[..len],
            &mut w.send[..len],
            &mut w.planes,
            &mut w.second,
            &mut w.percussion_lanes,
            &b.silence,
            &mut w.noise[..len],
            release,
            b.sample_rate,
            b.grid,
        ))
    };
    // The voice's diffusion to the mics, into its own buffers.
    let mut diffused = false;
    if let Some(delay) = &b.delays {
        let k = v.record as usize;
        let (np, ns, key) = (v.planes(), v.second_channels, v.record);
        let share = SecondShare { pan: v.second_pan, square: v.quadratic.0 };
        let groups = &v.plane_groups[..np.min(MAX_PLANES)];
        if let Some(s) = v.spatap.as_mut().filter(|s| s.filters.is_some()) {
            let gains = b.soundboard.as_ref().map_or(&[][..], |cfg| &cfg.gains[k][..]);
            for c in w.mics.iter_mut().flatten().chain(w.direct.iter_mut()) {
                c[..len].fill(0.);
            }
            s.render(
                key,
                &w.planes[..np],
                groups,
                &w.second[..ns],
                share,
                len,
                &delay[k],
                gains,
                &mut w.mics,
                &mut w.direct,
                0,
            );
            diffused = true;
        }
    }
    // A voice ends on the silence of what it sends out: its diffusion's,
    // which rings on past its own output, when it has one, as the
    // diffusion leaves it, before the mics' delays and the soundboard's
    // gains (0x10050b094 tests the planes right after 0x100465c0c; hooked
    // on U4 Bowed: a stolen key-40 voice the trial still counted 1.6 s in,
    // where ours, testing the delayed and weighted mics, had freed it, so
    // the next steal took another voice).
    let alive = match rendered {
        None => true,
        Some(Rendered::Failed) => false,
        Some(Rendered::Muted { silent }) => v.finish(silent, len),
        Some(Rendered::Sounding { silent }) => {
            let silent = if diffused { v.spatap.as_ref().is_some_and(|s| v.silence.quiet(s.peak)) } else { silent };
            v.finish(silent, len)
        }
    };
    // The voice's effects step at the end of their block.
    if end % nfx::BLOCK == 0
        && !waiting
        && let Some(n) = v.nfx.as_mut()
    {
        n.update();
    }
    w.state = VoiceRun::Rendered { alive, diffused };
}
