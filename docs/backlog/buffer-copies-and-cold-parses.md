# Copy and parse less of the buffer and LSP responses

2026-08-06

- `buffer_lines` copies every line to serve one row: for completions on a
  content change, for `K` and for go-to-definition (`run_loop`).
- `statement_ranges` in `crates/sqeel-core/src/highlight.rs` parses the whole
  buffer from cold on every run, though the `Highlighter` keeps an incremental
  tree of it (the run-all syntax check already uses that tree).
- `crates/sqeel-core/src/lsp.rs` clones an LSP response
  (`from_value(result.clone())`) for each type it tries before the last.
  serde_json deserializes from a borrowed `&Value`
  (`GotoDefinitionResponse::deserialize(&result)`, and so for the others), with
  no clone and no dispatch on the response's shape.

Not profiled: what dominates a highlight pass on a large buffer, and how often
mouse movement redraws.
