# Omnicoustic

Omnicoustic is a modelled instrument: pianos, harps, mallets, a pipe organ and a violin, computed from physics as you play. It's written in Rust and runs on its own or as a plug-in in your DAW.

![A grand piano seen from the inside, with a C major chord held and its five strings lit](docs/images/piano.png)

## What it can do

There are 54 instruments and 868 presets: concert grands, an upright, fortepianos, harpsichords, electric pianos, a Clavinet, harps, a guitar, vibraphones, marimba, steel drum, hand pans, a three-manual church organ and a violin.

Most of the sound is calculated while you play. On a piano that means hammers hitting strings, strings ringing in sympathy, dampers, half-pedalling and a soundboard. The organ models its pipes and their wind, and the violin has a bow that sticks and slips on the string. Recordings only fill in details, such as pedal and key noises.

The window lays the signal out from left to right, and it moves as you play:

![The node graph: MIDI, piano, microphones, delay, two equalizers, reverb and output](docs/images/graph.png)

- **Shape the instrument.** Change the hammer hardness, strike point, tuning, dynamics and wear, or pull stops on the organ.
- **Place microphones.** Drag up to eight around the instrument, pick a model for each, and mix them. A–B, X–Y, ORTF, M–S and binaural setups are one click away.
- **Add effects.** Drop up to three on the wire, before the reverb: tremolo, wah, chorus, flanger, phaser, delay, fuzz, amp, compressor or EQ.
- **Play it.** MIDI keyboards connect by themselves, with all the pedals, pitch bend and MPE. No keyboard? Click the keys, or type on the `A` to `;` row.
- **Render files.** A command-line tool turns a MIDI file into a WAV with any preset.

![The church organ, with the pipes that are sounding lit](docs/images/organ.png)

Some things aren't done yet. The harpsichord's registers and the MIDI recorder are in the window but don't reach the engine, and there's no menu for temperaments or rooms. The app and plug-in have only been run on macOS. The [full list of controls](crates/editor/SETTINGS.md) says what works and what doesn't.

## Run it

You need a Mac, a current stable [Rust](https://rustup.rs) (1.100 is what we build with) and Apple's command line tools (`xcode-select --install`).

```sh
git clone https://github.com/wandbrandon/omnicoustic.git
cd omnicoustic
cargo run --release -p omnicoustic-app
```

The first build takes a few minutes. To open on a particular instrument, add its id: `cargo run --release -p omnicoustic-app -- harp`.

To render a MIDI file instead:

```sh
cargo run --release -p omnicoustic --bin omnicoustic -- \
    --preset "Baroque Cathedral I" --midi fixtures/midi/organ.mid --wav organ.wav
```

`--list-presets` prints every preset name.

## Use it in your DAW (VST3, AU, CLAP)

One script builds the plug-in in all three formats. You need the same tools as above; the Steinberg SDK, CMake and full Xcode aren't required.

Close your DAW, then run:

```sh
scripts/plugin/install.sh
```

Open the DAW, rescan plug-ins if Omnicoustic isn't listed, and add it to an instrument track.

| Format | Installed in | Use it for |
|---|---|---|
| VST3 | `~/Library/Audio/Plug-Ins/VST3` | Ableton Live, Cubase, Reaper, Bitwig and most others |
| Audio Unit | `~/Library/Audio/Plug-Ins/Components` | Logic, GarageBand |
| CLAP | `~/Library/Audio/Plug-Ins/CLAP` | Bitwig, Reaper |

**If you only want the VST3**, build without installing and copy that one bundle:

```sh
scripts/plugin/install.sh --build-only
mkdir -p ~/Library/Audio/Plug-Ins/VST3
rm -rf ~/Library/Audio/Plug-Ins/VST3/Omnicoustic.vst3
cp -R target/plugin/Omnicoustic.vst3 ~/Library/Audio/Plug-Ins/VST3/
```

Use the script rather than plain `cargo build`. Cargo only makes the library file; the script turns it into a signed bundle with the instruments inside, so it plays wherever you put it.

The script is for macOS and builds for the kind of Mac it runs on. There's no Windows or Linux plug-in yet. [The plug-in's README](crates/plugin/README.md) covers automation, installing on another Mac, and testing.

## How close is it?

The keyed instruments and the organ are ports of a reference instrument's engine, and the goal is for every factory preset to sound the same. We render the same MIDI through both and score the difference with a hearing model, where 1 is the smallest difference a careful listener could notice.

In the latest full run, 696 of the 800 keyed presets and all 56 organ presets scored below 1. That's a model's opinion: nobody has done a proper listening test yet. [The method and results](docs/audibility-metric.md) are written up in full.

The violin is its own instrument, with our own bodies and presets, on an engine recreated from a reference violin.

## Working on the code

Read [the code principles](docs/code-principles.md) first. In short: write the maths rather than the machine, stay in pure Rust, and judge changes by ear. [The plan](docs/plan.md) says where things are headed.

### Tests

```sh
cargo test-engine                # everything but the window: the everyday run
cargo test-window                # the window, app and plug-in
scripts/ui/check.sh --smoke      # drives the real window, muted, in about 90 seconds
cargo test --release --workspace # the full set
```

- `cargo test-engine` uses the `fast` profile, which skips link-time optimization. After an edit in `dsp` it rebuilds in 9 s instead of 261 s, though the tests take 143 s instead of 103 s (measured 2026-12-14). `cargo check-engine` only type-checks the same crates.
- Run the smoke check after any change, and `--quick` or the full check after changing the window.
- If a change affects the sound, score it with `scripts/measure/score.py`.
- Slow tests are marked `#[ignore]`, and each file says what they need.
- Format only the crates you touched, with `cargo fmt -p <crate>`. `cargo fmt --all` would also reformat `vendor/gpui`.

### Layout

| Path | What |
|---|---|
| `crates/dsp` | Numerics with no instrument knowledge: filters and ramps, windows and band designs, resamplers, the polynomial roots, the random generator, the SIMD level |
| `crates/params` | The parameter table, curves, display formatting, a lock-free store |
| `crates/physics` | Note physics: modes, hammer, tuning and stretch, couplings, soundboard plate |
| `crates/engine` | Real-time voices: dampers, pedals, governor, harp network, mic mix |
| `crates/effects` | Effects, equalizer, rooms, microphones, limiter, soundboard impulses |
| `crates/prepare` | Library instrument + preset → what the engine plays: every key's voices through the note-on stage, the voice bank, soundboard, rooms, noises, pickups |
| `crates/library` | The instrument library's types (instruments, presets, rooms, samples) and its files |
| `crates/omnicoustic` | Small public API: open the library, pick a preset, play or render; the `omnicoustic` renderer |
| `crates/editor` | Omnicoustic's window (GPUI): the instrument as a node graph, played live, for the app and the plugin; its knob, graph, GPUI inside a host's window and the self-check |
| `crates/app` | The standalone host: the editor's window on the default audio device |
| `crates/plugin` | Omnicoustic as a CLAP instrument plugin (clack), also built as VST3 and Audio Unit (clap-wrapper) |
| `crates/organ` | The organ engine: flue and reed pipes, wind, placement |
| `crates/violin` | The violin engine: waveguide strings bowed by stick-slip bows or plucked and struck (pizzicato, col legno), double stops, harmonics and tremolo, on four strings or one, played from MIDI (keys on one channel or all, key switches, a breath controller, MPE) through the note table, the bow controller, the chain after the strings with the body's resonances, and the output stage. Its model (the bodies) and presets are files of the library, written by its `library` example; a preset holds the engine's settings as they are |
| `scripts/measure` | The test MIDI, the scores of our renders against the trial's, the metric's own check (the scripts that drive the trial are local, not in the repository) |
| `tools/compare` | Scores a render of ours against the trial's: the hearing model and its terms |
| `tools/probes` | Read-only diagnostics over the library (one example each): key preparation, mode tables, preset features, the live MIDI path |
| `library` | The instrument library: instruments with their samples, 868 factory presets, the rooms (generated) |
| `fixtures` | Test MIDI files (`midi/`), the organ tests' data and the violin chain's recorded input (`violin/`) |
| `docs/plan.md` | The plan: simplify, readable equations, fast on every platform |
| `docs/audibility-metric.md` | How ours is measured against the trial, and the evidence the score works |
| `docs/code-principles.md` | How numeric code is written: the maths not the machine, std and math crates before hand-written maths, nothing platform-specific, parity judged by ear |
| `crates/editor/SETTINGS.md` | Every control of the reference interface against what the window shows |

### The instrument library

Everything plays from `library/`: RON files and short WAV samples. A build in this checkout finds it by itself, a plug-in carries its own copy, and `$OMNICOUSTIC_LIBRARY` points to another one.

The library was converted from the reference trial's data, so please keep it, and any plug-in built with it, to your own machines. The tools that read the original files aren't in this repository, and the installed trial is never modified.
