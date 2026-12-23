# Write a refactor plan: file sizes, seams and names

2026-12-23

Asked by the owner. `AGENTS.md` carries the organisation's rules on file size,
seams, splitting and naming. Write the plan that brings this repository in line
with them, as `docs/plan/NN-file-splits.md`, listed in
[the plans](../plan/README.md). No split starts before the plan is reviewed.

Past the limits (over 1,500 production or 3,000 test lines), measured at
`0ac92fe` with inline `#[cfg(test)]` items counted as tests:

| File                             | Production | Tests |
| -------------------------------- | ---------- | ----- |
| `crates/sqeel-tui/src/lib.rs`    | 4,333      | 1,450 |
| `crates/sqeel-core/src/state.rs` | 4,243      | 2,511 |
| `crates/sqeel-tui/src/render.rs` | 3,755      | 275   |
| `crates/sqeel-core/src/db.rs`    | 1,636      | 443   |

Between 1,000 and 1,500 production lines, to check for a second responsibility:
`apps/sqeel/src/bin/sqeel.rs` (1,472) and `crates/sqeel-core/src/highlight.rs`
(1,200).

The plan needs:

- **Seams.** Read each file whole and list its responsibilities; name each new
  module for what it owns. The line counts say where to look, not where to cut.
- **Long functions** that need cutting at their steps, whatever their file's
  size (not measured yet).
- **Names** that break the naming rules, from a read of the config keys,
  environment variables, CLI flags, constants, tests and modules (not checked
  yet). Each rename is a commit of its own.
- **Order:** one slice per file, set against other open plans and branches that
  touch the same files.
