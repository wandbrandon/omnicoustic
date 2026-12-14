//! The reed's auxiliary excitation: closure grains, retriggered at each
//! rising zero crossing of the tongue's opening, through a bank of
//! resonances whose gains drift on slow oscillators.

use dsp::signal::ramp::Exp;

use super::ReedVoice;
use crate::audio::AudioBuf;

use super::bank::OscillatorBank;
use crate::filter_bank::FilterBank;
use crate::flue::setup::filters::FilterSpec;

/// The auxiliary excitation the reed has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuxMode {
    /// No auxiliary excitation.
    #[default]
    None = 0,
    /// The flow itself through the resonance bank.
    FlowTap = 2,
    /// Closure grains through the resonance bank.
    ClosureGrains = 3,
}

/// The auxiliary excitation's state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClosureGrains {
    pub mode: AuxMode,
    /// The resonance bank the grains pass through (one channel).
    pub filter: FilterBank,
    /// The gain ramp's length in samples and its target while sounding.
    pub attack_frames: u32,
    pub gain: f32,
    pub gain_ramp: Exp,
    /// The read position in the grain table of each grain sounding.
    pub active: Vec<u32>,
    /// The grain.
    pub table: Vec<f32>,
    /// One slow oscillator bank per resonance.
    pub banks: Vec<OscillatorBank>,
    /// The grains' samples for the block, one channel at the internal rate.
    pub buffer: AudioBuf,
    /// The drift's depth, the samples between retunes and the countdown to
    /// the next.
    pub modulation_depth: f32,
    pub update_period: u32,
    pub countdown: u32,
    /// The resonance bank's design: each section's gain follows its
    /// oscillator bank.
    pub spec: FilterSpec,
}

impl ClosureGrains {
    /// The resonance bank at its design, with each section's frequency,
    /// gain and Q gliding to the spec over about 1/560 s (at once with
    /// `glide` off): the original's `FilterBank::configure` on a bank
    /// that already has this shape.
    pub fn retune(&mut self, sample_rate: f32, glide: bool) {
        let bank = &mut self.filter;
        bank.sample_rate = sample_rate;
        let spec = &self.spec;
        let Some(channel) = bank.channels.first_mut() else { return };
        debug_assert_eq!(channel.sections.len(), spec.sections.len(), "a retune keeps the bank's shape");
        if channel.sections.len() != spec.sections.len() {
            return;
        }
        // The bank's crossfade rate 1/70 over 8, as whole samples.
        let frames = if glide { ((sample_rate * CROSSFADE_RATE) * 0.125) as u32 as f32 } else { 0.0 };
        channel.gain_ramp.set(spec.gain, frames);
        channel.crossfading = true;
        let cap = (f64::from(sample_rate) / 2.001) as f32;
        for (section, s) in channel.sections.iter_mut().zip(&spec.sections) {
            let frequency = s.frequency.min(cap);
            section.kind = s.kind;
            section.frequency.set(frequency, frames);
            section.gain_db.set_frames(s.gain_db, frames);
            section.q.set(s.q, frames);
            section.ramping = true;
        }
    }
}

/// 1/70, the filter bank's crossfade rate.
pub const CROSSFADE_RATE: f32 = 1.0 / 70.0;

impl ReedVoice {
    /// One sample of the closure grains: a closure starts a grain at the
    /// table's first sample; the grains sounding are summed, scaled by the
    /// gain ramp (up at the note-on, down at the note-off), and the
    /// resonance bank's gains drift on their oscillators, retuned every
    /// update period.
    pub(super) fn grain_sample(&mut self, n: usize, closure: bool) {
        let sample_rate = self.sample_rate;
        let (now, on, off) = (self.clock.now, self.clock.on, self.clock.off);
        let g = &mut self.grains;
        if closure {
            g.active.push(0);
        }
        let len = g.table.len() as u32;
        let table = &g.table;
        let mut sum = 0.0f32;
        g.active.retain_mut(|at| {
            if *at >= len {
                return false;
            }
            sum += table[*at as usize];
            *at += 1;
            true
        });
        if now == on {
            g.gain_ramp.set(g.gain, g.attack_frames as f32);
        } else if now == off {
            g.gain_ramp.set(0.0, g.attack_frames as f32);
        }
        g.buffer.data[n] = g.gain_ramp.next() * sum;
        g.countdown = g.countdown.wrapping_sub(1);
        if g.countdown == 0 {
            g.countdown = g.update_period;
            let depth = g.modulation_depth;
            for (j, bank) in g.banks.iter_mut().enumerate() {
                let sum = bank.weighted_sum();
                bank.rotate();
                if let Some(section) = g.spec.sections.get_mut(j) {
                    section.gain_db = (depth + depth) * sum;
                }
            }
            g.retune(sample_rate, true);
        } else {
            for bank in &mut g.banks {
                bank.rotate();
            }
        }
    }
}
