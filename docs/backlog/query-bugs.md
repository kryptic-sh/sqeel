# Small bugs in connecting and running statements

2026-08-06

Each was read in the code, not reproduced.

Which dialects read `\'` as an escape is in the
[refactor plan](../plan/refactor.md)'s slice 3.

- On MySQL, `WHERE name = 'O\'Brien'` is refused with "Syntax error": the pinned
  grammar (`_single_quote_string` in tree-sitter-sequel) does not know `\'`, and
  `run_statement_under_cursor` stops on `first_syntax_error`. `statement_ranges`
  parses the same raw text first, so `statement_at_byte` and `split_statements`
  can cut a statement in the wrong place, and the fragment is what is checked
  and run.
- The auto `LIMIT` cuts such a string: `strip_sql_comments` reads no escape, so
  `SELECT 'it\'s -- x'` loses `-- x` and fails on MySQL (`apply_default_limit`).
  With `/* */` inside the string, where no syntax check runs (`-e`), it returns
  a different value.
- The other way round, `has_top_level_keyword` reads `\'` as an escape on every
  dialect: on SQLite or PostgreSQL, `WHERE p = 'C:\' LIMIT 5` gets a second
  `LIMIT`.
- The destructive guard can miss an `UPDATE` with no `WHERE`: `top_level_words`
  in `safety.rs` reads neither `\'` nor `$$`, so `E'it\'s where'` on PostgreSQL
  or DuckDB, or `$$ where $$` on PostgreSQL, counts as a `WHERE`. A MySQL
  run-all batch that also holds `SHOW` or `DESC` skips the syntax check and can
  reach it with `'it\'s where'`.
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
- `LspClient::start` probes the server by spawning and killing it, and never
  waits on the child, so each start leaves a zombie on Unix until sqeel exits.
