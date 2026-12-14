# Working in this repository

Read `docs/code-principles.md` before writing or changing numeric code. In
short:

- Write the maths, not the machine: plain equations, no bit tricks on
  floats, no copies of NEON/Accelerate/platform routines.
- Don't reinvent basic maths: std first, then math crates (`fearless_simd`,
  `nalgebra`/`faer`, `num-complex`, `realfft`). Pure Rust only, nothing
  platform-specific.
- Judge parity with the trial by the audibility gate, not by bits; keep a
  trial-specific approximation only when it is audible, written as maths.

Formatting: `cargo fmt -p <crate>` for the crates you touched, never
`cargo fmt --all`. The repository layout and the tests are in `README.md`.
