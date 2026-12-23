# Unify the `~/` expansion and the caret arithmetic

2026-08-06

- `handle_export_cmd` in `crates/sqeel-tui/src/ex.rs` expands `~/` itself,
  beside `expand_tilde` in `syntax.rs`. Not a drop-in swap: the export errors
  when there is no home directory, where `expand_tilde` passes the text through.
  Keep that error.
- The `add_connection_*` caret methods in `crates/sqeel-core/src/state.rs`
  repeat the character-index arithmetic of `TextInput` in
  `crates/sqeel-tui/src/lib.rs`. Moving `TextInput` into `sqeel-core` and using
  it for those fields leaves one copy.
