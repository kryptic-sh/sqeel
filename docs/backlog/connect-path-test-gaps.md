# Test the `sqls` handover and a racing connection edit

2026-12-23

- No test observes `run_loop` acting on `pending_sqls_stop` and
  `pending_sqls_config`: stopping `sqls`, discarding a restart in flight and
  deleting the config files.
- No test covers an edit between the check that a dialled connection is still
  wanted and its registration (`connect_and_spawn` in
  `apps/sqeel/src/bin/sqeel.rs`). Both happen under one lock, which a test
  cannot get between as the code stands.
