//! Replays a recorded drive through the string and the bow: the values
//! the reference's controller held during a render, so the two string
//! signals can be compared directly.
//!
//! `cargo run --release -p violin --example replay -- DRIVE.f32 OUT.wav [HOLD [TOUCH]]`
//!
//! The drive is rows of 15 little-endian floats, one row per `HOLD` samples
//! (32 unless given); `TOUCH` rests a finger on the string: `2` or `3` on
//! that harmonic's node, any other number a quarter along the string with
//! the harmonic control at that value plus 3 (so `4` is control 1).
//!
//! The rows:
//! period, open period (s), velocity, force, contact, stick, bow position,
//! force level, rosin, noise, resonance, loss corner (Hz), hair, peak, and
//! the string's number.

use violin::STRING_RATE;
use violin::bow::BowControl;
use violin::string::{StringControl, Touch};
use violin::voice::{Bowed, Voice};

const COLUMNS: usize = 15;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (drive, path) = (args.next().ok_or("usage: replay DRIVE.f32 OUT.wav")?, args.next().ok_or("OUT.wav")?);
    let hold: usize = args.next().map_or(Ok(32), |hold| hold.parse())?;
    let touch = args
        .next()
        .map(|touch| touch.parse::<f64>())
        .transpose()?
        .map(|touch| if touch < 3.5 { Touch::on_node(touch as u32) } else { Touch::quarter(touch - 3.0) });
    let values: Vec<f32> =
        std::fs::read(drive)?.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();

    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&path, spec)?;
    let mut voice = Voice::new(1);
    for row in values.chunks_exact(COLUMNS) {
        let [
            period,
            open_period,
            velocity,
            force,
            contact,
            stick,
            position,
            force_level,
            rosin,
            noise,
            resonance,
            loss_corner,
            hair,
            peak,
            _number,
        ] = *row
        else {
            unreachable!("rows of {COLUMNS}")
        };
        let string = StringControl {
            touch,
            open_period: open_period as f64,
            period: period as f64,
            bow_position: position as f64,
            contact,
            resonance: resonance as f64,
            loss_corner: loss_corner as f64,
        };
        let bow = BowControl {
            touch,
            velocity,
            force,
            contact,
            stick,
            force_level,
            rosin,
            noise,
            frequency: 1.0 / period,
            period_steps: STRING_RATE as f32 * period,
            position,
            hair,
            peak,
        };
        for _ in 0..hold {
            wav.write_sample(voice.tick(Bowed::Yes, &string, &bow)[violin::STEPS - 1])?;
        }
    }
    wav.finalize()?;
    Ok(())
}
