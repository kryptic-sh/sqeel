# State the Linux release builds' minimum glibc

2026-12-22

The `build` job in `ci.yml` asks `cargo zigbuild` for glibc 2.28 (the `.2.28`
suffix on both `-gnu` targets), but `README.md` does not say so, and a user on
an older system learns it from a loader error. Not checked against a built
binary.
