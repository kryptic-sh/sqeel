# Show the warnings that nothing prints

2026-12-24

sqeel reports some failures only through `tracing::warn!`, and no crate installs
a subscriber, so nobody sees them. Among them: a `.pgpass` skipped for its
permissions (`load_pgpass_from`), a SQL grammar that failed to load
(`sql_grammar`, which leaves the editor uncoloured), an old `[ui]` theme or an
unknown theme attribute (`theme.rs`), and a failed session save.
`git grep -n 'tracing::warn!'` lists them.

Either turn the ones a user can act on into toasts, or install a subscriber that
writes to a file, which is a new dependency and the owner's call.
