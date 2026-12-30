//! # `nimer-cad-text`
//!
//! Clean-room Apache-2.0 CAD Text, SHX Vector Stroke Interpreter, Rich MTEXT Parser,
//! Hebrew BiDi + Legacy Visual-Order Detector, and 2D Dimension / Leader / Table Picture Engine
//! in Rust and WebAssembly.
//!
//! ## Core Capabilities
//! 1. **Untouched String Guarantee & Legacy Encoding Decoder** ([`encoding`]):
//!    Decodes Windows-1255 (`CP1255`), DOS-862 (`CP862`), CP1252-mojibake of DOS-862 SHX strings,
//!    `\U+XXXX` Unicode escapes, `\M+nXXXX` CIF sequences, `%%c`/`%%d`/`%%p` special codes,
//!    and UTF-8 while keeping `original_bytes` bit-for-bit untouched unless edited.
//! 2. **Hebrew BiDi & Visual-Order Detector** ([`bidi`]):
//!    Applies Unicode Bidirectional Algorithm (`unicode-bidi` UAX #9) with CAD signed-number
//!    cohesion (`(+3.20)`, `1:50`, `120/210`, `±0.00`), and detects legacy visual-order Hebrew
//!    (`hebtxt`, `oreon`, `techno`, final letters `ךםןףץ` at word start, reversed architectural
//!    vocabulary such as `"המוק"` -> `"קומה"`) plus Israeli keyboard-mapped ASCII SHX fonts
//!    (`sivan`, `miryl`, `michal`).
//! 3. **SHX Binary Shape / Font / Bigfont Interpreter & Clean-Room Stroke Fonts** ([`shx`], [`builtin_font`]):
//!    Executes all 15 `.shx` opcodes (`0x00..=0x0E`) and 16-compass vector nibbles across
//!    `shapes 1.0`, `1.1`, `unifont 1.0`, and `bigfont 1.0`, backed by clean-room metric-matched
//!    vector stroke tables covering ASCII, math/architectural symbols, and full Hebrew Alef–Tav
//!    with automatic [`builtin_font::FontSubstitutionReport`] logging.
//! 4. **TrueType / OpenType Shaping & Mesh Triangulation** ([`truetype`], `truetype` feature):
//!    Pure-Rust shaping (`rustybuzz`) and Bezier outline + hole-aware triangulation (`ttf-parser`)
//!    scaled to CAD capital height.
//! 5. **Rich MTEXT Parser, Layout Engine & Caret Hit-Tester** ([`mtext`]):
//!    Parses all MTEXT codes (`\P`, `\~`, `{...}`, `\f`, `\H`, `\W`, `\T`, `\Q`, `\C`, `\c`,
//!    `\A`, `\S`, `\L/\l`, `\O/\o`, `\K/\k`, `\p`), word-wraps to reference column width,
//!    supports 9 attachment anchors, hit-tests canvas coordinates for live HTML input overlays,
//!    and serializes untouched runs letter-for-letter.
//! 6. **Dimension, Leader & Table Picture Generator** ([`dimension`]):
//!    Produces exact 2D vector primitives for all 10 CAD dimension families (`Linear`, `Aligned`,
//!    `Angular`, `Radius`, `Diameter`, `ArcLength`, `Ordinate`, `Jogged`, `Baseline`, `Continuous`),
//!    leaders, multileaders, and RTL/LTR schedule tables, strictly enforcing the **Explicit
//!    Override Rule** (`overridden_text_flagged: true`, never silently recalculating typed text).

pub mod bidi;
pub mod builtin_font;
pub mod dimension;
pub mod encoding;
pub mod mtext;
pub mod shx;

#[cfg(feature = "truetype")]
pub mod truetype;

#[cfg(feature = "wasm")]
pub mod wasm;

/// Engine semantic version string.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

pub use bidi::{
    detect_hebrew_order, logical_line_to_visual, normalize_hebrew_label, normalize_hebrew_quotes,
    normalize_israeli_cad_text, strip_bidi_controls, visual_to_logical_hebrew, BidiLineVisual,
    HebrewDetectionResult, HebrewStorageOrder, HebrewStyleContext,
};
pub use builtin_font::{
    render_builtin_glyph, BuiltinGlyphStrokes, FontSubstitutionEntry, FontSubstitutionReport,
    FontWidthProfile,
};
pub use dimension::{
    generate_dimension_picture, generate_leader_picture, generate_multileader_picture,
    generate_table_picture, resolve_dimension_text, BubbleShape, DimensionPicture, DimensionSpec,
    DimensionStyle, GeometryPrimitive2D, LeaderPicture, LeaderSpec, MultiLeaderContent,
    MultiLeaderSpec, PrimitiveRole, TableCellSpec, TablePicture, TableSpec, TerminatorKind,
    ToleranceMode,
};
pub use encoding::{
    decode_cp1255, decode_cp862, decode_iso8859_8, decode_israeli_7bit_shx_text,
    decode_raw_codepage, expand_cad_escape_sequences, expand_cad_escape_sequences_with_hint,
    expand_cad_percent_codes, is_israeli_7bit_shx_font, try_recover_cp1255_from_cp1252_str,
    try_recover_dos862_from_cp1252_str, CodePageHint, DetectedEncoding, EditableText,
};
pub use mtext::{
    layout_mtext, layout_mtext_document, layout_single_text, AttachmentPoint, CadTextColor,
    CaretHit, CaretRect, FontOverride, FontRegistry, HorizontalTextAlign, LaidOutLine,
    MTextDocument, MTextLayoutParams, MTextNode, MTextNodeKind, ParagraphAlign, ParagraphProps,
    PositionedGlyph, SingleTextLayoutParams, StackDivider, TextLayoutResult, VerticalTextAlign,
};
pub use shx::{
    BoundingBox2D, ShxError, ShxEvalOptions, ShxFont, ShxFontMetrics, ShxGlyphGeometry, ShxKind,
    StrokePrimitive,
};
