# Remove chrono once arrow and sqlx allow it

2026-11-28

The owner decided on 2026-12-22 to migrate from chrono to jiff as far as it
goes. `sqeel-tui` is on jiff. What keeps chrono:

- **arrow** (`arrow-array`, `arrow-arith`, `arrow-cast`) requires it
  unconditionally, and reaches the tree through duckdb, a default feature of
  `sqeel-core`.
- **`sqeel-core`** decodes date and time columns through sqlx's `chrono` feature
  (`db.rs`). sqlx 0.9.1 has features for `chrono` and `time`, none for jiff, and
  `time` would gain nothing while arrow requires chrono.

It can go once arrow no longer requires it (or duckdb goes) and `sqeel-core`
decodes without it: through sqlx if it gains jiff, through `jiff-sqlx`, which
sqlx's FAQ points at (a new dependency, so the owner's call; its sqlx version
and database coverage are not checked), through `time`, or as text. Then drop
the RUSTSEC-2026-0543 ignore in `deny.toml` (chrono is unmaintained, with no
vulnerability).
