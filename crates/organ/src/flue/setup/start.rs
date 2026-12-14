//! The prototype states configure builds: the steady oscillation a pipe
//! starts from (the trial's `StartState::build`, the state a reset returns
//! to) and the chiff mode's own (`TransientStart::build`, the state an
//! armed transient jet starts from).
//!
//! Each runs the modes analytically as rotating phasors at the harmonics
//! of f₀ through a pre-roll of the delay line's length plus ten samples,
//! feeding the mouth velocity through the mouth filter into the rings,
//! and runs the jet once at the end.
//!
//! Proven within the whole set-up: both states of the `flue_pipe` oracle
//! case's configured voices match the original's bit for bit
//! (research/organ/notes/flue-autotune-port.md). The harmonic stage's sums
//! are fused, `S = fma((k+1)·a_k, term, S)`, and the chiff state's jet is
//! read before its last sample goes in.

use crate::flue::{Biquad, FlueVoice, JetKind, Ring, StartSnapshot, VoiceSnapshot};

/// Which harmonic each mode starts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarmonicMap {
    /// Mode k on harmonic k + 1.
    ByIndex,
    /// Mode k on the harmonic nearest its frequency.
    ByFrequency,
}

/// Sets a biquad's state to the steady state of a constant input v.
fn settle(filter: &mut Biquad, v: f32) {
    let y = (v * ((filter.b0 + filter.b1) + filter.b2)) / ((1.0 - filter.a1) - filter.a2);
    filter.state = [v, v, y, y];
}

/// The harmonic a mode starts on, as an index into the autotune's
/// amplitudes (`count` of them).
fn harmonic_of(map: HarmonicMap, k: usize, frequency: f32, fundamental: f32, count: usize) -> usize {
    match map {
        HarmonicMap::ByIndex => k,
        HarmonicMap::ByFrequency => {
            let nearest = (frequency / fundamental).round() as u32 as usize;
            nearest.min(count).saturating_sub(1)
        }
    }
}

/// The steady oscillation the pipe starts from. `amplitudes` and `phases`
/// are the autotune's per harmonic, `weights` each mode's start level
/// (linear), `start_weight` the modes' E weights.
pub fn start_state(
    v: &FlueVoice,
    frequencies: &[f32],
    start_weight: &[f32],
    map: HarmonicMap,
    amplitudes: &[f64],
    phases: &[f64],
    weights: &[f32],
) -> StartSnapshot {
    let r = &v.resonator;
    let n = frequencies.len();
    let f0 = v.fundamental;
    let fs = v.sample_rate;
    let ring_len = v.jet_state.velocity_ring.samples.len();
    // 1. Each mode's amplitude and the phase offset θ that zeroes the
    //    mouth velocity's derivative at the start.
    let mut level = vec![0.0f32; n];
    let (mut s_sum, mut c_sum) = (0.0f32, 0.0f32);
    for k in 0..n {
        let h = harmonic_of(map, k, frequencies[k], f0, amplitudes.len());
        let mut a = amplitudes[h] as f32;
        a = a / r.radiation_x[k] + a / r.radiation_x[k];
        a /= r.mouth_weight[k];
        a *= weights[k];
        level[k] = a;
        let (s, c) = (phases[h] as f32).sin_cos();
        let b2 = r.radiation_y[k] + r.radiation_y[k];
        let scale = if k == 0 { a } else { (k + 1) as f32 * a };
        s_sum = scale.mul_add(r.radiation_x[k].mul_add(s, c * b2), s_sum);
        c_sum = scale.mul_add(r.radiation_x[k].mul_add(c, -(s * b2)), c_sum);
    }
    let theta = (-s_sum / c_sum).atan();
    // 2. The phasors at t = −10 − L.
    let omega = ((f0 as f64 * std::f64::consts::TAU) * (v.sample_period as f64)) as f32;
    let start = (-10 - ring_len as i64) as f32;
    let mut rotation = vec![(0.0f32, 0.0f32); n];
    let mut phasor = vec![(0.0f32, 0.0f32); n];
    for k in 0..n {
        let w = omega * (k + 1) as f32;
        rotation[k] = w.sin_cos();
        let psi = ((phases[k] + (w * start) as f64) + theta as f64) as f32;
        phasor[k] = psi.sin_cos();
    }
    // 3. The pre-roll.
    let mut mouth = v.mouth;
    let mut ring = Ring { samples: vec![0.0; ring_len], newest: (ring_len as u64).wrapping_sub(1) };
    let mut derivative = ring.clone();
    let mut x_state = vec![0.0f32; n];
    let mut y_state = vec![0.0f32; n];
    let mut previous = vec![0.0f32; n];
    let (mut radiated, mut side, mut weighted, mut last) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut flow = 0.0f32;
    let vector = n >= 16;
    let vector_end = if vector { n & !3 } else { 0 };
    for t in -10..ring_len as i64 {
        if t == ring_len as i64 - 1 {
            let p = v.jet.resting_pressure;
            let inv = 1.0 / p;
            let delay = v.jet.delay_coefficient.mul_add(inv, -1.0);
            let vd = ring.read(delay);
            flow = p * (inv * (v.jet.gain * vd) - v.jet.offset).tanh();
        }
        let (mut velocity, mut m, mut n2, mut s5) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for k in 0..n {
            let (sr, cr) = rotation[k];
            let (sp, cp) = phasor[k];
            let cp2 = cp.mul_add(cr, -(sr * sp));
            let sp2 = sp.mul_add(cr, cp * sr);
            phasor[k] = (sp2, cp2);
            let a = level[k];
            let x = sp2 * a;
            let y = (-(a as f64 * cp2 as f64)) as f32;
            let w = x + previous[k];
            let u = y.mul_add(r.radiation_x[k], w * r.radiation_y[k]);
            m += u;
            n2 += y.mul_add(r.side_x[k], w * r.side_y[k]);
            if k < vector_end {
                velocity += r.mouth_weight[k] * u;
                s5 += x * start_weight[k];
            } else {
                velocity = r.mouth_weight[k].mul_add(u, velocity);
                s5 = x.mul_add(start_weight[k], s5);
            }
            previous[k] = x;
            x_state[k] = x;
            y_state[k] = y;
        }
        if t == -10 {
            settle(&mut mouth, velocity);
        }
        let filtered = mouth.process(velocity);
        ring.push(filtered);
        derivative.push((filtered - last) * fs);
        last = filtered;
        radiated = m;
        side = n2;
        weighted = s5;
    }
    let _ = weighted;
    // 4. The energy tracker settled on mode 0's amplitude.
    let mut tracker = v.tracker.filter;
    let energy = level.first().map_or(0.0, |a| a * a);
    settle(&mut tracker, energy);
    let tracked = tracker.process(energy);
    StartSnapshot {
        state: VoiceSnapshot {
            y: x_state,
            x: y_state,
            velocity_ring: ring,
            derivative_ring: derivative,
            flow,
            velocity: last,
        },
        mouth_state: mouth.state,
        tracker_state: tracker.state,
        energy: tracked,
        radiated,
        side,
    }
}

/// The chiff mode's start state: mode `m` alone at gain `gain`, through a
/// pre-roll of its own ring's length plus ten samples.
pub fn transient_start(
    v: &FlueVoice,
    mode: usize,
    frequency: f32,
    gain: f32,
    map: HarmonicMap,
    amplitudes: &[f64],
    ring_len: usize,
) -> VoiceSnapshot {
    let r = &v.resonator;
    let h = harmonic_of(map, mode, frequency, v.fundamental, amplitudes.len());
    let omega = ((frequency as f64 * std::f64::consts::TAU) * v.sample_period as f64) as f32;
    let (so, co) = omega.sin_cos();
    let a = gain * ((amplitudes[h] as f32 / r.radiation_x[mode]) * 2.0);
    let start = (-10 - ring_len as i64) as f32;
    let (mut sp, mut cp) = (omega * start).sin_cos();
    let mut ring = Ring { samples: vec![0.0; ring_len], newest: (ring_len as u64).wrapping_sub(1) };
    let (mut x, mut y, mut previous, mut velocity) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut flow = 0.0f32;
    let p = v.envelope.transient_arming.rest_pressure;
    for t in 0..ring_len + 10 {
        // The jet's flow at the delayed velocity, read before the last
        // sample goes in.
        if t == ring_len + 9 {
            let inv = 1.0 / p;
            let delay = v.chiff.params.delay_coefficient.mul_add(inv, -1.0);
            let vd = ring.read(delay);
            flow = (inv * (v.chiff.params.gain * vd) - v.chiff.params.offset).tanh();
            if v.jet.model != JetKind::Table {
                flow *= p;
            }
        }
        let cp2 = cp.mul_add(co, sp * -so);
        let sp2 = sp.mul_add(co, so * cp);
        (sp, cp) = (sp2, cp2);
        x = a * sp2;
        y = (-(a as f64) * cp2 as f64) as f32;
        velocity = y.mul_add(r.radiation_x[mode], (x + previous) * r.radiation_y[mode]);
        previous = x;
        ring.push(velocity);
    }
    VoiceSnapshot { y: vec![x], x: vec![y], derivative_ring: Ring::default(), velocity_ring: ring, flow, velocity }
}
