# Drop keys typed while sqeel waits for the keyring at startup

2026-12-23

`run_loop` drops the keys typed while sqeel waits for the keyring only for a
save, a delete and `:migrate-secrets`. Keys typed during the wait at startup
reach the `DATABASE_URL` y/N prompt (`prompt_yes_no`), the splash or the editor,
as `README.md` says. Read from the code, not reproduced.
