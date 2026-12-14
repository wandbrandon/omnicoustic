//! The synthesised per-key percussion (sample-library type 1). Models
//! without recorded hammer samples (the built-in Steinway D among them)
//! describe them in a recipe list, and the instrument builds the samples at
//! load:
//!
//! * Sources: each kind of sample lists its keys, its recipes and a
//!   variant count. For each listed key the recipe for the key makes
//!   `variants` sources, variant `v` adding `v` to the seed ([`sources`]).
//! * Synthesis ([`synthesize`]): an inverse two-channel wavelet transform
//!   whose detail bands are coloured noise. For band `k` (coarsest first)
//!   at length `m` (the sample length halved `k` times, rounding up), `m / 2`
//!   uniform draws of the engine's xorshift128 (seeded by three LCG steps)
//!   minus 0.5, the first replaced by the impulse value, are weighted by
//!   `exp(-d·r·i)`, run through the band's IIR filter, weighted by
//!   `exp(-d·(1-r)·i)` and scaled to the band's energy and gain. The
//!   approximation (even samples) and the band (odd samples) are smoothed
//!   with the 7- and 9-tap synthesis filters (centred FIR over a
//!   whole-sample mirror) and summed.
//! * Then the recipe's parametric equalizer (`effects::eq`, bands of
//!   (freq, gain dB, Q, kind)), sin² fades of 0.5 ms and 10 ms, and a peak
//!   normalisation to the recipe's level.
//! * The loader resamples the result to the engine rate.
//!
//! Type 1 feeds the percussion players, type 11 the onset player
//! (`physics::key_release::Onset`).
use crate::Error;
use dsp::math::db_to_gain;
use effects::eq::{BandKind, BandSpec, EqSpec, ParametricEq};
use library::instrument::{NoiseRecipe, SampleRecipes};
use library::{Curve, Instrument};

/// The approximation's synthesis filter.
const EVEN: [f32; 7] = [-0.0625, 0.0, 0.5625, 1.0, 0.5625, 0.0, -0.0625];
/// The detail band's synthesis filter.
const ODD: [f32; 9] = [-0.015625, 0.0, 0.125, 0.25, -0.71875, 0.25, 0.125, 0.0, -0.015625];

/// The sources of one kind of sample: (key, variant, recipe) for each
/// listed key with a recipe, the seed raised by the variant.
pub fn sources(r: &SampleRecipes) -> Vec<(u32, u32, NoiseRecipe)> {
    let mut samples = Vec::new();
    for &k in &r.keys {
        if let Some(recipe) = r.recipes.iter().find(|r| r.key == k) {
            for v in 0..r.variants {
                let mut recipe = recipe.clone();
                recipe.seed = recipe.seed.wrapping_add(v);
                samples.push((k, v, recipe));
            }
        }
    }
    samples
}

/// `y[n] = (Σ b[k]·x[n−k] − Σ a[k]·y[n−k]) / a[0]`, values below 1e-20
/// flushed before the division.
fn iir(b: &[f32], a: &[f32], x: &[f32]) -> Vec<f32> {
    let inv = 1.0 / a[0];
    let flush = |acc: f32| inv * if 1e-20 <= acc.abs() { acc } else { 0.0 };
    let split = b.len().max(a.len()).min(x.len());
    let mut y = vec![0f32; x.len()];
    // The first max(b, a) samples: every tap there is, fused.
    for n in 0..split {
        let mut acc = b[0] * x[n];
        for (k, bk) in b.iter().enumerate().skip(1).take(n) {
            acc = x[n - k].mul_add(*bk, acc);
        }
        for (k, ak) in a.iter().enumerate().skip(1).take(n) {
            acc = (-y[n - k]).mul_add(*ak, acc);
        }
        y[n] = flush(acc);
    }
    // After them the b taps after the first sum in the order of `ordered_sum`.
    for n in split..x.len() {
        let mut acc = dsp::math::ordered_sum(b[0] * x[n], b[1..].iter().copied().zip(x[..n].iter().rev().copied()));
        for k in 1..a.len() {
            acc = (-y[n - k]).mul_add(a[k], acc);
        }
        y[n] = flush(acc);
    }
    y
}

/// Centred odd-length FIR over a whole-sample symmetric mirror. Each
/// output adds its taps in order, `h[0]` first; only the outputs within
/// `L / 2` of an end read the mirror.
fn smooth<const L: usize>(h: &[f32; L], x: &mut [f32]) {
    let n = x.len();
    let half = L / 2;
    let mirrored = |i: isize| -> f32 {
        let j = if i < 0 {
            -i
        } else if i as usize >= n {
            2 * (n as isize - 1) - i
        } else {
            i
        };
        x.get(j.clamp(0, n as isize - 1) as usize).copied().unwrap_or(0.0)
    };
    let edge = |i: usize| {
        h.iter().enumerate().fold(0f32, |acc, (k, hk)| acc + hk * mirrored(i as isize + half as isize - k as isize))
    };
    let interior = half..n.saturating_sub(half).max(half);
    let mut y = Vec::with_capacity(n);
    y.extend((0..interior.start.min(n)).map(edge));
    y.extend(x.windows(L).map(|w| h.iter().zip(w.iter().rev()).fold(0f32, |acc, (hk, v)| acc + hk * v)));
    y.extend((interior.end.max(y.len())..n).map(edge));
    x.copy_from_slice(&y);
}

fn decay_weights(x: &mut [f32], e: f32) {
    let mut g = 1f32;
    for v in x.iter_mut() {
        *v *= g;
        let next = e * g;
        g = if (next.abs() as f64) < 1e-15 { 0.0 } else { next };
    }
}

/// The sample at the recipe's rate.
pub fn synthesize(r: &NoiseRecipe) -> Vec<f32> {
    let total = ((r.rate * r.duration).ceil() as usize).max(16);
    let mut out = vec![0f32; total];
    for k in (0..r.gains.len()).rev() {
        let mut m = total;
        for _ in 0..k {
            m = m.div_ceil(2);
        }
        let d = m - m.div_ceil(2);
        let band = &r.bands[k];
        // Engine xorshift128 seeded by three LCG steps.
        let mut rng = dsp::rng::Xorshift128::seeded(r.seed);
        let mut noise: Vec<f32> = Vec::from_fn(d, |_| rng.centred());
        if let Some(v) = noise.first_mut() {
            *v = r.impulse;
        }
        let pre = band.decay * r.pre_decay;
        decay_weights(&mut noise, (-(band.decay * r.pre_decay)).exp());
        let mut y = iir(&band.numerator, &band.denominator, &noise);
        decay_weights(&mut y, (-(band.decay - pre)).exp());
        let energy: f32 = y.iter().map(|v| v * v).sum();
        let scale = band.energy / energy.sqrt();
        let gain = db_to_gain(r.gains[k]);
        for v in &mut y {
            *v = *v * scale * gain;
        }
        let mut even = vec![0f32; m];
        for i in 0..=(m - 1) / 2 {
            even[2 * i] = out[i];
        }
        let mut odd = vec![0f32; m];
        for (i, v) in y.iter().enumerate() {
            odd[2 * i + 1] = *v;
        }
        smooth(&EVEN, &mut even);
        smooth(&ODD, &mut odd);
        for i in 0..m {
            out[i] = even[i] + odd[i];
        }
    }
    let mut eq = ParametricEq::new(r.rate, 1);
    let spec = EqSpec {
        master_gain: 1.0,
        bands: r
            .equalizer
            .iter()
            .map(|b| BandSpec::new(BandKind::from_stored(b.kind), b.frequency, b.gain_db, b.q))
            .collect(),
        zero_gain_without_gain_control: false,
    };
    eq.configure(r.rate, 1, &spec, effects::eq::Ramp::Jump);
    let mut buf = vec![out];
    eq.process(&mut buf);
    let mut out = buf.pop().unwrap_or_default();
    let n = out.len();
    let fade_in = ((r.rate * 0.0005).ceil() as usize).min(n);
    for i in 0..fade_in {
        let s = ((i + 1) as f64 * std::f64::consts::PI / (2 * fade_in) as f64).sin();
        out[i] = (s * s * out[i] as f64) as f32;
    }
    let fade_out = ((r.rate * 0.01).ceil() as usize).min(n);
    for i in 0..fade_out {
        let s = ((i + 1) as f64 * std::f64::consts::PI / (2 * fade_out) as f64).sin();
        out[n - 1 - i] = (s * s * out[n - 1 - i] as f64) as f32;
    }
    let peak = out.iter().fold(0f32, |p, v| if p < v.abs() { v.abs() } else { p });
    if peak > 0.0 {
        let g = r.peak / peak;
        for v in &mut out {
            *v *= g;
        }
    }
    out
}

/// A model curve's components at `x`, ends clamped.
fn curve_at(c: &Curve, x: f32, what: &'static str) -> Result<Vec<f32>, Error> {
    c.row_at(x).map_err(|error| Error::ModelCurve { what, error })
}

/// A model curve's first component at `x`.
fn scalar_at(c: &Curve, x: f32, what: &'static str) -> Result<f32, Error> {
    curve_at(c, x, what)?.first().copied().ok_or(Error::EmptyModelCurve(what))
}

fn preset_curve_at(c: &Curve, x: f32, what: &'static str) -> Result<f32, Error> {
    c.at(x, library::Boundary::Clamp).map_err(|error| Error::PresetCurve { what, error })
}

/// The samples of `recipes` at `sample_rate` (synthesised in parallel), or
/// `None` when they make none.
pub(crate) fn bank(recipes: &SampleRecipes, sample_rate: u32) -> Option<engine::percussion::Bank> {
    let samples = sources(recipes);
    if samples.is_empty() {
        return None;
    }
    // One sample per task: the fast cores take more of them.
    use rayon::prelude::*;
    let rendered: Vec<(u32, u32, std::sync::Arc<[f32]>)> = samples
        .par_iter()
        .map(|(k, v, r)| {
            // The recipe's debug text holds its exact values.
            let mut h = effects::cache::Hasher::new();
            h.bytes(format!("{r:?}").as_bytes()).bytes(&sample_rate.to_le_bytes());
            let y = effects::cache::signal("percsample", &h, || {
                let x = synthesize(r);
                let n = ((x.len() as f64) * sample_rate as f64 / r.rate as f64).round() as usize;
                // The resampler's own cache would keep a second copy.
                let mut y = if r.rate == sample_rate as f32 {
                    x
                } else {
                    dsp::resample::polyphase::Resampler::new(sample_rate as f32 / r.rate, 10).process(&x, 1)
                };
                y.truncate(n);
                y
            });
            (*k, *v, std::sync::Arc::from(y))
        })
        .collect();
    let mut keys: Vec<u32> = rendered.iter().map(|(k, _, _)| *k).collect();
    keys.sort_unstable();
    keys.dedup();
    let variants = keys
        .iter()
        .map(|&k| {
            let mut v: Vec<_> =
                rendered.iter().filter(|(kk, _, _)| *kk == k).map(|(_, v, x)| (*v, x.clone())).collect();
            v.sort_by_key(|(i, _)| *i);
            v.into_iter().map(|(_, x)| x).collect()
        })
        .collect();
    Some(engine::percussion::Bank { keys, variants })
}

/// The first sample `recipes` make (its first key's first variant), at
/// `sample_rate`; `None` without one.
pub(crate) fn first_sample(recipes: &SampleRecipes, sample_rate: u32) -> Option<std::sync::Arc<[f32]>> {
    bank(recipes, sample_rate)?.variants.into_iter().next()?.into_iter().next()
}

/// The instrument-wide percussion parameters. With the variation switch
/// off, the position jitter is 0.
pub(crate) fn instrument(inst: &Instrument, variation: bool) -> engine::percussion::Instrument {
    let p = &inst.percussion;
    engine::percussion::Instrument {
        corner_ratio: p.corner_ratio,
        second_shelf_hz: p.second_shelf_hz,
        level_slope: p.level_slope,
        lowpass_hz: p.lowpass_hz,
        tone: inst.pickup.tine_blend,
        jitter: if variation { p.jitter } else { 0.0 },
        jitter_scale: if variation { p.jitter_scale } else { 0.0 },
        corner_softening: p.corner_softening,
    }
}

/// The per-key percussion parameters at MIDI key `pitch` and fundamental
/// `fundamental` (Hz).
pub(crate) fn key(
    inst: &Instrument,
    preset: &library::Preset,
    pitch: f32,
    fundamental: f32,
) -> Result<engine::percussion::Key, Error> {
    let p = &inst.percussion;
    // Level: model curve × Hammer Noise Fine (per-key curve) × Hammer Noise,
    // clamped, × the model's per-key table.
    let row = p
        .key_level
        .get((pitch as i32 - 1).max(0) as usize)
        .copied()
        .ok_or("model percussion key levels shorter than the key")?;
    let h = &preset.hammer;
    let level =
        (scalar_at(&p.level, pitch, "level")? * preset_curve_at(&h.noise_per_key, pitch, "hammer noise")? * h.noise)
            .clamp(0.001, 1000.0)
            * row;
    // Hammer Tone plus its per-key curve.
    let tilt = (h.tone + preset_curve_at(&h.tone_per_key, pitch, "hammer tone")?).clamp(-1.0, 1.0);
    let shelf = curve_at(&p.shelf, pitch, "shelf")?;
    if shelf.len() != 10 {
        return Err("model percussion shelf curve must hold ten components".into());
    }
    let corners = curve_at(&p.corners, pitch, "corners")?;
    if corners.len() != 3 {
        return Err("model percussion corners curve must hold three components".into());
    }
    Ok(engine::percussion::Key {
        pitch,
        fundamental,
        cut_reference: scalar_at(&p.cut_reference, pitch, "cut reference")?,
        exponent: scalar_at(&p.exponent, pitch, "exponent")?,
        cut_offset: equalizer_slope(preset, fundamental),
        level_5: scalar_at(&p.pinch_level, pitch, "pinch level")?,
        level_6: scalar_at(&p.glissando_level, pitch, "glissando level")?,
        level,
        low_shelf_hz: shelf[0],
        low_shelf_db: std::array::from_fn(|i| shelf[i + 1]),
        tilt,
        corners: [corners[0], corners[1], corners[2]],
    })
}

/// The slope of the preset's hammer equalizer over a key's harmonics, dB
/// per Hz: the least-squares line through the curve at `fundamental`,
/// 2·`fundamental`, … up to 7 kHz (or the second harmonic above that), a
/// rising slope halved; 0 with the equalizer off. The knock's filter leans
/// by it, so the knock follows the tone the equalizer gives the strings.
fn equalizer_slope(preset: &library::Preset, fundamental: f32) -> f32 {
    let h = &preset.hammer;
    if !h.equalizer_on || fundamental == 0.0 {
        return 0.0;
    }
    let top = (fundamental + fundamental + 1.0).max(7000.0);
    let (mut n, mut sum_f, mut sum_ff, mut sum_v, mut sum_fv) = (0u32, 0f32, 0f32, 0f32, 0f32);
    let mut f = fundamental;
    while f <= top {
        let v = h.equalizer.at(f, library::Boundary::Clamp).unwrap_or(0.0);
        sum_f += f;
        sum_ff += f * f;
        sum_fv += v * f;
        sum_v += v;
        f += fundamental;
        n += 1;
    }
    let spread = sum_ff * n as f32 - sum_f * sum_f;
    if spread.abs() <= 1e-8 {
        return 0.0;
    }
    let slope = (sum_fv * n as f32 - sum_v * sum_f) / spread;
    if 0.0 < slope { slope * 0.5 } else { slope }
}

/// The voice's pan a at MIDI key `pitch`: e / (e + `mic_distance`) with
/// e = 10^(4c − 2), c the second source's pan at the key, and
/// `mic_distance` the mean distance of the preset's mics to the instrument
/// (`polynet::mean_mic_distance`).
pub(crate) fn pan(inst: &Instrument, pitch: f32, mic_distance: f32) -> Result<f32, Error> {
    let c = scalar_at(&inst.second_source.pan, pitch, "voice pan")?;
    let e = ((c * 4.0 + -2.0) * std::f32::consts::LN_10).exp();
    Ok(e / (e + mic_distance).max(0.001))
}

/// The voice's bus output weights: 2(1 − b) for the folded plane and
/// 2(a(1 − b) + b(1 − a)) for second-source channel 0, with a the [`pan`] and
/// b the second source's send at the key (0.66 in the Steingraeber, so its
/// harp and reverb sends take 0.68 of the planes; b = 0.5 gives weights
/// (1, 1)).
pub(crate) fn send_weights(inst: &Instrument, pitch: f32, mic_distance: f32) -> Result<(f32, f32), Error> {
    let a = pan(inst, pitch, mic_distance)?;
    let b = scalar_at(&inst.second_source.send, pitch, "voice send")?;
    Ok(((1.0 - b) * 2.0, (a * (1.0 - b) + b * (1.0 - a)) * 2.0))
}

/// One key's percussion inputs.
#[derive(Debug, Clone)]
pub(crate) struct KeyPercussion {
    pub(crate) instrument: engine::percussion::Instrument,
    pub(crate) key: engine::percussion::Key,
    pub(crate) bank: std::sync::Arc<engine::percussion::Bank>,
    /// min(mics, variants).
    pub(crate) channels: usize,
    pub(crate) pan: f32,
    /// The level's random modifier (active in the steelpan presets),
    /// redrawn from the voice state right before the players' positions.
    pub(crate) level_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// The players' start delay (seconds over the strike value) and its
    /// jitter (0 with variation off); see [`KeyPercussion::arm`].
    pub(crate) delay: Option<(Vec<f32>, Vec<f32>)>,
    pub(crate) delay_jitter: f32,
    /// The damper noise's level modifier (additive dB), drawn after the
    /// players; `None` when inactive, not additive, or for kinds 1 and 5 (no
    /// damper noise).
    pub(crate) damper_noise_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// What a clumsy guitarist adds to the damper noise, dB
    /// (6 − 12·Virtuosity below a Virtuosity of one half).
    pub(crate) damper_noise_clumsy_db: f32,
    /// The onset player's inputs, when the model has type-11 samples.
    pub(crate) onset: Option<OnsetKey>,
    /// The guitar's string event, when the instrument arms it.
    pub(crate) string_event: Option<StringEvent>,
}

/// The inputs of the guitar's string event. It runs on guitar models
/// and whenever the preset's string-event switch is 2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum StringEvent {
    /// Without the model's string table (36 floats) every input is 0, which
    /// still costs the draw: the event fires only on a fraction of exactly
    /// 0, then draws its sound but stays silent and caps nothing.
    Untabled,
    /// With the table, the per-string factors apply and the event sounds at
    /// gain 1 with a damper cap of 0.63.
    Tabled {
        /// The strike value from which the event can fire.
        threshold: f32,
        /// The model's curve at Virtuosity.
        probability: f32,
        /// Virtuosity.
        virtuosity: f32,
    },
}

/// The per-string factors, indexed by string (0 = low E, 5 = high E).
const STRING_EVENT_FACTORS: [f32; 6] = [1.0, 1.0, 1.0, 0.5, 0.4, 0.0];

impl StringEvent {
    /// The draw: on a strike at or above the threshold off an
    /// open string, one uniform u of the voice state; the event fires
    /// unless p < frac(u + 100·Virtuosity), p the probability times the
    /// string's factor. `string` is our string index (0 = low E).
    pub(crate) fn draw(&self, value: f32, string: Option<(u8, bool)>, next: &mut dyn FnMut() -> u32) -> bool {
        let (threshold, probability, virtuosity, string_factors) = match *self {
            Self::Untabled => (0.0, 0.0, 0.0, false),
            Self::Tabled { threshold, probability, virtuosity } => (threshold, probability, virtuosity, true),
        };
        let (ours, open) = string.unwrap_or((5, false));
        if !(threshold <= value) || open {
            return false;
        }
        let trial = 5 - ours.min(5) as i32;
        let mut p = probability;
        // 6 − string in 1..=len(factors).
        if string_factors && (1..=6).contains(&(6 - trial)) {
            p *= STRING_EVENT_FACTORS[(5 - trial) as usize];
        }
        // u = n / 2³², then frac(u + 100·Virtuosity).
        let x = virtuosity.mul_add(100.0, dsp::rng::unit(next()));
        !(p < x - x.floor())
    }

    /// The firing's gain and damper cap.
    pub(crate) fn sound(&self) -> (f32, f32) {
        match self {
            Self::Untabled => (0.0, 1.0),
            Self::Tabled { .. } => (1.0, 0.63),
        }
    }
}

/// One key's onset player inputs.
#[derive(Debug, Clone)]
pub(crate) struct OnsetKey {
    pub(crate) bank: std::sync::Arc<engine::percussion::Bank>,
    /// MIDI key.
    pub(crate) pitch: f32,
    /// Pitch jitter (0 with variation off).
    pub(crate) jitter: f32,
    /// Level modifier (additive dB around 0).
    pub(crate) level_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// The onset player's slices.
    pub(crate) slices: Vec<physics::key_release::Slice>,
}

/// One strike's note-on sample players ([`KeyPercussion::arm`]).
#[derive(Debug, Clone)]
pub(crate) struct Armed {
    pub(crate) channels: Vec<engine::percussion::Channel>,
    /// The whole voice's start delay, frames.
    pub(crate) start: u32,
    /// The damper noise's level variation, dB.
    pub(crate) damper_noise_db: f32,
    pub(crate) onset: Option<physics::key_release::OnsetSetup>,
    /// The voice state after the arming, which the damping time draws
    /// from next.
    pub(crate) rng: [u32; 4],
    /// The guitar's string event, when it fired.
    pub(crate) string_event: Option<std::sync::Arc<engine::string_event::Setup>>,
}

/// A single-component curve with knots as (knots, values).
pub(crate) fn curve_points(c: &Curve) -> Option<(Vec<f32>, Vec<f32>)> {
    (!c.knots.is_empty() && c.knots.len() == c.values.len()).then(|| (c.knots.clone(), c.values.clone()))
}

impl KeyPercussion {
    /// The players of one strike, the voice's start delay (samples), the
    /// damper noise's level variation and the onset player: voice fields
    /// from the strike's stage, the voice RNG after its phase variation.
    /// The players start with the voice (the delay is the whole voice's).
    /// `value` is the strike value. The note-on stage draws from the voice
    /// state in this order: the start delay (one draw u when the curve is
    /// non-zero, delay = max(c − `attack`, 0)·(1 + jitter·(u − ½))·rate,
    /// `attack` being the Attack Envelope in seconds), the level modifier,
    /// the players' positions, the damper noise's level (clamped to
    /// [−100, 24] dB) and the onset player (its pitch jitter, then its level
    /// in dB).
    pub(crate) fn arm(
        &self,
        strike: &engine::percussion::Strike,
        value: f32,
        attack: f32,
        rng: [u32; 4],
        sample_rate: u32,
        legato: bool,
        string: Option<(u8, bool)>,
    ) -> Armed {
        use engine::percussion as p;
        let mut rng = rng;
        let mut start = 0u32;
        // A legato note or a strike under the glissando value
        // (`strike.p6`) draws no delay and arms no onset player.
        if let Some((k, v)) = self.delay.as_ref().filter(|_| !legato && strike.p6 == 0.0) {
            let c = library::interpolate(k, v, value, library::Boundary::Clamp);
            if c != 0.0 {
                let u = dsp::rng::unit(dsp::rng::Xorshift128::step(&mut rng));
                start = ((c - attack).max(0.0) * (self.delay_jitter * (u - 0.5) + 1.0) * sample_rate as f32) as u32;
            }
        }
        let mut key = self.key.clone();
        if self.level_modifier.is_some() {
            key.level = physics::mode_preparation::random_range_with(key.level, self.level_modifier, &mut || {
                dsp::rng::Xorshift128::step(&mut rng)
            });
        }
        let setup = p::Setup::new(&self.instrument, &key, strike, sample_rate as f32);
        let channels = (0..self.channels)
            .filter_map(|c| p::arm(&self.instrument, &key, strike, &setup, &self.bank, &mut rng, 0, c))
            .collect();
        // The guitar's string event, between the players and the damper
        // noise; a firing one draws its sound at the key's fundamental.
        let string_event = self
            .string_event
            .filter(|e| e.draw(value, string, &mut || dsp::rng::Xorshift128::step(&mut rng)))
            .map(|e| {
                let (gain, cap) = e.sound();
                std::sync::Arc::new(engine::string_event::Setup::new(
                    self.key.fundamental,
                    value,
                    sample_rate as f32,
                    gain,
                    cap,
                    &mut || dsp::rng::Xorshift128::step(&mut rng),
                ))
            });
        let damper_noise_db = match self.damper_noise_modifier {
            Some(m) => physics::mode_preparation::random_range_with(0.0, Some(m), &mut || {
                dsp::rng::Xorshift128::step(&mut rng)
            })
            .clamp(-100.0, 24.0),
            None => 0.0,
        } + self.damper_noise_clumsy_db;
        let onset = self.onset.as_ref().filter(|o| !legato && strike.p6 == 0.0 && !o.bank.keys.is_empty()).map(|o| {
            let pitch = o.pitch + p::jitter(o.jitter, &mut rng);
            let db = physics::mode_preparation::random_range_with(0.0, o.level_modifier, &mut || {
                dsp::rng::Xorshift128::step(&mut rng)
            });
            let g = db_to_gain(db);
            let pick =
                |(i, w): (usize, f32)| o.bank.variants[i].first().filter(|_| w * g != 0.0).map(|x| (x.clone(), w * g));
            let samples = match p::blend(&o.bank.keys, pitch) {
                Some((lower, upper)) => [pick(lower), upper.and_then(pick)],
                None => [None, None],
            };
            let mut slices = Vec::new();
            let len = samples[0].as_ref().map_or(0, |(x, _)| x.len());
            physics::key_release::build(&o.slices, value, sample_rate as f32, len, &mut slices);
            physics::key_release::OnsetSetup {
                samples,
                slices,
                delay: start,
                fade: (start >> 1).max((sample_rate as f32 * 0.01) as u32),
            }
        });
        Armed { channels, start, damper_noise_db, onset, rng, string_event }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Every output through the mirror, as the filter was first written.
    fn smooth_through_mirror(h: &[f32], x: &[f32]) -> Vec<f32> {
        let n = x.len() as isize;
        let half = (h.len() / 2) as isize;
        (0..n)
            .map(|i| {
                h.iter().enumerate().fold(0f32, |acc, (k, hk)| {
                    let j = i + half - k as isize;
                    let j = if j < 0 {
                        -j
                    } else if j >= n {
                        2 * (n - 1) - j
                    } else {
                        j
                    };
                    acc + hk * x[j.clamp(0, n - 1) as usize]
                })
            })
            .collect()
    }

    #[test]
    fn smoothing_matches_the_mirror_everywhere_bit_for_bit() {
        let mut seed = 0x1234_5678u32;
        for n in (1..40).chain([257, 1000]) {
            let x: Vec<f32> = (0..n)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    seed as f32 / u32::MAX as f32 - 0.5
                })
                .collect();
            let (mut even, mut odd) = (x.clone(), x.clone());
            smooth(&EVEN, &mut even);
            smooth(&ODD, &mut odd);
            let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&even), bits(&smooth_through_mirror(&EVEN, &x)), "even, {n}");
            assert_eq!(bits(&odd), bits(&smooth_through_mirror(&ODD, &x)), "odd, {n}");
        }
    }
}
