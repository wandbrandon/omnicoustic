//! Plays a MIDI file through the live path, as the app and the plugin do:
//! every message of every channel goes through `MidiMessage::parse` into a
//! `Player::stream`, rendered in blocks of uneven sizes (1 to 2048 frames,
//! as hosts send them) with each message at its frame in its block. Part
//! way through, fresh streams of the same player take over three times
//! (as a preset switch does), so replaced streams ring on and fade out.
//! Also renders the same file through `Player::render` (the file player).
//!
//!   cargo run --release -p probes --example midi_stream -- [--library DIR] --preset NAME
//!       --midi FILE.mid --wav STREAM.wav [--score-wav SCORE.wav]
//!       [--blocks N,N,...] [--dry] [--no-soundboard] [--no-noises] [--no-take-over] [--effect-off SLOT]...
//!
//! The preset comes from the instrument library (`--library DIR`, default
//! `omnicoustic::library::default_dir`), found by name, read as the renderers
//! read it (`omnicoustic::cli`: `--preset-file FILE.ron` and `--instrument NAME`
//! work here too).
use omnicoustic::cli::Args;
use omnicoustic::{Audio, MidiFile, MidiMessage, Score};

/// The block sizes the stream renders, in turn, as hosts send them.
const BLOCKS: [usize; 12] = [64, 1, 37, 256, 13, 2048, 100, 511, 192, 3, 1024, 777];
/// Where fresh streams take over, as fractions of the file.
const TAKE_OVERS: [f64; 3] = [0.30, 0.305, 0.6];
const TAIL_SECONDS: f64 = 3.0;

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> omnicoustic::cli::Result<()> {
    let args = Args::from_env();
    let (inst, mut preset) =
        args.preset(&args.library()?)?.ok_or_else(|| omnicoustic::cli::Error::Missing("--preset".into()))?;
    let blocks: Vec<usize> = match args.value("--blocks") {
        Some(list) => list
            .split(',')
            .map(|b| {
                b.parse()
                    .map_err(|_| omnicoustic::cli::Error::NotANumber { flag: "--blocks".into(), value: list.clone() })
            })
            .collect::<omnicoustic::cli::Result<_>>()?,
        None => BLOCKS.to_vec(),
    };
    for slot in args.values("--effect-off") {
        let slot = slot
            .and_then(|s| s.parse().ok())
            .ok_or(omnicoustic::cli::Error::Usage("--effect-off needs a slot number"))?;
        preset.set_effect_on(slot, false);
    }
    let midi_path = args.need("--midi")?;
    let bytes =
        std::fs::read(&midi_path).map_err(|source| omnicoustic::Error::ReadFile { path: midi_path.clone(), source })?;
    let mut player = inst.player(&preset, 48_000)?;
    player.set_polyphony(prepare::DEFAULT_POLYPHONY);

    if let Some(path) = args.value("--score-wav") {
        player.render(&Score::from_midi(&bytes)?).write_wav(path)?;
    }

    let rate = player.sample_rate() as f64;
    // Every channel message of every track, with its time in seconds.
    let (messages, _) = MidiFile::parse(&bytes)?.timed(|m| Some(m.to_vec()));
    let end = messages.last().map_or(0.0, |m| m.0);
    let total = ((end + TAIL_SECONDS) * rate) as usize;
    let take_overs: Vec<usize> = if args.flag("--no-take-over") {
        Vec::new()
    } else {
        TAKE_OVERS.iter().map(|f| (f * end * rate) as usize).collect()
    };
    let (mut controls, mut renderer) = player.stream();
    let mut audio = Audio {
        sample_rate: player.sample_rate(),
        left: vec![0.0; total],
        right: vec![0.0; total],
        strike_fallbacks: 0,
    };
    let (mut pos, mut next, mut block, mut taken) = (0usize, 0usize, 0usize, 0usize);
    while pos < total {
        let n = blocks[block % blocks.len()].min(total - pos);
        block += 1;
        if taken < take_overs.len() && pos >= take_overs[taken] {
            let (c, r) = player.stream();
            drop(controls.take_over(c));
            renderer.take_over(r);
            taken += 1;
        }
        while next < messages.len() && ((messages[next].0 * rate) as usize) < pos + n {
            let frame = (messages[next].0 * rate) as usize;
            if let Some(m) = MidiMessage::parse(&messages[next].1) {
                controls.apply(m, frame.saturating_sub(pos) as u32);
            }
            next += 1;
        }
        renderer.render(&mut audio.left[pos..pos + n], &mut audio.right[pos..pos + n]);
        while renderer.retired().is_some() {}
        pos += n;
    }
    Ok(audio.write_wav(args.need("--wav")?)?)
}
