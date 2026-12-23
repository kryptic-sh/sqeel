# Dependencies

## The SQL grammar and `hjkl-bonsai` share one `cc`

Cargo resolves a single 1.x `cc` for every target in the graph.
`tree-sitter-sequel` needs it as a build dependency, and `hjkl-bonsai` needs it
on MSVC targets for its grammar compiler. The releases locked on 2026-12-24
(`tree-sitter-sequel` 0.3.13 and `hjkl-bonsai` 0.43.4) both ask for 1.2.1 or
later, so neither holds `cc` back.

If either side pins or raises it, the workspace can stop resolving with "failed
to select a version for `cc`". hjkl 0.41.7 through 0.43.3 required `cc` 1.4.6,
which no release of the grammar resolved beside (`04cf454`). The grammar has
pinned it too: `~1.0.90` before 0.3.7, then `~1.2.1` up to 0.3.11.
`cargo tree -i cc --target all` shows both requirements.

## tree-sitter keeps libc's allocator

`hjkl_bonsai::install_mimalloc_allocator` routes tree-sitter's C allocations
through mimalloc; its docs give about 8% off a cold parse of a 100 KB source
file. sqeel does not call it. It was left out of the hjkl 0.43.4 upgrade because
the gain is unmeasured for sqeel's small SQL buffers. Adding it means calling it
as the first statement of `main`, before any tree-sitter use and before any
thread starts.
