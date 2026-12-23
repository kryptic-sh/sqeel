# Backlog

Open work only, one line per item: its title, linked to its file in this
directory, and its issue number if it has one. The commit that closes an item
deletes its file and its line.

## Waiting on the owner

- [Decide whether CSV output escapes formula cells](csv-formula-cells.md)
- [Decide what query history restores and records](history-recall.md)
- [Settle where the publish secrets live](publish-secrets-home.md)
- [Give the refactor its go-ahead and answer its questions](refactor-plan-decisions.md)

## Next

- [Stop `Ctrl+N` and `Ctrl+P` losing the editor's text](ctrl-n-empties-buffer.md)

## Queries, files and the terminal UI

- [Copy and parse less of the buffer and LSP responses](buffer-copies-and-cold-parses.md)
- [Unify the `~/` expansion and the caret arithmetic](duplicated-tilde-and-caret-code.md)
- [Drop keys typed while sqeel waits for the keyring at startup](keys-typed-during-startup-keyring-wait.md)
- [Small bugs in connecting and running statements](query-bugs.md)
- [Small bugs in result, session and export files](saved-file-bugs.md)
- [Small bugs in yanks, completion and diagnostic underlines](tui-small-bugs.md)
- [Bound large reads and stop startup and lock panics](unbounded-reads-and-panics.md)
- [Show the warnings that nothing prints](warnings-are-dropped.md)

## Tests and review

- [Test the `sqls` handover and a racing connection edit](connect-path-test-gaps.md)
- [Run sqeel against real servers, `sqls` and a keyring](live-services-never-run.md)
- [Make three terminal tests prove what they claim](pty-tests-prove-too-little.md)
- [Review what the whole-codebase passes skipped](review-coverage-gaps.md)

## Dependencies

- [Remove chrono once arrow and sqlx allow it](chrono-out-of-the-tree.md)
- [Take hjkl 0.48.0 and vt100 0.18.1](hjkl-and-vt100-majors.md)

## CI and release

- [Add cargo-audit to CI](ci-cargo-audit.md)
- [Scope PR CI runs to the jobs a change needs](ci-scope-pr-runs.md)
- [State the Linux release builds' minimum glibc](linux-glibc-floor.md)

## Docs

- [Fix stale docs and delete a dead config file](stale-docs-and-dead-config.md)
