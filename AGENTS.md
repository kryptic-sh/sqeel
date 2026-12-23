# Repository instructions

sqeel is a vim-modal SQL client for the terminal (MySQL, PostgreSQL, SQLite,
DuckDB), a Rust workspace built on the hjkl crates; see [README.md](README.md).
Open work is in [docs/backlog.md](docs/backlog.md) (the root `backlog.md` is an
older one, waiting to be folded into it), and plans go in `docs/plan/`.

<!-- org-rules:start -->
<!-- This block comes from kryptic-sh/template: edit it there, not here. -->

## Organisation rules

These rules are for everyone who changes a kryptic-sh repository, people and
agents alike. Text outside the two `org-rules` markers adds to them; where it
says otherwise, it wins for that repository. Where a rule names a Rust
construct, other languages use their equivalent.

### File size

- Keep one responsibility per file. Size is the signal to look for a second one;
  the seam, not the line count, decides the split.
- Count production and test lines apart: inline tests can double a file.
- Production code: comfortable under about 500 lines, fine up to about 1,000
  with one responsibility. From there, look for a second one; past about 1,500,
  split it. At any size, split once you can name a second responsibility.
- Tests: split a test file past about 3,000 lines by feature area into a
  directory of modules, with the shared harness in its own module.
- A split-out test file defaults to `<module>/tests.rs`
  (`#[cfg(test)] mod tests;`). A repository already using `<module>_tests.rs`
  keeps that. One style per repository.
- Split a long function at its steps, whatever the size of its file.
- Exempt: lookup tables, an enum that must stay whole, purely declarative lists.
- Put new code in the module it belongs to. A change that would push production
  code past about 1,500 lines or a test file past about 3,000, or give a file a
  second responsibility, puts the new code in its own module; the reviewer sends
  it back like any other nit.

### Finding a seam

- Read the whole file and list its responsibilities first.
- Good seams: one format, protocol, backend, OS, screen or command; a type with
  its `impl`; a piece of state with its methods; the phases of a function.
- Name a module for what it owns, in one or two words, and give it a short `//!`
  doc. A name like "part 2", "misc" or "utils", or a doc that needs "and also",
  means it is not a seam.
- Keep a big struct in the parent module and give each child module its own
  `impl` block for it.
- Cut at a step with few inputs and one result. Keep together only code that has
  no such cut.

### Splitting is a move

- One move or one cut per commit. A move changes no behaviour, renames nothing,
  reorders nothing and fixes no wording beyond the references it makes wrong.
- Move by script or by line range; never retype code.
- Re-export from the old path, and widen visibility no further than the crate:
  `pub(super)`, `pub(crate)`, or `pub` in a private module, as
  `redundant_pub_crate` asks.
- A refactor that a move needs lands before it, on its own. A long function
  moves whole and is cut afterwards, in a commit of its own.
- A refactor already planned in `docs/plan/` goes before new work in its area,
  so nothing is tested twice.
- Plan a split of several files in `docs/plan/` first, with one source file per
  slice. A single split needs no plan file.
- Agree with whoever has open work in the file: they land it, or park it, or the
  split is a script that can be rerun after them, driven by item names and
  stopping at any item it does not know.

Prove that it is only a move:

- Compare old and new lines. Only these may differ: `mod` and `use` lines,
  module docs, `impl` headers and the attributes copied to a split `impl`,
  visibility, braces, formatter wraps, and the references that the move makes
  wrong (listed below).
- List the tests before and after: the same function names, duplicates counted,
  since a forgotten `mod x;` drops tests and the run stays green. Leave module
  paths out, as a move can change them, and update every exact-name filter.
- The reviewer repeats the line comparison with a script, shown first to catch a
  planted change.

A cut is not a move and has its own proof: the reviewer puts the pieces back in
place and compares them with the old function.

Check what a move breaks silently:

- `include_str!` and `#[path]`, which resolve relative to the file;
- `module_path!`, `file!`, log targets and profiler sites, which follow the
  code;
- `cfg` attributes and comments left on the wrong item;
- tests and CI filters that read source or test names by path;
- docs that name the old file, and comments that say "above" or "below".

Lint each step on every OS the moved code is gated for, where the machine can;
where it cannot, say it is unchecked and let CI decide before it lands. Run the
full build, lint and tests on the final tree before any of it reaches the
default branch, with splits that are in flight together combined on one branch
first. Tests that need special hardware may follow the landing when the owner
says so.

### Rust

Rust code is always idiomatic.

- Write code that rustfmt and clippy leave alone, and follow the Rust API
  Guidelines. Use the newest stable edition the MSRV allows.
- The shared clippy lints go in `[workspace.lints.clippy]`, with
  `lints.workspace = true` in each member (`[lints.clippy]` for a single crate),
  beside any the repository adds: `deny` for `or_fun_call` and
  `unused_peekable`; `warn` for `assigning_clones`, `format_push_string`,
  `manual_let_else`, `map_unwrap_or`, `use_self` and `redundant_pub_crate`. An
  existing repository turns them on in a refactor of its own that fixes what
  they find.
- Silence a lint only on the smallest item, with
  `#[expect(lint, reason = "…")]`. Use `#[allow]`, with a reason, only where the
  lint fires in some builds and not others (a platform, a feature, tests).
- A library meant for other projects returns a typed error that implements
  `Error` and keeps its `source`, with the derive the project already uses. A
  binary, and a crate that exists only for its own app, may use `anyhow`.
- Propagate with `?`, adding context. Discard a `Result` only where it cannot
  fail (`write!` into a `String`) or nothing can act on the failure (cleanup in
  `Drop`, a send to a receiver that is gone), and say why where it isn't
  obvious.
- No `unwrap`, `expect`, `panic!` or panicking index on anything that comes from
  input, files, the network or the OS. `expect("why this cannot fail")` is for
  invariants. Tests and build scripts may unwrap.
- Types carry the rules: an enum instead of several `bool`s or a magic value, a
  newtype for an ID or a unit, `Option` instead of a sentinel. Leave `_` out of
  a match on your own enum where a new variant needs a decision.
- Borrow in parameters (`&str`, `&[T]`, `&Path`) unless the function keeps the
  value, and don't clone to quiet the borrow checker.
- Paths, and environment values that hold one, are `Path` and `OsStr`, not
  `String`.
- Implement standard traits instead of home-made methods (`From`, `TryFrom`,
  `FromStr`, `Display`, `Default`, `Iterator`). Conversions are `as_`, `to_` or
  `into_`, and getters have no `get_`.
- Clean up in `Drop`, which neither fails nor panics; a close that can fail is
  also a method.
- Use `let … else`, `matches!` and iterator chains where they read more simply,
  and a plain loop where they don't.
- Where `std` is available, use `LazyLock` and `OnceLock` rather than a crate.
  No `static mut`.
- `unsafe` goes in the smallest block, with a `// SAFETY:` comment, behind a
  safe function that enforces its conditions. Where none can, an `unsafe fn`
  documents them under `# Safety`.
- Hold no blocking lock across `.await`, and make no blocking call in async
  code.
- Items in a library's public API have `///` docs, with `# Errors`, `# Panics`
  and `# Safety` where they apply.
- One module file style per repository: `x.rs` or `x/mod.rs`, except shared
  helpers under `tests/`, which need `mod.rs`.
- Existing code that breaks these rules is fixed where a change touches it, and
  otherwise by a refactor plan, never mixed into a move.

### Naming

Name new things the way the code and config around them already are. A name
fixed from outside, by another tool, a format or a protocol, keeps its spelling
(`HOME`, `CARGO_*`, the flags of a tool being matched). Where the surrounding
names and these rules differ, these rules win, unless the repository's own
section says otherwise. These rules, and the shader names below, bind existing
names too: before 1.0, one that breaks them is renamed, by a refactor plan or
when its area is worked on. From 1.0 on, an existing public name changes only in
a breaking release.

- Rust: `snake_case` functions and modules, `CamelCase` types,
  `SCREAMING_SNAKE_CASE` constants.
- A test is a sentence stating the property, so a failure reads as the broken
  claim (`a_short_table_is_refused`), never `test_…`. A runner that needs the
  prefix (Python's `unittest`) gets it, and vendored or forked code keeps its
  upstream names.
- A bare number that holds a duration or size names its unit (`_secs`,
  `_bytes`); a typed value such as `Duration` needs none.
- Constants: `DEFAULT_<KEY>` for a key's default, `*_MAX_BYTES`,
  `*_RETRY_DELAY`, `*_CAPACITY`. No bare `CAP` or `LIMIT` for something with a
  unit.
- Config keys: flat `snake_case`, grouped by a family prefix (`retention_*`),
  with a table for a structured or repeatable value. A repository with dotted
  keys keeps them. A ceiling is `max_*`, but a family prefix wins
  (`retention_keep_recent` is a count without it). A boolean states the
  positive; the negation lives in the CLI (`--no-…`).
- Environment variables: every variable the project defines carries its prefix,
  without exception, test knobs, probes and scripts included.
- CLI flags: a flag for a config key is that key in kebab-case. A repeatable
  flag is singular, even where its key is plural.
- Docs: `docs/<kebab-topic>.md`. A plan is `docs/plan/NN-kebab-name.md`,
  numbered in build order.
- A branch handed between machines is `<machine>/<slice>`.
- A rename gets its own commit and, where users can see it, a `Breaking` entry
  with the old and the new name. Before 1.0 it keeps no alias.

### Shaders

For repositories that have them.

- Name a shader for its operation or purpose first, then its variant suffixes,
  with one spelling for each variant across a family.
- An experimental variant puts `exp_` in front of that name and is off by
  default.
- Name an include for its topic.
- Where the language has no namespaces, a helper function carries its domain as
  a prefix (`rope_sincos`).
- Variants share one body, built with defines or the language's own mechanism,
  not copied files. Where the build needs each artifact to be one self-contained
  source, a copy is allowed only with a test that fails when it drifts from its
  original.
- A change aimed at one variant shows that the others compile to the same
  output, or pass their own checks.
- The line limits under "File size" do not apply to a shader body. Split one
  only when one build can no longer be followed through its conditionals.

### Docs

- `docs/backlog.md` holds open work, open decisions, and what was settled or
  declined with the reason. Delete an entry when it ships, name symbols rather
  than line numbers, and state the evidence.
- Plans live in `docs/plan/`, listed in `docs/plan/00-index.md`. Delete a plan
  when it ships: leftovers go to the backlog, what it established to the doc
  that owns the topic, and its index line is marked done.
- Update every doc that describes what a change touched, in the same commit.
- A move changes no wording beyond the references it makes wrong, and lands
  apart from content edits.
- Never cite a file that is not in the repository, such as a log, script or
  capture on one machine: put what it showed in the doc. A path the software
  itself uses and a public upstream source are fine.
- Run markdown through prettier.

### Changes

- One person or agent writes a change and another reviews it, until there are no
  blockers and no nits. One independent review is the minimum; a repository may
  ask for two.
- History stays linear: land by rebase, squash or fast-forward, with no merge
  commits, and delete the branch once it is in. A fork may merge its upstream.
- A fix comes with a test that has been seen to fail without it.
- Fix every site with the same defect: search for the pattern before committing.
- Comments say why. Measurements and history go in commit messages and the
  changelog.
- Conventional Commits: `type(scope): subject`, aiming for 50 characters and
  never over 72, then a blank line and a body wrapped at 72 columns saying what
  changed and why.
- In a repository that keeps a changelog, a change users would notice adds its
  `CHANGELOG.md` entry under `[Unreleased]` in the same change, naming what
  changed. A changed public API goes under `Breaking`.
- A new dependency is the owner's decision. Check first what the project already
  provides.

<!-- org-rules:end -->

## This project

- Workspace: `crates/sqeel-config` (config and saved connections),
  `crates/sqeel-core` (database drivers, state, LSP, highlighting),
  `crates/sqeel-tui` (ratatui front end), `apps/sqeel` (CLI, headless `-e`).
- What CI runs (`.github/workflows/ci.yml`, stable, `RUSTFLAGS="-D warnings"`);
  fmt, deny and machete run on Linux only, the last line on Windows only:

  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --locked --all-features -- -D warnings
  cargo build --workspace --locked --all-features
  cargo nextest run --workspace --locked --all-features --no-fail-fast
  cargo test --doc --workspace --locked --all-features
  cargo build --workspace --examples --all-features
  cargo deny --all-features check && cargo machete
  cargo run --locked -q -- --completions powershell  # output is then loaded
  ```

- Pushes to `main` also run every target's release build and `rehearse-release`.
  A newer push cancels that run: push nothing between a bump commit and its tag.
- Database tests use SQLite and in-memory DuckDB. CI starts no MySQL or Postgres
  server (their TLS tests dial a closed port).
- Tests that load the SQL grammar share one cache directory, so
  `.config/nextest.toml` runs `sqeel-core` and `sqeel-tui` tests one at a time.
- CI alone compiles other OSes' `cfg` arms (`apps/sqeel/tests/e2e.rs` is Unix
  only), and no CI job compiles the `not(feature = "duckdb")` arms.
- Passwords: keep files that can hold one owner-only on Unix (`write_private`,
  or `create_new` 0600 in a temp dir). Only the binary registers a keyring,
  never under `--sandbox`. Call it through `keyring_call`, with no `AppState`
  lock held; tests use the `keyring_core` mock. TUI TLS is broken: read
  [the backlog entry](docs/backlog.md#tls-in-the-tui) first.
- `--sandbox` spares sqeel's config and data, not `:Anvil`'s real tool store.
- Env prefix `SQEEL_` (`E2E_SETTLE_MS` predates the rule). Config keys are flat
  `snake_case` under a table (`[editor]`); defaults live in
  `crates/sqeel-config/src/config.toml`, and unknown keys are an error.
- `hjkl-*` dependencies are pinned to one version (`hjkl-anvil` by the lockfile
  only): move them together.
- Changelog entries go in the root `CHANGELOG.md`; a public API change also adds
  its crate's entry in the same change. Exception to the org rule: breaking
  entries start with `**Breaking:**` under `Changed` or `Removed`.
