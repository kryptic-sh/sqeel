# Decide whether CSV output escapes formula cells

2026-08-10

A cell that starts with `=`, `+`, `-` or `@` is written as it is, by headless
`--format csv` and by `:export csv`. A spreadsheet that opens the file can run
such text from the database as a formula.

- **Leave cells as they are** and record that in [declined.md](../declined.md):
  the output is the data.
- **Prefix such cells** (usually with `'`) in both CSV writers.
- **Prefix behind a flag or config key.**

Recommendation: leave them. A prefix also changes negative numbers and whatever
a script reads from `-e`. This is a recommendation, not an answer.
