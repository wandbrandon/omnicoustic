# Omnicoustic

A modelled-instrument sound engine in Rust: a port of a reference
instrument's sound engine, checked stage by stage against its running trial.
The goal is that every factory preset sounds the same as in the trial.

    cargo run --release -p omnicoustic --example fur_elise -- --preset "Shigeru Kawai SK-EX Warm" --wav OUT.wav

renders Für Elise; `--midi FILE` renders a MIDI file instead, `--list
--instrument NAME` lists an instrument's presets. Live playing is the app's.

The `omnicoustic` renderer plays every instrument of the library, keyed,
organ or violin, with the same options (`--tail`, `--threads`, `--polyphony`, `--dry`,
`--verbose` and the rest; its file's head lists them):

    cargo run --release -p omnicoustic --bin omnicoustic -- \
        --preset "Baroque Cathedral I" --midi in.mid --wav out.wav --verbose

Nothing in this workspace reads the trial's files: the app, the plugin, the
renderers and the probes play the instrument library in `library/`, RON
files and WAV samples converted once from the trial's data
(`library::files` describes the layout):

    cargo run --release -p omnicoustic-app                  # the window
    cargo run --release -p omnicoustic --bin omnicoustic -- \
        --preset "Shigeru Kawai SK-EX Warm" --midi in.mid --wav out.wav

What does read them (the package and preset readers, the converter that
writes `library/`, the probes that compare with the trial's dumps) is kept
in `research/`, outside this workspace and out of the repository.

A build running from this checkout finds `library/` by itself;
`$OMNICOUSTIC_LIBRARY` names another, and a bundle (app or plugin) plays the
one inside it (`crates/omnicoustic/src/library.rs`).

## Where it stands

Every factory preset is rendered by the trial and by us from the same test
MIDI and scored by how audible the difference is (1 = just noticeable):

    python3 scripts/measure/render.py trial    # once per test MIDI: the trial's references
    python3 scripts/measure/render.py ours
    python3 scripts/measure/score.py --midi full

`docs/audibility-metric.md` has the method, the evidence that the score
follows hearing, and the latest results.

The violin is our own instrument on an engine recreated from a reference
violin: with its plain body and no room it is scored against the reference's render
of `fixtures/midi/violin.mid` (169 parts, each under its settings) the same
way, and sits at the reference's own take-to-take difference. Its bodies and presets
are ours (`crates/violin/examples/library.rs` writes them into the library)
and it plays in the library's rooms; `crates/editor/SETTINGS.md` lists
the reference's settings against it.

## Layout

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
| `library` | The instrument library: 58 instruments with their samples, 800 factory presets, the rooms (generated) |
| `fixtures` | Test MIDI files (`midi/`), the organ tests' data and the violin chain's recorded input (`violin/`) |
| `docs/plan.md` | The plan: simplify, readable equations, fast on every platform |
| `docs/audibility-metric.md` | How ours is measured against the trial, and the evidence the score works |
| `docs/code-principles.md` | How numeric code is written: the maths not the machine, std and math crates before hand-written maths, nothing platform-specific, parity judged by ear |
| `crates/editor/SETTINGS.md` | Every control of the reference interface against what the window shows |

## Tests

    cargo test --release --workspace

The toolchain is stable Rust, unpinned (1.89 or newer, for `fearless_simd`; 1.99.1 is what it is built with). `rustfmt.toml` sets the format; format with a package list (`cargo fmt -p engine -p prepare ...`), never `cargo fmt --all`, which would also format `vendor/gpui`. `cargo clippy --workspace --all-targets` runs clean of errors.

A change to the sound is judged against the trial by
`scripts/measure/score.py` (see "Where it stands"), not by tests of single
functions against captured trial values; those were removed on 2026-11-15.
`scripts/ui/check.sh` is the window's self-check: `--smoke` (about 90 s, muted) after any
change, `--quick` or the full run after a change to the window itself.

`omnicoustic-app`, `editor` and `omnicoustic-plugin` pull GPUI. For work on the engine
`cargo test-engine` and `cargo check-engine` leave all three out (about 90 crates to build
in place of 470). `cargo test-engine` builds with the `fast` profile (release without
link-time optimization, incremental): measured on 2026-12-14, the rebuild after an edit in
`dsp` took 9 s against 261 s for release, and the tests then ran in 143 s against 103 s; `cargo test-window` tests those three alone. Slow or local tests (every factory preset,
a bundle copied alone) are `#[ignore]`d, with what they need named at the top
of each. The tests that need the installed trial are kept in `research/`, out of the repository.

## Ground rules

The installed trial is never modified; runtime inspection uses a re-signed
debug copy in a scratch folder. The trial's own files are not checked in: packages and renders stay
under `target/`. The instrument library in `library/` is converted from the
trial's data, so it is kept to this repository.
