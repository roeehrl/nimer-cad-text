# Contributing to `nimer-cad-text`

Thank you for your interest in contributing to `nimer-cad-text`! Because this library serves as a foundational Apache-2.0 engine across browser, mobile, and server CAD tools, every contribution must uphold strict **clean-room**, **licensing**, and **deterministic testing** standards.

---

## 1. Clean-Room Contributor Agreement

By submitting a pull request or patch to `nimer-cad-text`, you represent and confirm that:

1. **Original Clean-Room Authorship**: Your contribution is your own original work, licensed to the project and all recipients under the **Apache License, Version 2.0** (`LICENSE`).
2. **No Copyleft or MPL Code Inspection/Copying**:
   - You have **not** copied, translated, adapted, or inspected GPL, AGPL, or LGPL CAD codebases (including `LibreDWG`, `libdxfrw`, `SolveSpace`, `PyMuPDF`, `Chili3D`, `xeokit`, or CGAL GPL modules) while preparing your contribution.
   - You have **not** copied MPL-2.0 code into this Apache-2.0 repository.
3. **No Proprietary Reverse-Engineering or Font Assets**:
   - Format facts and behavior are derived exclusively from public specifications, Unicode/OpenType standards, and synthetic test cases—never by decompiling or violating the terms of proprietary CAD software.
   - **Never commit third-party `.shx`, `.shp`, `.ttf`, or `.otf` font files**, customer drawings, or unlicensed web drawings into this repository. Every binary `.shx` or geometry fixture in `tests/` must be synthetically constructed by our own test helpers (such as `ShxFont::compile_shapes_1_1` and `ShxFont::compile_unifont_1_0`).
4. **Factual Naming Only**: Describe file formats and capabilities factually (e.g., "parses compiled `.shx` shape and font files", "renders `MTEXT` formatting codes"). Never use third-party trademarks or product names in crate titles, types, branding, or watermarks.

---

## 2. Allowed Dependency Licences

All Cargo dependencies (including transitive crates) must carry permissive licences compatible with Apache-2.0 without additional source-publication duties:
- `Apache-2.0`
- `MIT`
- `BSD-2-Clause` / `BSD-3-Clause`
- `ISC` / `Unicode-3.0` / `Zlib`

`wasm32-unknown-unknown` compatibility and the **<= 180 KB compressed (`gzip -9`) WASM size budget** are enforced in CI on every pull request.

---

## 3. Pre-Submission Checklist

Run all checks locally before opening a pull request:

```bash
# 1. Formatting
cargo fmt --all -- --check

# 2. Strict Clippy lints across all targets and features
cargo clippy --all-targets --all-features -- -D warnings

# 3. Full unit & integration tests (with and without optional TrueType shaping)
cargo test --all-features
cargo test --no-default-features

# 4. WebAssembly compile & <= 180 KB gzipped size gate
cargo build --target wasm32-unknown-unknown --release --features wasm,truetype --lib
gzip -9 -c target/wasm32-unknown-unknown/release/nimer_cad_text.wasm | wc -c
```

Every bug fix or new opcode, MTEXT code, Hebrew BiDi edge case, or dimension style rule must ship with deterministic automated tests in `tests/engine_tests.rs`. Zero `todo!()` or unimplemented stubs are permitted.
