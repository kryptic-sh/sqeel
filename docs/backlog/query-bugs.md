# Small bugs in connecting and running statements

2026-08-06

Each was read in the code, not reproduced.

- `Ctrl+C` pressed between a run's dispatch and the executor taking it shows
  "Query cancelled", and the statement still runs: the executor calls
  `cancel.reset()` as it takes the request (`spawn_executor` in
  `apps/sqeel/src/bin/sqeel.rs`).
- A finished batch focuses the last result tab, though `end_batch` means to
  focus the first: the loading tabs are already pushed when `start_batch` counts
  them.
- `parse_ddl` knows only `TABLE`, `DATABASE` and `SCHEMA`, so dropping an index,
  view, function or trigger leaves the schema sidebar stale.
- Editing or deleting a DuckDB connection does not stop statements already
  queued on it, and they run on the old file: `DbConnection::close` closes only
  the sqlx pools.
- A `duckdb:` URL cannot name an absolute Unix path: `DbConnection::connect`
  trims every leading slash.
- `--sandbox --empty` reads the real `~/.pgpass` and opens its picker when it
  has entries, where `--help` says the add-connection form opens (the first-run
  arm of `main`).
