//! The regime controller's set-up (the trial's `RegimeCtrl::configure`):
//! per mode the input gain, damping and coupling changes of the control
//! law, the lists of modes each moves, the base and initial coefficient
//! sets at the start margin, and the controller's timing.
//!
//! Proven within the whole set-up: the configured voices of the
//! `flue_pipe` oracle case match the original's, the controller included
//! (research/organ/notes/flue-autotune-port.md).

use crate::flue::{ModeCoefficients, Regime, RegimeController};
use dsp::signal::ramp::Linear;

/// The configured controller and the modes' initial coefficients
/// (G, d, a, e, f) with the coupling c.
pub fn configure(
    law: Option<Regime>,
    gain: &[f64],
    damping: &[f64],
    coupling: &[f64],
    frequency: &[f32],
    quality: &[f32],
    reference_amplitude: f64,
    fs: f32,
    f0: f32,
    margin: f32,
) -> (RegimeController, ModeCoefficients, Vec<f32>) {
    let n = frequency.len();
    let sigma: Vec<f32> =
        (0..n).map(|i| ((frequency[i] as f64 * std::f64::consts::FRAC_PI_2) / quality[i] as f64) as f32).collect();
    let mut v: Vec<f32> = (0..n).map(|i| gain[i] as f32).collect();
    let mut v2: Vec<f32> = (0..n)
        .map(|i| (((sigma[i] + 44100.0) as f64 * 0.5 * gain[i]) / gain[i].mul_add(f64::from(0.8_f32), 1.0)) as f32)
        .collect();
    let mut rho: Vec<f32> = (0..n)
        .map(|i| {
            let r = damping[i] as f32;
            if r != 0.0 { r * sigma[i] } else { r }
        })
        .collect();
    let phi: Vec<f32> = (0..n).map(|i| coupling[i] as f32).collect();
    if law.is_none() {
        v.fill(0.0);
        v2.fill(0.0);
        rho.fill(0.0);
    }
    let list = |p: &dyn Fn(usize) -> bool| (0..n as u32).filter(|&i| p(i as usize)).collect::<Vec<u32>>();
    let (l1, l2, ld, r1, r2, l3) = if law.is_none() {
        Default::default()
    } else {
        (
            list(&|i| v[i] != 0.0),
            list(&|i| v2[i] != 0.0),
            list(&|i| rho[i] != 0.0),
            list(&|i| v[i] != 0.0 || rho[i] != 0.0),
            list(&|i| v2[i] != 0.0 || rho[i] != 0.0),
            list(&|i| phi[i] != 0.0),
        )
    };
    let base_g: Vec<f32> = sigma.iter().map(|s| 1.0 / (fs + s)).collect();
    let base_a: Vec<f32> = sigma.iter().map(|s| fs - s).collect();
    let mut initial = ModeCoefficients {
        y_scale: base_g.clone(),
        x_scale: base_g.clone(),
        y_feedback: base_a.clone(),
        x_feedback: base_a.clone(),
        jet_weight: vec![1.0; n],
    };
    let m = margin;
    for i in 0..n {
        let s2 = (-m).mul_add(rho[i], sigma[i]);
        match law {
            Some(Regime::Gain) => {
                let g = 1.0 / (s2 + fs);
                initial.y_scale[i] = g;
                initial.x_scale[i] = m.mul_add(v[i], 1.0) * g;
                initial.y_feedback[i] = fs - s2;
                initial.x_feedback[i] = fs - s2;
            }
            Some(Regime::Shift) => {
                initial.y_scale[i] = 1.0 / (fs + s2);
                initial.x_scale[i] = 1.0 / (-(v2[i])).mul_add(m, s2 + fs);
                initial.y_feedback[i] = fs - s2;
                initial.x_feedback[i] = v2[i].mul_add(m, fs - s2);
            }
            Some(Regime::JetWeight) => initial.jet_weight[i] = m.mul_add(phi[i], 1.0),
            None => {}
        }
    }
    let coupling_c: Vec<f32> = frequency.iter().map(|&f| (f as f64 * std::f64::consts::TAU) as f32).collect();
    let period = {
        let p = ((fs as f64 * 0.25) / f0 as f64).round() as i32;
        p.max(16)
    } as u32;
    let slide = (fs / (f0 * period as f32)).ceil() as u32;
    let thresholds: Vec<f32> = (0..n)
        .map(|i| {
            if i == 0 {
                (reference_amplitude * f64::from(3.16_f32)) as f32
            } else {
                (reference_amplitude * f64::from(0.316_227_76_f32)) as f32
            }
        })
        .collect();
    let zeros = vec![0.0f32; n];
    let controller = RegimeController {
        regime: law,
        unity: fs,
        tracking: false,
        low_pressure: false,
        targets: [v, v2, phi],
        ramps: std::array::from_fn(|_| vec![Linear::default(); n]),
        lists: [l1, l2, l3],
        damping_targets: rho,
        damping_ramps: vec![Linear::default(); n],
        damping_list: ld,
        retune_lists: [r1, r2],
        increments: ModeCoefficients {
            y_scale: zeros.clone(),
            x_scale: zeros.clone(),
            y_feedback: zeros.clone(),
            x_feedback: zeros.clone(),
            jet_weight: zeros.clone(),
        },
        alternates: ModeCoefficients {
            y_scale: base_g.clone(),
            x_scale: base_g,
            y_feedback: base_a.clone(),
            x_feedback: base_a,
            jet_weight: vec![1.0; n],
        },
        peaks: zeros,
        peak_thresholds: thresholds,
        gain: vec![1.0; n],
        damping: sigma.clone(),
        base_damping: sigma,
        slide_length: slide.max(1),
        start_time: Some(0),
        slide_left: None,
        period,
        slide_rate: 1.0 / period as f32,
        countdown: 0,
        margin: 0.0,
        margin_inverse: 0.0,
        nominal_margin: 0.0,
    };
    (controller, initial, coupling_c)
}
