# TODO

## P0 -- Pre-publish blockers

- [ ] Add missing Cargo.toml metadata: `repository`, `homepage`, `documentation`, `rust-version`
- [ ] Publish to crates.io

## P1 -- Production-grade requirements

- [ ] Commission a professional security audit
- [ ] Add differential fuzzing (compare execution results against a reference interpreter)
- [ ] Add Miri CI job (scheduled nightly run for undefined behavior detection)
- [ ] Add Address Sanitizer (ASAN) to CI pipeline
- [ ] Replace hand-rolled benchmarks with Criterion.rs; add real-world workloads (keccak, regex, fibonacci, memory access patterns)

## P2 -- Ecosystem completeness

- [ ] WASI support (`wasip1`) as a separate crate or feature
- [ ] Official Wasm C-API implementation with CMake build and Doxygen docs
- [ ] CLI tool for running `.wasm` and `.wast` files (`cargo install wasbi-cli`)
- [ ] Consider splitting into a multi-crate workspace (core, ir, collections, wasi, c-api, cli)

## P3 -- Community and operations

- [ ] Grow real-world adoption; track known users in README
- [ ] Expand CHANGELOG with per-release Added/Changed/Fixed sections as releases progress
- [ ] Add `cargo-deny`, `cargo-audit`, and `cargo-udeps` checks to CI for supply-chain security
