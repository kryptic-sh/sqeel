# Give the refactor its go-ahead and answer its questions

2026-12-24

The [refactor plan](../plan/refactor.md) starts no slice until the owner says
so. Waiting on the owner:

- the go-ahead to start;
- when to take hjkl 0.48.0, and with it `ttyr` as a dependency;
- whether typed errors use `thiserror`;
- whether to remove the `--debug` flag, which does nothing;
- what `keybindings` does with a value other than `"vim"`;
- whether to drop the old `[ui]` theme format.

The options and a recommendation for each are under
[Decisions for the owner](../plan/refactor.md#decisions-for-the-owner).
