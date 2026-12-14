# dsp

General numerics with no instrument knowledge, shared by `physics`, `effects` and the crates above them. It depends on no crate of ours: `fearless_simd` for the SIMD level, `num-complex`, `rayon` for the resampler, `thiserror`. Apart from the polynomial roots, every routine keeps the trial's arithmetic: fused where the trial's build fuses, in its order.

| Module | Holds |
|---|---|
| `signal` | `Ring` (a power-of-two history addressed as `x[n − d]`), the ramps `Linear` and `Exp`, `OnePole`, and `ramped`'s block multiply and mix |
| `math` | Small numeric helpers: `exp_fitted`, `coarse_reciprocal` (the trial's 16-bit reciprocal, kept because it is audible), `cosf_alone` / `sin_alone`, `log2_positive`, `positive_scalar`, the dB helpers, NaN-keeping `fmin`/`fmax`, the fixed-order `dot` |
| `numeric` | libc++'s introsort of indices (`libcxx_sort`), `num-complex`'s `Complex64` with compiler-rt's `__divdc3` (`complex::quotient`), polynomial roots as the trial finds them, the companion matrix's eigenvalues by GMM++'s implicit QR (another solver lists some equal-damping string pairs the other way round, audibly) |
| `design` | `firls` and the Hamming-windowed low-pass, the Kaiser and Hamming windows, the equalizer's `BandKind` and its peak and high-shelf design |
| `resample` | The polyphase `Resampler` (any ratio, designs shared per ratio), the 4× oversampler and its per-frame steps |
| `rng` | `Xorshift128` and its LCG seeding; each caller turns draws into floats its own way |
| `simd` | `level()`, the `fearless_simd` level every vector kernel (the mode and resonator banks, the spatial lattices, the percussion filters, the EQ's block cascade) is dispatched at: detected once on x86, NEON on arm64 |

`cargo test -p dsp` runs the unit tests.
