//! The divisions' buses: the pipes are summed into one delay line per
//! division output channel, which is read out each block; the organ case
//! adds its resonance; the division EQ and gain follow.
//!
//! **The case resonance** (a send node, configured per division): each
//! division channel feeds three feedback comb filters,
//! delay lines whose read-out is fed back into themselves at the comb's
//! delay with gain g:
//!
//!   yᵢ\[n\] = g·(x[n − Dᵢ] + yᵢ[n − Dᵢ]),   out = x·dry(p) + p·Σᵢ yᵢ.
//!
//! The delays are the organ's per-division times (milliseconds) — two of
//! them scaled by the division's Box Factor — and g its per-division
//! feedback, clamped to [0, 0.999]; a comb shorter than one block is left
//! out. The Box Presence p sets the wet level p and the dry level, the
//! curve (0, 1) (0.5, 1) (0.85, 0.9) (1, 0.8). It runs whether the reverb
//! is on or off, which is the slowly decaying part of the dry render
//! (research/organ/notes/engine-port.md).
//!
//! **The send bus** (bus B: its own lines, nodes and EQ bank), rendered
//! while the reverb's room is on: every pipe at
//! its send gain into lines of its own, then the same case resonance and
//! spatial diffuser and division EQ as the dry bus; the room convolves its sum
//! (research/organ/notes/reverb-noise.md).
//!
//! **The noise lines** (one set for the dry bus, one for the send): the action and ambient
//! noises are mixed into one line per output channel on each bus, read into
//! the reference division's channels after its EQ.

use dsp::math::db_to_gain;
use dsp::signal::ramp::Exp;
use library::instrument::organ::Organ;
use library::preset::organ::OrganPreset;
use library::{Boundary, Curve};

use crate::delay_line::DelayLine;
use crate::filter_bank::{FilterBank, FilterChannel, SectionSpec, kind_from_code};

use super::noise::NoiseLines;
use super::placement::REFERENCE_DIVISION;
use super::setup::SetupError;
use super::spatial::SpatialDiffuser;
use super::voices::Voices;

/// A delay line of `block`-frame blocks that holds delays up to
/// `longest`: chunks of four blocks,
/// enough for the longest delay plus a block, every sub-block silent.
pub fn delay_line(block: u32, longest: u32) -> DelayLine {
    let chunk_length = 4 * block;
    let chunks = (longest + 5 * block - 1) / chunk_length;
    let size = chunks * chunk_length;
    DelayLine {
        block,
        chunk_length,
        size,
        position: 0,
        samples: vec![0.0; size as usize],
        silent: vec![0x000f; chunks as usize],
    }
}

/// One division channel's case resonance.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseResonance {
    /// The three combs' delays (0: left out), samples.
    pub delays: [u32; 3],
    /// Their feedback gain.
    pub feedback: [f32; 3],
    pub lines: [DelayLine; 3],
    /// The dry and wet levels.
    pub dry: f32,
    pub wet: f32,
    /// The combs' block (the node's three-channel buffer).
    pub combs: [Vec<f32>; 3],
}

impl CaseResonance {
    /// The send node's configuration for division `division`.
    /// `times_ms` are the organ's three comb times for the division and
    /// `feedback` its gain; `factor` the Box Factor, `presence` the Box
    /// Presence.
    pub fn new(times_ms: [f32; 3], feedback: f32, factor: f32, presence: f32, sample_rate: f32, block: u32) -> Self {
        let per_ms = sample_rate as f64 * 0.001;
        // fcvtau: to unsigned, rounded half away from zero.
        let samples = |x: f64| x.round() as u32;
        let d0 = samples(per_ms * factor as f64 * times_ms[0] as f64);
        let d1 = samples(per_ms * factor as f64 * times_ms[1] as f64);
        let d2 = samples(per_ms * times_ms[2] as f64);
        let keep = |d: u32| if block < d { d } else { 0 };
        let delays = [keep(d0), keep(d1), keep(d2)];
        let g = feedback.clamp(0.0, 0.999);
        let g = if delays.iter().any(|&d| d != 0) { g } else { 0.0 };
        let p = presence.clamp(0.0, 1.0);
        let dry = Curve { knots: vec![0.0, 0.5, 0.85, 1.0], values: vec![1.0, 1.0, 0.9, 0.8] };
        let wet = Curve { knots: vec![0.0, 0.5, 1.0], values: vec![0.0, 0.5, 1.0] };
        CaseResonance {
            delays,
            feedback: [g; 3],
            lines: delays.map(|d| delay_line(block, d)),
            dry: dry.at_divided(p, Boundary::Clamp),
            wet: wet.at_divided(p, Boundary::Clamp),
            combs: std::array::from_fn(|_| vec![0.0; block as usize]),
        }
    }

    /// One block of one bus channel, in place.
    pub fn process(&mut self, x: &mut [f32]) {
        for i in 0..3 {
            if self.delays[i] != 0 {
                self.lines[i].add(self.feedback[i], x, self.delays[i]);
            }
        }
        for i in 0..3 {
            self.combs[i].fill(0.0);
            self.lines[i].read_block(&mut self.combs[i], true);
            if self.delays[i] != 0 {
                self.lines[i].add(self.feedback[i], &self.combs[i], self.delays[i]);
            }
        }
        for v in x.iter_mut() {
            *v *= self.dry;
        }
        for comb in &mut self.combs {
            for v in comb.iter_mut() {
                *v *= self.wet;
            }
        }
        for comb in &self.combs {
            for (v, c) in x.iter_mut().zip(comb) {
                *v += *c;
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.lines.iter().all(|l| l.silent.iter().all(|&s| s == 0x000f))
    }
}

/// The divisions' dry bus.
#[derive(Debug)]
pub struct DivisionBuffers {
    pub divisions: usize,
    /// Output channels per division (2).
    pub channels: usize,
    pub block: usize,
    /// Per division channel (division-major): its line.
    pub lines: Vec<DelayLine>,
    pub resonance: Vec<CaseResonance>,
    /// The spatial diffuser after the resonance, when the organ has it on.
    pub diffuser: Option<SpatialDiffuser>,
    /// The division EQ and gain, one channel per bus channel.
    pub eq: FilterBank,
    /// The bus: divisions × channels × block, channel after channel.
    pub bus: Vec<f32>,
    /// The reverb send bus, while the room is on.
    pub send: Option<SendBus>,
    /// The noises' lines, when the noises are placed.
    pub noise: Option<NoiseLines>,
    /// Nothing sounded and every line ran empty: the stages are skipped.
    pub silent: bool,
    pipe_block: Vec<f32>,
}

/// The reverb send bus: the dry bus's stages on the pipes' send.
#[derive(Debug, Clone)]
pub struct SendBus {
    pub lines: Vec<DelayLine>,
    pub resonance: Vec<CaseResonance>,
    /// The send bus's own spatial diffuser, configured like the dry bus's,
    /// so with the same lattices.
    pub diffuser: Option<SpatialDiffuser>,
    pub eq: FilterBank,
    pub bus: Vec<f32>,
}

/// One pipe channel into a bus line at its gain: at once while the gain
/// holds, else sample by sample through the gain's ramp.
fn mix_pipe(line: &mut DelayLine, gain: &mut Exp, input: &[f32], delay: u32, scratch: &mut [f32]) {
    if gain.count == 0 {
        line.add(gain.value, input, delay);
    } else {
        scratch.fill(0.0);
        for (y, x) in scratch.iter_mut().zip(input) {
            *y = gain.next() * *x;
        }
        line.add(1.0, scratch, delay);
    }
}

impl DivisionBuffers {
    pub fn new(
        organ: &Organ,
        preset: &OrganPreset,
        voices: &Voices,
        sample_rate: f32,
        block: usize,
    ) -> Result<Self, super::EngineError> {
        let divisions = preset.divisions.len().min(super::setup::KEYBOARDS);
        let channels = 2;
        let mut longest = vec![0u32; divisions * channels];
        for pipe in &voices.pipes {
            for (c, delays) in pipe.delays.iter().enumerate() {
                for &d in delays {
                    let at = pipe.division * channels + c;
                    longest[at] = longest[at].max(d);
                }
            }
        }
        let lines = longest.iter().map(|&d| delay_line(block as u32, d)).collect();
        let case = &organ.case;
        let table = |row: usize, d: usize| case.comb_times_ms.get(row).and_then(|r| r.get(d)).copied().unwrap_or(0.0);
        let feedback = |d: usize| case.feedback.get(d).copied().unwrap_or(0.0);
        let mut resonance = Vec::new();
        for (d, division) in preset.divisions.iter().take(divisions).enumerate() {
            for _ in 0..channels {
                resonance.push(CaseResonance::new(
                    [table(0, d), table(1, d), table(2, d)],
                    feedback(d),
                    division.box_factor,
                    division.box_presence,
                    sample_rate,
                    block as u32,
                ));
            }
        }
        let eq = division_eq(preset, divisions, channels, sample_rate)?;
        let diffuser = SpatialDiffuser::new(organ, preset, divisions, channels, sample_rate)?;
        let send = preset.reverb.on.then(|| SendBus {
            lines: longest.iter().map(|&d| delay_line(block as u32, d)).collect(),
            resonance: resonance.clone(),
            diffuser: diffuser.clone(),
            eq: eq.clone(),
            bus: vec![0.0; divisions * channels * block],
        });
        Ok(DivisionBuffers {
            divisions,
            channels,
            block,
            lines,
            resonance,
            diffuser,
            eq,
            bus: vec![0.0; divisions * channels * block],
            send,
            noise: None,
            silent: false,
            pipe_block: vec![0.0; block],
        })
    }

    /// One block: every active pipe into the lines, single-threaded, in
    /// active-list order; the read-out; the case resonance; the spatial
    /// diffuser; the EQ.
    pub fn render(&mut self, voices: &mut Voices) {
        let block = self.block;
        let noises = self.noise.as_ref().is_some_and(|n| n.active);
        let sources = voices.active.len() + usize::from(noises);
        if sources != 0 {
            self.silent = false;
        }
        for &i in &voices.active {
            let pipe = &mut voices.pipes[i];
            let out = &pipe.generator.output;
            for c in 0..self.channels {
                let at = pipe.division * self.channels + c;
                for k in 0..out.channels as usize {
                    let (input, delay) = (out.channel(k), pipe.delays[c][k]);
                    mix_pipe(&mut self.lines[at], &mut pipe.dry[c][k], input, delay, &mut self.pipe_block);
                    if let Some(send) = &mut self.send {
                        mix_pipe(&mut send.lines[at], &mut pipe.send[c][k], input, delay, &mut self.pipe_block);
                    }
                }
            }
        }
        self.bus.fill(0.0);
        if let Some(send) = &mut self.send {
            send.bus.fill(0.0);
        }
        if self.silent {
            return;
        }
        for (ch, line) in self.lines.iter_mut().enumerate() {
            line.read_block(&mut self.bus[ch * block..(ch + 1) * block], true);
        }
        for (ch, resonance) in self.resonance.iter_mut().enumerate() {
            resonance.process(&mut self.bus[ch * block..(ch + 1) * block]);
        }
        if let Some(send) = &mut self.send {
            for (ch, (line, resonance)) in send.lines.iter_mut().zip(&mut send.resonance).enumerate() {
                let x = &mut send.bus[ch * block..(ch + 1) * block];
                line.read_block(x, true);
                resonance.process(x);
            }
        }
        if let Some(diffuser) = &mut self.diffuser {
            diffuser.process(&mut self.bus, block);
        }
        if let Some(send) = &mut self.send
            && let Some(diffuser) = &mut send.diffuser
        {
            diffuser.process(&mut send.bus, block);
        }
        for ch in 0..self.lines.len() {
            self.eq.process(ch, &mut self.bus[ch * block..(ch + 1) * block], true);
        }
        if let Some(send) = &mut self.send {
            for ch in 0..send.lines.len() {
                send.eq.process(ch, &mut send.bus[ch * block..(ch + 1) * block], true);
            }
        }
        if let Some(noise) = &mut self.noise {
            let first = REFERENCE_DIVISION * self.channels;
            for (i, line) in noise.dry.iter_mut().enumerate() {
                line.read_block(&mut self.bus[(first + i) * block..(first + i + 1) * block], true);
            }
            if let Some(send) = &mut self.send {
                for (i, line) in noise.send.iter_mut().enumerate() {
                    line.read_block(&mut send.bus[(first + i) * block..(first + i + 1) * block], true);
                }
            }
        }
        if sources == 0 {
            let peak_of = |bus: &[f32]| bus.iter().fold(0.0f32, |m, &x| if x.abs() > m { x.abs() } else { m });
            let send_peak = self.send.as_ref().map_or(0.0, |s| peak_of(&s.bus));
            let peak = peak_of(&self.bus).max(send_peak);
            let lines_empty = |lines: &[DelayLine]| lines.iter().all(|l| l.silent.iter().all(|&s| s == 0x000f));
            let empty = lines_empty(&self.lines)
                && self.resonance.iter().all(CaseResonance::is_empty)
                && self
                    .send
                    .as_ref()
                    .is_none_or(|s| lines_empty(&s.lines) && s.resonance.iter().all(CaseResonance::is_empty))
                && self.noise.as_ref().is_none_or(NoiseLines::is_empty);
            if peak < 1e-6 && empty {
                let eqs = std::iter::once(&mut self.eq).chain(self.send.as_mut().map(|s| &mut s.eq));
                for c in eqs.flat_map(|eq| eq.channels.iter_mut()) {
                    c.state.fill(0.0);
                    c.block_state.fill(0.0);
                }
                let send_diffuser = self.send.as_mut().and_then(|s| s.diffuser.as_mut());
                for diffuser in self.diffuser.iter_mut().chain(send_diffuser) {
                    diffuser.clear();
                }
                self.silent = true;
            }
        }
    }

    /// Division `d`'s channel `c` of the last block.
    pub fn channel(&self, d: usize, c: usize) -> &[f32] {
        let at = (d * self.channels + c) * self.block;
        &self.bus[at..at + self.block]
    }

    /// Division `d`'s channel `c` of the send bus's last block, while the
    /// room is on.
    pub fn send_channel(&self, d: usize, c: usize) -> Option<&[f32]> {
        let at = (d * self.channels + c) * self.block;
        self.send.as_ref().map(|s| &s.bus[at..at + self.block])
    }
}

/// The division EQ and gain as a filter bank (configured
/// with the division's three sections and its gain, then designed on the
/// first block by the bank's crossfade): one bank channel per bus channel.
fn division_eq(
    preset: &OrganPreset,
    divisions: usize,
    channels: usize,
    sample_rate: f32,
) -> Result<FilterBank, SetupError> {
    let mut bank = FilterBank {
        sample_rate,
        channel_count: (divisions * channels) as u32,
        channels: Vec::new(),
        vectorized: true,
    };
    for (d, division) in preset.divisions.iter().take(divisions).enumerate() {
        let spec = division
            .eq
            .iter()
            .map(|band| {
                let kind = kind_from_code(band.kind as u32).map_err(|kind| SetupError::EqKind { division: d, kind })?;
                Ok(SectionSpec { kind, frequency: band.frequency, gain_db: band.gain_db, q: band.q })
            })
            .collect::<Result<Vec<SectionSpec>, SetupError>>()?;
        for _ in 0..channels {
            bank.channels.push(FilterChannel::configured(sample_rate, db_to_gain(division.gain_db), &spec));
        }
    }
    Ok(bank)
}
