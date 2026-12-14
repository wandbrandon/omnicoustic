# params

The trial's parameter system, translated from the macOS 9.2.5 arm64 trial. Nothing from the original is executed or bundled. Its tables are RON files in `data/`, compiled in and parsed on first use (`rows::Rows`). The dependencies are `serde`, `ron` and `thiserror`.

| Module | Contents |
|---|---|
| `entries`, `slots`, `state_fields`, `data` | Read from the trial: 325 name entries (`data/entries.ron`), 167 scalar properties with unit, default, decimals, steps, curve and labels (`data/slots.ron`), user-state field offsets (`state_fields`, code), the 215-entry host list (`data/public.ron`) and 157 skin slider bindings, each with its constructing function (`data/bindings.ron`). |
| `table` | `ParamRef` (six u16 path elements; `ARRAY_INDEX_BASE + i`, 4096 + i, is an index), with slot resolution, the state field, internal and display names, the identifier, and the host id. Also preset-offset mapping and skin bindings. |
| `curve` | `CurveSpec` (`Pow`, `Linear`, `SignedPow`, `Log`, `Discrete`, `PiecewiseLinear`) and the `Interpolator` each builds; `Linear` builds a `Pow` curve. Each has normalized ⇄ value conversion, min/max and the constructor self-check, translated from the listings, including the Newton inverse of the Pow curve. |
| `format` | Value → text (numbers through {fmt}): "Off" thresholds, `1/x` string fractions, tempo divisions, discrete labels, On/Off, and scaled fixed-point numbers with a sign and unit. |
| `hierarchy` | Each parameter's place in the instrument pipeline. |
| `store` | `ParamStore`: lock-free (`AtomicU32` values, `AtomicU64` dirty bitmap and generation counter), with no allocation after `new()`. It is safe on the audio thread and does change notification for the UI. |

```rust
use params::format::UnitText;
use params::{ParamRef, ParamStore, format_value};
let store = ParamStore::new();
let vol = store.index_of_identifier("volume").unwrap();
store.set_normalized(vol, 0.75);
assert_eq!(format_value(&ParamRef::root(24), -96.0, UnitText::Shown), "Off");
for b in params::bindings_for("hhardmin_slider") {
    let r = b.param_ref(0, 0); // [43]: Hammer Hardness Piano
}
```

## Verification

- Unit tests cover every interpolator against the measured objects, the table shape, identifiers against the legacy alias targets, unique host ids, display names, formatting and the store, including concurrent writers.

## Regenerating the tables

The RON files in `data/` are the source for entries, slots, the host list and the bindings; they were dumped from the trial's registry once and are edited in place, as is `src/state_fields.rs`.

## Not established

- The curves call Rust's `std` `ln`/`powf`, the system libm on macOS, not proven bit-identical to the trial's libsystem_m beyond the measured objects they rebuild.
- The meaning of a slot's `default` field is inferred, and it is not range-checked; the `Midi127` slot on a 0..1 range stores 60.
- How `steps` is consumed has not been recovered.
- The public-list flag (1, 2, 3) is not interpreted.
- Four bindings are read from the decompile rather than run: the two `weight_slider` loops, `morphing_amount` and the `direct_sound_slider_synth` relayout.
