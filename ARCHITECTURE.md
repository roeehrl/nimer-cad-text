# Architecture of `nimer-cad-text`

`nimer-cad-text` is the standalone text, font, bidirectional layout, and 2D annotation geometry engine of the Nimer CAD suite. It runs identically as a native Rust library, an isolated subprocess CLI (`nimer-cad-text`), and a compact `wasm32-unknown-unknown` module inside browser workers and mobile WebViews.

---

## 1. Core Invariants

1. **The Untouched String Guarantee (`encoding::EditableText`)**
   - Every CAD text entity read from `.dwg` or `.dxf` retains its original byte slice (`original_bytes: Vec<u8>`) alongside its decoded UTF-8 representation (`raw_string: String`) and `edited: bool` flag.
   - As long as `edited == false`, `EditableText::to_storage_bytes()` and `to_storage_bytes_in(...)` return `original_bytes` verbatim—even if the original drawing used pre-2007 `CP1255`, `DOS-862`, `\U+XXXX` escapes, `\M+nXXXX` CIF codes, or non-canonical trailing bytes.
   - Inside rich `MTEXT`, `MTextNode` extends this invariant to the AST run level: every parsed formatting token and `{...}` group captures `untouched_raw: Option<String>`. Editing a single run inside a multi-paragraph note re-serializes only that run and its enclosing group delimiters while sibling runs keep their exact original bytes (for example, `\H2.500;` is not normalized to `\H2.5;`).

2. **Never Recalculate Overridden Dimensions in Silence (`dimension::resolve_dimension_text`)**
   - CAD dimensions distinguish live associative measurements (`None`, `""`, `"<>"`, or templates containing `"<>"` such as `"<> ס\"מ"`) from manually typed text overrides (e.g., `"120"` on geometry measuring `118.4`, or `"בדיקה בשטח"`).
   - Whenever `explicit_text` omits `"<>"`, `DimensionPicture` renders the user's exact typed string, computes the true geometric scalar in `measured_values`, and sets `overridden_text_flagged = true`.

3. **Zero Proprietary Font Assets & Transparent Substitution Reporting**
   - No third-party `.shx` or `.ttf` files are embedded in the binary or repository.
   - Callers register any drawing-supplied `.shx` or `.ttf` buffers in `FontRegistry`. Whenever a referenced font is absent, `builtin_font` selects a calibrated architectural width profile (`ShxSimplex`, `ShxHebrew`, or `ArchitecturalSans`), generates clean-room vector strokes, and records a bilingual Hebrew/English entry in `FontSubstitutionReport`.

---

## 2. Module Pipeline

### 2.1 `src/encoding.rs` — Multi-Era CAD Code Page & Escape Decoder

- **8-Bit Regional Code Pages**:
  - `Windows-1255` (`CP1255`): full mapping of `0x80..=0xFF`, including `₪` (`0xA4`), `×` (`0xAA`), `÷` (`0xBA`), Hebrew niqqud (`0xC0..=0xD3`), `׳`/`״` (`0xD7`/`0xD8`), Alef–Tav (`0xE0..=0xFA`), and LRM/RLM (`0xFD`/`0xFE`).
  - `DOS-862` (`CP862`): Alef–Tav at `0x80..=0x9A`, box-drawing/math symbols at `0x9B..=0xFF`, and the Israeli CAD SHX convention `0x9E` → `±` (`U+00B1`) used in section/plan elevation marks (`±0.00`).
  - **CP1252-Mojibake Recovery**: legacy DWF and DXF converters frequently pass `DOS-862` bytes `0x80..=0x9A` through a `Windows-1252` decoder (`„Ž…—` for `המוק`). `try_recover_dos862_from_cp1252_str` detects high-char clusters restricted to `0x80..=0x9A`/`0x9E` CP1252 codepoints and recovers clean Unicode Hebrew while guarding against false positives on Western typography (`–`, `™`, `•`).
- **Escape Sequences**:
  - `\U+XXXX` (case-insensitive, with UTF-16 surrogate-pair assembly `\U+D8xx\U+DCxx` and `\\` double-backslash respect).
  - `\M+nXXXX` CIF planes `1..=5` (`Shift-JIS`, `Big5`, `KS C 5601`, `Johab`, `GB2312`) for technical symbols, Greek letters, fullwidth characters, and deterministic PUA preservation.
  - `expand_cad_percent_codes`: `%%c` → `∅`, `%%d` → `°`, `%%p` → `±`, `%%%` → `%`, `%%nnn` decimal codes, and stateful `%%u` / `%%o` / `%%k` decoration toggles.

### 2.2 `src/bidi.rs` — UAX #9 BiDi & Israeli Visual-Order Hebrew Detector

Israeli CAD drawings exhibit three distinct Hebrew storage representations:
1. **Logical Order** (`HebrewStorageOrder::Logical`): reordered per line after word-wrapping via `unicode-bidi` (UAX #9).
   - *Architectural Signed-Number Cohesion*: standard UAX #9 classifies a leading `+`, `-`, or `±` before European digits inside an RTL paragraph (`"מפלס (+3.20)"`) at embedding level 1 while digits resolve to level 2, which would visually produce `(3.20+)`. `logical_line_to_visual` binds a leading sign immediately preceding an ASCII digit to the numeric token's EN class while preserving 1-to-1 character indices and paired-bracket mirroring (`(` ↔ `)`).
2. **Visual RTL Storage** (`HebrewStorageOrder::VisualRtl`): pre-Unicode drawings using `hebtxt.shx`, `heb.shx`, `oreon.shx`, `techno.shx`, or `DOS-862` store glyphs left-to-right as plotted (`"המוק"`, `"םירוגמ רדח"`, `"1:50 הדימ הנק"`, `"3.20+ סלפמ"`).
   - Scored across four independent signals:
     - **Final-letter morphology**: Hebrew final forms (`ך`, `ם`, `ן`, `ף`, `ץ`) never open a multi-letter unquoted logical word; their presence at index 0 is high-weight visual evidence.
     - **Medial-letter morphology**: non-final dual letters (`כ`, `מ`, `נ`, `צ`) at the end of an unquoted word signal a reversed word whose logical opening letter was `כ`/`מ`/`נ`/`צ` (e.g., `חבטמ` ← `מטבח`).
     - **Architectural lexicon & proclitics**: forward vs. reversed lookup against ~140 Israeli architectural/engineering nouns and stems (with single-letter Hebrew prefixes `ה, ב, ל, מ, ו, ש, כ`), catching words without final letters such as `"המוק"` → `"קומה"` and `"הריד"` → `"דירה"`.
     - **Style, code-page & trailing-sign cues**: known visual font stems, `DOS-862` origin, and trailing elevation signs (`3.20+`).
   - When `visual_order_detected == true`, screen layout places glyphs directly in their stored visual sequence (avoiding double-reversal), while `visual_to_logical_hebrew` reconstructs logical reading order (keeping numbers, slashes, colons, and signs LTR) for search and AI analysis.
3. **Israeli Keyboard-Mapped ASCII SHX Fonts** (`HebrewStorageOrder::VisualKeyboardMapped`): detects styles (`sivan`, `miryl`, `mirym`, `moran`, `michal`) where lowercase English keys encode Hebrew glyphs (`eunv 05:1` → `קומה 1:50`) while excluding English CAD abbreviations (`cm`, `typ`, `max`, `ffl`).

### 2.3 `src/shx.rs` & `src/builtin_font.rs` — 15-Opcode SHX Virtual Machine & Clean-Room Strokes

- `ShxFont::parse` reads `shapes 1.0`, `shapes 1.1`, `unifont 1.0`, and `bigfont 1.0` (including extended bigfont subshape records).
- `ShxVm` executes:
  - `0x00` End of shape
  - `0x01` Pen down / `0x02` Pen up
  - `0x03` Divide scale / `0x04` Multiply scale
  - `0x05` Push `(x, y)` / `0x06` Pop `(x, y)` (64-deep bounded stack)
  - `0x07` Subshape call (1-byte shape, 2-byte unifont Unicode code, or 7-byte extended bigfont subshape; 16-deep recursion guard)
  - `0x08` `(dx, dy)` signed displacement / `0x09` `(0, 0)`-terminated multi-displacement
  - `0x0A` Octant arc (`45°` octants, CW/CCW)
  - `0x0B` Fractional octant arc (`45° / 256` angular resolution, 16-bit radius)
  - `0x0C` Bulge arc (`b = tan(θ/4) = bulge / 127`) / `0x0D` `(0, 0)`-terminated multi-bulge arcs
  - `0x0E` Vertical-orientation conditional instruction (with full operand-length skipping when `vertical == false`)
  - `0x10..=0xFF` 16-compass vector nibbles (`length = hi_nibble`, `direction = lo_nibble`).
- Emits both exact analytic primitives (`StrokePrimitive::Segment`, `StrokePrimitive::Arc`) and connected 2D polylines sheared by `oblique_rad` and scaled by `width_factor`.

### 2.4 `src/truetype.rs` — Pure-Rust OpenType Shaping & Hole-Aware Triangulation

- Scales OpenType font metrics by `OS/2 sCapHeight` (or `'H'` glyph bbox `y_max`) so CAD `cap_height` matches capital letter height rather than the em square (matching `CAPITAL = 0.711` for Heebo).
- Shapes text clusters via `rustybuzz::shape`, collects quadratic/cubic Bezier verbs via `ttf_parser::OutlineBuilder`, adaptively subdivides curves within chord tolerance, classifies outer rings vs. interior holes (`ם`, `ס`, `O`, `8`) by containment parity, stitches holes via rightmost `+X` ray bridges, and ear-clips into `triangles: Vec<[[f64; 2]; 3]>`.

### 2.5 `src/mtext.rs` — Rich MTEXT Layout & HTML Input Caret Synchronization

- Evaluates nested style scopes `{...}`, paragraph indents/tabs `\p...;`, stacked tolerances/fractions `\S...;`, inline height/width/tracking/oblique/color overrides, and column word-wrapping (`reference_width`).
- Inside mirrored block transforms (`det = a*d - b*c < 0`), flips the horizontal alignment anchor while keeping the glyph baseline vector readable left-to-right.
- Every `PositionedGlyph` records `plain_byte_offset`, `plain_byte_len`, `baseline_start`, `baseline_end`, and `rtl`, allowing:
  - `point_to_byte_offset([x, y]) -> CaretHit` (O(N) nearest line band + RTL/LTR glyph edge projection)
  - `byte_offset_to_caret_rect(byte_offset) -> CaretRect` (exact world baseline & top points + rotation angle for positioning an HTML `<textarea>` caret over the WebGPU/WebGL2 canvas).

### 2.6 `src/dimension.rs` — 2D Annotation Geometry Generator

- Synthesizes extension lines (`DIMEXO` gap, `DIMEXE` overshoot), unbroken or text-split dimension lines/arcs, terminators (`ArchitecturalTick`, `ClosedFilled`, `OpenArrow`, `Dot`), center crosses, tolerance MTEXT stacks (`Symmetrical`, `Deviation`, `Limits`), leaders, multileaders (`Circle`/`Hexagon`/`Rectangle` tag bubbles), and RTL/LTR schedule grid tables with merged cell span suppression.

---

## 3. Extension Points

- **Custom Font Loading**: Register drawing-local `.shx` fonts via `FontRegistry::register_shx` and `.ttf`/`.otf` fonts via `FontRegistry::register_truetype`.
- **Coarse WASM Buffers**: `src/wasm.rs` exposes both rich JSON results and flat `Float32Array` segment buffers (`wasm_layout_mtext_flat_f32`) so `nimer-render` can batch tens of thousands of CAD labels into a single GPU vertex buffer upload.
