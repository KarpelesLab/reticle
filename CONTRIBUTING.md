# Contributing to Reticle

Rules that every change must follow. CI enforces most of them.

- **Keep the default build dependency-free.** Implement new functionality
  in-house. Optional dependencies must be sibling Karpeles Lab crates
  justified in `Cargo.toml`. The existing exceptions are `rawusb` for
  `program` and `compcol` for `apicula` and `icestorm`.
- **Sans-I/O core.** Keep filesystem, environment and network access in
  `src/bin/`. Sources come in through `source::SourceMap` and results are
  returned as values. Only `src/program/usb.rs` talks to USB devices.
- **Diagnostics, not panics.** User-facing problems go through
  `diag::Diagnostics` with a span. Panics are for internal invariants only.
- **Every object has a span.** AST nodes and IR objects carry a
  `source::Span` so later stages can report precisely.
- **Docs on everything public.** `missing_docs` is on. Module docs explain
  the design, not just the API.
- **Lints are clean.** Run `tools/check.sh` (or `tools/check.sh quick` to
  skip packaging and the MSRV check). The local script and CI both run
  `tools/check-features.sh` to check each stage on its own.
- **Unsafe code is denied crate-wide.** Only `src/ffi` and `src/wasm`
  opt back in for raw pointers at their ABI boundaries. Document the
  safety invariant of every unsafe block there. See `src/lib.rs`.
- **Tests with every feature.** Unit tests next to the code, golden-file
  tests under `testdata/` driven by `tests/`. A parser change comes with
  corpus additions.
- **Feature gates.** Stage modules stay behind their Cargo feature; shared
  types (`source`, `diag`, `intern`, `logic`, `ir`) are always compiled.
  An integration test that uses a gated module needs
  `#![cfg(feature = "...")]` at the top, and a feature that the `reticle`
  binary reaches for must be listed in the `cli` feature.
- **Deterministic output.** Sort before rendering; never iterate a
  `HashMap` into user-visible output. Golden files are compared byte for
  byte, so `.gitattributes` pins line endings to LF; the two `crlf`
  fixtures are exempt on purpose, since they test CRLF handling.
- **Commits** are self-contained: build, lint and tests pass at every
  commit. Messages follow Conventional Commits so release-plz can derive
  versions and changelogs: `feat(verilog): add lexer`, `fix(diag): ...`,
  `docs:`, `test:`, `refactor:`, `chore:`, `ci:`. One summary line, blank
  line, then why and what. While the version is `0.0.x` there is no
  stable API to break, so never use `!` or a `BREAKING CHANGE:` footer;
  those start meaning something once a `0.1.0` is cut.
