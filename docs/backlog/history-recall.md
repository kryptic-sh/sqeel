# Decide what query history restores and records

2026-08-10

- `Ctrl+P` replaces the buffer with the recalled query, and `Ctrl+N` past the
  newest entry empties it (`run_loop` in `crates/sqeel-tui/src/lib.rs`), so
  unsaved text is replaced. Vim restores the line being typed at the end of
  history. That both clear undo is [its own item](ctrl-n-empties-buffer.md).
- A statement the database rejects is not recorded, nor is a cancelled one
  (`apply_exec_outcome`, the error and `None` arms), but one that could not be
  sent is (`dispatch_pending_run`, a single statement only).

Options: restore the buffer as it was before the first `Ctrl+P`, or keep today's
recall; record every statement the user ran, or only those that succeeded.

Recommendation: restore the buffer, since losing typed text is the costlier
surprise, and record failed and cancelled statements too, since those are the
ones to recall and correct. This is a recommendation, not an answer.
