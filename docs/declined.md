# Declined

## Look-alike code the tidy pass left apart

The 2026-08-06 tidy pass did not unify these, as they differ in meaning:

- the value decoders in `crates/sqeel-core/src/db.rs` (`decode_mysql`,
  `decode_pg`, `decode_sqlite`);
- the flatten and expand helpers in `schema.rs`;
- the comment and string scanners in `highlight.rs` and `db.rs`.

## Rendering outside the state lock

`terminal.draw` in `run_loop` holds the state lock while it renders. Rendering
from a snapshot would clone most of `AppState` each frame or restructure the
whole draw path, high risk for the gain left once persistence moved off the lock
(`18132a4`). Reopen if lock contention resurfaces.

## A cheaper `tmux_navigate`

It spawns a `tmux` process per pane move. There is no viable fix: `select-pane`
is a subprocess by nature.
