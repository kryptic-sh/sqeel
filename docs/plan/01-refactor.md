# 01: refactor

Status: **planned**, 2026-12-24, asked for by the owner. Nothing is done.

The rules are in [AGENTS.md](../../AGENTS.md). No slice starts until the owner
says so.

## Survey

Measured on 2026-12-24 at `0ac92fe`, production / inline-test lines. A slice
measures its row again before it starts. No test file, inline module or not, is
near 3,000 lines.

| File                                  | Prod / tests  | Verdict                                                                                                          |
| ------------------------------------- | ------------- | ---------------------------------------------------------------------------------------------------------------- |
| `crates/sqeel-tui/src/lib.rs`         | 4,333 / 1,450 | split: `tests`, `text_input`, `schema_search`, `lsp_session`, `highlight_pass`, `tabs`, `terminal`, `event_loop` |
| `crates/sqeel-core/src/state.rs`      | 4,243 / 2,511 | split: `state/{tests,grid,results,hover,completions,schema_tree,connections,connection_form,tabs,history,run}`   |
| `crates/sqeel-tui/src/render.rs`      | 3,755 / 275   | split: `render/{status,schema,editor,results,hover,dialogs,connections,sql_highlight}`, `toast`                  |
| `crates/sqeel-core/src/db.rs`         | 1,636 / 443   | split: `db/{error,auto_limit,decode,catalog}`                                                                    |
| `apps/sqeel/src/bin/sqeel.rs`         | 1,472 / 430   | split: `cli`, `sandbox`, `headless`, `session`, `connect`, `executor`, `schema_loader`                           |
| `crates/sqeel-core/src/highlight.rs`  | 1,200 / 740   | split: `statements` and `dialect` (neither is highlighting), `highlight/grammar`                                 |
| `crates/sqeel-core/src/schema.rs`     | 716 / 456     | split: `schema/rows` (the flat list the sidebar draws and searches)                                              |
| `crates/sqeel-config/src/lib.rs`      | 707 / 1,033   | split: `connections`, `private_file`, `mock_keyring`                                                             |
| `crates/sqeel-tui/src/theme.rs`       | 626 / 223     | split: `theme/parse` (reading the two file formats)                                                              |
| `crates/sqeel-core/src/lsp.rs`        | 617 / 436     | split: `lsp/sqls_config` (the config file for `sqls`, not the client)                                            |
| `crates/sqeel-tui/src/syntax.rs`      | 528 / 63      | split: `text_pos` (columns, bytes, words)                                                                        |
| `crates/sqeel-config/src/password.rs` | 315 / 70      | split: `keyring` and `url_password`; its module doc names both                                                   |
| `crates/sqeel-tui/src/exec.rs`        | 222 / 0       | split: `tmux` (`tmux_navigate` is not statement dispatch)                                                        |
| `crates/sqeel-core/src/config.rs`     | 166 / 0       | split: `session`; the module holds `session.toml`, the config lives in `sqeel-config`                            |

Every production file under `crates/*/src` and `apps/sqeel/src` was read in
full. The test modules and the files under `apps/sqeel/tests` were read by name
only, and the theme TOMLs not at all. `.github/workflows/ci.yml` (601 lines of
jobs and release gating) and `crates/sqeel-core/build.rs` were read and need
nothing. No other file needs a split.

## Long functions

Every function of 110 lines or more, counted from `fn` to its closing brace.

| Function                            | Lines    | Cut at                                                                           |
| ----------------------------------- | -------- | -------------------------------------------------------------------------------- |
| `run_loop` (tui)                    | 3,645    | slices 20 to 25                                                                  |
| `main`                              | 430      | arguments; sandbox and keyring; config; headless; first connection; TUI; cleanup |
| `draw`                              | 401      | layout; each pane; the modal stack; the cursor                                   |
| `draw_results`                      | 349      | tab bar; error; rows; non-query summary; loading                                 |
| `draw_add_connection`               | 298      | layout; one field; the verify choice; the buttons and errors                     |
| `draw_editor`                       | 210      | tab bar; buffer; overlays                                                        |
| `draw_schema`                       | 190      | search box; list; scrollbar                                                      |
| `schema_loader_task`                | 167      | one function per request kind                                                    |
| `format_hover_lines`                | 149      | block events; inline spans                                                       |
| `draw_hover_table`                  | 148      | size; header; body                                                               |
| `spawn_executor`                    | 146      | one request; a batch                                                             |
| `DbConnection::execute_with_limit`  | 141      | the non-row path; fetching rows per engine                                       |
| `extract_results_left_click`        | 139      | shares its layout numbers with `draw_results`: cut with it                       |
| `apply_cursor_opts`                 | 135      | one token at a time                                                              |
| `list_foreign_keys`, `list_indexes` | 134, 129 | a function per engine                                                            |
| `completions_for_context`           | 125      | the pool per context; the filter                                                 |
| `flatten_nodes`                     | 124      | database children; table children and groups                                     |
| `draw_status_bar`                   | 122      | left and right halves                                                            |

`draw_help`, `build_ui`, `decode_pg` and `decode_mysql` are long lookup tables
and stay.

## Names

Users are people running `sqeel` and crates that depend on the libraries. Before
1.0 no old name is kept. A renamed function or module is a compile error for its
callers. A renamed environment variable that a user still sets is **ignored with
no message**, so its `**Breaking:**` entry names both.

Config keys and CLI flags already follow the rules: nothing to rename.
`cursorline` and `cursorcolumn` are vim's names and stay.

| Old                                                                     | New                                        | Kind                 | Users see it                         |
| ----------------------------------------------------------------------- | ------------------------------------------ | -------------------- | ------------------------------------ |
| `SQEEL_DEBUG_HL_DUMP`                                                   | `SQEEL_LSP_LOG`                            | environment variable | yes; old name ignored (it logs LSP)  |
| `E2E_SETTLE_MS`                                                         | `SQEEL_E2E_SETTLE_MS`                      | environment variable | maintainers; old name ignored        |
| `sqeel_core::config::{save_session, load_session_data, SessionData, …}` | `sqeel_core::session::…`                   | module path          | library users                        |
| `sqeel_core::highlight::{split_statements, statement_ranges, …}`        | `sqeel_core::statements::…`                | module path          | library users                        |
| `sqeel_core::highlight::Dialect`                                        | `sqeel_core::dialect::Dialect`             | module path          | library users                        |
| `AppState::save_new_connection_unlocked`, `delete_selected_…_unlocked`  | `save_new_connection`, `delete_selected_…` | functions            | library users                        |
| `apps/sqeel/src/bin/sqeel.rs`                                           | `apps/sqeel/src/main.rs`                   | file                 | no                                   |
| `apps/sqeel/src/bin/keyring_store/mod.rs`                               | `apps/sqeel/src/keyring_store.rs`          | file                 | no; the repository uses `x.rs` style |
| `MAX_SCAN`                                                              | `STATEMENT_SCAN_MAX_BYTES`                 | constant             | no                                   |
| `HIGHLIGHT_WINDOW_MARGIN`                                               | `HIGHLIGHT_WINDOW_MARGIN_ROWS`             | constant             | no                                   |

The `&mut self` forms of `save_new_connection` and `delete_selected_connection`
free those names first. They are called by tests and by one branch of
`confirm_connection_switch` that the TUI never reaches, since it queues an armed
delete itself; the branch goes with them.

The `AGENTS.md` project line about `E2E_SETTLE_MS` goes with that rename.

Test names that name a topic and state no claim are renamed to sentences, such
as `default_state`, `create_database`, `duckdb_list_tables`,
`sqls_driver_and_dsn_mysql`, `anvil_cmd_install_sqls` and `relative_time_hours`.
Each rename slice judges every name in its crate.

## Rust idiom

- **Lints not adopted.** No `[workspace.lints]` and no `[lints]`
  (`git grep -nE '^\[(workspace\.)?lints' -- '*Cargo.toml'` prints nothing).
- **Untyped errors in libraries.** The public functions of all three libraries
  return `anyhow::Result` or `Result<_, String>`
  (`git grep -nF 'anyhow::Result' -- 'crates/*.rs' | wc -l` prints 71;
  `git grep -nE 'Result<[^;]*, String>' -- '*.rs' | wc -l` prints 13). They
  become error enums per crate that keep their `source`, as `ConnectError`
  already is. `anyhow` stays in the binary. `PendingSave` also loses the cause
  by wrapping a string in `io::Error::other`.
- **`lock().unwrap()` on the shared state.**
  `git grep -nF 'lock().unwrap()' -- '*.rs' | wc -l` prints 335, tests included.
  One helper on `AppState` takes the lock and recovers a poisoned one. The
  [backlog item](../backlog/unbounded-reads-and-panics.md) has the failure.
- **Flags and sentinels for one state.** The `show_*` flags of `AppState` become
  one modal enum. The `add_connection_*` fields and their cursors become an
  `Option<AddConnectionForm>` of `TextInput`s
  ([the caret copies](../backlog/duplicated-tilde-and-caret-code.md) go with
  it). The `hover_*` fields become an `Option<HoverPopup>`.
- **Signatures that say nothing.** `quit_prompt: Option<()>`;
  `handle_describe_cmd`'s `(Option<_>, bool)`, whose caller has an empty
  `if sent {}`; `handle_export_cmd`'s `Option` that is always `Some`; the `bool`
  in `run_all_statements`'s `hl` that is always `true`; the unused `_conn_slug`
  of `apply_exec_outcome`; the `Toast` tuple.
- **Same knowledge twice.** `tui_url_supports_tls` and `url_supports_tls`;
  `lsp_debug_dump` in `sqeel-tui` and in `lsp.rs`; the identifier collection in
  `rebuild_schema_cache` and in `run_loop`'s rebuild task; the anvil install in
  `run_loop` and `kick_off_install`; the block that takes `tab_content_pending`
  and calls `apply_tab_content`, repeated through `run_loop`.
- **A home-made conversion.** `TextInput::from_str` becomes `From<&str>`.
- **The default row limit, written three times:** `DEFAULT_ROW_LIMIT`,
  `default_row_limit` in `sqeel-config` and `config.toml`. One constant in
  `sqeel-config`, and a test that the file agrees.
- **`async` with nothing to await.** `LspClient::open_document`,
  `change_document` and `shutdown`; `shutdown` also does nothing and goes.
- **Allows.** `git grep -nF '#[allow(' -- '*.rs' | wc -l` prints 8. The three
  `too_many_arguments` (`draw`, `render_grid_lines`, `save_session`) take a
  struct; the two `type_complexity` take a named type; `Theme`'s `dead_code`
  goes; the two in the test harness get a reason.
- **`unreachable!`.** `git grep -nF 'unreachable!' -- '*.rs' | wc -l` prints 4,
  in `draw_results`, `schema_item_line` and `handle_export_cmd`: matches that
  can list their cases.
- **Magic numbers** become constants: the toast lifetime, the double-`Esc` and
  leader windows, the tab eviction age, the history capacity, the session write
  interval.
- **Paths as `String`.** `SQEEL_LSP_LOG` is read with `env::var`; use `var_os`.
- **Cleanup not in `Drop`.** `async_run` restores the terminal by hand, so a
  panic or an early `?` leaves it raw. A guard and a panic hook restore it: a
  guard alone loses the panic's message.
- **Public items without docs:** about 108 in `sqeel-core` and 2 in
  `sqeel-config` (`pub` items with no `///`, fields and variants not counted).
  `#![warn(missing_docs)]` keeps them documented once written.

No `unsafe` outside one test, no `static mut`, and no `test_` names were found.

## Slices, in build order

Each slice is one coder and one review. A move slice takes one source file, one
commit per new module, and changes no behaviour.

A **move** is proven by the old and new lines compared by script (only `mod`,
`use`, module docs, `impl` headers, visibility, braces, wraps and the references
the move makes wrong may differ), the script first shown to catch a planted
change; and by the same test names before and after, module paths left out. It
must not break a public path: moved items are re-exported from the old one.

**Fixes**

1. **[`Ctrl+N` and `Ctrl+P`](../backlog/ctrl-n-empties-buffer.md).** `Ctrl+N`
   with nothing to recall does nothing; recall keeps undo. Proof: a test that
   types, presses the key and reads the buffer, seen to fail first. Must not
   break history recall.
2. **[`:export` under `--sandbox`](../backlog/saved-file-bugs.md).** Its default
   path comes from `persistence::results_dir_for`. Proof: a sandbox run whose
   export lands in the sandbox's data directory, seen to fail first. Must not
   break an export to a named path.
3. **[Strings read as the dialect reads them](../backlog/query-bugs.md).** One
   string skipper that takes the `Dialect`, in a module of its own: `\'` escapes
   on MySQL and MariaDB, in `E'…'` on PostgreSQL and DuckDB, never on SQLite,
   and `$$…$$` is a string on PostgreSQL and DuckDB (`Generic`, which DuckDB
   maps to, reads both of those). Two commits, in this order, since the other
   way round the guard would misread what the syntax check lets through:
   - the skipper and the scanners, the guard included: `top_level_words`,
     `has_top_level_keyword`, `skip_balanced_parens`, `strip_sql_comments` and
     `split_top_level_semicolons`;
   - the parser side: `statement_ranges` and the syntax check parse a copy with
     each string's body blanked, at the same length, so ranges and positions
     still hold. The run-all path that reuses the highlighter's tree falls back
     to that copy for a buffer that holds an escape.

   `destructive_kind`, `apply_default_limit`, `strip_sql_comments`,
   `split_statements`, `statement_ranges`, `statement_at_byte` and
   `first_syntax_error` are public and gain a `Dialect`: `**Breaking:**`
   entries. Proof: a test per dialect and caller, seen to fail first, one of
   them that `DELETE FROM t WHERE n = 'O\'Brien'` comes back whole on MySQL.
   Must not change a statement with no backslash and no `$$`.

**Safety net**

4. **[The three weak terminal tests](../backlog/pty-tests-prove-too-little.md).**
   They are the net under the `run_loop` cuts. Proof: each fails when its result
   does not appear.

**Moves.** The big files' inline `mod tests` move to `<module>/tests.rs` first,
in a commit of their own. A move takes its file as it then is, so a small fix
may land before any of them.

5. **`state.rs`.** `AppState` stays; each child takes its own `impl` block:
   `grid` (`QueryResult`, cell text, widths, find, cursor arithmetic),
   `results`, `hover`, `completions`, `schema_tree` (cache, cursor, loads, DDL
   refresh), `connections` (switcher, activate, retry), `connection_form` (with
   the `.pgpass` picker and the URL checks), `tabs`, `history`, `run`
   (`CancelControl`, `QueryRequest`, sending). Put `refresh_schema`'s doc
   comment back on it: it sits on `bind_active_tab_connection`.
6. **`sqeel-tui`'s `lib.rs`.** `text_input`, `schema_search`, `lsp_session` (the
   `sqls` and anvil items), `highlight_pass`, `tabs`, `terminal` (`run`,
   `async_run`), and `event_loop` (`run_loop`, moved whole). `run` is
   re-exported.
7. **`syntax.rs`.** `text_pos`; `tab_lsp_uri` to `lsp_session`; `expand_tilde`
   to `ex`.
8. **`render.rs`.** The modules in the survey. `toast.rs` takes the toast items,
   `text_pos` the text helpers, `ex` takes `CursorOptsResult`. `draw` stays.
9. **`exec.rs`.** `tmux_navigate` to `tmux.rs`.
10. **`db.rs`.** `error` (`ConnectError`), `auto_limit` (the leading verb and
    the auto `LIMIT`, with `limit_tests`), `decode`, `catalog` (the `list_*`
    queries). Must not break the `duckdb` arms, with the feature or without it.
11. **`highlight.rs`.** `statements`, `dialect.rs`, `highlight/grammar`.
12. **`sqeel.rs`.** Move it to `src/main.rs` first, with `art.txt` and
    `keyring_store.rs`, then the modules in the survey. Must not break the
    binary name, `--man`, `--completions` or the packaging rehearsal.
13. **`lsp.rs`.** `lsp/sqls_config`.
14. **`sqeel-config`'s `lib.rs`.** `connections`, `private_file`, `mock_keyring`
    (all `cfg(test)`).
15. **`password.rs`.** `keyring` and `url_password`.
16. **`sqeel-core`'s `config.rs`.** `session.rs`; `config` keeps re-exports.
17. **`theme.rs`.** `theme/parse.rs`; the bundled themes stay with `theme`.
18. **`schema.rs`.** `schema/rows.rs`.

**The hjkl 0.48.0 upgrade lands here**, as its
[own change](../backlog/hjkl-and-vt100-majors.md) and not a slice.

**Cuts.** One function per commit. Each is proven by putting the pieces back and
comparing with the old function, and by the tests.

19. **`run_loop`'s state into a struct.** A refactor, not a move, so it comes
    before any cut.
20. **`run_loop`'s tick:** draining the channels, tab loading and content, the
    highlight pass.
21. **`run_loop`'s LSP steps:** document sync and completion, events, the `sqls`
    stop and restart, the anvil poll. Adds the
    [missing `sqls` handover test](../backlog/connect-path-test-gaps.md).
22. **`run_loop`'s mouse events**, to `mouse.rs`.
23. **`run_loop`'s modal keys:** prompts, confirmations, popups, pickers, the
    connection form and switcher.
24. **`run_loop`'s typed keys:** leader chord, command line, the searches.
25. **`run_loop`'s normal mode:** a handler per pane.
26. **`draw`, `draw_results`, `extract_results_left_click`, `draw_editor`.**
27. **The other long render functions**, and `apply_cursor_opts`.
28. **The binary:** `main`, `spawn_executor`, `schema_loader_task`. The session
    watcher's loose variables become one snapshot struct.
29. **The core functions** left in the table.

**Renames.** One commit per name; each public one adds its `**Breaking:**` entry
under `Changed` or `Removed`, in the root changelog and the crate's. Proven by
the tests and `git grep` for the old name.

30. The environment variables, and `AGENTS.md`'s line.
31. The module paths, the two `_unlocked` methods and the constants.
32. The test names, one commit per file. Proof: the same number of tests.

**Idiom.** Each is proven by the tests and, for a behaviour change, a test seen
to fail first.

33. The shared lints, `lints.workspace = true` in all four members, and what
    they find. Then the allows and `unreachable!`s.
34. The lock helper.
35. `AddConnectionForm`, with `TextInput` moved into `sqeel-core`.
36. `HoverPopup` and the modal enum.
37. The signatures, the doubled knowledge, the `async` methods, the constants
    and the `var_os` read.
38. The terminal guard and panic hook, if the hjkl upgrade did not already bring
    them.
39. Typed errors in `sqeel-config`, with its public docs.
40. Typed errors in `sqeel-core`, with its public docs.
41. Typed errors in `sqeel-tui`.

## What breaks silently here

- **`src/bin/`.** Cargo makes a new `.rs` file there a binary of its own, so the
  binary's modules cannot sit beside `sqeel.rs`.
- **`include_str!`** resolves from its file: `art.txt` (twice, once in a test),
  `splash_art.txt`, the two themes and `config.toml`.
- **`cfg` attributes.** The `duckdb` arms, the `unix` arms of `write_private`,
  `pgpass` and `lsp`, and the many single `#[cfg(test)]` items of the mock
  keyring can be left on the wrong item. No CI job builds without `duckdb`.
- **The help overlay** (`draw_help`) and the `README.md` key table are written
  by hand. A key moved or dropped by a cut does not change them.
- **The terminal tests are Unix only**, so no test runs `run_loop` on Windows.
- **Comments and docs that name files:** `theme.rs`'s "call sites in `lib.rs`",
  `docs/declined.md` (`db.rs`, `schema.rs`, `highlight.rs`), and the items in
  `docs/backlog/`. Each move fixes the ones it makes wrong.
- **CI's test filters** go by package and by the `e2e` binary name
  (`.config/nextest.toml`), so module paths may change freely.

## Checks

Each slice runs the commands in AGENTS.md's project section. A move or a cut in
`db.rs` or `highlight.rs` also runs
`cargo check -p sqeel-core --no-default-features`, which CI does not. Only CI
proves the Windows and macOS legs and the release packaging.

## Order against other plans and branches

- There is no other plan and no parked branch.
- **[hjkl 0.48.0](../backlog/hjkl-and-vt100-majors.md)** goes after slice 18 and
  before slice 19. It replaces crossterm with ttyr, so it rewrites every key and
  mouse arm: after the moves it lands in small files, and before the cuts their
  signatures are written once. The nine open hjkl pull requests (#141 to #149)
  close in favour of it. vt100 0.18.1 is a test dependency: any time.
- **Dependabot's patch branch** changes only `Cargo.lock`: any time.
- **Other bugs in the backlog** wait for their file's move, then are fixed in
  the new file. The quoted-string bugs refuse or rewrite ordinary statements, so
  they are slice 3.
- **Releases.** The renames and idiom slices that break an API go out together,
  as one minor release. Slice 3 changes public signatures, so the release that
  carries it is a minor one too.

## Left alone

- `persistence.rs`, `tls.rs`, `completion_ctx.rs`, `ddl.rs`, `safety.rs`,
  `pgpass.rs`, `ex.rs`, `picker.rs`, `host.rs`, `splash.rs`,
  `completion_thread.rs` and `state/{connection_store,sqls,target}.rs`: one
  responsibility each.
- The rest of the SQL scanners ([declined](../declined.md)): only their string
  skipping becomes one, in slice 3. `ddl.rs` and `completion_ctx.rs` keep their
  own, as nothing they decide runs.
- The blocking `event::poll` and `event::read` in the `async` `run_loop`: it
  runs on the thread that called `block_on`, not on a worker, so it starves no
  task.
- `get_secret` and its like: trait names fixed by `keyring-core`.

## Decisions for the owner

1. **Start the refactor?** Slices 1 to 4 are worth doing alone if not.
2. **When to take hjkl 0.48.0?** (a) After the moves, before the cuts. (b)
   Before slice 5: one upgrade diff in today's large files. (c) After slice 41:
   the cuts are rewritten by it, and the terminal guard (slice 38) goes before
   slice 19 instead of waiting. Recommended: (a). Either way `sqeel-tui` must
   take `ttyr` as a new direct dependency, since hjkl's key types are its.
3. **Typed errors with what?** (a) `thiserror`, a new direct dependency that is
   already in the lockfile through hjkl. (b) Hand-written `impl`s, as
   `ConnectError` has. Recommended: (a), for the number of variants.
4. **`--debug` does nothing.** (a) Remove the flag: a script passing it then
   fails with a usage error. (b) Build the panel its help describes.
   Recommended: (a).
5. **`keybindings` accepts any string.** The editor is vim whatever it says; the
   one difference is that with another value, such as `"emacs"`, `Esc` on the
   completion popup only closes it and stays in insert mode (`keybinding_mode`
   in `run_loop`). (a) Refuse any value but `"vim"`, naming the key: a config
   with `"emacs"` then stops starting, and that branch goes. (b) Remove the key
   and the branch: every config that sets it, `"vim"` included, stops starting.
   (c) Leave it. Recommended: (a).
6. **The old `[ui]` theme format.** (a) Drop it: an old `theme.toml` gets an
   error toast and the bundled theme; word the error to name the format. (b)
   Keep it. Recommended: (a), before 1.0.
