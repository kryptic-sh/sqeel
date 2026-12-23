# Stop `Ctrl+N` and `Ctrl+P` losing the editor's text

2026-08-10

- `Ctrl+N` with no history recall under way empties the editor: `history_next`
  returns `None`, and `run_loop` answers that with `set_content("")`. The arm
  checks only that the editor has focus, so it fires in insert mode too, where
  `Ctrl+N` is vim's completion key. It should do nothing.
- Both keys replace the buffer with `set_content`, which clears undo, so the
  text cannot be brought back. `set_content_undoable` (hjkl-engine) keeps it.

Nothing autosaves a buffer, so only what was last saved survives. Read in the
code, not reproduced. What recall restores at the end of history is a separate
question: [history-recall.md](history-recall.md).
