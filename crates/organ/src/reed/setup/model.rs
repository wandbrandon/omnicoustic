//! A reed pipe's model: one stop's data read at one key, in physical terms
//! (the trial's `ModeledPipeReed::build`): pitch, bore, the bore's modes at
//! the sample rate, the tongue, the pressure, the noises and filters and the
//! levels the voice is configured from.
//!
//! [`ReedModel::prepare`] reads the stop and solves the bore; the autotune
//! ([`super::autotune`]) is run by the caller (so a cache can stand between)
//! and [`ReedModel::finish`] takes its result.

use super::SetupError;
use super::autotune::{OutputSection, TuneError, TuneInput, TuneModes, TuneResult};
use super::bore::{BoreKey, BoreModes, BoreSolver, LossOption, reed_modes};
use super::discretize::{DiscreteModes, DiscretizeInput, discretize};
use super::spectrum::{SpectrumInput, noise_spectrum};
use crate::filter_bank::{FilterBank, kind_from_code};
use crate::flue::WindSource;
use crate::flue::setup::curve::{self, Interpolation, geometric, held};
use crate::flue::setup::filters::{FilterSpec, MouthFilter, configure_bank};
use crate::flue::setup::pitch::{self, PitchError};
use crate::flue::setup::slot::SlotSettings;
use crate::flue::setup::{AIR, PipeContext};
use crate::reed::{AuxMode, TongueModel};
use crate::shared::{d, draw_fraction};
use dsp::math::{db_to_gain, db_to_gain_f64};
use dsp::rng::Xorshift128;
use effects::eq::BandKind;
use library::instrument::organ as stops;
use library::instrument::organ::{FlowFilter, GrainSpectrum, NoiseColour, Reed, Stop};
use library::{Boundary, Curve, KeyedTable};
use std::f64::consts::PI;

/// 2^(1/12): the tongue starts a semitone above the pipe's pitch.
const SEMITONE_RATIO: f64 = 1.0594630943592953;

/// A keyed table at `pitch`, `count` entries, missing ones 0.
fn keyed_resized(table: &KeyedTable, pitch: f32, count: usize) -> Result<Vec<f32>, curve::CurveReadError> {
    let mut row = curve::keyed(table, pitch)?;
    row.resize(count, 0.0);
    Ok(row)
}

/// The per-mode corrections of the keyed tables: each mode's frequency moves
/// by dF Hz, its Q by dQ and its gain by dG dB.
fn apply_mode_corrections(modes: &mut BoreModes, df: &[f32], dq: &[f32], dg: &[f32]) -> bool {
    for k in 0..modes.omega.len() {
        let w = (d(df[k] + df[k])).mul_add(PI, modes.omega[k]);
        modes.omega[k] = w;
        let q = w / (modes.sigma[k] * 2.0) + d(dq[k]);
        if !(q > 0.0) {
            return false;
        }
        modes.sigma[k] = w / (q + q);
        let g = if dg[k] != 0.0 { d(db_to_gain(dg[k])) } else { 1.0 };
        let g2 = g * g;
        for c in [&mut modes.weight_inlet[k], &mut modes.weight_next[k]] {
            c.re *= g2;
            c.im *= g2;
        }
        for r in &mut modes.real {
            r[k] *= g;
        }
    }
    true
}

/// One pipe's model.
#[derive(Debug, Clone, PartialEq)]
pub struct ReedModel {
    /// The pipe sounds: its bore, modes and autotune succeeded.
    pub valid: bool,
    pub key: u32,
    pub key_index: u32,
    pub folded_key: u32,
    pub division: u32,
    pub stop_slot: u32,
    /// The pitch without footage or random detune, as a MIDI number.
    pub nominal_pitch: f64,
    pub evaluation_pitch: f32,
    pub fundamental: f64,
    pub air_density: f64,
    pub sound_speed: f64,
    pub host_rate: f64,
    pub host_frames: u32,
    pub oversampling: u32,
    pub sample_rate: f64,
    /// The bore's radii and lengths after the shallot's scaling, and the
    /// total length.
    pub radii: [f64; 9],
    pub lengths: [f64; 8],
    pub total_length: f64,
    pub band_limit: f64,
    /// The flow filter's kind (0 none, 1 first-order low-pass).
    pub flow_filter: MouthFilter,
    pub aux_mode: AuxMode,
    /// The pipe's noise seed (0: none) and the bore's loss factor.
    pub aux_seed: u32,
    pub loss: f64,
    pub aux_band_low: f64,
    pub aux_band_high: f64,
    pub aux_level_db: f64,
    pub aux_modulation_depth: f64,
    /// The closure grains' noise spectrum and the resonances' spec.
    pub noise_spectrum: Vec<f32>,
    pub grain_spec: FilterSpec,
    /// The bore's modes (corrected) and at the sample rate.
    pub modes: BoreModes,
    pub discrete: DiscreteModes,
    /// The tongue.
    pub tongue_model: TongueModel,
    pub tongue_q: f64,
    pub opening_gain: f64,
    pub coupling: f64,
    pub softness: f64,
    pub brightness: f32,
    /// The tongue's start frequency (f₀ a semitone up), rad/s, and the
    /// solved one.
    pub tongue_start_omega: f64,
    pub tongue_omega: f64,
    /// The pressure.
    pub pressure_nominal: f64,
    pub pressure_low: f64,
    pub pressure_high: f64,
    pub wind_source: u32,
    pub attack_s: f64,
    pub release_s: f64,
    pub tail_time_constants: u32,
    pub tail_s: f64,
    pub turbulence_low_hz: f64,
    pub turbulence_high_hz: f64,
    pub turbulence_spectrum: Curve,
    pub turbulence_depth: f64,
    pub tremulant_depth: f64,
    /// The envelope of the output gain and fade.
    pub onset_fade_periods: f64,
    pub gain_attack_s: f64,
    pub gain_release_s: f64,
    /// The noises.
    pub flow_noise_colour: NoiseColour,
    /// The flow noise's level in dB (before the slot's air noise is
    /// added in), what it is relative to, and its gain once the autotune's
    /// levels are known.
    pub flow_noise_db: f64,
    pub flow_noise_reference: u32,
    pub flow_noise_gain: f64,
    pub flow_noise_spec: FilterSpec,
    pub radiated_noise_db: f64,
    pub radiated_noise_spec: FilterSpec,
    /// The output equaliser.
    pub output_spec: FilterSpec,
    pub output_filter: FilterBank,
    /// The autotune's results and its three levels (the radiated peak, the
    /// peak of X/Y, the flow's AC peak).
    pub tune: Option<TuneResult>,
    pub levels: [f64; 3],
    /// The level in dB, the output gain and the noise gain.
    pub level_db: f64,
    pub output_gain: f64,
    pub grain_gain: f64,
}

impl ReedModel {
    /// The model up to the autotune, and the autotune's input. `None` for
    /// the input when the pipe is already invalid (its modes failed).
    pub fn prepare(
        stop: &Stop,
        reed: &Reed,
        key_index: u32,
        cx: &PipeContext,
    ) -> Result<(Self, Option<TuneInput>), SetupError> {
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
        // Pitch, as the flue's.
        let tuned = cx.tuning.frequency(folded_key).ok_or(PitchError::Untuned)?;
        let settings = SlotSettings::read(cx.slot, cx.temperament, key as f32)?;
        let detune = (d(settings.detune_cents) / 1200.0).exp2();
        let ratio = held(&footage, folded_key as f32)?;
        let draw = pitch::detune_draw(reed.pitch.detune_seed, key_index);
        let tempered = detune * d(tuned);
        let footed = tempered * d(ratio);
        let spread = (((d(draw) - 0.5) * d(reed.pitch.detune_spread_cents)) / 1200.0).exp2();
        let offset_hz = held(&reed.pitch.frequency_offset_hz, folded_key as f32)?;
        let fundamental = footed.mul_add(spread, d(offset_hz));
        let nominal_pitch = d(pitch::hz_to_midi(tempered as f32, 440.0));
        let raw_pitch = pitch::hz_to_midi(tempered as f32, stop.reference_hz);
        let span = pitch::key_range(stop.curve_range, &footage, folded_key).map_err(PitchError::from)?;
        if span.empty {
            return Err(PitchError::EmptySpan.into());
        }
        let mut x = if raw_pitch < span.low as f32 { span.low as f32 } else { raw_pitch };
        if x > span.high as f32 {
            x = span.high as f32;
        }
        let kc = folded_key as f32;
        // The auxiliary excitation; the synthetic modes and the flow tap are not ported.
        let aux_mode = match reed.aux.mode {
            stops::AuxMode::None => AuxMode::None,
            stops::AuxMode::ClosureGrains => AuxMode::ClosureGrains,
            stops::AuxMode::ModeExtension | stops::AuxMode::FlowTap => return Err(SetupError::AuxMode),
        };
        // The bore.
        let bore = &reed.bore;
        let mut radii = [0.0f64; 9];
        for (j, r) in radii.iter_mut().enumerate() {
            if let Some(c) = bore.radii_m.get(j) {
                *r = d(geometric(c, x)?);
            }
        }
        let mut lengths = [0.0f64; 8];
        for (j, l) in lengths.iter_mut().enumerate() {
            if let Some(c) = bore.lengths_m.get(j) {
                *l = d(geometric(c, x)?);
            }
        }
        let sh = &bore.shallot;
        let radius_factor = sh.radius_scale.mul_add(held(&sh.radius_scale_by_key, x)?, 1.0);
        radii[0] *= d(radius_factor);
        radii[1] *= d(radius_factor);
        let length_factor = sh.length_scale.mul_add(held(&sh.length_scale_by_key, x)?, 1.0);
        lengths[0] *= d(length_factor);
        let mut total_length = lengths[0];
        for j in 1..8 {
            if radii[j + 1] == 0.0 {
                break;
            }
            total_length += lengths[j];
        }
        if total_length > 20.0 {
            return Err(SetupError::BoreTooLong);
        }
        let band_limit = d(cx.constants.reed_band_limit_hz);
        let loss = d(held(&bore.loss_factor, x)?);
        let max_modes = held(&bore.max_modes, x)?.round() as u32;
        let tongue_model = match reed.tongue.model {
            stops::TongueModel::Model1 => TongueModel::First,
            stops::TongueModel::Bilinear => TongueModel::Bilinear,
            stops::TongueModel::Trapezoidal => TongueModel::Trapezoidal,
        };
        let aux = &reed.aux;
        // The grains' band is read geometrically; the other aux modes' ranges linearly.
        let band = if aux_mode == AuxMode::ClosureGrains { Interpolation::Geometric } else { Interpolation::Linear };
        let aux_low_hz = d(curve::eval(&aux.band_low_hz, x, Boundary::Clamp, band)?);
        let aux_high_hz = d(curve::eval(&aux.band_high_hz, x, Boundary::Clamp, band)?);
        let aux_level_db = d(held(&aux.level_db, kc)?);
        let aux_slope_db = d(held(&aux.slope_db, kc)?);
        let pipe_seed = aux.pipe_seeds.get(key_index as usize).copied().unwrap_or(0);
        let flow_filter = match reed.tongue.flow_filter {
            FlowFilter::None => MouthFilter::None,
            FlowFilter::LowPass => MouthFilter::LowPass,
        };
        let key_ = BoreKey {
            radii,
            lengths,
            loss,
            band_limit,
            sound_speed,
            density: air_density,
            viscosity: d(AIR.viscosity),
            specific_heat: d(AIR.specific_heat),
            conductivity: d(AIR.thermal_conductivity),
            heat_capacity_ratio: d(AIR.heat_capacity_ratio),
            max_modes,
            solver: BoreSolver::from_code(bore.solver)?,
            option: LossOption::from_code(bore.solver_option)?,
        };
        let oversampling = match reed.oversampling_keys.len() {
            0 => 1,
            1 => {
                if folded_key >= reed.oversampling_keys[0] {
                    2
                } else {
                    1
                }
            }
            2 => {
                if folded_key >= reed.oversampling_keys[1] {
                    4
                } else if folded_key >= reed.oversampling_keys[0] {
                    2
                } else {
                    1
                }
            }
            _ => return Err(SetupError::OversamplingKeys),
        };
        let host_rate = d(cx.host_rate);
        let sample_rate = oversampling as f64 * host_rate;
        let mut model = ReedModel::skeleton(key, key_index, folded_key, cx);
        model.nominal_pitch = nominal_pitch;
        model.evaluation_pitch = x;
        model.fundamental = fundamental;
        model.air_density = air_density;
        model.sound_speed = sound_speed;
        model.host_rate = host_rate;
        model.host_frames = cx.host_frames;
        model.oversampling = oversampling;
        model.sample_rate = sample_rate;
        model.radii = radii;
        model.lengths = lengths;
        model.total_length = total_length;
        model.band_limit = band_limit;
        model.flow_filter = flow_filter;
        model.aux_mode = aux_mode;
        model.aux_seed = pipe_seed;
        model.loss = loss;
        model.aux_band_low = aux_low_hz;
        model.aux_band_high = aux_high_hz;
        model.aux_level_db = aux_level_db;
        model.aux_modulation_depth = d(aux.modulation_depth);
        model.tongue_model = tongue_model;
        model.wind_source = cx.wind_source;
        if cx.wind_source == WindSource::ControllerTuned.code()
            || (tongue_model == TongueModel::Trapezoidal && cx.slot.tongue_follows_wind)
        {
            return Err(SetupError::WindSource);
        }
        // The modes.
        let modes = reed_modes(&key_)?;
        let Some(mut modes) = modes.filter(|m| m.valid) else { return Ok((model, None)) };
        // The keyed corrections.
        let n = modes.omega.len();
        let key_round = nominal_pitch.round() as f32;
        let mc = &bore.mode_corrections;
        let df = keyed_resized(&mc.frequency_hz, key_round, n)?;
        let dq = keyed_resized(&mc.q, key_round, n)?;
        let dg = keyed_resized(&mc.gain_db, key_round, n)?;
        if !apply_mode_corrections(&mut modes, &df, &dq, &dg) {
            model.modes = modes;
            return Ok((model, None));
        }
        // The output equaliser.
        let eq = &reed.output;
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
        let output_filter = configure_bank(cx.host_rate, std::slice::from_ref(&output_spec), 1, true);
        // The brightness map: the noise level offset and the opening's
        // softness.
        let b = settings.brightness;
        let br = &reed.brightness;
        let noise_curve =
            Curve { knots: vec![0.0, br.default, 1.0], values: vec![br.noise_db_dark, 0.0, br.noise_db_bright] };
        let noise_offset = held(&noise_curve, b)?;
        let soft_dark = held(&br.softness_dark, x)?;
        let soft_bright = held(&br.softness_bright, x)?;
        let soft_default = d(held(&br.softness_default, x)?);
        let mid = { soft_bright.max((soft_default as f32).min(soft_dark)) };
        let softness_curve = Curve { knots: vec![0.0, br.default, 1.0], values: vec![soft_dark, mid, soft_bright] };
        let soft = held(&softness_curve, b)?;
        // The tongue.
        let t = &reed.tongue;
        let tongue_q = d(geometric(&t.q, x)?);
        let opening = {
            let f = t.opening_correction_scale;
            let corr = held(&t.opening_correction, kc)?;
            d(held(&t.opening_gain, x)?) * d(corr.mul_add(f, 1.0))
        };
        let coupling = {
            let f = t.coupling_correction_scale;
            let corr = held(&t.coupling_correction, kc)?;
            d(held(&t.coupling, x)?) * d(corr.mul_add(f, 1.0))
        };
        let softness = (1.0 * d(soft)) * (1.0 * d(soft));
        let tongue_start_omega = (fundamental * SEMITONE_RATIO) * std::f64::consts::TAU;
        // The noise resonances of the closure grains.
        let mut grain_spec = FilterSpec::default();
        let mut grain_level_db = aux_level_db;
        let mut spectrum = Vec::new();
        if aux_mode == AuxMode::ClosureGrains && pipe_seed != 0 {
            grain_level_db += d(noise_offset);
            spectrum = noise_spectrum(&SpectrumInput {
                low_hz: aux_low_hz,
                high_hz: aux_high_hz,
                slope_db: aux_slope_db,
                frequency: fundamental,
                seed: pipe_seed,
                style: u32::from(reed.aux.grain_spectrum == GrainSpectrum::Geometric),
                sample_rate,
            })?;
            grain_spec = grain_resonances(aux_low_hz, aux_high_hz, pipe_seed);
        }
        model.aux_level_db = grain_level_db;
        model.noise_spectrum = spectrum;
        model.grain_spec = grain_spec;
        // The modes at the sample rate.
        let discrete = discretize(&DiscretizeInput {
            model: tongue_model,
            sample_rate,
            first_radius: radii[0],
            density: air_density,
            sound_speed,
            modes: &modes,
        })?;
        let pressure_nominal = d(held(&reed.wind.pressure_nominal, x)?);
        let tune_modes = TuneModes {
            pole_re: discrete.pole_re.clone(),
            pole_im: discrete.pole_im.clone(),
            integral_im: discrete.integral_im.clone(),
            integral_re: discrete.integral_re.clone(),
            drive_re: discrete.drive_re.clone(),
            drive_im: discrete.drive_im.clone(),
            radiation_re: discrete.radiation_re.clone(),
            radiation_im: discrete.radiation_im.clone(),
            feed_through_reed: discrete.feed_through_reed,
            feed_through_radiated: discrete.feed_through_radiated,
        };
        let input = TuneInput {
            model: tongue_model,
            start_omega: tongue_start_omega,
            q: tongue_q,
            softness,
            coupling,
            opening_gain: opening,
            pressure_nominal,
            sample_rate,
            frequency: fundamental,
            band_limit,
            flow_filter,
            modes: tune_modes,
            output_sections: OutputSection::from_bank(&output_filter)?,
            warm: None,
        };
        // The pressure, envelope, noise and level data.
        let w = &reed.wind;
        let e = &reed.envelope;
        let jitter_max = w.jitter_max;
        let depth_default = held(&w.jitter_depth, x)?;
        let m = depth_default.min(jitter_max);
        let depth_curve = Curve { knots: vec![0.0, 0.3, 1.0], values: vec![m * 0.1, m, jitter_max] };
        model.turbulence_depth =
            d(curve::eval(&depth_curve, settings.wind_jitter, Boundary::Clamp, Interpolation::Geometric)?);
        model.turbulence_low_hz = d(reed.turbulence.low_hz);
        model.turbulence_high_hz = d(reed.turbulence.high_hz);
        model.turbulence_spectrum = reed.turbulence.spectrum.clone();
        model.tremulant_depth = d(settings.tremulant) * d(held(&w.tremulant_depth, x)?);
        model.attack_s = d(held(&e.attack_s, x)?);
        model.release_s = d(held(&e.release_s, x)?);
        model.tail_time_constants = held(&e.tail_time_constants, x)? as u32;
        model.onset_fade_periods = d(held(&e.onset_fade_periods, x)?);
        model.gain_attack_s = d(held(&e.gain_attack_s, x)?);
        model.gain_release_s = d(held(&e.gain_release_s, x)?);
        model.pressure_nominal = pressure_nominal;
        model.pressure_low = 0.100_000_001_490_116_12;
        model.pressure_high = 3.0;
        model.tongue_q = tongue_q;
        model.opening_gain = opening;
        model.coupling = coupling;
        model.softness = softness;
        model.brightness = b;
        model.tongue_start_omega = tongue_start_omega;
        model.modes = modes;
        model.discrete = discrete;
        // The noise paths.
        let noise = settings.air_noise_db;
        let fnz = &reed.flow_noise;
        model.flow_noise_colour = fnz.colour;
        model.flow_noise_db = d(held(&fnz.level_db, x)?) + d(noise);
        model.flow_noise_reference = fnz.level_reference;
        let mut flow_spec = FilterSpec::default();
        for band in &fnz.eq {
            let kind = kind_from_code(band.kind as u32).map_err(|_| SetupError::FilterKind)?;
            flow_spec.push(kind, band.frequency, band.gain_db, band.q);
        }
        model.flow_noise_spec = flow_spec;
        let rn = &reed.radiated_noise;
        model.radiated_noise_db = d(noise) + d(held(&rn.level_db, x)?);
        let mut radiated = FilterSpec::default();
        radiated.push(BandKind::LowPass, 13000.0, 0.0, 0.7);
        radiated.push_band(BandKind::HighShelf, &rn.shelf, kc)?;
        for band in &rn.formants {
            radiated.push_band(BandKind::Peak, band, kc)?;
        }
        model.radiated_noise_spec = radiated;
        model.output_spec = output_spec;
        model.output_filter = output_filter;
        model.level_db = d(held(&stop.level_per_key_db, x)?) - 0.5 + d(stop.level_db) + d(settings.volume_db);
        Ok((model, Some(input)))
    }

    /// The model from the autotune's result: a pipe whose autotune did not
    /// converge is invalid and stays silent.
    pub fn finish(mut self, result: TuneResult) -> Self {
        self.valid = result.converged;
        self.tongue_omega = result.tongue_omega;
        let levels = result.levels;
        self.levels = levels;
        let base = if self.flow_noise_reference == 0 { levels[2] } else { self.opening_gain };
        self.flow_noise_gain = base * db_to_gain_f64(self.flow_noise_db);
        self.tail_s = ((self.tongue_q + self.tongue_q) / self.tongue_omega) * f64::from(self.tail_time_constants);
        let l = db_to_gain_f64(self.level_db);
        self.output_gain = (1.0 / levels[0]) * l;
        self.grain_gain = match self.aux_mode {
            AuxMode::ClosureGrains => l,
            AuxMode::FlowTap | AuxMode::None => 0.0,
        };
        self.tune = Some(result);
        self
    }

    /// The whole model: [`Self::prepare`], the autotune and
    /// [`Self::finish`], with the solver given so a cache can stand between.
    pub fn build_with(
        stop: &Stop,
        reed: &Reed,
        key_index: u32,
        cx: &PipeContext,
        solve: &dyn Fn(&TuneInput) -> Result<Option<TuneResult>, TuneError>,
    ) -> Result<Self, SetupError> {
        let (model, input) = Self::prepare(stop, reed, key_index, cx)?;
        let Some(input) = input else { return Ok(model) };
        match solve(&input)? {
            Some(result) => Ok(model.finish(result)),
            None => Ok(model),
        }
    }

    /// [`Self::build_with`] with the autotune run directly.
    pub fn build(stop: &Stop, reed: &Reed, key_index: u32, cx: &PipeContext) -> Result<Self, SetupError> {
        Self::build_with(stop, reed, key_index, cx, &super::autotune::run)
    }
}

/// The five resonances of the closure grains: frequencies drawn between
/// the band's geometric steps, each a +6 dB peak whose Q comes from its
/// distance to the previous one.
fn grain_resonances(low_hz: f64, high_hz: f64, seed: u32) -> FilterSpec {
    let r = (high_hz / low_hz).powf(0.2);
    let e0 = low_hz;
    let e1 = r * e0;
    let e2 = r * e1;
    let e3 = r * e2;
    let e4 = r * e3;
    let e5 = r * e4;
    let edges = [e0, e1, e2, e3, e4, e5];
    let mut rng = Xorshift128::seeded(seed);
    let mut u = [0.0f32; 5];
    for x in &mut u {
        *x = draw_fraction(&mut rng);
    }
    let mut f = [0.0f32; 5];
    for i in 0..5 {
        f[i] = f64::from(u[i]).mul_add(edges[i + 1] - edges[i], edges[i]) as f32;
    }
    let mut spec = FilterSpec::default();
    let two_pi = std::f64::consts::TAU;
    for i in 0..5 {
        let w = f64::from(f[i]) * two_pi;
        let step = if i == 0 { f[1] - f[0] } else { f[i] - f[i - 1] };
        let delta = (f64::from(step) * 0.5) * two_pi;
        let a = (w * (w + delta)) * 1.412_537_544_622_754_4;
        let a2 = (a * a) * 0.668_868_878_517_409_1;
        let b = w.mul_add(2.0, delta);
        let b = delta * b;
        let b2 = (b * b) * 0.318_256_738_556_406_4;
        spec.push(BandKind::Peak, f[i], 6.0, (a2 / b2).sqrt() as f32);
    }
    spec
}

impl ReedModel {
    fn skeleton(key: u32, key_index: u32, folded_key: u32, cx: &PipeContext) -> Self {
        Self {
            valid: false,
            key,
            key_index,
            folded_key,
            division: cx.division,
            stop_slot: cx.stop_slot,
            nominal_pitch: 0.0,
            evaluation_pitch: 0.0,
            fundamental: 0.0,
            air_density: 0.0,
            sound_speed: 0.0,
            host_rate: 0.0,
            host_frames: 0,
            oversampling: 1,
            sample_rate: 0.0,
            radii: [0.0; 9],
            lengths: [0.0; 8],
            total_length: 0.0,
            band_limit: 0.0,
            flow_filter: MouthFilter::None,
            aux_mode: AuxMode::None,
            aux_seed: 0,
            loss: 0.0,
            aux_band_low: 0.0,
            aux_band_high: 0.0,
            aux_level_db: 0.0,
            aux_modulation_depth: 0.0,
            noise_spectrum: Vec::new(),
            grain_spec: FilterSpec::default(),
            modes: BoreModes::default(),
            discrete: DiscreteModes::default(),
            tongue_model: TongueModel::First,
            tongue_q: 0.0,
            opening_gain: 0.0,
            coupling: 0.0,
            softness: 0.0,
            brightness: 0.5,
            tongue_start_omega: 0.0,
            tongue_omega: 0.0,
            pressure_nominal: 0.0,
            pressure_low: 0.0,
            pressure_high: 0.0,
            wind_source: cx.wind_source,
            attack_s: 0.0,
            release_s: 0.0,
            tail_time_constants: 0,
            tail_s: 0.0,
            turbulence_low_hz: 0.0,
            turbulence_high_hz: 0.0,
            turbulence_spectrum: Curve::default(),
            turbulence_depth: 0.0,
            tremulant_depth: 0.0,
            onset_fade_periods: 0.0,
            gain_attack_s: 0.0,
            gain_release_s: 0.0,
            flow_noise_colour: NoiseColour::White,
            flow_noise_db: 0.0,
            flow_noise_reference: 0,
            flow_noise_gain: 0.0,
            flow_noise_spec: FilterSpec::default(),
            radiated_noise_db: 0.0,
            radiated_noise_spec: FilterSpec::default(),
            output_spec: FilterSpec::default(),
            output_filter: FilterBank::default(),
            tune: None,
            levels: [0.0; 3],
            level_db: 0.0,
            output_gain: 0.0,
            grain_gain: 0.0,
        }
    }
}
