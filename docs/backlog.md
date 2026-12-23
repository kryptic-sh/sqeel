# Backlog

## Write a refactor plan: file sizes, seams and names (asked by the owner, 2026-12-23)

`AGENTS.md` now carries the org-wide rules on file size, seams, splitting and
naming. Write the plan that brings this repo in line with them, as
`docs/plan/NN-file-splits.md`, listed in `docs/plan/00-index.md` (neither exists
yet). No split starts before the plan is reviewed.

Past the limits (over 1,500 production or 3,000 test lines), measured at
`d41f698` with inline `#[cfg(test)]` modules counted as tests:

| File                             | Production | Tests |
| -------------------------------- | ---------- | ----- |
| `crates/sqeel-core/src/state.rs` | 4,329      | 2,047 |
| `crates/sqeel-tui/src/lib.rs`    | 4,255      | 1,447 |
| `crates/sqeel-tui/src/render.rs` | 3,728      | 187   |
| `crates/sqeel-core/src/db.rs`    | 1,631      | 443   |

Between 1,000 and 1,500 production lines, to check for a second responsibility:
`apps/sqeel/src/bin/sqeel.rs` (1,407), `crates/sqeel-core/src/highlight.rs`
(1,200).

The plan needs:

- **Seams.** Read each file whole and list its responsibilities; name each new
  module for what it owns. The line counts say where to look, not where to cut.
- **Long functions** that need cutting at their steps, whatever their file's
  size (not measured yet).
- **Names** that break the naming rules, listed from a read of the config keys,
  environment variables, CLI flags, constants, tests and modules (not checked
  yet). Existing names that break the rules are renamed too, each in a commit of
  its own.
- **Order:** one slice per file, set against the other open plans and branches
  that touch the same files.

## Scope PR CI runs to the jobs a change needs (asked by the owner, 2026-11-28)

A pull request runs every CI job, whatever files it touches. Run only the jobs
whose inputs changed, judged from the PR's changed files. Not started.

- **What exists:** pull requests run `ci.yml` in full; no workflow filters by
  path.
- **How, without a new dependency:** a first job lists the PR's changed files
  against its base (`git diff --name-only`) and maps them to the jobs that need
  them, and the other jobs read its outputs in their `if:`. Changes to
  `.github/`, the lockfile or the toolchain pin select everything; in a Cargo
  workspace a changed crate selects its reverse dependencies too. A path-filter
  action such as `dorny/paths-filter` would be a new dependency, which is the
  owner's call.
- **Keep:** pushes to the default branch, tags and scheduled runs still run
  everything. A skipped job says why in the run summary rather than passing
  silently, and since a job skipped by `if:` reports as skipped, required checks
  and any release job's `needs` must tolerate it; one summary job to require is
  the usual answer.

## CI

- **Move the package-channel SSH keys into the `release` environment (owner sets
  the secrets).** `aur-bin`, `brew-tap` and `scoop-bucket` run in the `release`
  environment and read `secrets.AUR_SSH_KEY`, `secrets.BREW_SSH_KEY` and
  `secrets.SCOOP_SSH_KEY`, but those are org secrets today: the GitHub API
  (names only, 2026-12-14) shows the `release` environment holds none, so the
  environment gates the jobs without holding their keys. The owner creates the
  three as `release` environment secrets; the workflow needs no change for the
  keys to resolve. The same change must drop the "an org secret today" wording
  from the comment above `aur-bin` in `.github/workflows/ci.yml`.
- **Add cargo-audit to CI.** (2026-11-28.) The owner wants every kryptic-sh repo
  we own to run both cargo-deny and cargo-audit in CI. This one runs cargo-deny
  (the `linux` job in `.github/workflows/ci.yml`) but not cargo-audit: set
  `audit: "true"` on that job's `rust-checks` step. cargo-audit fails only on
  vulnerabilities (unmaintained and yanked crates are warnings) and does not
  read `deny.toml`.
- **The Linux release builds state no minimum glibc.** The `build` job asks
  `cargo zigbuild` for glibc 2.28 (the `.2.28` suffix on both `-gnu` targets),
  but `README.md` says nothing about it, so a user on an older system learns it
  from a loader error. Not checked against a built binary.
- **The crate `CONTRIBUTING.md` files predate the single workspace.** In
  `crates/sqeel-{config,core,tui}`, the setup clones a per-crate repository, and
  the release notes describe siblings taken from crates.io on a `"0.2"`
  requirement; they are workspace members with path dependencies here. The
  pre-push commands there are not affected.

## The second backlog, `backlog.md`

The repo root holds an older `backlog.md` beside this file. Fold what is still
open into this one and delete it. Open there, going by its own work entries:

- Perf 2026-08-10 finding 9 (`terminal.draw` runs under the state lock) and the
  `tmux_navigate` process spawn per keystroke.
- Unifying the `~/` expansion in `ex.rs` with `expand_tilde`, moving `TextInput`
  into sqeel-core for the add-connection fields, and the repeated `from_value`
  in `lsp.rs`: each needs a decision.
- The "Hardening" lists of the Review and Audit passes: fragile by design, not
  re-verified one by one.
- Perf 2026-08-06 finding 8: single-line reads still copy the whole buffer
  (`buffer_lines` in `crates/sqeel-tui/src/lib.rs`, for completions, `K` and
  go-to-definition).
- Part of Perf 2026-08-06 finding 4: `statement_ranges` in
  `crates/sqeel-core/src/highlight.rs` still parses cold.

Coverage gaps its passes recorded, to carry over too:

- No live MySQL or Postgres server was exercised, and the `sqls` binary was
  never run, so its position encoding and its publishing diagnostics on every
  `didChange` are assumptions.
- Not read: the colour tables in `theme.rs`, the bundled theme TOMLs, the
  tree-sitter grammar fixtures and `crates/sqeel-core/src/config.toml`; the
  `.github/` workflows were outside every pass.
- Not audited inside dependencies: the hjkl-lsp wire protocol beyond its size
  caps, hjkl-ex's command parsing, hjkl-anvil's installs and the render path of
  the hjkl editor crates.
- Not profiled: which of tree-sitter parsing, the block-range walk and the
  newline scans dominates on large buffers, or how often mouse-move events
  redraw.

Its "tests that race under plain `cargo test`" section was fixed by 32b3cf8;
drop it. Its "Cleared" lists (suspicions that were disproved) can stay in git
history.

## Dependencies

- **Replace chrono with jiff.** (2026-11-28.) The owner decided on 2026-12-22 to
  migrate before the next release, as far as it goes. sqeel-tui is on jiff. What
  keeps chrono in the tree:
  - **arrow** (`arrow-array`, `arrow-arith`, `arrow-cast`) requires chrono
    unconditionally and reaches the tree through duckdb, a default feature of
    sqeel-core.
  - **sqeel-core** decodes date and time columns through sqlx's `chrono` feature
    (`db.rs`). sqlx 0.9.1 has features for `chrono` and `time` only, none for
    jiff. Moving to `time` would gain nothing while arrow requires chrono.

  chrono can leave the tree once arrow no longer requires it (or duckdb goes)
  and sqeel-core decodes without it: through jiff, if sqlx gains support or
  through `jiff-sqlx`, which sqlx's FAQ points at (its sqlx version and database
  coverage are not checked, and it would be a new dependency, so the owner's
  call); through sqlx's `time` feature; or as text. `deny.toml` ignores
  RUSTSEC-2026-0543 (chrono is unmaintained, no vulnerability) until then.

- **`tree-sitter-sequel` and `hjkl-bonsai` have to agree on one `cc`.** Cargo
  resolves a single 1.x `cc` for every target in the graph. `tree-sitter-sequel`
  needs it as a build dependency and `hjkl-bonsai` needs it on MSVC targets for
  its grammar compiler. `tree-sitter-sequel` 0.3.13, the locked release, asks
  for `cc` 1.2.1 or later, so nothing holds `cc` back today. Earlier releases
  pinned it (`~1.2.1` in 0.3.11, `~1.0.90` before 0.3.7), and hjkl 0.41.7
  through 0.43.3 required `cc 1.4.6`, which no release of the grammar could
  resolve beside. If either side pins or raises it again, the workspace can stop
  resolving with "failed to select a version for `cc`".
  `cargo tree -i cc --target all` shows both requirements.

## Saved passwords and TLS in the TUI

The changelog's Known limitations for 0.8.0 states both to users. A fix is
planned for a later release, if the owner approves the dependencies.

- **No password reaches the OS keyring (since 0.4.17).** Only the test helpers
  (`install_mock_keyring` in sqeel-config's `lib.rs` and in sqeel-core's
  `state.rs` tests) call `keyring_core::set_default_store`, so every
  `keyring_core::Entry::new` fails outside tests. The fallback in
  `save_connection` then writes `url`, not the `password` argument: a password
  from the form's Password field is dropped, and moving one there from the URL
  deletes it. `status_message` is never drawn by sqeel-tui, so the "password in
  URL" warning in `save_new_connection` is not seen (nor is the delete
  confirmation that `delete_selected_connection` sets the same way).
  `migrate_connection_to_keyring` always returns `KeyringFailed`.
- **What a fix needs:** a store crate per OS (Keychain on macOS, Credential
  Manager on Windows, Secret Service or keyutils on Linux), registered with
  `set_default_store` when the binary starts, which is a new dependency and so
  the owner's call; a fallback that keeps the Password field's value; and the
  form hint, the README's Connections section and the doc comments on
  `save_connection` brought in line.
- **TLS:** `connect_and_spawn` calls `DbConnection::connect(url, None)`;
  `build_tls_config` returns `None` for `Full` with no certificate paths, so
  that choice verifies nothing even with `-e`; `write_sqls_config` passes `sqls`
  no TLS settings, and drops a MySQL URL's parameters, so that connection is
  unencrypted. A fix for `sqls` has to set the Go driver's own `tls` option in
  the DSN; forwarding `ssl-mode` won't work. No dependency is needed for these.

## Terminal tests that prove less than they say

Found while fixing the pty harness (2026-12-22), in
`apps/sqeel/tests/pty_harness/smoke.rs`. Each needs a string that only the
result being tested puts on screen, such as `Results (N rows)`, which the
renderer uses for a single result tab.

- `null_cells_render_as_null_sentinel` waits for `nothing` and checks for
  `NULL`. Both are in the SQL it typed, so it passes with no grid drawn.
- `run_statement_under_cursor_via_search` waits for `bob@example.com`, which the
  seed run before it already shows, so it passes if the second run never starts.
- `destructive_guard_covers_run_all_batch` ends by counting the remaining rows
  but never checks that the count is 0. Its `DELETE OK` check is the only sign
  that the DELETE ran.

## Stale docs and a dead file

Not fixed yet; each checked in the tree.

- The `README.md` Build section clones with `--recurse-submodules`, and the
  repository has no `.gitmodules`.
- The `README.md` Contributing section links a root `CONTRIBUTING.md` that does
  not exist.
- `crates/sqeel-core/src/config.toml` is a shorter, older copy of the config
  defaults. Its header says it is bundled with `include_str!()`, but nothing in
  sqeel-core includes it; the file that is read is
  `crates/sqeel-config/src/config.toml`.
- The "Resolved paths" comment in `crates/sqeel-config/src/config.toml` gives
  native macOS and Windows directories, while `config_dir` in sqeel-config
  resolves `$XDG_CONFIG_HOME/sqeel` (default `~/.config/sqeel`) on every
  platform.

## Considered and declined

- **Calling `hjkl_bonsai::install_mimalloc_allocator`.** hjkl's own `main` calls
  it first thing to route tree-sitter's C allocations through mimalloc; hjkl
  measured about 8% off a cold parse of a 100 KB file. sqeel does not call it,
  so tree-sitter uses libc's allocator, which is safe. Opting in means calling
  it before any tree-sitter use and before any thread starts, i.e. as the first
  statement of `main`; it was left out of the hjkl 0.43.4 upgrade because the
  gain is unmeasured for sqeel's small SQL buffers.
