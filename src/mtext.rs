//! Rich MTEXT Parser, Lossless Serializer, Multi-Line BiDi Layout Engine & Caret Hit-Tester.
//!
//! Covers both single-line CAD `TEXT` / `ATTRIB` entities and rich multi-line `MTEXT` entities:
//! - Full MTEXT formatting codes: `\P`, `\~`, `\\`, `\{`, `\}`, `{...}` scoped blocks,
//!   `\fFamily|b0|i0|c0|p0;` / `\FFont;`, `\H` (absolute & `x` relative), `\W`, `\T`, `\Q`,
//!   `\C` (ACI color), `\c` (24-bit TrueColor), `\A` (`0`/`1`/`2` vertical alignment),
//!   `\S...^...;` / `\S.../...;` / `\S...#...;` stacked tolerances & fractions,
//!   `\L`/`\l` underline, `\O`/`\o` overline, `\K`/`\k` strikethrough, `\p...;` paragraph
//!   indents, alignment, and tab stops, plus inline `%%c` (`∅`), `%%d` (`°`), `%%p` (`±`).
//! - **Lossless untouched-run serialization**: every AST node stores its exact original slice
//!   (`untouched_raw`). Any untouched node writes back letter-for-letter (`\H2.500;` stays
//!   `\H2.500;`); only mutated or inserted nodes are synthesized.
//! - **Caret hit-testing** (`point_to_byte_offset`, `byte_offset_to_caret_rect`) for positioning
//!   a live HTML `<input>` / `<textarea>` overlay directly above the CAD canvas.

use crate::bidi::{
    detect_hebrew_order, logical_line_to_visual, HebrewDetectionResult, HebrewStorageOrder,
    HebrewStyleContext,
};
use crate::builtin_font::{
    calibrated_char_advance_ratio, render_builtin_glyph, FontSubstitutionReport, FontWidthProfile,
};
use crate::encoding::{expand_cad_percent_codes, CadToggleKind};
use crate::shx::{BoundingBox2D, ShxEvalOptions, ShxFont};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::Range;

/// Default baseline-to-baseline MTEXT step in multiples of nominal text height (5/3 = 1.6667).
pub const MTEXT_LINE_STEP_RATIO: f64 = 5.0 / 3.0;
/// Bottom-aligned single-line TEXT baseline elevation above bottom box edge (1/3).
pub const TEXT_DESCENT_RATIO: f64 = 1.0 / 3.0;

/// MTEXT 9-point attachment anchor (`1..=9` in DXF group 71).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentPoint {
    #[default]
    TopLeft,
    TopCenter,
    TopRight,
    MiddleLeft,
    MiddleCenter,
    MiddleRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl AttachmentPoint {
    pub fn from_dxf_code(code: u8) -> Self {
        match code {
            1 => AttachmentPoint::TopLeft,
            2 => AttachmentPoint::TopCenter,
            3 => AttachmentPoint::TopRight,
            4 => AttachmentPoint::MiddleLeft,
            5 => AttachmentPoint::MiddleCenter,
            6 => AttachmentPoint::MiddleRight,
            7 => AttachmentPoint::BottomLeft,
            8 => AttachmentPoint::BottomCenter,
            9 => AttachmentPoint::BottomRight,
            _ => AttachmentPoint::TopLeft,
        }
    }

    pub fn to_dxf_code(self) -> u8 {
        match self {
            AttachmentPoint::TopLeft => 1,
            AttachmentPoint::TopCenter => 2,
            AttachmentPoint::TopRight => 3,
            AttachmentPoint::MiddleLeft => 4,
            AttachmentPoint::MiddleCenter => 5,
            AttachmentPoint::MiddleRight => 6,
            AttachmentPoint::BottomLeft => 7,
            AttachmentPoint::BottomCenter => 8,
            AttachmentPoint::BottomRight => 9,
        }
    }

    /// `(col, row)` each in `0..=2`.
    pub fn grid_coords(self) -> (usize, usize) {
        let idx = (self.to_dxf_code() - 1) as usize;
        (idx % 3, idx / 3)
    }
}

/// Horizontal alignment for single-line `TEXT` (DXF group 72).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HorizontalTextAlign {
    #[default]
    Left,
    Center,
    Right,
    Aligned,
    Middle,
    Fit,
}

/// Vertical alignment for single-line `TEXT` (DXF group 73).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VerticalTextAlign {
    #[default]
    Baseline,
    Bottom,
    Middle,
    Top,
}

/// Paragraph horizontal justification set by `\pql;` / `\pqc;` / `\pqr;` / `\pqj;` / `\pqd;`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParagraphAlign {
    Left,
    Center,
    Right,
    Justified,
    Distributed,
}

/// Paragraph metrics defined by `\p...;`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ParagraphProps {
    pub first_indent: Option<f64>,
    pub left_indent: Option<f64>,
    pub right_indent: Option<f64>,
    pub align: Option<ParagraphAlign>,
    pub tab_stops: Vec<f64>,
}

/// Divider style of an MTEXT `\S...;` stacked fraction or tolerance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackDivider {
    /// `/` horizontal fraction bar.
    HorizontalBar,
    /// `#` diagonal fraction slash.
    DiagonalSlash,
    /// `^` tolerance stack with no divider bar.
    ToleranceNoBar,
}

/// Color specification inside MTEXT (`\C` ACI index or `\c` 24-bit TrueColor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum CadTextColor {
    ByLayer,
    ByBlock,
    Aci(u16),
    TrueColorRgb([u8; 3]),
}

/// Font override introduced by `\fFamily|b1|i0|c177|p34;` or `\Ffont.shx;`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontOverride {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub charset: Option<u32>,
    pub pitch_and_family: Option<u32>,
}

/// Height change introduced by `\H2.5;` or `\H1.5x;`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", content = "value", rename_all = "snake_case")]
pub enum HeightSpec {
    Absolute(f64),
    Relative(f64),
}

/// Semantic kind of an AST node inside [`MTextDocument`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MTextNodeKind {
    /// Plain text run (escaped `\\`, `\{`, `\}` already unescaped in `text`; raw preserved in `untouched_raw`).
    Text { text: String },
    /// `\~` non-breaking space.
    NonBreakingSpace,
    /// `\P` or `\n` paragraph break.
    ParagraphBreak,
    /// `\t` tab character.
    Tab,
    /// `{ ... }` nested formatting scope.
    Group { children: Vec<MTextNode> },
    /// `\f...;` or `\F...;`
    Font(FontOverride),
    /// `\H...;`
    Height(HeightSpec),
    /// `\W...;`
    WidthFactor(f64),
    /// `\T...;`
    Tracking(f64),
    /// `\Q...;` oblique angle in degrees.
    ObliqueDeg(f64),
    /// `\C...;` or `\c...;`
    Color(CadTextColor),
    /// `\A0;`, `\A1;`, `\A2;`
    VerticalAlignment(u8),
    /// `\L` (`true`) or `\l` (`false`)
    Underline(bool),
    /// `\O` (`true`) or `\o` (`false`)
    Overline(bool),
    /// `\K` (`true`) or `\k` (`false`)
    Strikethrough(bool),
    /// `\p...;`
    Paragraph(ParagraphProps),
    /// `\Stop^bottom;` / `\Stop/bottom;` / `\Stop#bottom;`
    Stack {
        top: String,
        bottom: String,
        divider: StackDivider,
    },
    /// Unknown escape preserved verbatim so exotic third-party codes never break or disappear.
    UnknownCode { code: String },
}

/// AST node inside an [`MTextDocument`] carrying its raw byte span and optional untouched slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MTextNode {
    pub node: MTextNodeKind,
    /// Byte span in the source MTEXT string from which this node was parsed.
    pub raw_span: Range<usize>,
    /// Exact original source slice. Present when untouched; `None` when mutated or newly created.
    pub untouched_raw: Option<String>,
}

impl MTextNode {
    /// Construct a newly authored node (marks `untouched_raw = None` so serializer synthesizes it).
    pub fn synthetic(node: MTextNodeKind) -> Self {
        Self {
            node,
            raw_span: 0..0,
            untouched_raw: None,
        }
    }

    /// Mutate a text node's value, clearing `untouched_raw` on this node only while sibling
    /// nodes keep their untouched byte-exact representations.
    pub fn set_text(&mut self, new_text: impl Into<String>) {
        self.node = MTextNodeKind::Text {
            text: new_text.into(),
        };
        self.untouched_raw = None;
    }

    fn serialize_into(&self, out: &mut String) {
        if let MTextNodeKind::Group { children } = &self.node {
            // If neither this group nor any descendant was mutated, emit untouched_raw verbatim!
            if let Some(raw) = &self.untouched_raw {
                if self.all_descendants_untouched() {
                    out.push_str(raw);
                    return;
                }
            }
            out.push('{');
            for child in children {
                child.serialize_into(out);
            }
            out.push('}');
            return;
        }

        if let Some(raw) = &self.untouched_raw {
            out.push_str(raw);
            return;
        }

        match &self.node {
            MTextNodeKind::Text { text } => {
                for ch in text.chars() {
                    match ch {
                        '\\' => out.push_str("\\\\"),
                        '{' => out.push_str("\\{"),
                        '}' => out.push_str("\\}"),
                        '\n' => out.push_str("\\P"),
                        _ => out.push(ch),
                    }
                }
            }
            MTextNodeKind::NonBreakingSpace => out.push_str("\\~"),
            MTextNodeKind::ParagraphBreak => out.push_str("\\P"),
            MTextNodeKind::Tab => out.push('\t'),
            MTextNodeKind::Group { .. } => unreachable!(),
            MTextNodeKind::Font(f) => {
                if f.bold || f.italic || f.charset.is_some() || f.pitch_and_family.is_some() {
                    let b = if f.bold { 1 } else { 0 };
                    let i = if f.italic { 1 } else { 0 };
                    let c = f.charset.unwrap_or(0);
                    let p = f.pitch_and_family.unwrap_or(0);
                    out.push_str(&format!("\\f{}|b{}|i{}|c{}|p{};", f.family, b, i, c, p));
                } else {
                    out.push_str(&format!("\\F{};", f.family));
                }
            }
            MTextNodeKind::Height(HeightSpec::Absolute(h)) => {
                out.push_str(&format!("\\H{};", trim_float(*h)));
            }
            MTextNodeKind::Height(HeightSpec::Relative(x)) => {
                out.push_str(&format!("\\H{}x;", trim_float(*x)));
            }
            MTextNodeKind::WidthFactor(w) => {
                out.push_str(&format!("\\W{};", trim_float(*w)));
            }
            MTextNodeKind::Tracking(t) => {
                out.push_str(&format!("\\T{};", trim_float(*t)));
            }
            MTextNodeKind::ObliqueDeg(q) => {
                out.push_str(&format!("\\Q{};", trim_float(*q)));
            }
            MTextNodeKind::Color(c) => match c {
                CadTextColor::ByBlock => out.push_str("\\C0;"),
                CadTextColor::ByLayer => out.push_str("\\C256;"),
                CadTextColor::Aci(idx) => out.push_str(&format!("\\C{idx};")),
                CadTextColor::TrueColorRgb([r, g, b]) => {
                    let packed = ((*r as u32) << 16) | ((*g as u32) << 8) | (*b as u32);
                    out.push_str(&format!("\\c{packed};"));
                }
            },
            MTextNodeKind::VerticalAlignment(a) => {
                out.push_str(&format!("\\A{a};"));
            }
            MTextNodeKind::Underline(on) => out.push_str(if *on { "\\L" } else { "\\l" }),
            MTextNodeKind::Overline(on) => out.push_str(if *on { "\\O" } else { "\\o" }),
            MTextNodeKind::Strikethrough(on) => out.push_str(if *on { "\\K" } else { "\\k" }),
            MTextNodeKind::Paragraph(p) => {
                out.push_str("\\p");
                let mut parts = Vec::new();
                if let Some(i) = p.first_indent {
                    parts.push(format!("i{}", trim_float(i)));
                }
                if let Some(l) = p.left_indent {
                    parts.push(format!("l{}", trim_float(l)));
                }
                if let Some(r) = p.right_indent {
                    parts.push(format!("r{}", trim_float(r)));
                }
                if let Some(q) = p.align {
                    let ch = match q {
                        ParagraphAlign::Left => 'l',
                        ParagraphAlign::Center => 'c',
                        ParagraphAlign::Right => 'r',
                        ParagraphAlign::Justified => 'j',
                        ParagraphAlign::Distributed => 'd',
                    };
                    parts.push(format!("q{ch}"));
                }
                if !p.tab_stops.is_empty() {
                    let stops: Vec<String> = p.tab_stops.iter().map(|&t| trim_float(t)).collect();
                    parts.push(format!("t{}", stops.join(",")));
                }
                out.push_str(&parts.join(","));
                out.push(';');
            }
            MTextNodeKind::Stack {
                top,
                bottom,
                divider,
            } => {
                let sep = match divider {
                    StackDivider::HorizontalBar => '/',
                    StackDivider::DiagonalSlash => '#',
                    StackDivider::ToleranceNoBar => '^',
                };
                out.push_str(&format!("\\S{top}{sep}{bottom};"));
            }
            MTextNodeKind::UnknownCode { code } => out.push_str(code),
        }
    }

    fn all_descendants_untouched(&self) -> bool {
        if self.untouched_raw.is_none() {
            return false;
        }
        if let MTextNodeKind::Group { children } = &self.node {
            children.iter().all(|c| c.all_descendants_untouched())
        } else {
            true
        }
    }
}

/// Parsed rich MTEXT AST supporting plain-text extraction and lossless serialization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MTextDocument {
    pub nodes: Vec<MTextNode>,
}

impl MTextDocument {
    /// Parse a raw MTEXT string into an [`MTextDocument`] preserving exact byte spans.
    pub fn parse(raw: &str) -> Self {
        let mut pos = 0usize;
        let nodes = parse_mtext_block(raw, &mut pos, false);
        Self { nodes }
    }

    /// Serialize back to MTEXT markup, emitting untouched runs letter-for-letter.
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for node in &self.nodes {
            node.serialize_into(&mut out);
        }
        out
    }

    /// Extract readable plain text (with `\P` -> `\n`, `\~` -> `\u{00A0}`, `\Snum/den;` -> `num/den`,
    /// and `%%c`/`%%d`/`%%p` expanded).
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        collect_plain_text(&self.nodes, &mut out);
        out
    }
}

fn collect_plain_text(nodes: &[MTextNode], out: &mut String) {
    for n in nodes {
        match &n.node {
            MTextNodeKind::Text { text } => {
                out.push_str(&expand_cad_percent_codes(text).text);
            }
            MTextNodeKind::NonBreakingSpace => out.push('\u{00A0}'),
            MTextNodeKind::ParagraphBreak => out.push('\n'),
            MTextNodeKind::Tab => out.push('\t'),
            MTextNodeKind::Group { children } => collect_plain_text(children, out),
            MTextNodeKind::Stack {
                top,
                bottom,
                divider,
            } => {
                let t = expand_cad_percent_codes(top).text;
                let b = expand_cad_percent_codes(bottom).text;
                out.push_str(&t);
                if matches!(divider, StackDivider::ToleranceNoBar) {
                    if !t.is_empty() && !b.is_empty() {
                        out.push(' ');
                    }
                } else {
                    out.push('/');
                }
                out.push_str(&b);
            }
            _ => {}
        }
    }
}

fn trim_float(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn parse_mtext_block(raw: &str, pos: &mut usize, stop_at_brace: bool) -> Vec<MTextNode> {
    let bytes = raw.as_bytes();
    let mut nodes: Vec<MTextNode> = Vec::new();
    let mut text_start: Option<usize> = None;
    let mut text_buf = String::new();

    let flush_text = |nodes: &mut Vec<MTextNode>,
                      text_start: &mut Option<usize>,
                      text_buf: &mut String,
                      end_pos: usize| {
        if let Some(start) = text_start.take() {
            let txt = std::mem::take(text_buf);
            nodes.push(MTextNode {
                node: MTextNodeKind::Text { text: txt },
                raw_span: start..end_pos,
                untouched_raw: Some(raw[start..end_pos].to_string()),
            });
        }
    };

    while *pos < bytes.len() {
        let b = bytes[*pos];

        if b == b'}' && stop_at_brace {
            flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
            *pos += 1; // consume '}'
            return nodes;
        }

        if b == b'{' {
            flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
            let group_start = *pos;
            *pos += 1;
            let children = parse_mtext_block(raw, pos, true);
            let group_end = *pos;
            nodes.push(MTextNode {
                node: MTextNodeKind::Group { children },
                raw_span: group_start..group_end,
                untouched_raw: Some(raw[group_start..group_end].to_string()),
            });
            continue;
        }

        if b == b'\n' {
            flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
            let s = *pos;
            *pos += 1;
            nodes.push(MTextNode {
                node: MTextNodeKind::ParagraphBreak,
                raw_span: s..*pos,
                untouched_raw: Some(raw[s..*pos].to_string()),
            });
            continue;
        }

        if b == b'\t' {
            flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
            let s = *pos;
            *pos += 1;
            nodes.push(MTextNode {
                node: MTextNodeKind::Tab,
                raw_span: s..*pos,
                untouched_raw: Some(raw[s..*pos].to_string()),
            });
            continue;
        }

        // Legacy ^J newline sequence in old MTEXT
        if b == b'^' && *pos + 1 < bytes.len() && bytes[*pos + 1] == b'J' {
            flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
            let s = *pos;
            *pos += 2;
            nodes.push(MTextNode {
                node: MTextNodeKind::ParagraphBreak,
                raw_span: s..*pos,
                untouched_raw: Some(raw[s..*pos].to_string()),
            });
            continue;
        }

        if b == b'\\' && *pos + 1 < bytes.len() {
            let cmd = bytes[*pos + 1];
            match cmd {
                b'\\' | b'{' | b'}' => {
                    if text_start.is_none() {
                        text_start = Some(*pos);
                    }
                    text_buf.push(cmd as char);
                    *pos += 2;
                    continue;
                }
                b'P' => {
                    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
                    let s = *pos;
                    *pos += 2;
                    nodes.push(MTextNode {
                        node: MTextNodeKind::ParagraphBreak,
                        raw_span: s..*pos,
                        untouched_raw: Some(raw[s..*pos].to_string()),
                    });
                    continue;
                }
                b'~' => {
                    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
                    let s = *pos;
                    *pos += 2;
                    nodes.push(MTextNode {
                        node: MTextNodeKind::NonBreakingSpace,
                        raw_span: s..*pos,
                        untouched_raw: Some(raw[s..*pos].to_string()),
                    });
                    continue;
                }
                b'L' | b'l' => {
                    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
                    let s = *pos;
                    *pos += 2;
                    nodes.push(MTextNode {
                        node: MTextNodeKind::Underline(cmd == b'L'),
                        raw_span: s..*pos,
                        untouched_raw: Some(raw[s..*pos].to_string()),
                    });
                    continue;
                }
                b'O' | b'o' => {
                    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
                    let s = *pos;
                    *pos += 2;
                    nodes.push(MTextNode {
                        node: MTextNodeKind::Overline(cmd == b'O'),
                        raw_span: s..*pos,
                        untouched_raw: Some(raw[s..*pos].to_string()),
                    });
                    continue;
                }
                b'K' | b'k' => {
                    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
                    let s = *pos;
                    *pos += 2;
                    nodes.push(MTextNode {
                        node: MTextNodeKind::Strikethrough(cmd == b'K'),
                        raw_span: s..*pos,
                        untouched_raw: Some(raw[s..*pos].to_string()),
                    });
                    continue;
                }
                b'f' | b'F' | b'H' | b'W' | b'T' | b'Q' | b'C' | b'c' | b'A' | b'S' | b'p' => {
                    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
                    let s = *pos;
                    *pos += 2;
                    let arg_start = *pos;
                    while *pos < bytes.len() && bytes[*pos] != b';' && bytes[*pos] != b'}' {
                        *pos += 1;
                    }
                    let arg = &raw[arg_start..*pos];
                    if *pos < bytes.len() && bytes[*pos] == b';' {
                        *pos += 1;
                    }
                    let end = *pos;
                    let kind = parse_semicolon_command(cmd, arg, &raw[s..end]);
                    nodes.push(MTextNode {
                        node: kind,
                        raw_span: s..end,
                        untouched_raw: Some(raw[s..end].to_string()),
                    });
                    continue;
                }
                _ => {
                    // Handle multi-character RTF/MTEXT header directives like `\ansicpg1255`
                    // cleanly so they are preserved verbatim without leaking into plain text.
                    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
                    let s = *pos;
                    if *pos + 8 <= bytes.len()
                        && bytes[*pos + 1..*pos + 8].eq_ignore_ascii_case(b"ansicpg")
                    {
                        let mut j = *pos + 8;
                        while j < bytes.len() && bytes[j].is_ascii_digit() {
                            j += 1;
                        }
                        if j > *pos + 8 {
                            if j < bytes.len() && bytes[j] == b' ' {
                                j += 1;
                            }
                            *pos = j;
                            nodes.push(MTextNode {
                                node: MTextNodeKind::UnknownCode {
                                    code: raw[s..*pos].to_string(),
                                },
                                raw_span: s..*pos,
                                untouched_raw: Some(raw[s..*pos].to_string()),
                            });
                            continue;
                        }
                    }
                    // Unrecognized single-character escape: preserve verbatim
                    let ch = raw[*pos + 1..].chars().next().unwrap();
                    *pos += 1 + ch.len_utf8();
                    nodes.push(MTextNode {
                        node: MTextNodeKind::UnknownCode {
                            code: raw[s..*pos].to_string(),
                        },
                        raw_span: s..*pos,
                        untouched_raw: Some(raw[s..*pos].to_string()),
                    });
                    continue;
                }
            }
        }

        if text_start.is_none() {
            text_start = Some(*pos);
        }
        let ch = raw[*pos..].chars().next().unwrap();
        text_buf.push(ch);
        *pos += ch.len_utf8();
    }

    flush_text(&mut nodes, &mut text_start, &mut text_buf, *pos);
    nodes
}

fn parse_semicolon_command(cmd: u8, arg: &str, full_raw: &str) -> MTextNodeKind {
    match cmd {
        b'f' | b'F' => {
            let mut parts = arg.split('|');
            let family = parts.next().unwrap_or("").to_string();
            let mut bold = false;
            let mut italic = false;
            let mut charset = None;
            let mut pitch_and_family = None;
            for flag in parts {
                if let Some(rest) = flag.strip_prefix(['b', 'B']) {
                    bold = rest.trim() != "0";
                } else if let Some(rest) = flag.strip_prefix(['i', 'I']) {
                    italic = rest.trim() != "0";
                } else if let Some(rest) = flag.strip_prefix(['c', 'C']) {
                    charset = rest.trim().parse::<u32>().ok();
                } else if let Some(rest) = flag.strip_prefix(['p', 'P']) {
                    pitch_and_family = rest.trim().parse::<u32>().ok();
                }
            }
            MTextNodeKind::Font(FontOverride {
                family,
                bold,
                italic,
                charset,
                pitch_and_family,
            })
        }
        b'H' => {
            let trimmed = arg.trim();
            if let Some(num_str) = trimmed.strip_suffix(['x', 'X']) {
                if let Ok(v) = num_str.trim().parse::<f64>() {
                    return MTextNodeKind::Height(HeightSpec::Relative(v));
                }
            } else if let Ok(v) = trimmed.parse::<f64>() {
                return MTextNodeKind::Height(HeightSpec::Absolute(v));
            }
            MTextNodeKind::UnknownCode {
                code: full_raw.to_string(),
            }
        }
        b'W' => {
            let trimmed = arg.trim().trim_end_matches(['x', 'X']);
            if let Ok(v) = trimmed.parse::<f64>() {
                MTextNodeKind::WidthFactor(v)
            } else {
                MTextNodeKind::UnknownCode {
                    code: full_raw.to_string(),
                }
            }
        }
        b'T' => {
            let trimmed = arg.trim().trim_end_matches(['x', 'X']);
            if let Ok(v) = trimmed.parse::<f64>() {
                MTextNodeKind::Tracking(v)
            } else {
                MTextNodeKind::UnknownCode {
                    code: full_raw.to_string(),
                }
            }
        }
        b'Q' => {
            if let Ok(v) = arg.trim().parse::<f64>() {
                MTextNodeKind::ObliqueDeg(v)
            } else {
                MTextNodeKind::UnknownCode {
                    code: full_raw.to_string(),
                }
            }
        }
        b'C' => {
            if let Ok(idx) = arg.trim().parse::<u16>() {
                let color = match idx {
                    0 => CadTextColor::ByBlock,
                    256 => CadTextColor::ByLayer,
                    n => CadTextColor::Aci(n),
                };
                MTextNodeKind::Color(color)
            } else {
                MTextNodeKind::UnknownCode {
                    code: full_raw.to_string(),
                }
            }
        }
        b'c' => {
            if let Ok(packed) = arg.trim().parse::<u32>() {
                let r = ((packed >> 16) & 0xFF) as u8;
                let g = ((packed >> 8) & 0xFF) as u8;
                let b = (packed & 0xFF) as u8;
                MTextNodeKind::Color(CadTextColor::TrueColorRgb([r, g, b]))
            } else {
                MTextNodeKind::UnknownCode {
                    code: full_raw.to_string(),
                }
            }
        }
        b'A' => {
            if let Ok(a) = arg.trim().parse::<u8>() {
                MTextNodeKind::VerticalAlignment(a.min(2))
            } else {
                MTextNodeKind::UnknownCode {
                    code: full_raw.to_string(),
                }
            }
        }
        b'S' => {
            // Find first unescaped `/`, `#`, or `^`
            if let Some((idx, sep)) = arg
                .char_indices()
                .find(|&(_, c)| matches!(c, '/' | '#' | '^'))
            {
                let top = arg[..idx].to_string();
                let bottom = arg[idx + sep.len_utf8()..].to_string();
                let divider = match sep {
                    '/' => StackDivider::HorizontalBar,
                    '#' => StackDivider::DiagonalSlash,
                    '^' => StackDivider::ToleranceNoBar,
                    _ => unreachable!(),
                };
                MTextNodeKind::Stack {
                    top,
                    bottom,
                    divider,
                }
            } else {
                MTextNodeKind::Stack {
                    top: arg.to_string(),
                    bottom: String::new(),
                    divider: StackDivider::ToleranceNoBar,
                }
            }
        }
        b'p' => MTextNodeKind::Paragraph(parse_paragraph_props(arg)),
        _ => MTextNodeKind::UnknownCode {
            code: full_raw.to_string(),
        },
    }
}

fn parse_paragraph_props(arg: &str) -> ParagraphProps {
    let mut props = ParagraphProps::default();
    let mut i = 0;
    let bytes = arg.as_bytes();

    while i < bytes.len() {
        let key = bytes[i];
        match key {
            b'i' | b'l' | b'r' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b',' {
                    i += 1;
                }
                if let Ok(v) = arg[start..i].trim().parse::<f64>() {
                    match key {
                        b'i' => props.first_indent = Some(v),
                        b'l' => props.left_indent = Some(v),
                        b'r' => props.right_indent = Some(v),
                        _ => {}
                    }
                }
                if i < bytes.len() && bytes[i] == b',' {
                    i += 1;
                }
            }
            b'q' => {
                i += 1;
                if i < bytes.len() {
                    props.align = match bytes[i] {
                        b'l' => Some(ParagraphAlign::Left),
                        b'c' => Some(ParagraphAlign::Center),
                        b'r' => Some(ParagraphAlign::Right),
                        b'j' => Some(ParagraphAlign::Justified),
                        b'd' => Some(ParagraphAlign::Distributed),
                        _ => None,
                    };
                    i += 1;
                }
                while i < bytes.len() && bytes[i] != b',' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b',' {
                    i += 1;
                }
            }
            b't' => {
                i += 1;
                let start = i;
                while i < bytes.len() {
                    i += 1;
                }
                for tok in arg[start..i].split(',') {
                    if let Ok(v) = tok.trim().parse::<f64>() {
                        props.tab_stops.push(v);
                    }
                }
            }
            _ => {
                while i < bytes.len() && bytes[i] != b',' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b',' {
                    i += 1;
                }
            }
        }
    }

    props
}

// ---------------------------------------------------------------------------
// Font Registry & Layout Engine
// ---------------------------------------------------------------------------

/// Loaded binary fonts (`.shx` or `.ttf`/`.otf`) available during layout.
/// Any font not present in [`FontRegistry`] automatically falls back to the metric-matched
/// clean-room stroke font and logs an entry in [`FontSubstitutionReport`].
#[derive(Debug, Clone, Default)]
pub struct FontRegistry {
    shx_fonts: HashMap<String, ShxFont>,
    #[cfg(feature = "truetype")]
    ttf_fonts: HashMap<String, Vec<u8>>,
}

impl FontRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_shx(&mut self, name: &str, font: ShxFont) {
        self.shx_fonts.insert(normalize_font_key(name), font);
    }

    #[cfg(feature = "truetype")]
    pub fn register_truetype(&mut self, name: &str, font_bytes: Vec<u8>) {
        self.ttf_fonts.insert(normalize_font_key(name), font_bytes);
    }

    pub fn get_shx(&self, name: &str) -> Option<&ShxFont> {
        self.shx_fonts.get(&normalize_font_key(name))
    }

    #[cfg(feature = "truetype")]
    pub fn get_truetype(&self, name: &str) -> Option<&[u8]> {
        self.ttf_fonts
            .get(&normalize_font_key(name))
            .map(|v| v.as_slice())
    }
}

fn normalize_font_key(name: &str) -> String {
    name.rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_ascii_lowercase()
}

/// Active formatting state while evaluating MTEXT runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedCharStyle {
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub height: f64,
    pub width_factor: f64,
    pub tracking: f64,
    pub oblique_deg: f64,
    pub color: CadTextColor,
    pub vertical_align: u8,
    pub underline: bool,
    pub overline: bool,
    pub strikethrough: bool,
}

/// One positioned character/glyph on the 2D drawing plane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionedGlyph {
    pub ch: char,
    /// Byte offset of this character in `plain_text` (used for live HTML input caret synchronization!).
    pub plain_byte_offset: usize,
    /// Byte length of this character in `plain_text`.
    pub plain_byte_len: usize,
    /// Byte span in the raw MTEXT markup string.
    pub raw_span: Range<usize>,
    /// World-space baseline start point `[x, y]` of this glyph cell.
    pub baseline_start: [f64; 2],
    /// World-space baseline end point `[x, y]` of this glyph cell.
    pub baseline_end: [f64; 2],
    pub advance: f64,
    pub height: f64,
    pub rtl: bool,
    pub color: CadTextColor,
    /// 2D vector stroke polylines in world coordinates.
    pub polylines: Vec<Vec<[f64; 2]>>,
    /// Filled 2D triangles in world coordinates (populated when rendered via TrueType outlines).
    pub triangles: Vec<[[f64; 2]; 3]>,
    pub bounds: BoundingBox2D,
}

/// Decoration line (underline, overline, strikethrough, or stacked fraction bar) in world coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextDecorationLine {
    pub kind: DecorationKind,
    pub start: [f64; 2],
    pub end: [f64; 2],
    pub color: CadTextColor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecorationKind {
    Underline,
    Overline,
    Strikethrough,
    FractionBar,
}

/// One laid-out visual line inside [`TextLayoutResult`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaidOutLine {
    pub line_index: usize,
    /// Logical text of this wrapped line.
    pub logical_text: String,
    /// Visual left-to-right display text of this line.
    pub visual_text: String,
    /// Byte range `[start..end)` of this line in `TextLayoutResult.plain_text`.
    pub plain_byte_range: Range<usize>,
    /// World-space start of this line's left visual edge on the baseline.
    pub baseline_origin: [f64; 2],
    /// Unit vector `[ux, uy]` along the baseline (left-to-right visual direction).
    pub dir_along: [f64; 2],
    /// Unit vector `[-uy, ux]` perpendicular up from the baseline.
    pub dir_up: [f64; 2],
    pub width: f64,
    pub max_height: f64,
    pub base_rtl: bool,
    pub glyphs: Vec<PositionedGlyph>,
    pub decorations: Vec<TextDecorationLine>,
    pub bounds: BoundingBox2D,
}

/// Caret rectangle in world space for synchronizing a live HTML `<input>` / `<textarea>` caret overlay.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CaretRect {
    /// Bottom point of the caret on the line's baseline `[x, y]`.
    pub baseline_point: [f64; 2],
    /// Top point of the caret `[x, y]`.
    pub top_point: [f64; 2],
    pub height: f64,
    pub rotation_deg: f64,
    pub line_index: usize,
    pub rtl: bool,
}

/// Result of hit-testing a 2D canvas click/tap against a [`TextLayoutResult`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CaretHit {
    /// UTF-8 byte offset into `TextLayoutResult.plain_text`.
    pub plain_byte_offset: usize,
    pub line_index: usize,
    pub distance: f64,
    pub caret: CaretRect,
}

/// Complete layout output for an `MTEXT` or single-line `TEXT` entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLayoutResult {
    /// Logical plain text across all lines (used as value of the live HTML `<textarea>` overlay).
    pub plain_text: String,
    pub hebrew_detection: HebrewDetectionResult,
    pub lines: Vec<LaidOutLine>,
    pub bounds: BoundingBox2D,
    pub substitutions: FontSubstitutionReport,
}

impl TextLayoutResult {
    /// Map a 2D world point (mouse click / touch / pen) to the nearest character boundary
    /// byte offset in `self.plain_text`, returning both the byte offset and exact [`CaretRect`].
    pub fn point_to_byte_offset(&self, point: [f64; 2]) -> CaretHit {
        if self.lines.is_empty() {
            let caret = CaretRect {
                baseline_point: point,
                top_point: [point[0], point[1] + 1.0],
                height: 1.0,
                rotation_deg: 0.0,
                line_index: 0,
                rtl: self.hebrew_detection.base_rtl,
            };
            return CaretHit {
                plain_byte_offset: 0,
                line_index: 0,
                distance: 0.0,
                caret,
            };
        }

        // 1. Find the line with smallest perpendicular distance to its vertical band `[baseline .. baseline + height]`
        let mut best_line_idx = 0usize;
        let mut best_perp_dist = f64::INFINITY;
        for (idx, line) in self.lines.iter().enumerate() {
            let rel_x = point[0] - line.baseline_origin[0];
            let rel_y = point[1] - line.baseline_origin[1];
            let up_proj = rel_x * line.dir_up[0] + rel_y * line.dir_up[1];
            let band_dist = if up_proj < 0.0 {
                -up_proj
            } else if up_proj > line.max_height {
                up_proj - line.max_height
            } else {
                0.0
            };
            if band_dist < best_perp_dist {
                best_perp_dist = band_dist;
                best_line_idx = idx;
            }
        }

        let line = &self.lines[best_line_idx];
        let rel_x = point[0] - line.baseline_origin[0];
        let rel_y = point[1] - line.baseline_origin[1];
        let along_proj = rel_x * line.dir_along[0] + rel_y * line.dir_along[1];

        if line.glyphs.is_empty() {
            let byte_off = line.plain_byte_range.start;
            let caret = self.byte_offset_to_caret_rect(byte_off);
            let dist =
                (point[0] - caret.baseline_point[0]).hypot(point[1] - caret.baseline_point[1]);
            return CaretHit {
                plain_byte_offset: byte_off,
                line_index: best_line_idx,
                distance: dist,
                caret,
            };
        }

        // 2. Test each glyph's left and right visual edges along the baseline
        let mut best_byte_off = line.plain_byte_range.start;
        let mut best_x_dist = f64::INFINITY;

        for g in &line.glyphs {
            let g_start_along = (g.baseline_start[0] - line.baseline_origin[0]) * line.dir_along[0]
                + (g.baseline_start[1] - line.baseline_origin[1]) * line.dir_along[1];
            let g_end_along = g_start_along + g.advance;

            // For an LTR glyph, left edge = before character (`plain_byte_offset`),
            // right edge = after character (`plain_byte_offset + plain_byte_len`).
            // For an RTL glyph, right edge = before character (`plain_byte_offset`),
            // left edge = after character (`plain_byte_offset + plain_byte_len`)!
            let (left_byte, right_byte) = if g.rtl {
                (g.plain_byte_offset + g.plain_byte_len, g.plain_byte_offset)
            } else {
                (g.plain_byte_offset, g.plain_byte_offset + g.plain_byte_len)
            };

            let d_left = (along_proj - g_start_along).abs();
            if d_left < best_x_dist {
                best_x_dist = d_left;
                best_byte_off = left_byte;
            }
            let d_right = (along_proj - g_end_along).abs();
            if d_right < best_x_dist {
                best_x_dist = d_right;
                best_byte_off = right_byte;
            }
        }

        let caret = self.byte_offset_to_caret_rect(best_byte_off);
        let dist = (point[0] - caret.baseline_point[0]).hypot(point[1] - caret.baseline_point[1]);
        CaretHit {
            plain_byte_offset: best_byte_off,
            line_index: best_line_idx,
            distance: dist,
            caret,
        }
    }

    /// Compute the exact world-space [`CaretRect`] for a UTF-8 byte offset in `self.plain_text`.
    pub fn byte_offset_to_caret_rect(&self, plain_byte_offset: usize) -> CaretRect {
        if self.lines.is_empty() {
            return CaretRect {
                baseline_point: [0.0, 0.0],
                top_point: [0.0, 1.0],
                height: 1.0,
                rotation_deg: 0.0,
                line_index: 0,
                rtl: self.hebrew_detection.base_rtl,
            };
        }

        let clamped = plain_byte_offset.min(self.plain_text.len());

        // Locate the line containing `clamped`
        let mut target_line = &self.lines[self.lines.len() - 1];
        for line in &self.lines {
            if clamped >= line.plain_byte_range.start && clamped <= line.plain_byte_range.end {
                target_line = line;
                break;
            }
        }

        let rot_deg = target_line.dir_along[1]
            .atan2(target_line.dir_along[0])
            .to_degrees();

        // Search glyphs in `target_line`:
        // 1) Exact start of a glyph (`g.plain_byte_offset == clamped`)
        for g in &target_line.glyphs {
            if g.plain_byte_offset == clamped {
                let base = if g.rtl {
                    g.baseline_end
                } else {
                    g.baseline_start
                };
                return CaretRect {
                    baseline_point: base,
                    top_point: [
                        base[0] + target_line.dir_up[0] * g.height,
                        base[1] + target_line.dir_up[1] * g.height,
                    ],
                    height: g.height,
                    rotation_deg: rot_deg,
                    line_index: target_line.line_index,
                    rtl: g.rtl,
                };
            }
        }
        // 2) Exact end of a glyph (`g.plain_byte_offset + g.plain_byte_len == clamped`)
        for g in &target_line.glyphs {
            if g.plain_byte_offset + g.plain_byte_len == clamped {
                let base = if g.rtl {
                    g.baseline_start
                } else {
                    g.baseline_end
                };
                return CaretRect {
                    baseline_point: base,
                    top_point: [
                        base[0] + target_line.dir_up[0] * g.height,
                        base[1] + target_line.dir_up[1] * g.height,
                    ],
                    height: g.height,
                    rotation_deg: rot_deg,
                    line_index: target_line.line_index,
                    rtl: g.rtl,
                };
            }
        }

        // 3) Empty line or offset between clusters: fall back to line start/end according to base_rtl
        let h = target_line.max_height.max(1e-3);
        let base = if target_line.base_rtl {
            [
                target_line.baseline_origin[0] + target_line.dir_along[0] * target_line.width,
                target_line.baseline_origin[1] + target_line.dir_along[1] * target_line.width,
            ]
        } else {
            target_line.baseline_origin
        };
        CaretRect {
            baseline_point: base,
            top_point: [
                base[0] + target_line.dir_up[0] * h,
                base[1] + target_line.dir_up[1] * h,
            ],
            height: h,
            rotation_deg: rot_deg,
            line_index: target_line.line_index,
            rtl: target_line.base_rtl,
        }
    }
}

/// Parameters for laying out a rich `MTEXT` entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MTextLayoutParams {
    /// Anchor position `[x, y]` in local/block coordinates.
    pub insert_point: [f64; 2],
    /// Nominal capital height (DXF code 40).
    pub nominal_height: f64,
    /// Rotation angle in degrees counter-clockwise (DXF code 50).
    pub rotation_deg: f64,
    /// Attachment anchor (DXF code 71: `1..=9`).
    pub attachment: AttachmentPoint,
    /// Column reference wrap width (`0.0` = no automatic wrapping, break only at `\P`).
    pub reference_width: f64,
    /// Line spacing multiplier (`1.0` = default `5/3 * height`).
    pub line_spacing_factor: f64,
    /// Base font name from the CAD `STYLE` table (e.g. `"simplex.shx"`, `"Heebo-Regular.ttf"`).
    pub default_font: String,
    /// Base CAD style name (e.g. `"STANDARD"`, `"HEBREW"`).
    pub style_name: Option<String>,
    /// Base width factor from CAD `STYLE` (`1.0` default).
    pub default_width_factor: f64,
    /// Base color (`CadTextColor::ByLayer` default).
    pub default_color: CadTextColor,
    /// Optional 2x3 affine transform `[a, b, tx, c, d, ty]` from enclosing `INSERT` blocks.
    pub transform: [f64; 6],
    /// Whether bytes came from DOS-862 (`CP862`).
    pub from_dos862: bool,
}

impl Default for MTextLayoutParams {
    fn default() -> Self {
        Self {
            insert_point: [0.0, 0.0],
            nominal_height: 2.5,
            rotation_deg: 0.0,
            attachment: AttachmentPoint::TopLeft,
            reference_width: 0.0,
            line_spacing_factor: 1.0,
            default_font: "simplex.shx".to_string(),
            style_name: None,
            default_width_factor: 1.0,
            default_color: CadTextColor::ByLayer,
            transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            from_dos862: false,
        }
    }
}

/// Parameters for laying out a single-line CAD `TEXT` or `ATTRIB` entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SingleTextLayoutParams {
    pub first_point: [f64; 2],
    pub second_point: Option<[f64; 2]>,
    pub height: f64,
    pub rotation_deg: f64,
    pub horizontal_align: HorizontalTextAlign,
    pub vertical_align: VerticalTextAlign,
    /// DXF group 71 bit 2 (`2` = backward).
    pub backward: bool,
    /// DXF group 71 bit 4 (`4` = upside down).
    pub upside_down: bool,
    pub width_factor: f64,
    pub oblique_deg: f64,
    pub font: String,
    pub style_name: Option<String>,
    pub color: CadTextColor,
    pub transform: [f64; 6],
    pub from_dos862: bool,
}

impl Default for SingleTextLayoutParams {
    fn default() -> Self {
        Self {
            first_point: [0.0, 0.0],
            second_point: None,
            height: 2.5,
            rotation_deg: 0.0,
            horizontal_align: HorizontalTextAlign::Left,
            vertical_align: VerticalTextAlign::Baseline,
            backward: false,
            upside_down: false,
            width_factor: 1.0,
            oblique_deg: 0.0,
            font: "simplex.shx".to_string(),
            style_name: None,
            color: CadTextColor::ByLayer,
            transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            from_dos862: false,
        }
    }
}

// Internal styled atom for MTEXT layout & word wrapping
#[derive(Debug, Clone)]
enum StyledAtom {
    Char {
        ch: char,
        non_breaking: bool,
        style: ResolvedCharStyle,
        raw_span: Range<usize>,
        plain_byte_offset: usize,
        plain_byte_len: usize,
        advance: f64,
    },
    Stack {
        top: String,
        bottom: String,
        divider: StackDivider,
        style: ResolvedCharStyle,
        raw_span: Range<usize>,
        plain_byte_offset: usize,
        plain_byte_len: usize,
        advance: f64,
    },
    Tab {
        style: ResolvedCharStyle,
        raw_span: Range<usize>,
        plain_byte_offset: usize,
    },
}

#[derive(Debug, Clone)]
struct LogicalParagraph {
    props: ParagraphProps,
    atoms: Vec<StyledAtom>,
    plain_start: usize,
    plain_end: usize,
}

/// Lay out a rich `MTEXT` string into positioned vector glyphs, decorations, bounding boxes,
/// Hebrew BiDi metadata, and font substitution records.
pub fn layout_mtext(
    raw_mtext: &str,
    params: &MTextLayoutParams,
    fonts: &FontRegistry,
) -> TextLayoutResult {
    let doc = MTextDocument::parse(raw_mtext);
    layout_mtext_document(&doc, params, fonts)
}

/// Lay out an already-parsed [`MTextDocument`].
pub fn layout_mtext_document(
    doc: &MTextDocument,
    params: &MTextLayoutParams,
    fonts: &FontRegistry,
) -> TextLayoutResult {
    let mut substitutions = FontSubstitutionReport::new();
    let base_style = ResolvedCharStyle {
        font: params.default_font.clone(),
        bold: false,
        italic: false,
        height: params.nominal_height.max(1e-6),
        width_factor: params.default_width_factor.max(1e-3),
        tracking: 1.0,
        oblique_deg: 0.0,
        color: params.default_color,
        vertical_align: 0,
        underline: false,
        overline: false,
        strikethrough: false,
    };

    let mut plain_text = String::new();
    let mut paragraphs: Vec<LogicalParagraph> = vec![LogicalParagraph {
        props: ParagraphProps::default(),
        atoms: Vec::new(),
        plain_start: 0,
        plain_end: 0,
    }];

    let mut active_style = base_style.clone();
    flatten_ast_to_paragraphs(
        &doc.nodes,
        params.nominal_height.max(1e-6),
        &mut active_style,
        &mut plain_text,
        &mut paragraphs,
        fonts,
        &mut substitutions,
    );
    if let Some(last_p) = paragraphs.last_mut() {
        last_p.plain_end = plain_text.len();
    }

    // Detect overall Hebrew storage convention across the document
    let heb_ctx = HebrewStyleContext {
        font_name: Some(params.default_font.clone()),
        style_name: params.style_name.clone(),
        backward_flag: false,
        from_dos862: params.from_dos862,
    };
    let hebrew_detection = detect_hebrew_order(&plain_text, &heb_ctx);

    // Wrap paragraphs into lines according to `params.reference_width`
    let mut wrapped_lines: Vec<(ParagraphProps, Vec<StyledAtom>, Range<usize>)> = Vec::new();
    for para in paragraphs {
        wrap_paragraph(para, params.reference_width, &mut wrapped_lines);
    }
    // Strip trailing completely empty line if multiple lines end with `\P`
    while wrapped_lines.len() > 1 && wrapped_lines.last().unwrap().1.is_empty() {
        wrapped_lines.pop();
    }

    // Compute line step and total block dimensions
    let step = MTEXT_LINE_STEP_RATIO
        * params.nominal_height.max(1e-6)
        * if params.line_spacing_factor > 0.0 {
            params.line_spacing_factor
        } else {
            1.0
        };

    let line_widths: Vec<f64> = wrapped_lines
        .iter()
        .map(|(props, atoms, _)| measure_atoms_width(atoms, props))
        .collect();
    let widest = line_widths.iter().copied().fold(0.0f64, f64::max);
    let box_width = if params.reference_width > 0.0 {
        params.reference_width
    } else {
        widest
    };

    let num_lines = wrapped_lines.len();
    let first_line_h = wrapped_lines
        .first()
        .map(|(_, atoms, _)| max_atom_height(atoms, params.nominal_height))
        .unwrap_or(params.nominal_height);
    let block_height = if num_lines == 0 {
        0.0
    } else {
        first_line_h + ((num_lines - 1) as f64) * step
    };

    let (attach_col, attach_row) = params.attachment.grid_coords();
    let top_y_local = match attach_row {
        0 => 0.0,
        1 => block_height * 0.5,
        _ => block_height,
    };

    // Transform anchor & basis vectors through entity rotation + enclosing block matrix
    let rot_rad = params.rotation_deg.to_radians();
    let ux_local = rot_rad.cos();
    let uy_local = rot_rad.sin();
    let m = &params.transform;
    let det = m[0] * m[4] - m[1] * m[3];
    let mut along_world = [
        m[0] * ux_local + m[1] * uy_local,
        m[3] * ux_local + m[4] * uy_local,
    ];
    let stretch_along = along_world[0].hypot(along_world[1]).max(1e-9);
    along_world[0] /= stretch_along;
    along_world[1] /= stretch_along;
    let mirrored_block = det < 0.0;
    if mirrored_block {
        // Keep letters readable (never mirror text glyphs in a mirrored block, matching dxf_text.py!)
        along_world[0] = -along_world[0];
        along_world[1] = -along_world[1];
    }
    let scale_perp = if det.abs() > 1e-12 {
        det.abs() / stretch_along
    } else {
        1.0
    };
    let dir_up = [-along_world[1], along_world[0]];

    let mut laid_out_lines = Vec::with_capacity(num_lines);
    let mut total_bounds = BoundingBox2D::empty();

    for (line_idx, ((props, atoms, plain_range), &line_w)) in wrapped_lines
        .into_iter()
        .zip(line_widths.iter())
        .enumerate()
    {
        let line_h = max_atom_height(&atoms, params.nominal_height);
        let y_local = top_y_local - first_line_h - (line_idx as f64) * step;

        // Horizontal alignment column (`0` = left, `1` = center, `2` = right)
        let mut eff_col = match props.align {
            Some(ParagraphAlign::Left) => 0,
            Some(ParagraphAlign::Center) => 1,
            Some(ParagraphAlign::Right) => 2,
            _ => attach_col,
        };
        if mirrored_block {
            eff_col = 2 - eff_col;
        }

        // Compute left-edge X of this line in local text coordinates relative to `insert_point`
        let box_left_local = match attach_col {
            0 => 0.0,
            1 => -0.5 * box_width,
            _ => -box_width,
        };
        let indent = if line_idx == 0 {
            props.left_indent.unwrap_or(0.0) + props.first_indent.unwrap_or(0.0)
        } else {
            props.left_indent.unwrap_or(0.0)
        };
        let line_start_x_local = match eff_col {
            0 => box_left_local + indent,
            1 => box_left_local + 0.5 * (box_width - line_w),
            _ => box_left_local + box_width - line_w - props.right_indent.unwrap_or(0.0),
        };

        // Map local line origin `(line_start_x_local, y_local)` to world coordinates
        let lx = params.insert_point[0] + line_start_x_local * ux_local - y_local * uy_local;
        let ly = params.insert_point[1] + line_start_x_local * uy_local + y_local * ux_local;
        let world_origin = [m[0] * lx + m[1] * ly + m[2], m[3] * lx + m[4] * ly + m[5]];

        let laid_line = place_visual_line(
            line_idx,
            &atoms,
            &props,
            plain_range,
            world_origin,
            along_world,
            dir_up,
            stretch_along,
            scale_perp,
            line_h,
            &hebrew_detection,
            fonts,
            &mut substitutions,
        );
        total_bounds.merge(&laid_line.bounds);
        laid_out_lines.push(laid_line);
    }

    TextLayoutResult {
        plain_text,
        hebrew_detection,
        lines: laid_out_lines,
        bounds: total_bounds.normalized_or_zero(),
        substitutions,
    }
}

/// Lay out a single-line CAD `TEXT` or `ATTRIB` entity (supporting `Left`, `Center`, `Right`,
/// `Aligned`, `Middle`, `Fit`, `Baseline`/`Bottom`/`Middle`/`Top`, `%%c`/`%%d`/`%%p`/`%%u`/`%%o`,
/// Hebrew BiDi & visual-order detection, and mirrored block transforms).
pub fn layout_single_text(
    raw_text: &str,
    params: &SingleTextLayoutParams,
    fonts: &FontRegistry,
) -> TextLayoutResult {
    let mut substitutions = FontSubstitutionReport::new();
    let expanded = expand_cad_percent_codes(raw_text);
    let plain_text = expanded.text;

    let heb_ctx = HebrewStyleContext {
        font_name: Some(params.font.clone()),
        style_name: params.style_name.clone(),
        backward_flag: params.backward,
        from_dos862: params.from_dos862,
    };
    let hebrew_detection = detect_hebrew_order(&plain_text, &heb_ctx);

    // Build styled atoms respecting `%%u`, `%%o`, `%%k` inline toggles
    let mut underline = false;
    let mut overline = false;
    let mut strikethrough = false;
    let mut toggle_idx = 0usize;

    let mut atoms = Vec::new();
    for (byte_off, ch) in plain_text.char_indices() {
        while toggle_idx < expanded.toggles.len()
            && expanded.toggles[toggle_idx].byte_offset <= byte_off
        {
            match expanded.toggles[toggle_idx].kind {
                CadToggleKind::Underline => underline = !underline,
                CadToggleKind::Overline => overline = !overline,
                CadToggleKind::Strikethrough => strikethrough = !strikethrough,
            }
            toggle_idx += 1;
        }
        let style = ResolvedCharStyle {
            font: params.font.clone(),
            bold: false,
            italic: false,
            height: params.height.max(1e-6),
            width_factor: params.width_factor.max(1e-3),
            tracking: 1.0,
            oblique_deg: params.oblique_deg,
            color: params.color,
            vertical_align: 0,
            underline,
            overline,
            strikethrough,
        };
        let adv = measure_char_advance(ch, &style, fonts, &mut substitutions);
        atoms.push(StyledAtom::Char {
            ch,
            non_breaking: ch == '\u{00A0}',
            style,
            raw_span: 0..raw_text.len(),
            plain_byte_offset: byte_off,
            plain_byte_len: ch.len_utf8(),
            advance: adv,
        });
    }

    let natural_w: f64 = atoms
        .iter()
        .map(|a| match a {
            StyledAtom::Char { advance, .. } | StyledAtom::Stack { advance, .. } => *advance,
            StyledAtom::Tab { .. } => 0.0,
        })
        .sum();

    // Resolve justification anchor, rotation, and horizontal/vertical scale (`Aligned` vs `Fit`)
    let mut anchor = params.first_point;
    let mut rot_deg = params.rotation_deg;
    let mut fit_scale_x = 1.0;
    let mut fit_scale_y = 1.0;
    let mut h_align_col = 0usize; // 0 = left, 1 = center, 2 = right

    if let Some(p2) = params.second_point {
        if matches!(
            params.horizontal_align,
            HorizontalTextAlign::Aligned | HorizontalTextAlign::Fit
        ) {
            let span = (p2[0] - params.first_point[0]).hypot(p2[1] - params.first_point[1]);
            if span > 1e-9 {
                rot_deg = (p2[1] - params.first_point[1])
                    .atan2(p2[0] - params.first_point[0])
                    .to_degrees();
                if natural_w > 1e-9 {
                    fit_scale_x = span / natural_w;
                    if params.horizontal_align == HorizontalTextAlign::Aligned {
                        fit_scale_y = fit_scale_x;
                    }
                }
            }
        } else if params.horizontal_align != HorizontalTextAlign::Left
            || params.vertical_align != VerticalTextAlign::Baseline
        {
            anchor = p2;
            h_align_col = match params.horizontal_align {
                HorizontalTextAlign::Center | HorizontalTextAlign::Middle => 1,
                HorizontalTextAlign::Right => 2,
                _ => 0,
            };
        }
    } else {
        h_align_col = match params.horizontal_align {
            HorizontalTextAlign::Center | HorizontalTextAlign::Middle => 1,
            HorizontalTextAlign::Right => 2,
            _ => 0,
        };
    }

    let eff_height = params.height.max(1e-6) * fit_scale_y;
    let up_offset = if params.horizontal_align == HorizontalTextAlign::Middle
        || params.vertical_align == VerticalTextAlign::Middle
    {
        -0.5 * eff_height
    } else {
        match params.vertical_align {
            VerticalTextAlign::Baseline => 0.0,
            VerticalTextAlign::Bottom => eff_height * TEXT_DESCENT_RATIO,
            VerticalTextAlign::Middle => -0.5 * eff_height,
            VerticalTextAlign::Top => -eff_height,
        }
    };

    let scaled_w = natural_w * fit_scale_x;
    let rot_rad = rot_deg.to_radians();
    let ux = rot_rad.cos();
    let uy = rot_rad.sin();

    // Compose upside_down flag (`flags & 4`) if set; backward (`flags & 2`) is already handled in `hebrew_detection`.
    let m = &params.transform;
    let det = m[0] * m[4] - m[1] * m[3];
    let mut along_world = [m[0] * ux + m[1] * uy, m[3] * ux + m[4] * uy];
    let stretch_along = along_world[0].hypot(along_world[1]).max(1e-9);
    along_world[0] /= stretch_along;
    along_world[1] /= stretch_along;
    if det < 0.0 {
        along_world[0] = -along_world[0];
        along_world[1] = -along_world[1];
        h_align_col = 2 - h_align_col;
    }
    let along_offset = match h_align_col {
        0 => 0.0,
        1 => -0.5 * scaled_w,
        _ => -scaled_w,
    };

    let lx = anchor[0] + along_offset * ux - up_offset * uy;
    let ly = anchor[1] + along_offset * uy + up_offset * ux;
    let world_origin = [m[0] * lx + m[1] * ly + m[2], m[3] * lx + m[4] * ly + m[5]];
    let mut dir_up = [-along_world[1], along_world[0]];
    if params.upside_down {
        dir_up = [-dir_up[0], -dir_up[1]];
    }
    let scale_perp = (if det.abs() > 1e-12 {
        det.abs() / stretch_along
    } else {
        1.0
    }) * fit_scale_y;

    let laid_line = place_visual_line(
        0,
        &atoms,
        &ParagraphProps::default(),
        0..plain_text.len(),
        world_origin,
        along_world,
        dir_up,
        stretch_along * fit_scale_x,
        scale_perp,
        eff_height,
        &hebrew_detection,
        fonts,
        &mut substitutions,
    );
    let bounds = laid_line.bounds;

    TextLayoutResult {
        plain_text,
        hebrew_detection,
        lines: vec![laid_line],
        bounds: bounds.normalized_or_zero(),
        substitutions,
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_ast_to_paragraphs(
    nodes: &[MTextNode],
    nominal_height: f64,
    style: &mut ResolvedCharStyle,
    plain_text: &mut String,
    paragraphs: &mut Vec<LogicalParagraph>,
    fonts: &FontRegistry,
    substitutions: &mut FontSubstitutionReport,
) {
    for node in nodes {
        match &node.node {
            MTextNodeKind::Text { text } => {
                let expanded = expand_cad_percent_codes(text);
                let mut toggle_idx = 0usize;
                for (local_b, ch) in expanded.text.char_indices() {
                    while toggle_idx < expanded.toggles.len()
                        && expanded.toggles[toggle_idx].byte_offset <= local_b
                    {
                        match expanded.toggles[toggle_idx].kind {
                            CadToggleKind::Underline => style.underline = !style.underline,
                            CadToggleKind::Overline => style.overline = !style.overline,
                            CadToggleKind::Strikethrough => {
                                style.strikethrough = !style.strikethrough
                            }
                        }
                        toggle_idx += 1;
                    }
                    let plain_off = plain_text.len();
                    plain_text.push(ch);
                    let adv = measure_char_advance(ch, style, fonts, substitutions);
                    paragraphs.last_mut().unwrap().atoms.push(StyledAtom::Char {
                        ch,
                        non_breaking: false,
                        style: style.clone(),
                        raw_span: node.raw_span.clone(),
                        plain_byte_offset: plain_off,
                        plain_byte_len: ch.len_utf8(),
                        advance: adv,
                    });
                }
            }
            MTextNodeKind::NonBreakingSpace => {
                let ch = '\u{00A0}';
                let plain_off = plain_text.len();
                plain_text.push(ch);
                let adv = measure_char_advance(' ', style, fonts, substitutions);
                paragraphs.last_mut().unwrap().atoms.push(StyledAtom::Char {
                    ch,
                    non_breaking: true,
                    style: style.clone(),
                    raw_span: node.raw_span.clone(),
                    plain_byte_offset: plain_off,
                    plain_byte_len: ch.len_utf8(),
                    advance: adv,
                });
            }
            MTextNodeKind::ParagraphBreak => {
                paragraphs.last_mut().unwrap().plain_end = plain_text.len();
                plain_text.push('\n');
                let inherited_props = paragraphs.last().unwrap().props.clone();
                paragraphs.push(LogicalParagraph {
                    props: inherited_props,
                    atoms: Vec::new(),
                    plain_start: plain_text.len(),
                    plain_end: plain_text.len(),
                });
            }
            MTextNodeKind::Tab => {
                let plain_off = plain_text.len();
                plain_text.push('\t');
                paragraphs.last_mut().unwrap().atoms.push(StyledAtom::Tab {
                    style: style.clone(),
                    raw_span: node.raw_span.clone(),
                    plain_byte_offset: plain_off,
                });
            }
            MTextNodeKind::Group { children } => {
                let saved = style.clone();
                flatten_ast_to_paragraphs(
                    children,
                    nominal_height,
                    style,
                    plain_text,
                    paragraphs,
                    fonts,
                    substitutions,
                );
                *style = saved;
            }
            MTextNodeKind::Font(f) => {
                style.font = f.family.clone();
                style.bold = f.bold;
                style.italic = f.italic;
            }
            MTextNodeKind::Height(HeightSpec::Absolute(h)) => {
                if *h > 0.0 {
                    style.height = *h;
                }
            }
            MTextNodeKind::Height(HeightSpec::Relative(mult)) => {
                if *mult > 0.0 {
                    style.height *= *mult;
                }
            }
            MTextNodeKind::WidthFactor(w) => {
                if *w > 0.0 {
                    style.width_factor = *w;
                }
            }
            MTextNodeKind::Tracking(t) => {
                if *t > 0.0 {
                    style.tracking = *t;
                }
            }
            MTextNodeKind::ObliqueDeg(q) => {
                style.oblique_deg = *q;
            }
            MTextNodeKind::Color(c) => {
                style.color = *c;
            }
            MTextNodeKind::VerticalAlignment(a) => {
                style.vertical_align = *a;
            }
            MTextNodeKind::Underline(on) => style.underline = *on,
            MTextNodeKind::Overline(on) => style.overline = *on,
            MTextNodeKind::Strikethrough(on) => style.strikethrough = *on,
            MTextNodeKind::Paragraph(p) => {
                paragraphs.last_mut().unwrap().props = p.clone();
            }
            MTextNodeKind::Stack {
                top,
                bottom,
                divider,
            } => {
                let exp_top = expand_cad_percent_codes(top).text;
                let exp_bot = expand_cad_percent_codes(bottom).text;
                let plain_off = plain_text.len();
                plain_text.push_str(&exp_top);
                if matches!(divider, StackDivider::ToleranceNoBar) {
                    if !exp_top.is_empty() && !exp_bot.is_empty() {
                        plain_text.push(' ');
                    }
                } else {
                    plain_text.push('/');
                }
                plain_text.push_str(&exp_bot);
                let plain_len = plain_text.len() - plain_off;

                let mut sub_style = style.clone();
                sub_style.height *= 0.7;
                let top_w: f64 = exp_top
                    .chars()
                    .map(|c| measure_char_advance(c, &sub_style, fonts, substitutions))
                    .sum();
                let bot_w: f64 = exp_bot
                    .chars()
                    .map(|c| measure_char_advance(c, &sub_style, fonts, substitutions))
                    .sum();
                let adv = top_w.max(bot_w) + 0.15 * style.height;

                paragraphs
                    .last_mut()
                    .unwrap()
                    .atoms
                    .push(StyledAtom::Stack {
                        top: exp_top,
                        bottom: exp_bot,
                        divider: *divider,
                        style: style.clone(),
                        raw_span: node.raw_span.clone(),
                        plain_byte_offset: plain_off,
                        plain_byte_len: plain_len,
                        advance: adv,
                    });
            }
            MTextNodeKind::UnknownCode { .. } => {}
        }
    }
    let _ = nominal_height;
}

fn measure_char_advance(
    ch: char,
    style: &ResolvedCharStyle,
    fonts: &FontRegistry,
    substitutions: &mut FontSubstitutionReport,
) -> f64 {
    if let Some(shx) = fonts.get_shx(&style.font) {
        let code = ch as u32;
        if shx.has_glyph(code) {
            let opts = ShxEvalOptions {
                target_height: style.height,
                width_factor: style.width_factor,
                oblique_rad: style.oblique_deg.to_radians(),
                vertical: false,
                arc_segments_per_circle: 16,
            };
            if let Ok(geom) = shx.evaluate_glyph(code, &opts) {
                if geom.advance[0] > 0.0 {
                    return geom.advance[0] * style.tracking;
                }
            }
        }
    }

    #[cfg(feature = "truetype")]
    if let Some(ttf_bytes) = fonts.get_truetype(&style.font) {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let opts = crate::truetype::TrueTypeShapeOptions {
            cap_height: style.height,
            width_factor: style.width_factor,
            tracking: style.tracking,
            oblique_rad: style.oblique_deg.to_radians(),
            rtl: crate::bidi::is_hebrew_letter(ch),
            face_index: 0,
            flatten_tolerance_ratio: 0.02,
            triangulate: false,
        };
        if let Ok(run) = crate::truetype::shape_truetype_run(ttf_bytes, s, &opts) {
            if run.total_advance_x > 0.0 {
                return run.total_advance_x;
            }
        }
    }

    let profile = FontWidthProfile::for_font_name(&style.font);
    substitutions.record_substitution(&style.font, profile);
    calibrated_char_advance_ratio(ch, profile) * style.height * style.width_factor * style.tracking
}

fn wrap_paragraph(
    para: LogicalParagraph,
    reference_width: f64,
    out: &mut Vec<(ParagraphProps, Vec<StyledAtom>, Range<usize>)>,
) {
    if para.atoms.is_empty() || reference_width <= 0.0 {
        out.push((para.props, para.atoms, para.plain_start..para.plain_end));
        return;
    }

    let mut current_line: Vec<StyledAtom> = Vec::new();
    let mut current_w = 0.0f64;
    let mut line_plain_start = para.plain_start;
    let mut idx = 0usize;
    let mut is_first_line = true;

    while idx < para.atoms.len() {
        // Skip leading breakable spaces at start of a wrapped continuation line
        if !is_first_line && current_line.is_empty() {
            if let StyledAtom::Char {
                ch: ' ',
                non_breaking: false,
                plain_byte_offset,
                plain_byte_len,
                ..
            } = &para.atoms[idx]
            {
                line_plain_start = *plain_byte_offset + *plain_byte_len;
                idx += 1;
                continue;
            }
        }

        // Gather next indivisible word chunk (or single breakable space)
        let chunk_start = idx;
        let is_breakable_space = matches!(
            &para.atoms[idx],
            StyledAtom::Char {
                ch: ' ',
                non_breaking: false,
                ..
            }
        );

        if is_breakable_space {
            idx += 1;
        } else {
            while idx < para.atoms.len() {
                let break_here = matches!(
                    &para.atoms[idx],
                    StyledAtom::Char {
                        ch: ' ',
                        non_breaking: false,
                        ..
                    }
                );
                if break_here {
                    break;
                }
                idx += 1;
            }
        }

        let chunk = &para.atoms[chunk_start..idx];
        let chunk_w: f64 = chunk
            .iter()
            .map(|a| match a {
                StyledAtom::Char { advance, .. } | StyledAtom::Stack { advance, .. } => *advance,
                StyledAtom::Tab { style, .. } => 4.0 * style.height * 0.5,
            })
            .sum();

        let avail = (reference_width
            - para.props.left_indent.unwrap_or(0.0)
            - para.props.right_indent.unwrap_or(0.0)
            - if is_first_line {
                para.props.first_indent.unwrap_or(0.0)
            } else {
                0.0
            })
        .max(1e-3);

        if !current_line.is_empty() && !is_breakable_space && (current_w + chunk_w > avail * 1.02) {
            // Trim trailing breakable space from `current_line`
            while matches!(
                current_line.last(),
                Some(StyledAtom::Char {
                    ch: ' ',
                    non_breaking: false,
                    ..
                })
            ) {
                current_line.pop();
            }
            let line_end = atom_plain_start(&chunk[0]);
            out.push((
                para.props.clone(),
                std::mem::take(&mut current_line),
                line_plain_start..line_end,
            ));
            line_plain_start = line_end;
            current_w = 0.0;
            is_first_line = false;
        }

        for a in chunk {
            current_line.push(a.clone());
        }
        current_w += chunk_w;
    }

    out.push((para.props, current_line, line_plain_start..para.plain_end));
}

fn atom_plain_start(a: &StyledAtom) -> usize {
    match a {
        StyledAtom::Char {
            plain_byte_offset, ..
        }
        | StyledAtom::Stack {
            plain_byte_offset, ..
        }
        | StyledAtom::Tab {
            plain_byte_offset, ..
        } => *plain_byte_offset,
    }
}

fn measure_atoms_width(atoms: &[StyledAtom], props: &ParagraphProps) -> f64 {
    let mut x = 0.0f64;
    for a in atoms {
        match a {
            StyledAtom::Char { advance, .. } | StyledAtom::Stack { advance, .. } => x += *advance,
            StyledAtom::Tab { style, .. } => {
                x = next_tab_stop(x, style.height, &props.tab_stops);
            }
        }
    }
    x
}

fn next_tab_stop(cur_x: f64, height: f64, stops: &[f64]) -> f64 {
    for &s in stops {
        if s > cur_x + 1e-6 {
            return s;
        }
    }
    let default_tab = (4.0 * height * 0.6).max(1e-3);
    ((cur_x / default_tab).floor() + 1.0) * default_tab
}

fn max_atom_height(atoms: &[StyledAtom], fallback: f64) -> f64 {
    atoms
        .iter()
        .map(|a| match a {
            StyledAtom::Char { style, .. } | StyledAtom::Tab { style, .. } => style.height,
            StyledAtom::Stack { style, .. } => style.height * 1.45,
        })
        .fold(0.0f64, f64::max)
        .max(fallback)
}

#[allow(clippy::too_many_arguments)]
fn place_visual_line(
    line_idx: usize,
    atoms: &[StyledAtom],
    props: &ParagraphProps,
    plain_range: Range<usize>,
    world_origin: [f64; 2],
    dir_along: [f64; 2],
    dir_up: [f64; 2],
    scale_x: f64,
    scale_y: f64,
    max_height: f64,
    doc_hebrew: &HebrewDetectionResult,
    fonts: &FontRegistry,
    substitutions: &mut FontSubstitutionReport,
) -> LaidOutLine {
    // Represent each atom as a single placeholder character in a logical line string
    // (Stacks use `'0'` so BiDi treats stacked numbers/fractions as an LTR numeric unit!).
    let mut line_logical = String::new();
    let mut atom_char_to_idx: Vec<usize> = Vec::with_capacity(atoms.len());
    for (idx, a) in atoms.iter().enumerate() {
        match a {
            StyledAtom::Char { ch, .. } => {
                let disp_ch = if doc_hebrew.order == HebrewStorageOrder::VisualKeyboardMapped {
                    crate::bidi::map_israeli_keyboard_char(ch.to_ascii_lowercase())
                } else {
                    *ch
                };
                line_logical.push(disp_ch);
            }
            StyledAtom::Stack { .. } => line_logical.push('0'),
            StyledAtom::Tab { .. } => line_logical.push(' '),
        }
        atom_char_to_idx.push(idx);
    }

    // Order atoms from visual left to visual right:
    // - If `VisualRtl` was detected, the stored atoms are ALREADY in left-to-right visual order!
    // - Otherwise, run UAX #9 `logical_line_to_visual` on `line_logical` to reorder into visual left-to-right!
    struct OrderedSlot {
        atom_idx: usize,
        visual_char: char,
        rtl: bool,
    }

    let (ordered_slots, base_rtl, visual_text) =
        if doc_hebrew.order == HebrewStorageOrder::VisualRtl {
            let slots: Vec<OrderedSlot> = atoms
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    let ch = match a {
                        StyledAtom::Char { ch, .. } => *ch,
                        StyledAtom::Stack { .. } => '#',
                        StyledAtom::Tab { .. } => '\t',
                    };
                    OrderedSlot {
                        atom_idx: i,
                        visual_char: ch,
                        rtl: crate::bidi::is_hebrew_letter(ch),
                    }
                })
                .collect();
            (slots, true, line_logical.clone())
        } else {
            let force_rtl = if doc_hebrew.base_rtl {
                Some(true)
            } else {
                None
            };
            let bidi_line = logical_line_to_visual(&line_logical, force_rtl);
            // Map byte offset in `line_logical` -> char index -> `atom_idx`
            let mut byte_to_atom = HashMap::with_capacity(atoms.len());
            for (c_idx, (b_off, _)) in line_logical.char_indices().enumerate() {
                byte_to_atom.insert(b_off, atom_char_to_idx[c_idx]);
            }
            let vis_str = bidi_line.visual_text();
            let slots: Vec<OrderedSlot> = bidi_line
                .visual_chars_with_offsets()
                .into_iter()
                .filter_map(|(vch, b_off, is_rtl)| {
                    byte_to_atom.get(&b_off).map(|&atom_idx| OrderedSlot {
                        atom_idx,
                        visual_char: vch,
                        rtl: is_rtl,
                    })
                })
                .collect();
            (slots, bidi_line.base_rtl, vis_str)
        };

    let map_world = |along: f64, up: f64| -> [f64; 2] {
        [
            world_origin[0] + dir_along[0] * along + dir_up[0] * up,
            world_origin[1] + dir_along[1] * along + dir_up[1] * up,
        ]
    };

    let mut cursor_x = 0.0f64;
    let mut glyphs = Vec::with_capacity(ordered_slots.len());
    let mut decorations = Vec::new();
    let mut line_bounds = BoundingBox2D::empty();

    for slot in ordered_slots {
        match &atoms[slot.atom_idx] {
            StyledAtom::Char {
                style,
                raw_span,
                plain_byte_offset,
                plain_byte_len,
                advance,
                ..
            } => {
                let adv_world = *advance * scale_x;
                let h_world = style.height * scale_y;
                let base_start = map_world(cursor_x, 0.0);
                let base_end = map_world(cursor_x + adv_world, 0.0);

                let (polylines, triangles, glyph_bounds) = render_glyph_in_world(
                    slot.visual_char,
                    style,
                    cursor_x,
                    0.0,
                    scale_x,
                    scale_y,
                    &map_world,
                    fonts,
                    substitutions,
                );
                line_bounds.merge(&glyph_bounds);
                line_bounds.include_point(base_start);
                line_bounds.include_point(base_end);

                // Emit underline / overline / strikethrough segments
                if style.underline {
                    decorations.push(TextDecorationLine {
                        kind: DecorationKind::Underline,
                        start: map_world(cursor_x, -0.18 * h_world),
                        end: map_world(cursor_x + adv_world, -0.18 * h_world),
                        color: style.color,
                    });
                }
                if style.overline {
                    decorations.push(TextDecorationLine {
                        kind: DecorationKind::Overline,
                        start: map_world(cursor_x, 1.12 * h_world),
                        end: map_world(cursor_x + adv_world, 1.12 * h_world),
                        color: style.color,
                    });
                }
                if style.strikethrough {
                    decorations.push(TextDecorationLine {
                        kind: DecorationKind::Strikethrough,
                        start: map_world(cursor_x, 0.45 * h_world),
                        end: map_world(cursor_x + adv_world, 0.45 * h_world),
                        color: style.color,
                    });
                }

                glyphs.push(PositionedGlyph {
                    ch: slot.visual_char,
                    plain_byte_offset: *plain_byte_offset,
                    plain_byte_len: *plain_byte_len,
                    raw_span: raw_span.clone(),
                    baseline_start: base_start,
                    baseline_end: base_end,
                    advance: adv_world,
                    height: h_world,
                    rtl: slot.rtl,
                    color: style.color,
                    polylines,
                    triangles,
                    bounds: glyph_bounds,
                });

                cursor_x += adv_world;
            }
            StyledAtom::Stack {
                top,
                bottom,
                divider,
                style,
                raw_span,
                plain_byte_offset,
                plain_byte_len,
                advance,
            } => {
                let adv_world = *advance * scale_x;
                let h_world = style.height * scale_y;
                let mut sub_style = style.clone();
                sub_style.height *= 0.7;

                let mut stack_polys = Vec::new();
                let mut stack_tris = Vec::new();
                let mut stack_bounds = BoundingBox2D::empty();

                // Top numerator/upper tolerance at `y = +0.62 * h`
                let mut sub_x = cursor_x + 0.05 * h_world;
                for ch in top.chars() {
                    let sub_adv =
                        measure_char_advance(ch, &sub_style, fonts, substitutions) * scale_x;
                    let (p, t, b) = render_glyph_in_world(
                        ch,
                        &sub_style,
                        sub_x,
                        0.62 * style.height,
                        scale_x,
                        scale_y,
                        &map_world,
                        fonts,
                        substitutions,
                    );
                    stack_polys.extend(p);
                    stack_tris.extend(t);
                    stack_bounds.merge(&b);
                    sub_x += sub_adv;
                }

                // Bottom denominator/lower tolerance at `y = -0.15 * h`
                let mut bot_x = cursor_x + 0.05 * h_world;
                for ch in bottom.chars() {
                    let sub_adv =
                        measure_char_advance(ch, &sub_style, fonts, substitutions) * scale_x;
                    let (p, t, b) = render_glyph_in_world(
                        ch,
                        &sub_style,
                        bot_x,
                        -0.15 * style.height,
                        scale_x,
                        scale_y,
                        &map_world,
                        fonts,
                        substitutions,
                    );
                    stack_polys.extend(p);
                    stack_tris.extend(t);
                    stack_bounds.merge(&b);
                    bot_x += sub_adv;
                }

                match divider {
                    StackDivider::HorizontalBar => {
                        let s = map_world(cursor_x, 0.50 * h_world);
                        let e = map_world(cursor_x + adv_world, 0.50 * h_world);
                        decorations.push(TextDecorationLine {
                            kind: DecorationKind::FractionBar,
                            start: s,
                            end: e,
                            color: style.color,
                        });
                        stack_polys.push(vec![s, e]);
                        stack_bounds.include_point(s);
                        stack_bounds.include_point(e);
                    }
                    StackDivider::DiagonalSlash => {
                        let s = map_world(cursor_x + 0.1 * adv_world, -0.10 * h_world);
                        let e = map_world(cursor_x + 0.9 * adv_world, 1.15 * h_world);
                        decorations.push(TextDecorationLine {
                            kind: DecorationKind::FractionBar,
                            start: s,
                            end: e,
                            color: style.color,
                        });
                        stack_polys.push(vec![s, e]);
                        stack_bounds.include_point(s);
                        stack_bounds.include_point(e);
                    }
                    StackDivider::ToleranceNoBar => {}
                }

                let base_start = map_world(cursor_x, 0.0);
                let base_end = map_world(cursor_x + adv_world, 0.0);
                line_bounds.merge(&stack_bounds);

                glyphs.push(PositionedGlyph {
                    ch: '/',
                    plain_byte_offset: *plain_byte_offset,
                    plain_byte_len: *plain_byte_len,
                    raw_span: raw_span.clone(),
                    baseline_start: base_start,
                    baseline_end: base_end,
                    advance: adv_world,
                    height: h_world * 1.3,
                    rtl: false,
                    color: style.color,
                    polylines: stack_polys,
                    triangles: stack_tris,
                    bounds: stack_bounds.normalized_or_zero(),
                });

                cursor_x += adv_world;
            }
            StyledAtom::Tab {
                style,
                raw_span,
                plain_byte_offset,
            } => {
                let local_cur = cursor_x / scale_x.max(1e-9);
                let next_local = next_tab_stop(local_cur, style.height, &props.tab_stops);
                let adv_world = (next_local - local_cur).max(0.0) * scale_x;
                let base_start = map_world(cursor_x, 0.0);
                let base_end = map_world(cursor_x + adv_world, 0.0);
                glyphs.push(PositionedGlyph {
                    ch: '\t',
                    plain_byte_offset: *plain_byte_offset,
                    plain_byte_len: 1,
                    raw_span: raw_span.clone(),
                    baseline_start: base_start,
                    baseline_end: base_end,
                    advance: adv_world,
                    height: style.height * scale_y,
                    rtl: false,
                    color: style.color,
                    polylines: Vec::new(),
                    triangles: Vec::new(),
                    bounds: BoundingBox2D {
                        min: base_start,
                        max: base_end,
                    },
                });
                cursor_x += adv_world;
            }
        }
    }

    LaidOutLine {
        line_index: line_idx,
        logical_text: if doc_hebrew.order == HebrewStorageOrder::VisualRtl {
            crate::bidi::visual_to_logical_hebrew(&line_logical)
        } else {
            line_logical
        },
        visual_text,
        plain_byte_range: plain_range,
        baseline_origin: world_origin,
        dir_along,
        dir_up,
        width: cursor_x,
        max_height: max_height * scale_y,
        base_rtl,
        glyphs,
        decorations,
        bounds: line_bounds.normalized_or_zero(),
    }
}

type WorldGlyphGeometry = (Vec<Vec<[f64; 2]>>, Vec<[[f64; 2]; 3]>, BoundingBox2D);

#[allow(clippy::too_many_arguments)]
fn render_glyph_in_world(
    ch: char,
    style: &ResolvedCharStyle,
    base_along_world: f64,
    base_up_local: f64,
    scale_x: f64,
    scale_y: f64,
    map_world: &dyn Fn(f64, f64) -> [f64; 2],
    fonts: &FontRegistry,
    substitutions: &mut FontSubstitutionReport,
) -> WorldGlyphGeometry {
    let up_world_off = base_up_local * scale_y;

    // 1. Check loaded binary SHX font
    if let Some(shx) = fonts.get_shx(&style.font) {
        let code = ch as u32;
        if shx.has_glyph(code) {
            let opts = ShxEvalOptions {
                target_height: style.height,
                width_factor: style.width_factor,
                oblique_rad: style.oblique_deg.to_radians(),
                vertical: false,
                arc_segments_per_circle: 24,
            };
            if let Ok(geom) = shx.evaluate_glyph(code, &opts) {
                let mut bounds = BoundingBox2D::empty();
                let polys: Vec<Vec<[f64; 2]>> = geom
                    .polylines
                    .into_iter()
                    .map(|poly| {
                        poly.into_iter()
                            .map(|[lx, ly]| {
                                let w = map_world(
                                    base_along_world + lx * scale_x,
                                    up_world_off + ly * scale_y,
                                );
                                bounds.include_point(w);
                                w
                            })
                            .collect()
                    })
                    .collect();
                return (polys, Vec::new(), bounds.normalized_or_zero());
            }
        }
    }

    // 2. Check loaded TrueType / OpenType font
    #[cfg(feature = "truetype")]
    if let Some(ttf_bytes) = fonts.get_truetype(&style.font) {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let opts = crate::truetype::TrueTypeShapeOptions {
            cap_height: style.height,
            width_factor: style.width_factor,
            tracking: style.tracking,
            oblique_rad: style.oblique_deg.to_radians(),
            rtl: crate::bidi::is_hebrew_letter(ch),
            face_index: 0,
            flatten_tolerance_ratio: 0.01,
            triangulate: true,
        };
        if let Ok(run) = crate::truetype::shape_truetype_run(ttf_bytes, s, &opts) {
            let mut bounds = BoundingBox2D::empty();
            let mut polys = Vec::new();
            let mut tris = Vec::new();
            for g in run.glyphs {
                for mut ring in g.contours {
                    if let Some(&first) = ring.first() {
                        ring.push(first); // close outline loop for stroke rendering
                    }
                    let mapped_ring: Vec<[f64; 2]> = ring
                        .into_iter()
                        .map(|[lx, ly]| {
                            let w = map_world(
                                base_along_world + lx * scale_x,
                                up_world_off + ly * scale_y,
                            );
                            bounds.include_point(w);
                            w
                        })
                        .collect();
                    polys.push(mapped_ring);
                }
                for tri in g.triangles {
                    let wt = [
                        map_world(
                            base_along_world + tri[0][0] * scale_x,
                            up_world_off + tri[0][1] * scale_y,
                        ),
                        map_world(
                            base_along_world + tri[1][0] * scale_x,
                            up_world_off + tri[1][1] * scale_y,
                        ),
                        map_world(
                            base_along_world + tri[2][0] * scale_x,
                            up_world_off + tri[2][1] * scale_y,
                        ),
                    ];
                    tris.push(wt);
                }
            }
            return (polys, tris, bounds.normalized_or_zero());
        }
    }

    // 3. Clean-room metric-matched vector stroke fallback
    let profile = FontWidthProfile::for_font_name(&style.font);
    substitutions.record_substitution(&style.font, profile);
    let builtin = render_builtin_glyph(
        ch,
        profile,
        style.height,
        style.width_factor,
        style.oblique_deg.to_radians(),
    );
    let mut bounds = BoundingBox2D::empty();
    let polys: Vec<Vec<[f64; 2]>> = builtin
        .polylines
        .into_iter()
        .map(|poly| {
            poly.into_iter()
                .map(|[lx, ly]| {
                    let w = map_world(base_along_world + lx * scale_x, up_world_off + ly * scale_y);
                    bounds.include_point(w);
                    w
                })
                .collect()
        })
        .collect();
    (polys, Vec::new(), bounds.normalized_or_zero())
}
