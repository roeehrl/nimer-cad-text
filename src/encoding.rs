//! Untouched String Guarantee & Legacy CAD Encoding Decoder.
//!
//! Pre-2007 `.dwg` and `.dxf` files store text in 8-bit regional code pages
//! (Windows-1255 `CP1255`, DOS-862 `CP862`, or Windows-1252 mojibake of DOS-862
//! SHX bytes), `\U+XXXX` Unicode escape sequences, `\M+nXXXX` CIF (Common
//! Interchange Format) multibyte escapes, or UTF-8.
//!
//! [`EditableText`] enforces the **Untouched String Guarantee**:
//! original bytes are preserved bit-for-bit and returned unchanged on write
//! unless a caller explicitly mutates the text.

use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Hint supplied from a drawing header (such as `$DWGCODEPAGE`) or font style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CodePageHint {
    #[default]
    Auto,
    Utf8,
    Windows1255,
    Dos862,
    Iso8859_8,
    Windows1252,
}

/// Encoding detected when decoding raw stored CAD bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectedEncoding {
    Ascii,
    Utf8,
    Windows1255,
    Dos862,
    Dos862ViaCp1252,
    Windows1255ViaCp1252,
    Iso8859_8,
    Windows1252,
}

/// Inline decoration toggles emitted by single-line CAD `%%u`, `%%o`, `%%k` codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CadControlSpan {
    /// Byte offset in the expanded output string where this toggle takes effect.
    pub byte_offset: usize,
    pub kind: CadToggleKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CadToggleKind {
    Underline,
    Overline,
    Strikethrough,
}

/// Result of expanding CAD `%%` control sequences (`%%c`, `%%d`, `%%p`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpandedCadSpecials {
    pub text: String,
    pub toggles: Vec<CadControlSpan>,
}

/// A CAD text value carrying its exact original bytes alongside the decoded UTF-8 view.
///
/// So long as `edited` is `false`, [`EditableText::to_storage_bytes`] returns
/// `original_bytes` without altering a single byte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditableText {
    original_bytes: Vec<u8>,
    raw_string: String,
    detected_encoding: DetectedEncoding,
    had_unicode_escapes: bool,
    had_cif_escapes: bool,
    edited: bool,
}

impl EditableText {
    /// Decode raw stored bytes using an optional code page hint while preserving
    /// `bytes` verbatim for untouched round-trip output.
    pub fn from_bytes(bytes: &[u8], hint: CodePageHint) -> Self {
        let (decoded_codepage, detected_encoding) = decode_raw_codepage(bytes, hint);
        let escape_hint = match hint {
            CodePageHint::Auto => match detected_encoding {
                DetectedEncoding::Windows1255
                | DetectedEncoding::Windows1255ViaCp1252
                | DetectedEncoding::Iso8859_8 => CodePageHint::Windows1255,
                DetectedEncoding::Dos862 | DetectedEncoding::Dos862ViaCp1252 => {
                    CodePageHint::Dos862
                }
                DetectedEncoding::Windows1252 => CodePageHint::Windows1252,
                DetectedEncoding::Ascii | DetectedEncoding::Utf8 => CodePageHint::Auto,
            },
            other => other,
        };
        let (after_escapes, had_unicode_escapes, had_cif_escapes) =
            expand_cad_escape_sequences_with_hint(&decoded_codepage, escape_hint);
        Self {
            original_bytes: bytes.to_vec(),
            raw_string: after_escapes,
            detected_encoding,
            had_unicode_escapes,
            had_cif_escapes,
            edited: false,
        }
    }

    /// Construct from an already-UTF-8 string (such as a modern DXF group code),
    /// still expanding `\U+XXXX` and `\M+nXXXX` for the decoded view while
    /// keeping the exact input UTF-8 bytes as `original_bytes`.
    pub fn from_raw_str(s: &str) -> Self {
        let bytes = s.as_bytes();
        // Check if UTF-8 string actually carries CP1252 mojibake of DOS-862 or Windows-1255 bytes.
        let (base, enc) = if let Some(recovered) = try_recover_dos862_from_cp1252_str(s) {
            (recovered, DetectedEncoding::Dos862ViaCp1252)
        } else if let Some(recovered) = try_recover_cp1255_from_cp1252_str(s) {
            (recovered, DetectedEncoding::Windows1255ViaCp1252)
        } else if bytes.iter().all(|&b| b < 0x80) {
            (s.to_string(), DetectedEncoding::Ascii)
        } else {
            (s.to_string(), DetectedEncoding::Utf8)
        };
        let (after_escapes, had_unicode_escapes, had_cif_escapes) =
            expand_cad_escape_sequences(&base);
        Self {
            original_bytes: bytes.to_vec(),
            raw_string: after_escapes,
            detected_encoding: enc,
            had_unicode_escapes,
            had_cif_escapes,
            edited: false,
        }
    }

    /// Exact untouched bytes originally read from the drawing.
    pub fn original_bytes(&self) -> &[u8] {
        &self.original_bytes
    }

    /// Decoded UTF-8 string (with `\U+XXXX` and `\M+nXXXX` resolved, while keeping
    /// MTEXT formatting codes intact for the MTEXT parser).
    pub fn raw_string(&self) -> &str {
        &self.raw_string
    }

    /// Detected source encoding.
    pub fn detected_encoding(&self) -> DetectedEncoding {
        self.detected_encoding
    }

    /// Whether `\U+XXXX` escapes were present in the original bytes.
    pub fn had_unicode_escapes(&self) -> bool {
        self.had_unicode_escapes
    }

    /// Whether `\M+nXXXX` CIF escapes were present in the original bytes.
    pub fn had_cif_escapes(&self) -> bool {
        self.had_cif_escapes
    }

    /// Whether a user or command explicitly edited this text.
    pub fn is_edited(&self) -> bool {
        self.edited
    }

    /// Replace the text content explicitly, marking `edited = true`.
    pub fn set_text(&mut self, new_text: impl Into<String>) {
        self.raw_string = new_text.into();
        self.edited = true;
    }

    /// Splice a UTF-8 byte range in `raw_string`, marking `edited = true`.
    pub fn edit_range(
        &mut self,
        byte_range: Range<usize>,
        replacement: &str,
    ) -> Result<(), String> {
        if byte_range.start > byte_range.end || byte_range.end > self.raw_string.len() {
            return Err(format!(
                "byte range {:?} out of bounds for len {}",
                byte_range,
                self.raw_string.len()
            ));
        }
        if !self.raw_string.is_char_boundary(byte_range.start)
            || !self.raw_string.is_char_boundary(byte_range.end)
        {
            return Err(format!(
                "byte range {:?} does not lie on UTF-8 character boundaries",
                byte_range
            ));
        }
        self.raw_string.replace_range(byte_range, replacement);
        self.edited = true;
        Ok(())
    }

    /// Serialize back to bytes for saving.
    ///
    /// **Untouched guarantee**: if `!self.edited`, returns `original_bytes` verbatim.
    /// If edited, encodes into the original encoding (or UTF-8 / `\U+XXXX` fallback
    /// for characters outside an 8-bit legacy code page).
    pub fn to_storage_bytes(&self) -> Vec<u8> {
        if !self.edited {
            return self.original_bytes.clone();
        }
        self.encode_edited(self.detected_encoding)
    }

    /// Serialize back to bytes using a specific target encoding when edited,
    /// while still returning `original_bytes` verbatim when `!self.edited`.
    pub fn to_storage_bytes_in(&self, target: DetectedEncoding) -> Vec<u8> {
        if !self.edited {
            return self.original_bytes.clone();
        }
        self.encode_edited(target)
    }

    fn encode_edited(&self, target: DetectedEncoding) -> Vec<u8> {
        match target {
            DetectedEncoding::Utf8 => self.raw_string.as_bytes().to_vec(),
            DetectedEncoding::Ascii => encode_ascii_with_uplus(&self.raw_string),
            DetectedEncoding::Windows1255 | DetectedEncoding::Windows1255ViaCp1252 => {
                encode_cp1255_with_uplus(&self.raw_string)
            }
            DetectedEncoding::Iso8859_8 => encode_iso8859_8_with_uplus(&self.raw_string),
            DetectedEncoding::Dos862 | DetectedEncoding::Dos862ViaCp1252 => {
                encode_cp862_with_uplus(&self.raw_string)
            }
            DetectedEncoding::Windows1252 => encode_cp1252_with_uplus(&self.raw_string),
        }
    }
}

/// Decode raw 8-bit or UTF-8 bytes using `hint` and statistical code page heuristics
/// calibrated on pre-2007 Israeli and international CAD drawings.
pub fn decode_raw_codepage(bytes: &[u8], hint: CodePageHint) -> (String, DetectedEncoding) {
    if bytes.iter().all(|&b| b < 0x80) {
        // Pure 7-bit ASCII (may still contain \U+XXXX or \M+nXXXX escapes).
        let s = String::from_utf8_lossy(bytes).into_owned();
        return (s, DetectedEncoding::Ascii);
    }

    match hint {
        CodePageHint::Utf8 => {
            if let Ok(s) = std::str::from_utf8(bytes) {
                return (s.to_string(), DetectedEncoding::Utf8);
            }
        }
        CodePageHint::Windows1255 => {
            return (decode_cp1255(bytes), DetectedEncoding::Windows1255);
        }
        CodePageHint::Dos862 => {
            return (decode_cp862(bytes), DetectedEncoding::Dos862);
        }
        CodePageHint::Iso8859_8 => {
            return (decode_iso8859_8(bytes), DetectedEncoding::Iso8859_8);
        }
        CodePageHint::Windows1252 => {
            let cp1252 = decode_cp1252(bytes);
            if let Some(recovered) = try_recover_dos862_from_cp1252_str(&cp1252) {
                return (recovered, DetectedEncoding::Dos862ViaCp1252);
            }
            if let Some(recovered) = try_recover_cp1255_from_cp1252_str(&cp1252) {
                return (recovered, DetectedEncoding::Windows1255ViaCp1252);
            }
            return (cp1252, DetectedEncoding::Windows1252);
        }
        CodePageHint::Auto => {}
    }

    // Auto-detection order:
    // 1. Valid multi-byte UTF-8 takes precedence (unless it happens to be Latin-1/CP1252 mojibake of DOS-862 or CP1255).
    if let Ok(s) = std::str::from_utf8(bytes) {
        if let Some(recovered) = try_recover_dos862_from_cp1252_str(s) {
            return (recovered, DetectedEncoding::Dos862ViaCp1252);
        }
        if let Some(recovered) = try_recover_cp1255_from_cp1252_str(s) {
            return (recovered, DetectedEncoding::Windows1255ViaCp1252);
        }
        return (s.to_string(), DetectedEncoding::Utf8);
    }

    // 2. Check high bytes:
    //    - DOS-862 Hebrew letters live in 0x80..=0x9A (plus 0x9E = '±', 0xED = '⌀', 0xF1 = '±',
    //      0xF8 = '°', 0xFD = '²' in Israeli SHX fonts).
    //    - Windows-1255 Hebrew letters live in 0xE0..=0xFA (plus niqqud/punctuation in 0xC0..=0xD8,
    //      0xA4='₪', 0xB0='°', 0xB1='±').
    //    - Several bytes in 0x80..=0x9F are unassigned in Windows-1255 while representing valid
    //      DOS-862 Hebrew letters or '±' (0x81, 0x8A, 0x8C..=0x90, 0x9A, 0x9C..=0x9F).
    let high_bytes: Vec<u8> = bytes.iter().copied().filter(|&b| b >= 0x80).collect();
    let dos_hebrew_count = high_bytes
        .iter()
        .filter(|&&b| (0x80..=0x9A).contains(&b) || b == 0x9E)
        .count();
    let cp1255_hebrew_count = high_bytes
        .iter()
        .filter(|&&b| (0xE0..=0xFA).contains(&b))
        .count();
    let cp1255_unassigned_count = high_bytes
        .iter()
        .filter(|&&b| {
            matches!(
                b,
                0x81 | 0x8A | 0x8C..=0x90 | 0x9A | 0x9C..=0x9F | 0xD9..=0xDF | 0xFB | 0xFC | 0xFF
            )
        })
        .count();
    let is_cp1252_punct_only = cp1255_unassigned_count == 0
        && cp1255_hebrew_count == 0
        && dos_hebrew_count == 1
        && high_bytes.iter().all(|&b| {
            matches!(
                b,
                0x80 | 0x85 | 0x91..=0x97 | 0x99 | 0xA0..=0xBF
            )
        });
    let all_dos_ext_bytes = high_bytes.iter().all(|&b| {
        (0x80..=0x9A).contains(&b)
            || matches!(
                b,
                0x9E | 0xED | 0xF1 | 0xF2 | 0xF3 | 0xF6 | 0xF7 | 0xF8 | 0xFB | 0xFD
            )
    });

    if !is_cp1252_punct_only
        && dos_hebrew_count > 0
        && (high_bytes
            .iter()
            .all(|&b| (0x80..=0x9A).contains(&b) || matches!(b, 0x9E | 0xF1 | 0xF8 | 0xFD))
            || (all_dos_ext_bytes
                && (cp1255_unassigned_count > 0 || dos_hebrew_count > cp1255_hebrew_count)))
    {
        return (decode_cp862(bytes), DetectedEncoding::Dos862);
    }
    if cp1255_hebrew_count > 0 {
        return (decode_cp1255(bytes), DetectedEncoding::Windows1255);
    }
    if !is_cp1252_punct_only
        && dos_hebrew_count > cp1255_hebrew_count
        && dos_hebrew_count * 2 >= high_bytes.len()
    {
        return (decode_cp862(bytes), DetectedEncoding::Dos862);
    }

    (decode_cp1252(bytes), DetectedEncoding::Windows1252)
}

/// Expand `\U+XXXX` Unicode escapes, `\M+nXXXX` CIF escapes, and RTF/MTEXT `\'hh` hex escapes
/// inside a CAD string.
///
/// Honors double-backslash `\\` (so `\\U+05D0` is an escaped backslash followed by literal `U+05D0`).
pub fn expand_cad_escape_sequences(input: &str) -> (String, bool, bool) {
    expand_cad_escape_sequences_with_hint(input, CodePageHint::Auto)
}

/// Expand `\U+XXXX` Unicode escapes, `\M+nXXXX` CIF escapes, and RTF/MTEXT `\'hh` hex escapes
/// respecting an initial [`CodePageHint`] and any inline `\ansicpgNNN` directive.
pub fn expand_cad_escape_sequences_with_hint(
    input: &str,
    hint: CodePageHint,
) -> (String, bool, bool) {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut had_uplus = false;
    let mut had_cif = false;
    let mut active_hint = hint;

    while i < bytes.len() {
        if bytes[i] == b'\\' {
            // Keep MTEXT `\\` intact as `\\` for the MTEXT parser rather than consuming one backslash.
            if i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                out.push_str("\\\\");
                i += 2;
                continue;
            }

            // Detect inline `\ansicpgNNN` (case-insensitive) to select code page for subsequent `\'hh`.
            // Keep the token in `out` so untouched serialization / MTEXT parser can preserve it.
            if i + 8 <= bytes.len() && bytes[i + 1..i + 8].eq_ignore_ascii_case(b"ansicpg") {
                let mut j = i + 8;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 8 {
                    match &input[i + 8..j] {
                        "1255" => active_hint = CodePageHint::Windows1255,
                        "862" => active_hint = CodePageHint::Dos862,
                        "1252" => active_hint = CodePageHint::Windows1252,
                        "65001" => active_hint = CodePageHint::Utf8,
                        _ => {}
                    }
                    out.push_str(&input[i..j]);
                    i = j;
                    continue;
                }
            }

            // Check RTF/MTEXT `\'hh` hex escape runs (e.g. `\'e7\'e3\'f8`).
            if i + 4 <= bytes.len() && bytes[i + 1] == b'\'' {
                if let Some(first_byte) = parse_hex2(&bytes[i + 2..i + 4]) {
                    let mut hex_run = vec![first_byte];
                    let mut j = i + 4;
                    while j + 4 <= bytes.len() && bytes[j] == b'\\' && bytes[j + 1] == b'\'' {
                        if let Some(b) = parse_hex2(&bytes[j + 2..j + 4]) {
                            hex_run.push(b);
                            j += 4;
                        } else {
                            break;
                        }
                    }
                    let (decoded, _) = decode_raw_codepage(&hex_run, active_hint);
                    out.push_str(&decoded);
                    i = j;
                    continue;
                }
            }

            // Check \U+XXXX or \u+XXXX (7 ASCII bytes total: `\`, `U`, `+`, 4 hex digits).
            if i + 7 <= bytes.len()
                && (bytes[i + 1] == b'U' || bytes[i + 1] == b'u')
                && bytes[i + 2] == b'+'
            {
                if let Some(code) = parse_hex4(&bytes[i + 3..i + 7]) {
                    // Legacy tools sometimes write raw 8-bit DOS-862 or Windows-1255 bytes as `\U+00xx`.
                    // Decode contiguous `\U+0080..=00FF` sequences using the active hint (or DOS-862
                    // when bytes fall inside 0x80..=0x9A / 0x9E).
                    if (0x0080..=0x00FF).contains(&code)
                        && matches!(
                            active_hint,
                            CodePageHint::Dos862
                                | CodePageHint::Windows1255
                                | CodePageHint::Iso8859_8
                                | CodePageHint::Auto
                        )
                    {
                        let mut raw_run = vec![code as u8];
                        let mut j = i + 7;
                        while j + 7 <= bytes.len()
                            && bytes[j] == b'\\'
                            && (bytes[j + 1] == b'U' || bytes[j + 1] == b'u')
                            && bytes[j + 2] == b'+'
                        {
                            if let Some(next_code) = parse_hex4(&bytes[j + 3..j + 7]) {
                                if (0x0080..=0x00FF).contains(&next_code) {
                                    raw_run.push(next_code as u8);
                                    j += 7;
                                    continue;
                                }
                            }
                            break;
                        }
                        let should_decode = match active_hint {
                            CodePageHint::Dos862
                            | CodePageHint::Windows1255
                            | CodePageHint::Iso8859_8 => true,
                            CodePageHint::Auto => {
                                raw_run
                                    .iter()
                                    .any(|&b| (0x80..=0x9A).contains(&b) || b == 0x9E)
                                    && raw_run
                                        .iter()
                                        .all(|&b| (0x80..=0x9A).contains(&b) || b == 0x9E)
                            }
                            _ => false,
                        };
                        if should_decode {
                            let decoded = match active_hint {
                                CodePageHint::Windows1255 => decode_cp1255(&raw_run),
                                CodePageHint::Iso8859_8 => decode_iso8859_8(&raw_run),
                                _ => decode_cp862(&raw_run),
                            };
                            out.push_str(&decoded);
                            had_uplus = true;
                            i = j;
                            continue;
                        }
                    }
                    // Handle UTF-16 surrogate pair \U+D8xx\U+DCxx if present
                    if (0xD800..=0xDBFF).contains(&code)
                        && i + 14 <= bytes.len()
                        && bytes[i + 7] == b'\\'
                        && (bytes[i + 8] == b'U' || bytes[i + 8] == b'u')
                        && bytes[i + 9] == b'+'
                    {
                        if let Some(low) = parse_hex4(&bytes[i + 10..i + 14]) {
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                    had_uplus = true;
                                    i += 14;
                                    continue;
                                }
                            }
                        }
                    }
                    if let Some(ch) = char::from_u32(code as u32) {
                        out.push(ch);
                        had_uplus = true;
                        i += 7;
                        continue;
                    }
                }
            }

            // Check \M+nXXXX or \m+nXXXX (8 ASCII bytes total: `\`, `M`, `+`, `1..5`, 4 hex digits).
            if i + 8 <= bytes.len()
                && (bytes[i + 1] == b'M' || bytes[i + 1] == b'm')
                && bytes[i + 2] == b'+'
                && (b'1'..=b'5').contains(&bytes[i + 3])
            {
                let plane = bytes[i + 3] - b'0';
                if let Some(code) = parse_hex4(&bytes[i + 4..i + 8]) {
                    out.push(decode_cif_code(plane, code));
                    had_cif = true;
                    i += 8;
                    continue;
                }
            }
        }

        // Advance one UTF-8 scalar from `input[i..]`
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, had_uplus, had_cif)
}

/// Expand single-line CAD `%%` control codes:
/// - `%%c` / `%%C` -> `∅` (`U+2205` diameter)
/// - `%%d` / `%%D` -> `°` (`U+00B0` degree)
/// - `%%p` / `%%P` -> `±` (`U+00B1` plus-minus)
/// - `%%%` -> `%`
/// - `%%u` / `%%U` -> underline toggle
/// - `%%o` / `%%O` -> overline toggle
/// - `%%k` / `%%K` -> strikethrough toggle
/// - `%%158` (`0x9E`) -> `±` (Israeli CAD SHX convention; unassigned in Windows-1255)
/// - `%%nnn` (1 to 3 decimal digits) -> character from CP1255 / Unicode code
pub fn expand_cad_percent_codes(input: &str) -> ExpandedCadSpecials {
    let mut text = String::with_capacity(input.len());
    let mut toggles = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if i + 2 < bytes.len() && bytes[i] == b'%' && bytes[i + 1] == b'%' {
            let next = bytes[i + 2];
            match next {
                b'c' | b'C' => {
                    text.push('\u{2205}');
                    i += 3;
                    continue;
                }
                b'd' | b'D' => {
                    text.push('\u{00B0}');
                    i += 3;
                    continue;
                }
                b'p' | b'P' => {
                    text.push('\u{00B1}');
                    i += 3;
                    continue;
                }
                b'%' => {
                    text.push('%');
                    i += 3;
                    continue;
                }
                b'u' | b'U' => {
                    toggles.push(CadControlSpan {
                        byte_offset: text.len(),
                        kind: CadToggleKind::Underline,
                    });
                    i += 3;
                    continue;
                }
                b'o' | b'O' => {
                    toggles.push(CadControlSpan {
                        byte_offset: text.len(),
                        kind: CadToggleKind::Overline,
                    });
                    i += 3;
                    continue;
                }
                b'k' | b'K' => {
                    toggles.push(CadControlSpan {
                        byte_offset: text.len(),
                        kind: CadToggleKind::Strikethrough,
                    });
                    i += 3;
                    continue;
                }
                b'0'..=b'9' => {
                    let mut len = 0;
                    let mut val: u32 = 0;
                    while len < 3
                        && i + 2 + len < bytes.len()
                        && bytes[i + 2 + len].is_ascii_digit()
                    {
                        val = val * 10 + (bytes[i + 2 + len] - b'0') as u32;
                        len += 1;
                    }
                    let ch = if val == 158 {
                        // Israeli CAD SHX byte 0x9E (unassigned in Windows-1255) denotes `±`
                        '\u{00B1}'
                    } else if val <= 0xFF {
                        cp1255_byte_to_char(val as u8)
                    } else {
                        char::from_u32(val).unwrap_or('\u{FFFD}')
                    };
                    text.push(ch);
                    i += 2 + len;
                    continue;
                }
                _ => {}
            }
        }
        let ch = input[i..].chars().next().unwrap();
        text.push(ch);
        i += ch.len_utf8();
    }

    ExpandedCadSpecials { text, toggles }
}

fn parse_hex2(slice: &[u8]) -> Option<u8> {
    if slice.len() != 2 {
        return None;
    }
    let mut acc: u8 = 0;
    for &b in slice {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        acc = (acc << 4) | digit;
    }
    Some(acc)
}

fn parse_hex4(slice: &[u8]) -> Option<u16> {
    if slice.len() != 4 {
        return None;
    }
    let mut acc: u16 = 0;
    for &b in slice {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        acc = (acc << 4) | (digit as u16);
    }
    Some(acc)
}

/// Decode CIF (`\M+nXXXX`) multibyte codes used in legacy East Asian / technical drawings.
///
/// Planes: `1` = Shift-JIS, `2` = Big5, `3` = KS C 5601, `4` = Johab, `5` = GB2312.
/// Common technical/architectural symbols in Shift-JIS / GB2312 (`°`, `±`, `×`, `÷`, `Ø`, `∅`,
/// Greek `α..ω`, `Α..Ω`, fullwidth ASCII, Roman numerals, square meter `㎡`, millimeter `㎜`)
/// map directly to exact Unicode scalars; arbitrary CJK codes not in the compact table
/// map deterministically into Unicode or the Private Use Area (`U+E000..U+F8FF`) so glyph count
/// and round-trip identity are never lost.
fn decode_cif_code(plane: u8, code: u16) -> char {
    match (plane, code) {
        // Shift-JIS (plane 1) common CAD & technical symbols
        (1, 0x8140) => '\u{3000}', // Ideographic space
        (1, 0x8141) => '\u{3001}', // Ideographic comma
        (1, 0x8142) => '\u{3002}', // Ideographic full stop
        (1, 0x815B) => '\u{30FC}', // Katakana-Hiragana prolonged sound
        (1, 0x817C) => '\u{2212}', // Minus sign
        (1, 0x817D) => '\u{00B1}', // ±
        (1, 0x817E) => '\u{00D7}', // ×
        (1, 0x8180) => '\u{00F7}', // ÷
        (1, 0x818B) => '\u{00B0}', // °
        (1, 0x839F..=0x83B6) => {
            // Shift-JIS uppercase Greek Α..Ω (skipping final sigma slot at 0x83B0)
            let offset = code - 0x839F;
            let greek = if offset >= 17 { offset + 1 } else { offset };
            char::from_u32(0x0391 + greek as u32).unwrap_or('\u{0391}')
        }
        (1, 0x83BF..=0x83D6) => {
            // Shift-JIS lowercase Greek α..ω
            let offset = code - 0x83BF;
            let greek = if offset >= 17 { offset + 1 } else { offset };
            char::from_u32(0x03B1 + greek as u32).unwrap_or('\u{03B1}')
        }
        (1, 0x824F..=0x8258) => {
            // Shift-JIS fullwidth digits ０..９
            char::from_u32(0xFF10 + (code - 0x824F) as u32).unwrap_or('0')
        }
        (1, 0x8260..=0x8279) => {
            // Shift-JIS fullwidth A..Z
            char::from_u32(0xFF21 + (code - 0x8260) as u32).unwrap_or('A')
        }
        (1, 0x8281..=0x829A) => {
            // Shift-JIS fullwidth a..z
            char::from_u32(0xFF41 + (code - 0x8281) as u32).unwrap_or('a')
        }
        // Shift-JIS Hiragana 0x829F..=0x82F1 -> U+3041..=U+3093
        (1, 0x829F..=0x82F1) => {
            char::from_u32(0x3041 + (code - 0x829F) as u32).unwrap_or('\u{3041}')
        }
        // GB2312 (plane 5) common CAD symbols
        (5, 0xA1A1) => '\u{3000}',
        (5, 0xA1C0) => '\u{00B1}', // ±
        (5, 0xA1C1) => '\u{00D7}', // ×
        (5, 0xA1C2) => '\u{00F7}', // ÷
        (5, 0xA1E3) => '\u{00B0}', // °
        (5, 0xA6D0) => '\u{2205}', // ∅ diameter
        // Deterministic PUA fallback so glyph counting / display never panics or drops tokens
        _ => {
            let bucket = 0xE000u32 + (((plane as u32) * 1031 + (code as u32)) % 0x1800);
            char::from_u32(bucket).unwrap_or('\u{FFFD}')
        }
    }
}

/// Decode Windows-1255 (`CP1255`) bytes into UTF-8.
pub fn decode_cp1255(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| cp1255_byte_to_char(b)).collect()
}

/// Decode DOS-862 (`CP862`) bytes into UTF-8, including Israeli CAD SHX `0x9E` -> `±`.
pub fn decode_cp862(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| cp862_byte_to_char(b)).collect()
}

/// Decode ISO/IEC 8859-8 (Hebrew) bytes into UTF-8.
pub fn decode_iso8859_8(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| iso8859_8_byte_to_char(b)).collect()
}

/// Map a single ISO/IEC 8859-8 byte to its Unicode scalar.
pub fn iso8859_8_byte_to_char(b: u8) -> char {
    match b {
        0x00..=0x7F => b as char,
        0xA0 => '\u{00A0}',
        0xA2..=0xA9 => b as char,
        0xAA => '\u{00D7}', // ×
        0xAB..=0xB9 => b as char,
        0xBA => '\u{00F7}', // ÷
        0xBB..=0xBE => b as char,
        0xDF => '\u{2017}', // ‗ double low line
        0xE0..=0xFA => char::from_u32(0x05D0 + (b - 0xE0) as u32).unwrap(),
        0xFD => '\u{200E}', // LRM
        0xFE => '\u{200F}', // RLM
        _ => '\u{FFFD}',
    }
}

/// Decode Windows-1252 (`CP1252`) bytes into UTF-8.
pub fn decode_cp1252(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| cp1252_byte_to_char(b)).collect()
}

/// Map a single Windows-1255 byte to its Unicode scalar.
pub fn cp1255_byte_to_char(b: u8) -> char {
    if b < 0x80 {
        return b as char;
    }
    match b {
        // 0x80..=0x9F Windows-1255 punctuation extensions
        0x80 => '\u{20AC}', // €
        0x82 => '\u{201A}', // ‚
        0x83 => '\u{0192}', // ƒ
        0x84 => '\u{201E}', // „
        0x85 => '\u{2026}', // …
        0x86 => '\u{2020}', // †
        0x87 => '\u{2021}', // ‡
        0x88 => '\u{02C6}', // ˆ
        0x89 => '\u{2030}', // ‰
        0x8B => '\u{2039}', // ‹
        0x91 => '\u{2018}', // ‘
        0x92 => '\u{2019}', // ’
        0x93 => '\u{201C}', // “
        0x94 => '\u{201D}', // ”
        0x95 => '\u{2022}', // •
        0x96 => '\u{2013}', // –
        0x97 => '\u{2014}', // —
        0x98 => '\u{02DC}', // ˜
        0x99 => '\u{2122}', // ™
        0x9B => '\u{203A}', // ›
        // 0xA0..=0xBF Latin-1 / Hebrew currency & math overrides in CP1255
        0xA4 => '\u{20AA}', // ₪ New Sheqel Sign
        0xAA => '\u{00D7}', // × Multiplication Sign in CP1255
        0xBA => '\u{00F7}', // ÷ Division Sign in CP1255
        0xA0..=0xBF => b as char,
        // 0xC0..=0xDF Hebrew points (niqqud), maqaf, paseq, geresh/gershayim ligatures
        0xC0 => '\u{05B0}', // Sheva
        0xC1 => '\u{05B1}', // Hataf Segol
        0xC2 => '\u{05B2}', // Hataf Patah
        0xC3 => '\u{05B3}', // Hataf Qamats
        0xC4 => '\u{05B4}', // Hiriq
        0xC5 => '\u{05B5}', // Tsere
        0xC6 => '\u{05B6}', // Segol
        0xC7 => '\u{05B7}', // Patah
        0xC8 => '\u{05B8}', // Qamats
        0xC9 => '\u{05B9}', // Holam
        0xCA => '\u{05BA}', // Holam Haser
        0xCB => '\u{05BB}', // Qubuts
        0xCC => '\u{05BC}', // Dagesh
        0xCD => '\u{05BD}', // Meteg
        0xCE => '\u{05BE}', // Maqaf
        0xCF => '\u{05BF}', // Rafe
        0xD0 => '\u{05C0}', // Paseq
        0xD1 => '\u{05C1}', // Shin Dot
        0xD2 => '\u{05C2}', // Sin Dot
        0xD3 => '\u{05C3}', // Sof Pasuq
        0xD4 => '\u{05F0}', // Yiddish Double Vav
        0xD5 => '\u{05F1}', // Yiddish Vav Yod
        0xD6 => '\u{05F2}', // Yiddish Double Yod
        0xD7 => '\u{05F3}', // ׳ Hebrew Punctuation Geresh
        0xD8 => '\u{05F4}', // ״ Hebrew Punctuation Gershayim
        // 0xE0..=0xFA Hebrew letters Alef (U+05D0) .. Tav (U+05EA)
        0xE0..=0xFA => char::from_u32(0x05D0 + (b - 0xE0) as u32).unwrap(),
        0xFD => '\u{200E}', // LRM
        0xFE => '\u{200F}', // RLM
        _ => '\u{FFFD}',
    }
}

/// Map a single DOS-862 (`CP862`) byte to its Unicode scalar.
///
/// Note: in Israeli CAD SHX fonts (`hebtxt.shx`, `heb.shx`), byte `0x9E` (standard CP862 `₧` Peseta)
/// is universally repurposed as `±` (`U+00B1`) for architectural elevation marks (`±0.00`).
pub fn cp862_byte_to_char(b: u8) -> char {
    match b {
        0x00..=0x7F => b as char,
        0x80..=0x9A => char::from_u32(0x05D0 + (b - 0x80) as u32).unwrap(),
        0x9B => '\u{00A2}', // ¢
        0x9C => '\u{00A3}', // £
        0x9D => '\u{00A5}', // ¥
        0x9E => '\u{00B1}', // ± (Israeli CAD SHX convention for level marks)
        0x9F => '\u{0192}', // ƒ
        0xA0 => '\u{00E1}',
        0xA1 => '\u{00ED}',
        0xA2 => '\u{00F3}',
        0xA3 => '\u{00FA}',
        0xA4 => '\u{00F1}',
        0xA5 => '\u{00D1}',
        0xA6 => '\u{00AA}',
        0xA7 => '\u{00BA}',
        0xA8 => '\u{00BF}',
        0xA9 => '\u{2310}',
        0xAA => '\u{00AC}',
        0xAB => '\u{00BD}',
        0xAC => '\u{00BC}',
        0xAD => '\u{00A1}',
        0xAE => '\u{00AB}',
        0xAF => '\u{00BB}',
        0xB0 => '\u{2591}',
        0xB1 => '\u{2592}',
        0xB2 => '\u{2593}',
        0xB3 => '\u{2502}',
        0xB4 => '\u{2524}',
        0xB5 => '\u{2561}',
        0xB6 => '\u{2562}',
        0xB7 => '\u{2556}',
        0xB8 => '\u{2555}',
        0xB9 => '\u{2563}',
        0xBA => '\u{2551}',
        0xBB => '\u{2557}',
        0xBC => '\u{255D}',
        0xBD => '\u{255C}',
        0xBE => '\u{255B}',
        0xBF => '\u{2510}',
        0xC0 => '\u{2514}',
        0xC1 => '\u{2534}',
        0xC2 => '\u{252C}',
        0xC3 => '\u{251C}',
        0xC4 => '\u{2500}',
        0xC5 => '\u{253C}',
        0xC6 => '\u{255E}',
        0xC7 => '\u{255F}',
        0xC8 => '\u{255A}',
        0xC9 => '\u{2554}',
        0xCA => '\u{2569}',
        0xCB => '\u{2566}',
        0xCC => '\u{2560}',
        0xCD => '\u{2550}',
        0xCE => '\u{256C}',
        0xCF => '\u{2567}',
        0xD0 => '\u{2568}',
        0xD1 => '\u{2564}',
        0xD2 => '\u{2565}',
        0xD3 => '\u{2559}',
        0xD4 => '\u{2558}',
        0xD5 => '\u{2552}',
        0xD6 => '\u{2553}',
        0xD7 => '\u{256B}',
        0xD8 => '\u{256A}',
        0xD9 => '\u{2518}',
        0xDA => '\u{250C}',
        0xDB => '\u{2588}',
        0xDC => '\u{2584}',
        0xDD => '\u{258C}',
        0xDE => '\u{2590}',
        0xDF => '\u{2580}',
        0xE0 => '\u{03B1}', // α
        0xE1 => '\u{00DF}', // ß
        0xE2 => '\u{0393}', // Γ
        0xE3 => '\u{03C0}', // π
        0xE4 => '\u{03A3}', // Σ
        0xE5 => '\u{03C3}', // σ
        0xE6 => '\u{00B5}', // µ
        0xE7 => '\u{03C4}', // τ
        0xE8 => '\u{03A6}', // Φ
        0xE9 => '\u{0398}', // Θ
        0xEA => '\u{03A9}', // Ω
        0xEB => '\u{03B4}', // δ
        0xEC => '\u{221E}', // ∞
        0xED => '\u{2300}', // ⌀ diameter symbol (CAD DOS-862 convention)
        0xEE => '\u{03B5}', // ε
        0xEF => '\u{2229}', // ∩
        0xF0 => '\u{2261}', // ≡
        0xF1 => '\u{00B1}', // ±
        0xF2 => '\u{2265}', // ≥
        0xF3 => '\u{2264}', // ≤
        0xF4 => '\u{2320}',
        0xF5 => '\u{2321}',
        0xF6 => '\u{00F7}', // ÷
        0xF7 => '\u{2248}', // ≈
        0xF8 => '\u{00B0}', // °
        0xF9 => '\u{2219}',
        0xFA => '\u{00B7}',
        0xFB => '\u{221A}', // √
        0xFC => '\u{207F}',
        0xFD => '\u{00B2}', // ²
        0xFE => '\u{25A0}',
        0xFF => '\u{00A0}',
    }
}

/// Map a single Windows-1252 byte to its Unicode scalar (preserving C1 control bytes
/// `0x81, 0x8D, 0x8F, 0x90, 0x9D` as `U+0081..` so DOS-862 mojibake recovery remains exact).
pub fn cp1252_byte_to_char(b: u8) -> char {
    if !(0x80..0xA0).contains(&b) {
        return b as char;
    }
    match b {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        _ => b as char, // 0x81, 0x8D, 0x8F, 0x90, 0x9D stay C1 controls
    }
}

fn dos862_from_cp1252_char(ch: char) -> Option<char> {
    let code = ch as u32;
    if (0x80..=0x9A).contains(&code) {
        return char::from_u32(0x05D0 + (code - 0x80));
    }
    if code == 0x9E || ch == '\u{017E}' {
        return Some('\u{00B1}');
    }
    // Check if `ch` is the Windows-1252 glyph of a byte in 0x80..=0x9A
    for b in 0x80u8..=0x9Au8 {
        if cp1252_byte_to_char(b) == ch {
            return char::from_u32(0x05D0 + (b - 0x80) as u32);
        }
    }
    None
}

/// Detect and recover DOS-862 Hebrew letters that were previously mis-decoded as Windows-1252 / Latin-1.
pub fn try_recover_dos862_from_cp1252_str(s: &str) -> Option<String> {
    if s.chars().all(|c| (c as u32) < 0x80) {
        return None;
    }
    // If string already contains real Unicode Hebrew, it's not DOS-via-CP1252 mojibake.
    if s.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)) {
        return None;
    }

    let mut dos_letters = 0usize;
    let mut latin_letters = 0usize;
    for ch in s.chars() {
        if let Some(mapped) = dos862_from_cp1252_char(ch) {
            if ('\u{05D0}'..='\u{05EA}').contains(&mapped) {
                dos_letters += 1;
            }
        } else if (ch as u32) >= 0x80 {
            // An incompatible non-ASCII character outside DOS-862 Hebrew range
            // (allow common CAD symbols `°`, `±`, `²`, `⌀`, `∅`, `Ø`).
            if !matches!(
                ch,
                '\u{00B0}' | '\u{00B1}' | '\u{00B2}' | '\u{2300}' | '\u{2205}' | '\u{00D8}'
            ) {
                return None;
            }
        } else if ch.is_ascii_alphabetic() {
            latin_letters += 1;
        }
    }

    // Require at least 2 DOS-Hebrew characters (or >=1 with zero Latin letters, avoiding single `™` or `–` in English!)
    if dos_letters == 0 || dos_letters < latin_letters {
        return None;
    }
    if dos_letters == 1
        && (s.contains('\u{2013}')
            || s.contains('\u{2014}')
            || s.contains('\u{2122}')
            || s.contains('\u{2018}')
            || s.contains('\u{2019}')
            || s.contains('\u{201C}')
            || s.contains('\u{201D}')
            || s.contains('\u{2022}'))
        && latin_letters > 0
    {
        return None;
    }
    // Even without Latin letters, a lone en-dash `–` between digits like `10–20` is punctuation, not Final Nun (`ן`).
    if dos_letters == 1
        && s.chars().any(|c| {
            matches!(
                c,
                '\u{2013}' | '\u{2014}' | '\u{2122}' | '\u{2022}' | '\u{20AC}'
            )
        })
    {
        return None;
    }

    let mut out = String::with_capacity(s.len() * 2);
    for ch in s.chars() {
        if let Some(mapped) = dos862_from_cp1252_char(ch) {
            out.push(mapped);
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// Detect and recover Windows-1255 Hebrew bytes that were previously mis-decoded as
/// Windows-1252 / Latin-1 (e.g. `0xE0..=0xFA` appearing as accented Latin characters such as
/// `"÷åîú"` -> `"קומת"`, `"îî\"ã"` -> `"ממ\"ד"`, or `"çãø øèåá"` -> `"חדר רטוב"`).
pub fn try_recover_cp1255_from_cp1252_str(s: &str) -> Option<String> {
    if s.chars().all(|c| (c as u32) < 0x80) {
        return None;
    }
    if s.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)) {
        return None;
    }
    let mut raw = Vec::with_capacity(s.len());
    let mut hebrew_bytes = 0usize;
    let mut ascii_letters = 0usize;
    let mut cur_run = 0usize;
    let mut max_run = 0usize;
    let mut strong_marker = false;
    for ch in s.chars() {
        let cp = ch as u32;
        if cp < 0x80 {
            if ch.is_ascii_alphabetic() {
                ascii_letters += 1;
            }
            raw.push(cp as u8);
            cur_run = 0;
        } else if (0xA0..=0xFF).contains(&cp) {
            let b = cp as u8;
            if (0xE0..=0xFA).contains(&b) {
                hebrew_bytes += 1;
                cur_run += 1;
                max_run = max_run.max(cur_run);
                if matches!(b, 0xE6 | 0xE7 | 0xEE | 0xF0 | 0xF1 | 0xF7 | 0xF8 | 0xFA) {
                    strong_marker = true;
                }
            } else if matches!(b, 0xD7 | 0xD8 | 0xAA | 0xBA) {
                strong_marker = true;
                cur_run = 0;
            } else if matches!(b, 0xB0 | 0xB1 | 0xB2 | 0xB3 | 0xA4 | 0xA0) {
                cur_run = 0;
            } else {
                return None;
            }
            raw.push(b);
        } else if matches!(ch, '\u{2013}' | '\u{2014}') {
            raw.push(if ch == '\u{2013}' { 0x96 } else { 0x97 });
            cur_run = 0;
        } else {
            return None;
        }
    }
    if hebrew_bytes < 2 || hebrew_bytes < ascii_letters {
        return None;
    }
    let decoded = decode_cp1255(&raw);
    let lex_hit = crate::bidi::contains_architectural_hebrew_word(&decoded);
    if !lex_hit && (ascii_letters > 0 || max_run < 2 || !strong_marker) {
        return None;
    }
    Some(decoded)
}

fn encode_ascii_with_uplus(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        if (ch as u32) < 0x80 {
            out.push(ch as u8);
        } else {
            append_uplus(&mut out, ch);
        }
    }
    out
}

fn encode_cp1255_with_uplus(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        if (ch as u32) < 0x80 {
            out.push(ch as u8);
        } else if ('\u{05D0}'..='\u{05EA}').contains(&ch) {
            out.push(0xE0 + ((ch as u32) - 0x05D0) as u8);
        } else if ch == '\u{20AA}' {
            out.push(0xA4);
        } else if ch == '\u{00D7}' {
            out.push(0xAA);
        } else if ch == '\u{00F7}' {
            out.push(0xBA);
        } else if ch == '\u{05F3}' {
            out.push(0xD7);
        } else if ch == '\u{05F4}' {
            out.push(0xD8);
        } else if ch == '\u{05BE}' {
            out.push(0xCE);
        } else if ch == '\u{2013}' {
            out.push(0x96);
        } else if ch == '\u{2014}' {
            out.push(0x97);
        } else if ('\u{00A0}'..='\u{00BF}').contains(&ch) {
            out.push(ch as u8);
        } else {
            append_uplus(&mut out, ch);
        }
    }
    out
}

fn encode_iso8859_8_with_uplus(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        if (ch as u32) < 0x80 {
            out.push(ch as u8);
        } else if ('\u{05D0}'..='\u{05EA}').contains(&ch) {
            out.push(0xE0 + ((ch as u32) - 0x05D0) as u8);
        } else if ch == '\u{00D7}' {
            out.push(0xAA);
        } else if ch == '\u{00F7}' {
            out.push(0xBA);
        } else if ch == '\u{2017}' {
            out.push(0xDF);
        } else if ch == '\u{200E}' {
            out.push(0xFD);
        } else if ch == '\u{200F}' {
            out.push(0xFE);
        } else if ('\u{00A0}'..='\u{00BE}').contains(&ch) {
            out.push(ch as u8);
        } else {
            append_uplus(&mut out, ch);
        }
    }
    out
}

fn encode_cp862_with_uplus(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        if (ch as u32) < 0x80 {
            out.push(ch as u8);
        } else if ('\u{05D0}'..='\u{05EA}').contains(&ch) {
            out.push(0x80 + ((ch as u32) - 0x05D0) as u8);
        } else if ch == '\u{00B1}' {
            out.push(0x9E);
        } else if ch == '\u{00B0}' {
            out.push(0xF8);
        } else if ch == '\u{00B2}' {
            out.push(0xFD);
        } else if matches!(ch, '\u{2300}' | '\u{2205}' | '\u{00D8}') {
            out.push(0xED);
        } else {
            append_uplus(&mut out, ch);
        }
    }
    out
}

fn encode_cp1252_with_uplus(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        if cp < 0x80 || (0xA0..=0xFF).contains(&cp) {
            out.push(cp as u8);
        } else {
            let mut matched = None;
            for b in 0x80u8..=0x9Fu8 {
                if cp1252_byte_to_char(b) == ch {
                    matched = Some(b);
                    break;
                }
            }
            if let Some(b) = matched {
                out.push(b);
            } else {
                append_uplus(&mut out, ch);
            }
        }
    }
    out
}

/// Stem of a CAD font name: strips directory path, lowercases, and strips `.shx`/`.ttf`/`.otf`/`.ttc`.
fn shx_font_stem_lower(font_name: &str) -> String {
    let base = font_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(font_name)
        .trim()
        .to_ascii_lowercase();
    base.strip_suffix(".shx")
        .or_else(|| base.strip_suffix(".ttf"))
        .or_else(|| base.strip_suffix(".otf"))
        .or_else(|| base.strip_suffix(".ttc"))
        .unwrap_or(&base)
        .to_string()
}

fn is_truetype_font_ext(font_name: &str) -> bool {
    let lower = font_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(font_name)
        .trim()
        .to_ascii_lowercase();
    lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc")
}

/// Returns `true` if `font_name` names a known Israeli 7-bit SI-1452 QWERTY-mapped Hebrew SHX font.
/// TrueType / OpenType fonts always return `false`.
pub fn is_israeli_7bit_shx_font(font_name: &str) -> bool {
    if is_truetype_font_ext(font_name) {
        return false;
    }
    let stem = shx_font_stem_lower(font_name);
    if stem.is_empty() {
        return false;
    }
    matches!(
        stem.as_str(),
        "sivan"
            | "sivan_m"
            | "sivan-m"
            | "moran"
            | "moran_m"
            | "moran-m"
            | "michal"
            | "michal_m"
            | "michal-m"
            | "miriam"
            | "miriam_m"
            | "miriam-m"
            | "miryl"
            | "miryl_m"
            | "mirym"
            | "simpheb"
            | "simpheb_m"
            | "simpheb-m"
            | "heb"
            | "heb2"
            | "heb_m"
            | "heb-m"
            | "hebtxt"
            | "hebtxt_m"
            | "hebtxt-m"
            | "techno"
            | "techno_m"
            | "techno-m"
            | "oron"
            | "oron_m"
            | "oron-m"
            | "oreon"
            | "oreon_m"
            | "oreon-m"
    )
}

/// Returns `true` when `font_name` is an inherently mirrored (right-to-left) Israeli 7-bit SHX font.
fn is_mirrored_shx_font(font_name: &str) -> bool {
    let stem = shx_font_stem_lower(font_name);
    stem.ends_with("_m") || stem.ends_with("-m")
}

/// Map a single lowercase Israeli SI-1452 QWERTY key to its Hebrew glyph.
/// Uppercase Latin letters `A..=Z` are preserved as Latin.
fn si1452_char_to_hebrew(ch: char) -> char {
    match ch {
        't' => 'א',
        'c' => 'ב',
        'd' => 'ג',
        's' => 'ד',
        'v' => 'ה',
        'u' => 'ו',
        'z' => 'ז',
        'j' => 'ח',
        'y' => 'ט',
        'h' => 'י',
        'f' => 'כ',
        'k' => 'ל',
        'n' => 'מ',
        'b' => 'נ',
        'x' => 'ס',
        'g' => 'ע',
        'p' => 'פ',
        'm' => 'צ',
        'e' => 'ק',
        'r' => 'ר',
        'a' => 'ש',
        ',' => 'ת',
        'l' => 'ך',
        'o' => 'ם',
        'i' => 'ן',
        ';' => 'ף',
        '.' => 'ץ',
        'q' => '/',
        'w' => '\'',
        '/' => '.',
        other => other,
    }
}

/// Guard against mistaking plain English words (e.g. `h=+2.30`, `room`, `wall`, `door`, `level`)
/// inside dual-use `heb`/`hebtxt` styles for SI-1452 encoded Hebrew.
fn looks_like_english_in_ambiguous_font(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("h=")
        || lower.starts_with("h:")
        || lower.starts_with("uk=")
        || lower.starts_with("u.k")
        || lower.starts_with("ok=")
        || lower.starts_with("o.k")
        || lower.starts_with("el=")
        || lower.starts_with("ffl")
    {
        return true;
    }
    const COMMON_EN: &[&str] = &[
        "room", "wall", "door", "win", "window", "floor", "plan", "scale", "level", "bath",
        "kitchen", "living", "bedroom", "hall", "lobby", "stair", "stairs", "roof", "slab", "beam",
        "col", "north", "south", "east", "west", "section", "elev", "detail", "note", "notes",
        "area", "sqm", "cm", "mm", "kg", "wc", "ac", "tv", "up", "dn", "typ", "ref", "max", "min",
        "dia", "rad", "no", "id", "by", "rev", "dwg", "text",
    ];
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| w.len() >= 2)
        .collect();
    if words.is_empty() {
        return true;
    }
    let en_hits = words.iter().filter(|w| COMMON_EN.contains(w)).count();
    en_hits * 2 >= words.len() && en_hits > 0
}

fn is_ltr_token_core(ch: char) -> bool {
    ch.is_ascii_digit()
        || ch.is_ascii_uppercase()
        || matches!(ch, '+' | '-' | '=' | ':' | '%' | '°' | '×' | '*')
}

/// Decode a raw string stored using an Israeli 7-bit SI-1452 Hebrew SHX font
/// (`sivan_m`, `moran_m`, `michal`, `miriam`, `simpheb`, `heb2`, `hebtxt_m`, etc.)
/// into canonical logical UTF-8 Hebrew with properly oriented embedded numbers/symbols.
///
/// Returns `None` when `font_name` is not an Israeli 7-bit SHX font, when `raw` already
/// contains Unicode Hebrew (`U+0590..=U+05FF`), or when `raw` has no lowercase SI-1452
/// Hebrew glyph candidates (e.g. pure numbers or English text inside `heb`/`hebtxt`).
pub fn decode_israeli_7bit_shx_text(
    raw: &str,
    font_name: &str,
    generation_flags: u16,
) -> Option<String> {
    if !is_israeli_7bit_shx_font(font_name) || raw.is_empty() {
        return None;
    }
    // Already Unicode Hebrew (logical or visual) — never re-map.
    if raw.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)) {
        return None;
    }
    // Must be pure 7-bit ASCII (or standard CAD symbols like °, ±, ²) and contain at least
    // one lowercase ASCII letter.
    if raw
        .chars()
        .any(|c| (c as u32) >= 0x80 && !matches!(c, '°' | '±' | '²' | '×' | '÷' | '⌀' | '∅'))
    {
        return None;
    }
    let is_mirrored = is_mirrored_shx_font(font_name) || (generation_flags & 2) != 0;
    let has_lower_alpha = raw.chars().any(|c| c.is_ascii_lowercase());
    let has_mirrored_rtl_num = is_mirrored
        && raw.chars().any(|c| c.is_ascii_digit())
        && (raw.contains('/')
            || raw.contains('=')
            || raw.contains('+')
            || raw.contains('-')
            || raw.contains(':'));
    if !has_lower_alpha && !has_mirrored_rtl_num {
        return None;
    }

    let stem = shx_font_stem_lower(font_name);
    let is_ambiguous_stem = matches!(
        stem.as_str(),
        "heb" | "heb2" | "hebtxt" | "simpheb" | "techno" | "oron" | "oreon"
    );
    if is_ambiguous_stem && !is_mirrored && looks_like_english_in_ambiguous_font(raw) {
        return None;
    }
    // Guard `x` dimensions like `9.53 x 2.86 = 27.42` where `x` is the only lowercase letter.
    let lower_count = raw.chars().filter(|c| c.is_ascii_lowercase()).count();
    let digit_count = raw.chars().filter(|c| c.is_ascii_digit()).count();
    if is_ambiguous_stem && lower_count == 1 && digit_count >= 2 && raw.contains('x') {
        return None;
    }

    let chars: Vec<char> = raw.chars().collect();

    if is_mirrored {
        // Mirrored (`_m` / DXF group 71 bit 2) Israeli SHX fonts draw characters R-to-L:
        // Hebrew letter runs are ALREADY in logical reading order, while maximal embedded
        // LTR runs (digits, signs, `=`, `:`, `/`-as-decimal, uppercase Latin) were typed
        // reversed (e.g. `'01/1+ = H'` -> `'H = +1.10'`, `'ngev gs 90/1+'` -> `'מעקה עד +1.09'`,
        // `'001 : 1'` -> `'1 : 100'`).
        let mut out = String::with_capacity(raw.len() * 2);
        let mut i = 0usize;
        while i < chars.len() {
            let ch = chars[i];
            if is_ltr_token_core(ch) {
                let start = i;
                i += 1;
                // Extend across digits, uppercase Latin, signs, and `/`, `:`, `.`, or space
                // strictly when followed by another LTR token char (keeping trailing/leading spaces outside).
                let mut end_ltr = i;
                while i < chars.len() {
                    let c = chars[i];
                    if is_ltr_token_core(c) {
                        i += 1;
                        end_ltr = i;
                    } else if matches!(c, '/' | '.' | ' ')
                        && chars[i + 1..].iter().any(|&nc| is_ltr_token_core(nc))
                    {
                        // Stop extending across spaces if the next non-space token starts with a lowercase Hebrew letter.
                        let mut peek = i + 1;
                        while peek < chars.len() && chars[peek] == ' ' {
                            peek += 1;
                        }
                        if peek < chars.len() && is_ltr_token_core(chars[peek]) {
                            i += 1;
                            if c != ' ' {
                                end_ltr = i;
                            }
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                // Reverse the maximal LTR slice and convert SI-1452 `/` -> `.` inside numeric runs.
                for &lc in chars[start..end_ltr].iter().rev() {
                    if lc == '/' {
                        out.push('.');
                    } else {
                        out.push(lc);
                    }
                }
                i = end_ltr;
            } else {
                // Map SI-1452 Hebrew key (special-case `/` between Hebrew letters/space as `.`).
                let mapped = if ch == '/' {
                    '.'
                } else {
                    si1452_char_to_hebrew(ch)
                };
                out.push(mapped);
                i += 1;
            }
        }
        Some(out)
    } else {
        // Non-mirrored visual-order SI-1452 SHX font: map keys left-to-right, then convert
        // visual order to logical reading order.
        let mut mapped = String::with_capacity(raw.len() * 2);
        for &ch in &chars {
            if ch == '/' {
                mapped.push('.');
            } else {
                mapped.push(si1452_char_to_hebrew(ch));
            }
        }
        Some(crate::bidi::visual_to_logical_hebrew(&mapped))
    }
}

fn append_uplus(out: &mut Vec<u8>, ch: char) {
    let cp = ch as u32;
    if cp <= 0xFFFF {
        out.extend_from_slice(format!("\\U+{:04X}", cp).as_bytes());
    } else {
        let v = cp - 0x10000;
        let high = 0xD800 + ((v >> 10) as u16);
        let low = 0xDC00 + ((v & 0x3FF) as u16);
        out.extend_from_slice(format!("\\U+{:04X}\\U+{:04X}", high, low).as_bytes());
    }
}
