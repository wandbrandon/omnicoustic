//! Note-on stage of voice initialisation: the strike inputs (velocity
//! level gain, damping scale), the timbre generator with its partial
//! matching and extra-partial rows, and the phantom / normalisation stage
//! with the unison spread.
//!
//! The libm calls (logf, expf, cosf, powf) are `std`'s; the row
//! amplitudes use a vectorised `exp`. The dynamics setting weighs in
//! through `Voice::bloom_gain`; the remaining inputs are [`StrikeExtras`].
use crate::hammer::{self, HammerTables};
use crate::timbre::{CombInputs, ModeTable, blend_components, strike_comb};
use dsp::math::{DB_TO_LN, DB_TO_LN_F64, db_to_gain, lane_sum, lerp};
use library::instrument::ExtraPlacement;
use library::preset::LevelMode;
use library::{Boundary, interpolate};

/// ln(0.001), the log of the phantom morph's floor, as f32.
const LN_MILLI: f32 = -6.907_755_4;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// A table or a value the note-on stage cannot use, and how.
    #[error("{0}")]
    Invalid(&'static str),
    #[error("the strike comb: {0}")]
    Comb(#[from] crate::timbre::CombError),
    #[error("the hammer table: {0}")]
    Hammer(#[from] hammer::LookupError),
    /// A branch the supplied instruments do not take.
    #[error("{0} not translated")]
    Untranslated(&'static str),
}

/// Wraps an angle into [−π, π): x + π less floor((x + π)/2π) turns, then
/// −π in double.
pub fn wrap_angle(x: f32) -> f32 {
    let x = x + std::f32::consts::PI;
    let n = (x / std::f32::consts::TAU).floor();
    ((-n).mul_add(std::f32::consts::TAU, x) as f64 - std::f64::consts::PI) as f32
}

/// Inputs of [`level_gain`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelLaw {
    /// The model's velocity scale.
    pub scale: f32,
    /// 1 / (20 log10f(scale)).
    pub exponent: f32,
    pub shape: LevelMode,
    /// The percussion's velocity range in dB, 0 except on the
    /// harpsichords.
    pub percussion_db: f32,
}

/// The velocity level gain (at most 1). `dynamics` is the preset's
/// dynamics setting plus its curve, `curve` the model's velocity curve at
/// `v · 1.007874`, `v` the strike value. With s = `scale`, e = `exponent`
/// and f = s·v: the power law gives `0.3548 · exp(curve·ln10/20 + ln(f / (0.75 s))
/// · dynamics · e)` for f above 1e-8 (in double), else 0; otherwise
/// 10^(dB/20) with dB = `curve + dynamics · (f − 0.01 (94 s + 6)) / (s − 1)
/// − 9`. The cap at 1 keeps NaN.
pub fn level_gain(law: &LevelLaw, dynamics: f32, curve: f32, v: f32) -> f32 {
    let f3 = v * law.scale;
    let g = if law.shape == LevelMode::Power {
        if 1e-8 < f3 as f64 {
            let l = (f3 / (law.scale * 3.0 * 0.25)).ln();
            curve.mul_add(DB_TO_LN, l * (dynamics * law.exponent)).exp() * 0.354_8
        } else {
            0.0
        }
    } else {
        let q = law.scale.mul_add(94.0, 6.0).mul_add(-0.01, f3);
        let c = curve + ((dynamics * q) / (law.scale + -1.0) + -9.0);
        db_to_gain(c)
    };
    // A NaN passes, as the trial's select does (the oracle feeds one).
    if g > 1.0 { 1.0 } else { g }
}

/// The percussion players' velocity gain (scales the second source), at
/// strike value `v`: 10^(dB/20) with
/// dB = `percussion_db` · (s·v − 72) / (s − 1), s = `scale`; 1 when dB is 0.
pub fn percussion_gain(law: &LevelLaw, v: f32) -> f32 {
    let db = (law.percussion_db * (law.scale * v + -72.0)) / (law.scale + -1.0);
    db_to_gain(db)
}

/// Damping scale `1 / (variation · (1 − 2g) + 1)`. (The soft-pedal
/// factor on the level gain is the caller's.)
pub fn damping_scale(gain: f32, variation: f32) -> f32 {
    1.0 / variation.mul_add(1.0 - (gain + gain), 1.0)
}

/// A pitch-indexed family of curves ("ipdata_pole_adata"): `pitches[i]`
/// owns the prepared curve `curves[i]` = (knots, values).
#[derive(Debug, Clone, PartialEq)]
pub struct PoleData {
    pub pitches: Vec<f32>,
    pub curves: Vec<(Vec<f32>, Vec<f32>)>,
}

impl PoleData {
    /// The two neighbouring curves of `pitch` and the weight of the upper
    /// one: the last curve
    /// from the last pitch on; else the first pitch above `pitch` closes the
    /// segment, and w = (pitch − p₀)/span when the span exceeds 1e-30 (in
    /// double) picks the lower curve for w < 0 or w = 0, the upper one for
    /// w ≥ 1 or a tiny span, else both (a NaN w included). One pitch: the
    /// first curve.
    fn bracket(&self, pitch: f32) -> (usize, usize, f32) {
        let n = self.pitches.len();
        if n < 2 {
            return (0, 0, 0.0);
        }
        if self.pitches[n - 1] <= pitch {
            return (n - 1, n - 1, 1.0);
        }
        let mut i = 0;
        while self.pitches[i + 1] <= pitch {
            i += 1;
        }
        let span = self.pitches[i + 1] - self.pitches[i];
        if span as f64 > 1e-30 {
            let w = (pitch - self.pitches[i]) / span;
            if w <= 0.0 {
                return (i, i, 0.0);
            }
            if !(w > 1.0) && w != 1.0 {
                return (i, i + 1, w);
            }
        }
        (i + 1, i + 1, 1.0)
    }

    /// The curve at `pitch`. Between two curves, their knots merged in
    /// order (a knot of the upper curve equal to the lower one's is taken
    /// once), each value `w·upper + (1 − w)·lower` with both curves
    /// evaluated with their ends held.
    pub fn curve_at(&self, pitch: f32) -> (Vec<f32>, Vec<f32>) {
        let (a, b, w) = self.bracket(pitch);
        if a == b {
            return self.curves[a].clone();
        }
        let (ka, va) = &self.curves[a];
        let (kb, vb) = &self.curves[b];
        let mut knots = Vec::with_capacity(ka.len() + kb.len());
        let (mut i, mut j) = (0, 0);
        while i < ka.len() && j < kb.len() {
            if ka[i] <= kb[j] {
                knots.push(ka[i]);
                i += 1;
                if kb[j] <= ka[i - 1] {
                    j += 1;
                }
            } else {
                knots.push(kb[j]);
                j += 1;
            }
        }
        knots.extend_from_slice(&ka[i..]);
        knots.extend_from_slice(&kb[j..]);
        let lw = 1.0 - w;
        let values = (0..knots.len().max(1))
            .map(|k| {
                let x = knots.get(k).copied().unwrap_or(0.0);
                let lo = interpolate(ka, va, x, Boundary::Clamp);
                let hi = interpolate(kb, vb, x, Boundary::Clamp);
                w.mul_add(hi, lw * lo)
            })
            .collect();
        (knots, values)
    }

    /// The family at `pitch`, evaluated at `x` (ends held) on both
    /// bracketing curves (the same one twice outside a blend):
    /// (1 − w)·lower + w·upper.
    pub fn value_at(&self, pitch: f32, x: f32) -> f32 {
        let (a, b, w) = self.bracket(pitch);
        let lo = interpolate(&self.curves[a].0, &self.curves[a].1, x, Boundary::Clamp);
        let hi = interpolate(&self.curves[b].0, &self.curves[b].1, x, Boundary::Clamp);
        lerp(lo, hi, w)
    }
}

/// One extra-partial group of the note record: positions, the two level
/// lists (nepers, blended by hammer hardness) and the damping factors.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExtraGroup {
    pub positions: Vec<f32>,
    pub level_a: Vec<f32>,
    pub level_b: Vec<f32>,
    pub damping: Vec<f32>,
}

/// Note-record fields read at note-on (built per key).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Record {
    /// Internal key, pitch and fundamental.
    pub key: u32,
    pub pitch: f32,
    pub fundamental: f32,
    /// Only read for the string-length-scaled note kind.
    pub tuning_ratio: f32,
    /// Comb and spectral slope.
    pub comb_reference: f32,
    pub comb_scale: f32,
    pub comb_level: f32,
    pub slope: f32,
    /// The hammer gain's swing on a carried strike.
    pub carry_level: f32,
    /// Three reference-frequency offsets (Hz).
    pub reference_offsets: [f32; 3],
    /// (log magnitude, phase).
    pub coupling_a: (f32, f32),
    pub coupling_b: (f32, f32),
    pub string_length: f32,
    pub spread: f32,
    /// Per-row levels for negative / positive slope.
    pub row_levels_neg: Vec<f32>,
    pub row_levels_pos: Vec<f32>,
    pub extra: ExtraGroup,
    pub extra2: ExtraGroup,
    pub extra_offset_scale: f32,
    pub second_extra_offset_scale: f32,
    pub blend_low: [f32; 3],
    pub blend_high: [f32; 3],
    /// Per-row partial position and the harmonic row list.
    pub positions: Vec<f32>,
    pub harmonic_rows: Vec<u32>,
    /// dB tables by partial index: soft pedal, and strike.
    pub soft_pedal_row_db: Vec<f32>,
    pub strike_row_db: Vec<f32>,
    /// dB per row (a model keyed table at the pitch), added times voice
    /// `bloom_gain`.
    pub bloom_row_db: Vec<f32>,
    /// dB per row (a model keyed table at the pitch), added times twice the
    /// voice's celeste factor.
    pub celeste_row_db: Vec<f32>,
    /// dB per row of a hammer-on / pull-off note (the guitar's legato
    /// block).
    pub legato_db: [Vec<f32>; 2],
    /// The hardness scale of a hammer-on / pull-off note.
    pub legato_hardness: [f32; 2],
    /// The plane and second-source gains of a hammer-on and of a pull-off
    /// note (10^(dB/20) of model curves).
    pub legato_gain: [(f32, f32); 2],
    pub log_gain: f32,
    pub row_floor_nepers: f32,
    pub duplex_level: f32,
    pub hammer_tine_noise_nepers: f32,
    pub hammer: HammerTables,
    /// Phantom level and damping curves (prepared).
    pub phantom_level: (Vec<f32>, Vec<f32>),
    pub phantom_damping: (Vec<f32>, Vec<f32>),
    /// Phantom level and its velocity dependence (dB).
    pub phantom_gain: f32,
    pub phantom_velocity_db: f32,
    /// dB per row under the pinch-harmonic pedal ([`pinch_rows`]).
    pub pinch_db: Vec<f32>,
}

/// The pinch-harmonic point: Pinch Harmonic Point times its Fine curve at
/// the pitch, clamped to [0.001, 0.5].
pub fn pinch_point(scalar: f32, curve: f32) -> f32 {
    let p = scalar * curve;
    let p = if 0.001 <= p { p } else { 0.001 };
    if p <= 0.5 { p } else { 0.5 }
}

/// Over `rows` rows: what touching the string at `point` over a `width`
/// leaves of row n, as dB at `scale`. With x
/// the point in [0.01, 0.5], w the width in [0.01, min(point, 0.49)] and
/// [a, b] = [x − w/2, x + w/2] within [0, 1], row n (k = 2πn in double)
/// takes g = 1 − (L − (sin kb − sin ka)/k)·(1/L)/2 (L = b − a), then
/// (2g² − ½)·√((x − w)/(½ − w))·scale. The rows below the first node
/// (⌊1/2x⌋) are capped at that row's value.
pub fn pinch_rows(point: f32, width: f32, scale: f32, rows: usize) -> Vec<f32> {
    let x = if 0.01 <= point { point } else { 0.01 };
    let x = if x <= 0.5 { x } else { 0.5 };
    let w = if 0.01 <= width { width } else { 0.01 };
    let cap = if point <= 0.49 { point } else { 0.49 };
    let w = if w <= cap { w } else { cap };
    let lo = x - w * 0.5;
    let a = if 0.0 <= lo { lo } else { 0.0 };
    let hi = x + w * 0.5;
    let b = if hi <= 1.0 { hi } else { 1.0 };
    let inv = ((1.0 / (b - a)) * 0.5) as f64;
    let (len, b, a) = ((b - a) as f64, b as f64, a as f64);
    let s = (((x - w) / (0.5 - w)).sqrt() * scale) as f64;
    let mut out: Vec<f32> = (1..=rows as u32)
        .map(|n| {
            let n = n as f32;
            let k = (n + n) as f64 * std::f64::consts::PI;
            let g = 1.0 - ((len - ((k * b).sin() - (k * a).sin()) / k) * inv) as f32;
            let t = g * g;
            (((t + t) as f64 + -0.5) * s) as f32
        })
        .collect();
    let m = ((1.0 / (x + x)) as u32 as usize).min(rows);
    if m > 1 {
        let last = out[m - 1];
        for v in &mut out[..m - 1] {
            if last < *v {
                *v = last;
            }
        }
    }
    out
}

/// Per-instrument fields read at note-on.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NoteArray {
    /// `band` = min(rate/2, a model limit).
    pub band: f32,
    pub energy: f32,
    /// `soft_mix` = 1 − 0.8 · a preset value.
    pub soft_mix: f32,
    pub strike_mix: f32,
    pub comb_weights: Vec<f32>,
    pub phase_flip: bool,
    /// How the first extra-partial group is placed on the mode table.
    pub kind: ExtraPlacement,
    /// Pole data (string-length-scaled kind).
    pub extra_scale_by_length: Option<PoleData>,
    pub reference_string_length: f32,
    pub extra_offsets: Vec<f32>,
    pub second_extra_offsets: Vec<f32>,
    pub tine_blend: f32,
    /// The random modifier of the unison spread factor.
    pub spread_modifier: Option<crate::mode_preparation::RandomModifier>,
    pub celeste_db: f32,
    /// Phantom-pair parameters.
    pub phantom_band: f32,
    pub phantom_mix: f32,
    pub phantom_morph: f32,
    pub phantom_count: u32,
    pub phantom_start: u32,
    /// The bus output's quadratic term over the plane's.
    pub phantom_quadratic: f32,
}

/// What [`phantom_stage`] leaves besides the table: the final
/// row count and the voice's quadratic terms: the plane's k in `x + k·x²`
/// = level · `phantom_mix` · 21 / key (0 unless `phantom_mix` > 0), and
/// the bus output's = `phantom_quadratic` times that. `level` is the
/// phantom curve mean (1 when no pair fits).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhantomOut {
    pub(crate) rows: usize,
    pub quadratic_plane: f32,
    pub quadratic_send: f32,
}

/// How the strike routine takes the strike point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointInput {
    /// The drawn point times this factor (a hammer bounce's, a guitar fret
    /// ratio).
    Scaled(f32),
    /// This point, the draw spent (a guitar legato note's driver).
    Fixed(f32),
}

/// With `offset` the preset's Velocity Offset (plus its curve at the
/// pitch, clamped to [−1, 1]), the strike value `v` becomes v + 0.3·offset·sin(π·v), in double
/// (K2 Warm C7 v100: 0.78247 → 0.76125).
pub fn velocity_offset(v: f32, offset: f32) -> f32 {
    if offset == 0.0 {
        return v;
    }
    let v64 = v as f64;
    (v64 * std::f64::consts::PI).sin().mul_add((offset * 0.3) as f64, v64) as f32
}

/// A strike's carry-over of a recent voice on its key.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Carry {
    /// No voice to carry.
    #[default]
    Fresh,
    /// A voice younger than the re-strike window and not damped (even when
    /// the amount comes to 0): `amount` from `lifecycle::restrike_carry`,
    /// `age` how long it had sounded since its note-on (s), and `bands` its
    /// band factors.
    Continued { amount: f32, age: f32, bands: BandFactors },
}

impl Carry {
    /// The carried amount, 0 for a fresh strike.
    pub fn amount(&self) -> f32 {
        match self {
            Carry::Fresh => 0.0,
            Carry::Continued { amount, .. } => *amount,
        }
    }

    /// The carried voice's age (s), `None` for a fresh strike.
    pub fn age(&self) -> Option<f32> {
        match self {
            Carry::Fresh => None,
            Carry::Continued { age, .. } => Some(*age),
        }
    }

    /// The carried voice's band factors, none for a fresh strike.
    pub fn bands(&self) -> BandFactors {
        match self {
            Carry::Fresh => BandFactors::default(),
            Carry::Continued { bands, .. } => *bands,
        }
    }
}

/// A count (at most 16) and the band factors of a carried
/// strike's appended rows (`mode_preparation::walk_carried_bands`). A voice
/// started without a carry has none.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BandFactors {
    pub(crate) len: usize,
    pub(crate) values: [f32; 16],
}

impl BandFactors {
    pub fn as_slice(&self) -> &[f32] {
        &self.values[..self.len]
    }
}

/// A harpsichord register's start delay: the voice starts
/// (offset − min) / max(v, 0.001, max offset / 0.3) seconds late
/// (rounded), v its strike value and the offsets per register.
/// The key's flight time ([`flight`]) adds to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegisterDelay {
    /// The model's offset at this register minus its minimum over the
    /// active registers, and that vector's maximum.
    pub offset: f32,
    pub max_offset: f32,
}

impl RegisterDelay {
    /// The start delay in samples for strike value `v`.
    pub fn samples(&self, v: f32, sample_rate: u32) -> u32 {
        let speed = v.max(0.001).max(self.max_offset / 0.3);
        (self.offset / speed * sample_rate as f32).round().max(0.0) as u32
    }
}

/// The key's flight time: t = `time` · (2C · (`celeste_scale` − 1) + 1)
/// · exp(−16 v) seconds, C the voice's celeste factor and v its strike
/// value after the celeste division. From 0.1 ms (compared in double) the
/// voice starts round(t · rate) samples late (added to the register
/// delay; the string planes and percussion are silent until then) and the
/// key's damper lifts at 1/t per second; otherwise the lift is 1e10.
/// Returns (samples, lift).
pub fn flight(time: f32, celeste_scale: f32, v: f32, celeste: f32, rate: f32) -> (u32, f32) {
    let scale = time * (celeste + celeste).mul_add(celeste_scale + -1.0, 1.0);
    if !(0.0 < scale) {
        return (0, 1e10);
    }
    let t = ((v * -128.0) * 0.125).exp() * scale;
    if !((t as f64) >= 1e-4) {
        return (0, 1e10);
    }
    ((t * rate).round() as u32, 1.0 / t)
}

/// The pedals a strike reads: the soft pedal, the factor the
/// pinch-harmonic, glissando, Mozart-rail and thunder pedals put on the
/// strike value after the velocity response
/// ([`crate::lifecycle::voice_gain`]; the flight time takes the value
/// before it), and the pinch and glissando values the percussion players
/// read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrikePedals {
    pub soft: f32,
    /// The celeste pedal (0 up, 1 down).
    pub celeste: f32,
    pub strike_gain: f32,
    pub pinch: f32,
    pub glissando: f32,
}

impl Default for StrikePedals {
    fn default() -> Self {
        Self { soft: 0.0, celeste: 0.0, strike_gain: 1.0, pinch: 0.0, glissando: 0.0 }
    }
}

/// How a guitar note starts on its string. A legato note draws no start
/// delay and arms no onset player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Legato {
    #[default]
    Plucked,
    /// Also every note with Tapping on.
    HammerOn,
    PullOff,
}

impl Legato {
    /// Which of the record's two legato tables the note reads.
    pub fn table(self) -> Option<usize> {
        match self {
            Legato::HammerOn => Some(0),
            Legato::PullOff => Some(1),
            Legato::Plucked => None,
        }
    }
}

/// The guitar driver's part of a strike: the string's damping factor and
/// how the note starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StringPlacement {
    pub damping: f32,
    pub legato: Legato,
    /// The string equalizer's amount.
    pub eq: f32,
    /// The guitar string (our index, 0 = low E) and whether the key is its
    /// open key, when the driver placed the note.
    pub string: Option<(u8, bool)>,
}

impl Default for StringPlacement {
    fn default() -> Self {
        StringPlacement { damping: 1.0, legato: Legato::Plucked, eq: 0.0, string: None }
    }
}

/// Inputs of the timbre generator and the phantom stage that [`Voice`]
/// and [`Record`] do not carry (kept apart so their callers build
/// unchanged): the strike's pedal factors.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StrikeExtras {
    /// The pinch-harmonic pedal at the strike: weighs [`Record::pinch_db`] into each row's dB and, at −2×
    /// its largest value, each phantom's gain.
    pub pinch: f32,
    /// The glissando pedal at the strike; weighs `Record::log_gain` into the row levels' floor.
    pub glissando: f32,
}

/// Voice fields of a strike, read by the timbre generator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Voice {
    /// Strike value, soft pedal, celeste factor.
    pub strike: f32,
    pub soft: f32,
    pub celeste: f32,
    /// Damping factor (1 without the hammer-bounce object), times the
    /// guitar string's.
    pub damping_factor: f32,
    pub legato: Legato,
    /// The carry-over of a recent voice on the key; the component blend
    /// takes (1 − carry) of the strike, and the hammer gain
    /// (1 + carry·(`carry_level` − 1)·cos(2π f·age)).
    pub carry: Carry,
    /// Clamped strike position for the comb.
    pub strike_position: f32,
    /// The reference row of the table.
    pub reference_row: usize,
    /// A voice value times a record curve at the strike value (after the
    /// velocity response): the weight of `Record::bloom_row_db` and of the
    /// blooming profile; 0 skips it.
    pub bloom_gain: f32,
    /// The hammer modifier factors of this timbre call
    /// ([`hammer::draw_factors`]), `None` when the preset has none.
    pub hammer_factors: Option<[f32; 3]>,
}

/// Per-key result of [`timbre`] besides the table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimbreOut {
    pub hardness_a: f32,
    pub hardness_b: f32,
    pub slope_b: f32,
    /// Rows before the extra partials.
    pub base_rows: usize,
    /// Rows the first extra group appended (before the one-component
    /// copy): the rows the carried band walk covers.
    pub first_extra_rows: usize,
}

fn resize_rows(t: &mut ModeTable, rows: usize) {
    let n = rows * t.components;
    t.frequency.resize(n, 0.0);
    t.damping.resize(n, 0.0);
    t.amplitude.resize(n, 0.0);
    t.phase.resize(n, 0.0);
    t.rows = rows;
}

/// For each position, the (1-based) row whose component-0
/// frequency is nearest `f0 · position`, among rows whose component-0
/// amplitude exceeds 1e-18; the search
/// only moves forward, while the next candidate is no farther (`<=`, so a
/// NaN distance stops it).
fn match_rows(f0: f32, positions: &[f32], t: &ModeTable) -> Result<Vec<u32>, Error> {
    if positions.is_empty() || t.rows == 0 {
        return Ok(Vec::new());
    }
    let floor = 9.999985e-19_f32;
    let n = t.components;
    let cand: Vec<usize> = (0..t.rows).filter(|&r| t.amplitude[r * n] > floor).collect();
    if cand.is_empty() {
        return Err(Error::Untranslated("no audible row to match extra partials to"));
    }
    let mut j = 0usize;
    Ok(positions
        .iter()
        .map(|&p| {
            let target = f0 * p;
            while j + 1 < cand.len()
                && (target - t.frequency[n * cand[j + 1]]).abs() <= (target - t.frequency[n * cand[j]]).abs()
            {
                j += 1;
            }
            cand[j] as u32 + 1
        })
        .collect())
}

/// The timbre generator. `polar` selects the second mode array: no extra
/// partials, and the level list may be longer than the rows. `damping_scale` is
/// the voice's damping scale, `strike_curve_value` a curve value at the strike.
///
/// # Errors
///
/// As [`timbre_struck`].
pub fn timbre(
    table: &mut ModeTable,
    rec: &Record,
    na: &NoteArray,
    voice: &Voice,
    damping_scale: f32,
    strike_curve_value: f32,
    polar: bool,
) -> Result<TimbreOut, Error> {
    timbre_struck(table, rec, na, voice, &StrikeExtras::default(), damping_scale, strike_curve_value, polar)
}

/// [`timbre`] with the strike inputs of `extras`: the component blend and
/// strike comb, the hammer's hardness and the spectral slope it gives, the
/// third string and the damping, the rows' log amplitudes, then the rows the
/// extra partials append.
///
/// # Errors
///
/// [`Error::Invalid`] for a table the stage cannot use: rows or levels that do not cover each
/// other, a hammer hardness or spectral slope that is not finite, extra partials whose
/// positions decrease or that lack damping, positions or offsets, or a carried note without an
/// age. [`Error::Comb`] and [`Error::Hammer`] pass on the strike comb's and the hammer table's
/// failures (row positions shorter than the rows; knots that decrease). [`Error::Untranslated`]
/// for a branch the supplied data does not cover, such as no audible row to match the extra
/// partials to.
#[expect(
    clippy::too_many_arguments,
    reason = "the routine's inputs, passed one by one as the trial's routine takes them"
)]
pub fn timbre_struck(
    table: &mut ModeTable,
    rec: &Record,
    na: &NoteArray,
    voice: &Voice,
    extras: &StrikeExtras,
    damping_scale: f32,
    strike_curve_value: f32,
    polar: bool,
) -> Result<TimbreOut, Error> {
    let comps = table.components;
    let rows = table.rows;
    let mix = strike_curve_value.max(voice.soft);
    // The component blend, then the strike comb (amount = (1 - carry) · strike).
    blend_components(table, rec.blend_low, rec.blend_high, (1.0 - voice.carry.amount()) * voice.strike, mix);
    strike_comb(
        table,
        &CombInputs {
            reference: rec.comb_reference,
            scale: rec.comb_scale,
            level: rec.comb_level,
            slope: rec.slope,
            row_position: &rec.positions,
            weights: &na.comb_weights,
            phase_flip: na.phase_flip,
        },
        voice.strike_position,
    )?;
    let f_ref = if rows == 0 {
        rec.fundamental
    } else {
        *table.frequency.get(voice.reference_row * comps).ok_or(Error::Invalid("no frequency for the reference row"))?
    };
    let g = hammer_gain(rec, na, voice, f_ref, strike_curve_value)?;
    let legato = voice.legato.table();
    let (h1, h2) = hammer_hardness(rec, voice, g, legato)?;
    if !h1.is_finite() {
        return Err(Error::Invalid("the hammer hardness is not finite"));
    }
    let slope_b = hardness_slope(h2, rec.slope);
    let slope = tine_slope(hardness_slope(h1, rec.slope), na.tine_blend);
    if !slope.is_finite() || !slope_b.is_finite() {
        return Err(Error::Invalid("the hardness slope is not finite"));
    }
    let offset = reference_offset(rec.reference_offsets, slope, matches!(voice.carry, Carry::Continued { .. }), mix);
    if 2 < comps {
        couple_third_string(table, rec, strike_curve_value, voice.soft, mix);
    }
    let ds = damping_scale * voice.damping_factor;
    for d in &mut table.damping {
        *d *= ds;
    }
    let (levels, weight) =
        if 0.0 < slope { (&rec.row_levels_pos, slope / rec.slope) } else { (&rec.row_levels_neg, 1.0 - h1) };
    if levels.len() != rows && (!polar || levels.len() < rows) {
        return Err(Error::Invalid("the row levels do not cover the rows"));
    }
    let none = ExtraGroup::default();
    // A legato note skips the extra group, as the polar pass does.
    let ex = if polar || legato.is_some() { &none } else { &rec.extra };
    if ex.positions.windows(2).any(|w| w[1] < w[0]) {
        return Err(Error::Invalid("the extra partials' positions decrease"));
    }
    let kind_scale = if na.kind == ExtraPlacement::ScaledByStringLength && !ex.positions.is_empty() {
        rec.string_length / na.reference_string_length
    } else {
        1.0
    };
    let (first, first_scale) = match_first_group(table, rec, na, ex, voice.reference_row, kind_scale)?;
    let ex2 = if polar { &none } else { &rec.extra2 };
    let second = match_second_group(table, rec, na, ex2)?;
    // The rows' log amplitude before the dB terms, on the slope σ, clamped,
    // plus the weighed level: l_i = clamp(σ·((p_i − 1) − Δ/f_ref), lo, hi) + w·L_i.
    // A falling spectrum's floor is 2k·C·(ln 10/20) + gliss·G + floor.
    let (lo, hi) = if 0.0 < slope {
        (0.0, 20.0)
    } else {
        (
            ((voice.celeste + voice.celeste) * na.celeste_db)
                .mul_add(DB_TO_LN, extras.glissando.mul_add(rec.log_gain, rec.row_floor_nepers)),
            0.0,
        )
    };
    let mut log_amp: Vec<f32> = (0..rows)
        .map(|i| {
            let x = slope * ((rec.positions[i] + -1.0) - offset / f_ref);
            let x = x.max(lo).min(hi);
            levels[i].mul_add(weight, x)
        })
        .collect();
    let first_levels: Vec<f32> =
        matched_levels(&first, h1, &log_amp).into_iter().map(|v| rec.hammer_tine_noise_nepers + v).collect();
    let second_levels = matched_levels(&second, h1, &log_amp);
    let extra_db: Vec<f32> = (0..rows).map(|i| row_db(i, rec, voice, extras, strike_curve_value, legato)).collect();
    add_db_over_positions(&mut log_amp, &extra_db, &rec.positions);
    apply_row_amplitudes(table, &log_amp);
    let added = append_first_group(table, rec, na, &first, &first_levels, first_scale, kind_scale)?;
    if comps == 1 && added != 0 {
        split_single_component_rows(table, rec, na, rows, added)?;
    }
    append_second_group(table, rec, na, &second, &second_levels)?;
    Ok(TimbreOut { hardness_a: h1, hardness_b: h2, slope_b, base_rows: rows, first_extra_rows: added })
}

/// The gain on the hammer's hardness:
/// g = min(g_soft, g_strike)·(1 + c·(L − 1)·cos(2π·f_ref·age))/(1 + 2k), with
/// g_strike = s·M_s + (1 − s) and g_soft = soft·M_soft + (1 − soft). The cosine
/// is a carried strike's swing, the phase the carried voice reached at the
/// reference frequency.
fn hammer_gain(rec: &Record, na: &NoteArray, voice: &Voice, f_ref: f32, strike_curve_value: f32) -> Result<f32, Error> {
    let g_strike = strike_curve_value * na.strike_mix + (1.0 - strike_curve_value);
    let g_soft = voice.soft * na.soft_mix + (1.0 - voice.soft);
    let mut g = if g_soft < g_strike { g_soft } else { g_strike };
    if let Carry::Continued { amount, age, .. } = voice.carry {
        if !(0.0 < age) {
            return Err(Error::Invalid("a carried note without an age"));
        }
        let phase = ((f_ref as f64) * std::f64::consts::TAU * (age as f64)) as f32;
        g *= phase.cos().mul_add(amount * (rec.carry_level + -1.0), 1.0);
    }
    Ok((1.0 / (voice.celeste + voice.celeste + 1.0)) * g)
}

/// The hammer's two hardnesses: hᵢ = tableᵢ(v)·g. Above velocity 1 the first
/// gains 0.8·(1 − u), u = (1.3 − v)/0.3. A legato note's hammer is scaled by
/// `legato_hardness` (hammer-on or pull-off).
fn hammer_hardness(rec: &Record, voice: &Voice, g: f32, legato: Option<usize>) -> Result<(f32, f32), Error> {
    let v = voice.strike;
    let strike = hammer::Strike { velocity: v, k: voice.celeste, flag: false, modifier_factors: voice.hammer_factors };
    let t = &rec.hammer;
    let mut h1 = hammer::lookup(&t.knots_a, &t.hardness_a, &t.aux_a, &strike)? * g;
    let mut h2 = hammer::lookup(&t.knots_b, &t.hardness_b, &t.aux_b, &strike)? * g;
    if v > 1.0 {
        let u = (1.3 - v) / 0.3;
        h1 += (1.0 - u) * 0.8;
    }
    if let Some(i) = legato {
        h1 *= rec.legato_hardness[i];
        h2 *= rec.legato_hardness[i];
    }
    Ok((h1, h2))
}

/// The spectral slope of a hardness h: σ(h) = (1 − 1.01/(h + 0.01))·σ₀.
fn hardness_slope(h: f32, slope: f32) -> f32 {
    (1.0 - 1.01 / (h + 0.01)) * slope
}

/// A tine's slope, blended toward 0 in its signed cube root:
/// σ ← ((1 − t)·sgn(σ)·|σ|^(1/3))³.
fn tine_slope(slope: f32, t: f32) -> f32 {
    if t == 0.0 {
        return slope;
    }
    if t == 1.0 {
        return 0.0;
    }
    let c = slope.abs().powf(0.33333334_f32);
    let c = if slope < 0.0 { -c } else { c };
    (((1.0 - t) * c) as f64).powf(3.0) as f32
}

/// The frequency offset the row levels are measured from: `offsets[2]` on a
/// rising spectrum, `offsets[1]` alone on a carried strike, otherwise
/// mix·offsets[1] + (1 − mix)·offsets[0].
fn reference_offset(offsets: [f32; 3], slope: f32, carried: bool, mix: f32) -> f32 {
    if 0.0 < slope {
        offsets[2]
    } else if carried {
        offsets[1]
    } else {
        mix.mul_add(offsets[1], (1.0 - mix) * offsets[0])
    }
}

/// The third string follows the second, by the coupling at the strike
/// (e = exp(s·b₀ + soft·a₀), θ = wrap(s·b₁ + soft·a₁)):
/// A₂ ← mix·e·A₁ + (1 − mix)·A₂ and φ₂ ← mix·(φ₁ + θ) + (1 − mix)·φ₂.
fn couple_third_string(table: &mut ModeTable, rec: &Record, strike_curve_value: f32, soft: f32, mix: f32) {
    let comps = table.components;
    let e = strike_curve_value.mul_add(rec.coupling_b.0, rec.coupling_a.0 * soft).exp();
    let ph = wrap_angle(strike_curve_value.mul_add(rec.coupling_b.1, rec.coupling_a.1 * soft));
    let lw = 1.0 - mix;
    for r in 0..table.rows {
        let (i1, i2) = (r * comps + 1, r * comps + 2);
        table.amplitude[i2] = mix.mul_add(e * table.amplitude[i1], lw * table.amplitude[i2]);
        table.phase[i2] = mix.mul_add(table.phase[i1] + ph, lw * table.phase[i2]);
    }
}

/// An extra-partial group matched to the table.
struct MatchedGroup<'a> {
    group: &'a ExtraGroup,
    /// Each partial's (1-based) row.
    rows: Vec<u32>,
    /// Each component's frequency at position 1.
    fundamentals: Vec<f32>,
}

/// The first group's partial matching. The fundamentals start as the reference
/// row's frequencies. A positions-are-rows note's rows are the rounded positions (at least
/// 1); a string-length-scaled note's fundamentals are f₀/ratio + d_c·scale, and it also
/// returns the level scale read at the string length.
fn match_first_group<'a>(
    table: &ModeTable,
    rec: &Record,
    na: &NoteArray,
    ex: &'a ExtraGroup,
    reference_row: usize,
    kind_scale: f32,
) -> Result<(MatchedGroup<'a>, f32), Error> {
    let comps = table.components;
    let mut fundamentals: Vec<f32> =
        (0..comps).map(|c| table.frequency.get(reference_row * comps + c).copied().unwrap_or(0.0)).collect();
    let mut level_scale = 1.0f32;
    let rows: Vec<u32> = if table.rows == 0 {
        Vec::new()
    } else if na.kind == ExtraPlacement::PositionsAreRows {
        ex.positions.iter().map(|&p| (if p < 1.0 { 1.0 } else { p }).round() as u32).collect()
    } else {
        if na.kind == ExtraPlacement::ScaledByStringLength {
            if na.extra_offsets.len() < comps {
                return Err(Error::Invalid("fewer extra offsets than components"));
            }
            let base = (1.0 / rec.tuning_ratio) * rec.fundamental;
            for (c, mm) in fundamentals.iter_mut().enumerate() {
                *mm = na.extra_offsets[c].mul_add(rec.extra_offset_scale, base);
            }
            let pole =
                na.extra_scale_by_length.as_ref().ok_or(Error::Untranslated("extra-partial scale-by-length data"))?;
            level_scale = pole.value_at(rec.pitch, kind_scale);
        }
        match_rows(fundamentals[0], &ex.positions, table)?
    };
    Ok((MatchedGroup { group: ex, rows, fundamentals }, level_scale))
}

/// The second group's partial matching, with fundamentals f₀ + d_c·scale.
fn match_second_group<'a>(
    table: &ModeTable,
    rec: &Record,
    na: &NoteArray,
    ex2: &'a ExtraGroup,
) -> Result<MatchedGroup<'a>, Error> {
    let comps = table.components;
    let mut fundamentals = vec![0f32; comps];
    let rows = if ex2.positions.is_empty() {
        Vec::new()
    } else {
        if na.second_extra_offsets.len() < comps {
            return Err(Error::Invalid("fewer second extra offsets than components"));
        }
        for (c, mm) in fundamentals.iter_mut().enumerate() {
            *mm = na.second_extra_offsets[c].mul_add(rec.second_extra_offset_scale, rec.fundamental);
        }
        match_rows(fundamentals[0], &ex2.positions, table)?
    };
    Ok(MatchedGroup { group: ex2, rows, fundamentals })
}

/// The levels of a group's partials found among the rows, walking them in
/// step: ½·(h·L_b + (2 − h)·L_a) + l, l being the matched row's log amplitude.
fn matched_levels(matched: &MatchedGroup<'_>, h1: f32, log_amp: &[f32]) -> Vec<f32> {
    let ex = matched.group;
    let (hb, ha) = (h1, 2.0 - h1);
    let mut levels = Vec::new();
    for (i, &l) in log_amp.iter().enumerate() {
        while levels.len() < ex.positions.len() && matched.rows[levels.len()] as usize == i + 1 {
            let n = levels.len();
            levels.push(hb.mul_add(ex.level_b[n], ha * ex.level_a[n]).mul_add(0.5, l));
        }
    }
    levels
}

/// A row's dB terms, each weighed by its control where its table reaches the
/// row: e_i = soft·S_i + s·T_i + 2k·C_i + bloom·B_i + pinch·P_i + legato_i.
fn row_db(
    i: usize,
    rec: &Record,
    voice: &Voice,
    extras: &StrikeExtras,
    strike_curve_value: f32,
    legato: Option<usize>,
) -> f32 {
    let mut e = 0.0f32;
    if voice.soft != 0.0 && i < rec.soft_pedal_row_db.len() {
        e = voice.soft.mul_add(rec.soft_pedal_row_db[i], 0.0);
    }
    if i < rec.strike_row_db.len() {
        e = strike_curve_value.mul_add(rec.strike_row_db[i], e);
    }
    if voice.celeste != 0.0 && i < rec.celeste_row_db.len() {
        e = (voice.celeste + voice.celeste).mul_add(rec.celeste_row_db[i], e);
    }
    if voice.bloom_gain != 0.0 && i < rec.bloom_row_db.len() {
        e = voice.bloom_gain.mul_add(rec.bloom_row_db[i], e);
    }
    if extras.pinch != 0.0 && i < rec.pinch_db.len() {
        e = extras.pinch.mul_add(rec.pinch_db[i], e);
    }
    if let Some(d) = legato.and_then(|t| rec.legato_db[t].get(i)) {
        e += d;
    }
    e
}

/// The rows' dB terms, spread over the partial positions by linear
/// interpolation at p_u − 1: l_u ← l_u + (ln 10/20)·((1 − α)·e_k + α·e_{k+1}).
fn add_db_over_positions(log_amp: &mut [f32], extra_db: &[f32], positions: &[f32]) {
    let rows = log_amp.len();
    for u in 0..positions.len().min(rows) {
        let p = positions[u] + -1.0;
        if p < rows as f32 {
            let p = p.max(0.0);
            let k = p as u32 as usize;
            let frac = p - k as u32 as f32;
            let j = (k + 1).min(rows - 1);
            let v = lerp(extra_db[k], extra_db[j], frac);
            log_amp[u] = (v as f64).mul_add(DB_TO_LN_F64, log_amp[u] as f64) as f32;
        }
    }
}

/// A ← A·exp(l) per row, vectorised over the rows; below 1e-9 (in double) a
/// row is dropped.
fn apply_row_amplitudes(table: &mut ModeTable, log_amp: &[f32]) {
    let comps = table.components;
    for (r, &l) in log_amp.iter().enumerate() {
        let av = dsp::math::exp_fitted(l);
        let av = if (av as f64) < 1e-9 { 0.0 } else { av };
        for c in 0..comps {
            table.amplitude[r * comps + c] *= av;
        }
    }
}

/// The mean damping over the components of a (1-based) row.
fn mean_row_damping(table: &ModeTable, row: usize) -> f32 {
    let comps = table.components;
    (0..comps).fold(0.0f32, |a, c| a + table.damping[(row - 1) * comps + c]) / comps as f32
}

/// The first extra group's rows, appended: f_c = F_c·P_e, damping the matched
/// row's mean times the partial's, A = scale·exp(l − σ₀·p), silent outside
/// 13.5 Hz..band. The group ends at the first partial whose first component
/// reaches the band; returns the rows appended.
fn append_first_group(
    table: &mut ModeTable,
    rec: &Record,
    na: &NoteArray,
    first: &MatchedGroup<'_>,
    levels: &[f32],
    level_scale: f32,
    kind_scale: f32,
) -> Result<usize, Error> {
    let (rows, comps) = (table.rows, table.components);
    let ex = first.group;
    if levels.is_empty() {
        return Ok(0);
    }
    resize_rows(table, rows + levels.len());
    for (e, &level) in levels.iter().enumerate() {
        if ex.damping[e] == 0.0 {
            return Err(Error::Invalid("an extra partial with no damping"));
        }
        let row = first.rows[e] as usize;
        let mut damp = mean_row_damping(table, row) * ex.damping[e];
        let pos = *rec.positions.get(row - 1).ok_or(Error::Invalid("an extra partial's row has no position"))?;
        let amp = level_scale * (-rec.slope).mul_add(pos, level).exp();
        if na.kind == ExtraPlacement::ScaledByStringLength && 1.0 <= kind_scale {
            damp *= kind_scale;
        }
        if na.band <= ex.positions[e] * first.fundamentals[0] {
            resize_rows(table, rows + e);
            return Ok(e);
        }
        for c in 0..comps {
            let f = first.fundamentals[c] * ex.positions[e];
            let i = (rows + e) * comps + c;
            table.frequency[i] = f;
            table.damping[i] = damp;
            table.amplitude[i] = if f < na.band && f > 13.5 { amp } else { 0.0 };
            table.phase[i] = 0.0;
        }
    }
    Ok(levels.len())
}

/// With one component, each appended row splits into two of half the
/// amplitude, the copy at f·((d₁ − d₀)·scale/f_first + 1).
fn split_single_component_rows(
    table: &mut ModeTable,
    rec: &Record,
    na: &NoteArray,
    rows: usize,
    added: usize,
) -> Result<(), Error> {
    resize_rows(table, rows + 2 * added);
    let f_first = table.frequency[rows];
    if f_first <= 0.0 {
        return Err(Error::Invalid("the first added row's frequency is not above 0"));
    }
    if na.extra_offsets.len() < 2 {
        return Err(Error::Invalid("fewer than two extra offsets"));
    }
    let ratio = ((na.extra_offsets[1] - na.extra_offsets[0]) * rec.extra_offset_scale) / f_first + 1.0;
    for j in 0..added {
        let (src, dst) = (rows + j, rows + j + added);
        table.frequency[dst] = ratio * table.frequency[src];
        table.damping[dst] = table.damping[src];
        table.amplitude[src] *= 0.5;
        table.amplitude[dst] = table.amplitude[src];
        table.phase[dst] = 0.0;
    }
    Ok(())
}

/// The second extra group's rows, appended: f_c = F_c·P_e, damping the matched
/// row's mean times the partial's, A = duplex·exp(l − σ₀·p), silent from the
/// band up.
fn append_second_group(
    table: &mut ModeTable,
    rec: &Record,
    na: &NoteArray,
    second: &MatchedGroup<'_>,
    levels: &[f32],
) -> Result<(), Error> {
    if levels.is_empty() {
        return Ok(());
    }
    let (start, comps) = (table.rows, table.components);
    let ex2 = second.group;
    resize_rows(table, start + levels.len());
    for (e, &level) in levels.iter().enumerate() {
        let row = second.rows[e] as usize;
        let damp = mean_row_damping(table, row) * ex2.damping[e];
        let pos = *rec.positions.get(row - 1).ok_or(Error::Invalid("an extra partial's row has no position"))?;
        let amp = (-rec.slope).mul_add(pos, level).exp();
        for c in 0..comps {
            let f = second.fundamentals[c] * ex2.positions[e];
            let i = (start + e) * comps + c;
            table.frequency[i] = f;
            table.damping[i] = damp;
            table.amplitude[i] = if f < na.band { amp * rec.duplex_level } else { 0.0 };
            table.phase[i] = 0.0;
        }
    }
    Ok(())
}

/// The unison spread: with at least two components,
/// a factor other than 1 and no fewer frequencies than components, each row
/// (of `frequency.len() / components`) moves around its mean
/// `(1/n) · (0 + f₀ + f₁ + …)` to fma(f − mean, factor, mean).
pub fn spread_rows(table: &mut ModeTable, factor: f32) {
    let n = table.components;
    if n < 2 || factor == 1.0 || table.frequency.len() < n {
        return;
    }
    let inv = 1.0 / n as f32;
    for row in table.frequency.chunks_exact_mut(n) {
        let mean = inv * row.iter().fold(0.0f32, |a, &f| a + f);
        for f in row.iter_mut() {
            *f = (*f - mean).mul_add(factor, mean);
        }
    }
}

/// The sum of squares over four-float lanes, fma(x, x, lane),
/// combined (l₀ + l₂) + (l₁ + l₃).
fn energy4(values: &[f32]) -> f32 {
    let mut l = [0f32; 4];
    for g in values.chunks(4) {
        for (a, v) in l.iter_mut().zip(g) {
            *a = v.mul_add(*v, *a);
        }
    }
    lane_sum(l)
}

/// Phantom (sum-frequency) partials from pairs of harmonic rows, the
/// velocity spread of the unisons, and the energy normalisation of the
/// whole table (to the note array's `energy`, times the strike value
/// above 1). `v` is the strike value; with a pinch factor p (`extras`),
/// the largest value of `Record::pinch_db` (first of equals, NaN skipped)
/// gives each phantom the gain 10^(p·−2·max/20).
///
/// # Errors
///
/// [`Error::Invalid`] for a mode table that is not whole rows or a
/// harmonic row past the table. [`Error::Untranslated`] for a table without components.
pub fn phantom_stage(
    table: &mut ModeTable,
    rec: &Record,
    na: &NoteArray,
    v: f32,
    extras: &StrikeExtras,
    random: &mut dsp::rng::Xorshift128,
) -> Result<PhantomOut, Error> {
    let (pinch, pinch_db) = (extras.pinch, &rec.pinch_db);
    let comps = table.components;
    let rows = table.rows;
    let (level, damping) = (&rec.phantom_level, &rec.phantom_damping);
    let vc = v.min(1.0);
    let t = rec.phantom_velocity_db * (1.0 - vc);
    let pg = db_to_gain(t);
    let energy_scale = if v > 1.0 { v * na.energy } else { na.energy };
    let morph = ((1.0 - na.phantom_morph) * LN_MILLI).exp();
    if comps > 0 && !table.frequency.len().is_multiple_of(comps) {
        return Err(Error::Invalid("the mode table is not whole rows"));
    }
    let norm = energy4(&table.amplitude);
    let count = na.phantom_count as usize;
    let start = na.phantom_start as usize;
    let list = &rec.harmonic_rows;
    if let Some(&last) = list.last()
        && rows <= last as usize
    {
        return Err(Error::Invalid("a harmonic row past the table"));
    }
    let key = rec.key as f32;
    let mut out_rows = rows;
    let mean_curve;
    if list.len() < count {
        mean_curve = rec.phantom_gain * interpolate(&level.0, &level.1, 0.0, Boundary::Clamp);
    } else {
        if comps == 0 {
            return Err(Error::Untranslated("phantoms of a table without components"));
        }
        resize_rows(table, rows + count * list.len());
        let mut sum = 0.0f32;
        let mut r = rows;
        if !list.is_empty() && start < start + count {
            let band = na.phantom_band * 0.5;
            let gain = ((v * (rec.phantom_gain * pg)) * 21.0) / key * morph;
            'outer: for b in 0..list.len() {
                let i4 = list[b] as usize * comps;
                if table.frequency[i4] >= band {
                    break;
                }
                for u in start..start + count {
                    if list.len() <= b + u {
                        continue 'outer;
                    }
                    let i5 = list[b + u] as usize * comps;
                    for c in 0..comps {
                        let (s0, s1, d) = (i4 + c, i5 + c, r * comps + c);
                        table.frequency[d] = table.frequency[s0] + table.frequency[s1];
                        table.damping[d] = table.damping[s0] + table.damping[s1];
                        let cv = interpolate(&level.0, &level.1, table.frequency[d], Boundary::Clamp);
                        table.amplitude[d] = (gain * cv) * (table.amplitude[s0] * table.amplitude[s1]);
                        table.phase[d] = table.phase[s0] + table.phase[s1];
                        if pinch != 0.0 && !pinch_db.is_empty() {
                            let max = pinch_db[1..].iter().fold(pinch_db[0], |a, &x| if a < x { x } else { a });
                            let db = (pinch * -2.0) * max;
                            let g = db_to_gain(db);
                            table.amplitude[d] *= g;
                        }
                        sum += cv;
                    }
                    r += 1;
                }
            }
        }
        let added = r > rows;
        for rr in rows..r {
            let s = interpolate(&damping.0, &damping.1, table.frequency[comps * rr], Boundary::Clamp);
            for c in 0..comps {
                table.damping[rr * comps + c] *= s;
            }
        }
        resize_rows(table, r);
        mean_curve = if added { rec.phantom_gain * (sum / ((r - rows) * comps) as f32) } else { 1.0 };
        out_rows = r;
    }
    let mix = mean_curve.mul_add(na.phantom_mix, 1.0 - na.phantom_mix);
    let arg = (((v as f64).powf(3.0) * mix as f64 * (rec.spread + -1.0) as f64 * 60.0) / key as f64 + 1.0) as f32;
    let factor = crate::mode_preparation::random_range(arg, na.spread_modifier, random);
    spread_rows(table, factor);
    let s = energy_scale / (norm.sqrt() + 1.0e-20_f32);
    if s != 1.0 {
        for a in &mut table.amplitude {
            *a *= s;
        }
    }
    let (plane, send) = if 0.0 < na.phantom_mix {
        let k = mean_curve * na.phantom_mix * (21.0 / key);
        (k, na.phantom_quadratic * k)
    } else {
        (0.0, 0.0)
    };
    Ok(PhantomOut { rows: out_rows, quadratic_plane: plane, quadratic_send: send })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference values for C4 at velocities 20, 35, 50 and 65: delays
    /// 232, 36, 5, 0 samples; lifts 207.0394, 1329.1216, 9022.572 and 1e10.
    #[test]
    fn flight_matches_the_trial() {
        let at = |v: f32| flight(0.06, 1.8, v, 0.0, 48000.0);
        assert_eq!(at(0.157_468_65), (232, 207.039_4));
        assert_eq!(at(0.273_678_93), (36, 1_329.121_6));
        assert_eq!(at(0.393_379_63), (5, 9022.572));
        assert_eq!(at(0.512_820_1), (0, 1e10));
    }

    #[test]
    fn angle_wrap() {
        assert!((wrap_angle(0.5) - 0.5).abs() < 1e-6);
        assert!((wrap_angle(7.0) - (7.0 - std::f32::consts::TAU)).abs() < 1e-5);
        assert!((wrap_angle(-4.0) - (-4.0 + std::f32::consts::TAU)).abs() < 1e-5);
    }

    #[test]
    fn level_gain_is_a_power_law_over_the_dynamics_range() {
        let law = LevelLaw {
            scale: 128.0,
            exponent: 1.0 / (20.0 * 128f32.log10()),
            shape: LevelMode::Power,
            percussion_db: 0.0,
        };
        // 54 dB of dynamics: halving the strike drops by 54·log(2)/log(128) dB.
        let a = level_gain(&law, 54.0, 0.0, 0.6);
        let b = level_gain(&law, 54.0, 0.0, 0.3);
        let db = 20.0 * (a / b).log10();
        assert!((db - 54.0 * 2f32.log10() / 128f32.log10()).abs() < 1e-3, "{db}");
        assert_eq!(level_gain(&law, 54.0, 0.0, 0.0), 0.0);
        assert!(level_gain(&law, 54.0, 20.0, 1.0) <= 1.0);
    }

    #[test]
    fn pole_data_blends_neighbouring_curves() {
        let p = PoleData {
            pitches: vec![20.0, 40.0],
            curves: vec![(vec![0.0, 10.0], vec![0.0, 10.0]), (vec![5.0], vec![2.0])],
        };
        let (k, v) = p.curve_at(30.0);
        assert_eq!(k, vec![0.0, 5.0, 10.0]);
        assert_eq!(v, vec![1.0, 3.5, 6.0]);
        assert_eq!(p.value_at(30.0, 10.0), 6.0);
        assert_eq!(p.curve_at(50.0), p.curves[1]);
    }

    #[test]
    fn spread_scales_around_the_row_mean() {
        let mut t = ModeTable::new(2, 1);
        t.frequency = vec![99.0, 101.0];
        spread_rows(&mut t, 2.0);
        assert_eq!(t.frequency, vec![98.0, 102.0]);
    }
}
