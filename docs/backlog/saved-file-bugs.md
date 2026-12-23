# Small bugs in result, session and export files

2026-08-06

Each was read in the code, not reproduced.

- `sanitize_conn_slug` gives `my conn` and `my_conn` one slug, so the two
  connections share a results directory.
- The session watcher in `apps/sqeel/src/bin/sqeel.rs` writes at most once a
  second and nothing flushes it on quit, so the last moments of cursor and tab
  changes can be lost.
- `next_scratch_name` checks that a name is free and creates the file later.
  Harmless while one event loop asks for names.
- `:export` without a path writes under `~/.local/share/sqeel/results`, spelled
  out in `handle_export_cmd`, so it ignores `XDG_DATA_HOME` and `--sandbox`,
  which `README.md` ("Sandbox mode") says won't touch that directory. The file
  outlives the sandbox's cleanup. Fix: build the path with
  `persistence::results_dir_for(&conn_name)`.
- `export_csv` writes control characters as they are, so printing an exported
  file can send escape sequences to the terminal. Headless `-e` runs headers and
  cells through `sanitize_cell`.
- `results/` and `queries/` are created with the default permissions
  (`create_dir_all`), so other local users who can enter your home directory can
  usually list the file names, which show when queries ran. The files themselves
  are owner-only.
