# Scope PR CI runs to the jobs a change needs

2026-11-28

Asked by the owner: run only the jobs whose inputs changed. Not started. A pull
request skips `preflight`, `build` and `rehearse-release`, and runs `linux`,
`windows` and `macos` whatever it touches; no workflow filters by path.

Without a new dependency: a first job lists the changed files against the base
(`git diff --name-only`) and maps them to jobs, and the others read its outputs
in their `if:`. Changes to `.github/`, the lockfile or the toolchain pin select
everything, and a changed crate selects its reverse dependencies. A path-filter
action such as `dorny/paths-filter` would be a new dependency, the owner's call.

Keep: pushes to `main`, tags and manual runs still run everything. A skipped job
says why in the run summary. `ci-result` is already the one summary check, with
an `allow-skipped` list: a newly skippable job must join it.
