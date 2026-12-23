# Small bugs in yanks, completion and diagnostic underlines

2026-08-06

Each was read in the code, not reproduced.

- A key that queues several clipboard writes (a macro with more than one yank)
  keeps only the newest: `run_loop` calls `take_clipboard_writes().pop()`.
- An LSP diagnostic on a row outside the highlight window draws a one-cell
  underline, which goes away on the next scroll (`apply_window_spans` and
  `utf16_col_to_byte` in `crates/sqeel-tui/src/syntax.rs`).
- An apostrophe in a `--` comment breaks completion for what follows:
  `statement_start` and `tokenize_words` in `completion_ctx.rs` track quotes and
  not comments, so `-- don't` then `SELECT * FROM ` offers no table context.
