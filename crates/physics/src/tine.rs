//! The electric pianos' pickup chain. It runs on the string output, after
//! the voice gain: the saturation, the tine contact (set up at note-on)
//! and the preamp (enabled by either of two model switches).

use dsp::resample::oversampler;
use dsp::signal::biquad::Biquad;

/// -ln(1000)/2, the table factor's roll-off per unit of s, as f32.
const LN_ROLLOFF: f32 = -3.453_877_7;

/// The tine contact's state: input and output gain, derivative scale, mix,
/// curvature, offset and previous input, plus the ramp's phase and length
/// (in samples).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TineContact {
    pub(crate) input_gain: f64,
    pub(crate) output_gain: f64,
    pub(crate) derivative_scale: f64,
    pub(crate) mix: f64,
    pub(crate) curvature: f64,
    pub(crate) offset: f64,
    pub(crate) previous: f64,
    pub(crate) phase: ContactPhase,
    pub(crate) ramp: f32,
}

/// Where the tine contact's derivative ramp is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContactPhase {
    /// Before the voice's first non-zero sample, which nothing touches. A
    /// ramp of no samples (or NaN) never leaves this phase, so every block
    /// skips its leading zeros.
    AwaitingSignal,
    /// Ramping in, at this many samples.
    RampIn(f32),
    /// The ramp is done.
    Steady,
}

/// Inputs of the tine-contact setup besides the mode table.
#[derive(Debug)]
pub struct Setup {
    /// Timbre hardness and emission gain.
    pub hardness: f32,
    pub gain: f32,
    pub stiffness: f32,
    pub blend: f32,
    pub mix: f32,
    /// Pickup distance and symmetry.
    pub distance: f32,
    pub symmetry: f32,
    /// Sample rate (Hz) and fundamental (Hz).
    pub sample_rate: f32,
    pub fundamental: f32,
}

/// The table factor (rows other than the reference row before the extra
/// partials, and the phantom rows): max(e^(−3.4538777·s)·(1 − s)^¼, 1e−20)
/// with s = sin(b·π/2)^4.
pub fn table_factor(blend: f32) -> f32 {
    let s = (blend * std::f32::consts::PI * 0.5).sin();
    let s = s * s * s * s;
    let root = ((1.0 - s) as f64).powf(0.25) as f32;
    let f = (s * LN_ROLLOFF).exp() * root;
    if 1e-20 <= f.abs() { f } else { 1e-20 }
}

/// The contact state left by setup, given the table energy before (`e0`)
/// and after (`e1`) the table factor (sums of squared amplitudes over the
/// rows before the phantoms). `None` where the pickup distance is <= 0
/// or the state is left unset (zero gain or energy).
pub fn setup(s: &Setup, e0: f64, e1: f64) -> Option<TineContact> {
    let offset = (1.0 - s.symmetry as f64) / (s.symmetry as f64 * 10.0 + 2.0);
    if s.distance <= 0.0 {
        return None;
    }
    let b2 = (s.blend as f64) * (s.blend as f64);
    let rest = 1.0 - b2;
    let e = (((rest + rest) + s.distance as f64 * b2 + -1.0) * 3.1).exp();
    let g0 = s.hardness.max(0.001) as f64 / (s.gain as f64 + 1e-10);
    let curvature = s.stiffness as f64 / (e * 0.87 + 0.13);
    if !(0.0 < g0) || e0 == 0.0 {
        return None;
    }
    let ratio = (e1.sqrt() / e0.sqrt()).powf(-(1.0 - s.blend as f64));
    Some(TineContact {
        input_gain: g0 * ratio,
        output_gain: 1.0 / g0,
        derivative_scale: s.sample_rate as f64 / (s.fundamental as f64 * std::f64::consts::TAU),
        mix: s.mix as f64,
        curvature,
        offset,
        previous: 0.0,
        phase: ContactPhase::AwaitingSignal,
        ramp: (s.sample_rate as f64 * 0.0001) as f32,
    })
}

impl TineContact {
    /// In place: before the first non-zero sample of the
    /// voice nothing is touched; then with x = g·in, d = (x − x_prev)·D
    /// (ramped in by sin² over the first `ramp` samples), u = x + o and
    /// s = √((k·u)² + 1): out = G·(u·((1 − c) + d·k·c/s³) − o·(1 − c)).
    pub fn process(&mut self, buffer: &mut [f32]) {
        let start = if self.phase == ContactPhase::AwaitingSignal {
            match buffer.iter().position(|v| *v != 0.0) {
                Some(i) => i,
                None => return,
            }
        } else {
            0
        };
        let rest = 1.0 - self.mix;
        let mut previous = self.previous;
        for v in &mut buffer[start..] {
            let x = self.input_gain * *v as f64;
            let mut d = (x - previous) * self.derivative_scale;
            let counter = match self.phase {
                ContactPhase::AwaitingSignal => Some(0.0),
                ContactPhase::RampIn(n) => Some(n),
                ContactPhase::Steady => None,
            };
            if let Some(counter) = counter.filter(|n| *n < self.ramp) {
                let w = ((counter as f64 * std::f64::consts::TAU) / (self.ramp as f64 * 4.0)).sin();
                d = d * w * w;
                let next = counter + 1.0;
                self.phase = if next < self.ramp { ContactPhase::RampIn(next) } else { ContactPhase::Steady };
            }
            let u = x + self.offset;
            let w = self.curvature * u;
            let s = (w * w + 1.0).sqrt();
            *v = (self.output_gain * (u * (rest + (d * self.curvature * self.mix) / (s * s * s)) - self.offset * rest))
                as f32;
            previous = x;
        }
        self.previous = previous;
    }
}

/// Saturation set up at note-on: `divisor` = (pickup distance)² and
/// `amount` ∝ √(fundamental) / sample rate. The render keeps a running sum
/// S of the input and multiplies each sample by (y² + 1)/(y²/divisor + 1),
/// y = S·amount.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Saturation {
    pub amount: f32,
    pub divisor: f32,
    pub sum: f32,
}

impl Saturation {
    pub fn process(&mut self, buffer: &mut [f32]) {
        if self.divisor == 1.0 {
            return;
        }
        for v in buffer.iter_mut() {
            self.sum += *v;
            let y = self.sum * self.amount;
            let y = y * y;
            *v *= (y + 1.0) / (y / self.divisor + 1.0);
        }
    }
}

/// The preamp: the soft clipper
/// `level·(√((drive·x + 1)² + knee²) − √((drive·x − 1)² + knee²))/2` with
/// drive = 10^(A/20), level = 10^((B − A)/20) and a knee (all looked up at
/// the pitch), run at 4·fs through the 4× resampler
/// ([`dsp::resample::oversampler`]) one sample at a time: the input ×4 into
/// the polyphase upsampler, clipped, filtered by the shelf (`shelf`), and
/// decimated by the transposed polyphase FIR; 8 samples of latency in all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preamp {
    pub(crate) drive: f32,
    pub(crate) level: f32,
    pub knee: f32,
    /// The shelf, at 4·fs.
    pub(crate) shelf: Biquad,
    /// The upsampler's last 8 inputs ×4, oldest first.
    pub(crate) input: [f32; 8],
    /// The decimator's 8 partial sums of 4 lanes, the next output's at `at`.
    pub(crate) ring: [[f32; 4]; 8],
    pub(crate) at: usize,
}

impl Preamp {
    pub fn new(drive: f32, level: f32, knee: f32, shelf: Biquad) -> Self {
        Preamp { drive, level, knee, shelf, input: [0.0; 8], ring: [[0.0; 4]; 8], at: 0 }
    }

    fn clip(&self, x: f32) -> f32 {
        let k2 = self.knee * self.knee;
        let d = x * self.drive;
        let (p, m) = (d + 1.0, d + -1.0);
        self.level * ((p.mul_add(p, k2).sqrt() - m.mul_add(m, k2).sqrt()) * 0.5)
    }

    pub fn process(&mut self, buffer: &mut [f32]) {
        let h = oversampler::kernel();
        for v in buffer.iter_mut() {
            let mut frame = oversampler::upsample_frame(h, &mut self.input, *v);
            for u in &mut frame {
                *u = self.shelf.tick(self.clip(*u));
            }
            *v = oversampler::decimate_frame(h, &mut self.ring, self.at, frame);
            self.at = (self.at + 1) & 7;
        }
        // Biquad state that has decayed to 1e-18 or below is cleared.
        for s in &mut self.shelf.state {
            *s = dsp::signal::flush(*s, 1e-18);
        }
    }
}

/// A voice's pickup chain, in render order.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pickup {
    pub saturation: Option<Saturation>,
    pub contact: Option<TineContact>,
    pub preamp: Option<Preamp>,
}

impl Pickup {
    pub fn process(&mut self, buffer: &mut [f32]) {
        self.process_with(buffer, |_, _| {});
    }

    /// [`Pickup::process`], handing `trace` the buffer as each stage
    /// receives it: "saturation", "contact" and "preamp".
    pub fn process_with(&mut self, buffer: &mut [f32], mut trace: impl FnMut(&str, &[f32])) {
        trace("saturation", buffer);
        if let Some(s) = self.saturation.as_mut() {
            s.process(buffer);
        }
        trace("contact", buffer);
        if let Some(c) = self.contact.as_mut() {
            c.process(buffer);
        }
        trace("preamp", buffer);
        if let Some(p) = self.preamp.as_mut() {
            p.process(buffer);
        }
    }
}
