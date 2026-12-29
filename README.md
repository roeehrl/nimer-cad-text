# `nimer-cad-text`

**Clean-room CAD Text, SHX Vector Stroke Interpreter, Rich MTEXT Parser, Hebrew BiDi + Legacy Visual-Order Detector, and 2D Dimension / Leader / Table Picture Engine in Rust and WebAssembly.**

Licensed under **Apache-2.0**. Part of the Nimer open-source CAD & 3D engine suite.

---

## Features

1. **Untouched String Guarantee & Legacy Encoding Decoder (`encoding`)**
   - Decodes legacy 8-bit regional code pages (`Windows-1255` / `CP1255`, `DOS-862` / `CP862`, and `CP1252`-mojibake of `DOS-862` SHX strings), `\U+XXXX` Unicode escape sequences (including UTF-16 surrogate pairs), `\M+nXXXX` CIF multibyte sequences, `%%c` (`∅`), `%%d` (`°`), `%%p` (`±`), `%%u`/`%%o`/`%%k` inline toggles, and UTF-8.
   - **`EditableText` untouched guarantee**: unedited strings write back their exact `original_bytes` bit-for-bit.
2. **Hebrew BiDi & Legacy Visual-Order Hebrew Detector (`bidi`)**
   - Unicode Bidirectional Algorithm (`unicode-bidi`, UAX #9) augmented with architectural signed-number cohesion so `"(+3.20)"`, `"קנה מידה 1:50"`, `"חלון 120/210"`, and `"קרקע ±0.00"` never flip signs or brackets.
   - Detects legacy visual-order Hebrew (`hebtxt`, `heb`, `oreon`, `techno`, `DOS-862` strings, final letters `ך ם ן ף ץ` at word start, medial forms `כ מ נ צ` at word end, and reversed architectural vocabulary such as `"המוק"` → `"קומה"`), plus Israeli QWERTY keyboard-mapped ASCII `.shx` styles (`sivan`, `miryl`, `moran`, `michal`).
   - Emits both canonical `logical_text` (for search, AI review, and screen readers) and left-to-right `visual_display_text` (for screen rendering without double-reversing), while leaving stored bytes untouched.
3. **SHX Binary Shape / Font / Bigfont Interpreter & Clean-Room Replacement Fonts (`shx`, `builtin_font`)**
   - Parses compiled `.shx` containers (`shapes 1.0`, `shapes 1.1`, `unifont 1.0`, `bigfont 1.0`) and executes all 15 opcodes (`0x00..=0x0E`) plus 16-compass vector nibbles (`0x10..=0xFF`).
   - Ships zero proprietary `.shx` font files: built-in clean-room Apache-2.0 geometric stroke tables cover printable ASCII, architectural/math symbols (`∅`, `°`, `±`, `²`, `³`, `×`, `÷`, `₪`, `⌒`), and full Hebrew Alef–Tav (`U+05D0..=U+05EA` + `׳`, `״`, `־`) with calibrated width profiles and automatic bilingual (`message_he`, `message_en`) logging in `FontSubstitutionReport`.
4. **TrueType / OpenType Shaping & Outline Triangulation (`truetype` feature)**
   - Pure-Rust shaping via `rustybuzz` (MIT) and quadratic/cubic Bezier outline extraction via `ttf-parser` (MIT / Apache-2.0), scaled to CAD capital height (`cap_height`), with adaptive curve flattening and hole-aware polygon triangulation (`triangles_xy`) for WebGPU/WebGL2 and vector PDF plotting.
5. **Rich MTEXT Parser, Word-Wrapper, Caret Hit-Tester & Lossless Serializer (`mtext`)**
   - Parses `\P`, `\~`, `\\`, `\{`, `\}`, `{...}` nested scopes, `\fFamily|b0|i0|c0|p0;` / `\FFont;`, `\H` (absolute & `x` relative), `\W`, `\T`, `\Q`, `\C` (ACI), `\c` (TrueColor), `\A`, `\S...^...;` / `\S.../...;` / `\S...#...;` stacked fractions and tolerances, `\L`/`\l`, `\O`/`\o`, `\K`/`\k`, and `\p...;` paragraph indents, alignments, and tabs.
   - Word-wraps to reference column width across all 9 attachment anchors (`TopLeft`..`BottomRight`), keeps text readable inside mirrored `INSERT` blocks (`det < 0`), provides `point_to_byte_offset` & `byte_offset_to_caret_rect` for live HTML `<textarea>` overlays, and serializes untouched AST runs letter-for-letter.
6. **Dimension, Leader, Multileader & Schedule Table Picture Generator (`dimension`)**
   - Generates exact 2D vector geometry (`Line`, `Arc`, `Polyline`, `FilledPolygon`, and `TextLayoutResult`) for all 10 dimension families: `Linear`, `Aligned`, `Angular`, `Radius`, `Diameter`, `ArcLength`, `Ordinate`, `Jogged`, `Baseline`, and `Continuous`, plus `Leader`, `MultiLeader`, and RTL/LTR schedule `Table` grids with merged cell spans.
   - **Explicit Override Rule**: when `explicit_text` differs from `<>`, sets `overridden_text_flagged: true` and **never** silently recalculates or overwrites the user's typed dimension string.

---

## Architecture

```mermaid
flowchart LR
    Bytes["Raw .dwg / .dxf Bytes"] --> Enc["encoding::EditableText\n(CP1255 / CP862 / CIF / UTF-8)"]
    Enc --> Bidi["bidi::detect_hebrew_order\n(UAX #9 + Visual-Hebrew Detector)"]
    Enc --> MText["mtext::MTextDocument\n(Lossless Untouched-Run AST)"]
    Bidi --> Layout["mtext::layout_mtext / layout_single_text"]
    MText --> Layout
    SHX["shx::ShxFont (15-Opcode VM)\n+ builtin_font::render_builtin_glyph"] --> Layout
    TTF["truetype::shape_truetype_run\n(rustybuzz + ttf-parser)"] --> Layout
    Dim["dimension::generate_dimension_picture\n(10 Dim Kinds + Leaders + Tables)"] --> Layout
    Layout --> Out["2D Polylines, Triangles,\nCaret Hit-Rects & FontSubstitutionReport"]
```

---

## Installation & Feature Flags

```toml
[dependencies]
nimer-cad-text = "0.2"
```

| Feature | Default | Description |
| --- | --- | --- |
| `truetype` | Yes | Pure-Rust TrueType/OpenType glyph outlines, kerning, and hole-aware polygon triangulation (`ttf-parser`, MIT/Apache-2.0). |
| `shaping` | No | Full OpenType `GSUB`/`GPOS` complex-script shaping via `rustybuzz` (MIT). |
| `wasm` | No | Exports coarse JSON and flat `Float32Array` WebAssembly bindings via `wasm-bindgen`. |

---

## Rust Usage

### 1. Untouched String Guarantee & Visual-Order Hebrew Detection

```rust
use nimer_cad_text::{
    detect_hebrew_order, CodePageHint, EditableText, HebrewStorageOrder, HebrewStyleContext,
};

// Pre-2007 DOS-862 bytes for visual-order "המוק" ("קומה") + " ±0.00"
let raw_bytes = [0x84, 0x8E, 0x85, 0x97, b' ', 0x9E, b'0', b'.', b'0', b'0'];
let editable = EditableText::from_bytes(&raw_bytes, CodePageHint::Auto);

assert_eq!(editable.raw_string(), "המוק ±0.00");
assert_eq!(editable.to_storage_bytes(), raw_bytes); // Bit-for-bit untouched!

let det = detect_hebrew_order(editable.raw_string(), &HebrewStyleContext::default());
assert_eq!(det.order, HebrewStorageOrder::VisualRtl);
assert!(det.visual_order_detected);
assert_eq!(det.logical_text, "±0.00 קומה");
```

### 2. Rich MTEXT Layout & Live Caret Hit-Testing

```rust
use nimer_cad_text::{layout_mtext, AttachmentPoint, FontRegistry, MTextLayoutParams};

let fonts = FontRegistry::new();
let params = MTextLayoutParams {
    insert_point: [0.0, 100.0],
    nominal_height: 2.5,
    attachment: AttachmentPoint::TopRight,
    reference_width: 45.0,
    default_font: "Heebo.ttf".to_string(),
    ..Default::default()
};

let layout = layout_mtext("{\\H2.5;קומה א'\\Pמפלס (+3.20)}", &params, &fonts);
let caret = layout.byte_offset_to_caret_rect(0);
let hit = layout.point_to_byte_offset(caret.baseline_point);
assert_eq!(hit.line_index, 0);
```

### 3. Dimension Geometry & Explicit Override Flagging

```rust
use nimer_cad_text::{
    generate_dimension_picture, DimensionSpec, DimensionStyle, FontRegistry,
};

let pic = generate_dimension_picture(
    &DimensionSpec::Linear {
        p1: [0.0, 0.0],
        p2: [118.4, 0.0],
        dim_line_point: [59.2, 15.0],
        angle_rad: 0.0,
        explicit_text: Some("120".to_string()),
    },
    &DimensionStyle::default(),
    &FontRegistry::new(),
);

assert!(pic.overridden_text_flagged);
assert_eq!(pic.displayed_texts, vec!["120"]); // Never overwritten in silence!
assert!((pic.measured_values[0] - 118.4).abs() < 1e-6);
```

---

## CLI Usage

Build the standalone binary in release mode:

```bash
cargo build --release --bin nimer-cad-text
```

```bash
# 1. Detect logical vs visual-order or keyboard-mapped Hebrew
./target/release/nimer-cad-text detect-hebrew --text "1:50 הדימ הנק" --json

# 2. Lay out rich MTEXT with wrapping and hit-testing
./target/release/nimer-cad-text layout \
  --text "{\H2.5;חדר מגורים\Pמפלס (+3.20)}" \
  --width 30 --attach top_right --hit-test -5,98 --json

# 3. Generate dimension vector geometry (with explicit override inspection)
./target/release/nimer-cad-text dimension \
  --kind linear --p1 0,0 --p2 118.4,0 --at 59.2,15 --explicit-text "120" --json

# 4. Render SHX or built-in clean-room Hebrew/symbol strokes
./target/release/nimer-cad-text shx-render --builtin "קנ״מ ∅16 ±0.00" --height 2.5 --json
```

---

## WebAssembly Usage & Size Budget

Compile for `wasm32-unknown-unknown`:

```bash
# 1. Core CAD text + SHX + MTEXT + Hebrew BiDi + Dimensions WASM module
cargo build --target wasm32-unknown-unknown --release --no-default-features --features wasm --lib
# Measured: 383.4 KB raw .wasm | 154.0 KB (150.4 KiB) gzip -9

# 2. Default WASM module including TrueType/OpenType outlines & triangulation (ttf-parser)
cargo build --target wasm32-unknown-unknown --release --features wasm --lib
# Measured: 449.2 KB raw .wasm | 179.1 KB (174.9 KiB) gzip -9
```

Both configurations sit within the **<= 180 KB compressed (`gzip -9`) browser budget** for on-demand CAD text and dimension rendering. Coarse WASM entry points (`wasm_layout_mtext`, `wasm_layout_mtext_flat_f32`, `wasm_detect_hebrew`, `wasm_generate_dimension`, `wasm_caret_hit_test`, `wasm_render_shx_glyph`) minimize JS↔WASM boundary crossings.

---

## Clean-Room & Licensing Notice

- **100% Clean-Room Apache-2.0 Implementation**: authored from public Unicode / OpenType specifications and clean-room geometric derivations without inspecting or copying GPL, AGPL, or MPL codebases.
- **Permissive Dependency Tree Only**: `serde`, `serde_json`, `unicode-bidi`, `ttf-parser`, `rustybuzz`, and `wasm-bindgen` (all MIT / Apache-2.0).
- **Zero Proprietary Fonts Shipped**: no third-party `.shx` or `.ttf` font files are bundled. External `.shx` or `.ttf` files supplied by a user's drawing directory are executed at runtime; missing fonts fall back to our clean-room metric-matched stroke tables and are transparently reported in `FontSubstitutionReport`.

---

## Safety & Warranty Notice

This software is provided **"AS IS"** without warranty of any kind. It is not licensed architectural, structural, fire-safety, shelter, or building-code compliance software, and outputs must not be used for construction, permitting, or life-safety decisions without independent verification by a licensed professional. Always keep backups and verify results in your target software. See [NOTICE](NOTICE) and [DISCLAIMER.md](DISCLAIMER.md) for full terms.
