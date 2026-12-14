//! The voice from a pipe's model (the trial's `ReedSynthesis` configure,
//! slot 0): the model's doubles rounded to the voice's floats, the tongue's
//! bilinear coefficients, the bore's mode vectors, the filters designed, the
//! turbulence and closure-grain oscillator banks set up and the noise
//! generators at their constant seed. No `rand()` is drawn: every reed
//! starts from the same oscillator phases.
//!
//! It starts from the voice as the original's constructor leaves it (the
//! decimator by 4's taps, the generators' constant seed) and is followed by
//! the voice's reset, which restores the state a note starts from.

use super::SetupError;
use super::model::ReedModel;
use crate::audio::AudioBuf;
use crate::decimator::{Decimator2, decimator4_taps};
use crate::flue::setup::filters::{block_biquad, configure_bank, mouth_filter, rbj_biquad};
use crate::flue::setup::turbulence::GENERATOR_SEED;
use crate::flue::{Biquad, DemoMute};
use crate::flue::{Oversampling, WindSource};
use crate::reed::{AuxMode, Bore, ClosureGrains, OscillatorBank, ReedNoise, ReedVoice, TongueModel, WindModulation};
use crate::shared::{f, lanes};
use dsp::math::{cosf_alone, db_to_gain_f64};
use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ramp::Exp;
use effects::eq::BandKind;
use library::Curve;

/// The oscillators of a bank sit at these multiples of (high − low)/443
/// above the low frequency (the primes spread the beating).
const BANK_STEPS: [f32; 16] =
    [0.0, 1.0, 3.0, 5.0, 7.0, 13.0, 19.0, 47.0, 79.0, 109.0, 193.0, 197.0, 281.0, 359.0, 383.0, 443.0];

/// A bank of 16 slow oscillators between `low` and `high` Hz (f32), their
/// weights the curve over frequency normalised to sum 1, their rotations at
/// the sample rate `fs`, started from the constant generator state.
pub fn oscillator_bank(low: f32, high: f32, spectrum: &Curve, fs: f32) -> OscillatorBank {
    let width = high - low;
    let step: f64 = 1.0 / 443.0;
    let frequencies: Vec<f32> =
        BANK_STEPS.iter().map(|&m| step.mul_add(f64::from(m * width), f64::from(low)) as f32).collect();
    let mut weights: Vec<f32> =
        frequencies.iter().map(|&fr| crate::flue::setup::curve::held(spectrum, fr).unwrap_or(0.0)).collect();
    let mut sum = 0.0f32;
    for w in &weights {
        sum += w;
    }
    for w in &mut weights {
        *w /= sum;
    }
    let mut cos = Vec::with_capacity(16);
    let mut sin = Vec::with_capacity(16);
    for &fr in &frequencies {
        let theta = ((f64::from(fr + fr) * std::f64::consts::PI) / f64::from(fs)) as f32;
        cos.push(cosf_alone(theta));
        sin.push(theta.sin());
    }
    let mut bank = OscillatorBank {
        generator: Xorshift128(GENERATOR_SEED),
        weights,
        cos,
        sin,
        real: Vec::new(),
        imaginary: Vec::new(),
    };
    bank.draw_phases();
    bank
}

/// The tongue's constants from the solved frequency, Q and the bore's
/// feed-through, and its implicit-solve coefficients.
fn configure_tongue(m: &ReedModel, v: &mut ReedVoice, fs: f32) -> Result<(), SetupError> {
    let t = &mut v.tongue;
    t.model = m.tongue_model;
    let omega = f(m.tongue_omega);
    let q = f(m.tongue_q);
    t.omega = omega;
    t.q = q;
    let w2 = omega * omega;
    let gamma = omega / q;
    let s = v.bore.impedance;
    let a = f(1.0);
    let k = f(m.coupling);
    let h0 = f(f64::from(f(m.opening_gain)) * 0.5);
    t.rest_opening = a;
    t.softness = f(m.softness);
    t.coupling = k;
    t.opening_gain = f(m.opening_gain);
    let fs2 = fs * fs;
    // D = (f)fma(w2, 0.25, fma(γ·0.5, fs, fs²)), in double.
    let dd = f64::from(w2).mul_add(0.25, (f64::from(gamma) * 0.5).mul_add(f64::from(fs), f64::from(fs2))) as f32;
    let period = 1.0 / fs;
    let kk = 1.0 / ((period + period) * dd);
    t.bilinear_gain = kk;
    let (g, r, n, h) = match m.tongue_model {
        TongueModel::Bilinear => (w2, 1.0 / s, (-k) / omega, k / omega),
        TongueModel::Trapezoidal => {
            let root = (omega * k).sqrt();
            t.coupling_root = root;
            (root, 1.0 / s, -root, k / omega)
        }
        TongueModel::First => return Err(SetupError::AuxMode),
    };
    t.inverse_impedance = r;
    t.rest_coupling = n;
    let kg = kk * g;
    t.force_coupling = kg;
    let j = 1.0 / h.mul_add(kg, r);
    t.implicit_gain = j;
    t.opening_scale = j * h0;
    t.rest_force = w2 * a;
    let two_fs2 = 2.0 * f64::from(fs2);
    t.bilinear_a = (two_fs2 - 0.5 * f64::from(w2)) as f32;
    t.bilinear_b = (-two_fs2 - 0.5 * f64::from(w2)) as f32;
    Ok(())
}

/// Configures a voice from a valid pipe model.
pub fn configure(m: &ReedModel) -> Result<ReedVoice, SetupError> {
    if !m.valid {
        return Err(SetupError::InvalidPipe);
    }
    let mut v = ReedVoice::default();
    let fs = f(m.sample_rate);
    let hr = f(m.host_rate);
    let os = m.oversampling;
    let n = m.modes.omega.len();
    v.key = f(m.nominal_pitch).round() as i32;
    v.division = m.division;
    v.stop = m.stop_slot;
    v.wind_source = WindSource::from_code(m.wind_source).ok_or(SetupError::WindSource)?;
    v.host_frames = m.host_frames;
    v.oversampling = Oversampling::from_factor(os).ok_or(SetupError::OversamplingKeys)?;
    v.oversampling_inverse = f(1.0 / f64::from(os));
    v.frames = os * m.host_frames;
    if !v.frames.is_multiple_of(4) {
        return Err(SetupError::BlockLength);
    }
    let frames = v.frames;
    v.sample_rate = fs;
    v.sample_rate_squared = fs * fs;
    v.sample_period = 1.0 / fs;
    v.sample_period_squared = (1.0 / fs) * (1.0 / fs);
    let f0 = f(m.fundamental);
    v.fundamental = f0;
    // The bore: the discretised modes' ten vectors, rounded to float.
    let dm = &m.discrete;
    let fv = |x: &[f64]| -> Vec<f32> { x.iter().map(|&y| y as f32).collect() };
    let b = &mut v.bore;
    *b = Bore {
        rotation_cos: fv(&dm.pole_re),
        rotation_sin: fv(&dm.pole_im),
        drive_x: fv(&dm.integral_im),
        drive_y: fv(&dm.integral_re),
        tongue_y: fv(&dm.drive_re),
        tongue_x: fv(&dm.drive_im),
        monopole_y: vec![0.0; n],
        monopole_x: vec![0.0; n],
        radiation_y: fv(&dm.radiation_re),
        radiation_x: fv(&dm.radiation_im),
        x: vec![0.0; n],
        y: vec![0.0; n],
        x_next: vec![0.0; n],
        y_next: vec![0.0; n],
        impedance: f(dm.feed_through_reed),
        feed_through: f(dm.feed_through_radiated),
    };
    configure_tongue(m, &mut v, fs)?;
    // The flow filter on the shallot.
    let flow = mouth_filter(m.flow_filter, f(m.band_limit), fs);
    v.flow_filter = block_biquad(flow);
    // The pressure map.
    let mid = f(m.pressure_nominal);
    v.pressure_map.nominal = mid;
    v.pressure_map.nominal_inverse = 1.0 / mid;
    v.pressure_map.low = f(m.pressure_low);
    v.pressure_map.high = f(m.pressure_high);
    // Timing.
    v.timing.attack = (m.attack_s * f64::from(fs)).ceil() as u64;
    v.timing.release = (m.release_s * f64::from(fs)).ceil() as u64;
    v.timing.attack_inverse = 1.0 / v.timing.attack as f32;
    v.timing.release_inverse = 1.0 / v.timing.release as f32;
    v.timing.tail = (m.tail_s * f64::from(fs)).ceil() as u64;
    v.schedule.unreleased_off = 0u64.wrapping_sub(1001).wrapping_sub(v.timing.release.wrapping_add(v.timing.tail));
    let crossfade = {
        let c = (f64::from(fs) * 0.01).ceil() as u64;
        c.min(v.timing.attack).min(v.timing.release)
    };
    v.schedule.crossfade_length = crossfade;
    v.schedule.crossfade_inverse = 1.0 / crossfade as f32;
    v.gain_events.attack_frames = (m.gain_attack_s * f64::from(fs)) as u32;
    v.gain_events.release_frames = (m.gain_release_s * f64::from(fs)) as u32;
    v.gain_envelope = Exp::new(1.0);
    v.output_gain = m.output_gain;
    v.grain_output_gain = m.grain_gain;
    v.onset_fade_length = ((m.onset_fade_periods / f64::from(f0)) * f64::from(fs)).round() as u32;
    v.onset_fade_inverse = 1.0 / v.onset_fade_length as f32;
    // The wind.
    v.wind = WindModulation {
        turbulence_depth: f(m.turbulence_depth),
        tremulant_depth: f(m.tremulant_depth),
        tremulant_frames: ((fs * 5.0) / f0) as u32,
        filter: OnePole::lowpass(f64::from(700.0f32 / (fs * 0.5))),
        bank: oscillator_bank(f(m.turbulence_low_hz), f(m.turbulence_high_hz), &m.turbulence_spectrum, fs),
        ..WindModulation::default()
    };
    v.pressure = vec![0.0; frames as usize];
    v.modulation = vec![0.0; frames as usize];
    v.tongue_curves.omega = vec![0.0; frames as usize];
    v.tongue_curves.opening_gain = vec![0.0; frames as usize];
    v.tongue_curves.coupling = vec![0.0; frames as usize];
    v.tongue_curves.q = vec![0.0; frames as usize];
    v.tongue_curves.softness = vec![0.0; frames as usize];
    // The noises: one generator from the constant seed, coloured by the
    // biquad list (flow only) and the filter banks, at the host rate.
    let lin_radiated = db_to_gain_f64(m.radiated_noise_db);
    v.noise = ReedNoise {
        generator: Xorshift128(GENERATOR_SEED),
        flow_gain: f(m.flow_noise_gain),
        output_gain: f(m.levels[0] * lin_radiated),
        ..ReedNoise::default()
    };
    if m.flow_noise_colour == library::instrument::organ::NoiseColour::Integrated {
        let integrator =
            Biquad { b0: ((1.0 / fs) * fs.sqrt()) * 22.5, b1: 0.0, b2: 0.0, a1: 1.0, a2: -0.0, state: [0.0; 4] };
        v.noise.biquads =
            vec![block_biquad(integrator), block_biquad(rbj_biquad(BandKind::HighPass, 40.0 / fs, 0.5, 0.0))];
    }
    v.noise.flow_filter = configure_bank(hr, std::slice::from_ref(&m.flow_noise_spec), 1, true);
    v.noise.output_filter = configure_bank(hr, std::slice::from_ref(&m.radiated_noise_spec), 1, true);
    v.noise.flow = AudioBuf::new(1, m.host_frames);
    v.noise.output = AudioBuf::new(1, m.host_frames);
    v.noise.flow_upsampled = AudioBuf::new(1, frames);
    v.noise.output_upsampled = AudioBuf::new(1, frames);
    // The output filter: a copy of the model's bank in the voice's block
    // form.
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
    // The auxiliary excitation.
    v.grains = ClosureGrains { mode: m.aux_mode, buffer: AudioBuf::new(1, frames), ..ClosureGrains::default() };
    v.grains.filter.vectorized = true;
    if m.aux_mode == AuxMode::ClosureGrains {
        let spec = m.grain_spec.clone();
        v.grains.filter = configure_bank(fs, std::slice::from_ref(&spec), 1, true);
        let line = Curve { knots: vec![0.0, 10.0], values: vec![1.0, 1.0] };
        v.grains.banks = (0..spec.sections.len()).map(|_| oscillator_bank(1.0, 10.0, &line, fs)).collect();
        v.grains.spec = spec;
        v.grains.modulation_depth = f(m.aux_modulation_depth);
        v.grains.update_period = (f64::from(fs) * 0.01).ceil() as u32;
        v.grains.table = lanes(m.noise_spectrum.clone());
        let attack = fs * (3.0 / f0).min(0.015);
        v.grains.attack_frames = attack.round() as u32;
        v.grains.gain = f(db_to_gain_f64(m.aux_level_db));
    }
    // The decimators.
    v.decimator4.taps = decimator4_taps();
    match os {
        1 => {}
        2 | 4 => {
            v.wind.tremulant_upsampled = AudioBuf::new(1, frames);
            v.oversampled = AudioBuf::new(1, frames);
            if os == 4 {
                v.decimator4.state = vec![0.0; 40];
                v.decimator4.channels = 1;
            } else {
                v.decimator2 = Decimator2::new(1);
            }
        }
        _ => return Err(SetupError::OversamplingKeys),
    }
    v.demo_mute = DemoMute(false);
    Ok(v)
}
