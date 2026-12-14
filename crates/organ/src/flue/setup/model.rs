//! A pipe's model: one stop's data read at one key, in physical terms
//! (the trial's `ModeledPipeFlue::build`). Everything the voice is
//! configured from: pitch, geometry, the air column's modes, the jet, the
//! noise, the filters, the regime data and the envelope.
//!
//! Proven against the original's build on real stops (the `flue_pipe`
//! oracle case runs it on stop objects its own loader read): the model's
//! pitch, geometry, modes, jet constants and autotune results match bit for
//! bit (research/organ/notes/flue-autotune-port.md).

use super::autotune::{self, AutoTuneError, AutoTuneInput, AutoTuneResult};
use super::curve::{self, CurveReadError, Interpolation, geometric, held};
use super::filters::{FilterSpec, MouthFilter, configure_bank};
use super::modes::{self, End, ModeParams, Modes};
use super::pitch::{self, Tuning};
use super::slot::SlotSettings;
use super::{AIR, SetupError};
use crate::filter_bank::{FilterBank, kind_from_code};
use crate::flue::{JetKind, Regime};
use crate::shared::d;
use dsp::math::{DB_TO_LN, DB_TO_LN_F64, db_to_gain_f64};
use effects::eq::BandKind;
use library::instrument::organ::{Flue, JetModel, PipeConstants, PipeForm, Stop};
use library::preset::organ::Slot;
use library::{Boundary, Curve, KeyedTable};
use std::f64::consts::PI;

/// Where and how a pipe sounds, besides its stop's data.
#[derive(Debug, Clone, Copy)]
pub struct PipeContext<'a> {
    /// The slot that draws the stop: its settings and fold offset.
    pub slot: &'a Slot,
    /// The preset's temperament offsets, cents over the key.
    pub temperament: &'a Curve,
    pub tuning: &'a Tuning,
    pub constants: &'a PipeConstants,
    /// The style's wind source (0: the pipe's own pressure schedule).
    pub wind_source: u32,
    pub host_rate: f32,
    pub host_frames: u32,
    /// The attack noise's seed: 845213 plus the stops of the same code
    /// before this one in its division.
    pub noise_seed: u32,
    /// The division and the stop slot whose wind the pipe takes.
    pub division: u32,
    pub stop_slot: u32,
}

/// The jet's model constants.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct JetSetup {
    /// The windway or the scaled jet (the table jet is not set up).
    pub model: JetKind,
    /// The jet thickness (windway jet), m.
    pub windway: f64,
    /// y₀ with its random part (scaled by the windway for the windway jet).
    pub offset: f64,
    /// The scaled jet's drive scale, gain and loss.
    pub drive_scale: f64,
    pub gain: f64,
    /// The jet gain before the brightness.
    pub neutral_gain: f64,
    pub bernoulli: f64,
    /// The windway jet's velocity factor and spreading exponent.
    pub velocity_factor: f64,
    pub spreading: f64,
    /// The jet speed coefficient.
    pub speed: f64,
}

/// The chiff's data at the pipe.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChiffSetup {
    /// The mode it drives (none: no chiff). A mode the pipe does not have
    /// (past its last) also gives no chiff: see [`Self::drives`].
    pub mode: Option<usize>,
    pub duration: f64,
    pub jet_gain: f64,
    pub prototype_db: f64,
    pub level_db: f64,
    pub level_spread_db: f64,
}

impl ChiffSetup {
    /// The mode the chiff drives, when the pipe has `modes` modes and one of
    /// them is it.
    pub fn drives(&self, modes: usize) -> Option<usize> {
        self.mode.filter(|&k| k < modes)
    }
}

/// One pipe's model.
#[derive(Debug, Clone, PartialEq)]
pub struct PipeModel {
    /// The pipe sounds (its modes and autotune succeeded, its jet delay is
    /// over a sample).
    pub valid: bool,
    pub key: u32,
    pub key_index: u32,
    pub folded_key: u32,
    pub division: u32,
    pub stop_slot: u32,
    /// The pitch without footage or random detune, as a MIDI number.
    pub nominal_pitch: f64,
    /// The pitch the curves are read at.
    pub evaluation_pitch: f32,
    pub fundamental: f64,
    pub air_density: f64,
    pub sound_speed: f64,
    pub host_rate: f64,
    pub host_frames: u32,
    pub oversampling: u32,
    pub sample_rate: f64,
    pub form: PipeForm,
    pub radius: f64,
    pub cutup: f64,
    pub mouth_width: f64,
    pub bore_area: f64,
    pub mouth_area: f64,
    pub length: f64,
    pub band_limit: f64,
    pub mouth_filter: MouthFilter,
    pub end_output_by_bore_area: bool,
    pub modes: Modes,
    pub jet: JetSetup,
    /// Each mode's share of the mouth velocity (linear).
    pub mouth_weight: Vec<f64>,
    pub brightness: f32,
    /// The brightness's cut of mode 0's coupling, dB (0 unless darker).
    pub brightness_cut_db: f64,
    pub bright: bool,
    pub turbulence_attack_s: f32,
    pub noise_seed: u32,
    pub attack_correlation: f64,
    pub attack_noise_db: f64,
    pub sustain_noise_db: f64,
    pub radiated_noise_db: f64,
    pub custom_noise_filter: bool,
    pub jet_noise_spec: FilterSpec,
    pub radiated_noise_spec: FilterSpec,
    /// The regime the controller moves toward (none: it holds still).
    pub regime_law: Option<Regime>,
    pub regime_gain: Vec<f64>,
    pub regime_damping: Vec<f64>,
    pub start_harmonic_db: Vec<f64>,
    pub regime_coupling: Vec<f64>,
    pub start_harmonic_mode: u32,
    pub pressure_low: f64,
    pub pressure_nominal: f64,
    pub pressure_high: f64,
    pub attack_s: f64,
    pub release_s: f64,
    pub tail_time_constants: i32,
    pub onset_pressure: f64,
    pub onset_width: f64,
    pub turbulence_low_hz: f64,
    pub turbulence_high_hz: f64,
    pub turbulence_spectrum: Curve,
    pub turbulence_depth: f64,
    pub tremulant_depth: f64,
    pub release_fade_s: f64,
    pub channels: u32,
    pub output_spec: FilterSpec,
    pub output_filter: FilterBank,
    pub wind_source: u32,
    /// After the autotune.
    pub autotune: AutoTuneResult,
    /// The first run's jet frequency and level 0x68 (the neutral
    /// brightness's references).
    pub neutral_jet_frequency: f64,
    pub neutral_level: f64,
    pub tail_s: f64,
    pub level_db: f64,
    pub mouth_gain: f64,
    pub end_gain: f64,
    pub onset_fade_periods: f64,
    pub chiff: ChiffSetup,
}

/// A keyed table at `pitch`, `count` entries, missing ones as `missing`.
fn keyed_values(table: &KeyedTable, pitch: f32, count: usize, missing: f64) -> Result<Vec<f64>, CurveReadError> {
    let row = curve::keyed(table, pitch)?;
    Ok((0..count).map(|k| row.get(k).map_or(missing, |&v| d(v))).collect())
}

impl PipeModel {
    /// The model up to the autotune, and the autotune's input. The
    /// pipe's `autotune`, levels and gains are filled by [`Self::finish`].
    pub fn prepare(
        stop: &Stop,
        flue: &Flue,
        key_index: u32,
        cx: &PipeContext,
    ) -> Result<(Self, AutoTuneInput), SetupError> {
        let compass = stop.compass;
        let key = compass.low + key_index;
        if compass.disabled || key > compass.high {
            return Err(SetupError::OutsideCompass);
        }
        let offset = cx.slot.key_offset;
        let folded_key = if offset == 0 {
            key
        } else {
            pitch::fold_key(compass.low as i32, compass.high as i32, key_index as i32, offset) as u32
        };
        let air_density = d(AIR.density);
        let sound_speed = d(AIR.sound_speed);
        let footage = pitch::extend_footage(&stop.footage_ratio, stop.curve_range)?;
        // Pitch.
        let tuned = cx.tuning.frequency(folded_key).ok_or(pitch::PitchError::Untuned)?;
        let settings = SlotSettings::read(cx.slot, cx.temperament, key as f32)?;
        let detune = (d(settings.detune_cents) / 1200.0).exp2();
        let ratio = held(&footage, folded_key as f32)?;
        let draw = pitch::detune_draw(flue.pitch.detune_seed, key_index);
        let tempered = detune * d(tuned);
        let footed = tempered * d(ratio);
        let spread = (((d(draw) - 0.5) * d(flue.pitch.detune_spread_cents)) / 1200.0).exp2();
        let offset_hz = held(&flue.pitch.frequency_offset_hz, folded_key as f32)?;
        let fundamental = footed.mul_add(spread, d(offset_hz));
        let nominal_pitch = d(pitch::hz_to_midi(tempered as f32, 440.0));
        let raw_pitch = pitch::hz_to_midi(tempered as f32, stop.reference_hz);
        let span = pitch::key_range(stop.curve_range, &footage, folded_key).map_err(pitch::PitchError::from)?;
        if span.empty {
            return Err(pitch::PitchError::EmptySpan.into());
        }
        let (lo, hi) = (span.low, span.high);
        let mut evaluation_pitch = if raw_pitch < lo as f32 { lo as f32 } else { raw_pitch };
        if evaluation_pitch > hi as f32 {
            evaluation_pitch = hi as f32;
        }
        let x = evaluation_pitch;
        // Geometry.
        let g = &flue.geometry;
        let r0 = d(geometric(&g.radius_m, x)?);
        let radius = r0 * (d(g.radius_random_octaves) * d(held(&g.radius_random_by_key, x)?)).exp2();
        let cutup = d(geometric(&g.mouth_cutup_m, x)?);
        let mouth_width = (radius * std::f64::consts::TAU) / d(held(&g.mouth_width_ratio, x)?);
        let bore_area = radius * radius * PI;
        let mouth_area = mouth_width * cutup;
        let (form, end, count, untuned, x_area) = match flue.form {
            PipeForm::Stopped => (flue.form, End::Stopped, 10, (sound_speed * 0.25) / fundamental, mouth_area / PI),
            PipeForm::Open => (
                flue.form,
                End::Open,
                20,
                // The end correction fused into the half-wave length.
                radius.mul_add(-0.6, (sound_speed * 0.5) / fundamental),
                mouth_area * std::f64::consts::FRAC_1_PI,
            ),
        };
        let length = untuned + ((x_area.sqrt() * -0.82) * bore_area) / mouth_area;
        let band_limit = d(cx.constants.flue_band_limit_hz);
        let host_rate = d(cx.host_rate);
        let keys = &flue.oversampling_keys;
        let oversampling = match keys.len() {
            0 => 1,
            1 => {
                if folded_key >= keys[0] {
                    2
                } else {
                    1
                }
            }
            2 => {
                if folded_key >= keys[1] {
                    4
                } else if folded_key >= keys[0] {
                    2
                } else {
                    1
                }
            }
            _ => return Err(SetupError::OversamplingKeys),
        };
        let sample_rate = oversampling as f64 * host_rate;
        let end_output_by_bore_area = flue.output.end_output_by_bore_area;
        // The modes.
        let params = ModeParams {
            sound_speed,
            air_density,
            viscosity: d(AIR.viscosity),
            fundamental,
            end,
            radius,
            cutup,
            mouth_width,
            bore_area,
            length,
            wall: 0.001,
            count,
            band_limit,
            sample_rate,
            end_output_by_bore_area,
        };
        let modes = modes::build(&params);
        let valid = modes.is_some();
        let modes = modes.unwrap_or_default();
        let n = modes.frequency.len();
        // The jet.
        let j = &flue.jet;
        let jet_offset = d(held(&j.offset, x)?);
        let random_offset = d(j.offset_random) * d(held(&j.offset_random_by_key, x)?);
        let mut jet = JetSetup { speed: 0.0, ..JetSetup::default() };
        match j.model {
            JetModel::Windway => {
                jet.model = JetKind::Windway;
                jet.windway = cutup / d(geometric(&g.cutup_to_windway_ratio, x)?);
                jet.offset = jet.windway * (jet_offset + random_offset);
                let s = cx.constants.windway_jet.bernoulli_section;
                jet.bernoulli = (air_density * 0.5) / d(s * s);
                jet.spreading = d(cx.constants.windway_jet.spreading);
                jet.velocity_factor = d(cx.constants.windway_jet.velocity_factor);
            }
            JetModel::Scaled => {
                jet.model = JetKind::Scaled;
                jet.offset = jet_offset + random_offset;
                jet.drive_scale = d(held(&j.drive_scale, x)?);
                jet.bernoulli = d(held(&j.bernoulli_loss, x)?);
                jet.gain = d(held(&j.gain, x)?);
            }
            JetModel::Table => return Err(SetupError::TableJet),
        }
        jet.neutral_gain = jet.gain;
        // Brightness.
        let b = settings.brightness;
        let dark = d(held(&flue.brightness.dark_db, x)?);
        let bright = d(held(&flue.brightness.bright_db, x)?);
        let db = if b < 0.5 {
            (d(b) + d(b)).mul_add(-dark, dark)
        } else if b > 0.5 {
            ((d(b) - 0.5) + (d(b) - 0.5)) * bright
        } else {
            0.0
        };
        let brightness_cut_db = (-db).max(0.0);
        let amp = db_to_gain_f64(db);
        if jet.model == JetKind::Windway {
            jet.spreading += (amp.ln() * jet.windway) / cutup;
        } else {
            jet.gain *= amp;
        }
        if !(jet.bernoulli >= 0.0) {
            return Err(SetupError::NegativeBernoulli);
        }
        let weights_db = curve::keyed(&flue.mode_mouth_weight_db, x)?;
        let mouth_weight: Vec<f64> = (0..n)
            .map(|k| match weights_db.get(k) {
                Some(&v) if v != 0.0 => d((v * DB_TO_LN).exp()),
                _ => 1.0,
            })
            .collect();
        jet.speed = d(held(&j.speed, x)?);
        // Noise.
        let noise = settings.air_noise_db;
        let chiff = settings.chiff_db;
        let jn = &flue.jet_noise;
        let turbulence_attack_s = held(&jn.attack_s, x)?;
        let attack_correlation = {
            let c = d(jn.attack_correlation);
            c.clamp(0.0, 1.0)
        };
        let attack_noise_db = d(held(&jn.attack_db, x)?) + d(chiff);
        let sustain_noise_db = d(noise) + d(held(&jn.sustain_db, x)?);
        let shelf_hz = { (fundamental * 30.0).min(13000.0) };
        let mut jet_noise_spec = FilterSpec::default();
        if jn.custom_filter {
            for band in &jn.custom_bands {
                let kind = kind_from_code(band.kind as u32).map_err(|_| SetupError::FilterKind)?;
                jet_noise_spec.push(kind, band.frequency, band.gain_db, band.q);
            }
        }
        if jn.shelf_db != 0.0 {
            jet_noise_spec.push(BandKind::HighShelf, shelf_hz as f32, jn.shelf_db, 0.5);
        }
        let rn = &flue.radiated_noise;
        let radiated_noise_db = d(noise) + d(held(&rn.level_db, x)?);
        let mut radiated_noise_spec = FilterSpec::default();
        radiated_noise_spec.push(BandKind::LowPass, 13000.0, 0.0, 0.7);
        let k = folded_key as f32;
        radiated_noise_spec.push_band(BandKind::HighShelf, &rn.shelf, k)?;
        for band in &rn.formants {
            radiated_noise_spec.push_band(BandKind::Peak, band, k)?;
        }
        // Regime and start-state data.
        let regime_law = if host_rate != sample_rate {
            Some(Regime::Shift)
        } else if flue.regime.law > 3 {
            return Err(SetupError::RegimeLaw);
        } else {
            Regime::from_law(flue.regime.law)
        };
        let gains = keyed_values(&flue.regime.gain_by_mode, x, n, f64::NAN)?;
        let regime_gain: Vec<f64> = gains.iter().map(|&v| if v.is_nan() { 0.0 } else { fundamental * v }).collect();
        let regime_damping = keyed_values(&flue.regime.damping_by_mode, x, n, 0.0)?;
        let start_harmonic_db = keyed_values(&flue.start.harmonic_db, x, n, -500.0)?;
        let couplings = curve::keyed(&flue.regime.coupling_db_by_mode, x)?;
        let regime_coupling: Vec<f64> = (0..n)
            .map(|k| {
                let Some(&phi) = couplings.get(k) else { return 0.0 };
                let x = if k == 0 {
                    if brightness_cut_db != 0.0 { brightness_cut_db + d(phi) } else { d(phi) }
                } else if chiff < 0.0 {
                    d(phi) + d(chiff)
                } else {
                    d(phi)
                };
                if x <= -49.5 {
                    -1.0
                } else if x == 0.0 {
                    0.0
                } else {
                    (x * DB_TO_LN_F64).exp() - 1.0
                }
            })
            .collect();
        // Envelope, turbulence, tremulant.
        let w = &flue.wind;
        let e = &flue.envelope;
        let depth_max = held(&w.jitter_depth_max, x)?;
        let depth_default = held(&w.jitter_depth, x)?;
        let m = depth_default.min(depth_max);
        let depth_curve = Curve { knots: vec![0.0, 0.3, 1.0], values: vec![m * 0.1, m, depth_max] };
        let turbulence_depth =
            d(curve::eval(&depth_curve, settings.wind_jitter, Boundary::Clamp, Interpolation::Geometric)?);
        let channels = if form == PipeForm::Open { 2 } else { 1 };
        // The output equaliser.
        let eq = &flue.output.eq;
        let mut output_spec = FilterSpec::default();
        output_spec.push_band(BandKind::LowShelf, &eq.low_shelf, x)?;
        output_spec.push_band(BandKind::HighShelf, &eq.high_shelf, x)?;
        for band in &eq.peaks {
            output_spec.push_band(BandKind::Peak, band, x)?;
        }
        let harmonics = curve::keyed(&eq.harmonic_db, x)?;
        let below = (band_limit / fundamental) as i32 as u32 as usize;
        for (h, &db) in harmonics.iter().enumerate().take(32.min(below)) {
            if db == 0.0 {
                continue;
            }
            let g = db.clamp(-20.0, 20.0);
            let f = (fundamental * (h + 1) as f64) as f32;
            let w = ((d(f) * PI) / (host_rate * 0.5)) as f32;
            let xw = ((w * 0.346_573_6) / w.sin()) * (0.4 / (h as f64 + 1.0)) as f32;
            let q = 1.0 / (xw.sinh() + xw.sinh());
            output_spec.push(BandKind::Peak, f, g, q);
        }
        let output_filter = configure_bank(cx.host_rate, std::slice::from_ref(&output_spec), channels, false);
        let model = PipeModel {
            valid,
            key,
            key_index,
            folded_key,
            division: cx.division,
            stop_slot: cx.stop_slot,
            nominal_pitch,
            evaluation_pitch,
            fundamental,
            air_density,
            sound_speed,
            host_rate,
            host_frames: cx.host_frames,
            oversampling,
            sample_rate,
            form,
            radius,
            cutup,
            mouth_width,
            bore_area,
            mouth_area,
            length,
            band_limit,
            mouth_filter: MouthFilter::from_code(cx.constants.mouth_filter_kind).ok_or(SetupError::MouthFilter)?,
            end_output_by_bore_area,
            modes,
            jet,
            mouth_weight,
            brightness: b,
            brightness_cut_db,
            bright: b > 0.5,
            turbulence_attack_s,
            noise_seed: cx.noise_seed,
            attack_correlation,
            attack_noise_db,
            sustain_noise_db,
            radiated_noise_db,
            custom_noise_filter: jn.custom_filter,
            jet_noise_spec,
            radiated_noise_spec,
            regime_law,
            regime_gain,
            regime_damping,
            start_harmonic_db,
            regime_coupling,
            start_harmonic_mode: flue.start.harmonic_mode,
            pressure_low: d(held(&w.pressure_low, x)?),
            pressure_nominal: d(held(&w.pressure_nominal, x)?),
            pressure_high: 20.0,
            attack_s: d(held(&e.attack_s, x)?),
            release_s: d(held(&e.release_s, x)?),
            tail_time_constants: held(&e.tail_time_constants, x)? as i32,
            onset_pressure: d(held(&j.onset_pressure, x)?),
            onset_width: d(held(&j.onset_width, x)?),
            turbulence_low_hz: d(flue.turbulence.low_hz),
            turbulence_high_hz: d(flue.turbulence.high_hz),
            turbulence_spectrum: flue.turbulence.spectrum.clone(),
            turbulence_depth,
            tremulant_depth: d(settings.tremulant) * d(held(&w.tremulant_depth, x)?),
            release_fade_s: d(held(&e.release_fade_periods, x)?) / fundamental,
            channels,
            output_spec,
            output_filter,
            wind_source: cx.wind_source,
            autotune: AutoTuneResult::default(),
            neutral_jet_frequency: 0.0,
            neutral_level: 0.0,
            tail_s: 0.0,
            level_db: d(held(&stop.level_per_key_db, x)?) - 0.5 + d(stop.level_db) + d(settings.volume_db),
            mouth_gain: 0.0,
            end_gain: 0.0,
            onset_fade_periods: d(held(&e.onset_fade_periods, x)?),
            chiff: ChiffSetup::default(),
        };
        let input = model.autotune_input(model.jet.neutral_gain, model.modes.frequency.clone());
        // The chiff, read at the evaluation pitch rounded to a key.
        let mut model = model;
        let kc = evaluation_pitch.round();
        let c = &flue.chiff;
        model.chiff = ChiffSetup {
            mode: if chiff < -49.9 { None } else { usize::try_from(held(&c.mode, kc)? as i32 - 1).ok() },
            duration: d(held(&c.duration_s, kc)?),
            jet_gain: d(held(&c.jet_gain, kc)?),
            prototype_db: d(held(&c.prototype_db, kc)?),
            level_db: d(held(&c.level_db, kc)?) + d(chiff),
            level_spread_db: d(held(&c.level_spread_db, kc)?),
        };
        Ok((model, input))
    }

    fn autotune_input(&self, jet_gain: f64, mode_frequencies: Vec<f64>) -> AutoTuneInput {
        let (output_channels, output_stages) = autotune::output_stages(&self.output_filter);
        AutoTuneInput {
            air_density: self.air_density,
            windway: self.jet.windway,
            cutup: self.cutup,
            mouth_width: self.mouth_width,
            bore_area: self.bore_area,
            jet_offset: self.jet.offset,
            jet_model: self.jet.model.code(),
            spreading: self.jet.spreading,
            velocity_factor: self.jet.velocity_factor,
            jet_speed: self.jet.speed,
            bernoulli: self.jet.bernoulli,
            jet_gain,
            drive_scale: self.jet.drive_scale,
            mouth_weight: self.mouth_weight.clone(),
            nominal_pressure: self.pressure_nominal,
            host_rate: self.host_rate,
            sample_rate: self.sample_rate,
            band_limit: self.band_limit,
            fundamental: self.fundamental,
            mouth_filter: self.mouth_filter,
            modes: self.modes.clone(),
            mode_frequencies,
            output_channels,
            output_stages,
        }
    }

    /// The second autotune input, when the brightness moved the jet gain:
    /// the first run's frequencies, the bright gain.
    pub fn second_autotune_input(&self, first: &AutoTuneResult) -> Option<AutoTuneInput> {
        (self.jet.gain != self.jet.neutral_gain)
            .then(|| self.autotune_input(self.jet.gain, first.mode_frequencies.clone()))
    }

    /// The model from the autotune's results: the first run's, and the
    /// second's when the brightness moved the jet gain.
    pub fn finish(mut self, first: AutoTuneResult, second: Option<AutoTuneResult>, balance_db: f32) -> Self {
        self.neutral_level = first.levels[1];
        self.neutral_jet_frequency = first.jet_frequency;
        let r = second.unwrap_or(first);
        self.valid &= r.ok;
        let modes = &self.modes;
        let f = r.mode_frequencies.first().copied().unwrap_or(f64::NAN);
        let q = modes.quality.first().copied().unwrap_or(f64::NAN);
        self.tail_s = ((q / f) * (1.0 / PI)) * self.tail_time_constants as f64;
        if self.sample_rate / ((self.jet.speed * r.jet_frequency) * self.pressure_nominal) <= 1.0 {
            self.valid = false;
        }
        let a = db_to_gain_f64(self.level_db);
        let (mouth_level, end_level) = (r.levels[2], r.levels[3]);
        if !self.end_output_by_bore_area {
            let louder = if end_level > mouth_level { end_level } else { mouth_level };
            let g = (1.0 / louder) * a;
            self.mouth_gain = (g * self.mouth_area) / self.bore_area;
            self.end_gain = g;
        } else if self.form == PipeForm::Stopped {
            let g = (1.0 / mouth_level) * a;
            self.mouth_gain = g;
            self.end_gain = (g * self.bore_area) / self.mouth_area;
        } else {
            let g = (1.0 / end_level) * a;
            self.mouth_gain = (g * self.mouth_area) / self.bore_area;
            self.end_gain = g;
            let b = d(balance_db);
            if balance_db > 0.0 {
                self.mouth_gain *= (b * -DB_TO_LN_F64).exp();
            } else if balance_db < 0.0 {
                self.end_gain = g * (b * DB_TO_LN_F64).exp();
            }
        }
        if let Some(k) = self.chiff.mode {
            let fm = r.mode_frequencies.get(k).copied().unwrap_or(f64::NAN);
            if self.sample_rate / ((self.jet.speed * fm) * self.pressure_nominal) <= 1.0 {
                self.chiff.mode = None;
            }
        }
        self.autotune = r;
        self
    }

    /// The whole model: [`Self::prepare`], the autotune (once, or twice
    /// when the brightness moved the jet gain) and [`Self::finish`].
    pub fn build(stop: &Stop, flue: &Flue, key_index: u32, cx: &PipeContext) -> Result<Self, SetupError> {
        Self::build_with(stop, flue, key_index, cx, &autotune::run)
    }

    /// [`Self::build`] with the autotune's solver given, so a cache can
    /// stand between ([`super::cache::AutoTuneCache::run`]).
    pub fn build_with(
        stop: &Stop,
        flue: &Flue,
        key_index: u32,
        cx: &PipeContext,
        solve: &dyn Fn(&AutoTuneInput) -> Result<AutoTuneResult, AutoTuneError>,
    ) -> Result<Self, SetupError> {
        let (model, input) = Self::prepare(stop, flue, key_index, cx)?;
        if !model.valid {
            // The modes failed: the original stops here, the pipe silent.
            return Ok(model);
        }
        let first = solve(&input)?;
        let second = match model.second_autotune_input(&first) {
            Some(input) => Some(solve(&input)?),
            None => None,
        };
        Ok(model.finish(first, second, flue.output.mouth_end_balance_db))
    }
}
