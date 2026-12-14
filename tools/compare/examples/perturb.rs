//! `perturb IN.wav OUT.wav KIND AMOUNT` writes IN with one controlled change,
//! for checking that the audibility score reacts the way listening tests
//! say it should:
//!
//! * `gain DB`: both channels × 10^(DB/20);
//! * `band DB`: a one-octave peaking filter of DB at 1 kHz;
//! * `pitch CENTS`: resampled by 2^(CENTS/1200) (windowed sinc);
//! * `noise SNR_DB`: white noise at SNR_DB below the signal's RMS;
//! * `shift MS`: both channels delayed by MS;
//! * `balance DB`: left +DB/2, right −DB/2;
//! * `itd US`: the right channel delayed by US microseconds;
//! * `decay DB_PER_S`: × 10^(−DB_PER_S·t/20), a faster decay;
//! * `bits N`: rounded to N-bit steps with triangular dither (`bits 16` is a
//!   16-bit re-encode).

use std::f64::consts::PI;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (input, output, kind) = (&a[1], &a[2], a[3].as_str());
    let amount: f64 = a[4].parse().expect("AMOUNT is a number");
    let mut reader = hound::WavReader::open(input).expect("readable WAV");
    let spec = reader.spec();
    let rate = spec.sample_rate as f64;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(Result::unwrap).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader.samples::<i32>().map(|s| s.expect("readable sample") as f32 / scale).collect()
        }
    };
    let ch = spec.channels as usize;
    let mut channels: Vec<Vec<f64>> =
        (0..ch).map(|c| samples.iter().skip(c).step_by(ch).map(|&v| v as f64).collect()).collect();
    match kind {
        "gain" => scale_all(&mut channels, db(amount)),
        "band" => channels.iter_mut().for_each(|x| peaking(x, rate, 1000.0, 1.41, amount)),
        "pitch" => {
            let ratio = 2f64.powf(amount / 1200.0);
            for x in &mut channels {
                *x = resample(x, ratio, 0.0);
            }
        }
        "noise" => {
            let rms = (channels.iter().flatten().map(|v| v * v).sum::<f64>() / samples.len() as f64).sqrt();
            let sigma = rms * db(-amount);
            let mut seed = 0x1234_5678u64;
            for x in &mut channels {
                for v in x.iter_mut() {
                    *v += sigma * gaussian(&mut seed);
                }
            }
        }
        "shift" => {
            let d = amount * 1e-3 * rate;
            for x in &mut channels {
                *x = resample(x, 1.0, d);
            }
        }
        "balance" => {
            scale(&mut channels[0], db(amount / 2.0));
            if ch > 1 {
                scale(&mut channels[1], db(-amount / 2.0));
            }
        }
        "itd" => {
            if ch > 1 {
                channels[1] = resample(&channels[1], 1.0, amount * 1e-6 * rate);
            }
        }
        "decay" => {
            for x in &mut channels {
                for (n, v) in x.iter_mut().enumerate() {
                    *v *= db(-amount * n as f64 / rate);
                }
            }
        }
        "bits" => {
            let step = 2f64.powf(1.0 - amount);
            let mut seed = 0x9e37_79b9u64;
            let mut uniform = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (seed >> 11) as f64 / (1u64 << 53) as f64
            };
            for x in &mut channels {
                for v in x.iter_mut() {
                    let dither = (uniform() - uniform()) * step;
                    *v = ((*v + dither) / step).round() * step;
                }
            }
        }
        _ => panic!("unknown KIND {kind}"),
    }
    let out_spec = hound::WavSpec {
        channels: spec.channels,
        sample_rate: spec.sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(output, out_spec).expect("writable WAV");
    // Keep the input's length, so a change is not also a length change.
    let input_frames = samples.len() / ch;
    for x in &mut channels {
        x.resize(input_frames, 0.0);
    }
    let frames = input_frames;
    for n in 0..frames {
        for x in &channels {
            writer.write_sample(x[n] as f32).expect("writable output");
        }
    }
    writer.finalize().expect("writable output");
}

fn db(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

fn scale(x: &mut [f64], g: f64) {
    for v in x.iter_mut() {
        *v *= g;
    }
}

fn scale_all(channels: &mut [Vec<f64>], g: f64) {
    for x in channels.iter_mut() {
        scale(x, g);
    }
}

/// A standard peaking biquad (Audio EQ Cookbook): `gain_db` at `centre`,
/// bandwidth set by `q`.
fn peaking(x: &mut [f64], rate: f64, centre: f64, q: f64, gain_db: f64) {
    let a = 10f64.powf(gain_db / 40.0);
    let w = 2.0 * PI * centre / rate;
    let alpha = w.sin() / (2.0 * q);
    let (b0, b1, b2) = (1.0 + alpha * a, -2.0 * w.cos(), 1.0 - alpha * a);
    let (a0, a1, a2) = (1.0 + alpha / a, -2.0 * w.cos(), 1.0 - alpha / a);
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    for v in x.iter_mut() {
        let y = (b0 * *v + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
        (x2, x1, y2, y1) = (x1, *v, y1, y);
        *v = y;
    }
}

/// y[n] = x(n·ratio − delay), by a Hann-windowed sinc of 32 taps each side.
fn resample(x: &[f64], ratio: f64, delay: f64) -> Vec<f64> {
    const TAPS: isize = 32;
    let len = ((x.len() as f64) / ratio) as usize;
    (0..len)
        .map(|n| {
            let t = n as f64 * ratio - delay;
            let centre = t.floor() as isize;
            (centre - TAPS + 1..=centre + TAPS)
                .filter(|&k| k >= 0 && (k as usize) < x.len())
                .map(|k| {
                    let d = t - k as f64;
                    let sinc = if d == 0.0 { 1.0 } else { (PI * d).sin() / (PI * d) };
                    let window = 0.5 + 0.5 * (PI * d / TAPS as f64).cos();
                    x[k as usize] * sinc * window
                })
                .sum()
        })
        .collect()
}

/// A standard normal draw (Box–Muller) from a 64-bit linear congruential
/// generator.
fn gaussian(seed: &mut u64) -> f64 {
    let mut uniform = || {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*seed >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    let (u, v) = (uniform(), uniform());
    (-2.0 * u.ln()).sqrt() * (2.0 * PI * v).cos()
}
