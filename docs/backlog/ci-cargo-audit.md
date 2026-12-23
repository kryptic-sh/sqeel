# Add cargo-audit to CI

2026-11-28

The owner wants every kryptic-sh repository we own to run both cargo-deny and
cargo-audit. This one runs cargo-deny only: set `audit: "true"` on the
`rust-checks` step of the `linux` job in `.github/workflows/ci.yml`. cargo-audit
fails only on vulnerabilities (unmaintained and yanked crates are warnings) and
does not read `deny.toml`.
