# Backlog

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

- **Unverified until the next tag: the release jobs now run on the shared
  actions.** The Alpine job (`alpine`), the crates.io publish (`publish-crates`)
  and the release notes (`github-release`) call `kryptic-sh/actions`;
  `rehearse-release` runs the `github-release`, `crates-publish` and
  `alpine-apk` dry runs on every push to `main`, and `preflight` checks the tag
  against the workspace version before `build`. Only a tag run proves them, and
  tags cannot be moved. The next release is the proof, checked by hand (the
  `.apk` is on the release, the notes are the changelog section, the four crates
  are on crates.io) until a `release-verify` action exists. Checked locally: the
  generated APKBUILD installs the same paths as the deleted
  `pkg/alpine/APKBUILD.in`, and `crates-publish`'s dry run lists the same four
  crates in the old loop's order. The `crates-publish` problem of v0.3.0 (cargo
  packs the commit sha and `Cargo.lock` into every `.crate`, so a published
  version never matched its checksum) is fixed since v0.4.0, and the workflow
  now pins v0.6.4 by commit: a crate whose contents are unchanged is skipped
  with a notice, and a changed-but-unbumped crate fails in a real run. In a dry
  run it fails only on a release candidate, a commit where a crate already on
  crates.io has no entry at this tree's version; otherwise (between cuts, or
  with a crate never published) it only warns, and the unpublished crates are
  not rehearsed while a published one has changed. **Owner's decision, not yet
  done:** sqeel-config, sqeel-core and sqeel-tui move to
  `version.workspace = true`, in the next release cut's bump commit and not
  before. A version-only change between cuts makes `rehearse-release` fail on
  `main`: the libraries become unpublished 0.7.1 (a release candidate), and the
  published `sqeel` 0.7.1 then differs from its upload, since its `Cargo.toml`
  requirements on them changed. In the cut the bump makes all four crates
  unpublished versions, so it must publish all four (internal requirements move
  to the new minor with it), and lands green.
- **Unverified until the next tag: the AUR, Homebrew and Scoop jobs now run on
  the shared actions.** `aur-bin`, `brew-tap` and `scoop-bucket` call the
  actions of the same names (generated mode, no templates), and only a tag run
  proves a real publish. `rehearse-release` dry-runs all three on `main`
  whenever the current version's release exists (it reads that release's
  `.sha256` files): they run on every push to `main` except between a bump
  commit and its tag, where the release does not exist yet and they skip with a
  notice. Checked by hand before the switch (2026-09-21, against v0.7.0): the
  Scoop manifest's hash matched the Windows zip, `sqeel.exe` sits at the zip's
  root and runs, and the `autoupdate` URL resolved to the same zip. The org
  secret `SCOOP_SSH_KEY` is granted to this repo (the organization-secrets API
  listed it), as it is for krypt, whose Scoop job publishes. The `deny` job
  still runs `EmbarkStudios/cargo-deny-action@v2` rather than the shared
  `cargo-deny` action, which pins cargo-deny 0.22.3: switch once `deny.toml` is
  checked against that version.
- **Move the package-channel SSH keys into the `release` environment (owner sets
  the secrets).** `aur-bin`, `brew-tap` and `scoop-bucket` run in the `release`
  environment and read `secrets.AUR_SSH_KEY`, `secrets.BREW_SSH_KEY` and
  `secrets.SCOOP_SSH_KEY`, but those are org secrets today: the GitHub API
  (names only, 2026-12-14) shows the `release` environment holds none, so the
  environment gates the jobs without holding their keys. The owner creates the
  three as `release` environment secrets; the workflow needs no change for the
  keys to resolve. The same change must drop the "an org secret today" wording
  from the comment above `aur-bin` in `.github/workflows/ci.yml`.
- **Add a cargo-audit job to CI.** (2026-11-28.) The owner wants every
  kryptic-sh repo we own to run both cargo-deny and cargo-audit in CI. This one
  runs cargo-deny (`.github/workflows/ci.yml`) but has no cargo-audit job. lyr's
  `.github/workflows/ci.yml` is the model: an `audit` job on `ubuntu-latest`
  that installs `cargo-audit` with `taiki-e/install-action@v2` and runs plain
  `cargo audit`, which fails only on vulnerabilities (unmaintained and yanked
  crates are warnings). Related: cargo-deny went red here on 2026-11-23 on
  RUSTSEC-2026-0543 (chrono unmaintained, no fix; jiff or time recommended). lyr
  ignores that ID in `deny.toml` with a reason until it moves off chrono.

## Dependencies

- **Replace chrono with jiff.** (2026-11-28.) **Needs the owner's final decision
  and discussion; nothing is changed until then.** RUSTSEC-2026-0543
  (2026-09-14) marks every chrono version unmaintained, with no patched release.
  Its maintainer soft-deprecated chrono and chrono-tz in chronotope/chrono#1768
  and recommends jiff (1.0 since; the advisory waited for it); the advisory also
  lists `time`. kryptic-sh/lyr is moving to jiff on the owner's call
  (2026-11-28); kryptic-sh/infr dropped chrono for the C library's `strftime`
  instead, since it used one function. Here chrono is used two ways. sqeel-tui
  stamps a file name with `chrono::Utc::now().format(..)` (`ex.rs`), which jiff
  covers. sqeel-core decodes date and time columns through sqlx's `chrono`
  feature (`db.rs`,
  `try_get::<chrono::NaiveDate | NaiveTime | NaiveDateTime | DateTime<Utc>>`),
  and sqlx 0.9 has no jiff support, only `chrono` and `time`. So dropping chrono
  here means sqlx's `time` feature for the decoding (or decoding those columns
  as text), plus jiff or `time` for the stamp; jiff alone cannot do it. The
  question is which, or whether to keep chrono with an ignore until sqlx
  supports jiff.

  `deny.toml` now ignores RUSTSEC-2026-0543, and the ignore must go when chrono
  leaves the tree. Arrow (`arrow-array`, `arrow-arith`, `arrow-cast`) requires
  chrono unconditionally and reaches the tree through duckdb, a default feature
  of sqeel-core, while sqlx uses chrono only through sqeel's own `chrono`
  feature. So replacing sqeel's own uses, including moving sqlx to its `time`
  feature, still leaves chrono in the tree while duckdb is enabled, and the
  ignore stays until then.

- **`tree-sitter-sequel` and `hjkl-bonsai` have to agree on one `cc`.** Cargo
  resolves a single 1.x `cc` for every target in the graph. `tree-sitter-sequel`
  pins it as a build dependency (`~1.2.1` in 0.3.11, `~1.0.90` before 0.3.7),
  and `hjkl-bonsai` needs it on MSVC targets for its grammar compiler. hjkl
  0.41.7 through 0.43.3 required `cc 1.4.6`, so no `tree-sitter-sequel` release
  could resolve beside them; hjkl 0.43.4 lowered the floor to `1.2.1`. If either
  side moves its requirement again, the workspace stops resolving with "failed
  to select a version for `cc`". `cargo tree -i cc --target all` shows both
  requirements.

- **`deny.toml` ignores RUSTSEC-2026-0459 (bundled SQLite before 3.54.0).**
  SQLite can return uninitialized page-cache memory for a database opened beside
  a crafted `-wal` file whose page size differs. sqeel bundles SQLite through
  `sqlx`'s `sqlite` feature (`sqlite-bundled`) and opens database files the user
  names, so the advisory does apply when a file came from someone untrusted. The
  fix is `libsqlite3-sys` 0.39, but `sqlx-sqlite` 0.9.0, the latest `sqlx`
  (checked 2026-11-17), requires `>=0.30.1, <0.38.0`, so nothing resolves to it.
  Drop the ignore when a `sqlx` release accepts 0.39
  (`cargo tree -i libsqlite3-sys --all-features` then shows 0.39). Not taken:
  moving to `sqlite-unbundled`, which links the system SQLite and changes what
  the release binaries need at run time.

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

## Considered and declined

- **Calling `hjkl_bonsai::install_mimalloc_allocator`.** hjkl's own `main` calls
  it first thing to route tree-sitter's C allocations through mimalloc; hjkl
  measured about 8% off a cold parse of a 100 KB file. sqeel does not call it,
  so tree-sitter uses libc's allocator, which is safe. Opting in means calling
  it before any tree-sitter use and before any thread starts, i.e. as the first
  statement of `main`; it was left out of the hjkl 0.43.4 upgrade because the
  gain is unmeasured for sqeel's small SQL buffers.
