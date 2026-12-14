//! The voice from a pipe's model (the trial's `FlueSynthesis` configure,
//! slot 0): the model's doubles rounded to the voice's floats, each mode
//! discretised (bilinear damping, semi-implicit rotation), the filters
//! designed, the turbulence bank, the regime controller and the two
//! prototype states set up, and the libc `rand()` draws taken.
//!
//! It starts from the voice as the original's constructor leaves it (the
//! decimator by 4's taps, the generators' constant seed, the jet's
//! two-point tables, cleared schedules) and is proven against the
//! original's configure on real stops, field by field (the `flue_pipe`
//! oracle case; research/organ/notes/flue-autotune-port.md). The modes'
//! state and the regime controller's peaks are sized here but written by
//! the reset.

use super::filters::{block_biquad, configure_bank, mouth_filter, rbj_biquad};
use super::model::PipeModel;
use super::start::{self, HarmonicMap};
use super::{SetupError, regime, turbulence};
use crate::audio::AudioBuf;
use crate::decimator::{Decimator2, decimator4_taps};
use crate::flue::{Biquad, DemoMute, FlueVoice, JetKind, Oversampling, Ring, TransientJet, WindSource};
use crate::libc_rand::CRand;
use crate::ramp::SCurveRamp;
use crate::shared::{f, lanes};
use crate::table::LinearTable;
use dsp::math::db_to_gain_f64;
use dsp::rng::{Xorshift128, lcg_state};
use dsp::signal::one_pole::OnePole;
use effects::eq::BandKind;
use library::instrument::organ::PipeForm;

/// The window of every transient jet's random gain: four values and a mode.
/// 4/π, which a jet of cut-up and windway scales its turbulence by.
const FOUR_OVER_PI: f64 = 4.0 / std::f64::consts::PI;

const TRANSIENT_SHAPE: [f32; 5] = [7.01, 5.0, 2.0, 5.0, 0.5];

/// The jet's tables as the model's constructor leaves them, two zero
/// values over [0, 1]; only the table jet (not ported) fills them.
fn constructed_table() -> LinearTable {
    LinearTable { scale: 1.0, offset: -0.0, values: vec![0.0; 2], slopes: vec![0.0; 2] }
}

/// An S-curve gain ramp resting at `value`.
fn resting(value: f32) -> SCurveRamp {
    SCurveRamp { value, target: value, ..SCurveRamp::default() }
}

/// Configures a voice from a valid pipe model. `rand` is the program's
/// libc generator: a pipe with a chiff draws once for it, then every pipe
/// once for its noise.
pub fn configure(m: &PipeModel, rand: &mut CRand) -> Result<FlueVoice, SetupError> {
    if !m.valid {
        return Err(SetupError::InvalidPipe);
    }
    let at = &m.autotune;
    let mut v = FlueVoice::default();
    let fs = f(m.sample_rate);
    let hr = f(m.host_rate);
    let os = m.oversampling;
    let n = m.modes.frequency.len();
    v.key = f(m.nominal_pitch).round() as i32;
    v.division = m.division;
    v.stop = m.stop_slot;
    v.sample_rate = fs;
    v.sample_period = 1.0 / fs;
    v.host_frames = m.host_frames;
    v.oversampling = Oversampling::from_factor(os).ok_or(SetupError::OversamplingKeys)?;
    v.oversampling_inverse = f(1.0 / os as f64);
    v.frames = os * m.host_frames;
    if !v.frames.is_multiple_of(4) {
        return Err(SetupError::BlockLength);
    }
    let frames = v.frames;
    v.jet.model = m.jet.model;
    let table_offset = f(m.jet.offset);
    v.jet.table_offset = table_offset;
    let windway = f(m.jet.windway);
    let width = f(m.mouth_width);
    let density = f(m.air_density);
    let f0 = f(m.fundamental);
    let cutup = f(m.cutup);
    v.fundamental = f0;
    // The modes' observation weights, frequencies and qualities.
    let modes = &m.modes;
    let mut a: Vec<f32> = modes.mouth_a.iter().map(|&x| f(x)).collect();
    let mut b: Vec<f32> = modes.mouth_b.iter().map(|&x| f(x * 0.5)).collect();
    let mut c: Vec<f32> = modes.end_c.iter().map(|&x| f(x)).collect();
    let mut dd: Vec<f32> = modes.end_d.iter().map(|&x| f(x * 0.5)).collect();
    let start_weight: Vec<f32> = modes.start_weight.iter().map(|&x| f(x)).collect();
    let frequency: Vec<f32> = (0..n).map(|k| f(at.mode_frequencies.get(k).copied().unwrap_or(f64::NAN))).collect();
    let quality: Vec<f32> = modes.quality.iter().map(|&x| f(x)).collect();
    if m.jet.model != JetKind::Windway {
        let s = f(at.jet_frequency * (density * cutup) as f64);
        for x in a.iter_mut().chain(b.iter_mut()).chain(c.iter_mut()).chain(dd.iter_mut()) {
            *x *= s;
        }
    }
    // Timing.
    v.timing.attack = (m.attack_s * fs as f64).ceil() as u64;
    v.timing.release = (m.release_s * fs as f64).ceil() as u64;
    v.timing.attack_inverse = 1.0 / v.timing.attack as f32;
    v.timing.release_inverse = 1.0 / v.timing.release as f32;
    v.timing.tail = (m.tail_s * fs as f64).ceil() as u64;
    v.envelope.unreleased_off = 0u64.wrapping_sub(1001).wrapping_sub(v.timing.release.wrapping_add(v.timing.tail));
    if at.jet_frequency.is_nan() {
        return Err(SetupError::InvalidPipe);
    }
    // The pressure map and the jet's gate.
    let low = f(m.pressure_low);
    let mid = f(m.pressure_nominal);
    v.jet.resting_pressure = low;
    v.jet.table_argument_scale = 1.0 / mid;
    v.envelope.map.low = low;
    v.envelope.map.nominal = mid;
    v.envelope.map.current = mid;
    v.envelope.map.high = f(m.pressure_high);
    v.envelope.map.wind = 1.0;
    v.envelope.pressure_ramp = resting(mid);
    let onset = f(m.onset_pressure);
    let width_p = f(m.onset_width);
    v.jet.onset_pressure = onset;
    v.jet.full_pressure = onset + width_p;
    v.jet.onset_width_inverse = 1.0 / width_p;
    v.wind.turbulence_depth = f(m.turbulence_depth);
    v.wind.bank = turbulence::configure(
        f(m.turbulence_low_hz),
        f(m.turbulence_high_hz),
        &m.turbulence_spectrum,
        fs,
        32,
        Xorshift128(turbulence::GENERATOR_SEED),
    )?;
    v.jet.delay_coefficient = f(fs as f64 / (m.jet.speed * at.jet_frequency));
    let shortest_delay = f(1.0 / (at.jet_frequency * (m.jet.speed * onset as f64)));
    if !(v.jet.delay_coefficient / mid > 1.0) {
        return Err(SetupError::InvalidPipe);
    }
    v.jet.bernoulli = -f(m.jet.bernoulli);
    // The regime controller's margin on mode 0's steady amplitude.
    let aref = f(at.reference_amplitude);
    let margin = f(aref as f64 * 0.98);
    v.regime.nominal_margin = aref;
    v.regime.margin = margin;
    v.regime.margin_inverse = 1.0 / margin;
    let margin2 = margin * margin;
    v.output.channels = if m.form == PipeForm::Stopped { 1 } else { 2 };
    v.output.gains.gains[0] = resting(f(m.mouth_gain));
    v.output.gains.gains[1] = resting(f(m.end_gain));
    // NoiseLevels noise levels.
    let sustain = if m.sustain_noise_db == 0.0 { 1.0 } else { f(db_to_gain_f64(m.sustain_noise_db)) };
    let attack_gain = if m.attack_noise_db == 0.0 { 1.0 } else { f(db_to_gain_f64(m.attack_noise_db)) };
    let attack_peak = sustain.max(attack_gain);
    v.noise_levels.radiated_level = f(at.levels[2] * db_to_gain_f64(m.radiated_noise_db));
    v.noise_levels.side_ratio = f(at.levels[3] / at.levels[2]);
    let t = m.turbulence_attack_s;
    v.noise_levels.attack = (fs * t).round() as u64;
    v.noise_levels.hold = (t as f64 * 0.5 * fs as f64).round() as u64;
    v.noise_levels.attack_inverse = 1.0 / v.noise_levels.attack as f32;
    v.wind.tremulant_depth = f(m.tremulant_depth);
    v.wind.tremulant_frames = ((hr * 5.0) / f0) as u32;
    v.wind.tremulant_threshold = margin2 * 0.640_000_05;
    // The jet's tables, scaled for every jet model: the delay by fs over the
    // jet frequency, the gain by the jet gain over the drive scale, the flow
    // by the jet gain over the jet frequency. The windway jet has neither a
    // gain nor a drive scale here, so its gain factor is 0/0 and the
    // original asserts; no factory preset draws a windway stop.
    let scales =
        [f(m.sample_rate / at.jet_frequency), f(m.jet.gain / m.jet.drive_scale), f(m.jet.gain / at.jet_frequency)];
    for (table, scale) in [&mut v.jet.delay_table, &mut v.jet.gain_table, &mut v.jet.flow_table].into_iter().zip(scales)
    {
        *table = constructed_table();
        if !table.scale_values(scale) {
            return Err(SetupError::TableScale);
        }
    }
    v.jet.uses_velocity_derivative = true;
    v.jet.delay_slew = f(f64::from(0.001_f32) / (at.jet_frequency * (1.0 / fs) as f64));
    // The jet's delay lines.
    let ring_len = ((shortest_delay + shortest_delay) * fs).round() as u32 as usize;
    if ring_len < 1 {
        return Err(SetupError::InvalidPipe);
    }
    let ring = Ring { samples: vec![0.0; ring_len], newest: ring_len as u64 - 1 };
    v.jet_state.velocity_ring = ring.clone();
    v.jet_state.derivative_ring = ring;
    v.jet.release_fade_rate = if m.release_fade_s > 0.0 { f((1.0 / fs) as f64 / m.release_fade_s) } else { -1.0 };
    v.noise.attack_length = hr.round() as u32 as i32;
    let correlation = f(m.attack_correlation);
    v.noise.attack_weight = correlation;
    v.noise.main_weight = (1.0 - correlation * correlation).sqrt();
    // The attack noise keeps the constructor's state; a reset seeds it from
    // the pipe's seed.
    v.noise.attack_seed = m.noise_seed;
    v.noise.attack_generator = Xorshift128(turbulence::GENERATOR_SEED);
    v.output.onset_fade_length = ((m.onset_fade_periods / f0 as f64) * fs as f64).round() as u32;
    v.output.onset_fade_inverse = 1.0 / v.output.onset_fade_length as f32;
    v.mouth = mouth_filter(m.mouth_filter, f(m.band_limit), fs);
    // A copy of the model's bank, in the voice's block form.
    let mut output_filter = m.output_filter.clone();
    output_filter.vectorized = true;
    for c in &mut output_filter.channels {
        c.block_coefficients = vec![0.0; 32 * c.sections.len()];
    }
    for ch in 0..output_filter.channels.len() {
        for s in &mut output_filter.channels[ch].sections {
            s.ramping = true;
        }
        output_filter.crossfade(ch);
    }
    v.output_filter = output_filter;
    v.tracker.filter = rbj_biquad(BandKind::LowPass, f(((f0 as f64 * 0.5) * (1.0 / fs) as f64) * 2.0), 0.7, 0.0);
    // The jet's constants.
    let level = at.levels[1];
    let turbulence_scale = match m.jet.model {
        JetKind::Windway => {
            let r = f(m.jet.velocity_factor * windway as f64);
            let e = f((m.jet.spreading * cutup as f64 / windway as f64).exp());
            let q = density * f(((windway + windway) * cutup).sqrt() as f64 * FOUR_OVER_PI);
            v.jet.drive_scale =
                f((at.jet_frequency * cutup as f64) * ((width * (q * r)) / (width * (cutup * (1.0 / fs)))) as f64);
            v.jet.gain = f(e as f64 / (m.jet.velocity_factor * (at.jet_frequency * cutup as f64)));
            v.jet.offset = table_offset / r;
            f(level * (((windway * q) * e) / cutup) as f64)
        }
        _ => {
            v.jet.drive_scale = f((m.jet.drive_scale / at.jet_frequency) * fs as f64);
            v.jet.gain = f(m.jet.gain / m.jet.drive_scale);
            v.jet.offset = table_offset;
            let (g, l) = if m.bright {
                (m.jet.neutral_gain / m.neutral_jet_frequency, m.neutral_level)
            } else {
                (m.jet.gain / at.jet_frequency, level)
            };
            f(g * l)
        }
    };
    let weights: Vec<f32> = m.mouth_weight.iter().map(|&x| f(x)).collect();
    v.noise_levels.attack_peak = turbulence_scale * attack_peak;
    v.noise_levels.sustain = turbulence_scale * sustain;
    v.wind_source = WindSource::from_code(m.wind_source).ok_or(SetupError::WindSource)?;
    let map = if m.start_harmonic_mode == 2 { HarmonicMap::ByFrequency } else { HarmonicMap::ByIndex };
    // Fill the resonator's weights before the prototype states read them.
    r_fill(&mut v, &a, &b, &c, &dd, &weights);
    // The chiff's transient jets: their pressure inputs sized to the block
    // whether or not the pipe has a chiff.
    v.envelope.transient_arming.random = turbulence::GENERATOR_SEED;
    for jet in &mut v.chiff.jets {
        jet.pressure_input = vec![0.0; frames as usize];
    }
    if let Some(k) = m.chiff.drives(n) {
        let tr = &mut v.chiff;
        tr.enabled = true;
        let arming = &mut v.envelope.transient_arming;
        arming.level_db = f(m.chiff.level_db);
        arming.level_spread_db = f(m.chiff.level_spread_db);
        arming.random = lcg_state(rand.draw());
        arming.distribution = 4;
        arming.distribution_mode = 0.3;
        tr.params.offset = 0.0;
        tr.params.gain = f(m.chiff.jet_gain / m.jet.drive_scale);
        let fr = frequency[k] as f64;
        let omega = f((fr * std::f64::consts::PI) * 2.0);
        let sigma = f((omega as f64) * 0.25 / quality[k] as f64);
        tr.params.coupling = omega;
        tr.params.y_feedback = fs - sigma;
        tr.params.x_feedback = fs - sigma;
        tr.params.y_scale = 1.0 / (fs + sigma);
        tr.params.x_scale = 1.0 / (fs + sigma);
        tr.params.radiation_x = a[k];
        tr.params.radiation_y = b[k];
        let duration = m.chiff.duration;
        arming.attack = (duration * 0.4 * fs as f64).round() as u32;
        arming.release = (duration * 0.2 * fs as f64).round() as u32;
        arming.release_delay = ((duration * fs as f64).round() - arming.release as f64) as u32;
        arming.attack_inverse = 1.0 / arming.attack as f32;
        arming.release_inverse = 1.0 / arming.release as f32;
        arming.rest_pressure = mid;
        arming.peak_pressure = TRANSIENT_SHAPE[0];
        arming.final_pressure = TRANSIENT_SHAPE[1];
        tr.params.onset_width = TRANSIENT_SHAPE[2];
        tr.params.onset_pressure = TRANSIENT_SHAPE[3];
        tr.params.onset_width_inverse = TRANSIENT_SHAPE[4];
        let lifetime = (1.0 / fs)
            * (m.tail_time_constants as u32 as f32
                * f((2.0 * quality[k] as f64) / ((2.0 * fr) * std::f64::consts::PI)));
        tr.params.duration = lifetime.round() + (arming.attack + arming.release + arming.release_delay) as f32;
        arming.fade_in = (0.03 * fs as f64).round() as u32;
        arming.fade_out = (0.05 * fs as f64).round() as u32;
        tr.params.delay_coefficient = f(fs as f64 / (m.jet.speed * fr));
        let x = f(1.0 / ((m.jet.speed * 5.0) * fr));
        let transient_ring = ((fs * (x + x)).round() as u32) as usize;
        if transient_ring < 1 || !(tr.params.delay_coefficient / mid > 1.0) {
            return Err(SetupError::InvalidPipe);
        }
        let seed_gain = if m.chiff.prototype_db == 0.0 { 1.0 } else { f(db_to_gain_f64(m.chiff.prototype_db)) };
        for jet in &mut tr.jets {
            *jet = TransientJet {
                velocity_ring: Ring { samples: vec![0.0; transient_ring], newest: transient_ring as u64 - 1 },
                pressure_input: vec![0.0; frames as usize],
                ..TransientJet::default()
            };
        }
        let seed = start::transient_start(&v, k, frequency[k], seed_gain, map, &at.amplitudes, transient_ring);
        v.chiff.seed = seed;
    }
    // The steady start state.
    let start_levels: Vec<f32> = m.start_harmonic_db.iter().map(|&db| f(10.0_f64.powf(db / 20.0))).collect();
    let snapshot = start::start_state(&v, &frequency, &start_weight, map, &at.amplitudes, &at.phases, &start_levels);
    let m0 = v.regime.margin_inverse * (v.regime.margin - snapshot.energy.sqrt());
    let (controller, initial, coupling) = regime::configure(
        m.regime_law,
        &m.regime_gain,
        &m.regime_damping,
        &m.regime_coupling,
        &frequency,
        &quality,
        at.reference_amplitude,
        fs,
        f0,
        m0,
    );
    let (nominal, margin, inverse) = (v.regime.nominal_margin, v.regime.margin, v.regime.margin_inverse);
    v.regime = RegimeControllerWith { controller, nominal, margin, inverse }.into();
    v.envelope.change_length = (f(fs as f64 * 0.05) as f64).ceil() as u32;
    v.noise.generator = Xorshift128(lcg_state(rand.draw()));
    // The noise paths.
    v.noise.jet_filter = configure_bank(hr, std::slice::from_ref(&m.jet_noise_spec), 1, true);
    if !m.custom_noise_filter {
        let integrator = Biquad { b0: (1.0 / hr.sqrt()) * 22.5, b1: 0.0, b2: 0.0, a1: 1.0, a2: -0.0, state: [0.0; 4] };
        let thirty = f0 * 30.0;
        let shelf = thirty.max(13000.0);
        v.noise.biquads = vec![
            block_biquad(integrator),
            block_biquad(rbj_biquad(BandKind::HighPass, 40.0 / hr, 0.5, 0.0)),
            block_biquad(rbj_biquad(BandKind::HighShelf, (shelf * 2.0) / hr, 0.5, -30.0)),
        ];
    }
    v.noise.radiated_filter = configure_bank(hr, std::slice::from_ref(&m.radiated_noise_spec), 1, true);
    let crossfade = {
        let c = (fs as f64 * 0.01).ceil() as u64;
        c.min(v.timing.release).min(v.timing.attack)
    };
    v.envelope.crossfade_length = crossfade;
    v.envelope.crossfade_inverse = 1.0 / crossfade as f32;
    v.envelope.pending_on = Some(0);
    v.envelope.pending_off = Some(0);
    v.envelope.pending_change = Some(0);
    v.wind.filter = OnePole::lowpass((700.0 / (fs * 0.5)) as f64);
    v.drive.pressure = vec![0.0; frames as usize];
    v.drive.envelope = vec![0.0; frames as usize];
    v.drive.wind_factor = vec![0.0; frames as usize];
    let host = m.host_frames;
    v.noise.jet = AudioBuf::new(1, host);
    v.noise.radiated = AudioBuf::new(1, host);
    v.noise.jet_upsampled = AudioBuf::new(1, frames);
    v.noise.radiated_upsampled = AudioBuf::new(1, frames);
    let channels = v.output.channels;
    // The decimator by 4 has its taps from the constructor on.
    v.decimator4.taps = decimator4_taps();
    match os {
        1 => {}
        2 | 4 => {
            v.wind.tremulant_upsampled = AudioBuf::new(1, frames);
            v.oversampled = AudioBuf::new(channels, frames);
            if os == 4 {
                v.decimator4.state = vec![0.0; 40 * channels as usize];
                v.decimator4.channels = channels;
            } else {
                v.decimator2 = Decimator2::new(channels);
            }
        }
        _ => return Err(SetupError::OversamplingKeys),
    }
    // The modes' state and coefficients.
    let r = &mut v.resonator;
    let zeros = lanes(vec![0.0; n]);
    r.x.clone_from(&zeros);
    r.x_next.clone_from(&zeros);
    r.y.clone_from(&zeros);
    r.y_next = zeros;
    r.y_scale = lanes(initial.y_scale.clone());
    r.x_scale = lanes(initial.x_scale.clone());
    r.y_feedback = lanes(initial.y_feedback.clone());
    r.x_feedback = lanes(initial.x_feedback.clone());
    r.jet_weight = lanes(initial.jet_weight.clone());
    r.coupling = lanes(coupling);
    v.initial_coefficients = initial;
    v.start = snapshot;
    v.demo_mute = DemoMute(false);
    Ok(v)
}

/// The resonator's observation weights and mouth weights.
fn r_fill(v: &mut FlueVoice, a: &[f32], b: &[f32], c: &[f32], d: &[f32], w: &[f32]) {
    let r = &mut v.resonator;
    r.radiation_x = lanes(a.to_vec());
    r.radiation_y = lanes(b.to_vec());
    r.side_x = lanes(c.to_vec());
    r.side_y = lanes(d.to_vec());
    r.mouth_weight = lanes(w.to_vec());
}

/// The controller with the margin configure computed before it.
struct RegimeControllerWith {
    controller: crate::flue::RegimeController,
    nominal: f32,
    margin: f32,
    inverse: f32,
}

impl From<RegimeControllerWith> for crate::flue::RegimeController {
    fn from(w: RegimeControllerWith) -> Self {
        Self { nominal_margin: w.nominal, margin: w.margin, margin_inverse: w.inverse, ..w.controller }
    }
}
