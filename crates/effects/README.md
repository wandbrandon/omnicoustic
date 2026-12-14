# effects: the trial's audio effects (static reconstruction)

This crate translates the trial's effect and output-stage DSP from the
macOS 9.2.5 arm64 trial, by static analysis only: the Ghidra decompile, with rounding, fusing and lane order
settled in the disassembly. Nothing from the original is executed by the
crate, and none of its data is included. Where each routine came from in
the trial is kept in `research/provenance.toml`. How the effects sound
against the trial is measured on whole renders (`docs/audibility-metric.md`).

The general numerics the effects use (host maths,
ramps, one-pole sections, FIR design, windows, the resamplers and the
oversampler) are in `dsp`; the vector exponential
(`dsp::math::exp_fitted`) is there and checked against `f32::exp` in
`tests/simd_exp.rs`.
The FFTs are `realfft`/`rustfft`, and the vector kernels (the EQ's block
cascade) run on `fearless_simd` at `dsp::simd::level()`.

## Settings from `library`

What the library stores as the effects use it is read directly, not
copied into a twin: reverb synthesis takes `library::room::RoomSynthesis`,
the soundboard impulse a string group's `library::instrument::Plate` (inside
`SbParams`, beside the values the group, preset and mics derive), and the
final mixer the preset's `library::preset::{MicSend, Bus}`. Scalar curves
are `library::Curve`, evaluated with the weight each call site needs:
`at_reciprocal` (t = (x − k)·(1/span)) or `at_divided`
(t = (x − k)/span).

## Object model

An `mdrt::AudioEffect`'s vtable holds new Data, prepare, install, process
and reset. The trait
[`AudioEffect`] combines prepare and install, then exposes process (planar,
in place) and reset. An effect is built prepared: `create_effect(kind,
setup, params)` installs its first Data with no ramps, and later
`prepare` calls replace it, ramping from the old one, so no effect is ever
without a payload. Parameters are the slot's float vector and keep the
binary's indices; each module documents its index map. `create_effect`
mirrors the trial's effect factory:

| id | effect | id | effect |
|---|---|---|---|
| 1 | Tremolo | 7 | Delay |
| 2 | Wah | 8 | ComboAmp |
| 3/4 | Chorus (two prepare branches) | 9 | Compressor |
| 6 | Fuzz | 10 | ParametricEq (5 bands) |
| 11 | Phaser | 14 | Compressor2 |
| other | none: the rack's slot is empty and passes the block | | |


## Tests

`cargo test --release -p effects` runs the unit tests and `tests/simd_exp.rs`.
