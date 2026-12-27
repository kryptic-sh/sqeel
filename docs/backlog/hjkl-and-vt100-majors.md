# Take hjkl 0.49.0 and vt100 0.18.1

2026-12-24

Two major updates are waiting, each a change of its own.

- **`hjkl-*` 0.43.4 to 0.49.0.** Move the pins in the `sqeel-config`,
  `sqeel-core` and `sqeel-tui` manifests together, and `hjkl-anvil` through the
  lockfile. Dependabot's open pull requests (#141 to #149) each move one crate
  to 0.47.0. Read [dependencies.md](../dependencies.md) first. hjkl 0.46.0 moved
  from crossterm to ttyr, so `sqeel-tui`'s key and mouse handling moves with it.
  0.49.0 also changes `hjkl_ex::ExEffect::Save` and `SaveAs`, which `sqeel-tui`
  matches. The [refactor plan](../plan/refactor.md) says when.
- **`vt100` 0.16 to 0.18.1,** a dev-dependency of `apps/sqeel`, used by the
  terminal test harness.
