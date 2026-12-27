# Changelog

All notable changes to this project will be documented in this file. The format
is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). This
project adheres to [Semantic Versioning](https://semver.org/) once it reaches
0.1.0; the 0.0.x series is a churn phase where breaking changes may land on
patch bumps.

## [Unreleased]

## [0.9.1] - 2026-12-28

### Security

- `zbus` is updated to 6.9.0: on Linux, another local program could cut sqeel
  off from the keyring until it was restarted, with a D-Bus message holding a
  header field that zbus didn't know. A password saved meanwhile went into the
  connection file as plain text, which sqeel says when it happens. It stays
  there after upgrading: run `:migrate-secrets` to move it to the keyring
  (RUSTSEC-2026-0724).

## [0.9.0] - 2026-12-23

**After upgrading** (details under Fixed, Changed and Security below):

- MySQL/Postgres connections saved without touching Verify or certificates:
  choose Full.
- Type again any password you entered in the form's Password field.
- Run `:migrate-secrets` if a connection's URL holds a password.
- Check connections and `-e` scripts that may now be refused.
- Used `sqls` with MySQL on an untrusted network? Change that password.
- Used a password in `--url`/`DATABASE_URL`? Delete its results directory.
- Change that password too if others can read your home directory or its
  backups.

### Changed

- **Breaking for library users:** `sqeel-config`'s `save_connection` returns a
  `PasswordStorage` saying where the password went, and fails for a password on
  a URL with no place for one; `load_connections` also returns warnings for the
  user; `delete_connection` returns a warning when the keyring entry stays;
  `delete_keyring_entry` returns a `Result`. `sqeel-core` re-exports all four.
- **Breaking for library users:** `sqeel-core`'s `lsp::write_sqls_config` takes
  the connection's `[tls]` table, `AppState::add_connection_verify_mode` is an
  `Option<TlsVerifyMode>`, `AppState::pending_reconnect` holds a
  `ConnectTarget`, `schema_connect_url` is now `schema_connect_target`, and
  `state::ConnHandles` has new `conn` and `tls_of` fields.
- The form's Verify field has a third choice, Default, where a new connection
  starts. Without certificate paths it saves no TLS settings and leaves TLS to
  the URL; with them it saves Full. `Left` steps the field backwards.
- `--url` and `DATABASE_URL` take a saved connection's `[tls]` table also when
  the URL is written another way (another scheme name, the default port spelled
  out, other parameters), so a script using `-e` may now be refused.
- Deleting a connection, or saving it with another name, URL, password or TLS
  settings, closes its open connection, and stops `sqls` if it was the one in
  use: select it again. This also closes a `--url` or `DATABASE_URL` session
  that took that connection's TLS settings. Before, the old one stayed in use
  until sqeel was restarted.
- Editing a connection shows its password in the masked Password field, not in
  the URL. Emptying the field removes the password it showed. One sqeel could
  not read (a locked keyring at startup) is not shown: saving under the same
  name keeps it and warns that it still applies, and from the next start it is
  sent to the URL you saved.
- A message line above the status bar shows connection progress, the delete
  confirmation and where a password was saved, until the next key press. The TUI
  never showed them before.

### Fixed

- **Passwords are saved in the OS keyring** (Keychain, Credential Manager, or
  Secret Service on Linux), which no earlier release did. Where the keyring does
  not take one, it is kept as plain text in the connection file and sqeel says
  so; it is never dropped, and leaves a URL only after it was read back from the
  keyring. `:migrate-secrets` works.
  - If you typed a password in the Password field with an earlier release, it
    was not saved: edit the connection (`e` in the switcher) and type it again.
    The same applies if moving it there from the URL lost it.
  - If a password is in a connection's URL, run `:migrate-secrets` to move it to
    the keyring.
  - sqeel now asks the keyring at startup for each saved connection whose URL
    names a user and holds no password, so a locked keyring may ask you to
    unlock it. `-e` asks only for the connection `-c` names, and never with
    `--url`. `--sandbox` never touches the keyring.
  - sqeel says when it is waiting for the keyring, gives up on one that does not
    answer within 30 seconds, and reports one it cannot use. The TUI drops keys
    typed while a save, a delete or `:migrate-secrets` waits.
  - Deleting or renaming a connection takes its keyring password with it, and
    says when the keyring cannot be reached. A new or renamed connection without
    a password drops any left in the keyring under its name.
- The form refuses a name another connection has, in any case, instead of
  overwriting that connection. It also refuses a rename that changes only the
  case of a name, which on macOS and Windows deleted the connection.
- Of two connections with one URL, the one you select is the one connected to
  and named, not the first of them.
- A retry (`r`) reads the connection as it is now, and says so when it is gone.
- Switching to a connection `sqls` cannot serve, such as DuckDB, stops it
  instead of leaving it on the previous one.
- `sqls` dials a MySQL `socket` URL parameter as sqeel does, not the host.
- A `ca_cert`, `client_cert` or `client_key` file that cannot be read is named,
  not reported as "Host not found".
- `sqls` gets a MySQL user and password decoded, so ones with special characters
  work, and a raw `@` in a password no longer puts part of it into the host name
  `sqls` looks up.
- On Windows, every key press was handled a second time on release: typed text
  came out doubled, and one `d` deleted a connection.
- A connection file that cannot be read is reported and no longer hides the
  others.
- Connection, session, result, SQL buffer and export files are replaced as a
  whole, so a failed write no longer leaves them empty or cut short.

### Security

- **The TUI ignored a connection's TLS settings, and `Verify: Full` without
  certificate paths verified nothing**, with `-e` too (0.8.0 and earlier). In
  the TUI, Postgres and MySQL connections were encrypted only if the server
  offered TLS, and no certificate was checked unless the URL asked for it, so a
  server posing as yours could read the password and the data. The TUI now
  applies the `[tls]` table as `-e` does, and Full checks the certificate chain
  and the host name.
  - **Every MySQL and Postgres connection saved from the form without choosing
    Skip or giving a certificate path is still not verified**, unless its URL
    asks for it. That includes those where you never touched Verify: Full was
    the default, and it saved no `[tls]` table. Edit each one (`e` in the
    switcher): Verify shows Default. Choose Full and save.
  - **A connection that worked may now be refused:** one with a `[tls]` table
    that does not say `skip`, where the server has a self-signed certificate or
    one from a private CA that `ca_cert` does not name (also a CA the operating
    system trusts, as its store is not read), a certificate that does not name
    the URL's host, or no TLS at all. A `skip` table for a server without TLS
    connected in plain text in the TUI, and is now refused too. So is a table
    naming a certificate or key file sqeel has to read and cannot, which the TUI
    ignored before: `~` is not expanded, so `~/ca.pem` fails; write the full
    path. The error says so. Set `ca_cert` to the CA that signed the certificate
    and use a host name the certificate names, or, if you accept an unchecked
    server, set `verify_mode = "skip"` and take any verify mode out of the URL
    and `PGSSLMODE`. For a server without TLS, remove the `[tls]` table, and any
    `sslmode` or `ssl-mode` in the URL or `PGSSLMODE` that requires TLS.
  - `verify_mode = "skip"` no longer weakens a `verify-ca`, `verify-full`,
    `VERIFY_CA` or `VERIFY_IDENTITY` in the URL, or in `PGSSLMODE`. With `-e`,
    such a connection may now be refused, and `skip` does not help: take the
    verify mode out.
- **The `sqls` language server got no TLS settings, and connected to MySQL
  unencrypted whatever the URL said** (0.8.0 and earlier), so others on the
  network could read that traffic, and one able to alter it could get the
  password. It now gets the connection's mode and, for Postgres, its certificate
  files. For MySQL it cannot check against a CA file: `sqls` is then stopped
  rather than given the connection, and sqeel says so. If `sqls` was installed
  and the network to a MySQL server is not trusted, change the password.
- A connection opened with `--url` or `$DATABASE_URL` was named after the URL,
  **password included**, in the status bar, `session.toml` and the name of its
  results directory. The password is now masked. sqeel masks it in
  `session.toml` as it reads it; **delete the old directory yourself**: look in
  `~/.local/share/sqeel/results/` for a name holding the password, where special
  characters appear as `_`. If others can read your home directory or its
  backups, change a password that was in that name or in `session.toml`.
- Passwords are masked in more places: `Debug` output of `ConnectionConfig` and
  `PgpassEntry`, a `password` URL parameter, a password the URL spells with raw
  spaces, the "unsupported URL scheme" error, and the error for a broken
  connection file, which quoted the line holding the URL.
- Each restart of `sqls` left the previous process running, holding its
  connection and password, until sqeel was closed (0.8.0 and earlier). The files
  given to it are also deleted when sqeel quits before `sqls` took them.

## [0.8.0] - 2026-12-23

### Changed

- **Breaking: `duckdb:` connections run DuckDB 2.0.1** (0.7.1 ran 1.5.5).
  - A database file sqeel creates now uses DuckDB 2.0's storage format, which
    sqeel 0.7.1 and DuckDB 1.x cannot open. Existing files keep their format. If
    an older reader must open a new file, create it with
    `ATTACH 'shared.duckdb' AS compat (STORAGE_VERSION 'v1.5.5');`, putting the
    reader's own DuckDB version there (sqeel 0.7.1 ran `v1.5.5`), and write to
    it through `compat`.
  - Some SQL behaves differently: `~` and `!~` match part of a string
    (`'abc' ~ 'b'` is `true`), `x -> x + 1` lambdas are off (write
    `lambda x : x + 1`), integer `//` and `%` by zero are errors, any error
    inside `BEGIN` aborts the transaction until `ROLLBACK`, an untyped `NULL`
    column is no longer `INTEGER`, and `X'…'` is a `BLOB`. DuckDB's
    [migration guide](https://duckdb.org/docs/2.0/operations_manual/migration.html)
    has the full list.
  - Building sqeel from source needs a C++17 compiler.
- **Breaking: a Postgres URL's `hostaddr` parameter and `PGHOSTADDR` now only
  choose the address to connect to**, and the URL's host stays the name that TLS
  `verify-full` checks. Two setups now reach a different server: an exported
  `PGHOSTADDR` wins over the host in the URL (unset it to use the URL's host),
  and a URL that names its server only through `hostaddr` connects to the local
  Unix socket when there is one (put the address in the URL's host instead, as
  in `postgres://user@10.0.0.5/db`).
- **Breaking: `--completions` and `--man` refuse any other argument**, each
  other included, where they silently ignored it. Both are now listed in
  `sqeel --help` and the man page.
- **Breaking for library users:** `sqeel-config` (was 0.4.0), `sqeel-core` and
  `sqeel-tui` (both 0.6.0) are now 0.8.0, the same version as `sqeel`. Their
  public signatures, re-exports and trait impls use `hjkl-*` 0.43.4 (was 0.41.0)
  and `tree-sitter` 0.27 (was 0.26), so move the `sqeel-*` crates together with
  your own `hjkl-*` pins and `tree-sitter`.
- The query editor moves to hjkl 0.43.4, which brings vim-compatibility fixes to
  operators, motions, text objects and folds, and:
  - on Linux desktops, the clipboard thread no longer wakes the CPU about 20
    times a second;
  - on Windows, copy and paste survive another program holding the clipboard for
    a moment, and a failed copy no longer empties it;
  - on Windows, SQL syntax highlighting works, with git and the Visual Studio
    Build Tools (C++ workload) installed to build the grammar.
- The `sqeel` package description is now "Vim-modal SQL client for the terminal
  with LSP-aware editing" on every channel, `sqeel --help` included, and the
  packages and crates give <https://www.kryptic.sh/projects/sqeel/> as the
  homepage, in place of <https://sqeel.kryptic.sh/>.
- A prerelease tag (`v1.2.3-rc1`) publishes no AUR, Homebrew or Scoop package
  and builds no Alpine `.apk`.
- The GitHub release notes are this changelog's section for the version, in
  place of GitHub's generated notes.
- The AUR package's maintainer, and the copyright holder of the 0BSD license on
  its package sources, is now `mxaddict <mxaddict@kryptic.sh>`; sqeel itself is
  still MIT.
- The Scoop package tells you how to enable PowerShell completions.
- The `sqeel` crate declares Rust 1.95 as its minimum version, as the library
  crates already did.

### Removed

- **Breaking: Intel macOS (`x86_64-apple-darwin`) support.** From this release,
  macOS builds are Apple Silicon only: there is no Intel archive, and the
  Homebrew formula (`brew install kryptic-sh/tap/sqeel`) refuses Intel Macs. The
  Intel archive of 0.7.1 stays on its release page, and
  `cargo install sqeel --locked` builds from source, which CI does not test on
  Intel.

### Fixed

- A Postgres URL without a user name connects as your OS user, not as
  `anonymous`.
- Postgres `infinity`, `-infinity` and dates or timestamps too large to decode
  show `?` instead of making the query panic, and a `24:00:00` time shows `?`
  instead of `00:00:00`.
- A Postgres query run again after its table changed no longer fails with
  "cached plan must not change result type" (outside a transaction).
- MySQL 9 `VECTOR` columns no longer fail the query; they show their raw bytes.
- MySQL logins that switch authentication method now work with
  `caching_sha2_password` full authentication and with an empty password.
- IPv6 addresses work as the host in MySQL and Postgres URLs
  (`postgres://user@[::1]:5432/db`).
- On SQLite, `BEGIN`, `COMMIT` and other read-only statements report 0 rows
  affected, not the previous write's count.
- **A possible heap corruption in tree-sitter is gone.** `hjkl-bonsai` 0.41
  switched tree-sitter's C allocator to mimalloc when the first highlighter was
  built, so an object sqeel had already allocated could be freed by the wrong
  allocator.
- The man page shows the package description under DESCRIPTION, in place of the
  ASCII banner, which `man` reflowed into garble.
- The `sqeel` crate on crates.io ships the MIT license text.
- The Homebrew formula loads on Homebrew 7, which refused the whole tap because
  of it (the tap itself was already corrected on 2026-10-20).

### Security

- SQLite 3.51.3 → 3.54.1 for RUSTSEC-2026-0459: opening a crafted database file
  with its `-wal` file could return uninitialized memory in query results.
- A MySQL URL's `charset`, `collation` or `timezone` value could inject SQL into
  the statement sent on connect; `sqlx` 0.9.1 quotes them.
- A hostile MySQL server could make sqeel panic, or exhaust its memory, with
  malformed packets (`sqlx` 0.9.1).
- `serde_json` 1.0.157 for RUSTSEC-2026-0650: a crafted value in a MySQL `JSON`
  or Postgres `json`/`jsonb` column could overflow the stack and abort sqeel.
- `rustls-webpki` 0.103.17 and `webpki-roots` 1.0.12 for RUSTSEC-2026-0382 and
  RUSTSEC-2026-0381: verified database TLS connections no longer trust the
  distrusted emSign intermediates.

### Known limitations

- **sqeel does not save passwords in the OS keyring**, on any platform, in this
  release or any since 0.4.17, although the connection form said it does.
  - A password typed in the form's Password field is not saved or used, so a
    server that needs it refuses the login. Moving a password there from the URL
    loses it.
  - A password in the URL is saved in plain text in
    `~/.config/sqeel/conns/<name>.toml`, readable only by you on Linux and macOS
    and with the folder's permissions on Windows.
  - `:migrate-secrets` reports a failure and changes nothing.
  - For Postgres, keep the password in `~/.pgpass`
    (`%APPDATA%\postgresql\pgpass.conf` on Windows) and leave it out of the URL;
    on Linux the file must be `chmod 600`, or it is ignored. Otherwise put it in
    the URL, or pass the URL in `DATABASE_URL`.
- **The TUI ignores a saved connection's TLS settings**: `Verify` and the CA and
  client certificates apply only to `-e` runs. In the TUI, Postgres and MySQL
  connections are encrypted when the server offers TLS, are unencrypted when it
  does not, and do not verify the server's certificate.
  - To verify it, put `sslmode=verify-full` (Postgres) or
    `ssl-mode=VERIFY_IDENTITY` (MySQL) in the URL. For a private CA, add
    `sslrootcert` or `ssl-ca`. A CA alone, or with `require` / `REQUIRED`,
    verifies nothing. Client certificates are `sslcert` with `sslkey`, or
    `ssl-cert` with `ssl-key`. For Postgres, `PGSSLMODE` works too, when the URL
    has no `sslmode`.
  - The `sqls` language server, when installed, opens its own connection and
    gets no `[tls]` settings. For Postgres it gets the URL with its parameters.
    **For MySQL it gets none of them and connects unencrypted**, whatever the
    URL says; to prevent that, do not install `sqls`, or set `lsp_binary` to a
    program that does not exist.
  - In the form, `Full` with no certificate paths saves no TLS settings, so `-e`
    does not verify the certificate then either, unless the URL or `PGSSLMODE`
    asks for it.

## [0.7.1] - 2026-09-21

### Added

- Windows installs through Scoop: `scoop install kryptic-sh/sqeel` after
  `scoop bucket add kryptic-sh https://github.com/kryptic-sh/scoop-bucket`. A
  release now also publishes `pkg/scoop/sqeel.json.in`, rendered with the
  Windows zip's checksum, to that bucket (the new `scoop-bucket` CI job).

### Fixed

- Security: `rustls` 0.23.43 → 0.23.45 for RUSTSEC-2026-0285 (TLS 1.3 handshake
  messages accepted across encryption-level boundaries), reached through `sqlx`
  database connections and `reqwest` in `hjkl-anvil`. `chacha20` 0.10.1, which
  was yanked, moves to 0.10.2.

## [0.7.0] - 2026-08-12

### Changed

- `sqeel-core` `Highlighter::highlight_shared` takes `&str` instead of
  `&Arc<String>` (no full-source clone), and `block_ranges()` returns
  `&[(usize, usize)]` instead of a cloned `Vec` — allocation-only, no behaviour
  change, but breaking for external callers of those two methods.

### Fixed

- Headless `-e` table and CSV **header rows** now pass through the same
  control-character sanitizer as cell values — a column name carrying a raw ESC
  byte (server-controlled alias or hostile view definition) no longer reaches
  stdout.
- `:export csv|json <path>` and `:w <path>` write owner-only (0600) output,
  matching the result JSON files beside them, instead of the default 0644.
- Query history records the connection the query **ran on**, not the one active
  when it finished — a query that completes after a connection switch stays in
  the right connection's Ctrl-P/N recall instead of vanishing.
- LSP diagnostic underlines no longer shift left on multi-byte lines: the
  server's UTF-16 columns are converted to byte offsets before painting.
- A second run is refused while a query is in flight (toast; Ctrl-C cancels)
  instead of two overlapping runs aliasing result-tab index 0 and the last
  finisher overwriting the newer run's result.
- The Alpine `.apk` package builds again — the man page is gzipped before
  install (abuild rejects uncompressed man pages).
- `cargo publish` ships all four crates (`sqeel-config`, `sqeel-core`,
  `sqeel-tui`, `sqeel`) in dependency order from this monorepo. The three
  library crates were absorbed from their own repos but never re-published, so
  the umbrella's version pins resolved stale 0.33-era builds from crates.io that
  no longer compile. They now publish at 0.4.0 / 0.6.0 / 0.6.0 with the `hjkl-*`
  stack pinned `=0.41.0` (hjkl 0.41.1 dropped the API surface these crates use).
- Result reload refuses anything but a plain filename — a session file naming a
  saved result with `..`, an absolute path or a directory component is rejected
  instead of reading outside the connection's results dir.

## [0.6.1] - 2026-08-06

### Changed

- Updated the complete `hjkl-*` dependency stack from 0.33.5 to 0.41.0, `sqlx`
  from 0.8.6 to 0.9.0, and `pulldown-cmark` from 0.11 to 0.13.4. The editor port
  (`Editor` now wraps `hjkl_buffer::View`, the vim discipline is installed
  explicitly, dynamic queries go through `sqlx::AssertSqlSafe`) is behaviour-
  preserving.
- Non-vim `keybindings` config values (`emacs`, `vscode`) now behave as `vim`:
  hjkl 0.41 dropped its non-vim editing disciplines.

### Fixed

- Multi-byte characters no longer panic the editor: the completion prefix,
  `word_prefix_at`, and `is_show_create` sliced on char-indexed columns instead
  of byte boundaries.
- Hover popups no longer panic when the terminal is narrower than the popup's
  minimum width.
- Dirty (unsaved) tabs are no longer evicted from memory after 5 minutes of
  inactivity — switching back used to cold-load from disk and silently drop the
  unsaved edits.
- Renaming a connection no longer deletes the original file and keyring entry
  before the new name is validated; a failed rename previously destroyed the
  connection.
- Passwords are percent-decoded before keyring storage — an inline password
  needing URL-encoding (e.g. `p@ss`) previously round-tripped double-encoded and
  failed authentication.
- `WITH … DELETE/UPDATE/INSERT` statements are no longer treated as
  row-producing: the auto-LIMIT rewrite no longer appends `LIMIT n` to
  CTE-fronted DML, and the destructive-confirmation guard now sees DELETE/UPDATE
  behind a `WITH` block.
- The Postgres schema sidebar now queries the session's `search_path` instead of
  binding the database name as the schema, so tables/columns/indexes/FKs are
  listed for databases whose tables live in a differently-named schema.
- LSP signature-help label offsets are converted from UTF-16 code units before
  slicing; a multi-byte character in the label no longer panics the LSP bridge
  thread.
- LSP completion/hover/signature-help/definition positions are sent as UTF-16
  code units instead of char indices.

### Security

- The `sqls` LSP config (which carries the DB password) is created with `O_EXCL`
  and 0600 permissions under a unique name, and deleted when the server is
  replaced or on quit — a pre-planted symlink in `/tmp` can no longer capture
  it.
- Connection, session, result, and scratch-query files are written owner-only
  (0600) instead of world-readable 0644.
- Headless `-e` output sanitizes control characters (rendered as Control
  Pictures), so a DB cell containing a raw terminal escape sequence (e.g. an OSC
  52 clipboard write) can't inject into the terminal.
- DB passwords are masked in the "Connecting to…" status and the connection
  switcher.

## [0.6.0] - 2026-07-13

### Added

- Per-connection query history keeps recent SQL isolated by connection while
  preserving the existing history picker workflow.
- Shell completion generation now supports Bash, Zsh, Fish, Elvish, PowerShell,
  and Nushell; release packages install the generated completions and man page.
- Result cells preserve SQL `NULL` separately from text values and render nulls
  distinctly in table, JSON, CSV, and TUI output.
- Configurable automatic query limits cap large result sets and indicate when
  output was truncated.

### Changed

- Updated the complete `hjkl-*` dependency stack from 0.33.3 to 0.33.5.
- Removed the bundled marketing site; project information now lives at
  https://www.kryptic.sh/sqeel/.
- Simplified popup, clipboard, result, and editor internals without changing
  their public behavior.

### Fixed

- Updated `crossbeam-epoch` to 0.9.20 to resolve RUSTSEC-2026-0204.

## [0.5.0] - 2026-07-02

### Added

- **Per-tab connections.** Each editor tab can bind to a named connection
  (`<leader>c` now binds the active tab); queries run on the tab's connection
  and switching tabs activates it. Live connections are pooled in a registry —
  switching between bound tabs swaps executor channels without reconnecting, and
  in-flight queries on other connections run to completion. Bindings persist
  across restarts via `TabCursor.connection` in `session.toml`. The schema
  sidebar snapshots per connection: switching back restores the tree (nodes,
  cursor, TTL timestamps) instantly instead of refetching; stale subtrees still
  refresh on schedule.
- **Headless mode** — `sqeel -e "SQL" [--format table|csv|json]` runs statements
  without the TUI and prints results to stdout. `-e` is repeatable with
  `;`-splitting; connection from `--url` / `--connection` / `$DATABASE_URL` (no
  prompt); non-query summaries and errors go to stderr; exit `1` on the first
  SQL error (remaining statements skipped), `2` when no connection source is
  available. Honors the connection's TLS config.
- **Destructive-statement guard.** `UPDATE`/`DELETE` with no top-level `WHERE`,
  `DROP`, and `TRUNCATE` park behind a y/N confirm modal before dispatch
  (`sqeel_core::safety::destructive_kind`: comment/string/paren aware, subquery
  `WHERE` doesn't mask). Run-all batches confirm as a whole. Only an explicit
  `y` confirms — Enter deliberately doesn't, since the run chord ends in Enter.
  Config: `editor.confirm_destructive` (default `true`).
- **Ex commands**: `:w <path>` (filesystem export), `:saveas <name>` (rename +
  save in the queries dir), `:file <name>` (rename in place), `:put [reg]`,
  `:redraw[!]`, `:cd`, and `:e <name>` now opens saved queries. `:reg` /
  `:marks` / other listings surface as toasts. The full hjkl-ex registry
  (`:s///` ranges, `:set` options, `:g//`, shell filters) backs the command
  line.
- **`:set wrap` / `:set linebreak`** now work end to end — soft-wrapped
  rendering, wrap-aware terminal-cursor placement, and wrap-aware mouse
  click/drag mapping (continuation rows resolve through the renderer's own wrap
  segments).
- **PTY e2e suite** (`apps/sqeel/tests/e2e.rs`): drives the real binary in
  `--sandbox` mode under a pseudo-terminal and asserts on rendered frames —
  launch, render-sync, query round-trip against SQLite, guard confirm (single +
  batch), Ctrl-C cancel, `:set wrap`, `:w` export, clean quit. Runs on Linux and
  macOS in CI. Headless mode has its own cross-platform integration suite (6
  tests, temp SQLite).
- `SQEEL_SANDBOX_AUTOCLEAN=1` deletes the sandbox dir on exit without the y/N
  prompt (used by the e2e harness; also handy for scripted runs).
- Result tabs distinguish **`Cancelled`** (user Ctrl-C — "Query cancelled") from
  **`Skipped`** (batch aborted before the statement ran — "Skipped (previous
  query failed)"); previously both rendered the skip message.

### Changed

- **Migrated to the hjkl 0.33 lockstep stack** (from 0.7-era pins): ex commands
  via `hjkl-ex` registry dispatch, vim input via `hjkl_vim::dispatch_input`,
  rope-only buffer reads, doc-coordinate mouse API with sqeel-side rect→doc
  translation, engine-native syntax-span styles, render widgets from the
  per-component `-tui` crates, yanks/cuts to the OS clipboard through
  `Host::write_clipboard`, LSP full-text sync via `Arc<String>`.
- **LSP documents are per tab and per connection** (previously one shared
  scratch document): each tab didOpens its own virtual document keyed by
  `(connection, tab name)`; diagnostics publishes carry their uri and are
  dropped when they describe a non-active document. Renaming or deleting a tab
  didCloses its document (`LspClient::close_document`) so `sqls` holds no
  orphans. `sqeel_core::lsp::LspEvent::Diagnostics` now carries the publishing
  uri — breaking for library consumers, hence `sqeel-core 0.5.0`.
- Editor gutter width now comes from the engine's `lnum_width()` so the
  renderer, terminal cursor, and mouse translation stay aligned under
  `:set nonumber`; a dedicated diagnostic sign column (`signcolumn=yes`) is
  shared by all three.
- `sqeel-tui` internals split out of the 10k-line `lib.rs` into `render` /
  `syntax` / `ex` / `exec` / `picker` modules (no behavior change).

### Fixed

- Diagnostics computed for the previous tab no longer paint the new tab after a
  fast tab switch (uri-tagged publishes).
- Per-tab cursor positions now actually restore across restarts — session
  `tab_cursors` were saved but never read back.
- `:s///c` no longer Debug-dumps the entire match list into a toast.
- Windows CI: `duckdb` 1.10502 → 1.10504 (bundled C++ failed to compile under
  the runner's MSVC 14.51); `anyhow` 1.0.102 → 1.0.103 (RUSTSEC-2026-0190
  unsound advisory tripped cargo-deny).
- pty test harness: writes are split after every bare Esc so crossterm can't
  coalesce Esc+key into Alt+key — root cause of the macOS "`:cmd\r` typed as
  literal text" e2e flake class (fix backported to hjkl).

## [0.4.19] - 2026-05-15

### Added

- **TLS form fields in Add/Edit Connection** (issue #23 phase 1). New `CA Cert`,
  `Clt Cert`, `Clt Key` path fields plus a `Verify` (`Full` / `Skip`) toggle
  render conditionally for `mysql://`/`mariadb://`/`postgres://`/`postgresql://`
  URLs. Tab cycles through TLS fields when present. Persisted in the `[tls]`
  block of `~/.config/sqeel/conns/<name>.toml`; sqlx pools use
  `MySqlConnectOptions` / `PgConnectOptions` with `ssl_mode` + `ssl_ca` /
  `ssl_root_cert` + `ssl_client_cert` + `ssl_client_key` from the saved config.
  Backed by `sqeel-config 0.2.8` + `sqeel-core 0.4.13` + `sqeel-tui 0.4.17`.
  Phase 2 (SSH tunnel) tracked separately on the same issue.

## [0.4.18] - 2026-05-15

### Added

- **DuckDB backend** (issue #27). Connect to DuckDB file-backed or in-memory
  databases using `duckdb:/path/to/file.duckdb` or `duckdb::memory:`. CSV and
  Parquet files are queryable out of the box — no extra setup required:
  `SELECT * FROM 'data.csv'` or `SELECT * FROM read_csv_auto('data.csv')`.
  Schema sidebar shows the `main` database and all tables via
  `information_schema`. The `duckdb` feature is default-on in `sqeel-core`;
  library consumers can opt out with `default-features = false` to avoid the
  bundled DuckDB native library (~5 MB). `duckdb::memory:` and `duckdb:/path`
  are accepted by the Add Connection URL validator. The URL hint row in the
  Add/Edit Connection dialog now shows DuckDB scheme examples when the URL field
  is focused. Backed by `sqeel-core 0.4.12` + `sqeel-tui 0.4.16` (Windows DuckDB
  bundled build needs `rstrtmgr.lib`, wired via a build.rs in
  `sqeel-core 0.4.12`).

## [0.4.17] - 2026-05-15

### Added

- **Keyring-backed credential storage for connection passwords** (issue #26).
  Passwords are no longer stored in plaintext in `~/.config/sqeel/conns/*.toml`:
  - The Add/Edit Connection dialog now has a separate `Password` field (rendered
    masked with `*`). Tab cycles `Name → URL → Password → Name`.
  - On save, the password is stored in the OS keyring (Linux secret-service /
    macOS Keychain / Windows Credential Manager) and the URL written to TOML has
    no password segment. On keyring failure (no dbus, etc.) sqeel falls back to
    plaintext with a warning.
  - On load, if a connection's URL has no inline password and a keyring entry
    exists, the password is spliced back into the URL transparently.
  - Existing plaintext connections keep working unchanged (opt-out, not forced).
  - **`:migrate-secrets`** ex-command walks all connections and offers to move
    inline passwords to the keyring per-connection, surfacing a summary toast.
  - The plaintext-password warning toast now includes a `:migrate-secrets` hint.
  - Backed by `sqeel-config 0.2.6` (`keyring-core = "1"`, `url = "2"` deps),
    `sqeel-core 0.4.10` (password-field state + keyring-aware save flow), and
    `sqeel-tui 0.4.15` (render + key handling + `:migrate-secrets` command).

## [0.4.16] - 2026-05-15

### Fixed

- **`<leader>h` history picker now opens picked query in a fresh scratch tab**
  instead of clobbering the active editor buffer while leaving the tab-bar
  pointing at the old file (sqeel-tui 0.4.14). Backed by
  `AppState::new_tab_with_content` in sqeel-core 0.4.8. (#17 follow-up)

### Changed

- **Engine 0.7 migration across the sqeel stack.** Tracks `hjkl-form 0.3.7`'s
  caret-minor engine-pin bump to 0.7 that dragged two engine majors into any
  consumer graph still on 0.6. Bumped all three submodule pointers in lockstep:
  - `sqeel-config` 0.2.4 → 0.2.5 (engine 0.6 → 0.7).
  - `sqeel-core` 0.4.8 → 0.4.9 (engine 0.6 → 0.7; v0.4.8 also added
    `new_tab_with_content`).
  - `sqeel-tui` 0.4.12 → 0.4.14 (engine 0.7 + `hjkl-bonsai` 0.5 → 0.6 + direct
    `hjkl-vim` 0.19 dep; four `editor.handle_key` call sites routed through
    `hjkl_vim::handle_key` per the engine 0.7 migration guide).

## [0.4.15] - 2026-05-15

### Added

- **`<leader>h` query history fuzzy picker.** Press `<leader>h` to open a picker
  over the in-session query history (newest first). Each row shows the first
  query line (~60 chars) plus a relative age ("5s ago", "3m ago", etc.). Fuzzy
  matching runs over the full query. Selecting loads the query into the active
  editor buffer; Esc dismisses without change. Backed by `HistoryEntry`
  (sqeel-core 0.4.7) and `SqeelHistorySource` (sqeel-tui 0.4.12). (#17)
- **`$DATABASE_URL` startup prompt.** When no `--url`/`--connection` flag is
  provided and `$DATABASE_URL` is set to a non-empty value, sqeel prints a y/N
  prompt on stderr (before the TUI opens) showing the URL with the password
  replaced by `***`. Accepting feeds the URL into the same transient-connection
  path as `--url`; declining falls through to normal startup (picker or
  add-connection form). The `--sandbox` flag suppresses the prompt. Resolves
  [#22](https://github.com/kryptic-sh/sqeel/issues/22).

### Changed

- Submodule pointer bumps: `sqeel-core` 0.4.5 → 0.4.7 (`HistoryEntry` +
  rust-toolchain.toml runner-cache ci.yml fix); `sqeel-tui` 0.4.11 → 0.4.12
  (history picker + bundled ci.yml fix); `sqeel-config` pointer refreshed for
  the same ci.yml runner-cache fix (no version bump).

## [0.4.14] - 2026-05-15

### Fixed

- **CI: replace `dtolnay/rust-toolchain@stable` with
  `actions-rust-lang/setup-rust-toolchain@v1` across all jobs.** The v0.4.13
  `$GITHUB_PATH` prepend didn't survive — `Build x86_64-apple-darwin` still
  resolved `cargo build` to the Homebrew `rustup-init` shim on `macos-15-arm64`.
  The newer action handles the shim explicitly; PATH-fix workaround removed.
  Built-in cache disabled (`cache: false`) so Swatinem remains the single cache
  layer. See
  [actions/runner-images#14099](https://github.com/actions/runner-images/issues/14099).
- v0.4.13 was tagged but failed to publish for the same flake — same content
  ships here on a workflow that survives the runner image regression.

## [0.4.13] - 2026-05-15

### Fixed

- **CI: force `~/.cargo/bin` to win PATH resolution on macOS jobs.** The
  `macos-15-arm64` runner image (version 20260511.0048+) ships a Homebrew
  `cargo` shim that wraps `rustup-init` on some pool members. The dtolnay
  `rust-toolchain` action prepends `~/.cargo/bin` to `$GITHUB_PATH` but the
  ordering doesn't always beat the brew shim, causing `cargo build` to invoke
  `rustup-init` with the subcommand as an unknown argument. The aarch64-darwin
  build matrix entry flaked three times in a row on v0.4.12, never publishing.
  This release adds an explicit `echo "$HOME/.cargo/bin" >> $GITHUB_PATH` step
  on macOS in both the `test` and `build` jobs. See
  [actions/runner-images#14099](https://github.com/actions/runner-images/issues/14099).
- v0.4.12 was tagged but failed to publish — same content ships here on a
  workflow that survives the runner image regression.

## [0.4.12] - 2026-05-15

### Added

- **`:export csv|json [<path>]` ex-command** (via sqeel-tui v0.4.11). Writes the
  active results tab to disk via the existing
  `sqeel-core::persistence::export_{csv,json}` backend. Bare form (no path)
  defaults to `~/.local/share/sqeel/results/<conn>/<utc_timestamp>.{csv,json}`.
  Tab-completion deferred to engine-level work (#53). (#16)
- **`:refreshschema` / `:refresh` ex-command + `<leader>R` binding** (via
  sqeel-tui v0.4.11 + sqeel-core v0.4.5). Busts the 300s schema TTL cache
  without re-opening the DB pool. Backed by the new `refresh_schema()` public
  method on `AppState`. (#18)
- **`:describe <table>` / `:desc <table>` ex-command** (via sqeel-tui v0.4.11).
  Dialect-aware column schema dump rendered into the active results pane. MySQL:
  native `DESCRIBE`. Postgres: `information_schema.columns`. SQLite:
  `PRAGMA table_info`. Rejects single-quotes in the table name. (#21)

### Changed

- Submodule bumps: `sqeel-core` 0.4.4 → 0.4.5 (new `refresh_schema` public
  method); `sqeel-tui` 0.4.10 → 0.4.11 (three new ex-commands above).

## [0.4.11] - 2026-05-14

### Changed

- **Engine-0.5 → 0.6 migration train across the sqeel stack.** The engine-0.5
  hjkl ecosystem snapshot rotted within a day of v0.4.10 — `hjkl-form 0.3.6`,
  `hjkl-editor 0.4.5+`, `hjkl-picker 0.5.1+`, `hjkl-ratatui 0.3.6` all
  caret-minor-bumped their engine pin to 0.6 without majoring themselves,
  dragging engine 0.6 alongside any consumer pinned to 0.5 → two engines in
  graph → `Input` / `VimMode` mismatches. Bumps all three submodule pointers in
  lockstep so the graph holds exactly one engine major:
  - `sqeel-config` 0.2.3 → 0.2.4 (hjkl-engine 0.5 → 0.6).
  - `sqeel-core` 0.4.3 → 0.4.4 (hjkl-engine 0.5 → 0.6).
  - `sqeel-tui` 0.4.8 → 0.4.10 (hjkl-engine 0.5 → 0.6; full hjkl stack on
    engine-0.6-compatible caret-minor pins; no source-level API breakage).
- v0.4.9 (umbrella) and sqeel-tui v0.4.9 were tagged on the rotted graph and did
  not publish; this release ships the equivalent fix on engine 0.6.

### Fixed

- **Cursor off-by-one for buffers with <10 lines** (via sqeel-tui v0.4.10).
  Renderer used `gutter_width = digits + 2` which under-reserved by one cell vs
  the engine's `Editor::cursor_screen_pos` formula
  `max(digits + 1, numberwidth)` (vim's `numberwidth=4` floor). Cursor landed
  one column right of where text started. Tracks
  [hjkl#96](https://github.com/kryptic-sh/hjkl/issues/96) to replace with
  `editor.lnum_width()` once the engine helper ships.

## [0.4.10] - 2026-05-13

### Changed

- **Engine-0.5 migration across the sqeel stack.** Bumps all three submodule
  pointers in lockstep so the dependency graph holds exactly one `hjkl-engine`
  major:
  - `sqeel-config` 0.2.2 → 0.2.3 (hjkl-engine 0.3 → 0.5).
  - `sqeel-core` 0.4.2 → 0.4.3 (hjkl-engine 0.3 → 0.5, hjkl-bonsai 0.5 → 0.6).
  - `sqeel-tui` 0.4.7 → 0.4.8 (drops engine-0.3 lockdown pins; full hjkl stack
    on engine-0.5-compatible versions).
- Resolves the caret-minor rot that forced exact pins in v0.4.9 and was keeping
  dependabot bumps perma-red.

## [0.4.9] - 2026-05-13

### Fixed

- `sqeel-tui` 0.4.6 added partial hjkl-stack pins to fix the engine-version
  conflict but missed `hjkl-ratatui`. v0.4.7 adds `hjkl-ratatui = "=0.3.3"` so
  the full pin set lands and fresh CI builds resolve to a single `hjkl-engine`
  0.3.8 in the graph.

## [0.4.8] - 2026-05-13

### Fixed

- `sqeel-tui` 0.4.5 was tagged but never published — fresh CI dep resolution
  picked up `hjkl-form` 0.3.5 / `hjkl-editor` 0.4.4 which silently caret-minor
  bumped to `hjkl-engine` 0.5, breaking the type contract. `sqeel-tui` 0.4.6
  pins the hjkl-stack to `hjkl-engine = "=0.3.8"`, `hjkl-editor = "=0.4.1"`,
  `hjkl-buffer = "=0.3.5"`, `hjkl-form = "=0.3.3"`, `hjkl-picker = "=0.4.0"`.
  Bump these together when migrating to hjkl-engine 0.5.

## [0.4.7] - 2026-05-13

### Added

- `sqls` auto-install via `hjkl-anvil` with PATH-aware detection. On startup
  sqeel resolves `editor.lsp_binary` (default `sqls`) via `which` — if present,
  uses it untouched. If missing and the new `editor.lsp_auto_install = true`
  (default) config knob is on, a modal `[y/N]` prompt asks the user to install
  via `hjkl-anvil`. The ex-commands `:Anvil` / `:Anvil install <name>` /
  `:Anvil uninstall <name>` / `:Anvil update [name]` / `:LspInfo` mirror the
  hjkl convention. `:LspInfo` reports whether the active binary came from
  `$PATH` or `hjkl-anvil`. Set `lsp_auto_install = false` to silence the prompt
  (banner only). (#13, #14)

### Changed

- Submodule bumps: `sqeel-config` 0.2.1 → 0.2.2 (cursor opts + lsp_auto_install
  config knobs); `sqeel-tui` 0.4.4 → 0.4.5 (anvil + modal + comment markers +
  cursor opts).

## [0.4.6] - 2026-05-13

### Changed

- LSP client (`sqeel-core::lsp`) ported to the shared `hjkl-lsp` crate. The
  hand-rolled codec / server-lifecycle / text-sync plumbing (796 LOC) is now a
  253-LOC adapter over `hjkl_lsp::LspManager`. Public surface unchanged —
  `LspClient`, `LspWriter`, `LspEvent`, `Diagnostic`, `write_sqls_config` keep
  the same signatures, so `sqeel-tui` consumers are untouched. (#12)
- Cursor-line and cursor-column highlights are now opt-in (`cursorline = false`,
  `cursorcolumn = false` by default in `~/.config/sqeel/config.toml` under
  `[editor]`). Enable via TOML or at runtime via `:set cursorline` /
  `:set cursorcolumn` (aliases `:set cul` / `:set cuc`). Previously both were
  always-on. The cursor-column highlight now uses a dedicated theme slot
  (`sql_cursor_column_bg`) distinct from the cursor-line slot.
- Pinned `mlugg/setup-zig` to zig 0.15.1 to skip `build.zig.zon` lookup and fix
  post-step CI noise.
- Submodule bumps: `sqeel-core` 0.4.1 → 0.4.2 (hjkl-lsp adapter port).

### Fixed

- CI: `cargo-deny` job now checks out submodules — previously it skipped them
  and broke on workspace member resolution when new submodule-resident deps
  landed.

## [0.4.5] - 2026-05-07

### Changed

- CI: collapsed `ci.yml` + `release.yml` into a single `ci.yml` with tag-gated
  release jobs; added dependabot config for Cargo and GitHub Actions (weekly).
  Submodules (`sqeel-config` 0.2.1, `sqeel-core` 0.4.1, `sqeel-tui` 0.4.4) cut
  matching patch releases.

## [0.4.4] - 2026-05-06

### Fixed

- Re-cut of v0.4.3. The v0.4.3 umbrella release failed at the cross-platform
  binary-build step because the tag's submodule pointer for `crates/sqeel-tui`
  was left at the pre-bump SHA (sqeel-tui 0.4.2), while parent `Cargo.lock` had
  already been refreshed against sqeel-tui 0.4.3. CI's `--locked` build refused
  to reconcile. v0.4.4 ships the same content as v0.4.3 with the submodule
  pointer correctly aligned. `sqeel-tui` v0.4.3 published cleanly during the
  v0.4.3 attempt, so the regression is umbrella-only.

### Added

- Tmux/SSH-friendly alternate bindings for query execution: `<leader><CR>` runs
  the statement under the cursor (alt for `Ctrl+Enter`) and `<leader><Tab>` runs
  all statements in the file (alt for `Ctrl+Shift+Enter`). The modifier+Enter
  combos rely on terminal protocols that don't pass cleanly through tmux
  passthrough; the leader-chord variants use plain bytes that transmit over any
  pipe.

### Changed

- `sqeel-tui` 0.4.2 → 0.4.3. Picks up the alternate binds above plus internal
  dedup against upstream hjkl crates (local `spinner` module removed in favor of
  `hjkl_ratatui::spinner::frame`) and a refactor extracting
  `run_statement_under_cursor` / `run_all_statements` free fns from four
  near-identical handler bodies.

## [0.4.2] - 2026-05-06

### Added

- Startup splash screen: on TUI launch the `sqeel` letterform animation (powered
  by `hjkl-splash`) plays until the user presses any key.
- `--no-splash` CLI flag to skip the splash screen.

## [0.4.1] - 2026-05-05

### Added

- **`sqeel-config` extracted to its own repo + submodule**
  ([kryptic-sh/sqeel-config](https://github.com/kryptic-sh/sqeel-config),
  published v0.1.0 → v0.2.0). Hosts `MainConfig`, `EditorConfig`, and the
  connection-storage API on top of `hjkl_config::AppConfig`, re-exported from
  `sqeel-core::config` for backwards compatibility. Mirrors the buffr-config /
  sqeel-core / sqeel-tui standalone-repo pattern: own ci.yml + release.yml,
  depended on by `sqeel-core` from crates.io and patched to local path in the
  umbrella workspace for development.
- **No first-highlight freeze.** The SQL grammar (tree-sitter-sql) is now loaded
  in the background via `hjkl_bonsai::AsyncGrammarLoader`. On a fresh install
  the 1–3 s git clone + `cc` compile no longer blocks the TUI main loop. The
  editor renders in plain text until the grammar resolves, then switches to full
  syntax highlighting automatically on the next render tick.

### Changed

- **Connection storage moved to `sqeel-config`** (`ConnectionConfig`,
  `load_connections`, `save_connection`, `delete_connection`). All sqeel TOML
  I/O now lives in one crate. `sqeel-core` re-exports the symbols, so
  `sqeel-tui` and `apps/sqeel` are unaffected.
- `sqeel-tui` theme loader (`theme.rs`) now resolves `theme.toml` through
  `sqeel_core::config::config_dir()` (the sqeel-config-backed central path
  resolver) instead of `dirs::config_dir()` directly. The `--sandbox` override
  now applies to theme loading too. Drops the direct `dirs` dep from
  `sqeel-tui`.

## [0.4.0] - 2026-05-05

### Changed

- **`sqeel-tui`: `hjkl-editor` 0.3 → 0.4.** Status toast after `:s/…/…/` now
  renders vim-accurate `"N substitutions on M lines"` using the new
  `ExEffect::Substituted { count, lines_changed }` shape. Old text was
  `"N substitution(s)"`.
- **`sqeel-tui`: `hjkl-clipboard` 0.4 → 0.5.** Additive upgrade — public
  `Backend` trait, `Capabilities` bitflags, `BackendKind` enum, and async
  variants land upstream. sqeel-tui's text copy/paste paths are unchanged.
- **`hjkl-bonsai` 0.3 → 0.5** (both `sqeel-core` and `sqeel-tui`). Migrates
  through two major releases: 0.4 introduced `ManifestMeta` as a required
  argument to `GrammarLoader::user_default` and `Grammar::load`; 0.5 adds
  `Highlighter::highlight_range_with_injections` for viewport-scoped
  highlighting. The 0.4 call-site updates are applied; 0.5 adoption is available
  but not yet wired into the render path (SQL grammars don't ship injection
  rules, so the perf win is deferred until injections land).

### Added

- Connection state badge in the connection switcher. Each row now shows a
  colored glyph: `●` green for a live connection, `◌` yellow while the handshake
  is in flight, `✗` red when the last attempt failed. The active connection name
  is bolded. The old `*` prefix is removed.
- Alpine .apk packaging pipeline (release CI builds .apk in `alpine:latest` and
  uploads it as a release asset; install with
  `apk add --allow-untrusted sqeel-*.apk`).
- Homebrew tap auto-publish for `sqeel` on tag push. New
  `pkg/homebrew/sqeel.rb.in` template + `brew-tap` job in `release.yml` renders
  the formula with the just-uploaded macOS sha256s and pushes it to
  `kryptic-sh/homebrew-tap`. Install with `brew install kryptic-sh/tap/sqeel`.

### Removed

- `sqeel-gui` binary and `crates/sqeel-gui` crate removed pending a shared GUI
  adapter layer (`hjkl-editor-gui`, tracked in
  [kryptic-sh/sqeel#3](https://github.com/kryptic-sh/sqeel/issues/3)). The
  previously published `sqeel-gui` crate on crates.io stays frozen at 0.3.0 and
  will not be re-published from this state.

## [0.3.0] - 2026-05-03

### Changed

- **`sqeel-core` 0.2 → 0.3, `sqeel-tui` 0.2 → 0.3.** Submodules bumped for the
  `hjkl-bonsai` 0.3 + `hjkl-config` 0.2 + `leader_key: char` cascade. See
  `crates/sqeel-core/CHANGELOG.md` and `crates/sqeel-tui/CHANGELOG.md`.
  User-facing fallout: macOS / Windows users move from
  `~/Library/Application Support/sqeel/` / `%APPDATA%\sqeel\` to
  `~/.config/sqeel/` + `~/.local/share/sqeel/` (Linux unchanged), and
  tree-sitter grammars re-fetch on first use into `~/.local/share/bonsai/`.
  Config files with `leader_key = "ab"` (multi-char) now fail at parse time.

### Added

- `sqeel --help` now renders an ASCII-art banner (figlet "ANSI Regular" font)
  with the package version inline. Banner lives in `apps/sqeel/src/bin/art.txt`,
  embedded via `include_str!`. Regenerate with
  `figlet -f "ANSI Regular" sqeel > apps/sqeel/src/bin/art.txt`.
- `--version` flag (clap auto-derive from `CARGO_PKG_VERSION`).
- CLI smoke tests: `--version` returns `CARGO_PKG_VERSION`, long-form help
  contains the embedded art block and the version string.

## [0.2.4] - 2026-05-03

### Added

- `workflow_dispatch:` trigger on the release workflow for manual re-runs.

### Changed

- `sqeel-tui` submodule bumped to v0.2.4 (rustfmt fix).
- `sqeel-core` submodule bumped to v0.2.3 — picks up `hjkl-bonsai` 0.2 (runtime
  grammar loading; no more baked tree-sitter grammar crates).

## [0.2.3] - 2026-05-03

### Changed

- Release workflow streamlined: `fmt` + `clippy` steps moved to per-submodule CI
  (already gated there). Tag pushes now go straight to build + publish.

## [0.2.2] - 2026-05-03

### Changed

- **`sqeel-core` and `sqeel-tui` extracted into their own submodule repos**
  ([kryptic-sh/sqeel-core](https://github.com/kryptic-sh/sqeel-core),
  [kryptic-sh/sqeel-tui](https://github.com/kryptic-sh/sqeel-tui)). Mirrors the
  hjkl + buffr pattern: each crate publishes independently, the umbrella `sqeel`
  repo carries `[patch.crates-io]` overrides for local dev.

## [0.2.1] - 2026-05-03

### Changed

- `hjkl` 0.2 → 0.3.
- Migrated from `hjkl-tree-sitter` to `hjkl-bonsai` (runtime grammar loading
  instead of baked-in grammars — same shrink path the umbrella hjkl binary took,
  applied here for SQL highlighting).
- **`sqeel-tui` palette + search prompt** now use `TextFieldEditor` from
  `hjkl-form` instead of bespoke input handling. Same FSM as hjkl's `:` and `/`
  prompts.
- **Incremental tree-sitter highlighting** in `sqeel-core` — dropped the
  background highlight thread; reparse on edit instead.

## [0.2.0] - 2026-04-27

### Changed

- **Breaking: bumped to hjkl 0.2.0** — generic `Editor<B, H>` with explicit
  buffer + host type params. Public API on `sqeel-tui` and `sqeel-core` reshaped
  to match.
- **`sqeel-tui` consumes `hjkl-clipboard`** for yank / paste registers (Phase F
  of the hjkl-stack adoption). Replaces ad-hoc `arboard` calls.
- **Breaking: `sqeel-core` consumes `hjkl-tree-sitter`** for SQL syntax
  highlighting. Removes the bespoke highlighter; sqeel now uses the same
  Neovim-flavoured themes as hjkl + buffr.

## [0.1.1] - 2026-04-27

### Added

- **Auto-publish to crates.io on tag push.** `release.yml` watches `v*` tags and
  ships `sqeel-core`, `sqeel-tui`, and the umbrella `sqeel` crate.

### Fixed

- Release workflow greps the `[workspace.package]` `version` field directly
  instead of relying on `workspace.true`, which the crate-level lookup couldn't
  resolve.

### Docs

- README refreshed for the 0.1.0 crates.io publish.

## [0.1.0] - 2026-04-27

First tagged release. Vim-native SQL client for MySQL, Postgres, and SQLite.
Per-file TOML connections, sqls LSP integration, tree-sitter highlighting,
ratatui TUI + iced GUI from a shared `sqeel-core`.

### Highlights of the 0.0.x → 0.1.0 churn

- **Migrated to `hjkl` 0.1.0** generic `Editor<'a>` (after 16 churn bumps
  through `hjkl =0.0.24` → `=0.0.42`). Span types and search-pattern helpers
  relocated; viewport moved onto the `Host` trait.
- **Engine**: vim FSM, motions, registers, ex commands, page-mode dispatch
  shared with hjkl + buffr.
- **CI scaffolding** for `[patch.crates-io]` sibling-clone of hjkl removed once
  `hjkl` 0.1.0 published — sqeel now resolves it from crates.io.
- Publish metadata added; `pre-hjkl-extraction` retained as a historical
  reference tag for the pre-split monorepo state.

[Unreleased]: https://github.com/kryptic-sh/sqeel/compare/v0.9.1...HEAD
[0.9.1]: https://github.com/kryptic-sh/sqeel/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.9.0
[0.8.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.8.0
[0.7.1]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.7.1
[0.7.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.7.0
[0.6.1]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.6.1
[0.6.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.6.0
[0.5.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.5.0
[0.4.19]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.19
[0.4.18]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.18
[0.4.17]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.17
[0.4.16]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.16
[0.4.15]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.15
[0.4.14]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.14
[0.4.13]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.13
[0.4.12]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.12
[0.4.11]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.11
[0.4.10]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.10
[0.4.9]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.9
[0.4.8]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.8
[0.4.7]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.7
[0.4.6]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.6
[0.4.5]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.5
[0.4.4]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.4
[0.4.2]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.2
[0.4.1]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.1
[0.4.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.4.0
[0.3.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.3.0
[0.2.4]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.2.4
[0.2.3]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.2.3
[0.2.2]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.2.2
[0.2.1]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.2.1
[0.2.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.2.0
[0.1.1]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.1.1
[0.1.0]: https://github.com/kryptic-sh/sqeel/releases/tag/v0.1.0
