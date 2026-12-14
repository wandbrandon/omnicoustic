# Code principles

How numeric code in this repository is written. New code follows these;
old code that breaks them is fixed when touched.

## Write the maths, not the machine

Code reads like the equation it implements, so a mathematician or an audio
engineer can check it against the physics.

- State formulas directly: `y[n] = b0·x[n] + b1·x[n − 1] − a1·y[n − 1]`,
  `r = e^(−d·dt)`, `f′ = f·factor`. Name things after what they are in the
  model (decay, damping, partial, plane), not after registers or offsets.
- No bit-level arithmetic on floats: no `to_bits`/`from_bits` maths, no
  shifts or masks on float bits, no hex float constants. Write the decimal
  value (`0.9 * PI`, `1e-10`) and name it when it means something.
- Don't reinvent basic maths. Use std's float methods (`exp`, `ln`,
  `powf`, `sin_cos`, `sqrt`, `mul_add`, …) first, then established crates
  for what std lacks: `fearless_simd` for SIMD, `nalgebra` / `faer` for
  linear algebra, `num-complex`, `realfft`. `libm` only for the few
  functions std has no equivalent of (`frexpf` / `ldexpf`).
- No code that copies a platform routine lane by lane (NEON, Accelerate,
  libsystem, x86 intrinsics). Describe what it computes and write that.
  A short note naming the trial routine an equation was read from (its
  address) is useful history; "one lane of NEON …" framing is not.
- When speed needs a trick (a power-of-two ring buffer, a SIMD layout, a
  polynomial in place of `exp` in a hot loop), keep it inside one small,
  named function or type whose doc states the maths it stands for, and keep
  the call sites mathematical. A polynomial carries its coefficients and a
  sentence on what it approximates and over what range.

Allowed, because they are genuinely integer algorithms or exact identity:
hashes and seeds, random generators (LCGs), MIDI byte parsing, flag sets
(`1 << KEY_HOLDER`), and `to_bits` used only to compare or hash a value
exactly (say so in a comment). Test code may decode `u32` fixture words with
`from_bits`; that is data, not maths.

## Pure Rust, no platform-specific maths

- Dependencies are pure Rust crates: no system frameworks, no C libraries,
  nothing macOS- or architecture-specific.
- Basic maths is std's. It calls the platform's maths library for
  transcendental functions, so results can differ in the last bit between
  operating systems; that is accepted.
- SIMD goes through `fearless_simd` (`dsp::simd::level()`), never through
  architecture-specific intrinsics.

## Matching the trial

The trial is the reference for how things sound, not for how code looks.

- A change is judged by the audibility score against the trial
  (`scripts/measure/score.py`, 1 = just noticeable; see
  `docs/audibility-metric.md`), not by bits.
  Prefer the plain formula; keep a trial-specific approximation only when
  dropping it is audible, and then write it as maths with a comment saying
  where it is audible. The three kept so far all round values next to 1,
  where one float step is a large share of a slow decay or a low pitch:
  `dsp::math::coarse_reciprocal` (the trial's 16-bit reciprocal),
  `dsp::math::exp_fitted` (its exponential, for mode decays) and
  `physics::excitation::sincos` (its sine and cosine, for mode angles).
- Use whatever precision makes the equation plain and stable: `f64` where
  rounding would otherwise need care (set-up, slow decays, long sums), `f32`
  in the per-sample loops where speed counts. Bit agreement with the trial
  is not a goal.
- Look into the trial's code only for a difference the score finds clearly
  audible, and only as far as it explains that difference.
- Time a replacement in the loop where it runs before keeping it.

## Fit the system

- Extend the existing slot, function or type instead of adding a parallel
  one; no dead or duplicated parts.
- Prefer a mature crate to a hand port when it costs little speed in the
  whole render.
- Occam's razor: the fewest names and parts that state the equation.
  Deleting beats rewriting.
