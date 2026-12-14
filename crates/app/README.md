# omnicoustic-app

Omnicoustic standalone: the editor's window (`crates/editor`) on the default audio device and the MIDI devices plugged in.

```sh
cargo run -p omnicoustic-app --release              # NY Steinway D
cargo run -p omnicoustic-app --release -- harp      # any catalogue id
```

| File | What |
|---|---|
| `main.rs` | Opens the window; `--check` and `--snapshot` with `--features check`, which turns on the editor's self-check. |
| `audio.rs` | The default audio device: opens it, plays a player's stream on it and hands over to the next (`Live`), and is the session's output (`Device`). The only code that opens a device; `omnicoustic` and `editor` have none. |

The window, its graph, the self-check (`scripts/ui/check.sh`) and what is not done yet are in [the editor's README](../editor/README.md).
