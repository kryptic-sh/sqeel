# Bound large reads and stop startup and lock panics

2026-08-06

Correct today, but fragile:

- `session.toml` and saved result JSON are read whole with no size limit.
- A result cell has no size cap: a huge one is held in memory and persisted
  before rendering truncates it.
- The shared `Mutex<AppState>` is taken with `lock().unwrap()`, so a panic on
  any thread that holds it poisons it and takes down the rest.
- `Clipboard::new().expect(…)` in `crates/sqeel-tui/src/lib.rs` aborts startup
  when the clipboard probe fails. With no Wayland or X11, hjkl-clipboard falls
  back to OSC 52, so that takes a backend that is there and errors.
- A panic, or an error before `run_loop` starts, leaves the terminal in raw mode
  on the alternate screen: `async_run` restores it by hand, with no `Drop` guard
  or panic hook.
