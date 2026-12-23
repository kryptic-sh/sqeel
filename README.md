# sqeel

Vim-modal SQL client for the terminal with LSP-aware editing. Native Rust TUI.
No Electron. No JVM.

[![CI](https://github.com/kryptic-sh/sqeel/actions/workflows/ci.yml/badge.svg)](https://github.com/kryptic-sh/sqeel/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/kryptic-sh/sqeel)](https://github.com/kryptic-sh/sqeel/releases/latest)
[![crates.io](https://img.shields.io/crates/v/sqeel.svg)](https://crates.io/crates/sqeel)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Website](https://img.shields.io/badge/website-kryptic.sh%2Fprojects%2Fsqeel-7ee787)](https://www.kryptic.sh/projects/sqeel/)

Modal SQL client built with [`ratatui`](https://crates.io/crates/ratatui). Vim
bindings powered by [hjkl-engine](https://crates.io/crates/hjkl-engine).

## Status

`0.9.x` — active development. MySQL, SQLite, PostgreSQL, and DuckDB support;
full vim modal engine; LSP integration (`sqls`) with completions, hover, and
goto-definition; tree-sitter SQL syntax highlighting; schema browser; per-tab
connections; headless `-e` mode for scripts; destructive-statement guard; splash
screen; tmux/SSH-friendly leader bindings. See [CHANGELOG.md](CHANGELOG.md).

## Supported platforms

Each release publishes binary artifacts for:

| OS           | Architecture    | Format       |
| ------------ | --------------- | ------------ |
| Linux        | x86_64, aarch64 | `.tar.gz`    |
| Linux (musl) | x86_64          | `.tar.gz`    |
| Alpine Linux | x86_64          | `.apk`       |
| Arch Linux   | x86_64, aarch64 | AUR (`paru`) |
| macOS        | arm64           | `.tar.gz`    |
| Windows      | x86_64          | `.zip`       |
| Windows      | x86_64          | Scoop        |

## Features

- Native Rust — instant startup
- Vim bindings — first class (operators, text objects, visual modes, marks,
  jumplist, page scroll, H/M/L, case/indent ops, dot-repeat, soft-wrap with
  `:set wrap` / `:set linebreak` and `gj`/`gk`)
- Mouse support in all panes
- MySQL, SQLite, PostgreSQL via sqlx, and DuckDB
- tree-sitter SQL syntax highlighting (dialect-aware)
- LSP integration (`sqls`) — completions + inline diagnostic underlines + gutter
  signs, tree-sitter fallback for parse errors, auto-generated `sqls` config
  from the active connection, `K` hover (markdown + GFM tables), `gd`
  goto-definition
- Schema browser — click or keyboard to expand/collapse
- Editor tabs with lazy loading and 5-min RAM eviction
- Auto-save SQL buffers, result history, query history
- tmux/SSH-aware leader bindings (no modifier+key required)
- Vim-style status bar + command mode (`:`) — `:w [path]`, `:saveas`, `:file`,
  `:e`, `:put`, `:s///`, `:set`, `:redraw`, `:cd`, and more
- Per-tab connections — bind tabs to different databases; switching tabs swaps
  warm connection pools without reconnecting, and in-flight queries on other
  connections keep running
- Destructive-statement guard — `UPDATE`/`DELETE` without `WHERE`, `DROP`, and
  `TRUNCATE` ask for a y/N confirm before running (config:
  `confirm_destructive`)
- Headless mode — `sqeel -e "SELECT 1" --format table|csv|json` runs statements
  and prints to stdout, no TUI (scripts, pipes, CI)
- Ctrl+C cancels the running query / batch mid-flight
- Vim-style results pane — cell cursor, visual-line / visual-block selection
  with TSV yank, `/` search, count prefix nav, mouse drag select
- Focus-stealing hover popup — markdown rendered with pulldown-cmark, GFM tables
  turned into a navigable cell grid (yank, visual selection, `/` search),
  schema-cache fast path for tables, lazy column fetch on miss
- Startup splash screen animation

## Layout

```
┌──────────┬─────────────────────────────┐
│          │  [tab1] [tab2]              │
│  Schema  │         Editor              │
│  (15%)   │         (85%)               │
│          │                             │
│          ├─────────────────────────────┤
│          │         Results             │
│          │      (shows on query)       │
└──────────┴─────────────────────────────┘
```

Results hidden → editor fills right pane. Query runs → results expand to 50%.

## Crates

| Crate          | Role                                                             |
| -------------- | ---------------------------------------------------------------- |
| `sqeel-config` | Config + connection storage on top of `hjkl-config`.             |
| `sqeel-core`   | sqlx connection pool, tree-sitter SQL, LSP integration, schema.  |
| `sqeel-tui`    | ratatui TUI front-end: vim-modal editing, keybindings, renderer. |
| `sqeel`        | Binary: CLI args, sandbox mode, wires state into sqeel-tui.      |

## Install

**macOS (Homebrew, Apple Silicon)**

```sh
brew install kryptic-sh/tap/sqeel
```

**Arch Linux (AUR)**

```sh
paru -S sqeel-bin
```

**Windows (Scoop)**

```powershell
scoop bucket add kryptic-sh https://github.com/kryptic-sh/scoop-bucket
scoop install kryptic-sh/sqeel
```

**Alpine Linux**

```sh
# Download the .apk from https://github.com/kryptic-sh/sqeel/releases/latest
apk add --allow-untrusted sqeel-*.apk
```

**Pre-built binaries**

Download the tarball for your platform from the
[Releases](https://github.com/kryptic-sh/sqeel/releases) page and extract the
`sqeel` binary onto your `$PATH`.

**From source**

```sh
cargo install --git https://github.com/kryptic-sh/sqeel --bin sqeel
```

### Shell completions + man page

The binary embeds its own packaging helpers:

```sh
sqeel --completions bash > /usr/share/bash-completion/completions/sqeel
sqeel --completions zsh  > /usr/share/zsh/site-functions/_sqeel
sqeel --completions fish > ~/.config/fish/completions/sqeel.fish
sqeel --man | gzip > /usr/share/man/man1/sqeel.1.gz
```

`bash`, `zsh`, `fish`, `powershell`, `elvish`, and `nushell` are supported.
Releases also ship a `sqeel-<tag>-completions-man.tar.gz` asset with everything
pre-generated.

### Sandbox mode

Run `sqeel --sandbox` to launch in a fresh tempdir-backed environment that won't
touch your real `~/.config/sqeel` or `~/.local/share/sqeel`. The sandbox
auto-seeds:

- a `sample` SQLite connection backed by a fresh DB file,
- a `sample_users.sql` buffer with a `CREATE TABLE users` + a couple of
  inserts + a select.

The temp dir path is printed to stderr at startup. It survives the process
(under `/tmp/sqeel-sandbox-*`) — a y/N prompt on exit offers to delete it, and
`SQEEL_SANDBOX_AUTOCLEAN=1` skips the prompt and always deletes (used by the e2e
suite).

### Headless mode

`-e/--execute` runs SQL without the TUI and prints results to stdout:

```sh
sqeel --url sqlite://app.db -e "SELECT id, email FROM users;"            # aligned table
sqeel -c prod -e "SELECT * FROM orders;" --format csv > orders.csv      # RFC 4180 CSV
sqeel -e "SELECT * FROM t;" --format json | jq '.[0]'                    # JSON row objects
```

- `-e` is repeatable and each occurrence may hold multiple `;`-separated
  statements, run in order
- connection comes from `--url`, `--connection`, or `$DATABASE_URL` (used
  without prompting in this mode); exit `2` when none is available
- non-query summaries (`INSERT: 2 rows affected`) go to stderr so stdout stays
  pure data for pipes; the first SQL error goes to stderr and exits `1`,
  skipping the remaining statements

## Build

```sh
git clone --recurse-submodules https://github.com/kryptic-sh/sqeel
cd sqeel
cargo build --release
```

Binary lands in `target/release/sqeel`.

## Config

### Main — `~/.config/sqeel/config.toml`

```toml
[editor]
keybindings = "vim"

# Path to the SQL LSP binary (sqls recommended: https://github.com/sqls-server/sqls)
lsp_binary = "sqls"

# Lines scrolled per mouse wheel tick (all panes)
mouse_scroll_lines = 3

# Leader key for chord shortcuts (e.g. <leader>c opens the connection switcher).
# Single character; " " for Space.
leader_key = " "

# Stop a Ctrl+Shift+Enter batch on the first query error.
stop_on_error = true

# Ask y/N before running a destructive statement: UPDATE/DELETE with no
# top-level WHERE, DROP, TRUNCATE. Only an explicit `y` confirms.
confirm_destructive = true
```

### Connections — `~/.config/sqeel/conns/<name>.toml`

Each file is one connection. Filename = display name in UI.

```toml
url = "mysql://localhost/mydb"
```

```toml
url = "postgres://user:pass@host/db"
```

sqeel scans `conns/` on startup and loads all `.toml` files.

A password typed in the form's Password field is stored in the OS keyring and
left out of the file: Keychain on macOS, Credential Manager on Windows, and on
Linux a Secret Service such as GNOME Keyring or KWallet. Editing a connection
moves the password in its URL to that field, and `:migrate-secrets` moves those
of every connection at once. Emptying the field removes the password it showed.
One sqeel could not read, with the keyring locked at startup, is not shown:
saving keeps it, warns, and it is sent to the URL you saved.

A locked keyring makes your desktop ask to unlock it first, at startup or on
save. sqeel waits 30 seconds for an answer, then carries on without the keyring
for the rest of that run. sqeel says when it is waiting. Keys typed while a
save, a delete or `:migrate-secrets` waits are dropped; those typed during the
wait at startup are not, and reach whatever comes next. `-e` with `--url` never
asks it, and `-e` with `-c` asks only for that connection.

A password the keyring does not take is written as plain text inside the URL in
the connection file (readable only by you on Linux and macOS), and sqeel says
so: when there is no keyring, as in most SSH and headless Linux sessions, when
it does not answer or refuses the write, or when the URL names no user. A
password you write in a URL by hand stays there until one of the two moves
above. `--sandbox` never uses the keyring.

### TLS

A MySQL or Postgres connection's TLS settings are the form's CA Cert, Clt Cert,
Clt Key and Verify fields, saved as the `[tls]` table of its file (`ca_cert`,
`client_cert`, `client_key`, `verify_mode`). The TUI and `-e` apply them, also
to a `--url` that goes to a saved connection's server, user and database (of
several, the strictest). Changing a connection closes its open one: select it
again.

- **Full** (`verify_mode = "full"`): the server's certificate must chain to the
  Mozilla roots built into sqeel or to `ca_cert`, and name the URL's host. The
  operating system's certificate store is not read.
- **Skip** (`"skip"`): the connection must be encrypted and the certificate is
  not checked. A verify mode in the URL still applies.
- **Default** (no table): the URL's `sslmode` (Postgres, where `PGSSLMODE` also
  counts) or `ssl-mode` (MySQL) applies. Without one, sqeel encrypts if the
  server offers TLS and checks nothing. Certificate paths given with Default are
  saved with Full.

The `sqls` language server opens its own connection and is given the same mode,
with two differences. Without a CA file it checks against the operating system's
roots, not sqeel's. For MySQL it cannot use certificate files: a connection to
be verified against a CA file is not given to it; sqeel stops `sqls` and says
so. A client certificate is not passed to it either.

## Keybindings

Press `?` in normal mode to open the help overlay.

### Global

| Key                | Action                                              |
| ------------------ | --------------------------------------------------- |
| `?`                | Open help overlay (normal mode)                     |
| `Ctrl+Enter`       | Run statement under cursor — or selection in Visual |
| `Ctrl+Shift+Enter` | Run every statement in the buffer                   |
| `:q`               | Quit                                                |
| `Ctrl+C`           | Cancel running query / batch                        |
| `Esc Esc`          | Dismiss all toasts                                  |

### Leader (default `Space` — config: `editor.leader_key`)

| Key                | Action                                                            |
| ------------------ | ----------------------------------------------------------------- |
| `<leader>c`        | Connection switcher                                               |
| `<leader>n`        | New scratch tab                                                   |
| `<leader>r`        | Rename current tab                                                |
| `<leader>d`        | Delete current tab (confirm)                                      |
| `<leader><leader>` | Fuzzy file picker                                                 |
| `<leader><CR>`     | Run statement under cursor (tmux/SSH-friendly alt for Ctrl+Enter) |
| `<leader><Tab>`    | Run all statements (tmux/SSH-friendly alt for Ctrl+Shift+Enter)   |

### Pane Focus

| Key              | Action        |
| ---------------- | ------------- |
| `Ctrl+H` / click | Focus schema  |
| `Ctrl+L` / click | Focus editor  |
| `Ctrl+J` / click | Focus results |
| `Ctrl+K` / click | Focus editor  |

### Tabs

| Key            | Action        |
| -------------- | ------------- |
| `Shift+L`      | Next tab      |
| `Shift+H`      | Prev tab      |
| Click tab name | Switch to tab |

### Editor — Vim

Core motions, operators, text objects, and visual modes all work. The help
overlay (`?`) is the authoritative list; the table below is a cheat sheet of
features that go beyond basic vim.

| Key                     | Action                                    |
| ----------------------- | ----------------------------------------- |
| `i` / `Esc`             | Insert / Normal                           |
| `v` / `V` / `Ctrl+V`    | Visual (char / line / block)              |
| `:`                     | Command mode                              |
| `/` + `n` / `N`         | Search + next / previous                  |
| `*` / `#`               | Search word under cursor fwd / back       |
| `Ctrl+d` / `Ctrl+u`     | Half-page scroll (cursor follows)         |
| `Ctrl+f` / `Ctrl+b`     | Full-page scroll                          |
| `H` / `M` / `L`         | Cursor to viewport top / middle / bottom  |
| `gj` / `gk`             | Visual-line down / up (under `:set wrap`) |
| `gg` / `G`              | First / last line                         |
| `zz` / `zt` / `zb`      | Center / top / bottom viewport on cursor  |
| `m{a-z}`                | Set mark                                  |
| `` `{a-z} `` / `'{a-z}` | Jump to mark (charwise / linewise)        |
| `Ctrl+o` / `Ctrl+i`     | Jumplist back / forward                   |
| `gU` / `gu` / `g~`      | Uppercase / lowercase / toggle-case op    |
| `>` / `<`               | Indent / outdent op                       |
| `Ctrl+a` / `Ctrl+x`     | Increment / decrement number under cursor |
| `K`                     | LSP hover popup for symbol under cursor   |
| `gd`                    | LSP goto-definition (pushes jumplist)     |
| `Ctrl+P` / `Ctrl+N`     | Query history prev / next                 |

### Explorer Pane

| Key           | Action                 |
| ------------- | ---------------------- |
| `j` / `k`     | Navigate down / up     |
| `Enter` / `l` | Expand / collapse node |
| `/`           | Search                 |

### Results Pane

Vim-native navigation over the cell grid. Arrow keys mirror `hjkl`.

| Key / Mouse           | Action                                           |
| --------------------- | ------------------------------------------------ |
| `j` / `k` / `h` / `l` | Cursor / scroll (count-prefixable, arrows alias) |
| `gg` / `G`            | First / last row                                 |
| `0` / `$`             | First / last column of current row               |
| `/` + `n` / `N`       | Search cells (case-insensitive) + next / prev    |
| `V`                   | Visual-line select rows                          |
| `v` / `Ctrl+V`        | Visual-block select rectangle                    |
| `y`                   | Yank selection / row (TSV)                       |
| `Esc`                 | Clear selection / close `/` prompt               |
| `Shift+H` / `Shift+L` | Prev / next result tab                           |
| `Enter`               | Jump editor cursor to error line:col (error tab) |
| Left click            | Copy column value                                |
| Click + drag          | Visual-block select cells across drag region     |
| Right click           | Copy full row                                    |
| Left click (error)    | Copy query or error text                         |
| `q` / `Ctrl+C`        | Dismiss results                                  |

### Hover Popup (`K`)

Opens a focus-stealing popup over the editor; arrow keys + mouse drag mirror
`hjkl`. Tabular hover responses (sqls returns markdown tables for table schemas)
render as a navigable grid; plain markdown is styled in-place.

| Key / Mouse           | Action                                        |
| --------------------- | --------------------------------------------- |
| `j` / `k` / `h` / `l` | Cell cursor (table) / scroll (text)           |
| `gg` / `G`            | First / last row                              |
| `0` / `$`             | First / last column of current row            |
| `/` + `n` / `N`       | Search cells (case-insensitive) + next / prev |
| `V` / `v` / `Ctrl+V`  | Visual-line / visual-block selection          |
| `y`                   | Yank cell or selection (TSV)                  |
| Click + drag          | Drag-select cells (auto-scrolls past edge)    |
| Mouse wheel           | Move cursor row                               |
| `Esc`                 | Clear selection / dismiss popup               |

### Connection Switcher

Connections are **per tab**: `Enter` binds the active tab to the chosen
connection. Tabs remember their binding (persisted across restarts), and
switching to a bound tab activates its connection — warm pools swap in
instantly, and queries still running on other connections finish normally.

| Key       | Action                         |
| --------- | ------------------------------ |
| `j` / `k` | Navigate                       |
| `Enter`   | Connect (binds the active tab) |
| `n`       | New connection                 |
| `e`       | Edit connection                |
| `d`       | Delete connection              |
| `Esc`     | Close                          |

### Add / Edit Connection

| Key              | Action                                                             |
| ---------------- | ------------------------------------------------------------------ |
| `Tab`            | Next field: Name, URL, Password, then TLS fields (MySQL, Postgres) |
| `Space`, `Right` | On Verify: step through Default, Full and Skip (`Left`: back)      |
| `Enter`          | Save (on Verify: step, as `Space`)                                 |
| `Esc`            | Cancel                                                             |

## Data

```
~/.local/share/sqeel/
  queries/    # auto-saved SQL buffers (grouped by connection)
  results/    # last 10 successful results (JSON, grouped by connection)
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) (if exists) or open an issue / PR.

## License

[MIT](LICENSE)
