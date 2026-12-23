# Fix stale docs and delete a dead config file

2026-12-22

- The Build section of `README.md` clones with `--recurse-submodules`, and the
  repository has no `.gitmodules`.
- `README.md` (Features, Data) and `crates/sqeel-core/README.md` say SQL buffers
  are auto-saved: edits are written only by an explicit save. The Features line
  says the same of query history, which is kept in memory only.
- The Data section of `README.md` says `queries/` is grouped by connection, and
  all connections share it, and that `results/` keeps the last 10 results, where
  they are kept by age (`RESULT_MAX_AGE_SECS`).
- The Contributing section of `README.md` links a root `CONTRIBUTING.md` that
  does not exist.
- The `CONTRIBUTING.md` of each crate under `crates/` predates the single
  workspace: the setup clones a per-crate repository, and the release notes
  describe siblings taken from crates.io on a `"0.2"` requirement. They are
  workspace members with path dependencies. The pre-push commands there are
  still right.
- `crates/sqeel-core/src/config.toml` is an older, shorter copy of the config
  defaults. Its header says it is bundled with `include_str!()`, but nothing
  includes it; `crates/sqeel-config/src/config.toml` is the one read.
- The "Resolved paths" comment in `crates/sqeel-config/src/config.toml` gives
  native macOS and Windows directories, while `config_dir` resolves
  `$XDG_CONFIG_HOME/sqeel` (default `~/.config/sqeel`) on every platform.
