# engine

The real-time voice engine. [`EngineHandle`] (any non-audio thread) sends note, pedal and bank messages through a lock-free bounded queue (`crossbeam-queue`) and collects retired banks. [`AudioEngine::process`] renders stereo host blocks of any length up to `Config::max_block`, with events at their sample offsets. Voice workers (`pool`, `Config::threads`) render voices beside the audio thread. Voice slots are preallocated, and retired banks are handed back to the control side for dropping.

Voices are prepared off the audio thread into a `VoiceBank`: per key and velocity, a `VoiceTemplate` built by `prepare` from `prepare::note::reference_note::prepare_key`, and per-key `KeyParams` (damper config, damping time, max age) from `prepare::note::key_lifecycle`. Each voice renders through `physics::mode_bank::ModeBank`. Beside the voices: the harp network, the soundboard, rooms, noises, percussion, bounces, string events and note effects.

**The 64-frame grid.** The engine keeps time on an absolute 64-frame grid (`GridBlocks`, `grid_phase` in `events.rs`). A host block is cut at the grid lines; note-ons, note-offs and pedals apply at the start of the grid block they fall in, and a host block that starts inside a grid block takes that block's rest. Each pedal input plays the preset's `library::preset::Pedal` (`VoiceBank::pedal_events`), which `physics::lifecycle::PedalState::apply` writes.

**Lifecycle** (`physics::lifecycle`):
- **Dampers.** Each key has a damper. It falls on release at `−1/T`, with T clamped to the model's fall times. It is advanced every span against the continuous sustain value, so half pedalling is supported.
- **Damping rate.** While engaged, the governor rate `A·ln10/20 / T(lift)` is added to every mode's damping, with `A = 90 − 20·X·T0/ln10`. The string thus loses 90 dB in the key's damping time T0. With feedback `[-r², 2cr]`, that rate is a factor `k = exp(−rate/sr)` on `r`.
- **Re-strike.** Every strike starts a new voice. Older voices on the key are released, and the newer-voice 1.5× rule fades them.
- **Stealing.** A full pool frees the oldest voice at once; above the soft polyphony (`Config::polyphony`) the quietest stealable voice fades out.
- **Retirement.** A voice retires after 20 ms below −110 dB (`physics::lifecycle::SilenceDetector`), or fades after its maximum age.

**Output chain** (optional, `AudioEngine::set_output`): active mic channels → `effects::FinalMixer` → master gain → `PeakLimiter`. The limiter's look-ahead is reported by `AudioEngine::latency`.

**Provisional** (marked in the code):
- The identity sustain response table, for banks without a preset curve (`events.rs`).
- Velocity scaling between prepared layers (`VoiceBank::select`).
- `KeyParams::provisional` (0.4 s damping time, 4 ms damper fall) for banks without per-key data.
- The register-switch latency (`REGISTER_SWITCH_LATENCY`, 2400 frames).
- A released voice's damper drop allocates the bank's arrays on the audio thread (`voice_damping.rs`).

The 15 integration tests in `tests/engine.rs` use a synthetic one-mode resonator. They cover:
- exact rendering and velocity layers;
- damper vs sustain, undamped top keys, and the 90 dB-in-T0 damper rate;
- a new voice per re-strike, the older voice keeping the pedal and its re-strike damping;
- stealing and sample-accurate offsets;
- retirement, bank hand-back and all-notes-off;
- bounces and the pitch glide;
- the output chain (mic routing, −10 dB gain).
