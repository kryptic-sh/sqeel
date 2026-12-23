# Review what the whole-codebase passes skipped

2026-08-06

The August 2026 review, security, tidy and performance passes did not read:

- the colour tables in `crates/sqeel-tui/src/theme.rs` and the theme files in
  `crates/sqeel-tui/themes/`;
- the test modules of `sqeel-core` and `sqeel-tui`, for cleanups (they were only
  searched for symbol use);
- in dependencies: hjkl-bonsai's internals, the hjkl-lsp wire protocol beyond
  its size caps, how hjkl-ex parses a command before sqeel's arms see it,
  hjkl-anvil's installs and the render path of the hjkl editor crates.
