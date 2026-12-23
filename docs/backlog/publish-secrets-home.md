# Settle where the publish secrets live

2026-12-14

`publish-crates`, `aur-bin`, `brew-tap` and `scoop-bucket` in `ci.yml` read
`CARGO_REGISTRY_TOKEN`, `AUR_SSH_KEY`, `BREW_SSH_KEY` and `SCOOP_SSH_KEY` from
the organisation: the `release` environment has a `v*` tag policy and no
secrets, and the repository has none (`gh api`, 2026-12-24). Two recorded
decisions contradict each other, so this is neither decided nor done.

- **Move them into the `release` environment** (decided 2026-12-13; the actions
  repository's backlog, "Publish secrets move into each repo's `release`
  environment", which names sqeel): only a job that names the environment reads
  an environment secret. The owner sets each with
  `gh secret set <NAME> --env release -R kryptic-sh/sqeel`, and the comment
  above `aur-bin` in `ci.yml` is rewritten to match. Deleting or narrowing the
  organisation's copies is a separate step that needs the owner's go-ahead.
- **Keep them on the organisation** (decided 2026-12-18, recorded in hudr's
  commit `a71864d`): keys are rotated in one place for all kryptic-sh
  repositories.

No recommendation: the owner is asked once for all repositories.
