# Run sqeel against real servers, `sqls` and a keyring

2026-08-06

No test uses a MySQL or Postgres server that accepts a login, the `sqls` binary
or an OS keyring: CI starts no server, the keyring tests use the mock store, and
`keyring_store` is only compiled. So these are assumptions:

- The position encoding `sqls` uses, and that it publishes diagnostics on every
  `didChange`.
- That `sqls` reads the MySQL DSN sqeel builds for it: the split rule was
  checked in the source of go-sql-driver 1.7.1 (`sqls` 0.2.45) and 1.10.0
  (`sqls` 0.2.48).
- That each platform's keyring stores, returns and deletes a password.
