# Make three terminal tests prove what they claim

2026-12-22

In `apps/sqeel/tests/pty_harness/smoke.rs`, each needs a string that only the
result under test puts on screen, such as the `Results (N rows)` title of a
single result tab.

- `null_cells_render_as_null_sentinel` waits for `nothing` and checks for
  `NULL`. Both are in the SQL it typed, so it passes with no grid drawn.
- `run_statement_under_cursor_via_search` waits for `bob@example.com`, which the
  seed run already shows, so it passes if the second run never starts.
- `destructive_guard_covers_run_all_batch` ends by counting the remaining rows
  but never checks that the count is 0. Its `DELETE OK` check is the only sign
  that the `DELETE` ran.
