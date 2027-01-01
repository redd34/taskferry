<!-- What changes, and why. Link the issue if there is one. -->

## Checklist

See [CONTRIBUTING.md](../CONTRIBUTING.md).

- [ ] `./scripts/verify.sh` passes (`SKIP_AOT=1` is fine while iterating; CI runs all of it)
- [ ] `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` are clean
- [ ] A bug fix has a regression test where feasible, and a row in `docs/BUGS.md`
- [ ] User-visible changes have a line in `CHANGELOG.md` under "Unreleased"
- [ ] New `unsafe` blocks (Rust and C#) have a `// SAFETY:` comment; structs crossing the boundary have layout assertions on both sides
- [ ] Changes to the `README.md` / `docs/GETTING_STARTED.md` example are the same in both files (`./scripts/check-docs.sh`)
- [ ] The ABI version, the manifest version and symbol names are unchanged, or this is for a minor release and says so
