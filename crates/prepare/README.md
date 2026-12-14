# prepare

Library instrument (`library::Instrument`) + preset → what the engine (`engine`) plays. One entry: `prepare::prepare(instrument, preset, &Sources, rate)` returns one engine's `Prepared` parts (voice bank, output chain, string network, reverb, report) or a `prepare::Error`, which wraps the `physics`, `library`, `effects` and `engine` errors. The keys left out (`Prepared::skipped`) and a missing string network carry it too. `Sources` is what the instrument brings besides the model: its name, rooms, the soundboard and noise switches, a harpsichord's further register models, and the part of a layered preset. `omnicoustic` calls it once per engine (`crates/omnicoustic/src/preset.rs`).

| module | builds |
|---|---|
| `lib.rs` | `prepare`: the registers and layers, then per model the bank, action noises, output chain, soundboard, room, harp diffusion and mic mix |
| `bank` | `load_bank`: every key solved once, one voice per MIDI velocity, each key's lifecycle data, damper noise and percussion; `KeyStrikes`, the voice of each strike at note-on |
| `harp`, `guitar` | the sympathetic-string / soundboard network and its HarpReverb; the guitar driver's settings |
| `output` | the active mics through the final mixer, the global gain, the peak limiter, the per-key mic delays, the soundboard impulses, the effect slots; the engine configuration |
| `note::reference_note` | voices for every key: tuning, per-key physics, the physical-mode solver, mode weights, amplitudes, coefficients and the free-bank initial state; `prepare_key`, a `Strike`'s `PreparedKey::voice_stage` |
| `note::key_note_on` | the note-on stage's inputs for one key |
| `note::note_record`, `note::partial_levels` | the timbre stage's note-record fields and per-partial dB lists |
| `note::resonance` | per-key send levels and blooming, and the harp's fields |
| `note::response_tables` | the four MIDI response tables |
| `note::key_lifecycle`, `note::damper_noise` | damper fields, damping time, maximum age; damper noise |
| `note::note_preparation` | model data into the boundary and per-key physics |
| `noises`, `percussion`, `celeste`, `nfx`, `spectrum_eq`, `damper_woosh` | recorded noises, synthesised percussion, the celeste and spectrum equalizers, note effects, the damper woosh |
| `soundboard`, `polynet`, `room`, `mic_setup`, `mic_models` | soundboard impulses, mic delays, room reverb, the preset's mics and the mic model table |

Inputs that are not yet recovered are gathered in the `Provisional` struct (`src/note/reference_note/inputs.rs`), documented field by field; each `PreparedKey` keeps the one it was solved with.

The microphone model table (`mic_models`: each model's pressure-to-gradient mix, whitening and response in dB over 200 shared knots) is the data file `data/mic_models.ron`, compiled in and read on first use.

`cargo run --release -p probes --example key_params -- PRESET KEY...` prints what it prepares for some keys; `--example dump_modes` the prepared A4 mode table. What is still provisional is listed by `omnicoustic::provisional_report` (printed by `fur_elise`).
