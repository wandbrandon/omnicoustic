//! The divisions' spatial diffuser on the division buses, configured from a
//! named style and run after the case resonance.
//! research/organ/notes/placement-spatial.md has the proofs.
//!
//! Each bus channel (division-major: division d, channel c is d·2 + c)
//! runs through its own lattice: the sample enters a ring, every section
//! {d₁, d₂, c, s} rotates the two values it reaches back to,
//! a = x[n − d₁], b = x[n − d₂]: a' = s·a + c·b, b' = b − c·a, and the
//! output is read `latency` samples back. It is the piano's per-voice
//! diffusion (`physics::spatap`): the same styles and the same lattice
//! design, whose code this reuses. Only the rotation rounds differently —
//! the organ fuses s·a into the sum where the piano fuses c·b — so the
//! organ's lattice runs its own loop here.
//!
//! The style comes from the organ (on, and which of the four named styles);
//! per division its scale is the style's times the amount, the organ's
//! response curve at the preset's mic spacing times the division's factor;
//! an amount below 0.3 also flattens the coefficients (once per channel of
//! the division, cumulatively, as the original does). Every channel's time
//! points are jittered by the organ's factor from the channel's own seed.

use dsp::signal::ring::Ring;
use library::instrument::organ::Organ;
use library::preset::organ::OrganPreset;
use library::{Boundary, Curve};
use physics::spatap::{self as sp, Filter};

/// The four styles of the source's table, in the organ's 1-based order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialStyle {
    Default,
    Dry,
    Heavy,
    Ultra,
}

/// One style as the table holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleValues {
    /// Seconds per unit of the triples' times.
    pub scale: f32,
    /// Triples: time a, time b, coefficient.
    pub values: Vec<f32>,
    pub jitter: f32,
    pub seed: u32,
}

impl SpatialStyle {
    /// The organ's style number: 1 default, 2 dry, 3 heavy, 4 ultra; any
    /// other is "default".
    pub fn from_number(n: u32) -> Self {
        match n {
            2 => Self::Dry,
            3 => Self::Heavy,
            4 => Self::Ultra,
            _ => Self::Default,
        }
    }

    /// The style's table entry.
    pub fn values(self) -> StyleValues {
        match self {
            Self::Default => StyleValues {
                scale: sp::DEFAULT_SCALE,
                values: sp::DEFAULT_VALUES.to_vec(),
                jitter: sp::DEFAULT_JITTER,
                seed: sp::DEFAULT_SEED,
            },
            Self::Dry => StyleValues {
                scale: sp::DRY_SCALE,
                values: sp::DRY_VALUES.to_vec(),
                jitter: sp::DRY_JITTER,
                seed: sp::DRY_SEED,
            },
            Self::Heavy => StyleValues {
                scale: sp::HEAVY_SCALE,
                values: sp::HEAVY_VALUES.to_vec(),
                jitter: sp::HEAVY_JITTER,
                seed: sp::HEAVY_SEED,
            },
            Self::Ultra => StyleValues {
                scale: sp::ULTRA_SCALE,
                values: sp::ULTRA_VALUES.to_vec(),
                jitter: sp::ULTRA_JITTER,
                seed: sp::ULTRA_SEED,
            },
        }
    }
}

/// What the lattices of a bus are designed from (the configure's style
/// record): one scale per channel (the last repeats), shared triples and
/// jitter, one seed per channel (past the last, the last plus the
/// channel).
#[derive(Debug, Clone, PartialEq)]
pub struct BusStyle {
    pub sample_rate: f32,
    pub channels: usize,
    pub scales: Vec<f32>,
    pub values: Vec<f32>,
    pub jitter: f32,
    pub seeds: Vec<u32>,
}

/// One channel's lattice and its ring.
#[derive(Debug, Clone)]
pub struct Lattice {
    pub filter: Filter,
    ring: Ring<f32>,
}

impl Lattice {
    /// A silent lattice for `filter`: its ring the smallest power of two
    /// past the latency.
    pub fn new(filter: Filter) -> Self {
        let ring = Ring::new(filter.latency as usize);
        Lattice { filter, ring }
    }

    /// One sample.
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        self.ring.set(x);
        for &(d1, d2, c, s) in &self.filter.pairs {
            let (d1, d2) = (d1 as usize, d2 as usize);
            let a = self.ring.past(d1);
            let b = self.ring.past(d2);
            *self.ring.past_mut(d1) = s.mul_add(a, b * c);
            *self.ring.past_mut(d2) = (-c).mul_add(a, b);
        }
        let y = self.ring.past(self.filter.latency as usize);
        self.ring.advance();
        y
    }
}

/// The lattices of one bus, one per channel.
#[derive(Debug, Clone)]
pub struct SpatialDiffuser {
    pub lattices: Vec<Lattice>,
}

/// Why the diffuser cannot be set up.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SpatialError {
    #[error("the organ's diffuser lacks {0}")]
    Data(&'static str),
}

/// The response curve's amount at the preset's mic spacing, as prepare
/// reads it (Curve::eval mode 3).
fn amount(curve: &Curve, spacing: f32) -> f32 {
    curve.at_divided(spacing, Boundary::Clamp)
}

/// Flattens every coefficient (each triple's third value) to
/// sign·|c|^(1/k), or to 0 when k < 0.001.
fn flatten(values: &mut [f32], k: f32) {
    for c in values.iter_mut().skip(2).step_by(3) {
        *c = if f64::from(k) < 0.001 {
            0.0
        } else {
            let v = c.abs().powf(1.0 / k);
            if 0.0 <= *c { v } else { -v }
        };
    }
}

impl SpatialDiffuser {
    /// The diffuser of a bus of `divisions` × `channels` channels (prepare
    /// or `None` when the organ has it off.
    pub fn new(
        organ: &Organ,
        preset: &OrganPreset,
        divisions: usize,
        channels: usize,
        sample_rate: f32,
    ) -> Result<Option<Self>, SpatialError> {
        let u = &organ.diffuser;
        if !u.on {
            return Ok(None);
        }
        let style = SpatialStyle::from_number(u.style).values();
        let a = amount(&u.response, preset.output.mic_spacing);
        let count = divisions * channels;
        let mut scales = vec![0.0; count];
        let mut values = style.values;
        for d in 0..divisions {
            let factor = *u.division_amounts.get(d).ok_or(SpatialError::Data("a factor per division"))?;
            let g = a * factor;
            let scale = style.scale * g;
            let k = g / 0.3;
            for c in 0..channels {
                scales[d * channels + c] = scale;
                if k < 1.0 && values.len() > 2 {
                    flatten(&mut values, k);
                }
            }
        }
        if u.seeds.is_empty() {
            return Err(SpatialError::Data("its seeds"));
        }
        let bus = BusStyle { sample_rate, channels: count, scales, values, jitter: u.jitter, seeds: u.seeds.clone() };
        Ok(Some(Self::configure(&bus)))
    }

    /// The lattices of `style`.
    pub fn configure(style: &BusStyle) -> Self {
        let lattices = (0..style.channels)
            .map(|i| {
                let scale = style.scales.get(i).or(style.scales.last()).copied().unwrap_or(0.0);
                let seed = match style.seeds.get(i) {
                    Some(&s) => s,
                    None => style.seeds.last().copied().unwrap_or(0).wrapping_add(i as u32),
                };
                let s = sp::Style::new(scale, style.values.clone(), style.jitter);
                Lattice::new(sp::design(&s, style.sample_rate, seed))
            })
            .collect();
        SpatialDiffuser { lattices }
    }

    /// Silences every ring, the counters kept, when the buses fall silent.
    pub fn clear(&mut self) {
        for l in &mut self.lattices {
            l.ring.clear();
        }
    }

    /// A bus of one channel per lattice, `frames` per channel one after
    /// the other, in place.
    pub fn process(&mut self, bus: &mut [f32], frames: usize) {
        if frames == 0 || bus.len() != self.lattices.len() * frames {
            return;
        }
        for (lattice, channel) in self.lattices.iter_mut().zip(bus.chunks_exact_mut(frames)) {
            for x in channel {
                *x = lattice.tick(*x);
            }
        }
    }
}
