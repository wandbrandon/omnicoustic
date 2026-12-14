//! The filters setup designs: section lists (filter specs) and the banks
//! configured from them, the mouth low-pass (a first-order Butterworth by
//! the bilinear transform), the wind factor's one-pole and the noise
//! path's 4-sample block biquads.

use super::curve::{CurveReadError, held};
use crate::filter_bank::{FilterBank, FilterChannel, Section, block_matrix, design};
use crate::flue::{Biquad, BlockBiquad};
use dsp::signal::ramp::{Exp, Linear};
use effects::eq::BandKind;
use library::instrument::organ::BandCurves;

/// One section of a filter spec: its kind, frequency (Hz), gain (dB) and Q.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpecSection {
    pub kind: BandKind,
    pub frequency: f32,
    pub gain_db: f32,
    pub q: f32,
}

/// A channel's filter: a gain and a cascade of sections.
#[derive(Debug, Clone, PartialEq)]
pub struct FilterSpec {
    pub gain: f32,
    pub sections: Vec<SpecSection>,
}

impl Default for FilterSpec {
    fn default() -> Self {
        Self { gain: 1.0, sections: Vec::new() }
    }
}

impl FilterSpec {
    /// Appends a section.
    pub fn push(&mut self, kind: BandKind, frequency: f32, gain_db: f32, q: f32) {
        self.sections.push(SpecSection { kind, frequency, gain_db, q });
    }

    /// Appends the section of a band's curves at `key`, unless its gain
    /// there is exactly 0 dB.
    pub fn push_band(&mut self, kind: BandKind, band: &BandCurves, key: f32) -> Result<(), CurveReadError> {
        let gain_db = held(&band.gain_db, key)?;
        if gain_db != 0.0 {
            self.push(kind, held(&band.frequency_hz, key)?, gain_db, held(&band.q, key)?);
        }
        Ok(())
    }
}

/// A bank of `channels` channels at `rate`, channel c from spec c mod
/// `specs.len()`, its sections designed at once (no glide): each
/// frequency capped at rate/2.001.
pub fn configure_bank(rate: f32, specs: &[FilterSpec], channels: u32, vectorized: bool) -> FilterBank {
    let mut bank = FilterBank { sample_rate: rate, channel_count: channels, channels: Vec::new(), vectorized };
    let cap = rate / 2.001;
    for c in 0..channels as usize {
        let spec = &specs[c % specs.len()];
        let n = spec.sections.len();
        let sections = spec
            .sections
            .iter()
            .map(|s| {
                let frequency = s.frequency.min(cap);
                Section {
                    kind: s.kind,
                    frequency: Exp::new(frequency),
                    q: Exp::new(s.q),
                    gain_db: Linear::new(s.gain_db),
                    gain: 1.0,
                    ramping: true,
                }
            })
            .collect();
        bank.channels.push(FilterChannel {
            gain_ramp: Exp::new(spec.gain),
            gain: spec.gain,
            crossfading: true,
            state: vec![0.0; 2 * n + 2],
            coefficients: vec![[0.0; 4]; n],
            sections,
            block_state: vec![0.0; 4 * n],
            block_coefficients: if vectorized { vec![0.0; 32 * n] } else { Vec::new() },
        });
        // Every section designed once at its value (the ramps do not move).
        bank.crossfade(c);
    }
    bank
}

/// What filters the flow at the mouth (or the reed's shallot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouthFilter {
    /// No filter.
    None = 0,
    /// A first-order low-pass at the band limit.
    LowPass = 1,
}

impl MouthFilter {
    /// The filter a pipe constant names by number: 0 none, 1 low-pass.
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::None),
            1 => Some(Self::LowPass),
            _ => None,
        }
    }
}

/// The mouth low-pass's design as the original's general Butterworth
/// design gives it for order 1: denominator and numerator, padded to
/// three taps.
pub fn mouth_filter_design(kind: MouthFilter, cutoff: f32, rate: f32) -> ([f64; 3], [f64; 3]) {
    match kind {
        MouthFilter::None => ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        MouthFilter::LowPass => {
            // The bilinear transform of the analog pole −1, prewarped by
            // k = tan(π·cutoff/rate): a one-pole low-pass of gain k/(1 + k)
            // with its zero at (1 − k)/(1 + k).
            let half = cutoff / rate;
            let wn = (half + half) as f64;
            let k = ((wn * std::f64::consts::PI) * 0.5).tan();
            let gain = k / (1.0 + k);
            let zero = (1.0 - k) / (1.0 + k);
            ([1.0, -zero, 0.0], [gain, gain, 0.0])
        }
    }
}

/// The mouth's low-pass as the voice runs it: [`mouth_filter_design`] in
/// float, the denominator stored negated.
pub fn mouth_filter(kind: MouthFilter, cutoff: f32, rate: f32) -> Biquad {
    let (den, num) = mouth_filter_design(kind, cutoff, rate);
    Biquad {
        b0: num[0] as f32,
        b1: num[1] as f32,
        b2: num[2] as f32,
        a1: -(den[1] as f32),
        a2: -(den[2] as f32),
        state: [0.0; 4],
    }
}

/// A block biquad from its coefficients (the denominator stored negated):
/// the 4-sample state-space matrix, state zero.
pub fn block_biquad(filter: Biquad) -> BlockBiquad {
    let m = block_matrix(filter.b0, filter.b1, filter.b2, -filter.a1, -filter.a2);
    let mut matrix = [0.0f32; 32];
    for (row, lanes) in m.iter().enumerate() {
        matrix[4 * row..4 * row + 4].copy_from_slice(lanes);
    }
    BlockBiquad { filter: Biquad { state: [0.0; 4], ..filter }, matrix }
}

/// An RBJ design as a biquad: gain into the numerator, denominator negated.
pub fn rbj_biquad(kind: BandKind, frequency: f32, q: f32, gain_db: f32) -> Biquad {
    let d = design(kind, frequency, q, gain_db);
    Biquad { b0: d.gain, b1: d.gain * d.b1, b2: d.gain * d.b2, a1: -d.a1, a2: -d.a2, state: [0.0; 4] }
}
