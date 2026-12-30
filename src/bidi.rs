//! Hebrew Bidirectional Layout & Legacy Visual-Order Hebrew Detector.
//!
//! Architectural drawings in Israel span four decades of CAD text storage conventions:
//! 1. **Logical Unicode / Windows-1255**: letters stored in reading order (`"קנה מידה 1:50"`,
//!    `"חלון 120/210"`, `"מפלס (+3.20)"`). Screen display requires the Unicode Bidirectional
//!    Algorithm (`unicode-bidi`) with paired-bracket mirroring and signed-number preservation.
//! 2. **Visual-Order Hebrew**: legacy SHX styles (`hebtxt.shx`, `heb.shx`, `oreon.shx`,
//!    `techno.shx`, DOS-862 texts) store characters left-to-right in the exact order drawn on
//!    paper (`"המוק"` for `"קומה"`, `"1:50 הדימ הנק"` for `"קנה מידה 1:50"`, `"םירוגמ"` for
//!    `"מגורים"`). Running BiDi again on screen would mirror the letters backwards!
//! 3. **Israeli Keyboard-Mapped ASCII SHX Fonts**: fonts such as `sivan.shx`, `miryl.shx`,
//!    `mirym.shx`, `moran.shx`, `michal.shx` map lowercase English QWERTY keys directly to
//!    Hebrew glyphs (`t`->`א`, `c`->`ב`, `e`->`ק`, `i`->`ן`, `o`->`ם`, `l`->`ך`, `;`->`ף`,
//!    `.`->`ץ`) and store numbers reversed (`05:1` for `1:50`) because the font itself advances
//!    from right to left.
//! 4. **Backward Flag (DXF group 71 bit 2)**: mirrored horizontal generation.
//!
//! This module detects the storage convention with calibrated confidence, computes both the
//! canonical `logical_text` (for search, AI review, and accessibility) and the left-to-right
//! `visual_display_text` (for exact baseline glyph placement), and never mutates the underlying
//! [`crate::encoding::EditableText`].

use serde::{Deserialize, Serialize};
use unicode_bidi::{BidiInfo, Level};

/// Detected storage convention of a Hebrew or mixed CAD string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HebrewStorageOrder {
    /// No Hebrew letters or Israeli keyboard-font tokens detected.
    NoHebrew,
    /// Standard Unicode / Windows-1255 logical reading order.
    Logical,
    /// Legacy visual left-to-right Hebrew storage (as drawn on paper).
    VisualRtl,
    /// Legacy Israeli ASCII keyboard-mapped SHX font (`sivan`, `miryl`, `michal`, etc.).
    VisualKeyboardMapped,
    /// Logical text paired with the CAD backward generation flag (`flags & 2`).
    BackwardFlagMirrored,
}

/// Optional style/entity context aiding Hebrew storage detection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HebrewStyleContext {
    /// Font file or family name from the CAD `STYLE` table (e.g. `"hebtxt.shx"`, `"Heebo-Regular.ttf"`).
    pub font_name: Option<String>,
    /// CAD `STYLE` name (e.g. `"HEBREW"`, `"SIVAN"`, `"STANDARD"`).
    pub style_name: Option<String>,
    /// DXF group 71 bit 2 (`2` = backward / mirrored X).
    pub backward_flag: bool,
    /// Whether the bytes originated from DOS-862 (`CP862`).
    pub from_dos862: bool,
}

/// Full result of analyzing a single-line or paragraph CAD text for Hebrew directionality.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HebrewDetectionResult {
    pub order: HebrewStorageOrder,
    /// `true` when the stored string is in visual order (`VisualRtl` or `VisualKeyboardMapped`).
    pub visual_order_detected: bool,
    /// Calibrated confidence in `0.0..=1.0`.
    pub confidence: f64,
    /// Human- and machine-readable evidence explaining why this order was selected.
    pub reasons: Vec<String>,
    /// Canonical logical reading order (UTF-8 Hebrew + LTR numbers).
    pub logical_text: String,
    /// Left-to-right visual character sequence ready to place sequentially along a baseline.
    pub visual_display_text: String,
    /// Base paragraph direction (`true` = RTL, `false` = LTR).
    pub base_rtl: bool,
}

/// Visual BiDi run produced for layout/shaping along a single line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualRun {
    /// Visual left-to-right characters of this run (already mirrored if RTL).
    pub visual_text: String,
    /// Byte offset of each visual character back into the line's input string.
    pub source_byte_offsets: Vec<usize>,
    /// Embedding level (`odd` = RTL, `even` = LTR).
    pub level: u8,
    pub is_rtl: bool,
}

// Legacy Israeli visual-order SHX font stems (stored left-to-right in visual order).
const VISUAL_HEBREW_FONTS: &[&str] = &[
    "hebtxt",
    "heb",
    "heb1",
    "heb2",
    "hebtext",
    "trhebtxt",
    "hebpro",
    "hebrew",
    "dimheb",
    "simpheb",
    "ausimpheb",
    "isoheb",
    "eh",
    "oron",
    "oreon",
    "orion",
    "techno",
    "techheb",
    "romans_heb",
    "simplex_heb",
    "hlv_heb",
    "shx_heb",
    "shxheb",
    "david_shx",
];

// Legacy Israeli keyboard-mapped ASCII SHX font stems (stored as lowercase QWERTY keys, drawn RTL).
const KEYBOARD_HEBREW_FONTS: &[&str] = &[
    "sivan",
    "miryl",
    "mirym",
    "miriam",
    "miriam_shx",
    "moran",
    "michal",
];

// Common English CAD abbreviations that must never be mistaken for Israeli keyboard-mapped Hebrew.
const ENGLISH_CAD_ABBREVS: &[&str] = &[
    "cm", "mm", "km", "kg", "kw", "kv", "typ", "see", "max", "min", "wc", "up", "dn", "pvc", "nts",
    "ac", "fl", "el", "ffl", "ssl", "tv", "det", "ref", "dwg", "rev", "var", "eq", "ea", "est",
    "by", "no", "id", "od", "rad", "dia", "elev", "sec", "plan", "scale", "floor", "room", "wall",
    "door", "win", "slab", "beam", "col", "top", "bot", "toc", "tos", "bos", "ffe",
];

// Clean-room Israeli architectural & engineering lexicon (logical reading order, unpointed).
// Includes stems that contain no final/medial kaf-mem-nun-pe-tsadi ambiguity (like קומה, דירה,
// חדר, שינה, מטבח, מרפסת, קנה, מידה) so words like "המוק" -> "קומה" are recognized immediately.
const ARCHITECTURAL_HEBREW_LEXICON: &[&str] = &[
    "קומה",
    "קומת",
    "קומות",
    "דירה",
    "דירת",
    "דירות",
    "חדר",
    "חדרי",
    "חדרים",
    "שינה",
    "מגורים",
    "מטבח",
    "מרפסת",
    "סלון",
    "מסדרון",
    "פרוזדור",
    "שירותים",
    "שירותי",
    "שירות",
    "רחצה",
    "מקלחת",
    "אמבטיה",
    "מחסן",
    "מסתור",
    "כביסה",
    "ממד",
    "ממק",
    "מממ",
    "מעלית",
    "מדרגות",
    "חניה",
    "חניות",
    "כניסה",
    "לובי",
    "מבואה",
    "מבואת",
    "גג",
    "רעפים",
    "מרתף",
    "קרקע",
    "חתך",
    "חתכים",
    "חזית",
    "חזיתות",
    "תכנית",
    "תוכנית",
    "פרט",
    "פרטים",
    "קנה",
    "מידה",
    "מידות",
    "קנמ",
    "מפלס",
    "מפלסים",
    "גובה",
    "רוחב",
    "אורך",
    "עומק",
    "שטח",
    "שטחים",
    "פתח",
    "פתחים",
    "חלון",
    "חלונות",
    "דלת",
    "דלתות",
    "קיר",
    "קירות",
    "בלוק",
    "בטון",
    "עמוד",
    "עמודים",
    "קורה",
    "קורות",
    "תקרה",
    "רצפה",
    "ריצוף",
    "חיפוי",
    "איטום",
    "בידוד",
    "שיפוע",
    "ניקוז",
    "צנרת",
    "ביוב",
    "מים",
    "חשמל",
    "מיזוג",
    "אוורור",
    "מעקה",
    "פרגולה",
    "חצר",
    "גבול",
    "מגרש",
    "בניין",
    "בנין",
    "קיים",
    "קיימת",
    "מוצע",
    "מוצעת",
    "הריסה",
    "להריסה",
    "בניה",
    "בניית",
    "לבניה",
    "יחידה",
    "יחידת",
    "משרד",
    "פיתוח",
    "תשתיות",
    "כביש",
    "מדרכה",
    "שביל",
    "גדר",
    "חומה",
    "עולה",
    "יורד",
    "צפון",
    "דרום",
    "מזרח",
    "מערב",
    "הערה",
    "הערות",
    "מקרא",
    "טבלה",
    "טבלת",
    "אלומיניום",
    "זכוכית",
    "פלדה",
    "טיח",
    "גבס",
    "ארון",
    "כיור",
    "אסלה",
    "בידה",
    "נישה",
    "פיר",
    "גגון",
    "סולם",
    "מדרגה",
    "שלח",
    "רום",
    "פודסט",
    "מסילה",
    "תריס",
    "רשת",
    "משקוף",
    "אדן",
    "סף",
    "צינור",
    "קולטן",
    "שוחה",
    "בור",
    "חלחול",
    "רמפה",
    "כבש",
    "נגיש",
    "נגישות",
    "הורים",
    "ילדים",
    "אורחים",
    "עבודה",
    "פינת",
    "אוכל",
    "יציאה",
    "חירום",
    "מילוט",
    "אש",
    "עשן",
    "רטוב",
    "הדף",
    "שרוול",
    "סינון",
    "אוויר",
    "אויר",
    "מקלט",
    "גלריה",
    "עליית",
    "מפולשת",
    "תת",
    "קרקעי",
    "גזוזטרה",
    "שצפ",
    "שפפ",
    "גרמושקה",
    "היתר",
    "מבאת",
    "כביש",
    "בריכה",
    "חצר",
];

#[inline]
pub fn is_hebrew_letter(ch: char) -> bool {
    ('\u{05D0}'..='\u{05EA}').contains(&ch)
}

#[inline]
pub fn is_hebrew_final_letter(ch: char) -> bool {
    matches!(ch, 'ך' | 'ם' | 'ן' | 'ף' | 'ץ')
}

#[inline]
pub fn is_hebrew_non_final_dual_letter(ch: char) -> bool {
    // כ, מ, נ, פ, צ have distinct final forms at the end of Hebrew words.
    // Especially מ, נ, כ, צ almost never terminate an unquoted Hebrew word in logical order.
    matches!(ch, 'כ' | 'מ' | 'נ' | 'פ' | 'צ')
}

/// Mirror paired brackets per Unicode Bidi `Bidi_Mirrored_Glyph`.
pub fn mirror_bracket(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        _ => ch,
    }
}

fn font_stem_lower(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    base.strip_suffix(".shx")
        .or_else(|| base.strip_suffix(".ttf"))
        .or_else(|| base.strip_suffix(".otf"))
        .or_else(|| base.strip_suffix(".ttc"))
        .unwrap_or(&base)
        .to_string()
}

fn is_truetype_font_name(name: &str) -> bool {
    let lower = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc")
}

fn is_known_visual_font(ctx: &HebrewStyleContext) -> Option<String> {
    if let Some(font_name) = &ctx.font_name {
        if is_truetype_font_name(font_name) {
            // An explicit TrueType/OpenType font stores logical Unicode text even when its
            // CAD style happens to be named "HEB" or "HEBREW".
            return None;
        }
        let stem = font_stem_lower(font_name);
        if VISUAL_HEBREW_FONTS.iter().any(|&f| {
            stem == f || stem.starts_with(&format!("{f}_")) || stem.starts_with(&format!("{f}-"))
        }) {
            return Some(stem);
        }
    }
    if let Some(style_name) = &ctx.style_name {
        let stem = font_stem_lower(style_name);
        if VISUAL_HEBREW_FONTS.iter().any(|&f| {
            stem == f || stem.starts_with(&format!("{f}_")) || stem.starts_with(&format!("{f}-"))
        }) {
            return Some(stem);
        }
    }
    None
}

fn is_known_keyboard_font(ctx: &HebrewStyleContext) -> Option<String> {
    if let Some(font_name) = &ctx.font_name {
        if is_truetype_font_name(font_name) {
            // TrueType fonts (e.g. `miriam.ttf`) are logical Unicode, never keyboard-mapped SHX.
            return None;
        }
        let stem = font_stem_lower(font_name);
        if KEYBOARD_HEBREW_FONTS.iter().any(|&f| {
            stem == f || stem.starts_with(&format!("{f}_")) || stem.starts_with(&format!("{f}-"))
        }) {
            return Some(stem);
        }
    }
    if let Some(style_name) = &ctx.style_name {
        let stem = font_stem_lower(style_name);
        if KEYBOARD_HEBREW_FONTS.iter().any(|&f| {
            stem == f || stem.starts_with(&format!("{f}_")) || stem.starts_with(&format!("{f}-"))
        }) {
            return Some(stem);
        }
    }
    None
}

/// Remove invisible Unicode directional formatting controls and BOM.
pub fn strip_bidi_controls(input: &str) -> String {
    input
        .chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            )
        })
        .collect()
}

/// Normalize double single-quotes (`''`) inside or adjacent to Hebrew letters into `"`
/// (e.g. `ממ''ד` -> `ממ"ד`, `קנ''מ` -> `קנ"מ`, `מ''ר` -> `מ"ר`, `ת''י` -> `ת"י`).
pub fn normalize_hebrew_quotes(input: &str) -> String {
    if !input.contains("''") {
        return input.to_string();
    }
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i] == '\'' && chars[i + 1] == '\'' {
            let prev_heb = i > 0 && is_hebrew_letter(chars[i - 1]);
            let next_heb = i + 2 < chars.len() && is_hebrew_letter(chars[i + 2]);
            if prev_heb || next_heb {
                out.push('"');
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Returns `true` when `text` contains at least one word from the Israeli architectural
/// Hebrew lexicon in either logical reading order or reversed visual order.
pub(crate) fn contains_architectural_hebrew_word(text: &str) -> bool {
    for word in extract_hebrew_words(text) {
        let letters: Vec<char> = word.chars().filter(|&c| is_hebrew_letter(c)).collect();
        if letters.len() < 2 {
            continue;
        }
        let fwd: String = letters.iter().collect();
        let rev: String = letters.iter().rev().collect();
        if matches_architectural_lexicon(&fwd) || matches_architectural_lexicon(&rev) {
            return true;
        }
    }
    false
}

/// Full Israeli CAD text normalization pipeline:
/// 1. Strips invisible BiDi directional formatting characters and BOM.
/// 2. Expands CAD `%%p`/`%%c`/`%%d`/`%%%` special codes.
/// 3. Recovers DOS-862 or Windows-1255 mojibake previously decoded as Windows-1252.
/// 4. Normalizes double single-quotes `''` adjacent to Hebrew letters into `"`.
/// 5. Detects logical vs visual-order vs keyboard-mapped Hebrew storage and produces
///    clean logical reading-order text alongside visual display text.
pub fn normalize_israeli_cad_text(raw: &str, ctx: &HebrewStyleContext) -> HebrewDetectionResult {
    let stripped = strip_bidi_controls(raw);
    let expanded = crate::encoding::expand_cad_percent_codes(&stripped).text;
    let recovered = if let Some(dos) =
        crate::encoding::try_recover_dos862_from_cp1252_str(&expanded)
    {
        dos
    } else if let Some(cp1255) = crate::encoding::try_recover_cp1255_from_cp1252_str(&expanded) {
        cp1255
    } else {
        expanded
    };
    let quoted = normalize_hebrew_quotes(&recovered);
    let mut res = detect_hebrew_order(&quoted, ctx);
    if res.order == HebrewStorageOrder::NoHebrew && has_visual_trailing_sign_number(&quoted) {
        let fixed = flip_trailing_elevation_sign(&quoted);
        if fixed != quoted {
            res.logical_text = fixed.clone();
            res.visual_display_text = fixed;
            res.visual_order_detected = true;
            res.reasons
                .push("trailing_sign_elevation_number".to_string());
        }
    }
    res
}

fn flip_trailing_elevation_sign(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 4 {
        if let Some(sign) = trimmed.chars().last() {
            if matches!(sign, '+' | '-' | '\u{00B1}') {
                let num = &trimmed[..trimmed.len() - sign.len_utf8()];
                if num.contains('.')
                    && num.chars().all(|c| c.is_ascii_digit() || c == '.')
                    && !num.starts_with('.')
                    && !num.ends_with('.')
                {
                    return s.replacen(trimmed, &format!("{sign}{num}"), 1);
                }
            }
        }
    }
    s.to_string()
}

/// Convenience helper returning normalized logical UTF-8 text for a raw CAD label.
pub fn normalize_hebrew_label(raw: &str) -> String {
    let res = normalize_israeli_cad_text(raw, &HebrewStyleContext::default());
    res.logical_text
}

/// Analyze a CAD string (single line or MTEXT plain paragraph) to detect logical vs visual Hebrew,
/// producing both `logical_text` and `visual_display_text`.
pub fn detect_hebrew_order(text: &str, ctx: &HebrewStyleContext) -> HebrewDetectionResult {
    let has_unicode_hebrew = text.chars().any(is_hebrew_letter);

    // Case 1: Check Israeli keyboard-mapped ASCII SHX font (e.g. `sivan.shx`, `miryl.shx`, `michal.shx`).
    if !has_unicode_hebrew {
        if let Some(kb_result) = try_detect_keyboard_hebrew(text, ctx) {
            return kb_result;
        }
        // Pure LTR / non-Hebrew text
        let visual = if ctx.backward_flag {
            text.chars().rev().collect()
        } else {
            logical_line_to_visual(text, Some(false)).visual_text()
        };
        return HebrewDetectionResult {
            order: if ctx.backward_flag && !text.is_empty() {
                HebrewStorageOrder::BackwardFlagMirrored
            } else {
                HebrewStorageOrder::NoHebrew
            },
            visual_order_detected: false,
            confidence: 1.0,
            reasons: vec!["no_hebrew_characters".to_string()],
            logical_text: text.to_string(),
            visual_display_text: visual,
            base_rtl: false,
        };
    }

    // Case 2: Text contains Unicode Hebrew letters (`U+05D0..U+05EA`).
    // Score morphological, lexical, encoding, and font-style signals for Visual vs Logical order.
    let mut visual_score: f64 = 0.0;
    let mut logical_score: f64 = 0.0;
    let mut reasons = Vec::new();

    if ctx.from_dos862 {
        visual_score += 2.2;
        reasons.push("dos862_codepage_convention".to_string());
    }

    if let Some(font_stem) = is_known_visual_font(ctx) {
        visual_score += 2.5;
        reasons.push(format!("legacy_visual_font:{font_stem}"));
    } else if let Some(font_stem) = is_known_keyboard_font(ctx) {
        // Sometimes drawings converted from keyboard fonts to Unicode retain visual glyph order.
        visual_score += 1.2;
        reasons.push(format!("legacy_hebrew_style:{font_stem}"));
    } else if let Some(font_name) = &ctx.font_name {
        let lower = font_name.to_ascii_lowercase();
        if lower.ends_with(".ttf") || lower.ends_with(".otf") {
            logical_score += 1.0;
            reasons.push(format!("truetype_font_default_logical:{font_name}"));
        }
    }

    // Tokenize contiguous Hebrew words (allowing internal apostrophe/geresh/gershayim for acronyms like ממ"ד / קנ"מ).
    let words = extract_hebrew_words(text);
    for word in &words {
        let letters_only: Vec<char> = word.chars().filter(|&c| is_hebrew_letter(c)).collect();
        if letters_only.len() < 2 {
            continue;
        }
        let is_acronym =
            word.contains('"') || word.contains('״') || word.contains('\'') || word.contains('׳');
        let first = letters_only[0];
        let last = *letters_only.last().unwrap();

        // Morphological Rule 1: Final letters (ך, ם, ן, ף, ץ) NEVER start a logical Hebrew word!
        if !is_acronym && is_hebrew_final_letter(first) {
            visual_score += 3.5;
            reasons.push(format!("final_letter_at_word_start:{word}"));
        }
        // Final letters at the end of a multi-letter word indicate logical order.
        if !is_acronym && is_hebrew_final_letter(last) && !is_hebrew_final_letter(first) {
            logical_score += 2.5;
            reasons.push(format!("final_letter_at_word_end:{word}"));
        }

        // Morphological Rule 2: Non-final dual letters (כ, מ, נ, צ) at the end of an unquoted word
        // indicate a reversed word whose logical start was כ/מ/נ/צ (e.g. חבטמ <- מטבח, תספרמ <- מרפסת).
        if !is_acronym && matches!(last, 'כ' | 'מ' | 'נ' | 'צ') {
            visual_score += 2.6;
            reasons.push(format!("medial_letter_at_word_end:{word}"));
        }
        if !is_acronym
            && matches!(first, 'כ' | 'מ' | 'נ' | 'צ')
            && !matches!(last, 'כ' | 'מ' | 'נ' | 'צ')
        {
            logical_score += 0.8;
        }

        // Lexical Rule 3: Direct vs reversed match against the Israeli architectural CAD lexicon
        // (including common single-letter Hebrew prefixes ה, ב, ל, מ, ו, ש, כ).
        let clean: String = letters_only.iter().collect();
        let reversed: String = letters_only.iter().rev().collect();
        let forward_match = matches_architectural_lexicon(&clean);
        let reverse_match = matches_architectural_lexicon(&reversed);

        if reverse_match && !forward_match {
            visual_score += 3.2;
            reasons.push(format!("reversed_lexicon_word:{clean}->{reversed}"));
        } else if forward_match && !reverse_match {
            logical_score += 2.8;
            reasons.push(format!("logical_lexicon_word:{clean}"));
        }
    }

    // Punctuation/sign Rule 4: Trailing sign on elevation numbers like "3.20+" or "0.00±" in visual storage
    if has_visual_trailing_sign_number(text) {
        visual_score += 1.8;
        reasons.push("trailing_sign_elevation_number".to_string());
    }

    // Decide storage order and compute confidence
    let is_visual = visual_score > logical_score && visual_score >= 1.5;
    let total_evidence = visual_score + logical_score;
    let confidence = if total_evidence <= 0.0 {
        // Single ambiguous letter or acronym with no font hints: default to logical with moderate confidence.
        0.60
    } else {
        let diff = (visual_score - logical_score).abs();
        (0.55 + 0.45 * (1.0 - (-0.45 * diff).exp())).clamp(0.55, 0.995)
    };

    if is_visual {
        // Text is ALREADY stored in left-to-right visual order!
        // Convert to logical order for AI/search/accessibility, and keep visual order for screen drawing
        // (unless backward_flag is also set, which mirrors X).
        let logical = visual_to_logical_hebrew(text);
        let visual_display = if ctx.backward_flag {
            text.chars().rev().collect()
        } else {
            text.to_string()
        };
        HebrewDetectionResult {
            order: HebrewStorageOrder::VisualRtl,
            visual_order_detected: true,
            confidence,
            reasons,
            logical_text: logical,
            visual_display_text: visual_display,
            base_rtl: true,
        }
    } else if ctx.backward_flag {
        reasons.push("dxf_backward_flag_set".to_string());
        let bidi_visual = logical_multiline_to_visual_string(text, None);
        HebrewDetectionResult {
            order: HebrewStorageOrder::BackwardFlagMirrored,
            visual_order_detected: false,
            confidence,
            reasons,
            logical_text: text.to_string(),
            visual_display_text: bidi_visual,
            base_rtl: true,
        }
    } else {
        if reasons.is_empty() {
            reasons.push("default_unicode_logical_order".to_string());
        }
        let base_rtl = first_strong_is_rtl(text);
        let visual_display = logical_multiline_to_visual_string(text, None);
        HebrewDetectionResult {
            order: HebrewStorageOrder::Logical,
            visual_order_detected: false,
            confidence,
            reasons,
            logical_text: text.to_string(),
            visual_display_text: visual_display,
            base_rtl,
        }
    }
}

fn logical_multiline_to_visual_string(text: &str, force_base_rtl: Option<bool>) -> String {
    text.split('\n')
        .map(|line| logical_line_to_visual(line, force_base_rtl).visual_text())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Visual layout of a single logical line produced by the Unicode Bidirectional Algorithm (UAX #9),
/// augmented with CAD signed-number cohesion (`+3.20`, `-1.50`, `±0.00`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BidiLineVisual {
    pub base_rtl: bool,
    pub runs: Vec<VisualRun>,
}

impl BidiLineVisual {
    /// Concatenate all visual runs left-to-right into the final display string.
    pub fn visual_text(&self) -> String {
        let mut s = String::new();
        for run in &self.runs {
            s.push_str(&run.visual_text);
        }
        s
    }

    /// Flattened `(visual_char, source_byte_offset_in_line, is_rtl)` sequence from left to right.
    pub fn visual_chars_with_offsets(&self) -> Vec<(char, usize, bool)> {
        let mut out = Vec::new();
        for run in &self.runs {
            for (ch, &byte_off) in run.visual_text.chars().zip(run.source_byte_offsets.iter()) {
                out.push((ch, byte_off, run.is_rtl));
            }
        }
        out
    }
}

/// Reorder a single logical line into visual left-to-right runs using `unicode-bidi` (UAX #9).
///
/// Architectural CAD enhancement: in RTL Hebrew lines such as `"מפלס (+3.20)"`, `"מפלס -1.50"`,
/// or `"קרקע ±0.00"`, standard UAX #9 treats a leading `+`, `-`, or `±` before European digits
/// in an RTL paragraph as neutral/ES at level 1 unless preceded by LTR, which would flip `(+3.20)`
/// into `(3.20+)`! In architectural drawings, a sign `+`/`-`/`±` immediately preceding a digit
/// MUST stay attached to the left of the number (`+3.20`, `-1.50`, `±0.00`). We preserve exact
/// byte offsets back into `line` while keeping signs attached to their numeric tokens.
pub fn logical_line_to_visual(line: &str, force_base_rtl: Option<bool>) -> BidiLineVisual {
    if line.is_empty() {
        return BidiLineVisual {
            base_rtl: force_base_rtl.unwrap_or(false),
            runs: Vec::new(),
        };
    }

    let default_rtl = force_base_rtl.unwrap_or_else(|| first_strong_is_rtl(line));
    let base_level = if default_rtl {
        Some(Level::rtl())
    } else {
        Some(Level::ltr())
    };

    // Build a Bidi-friendly mirror string of identical character length where a leading `+`, `-`, `±`
    // immediately before an ASCII digit (and not preceded by another digit, e.g. not `5-3` which already
    // sits between two ENs at level 2) is classified with LTR/EN affinity so `+3.20` stays `+3.20`!
    let orig_chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut proxy = String::with_capacity(line.len());
    let mut proxy_to_orig_idx: Vec<usize> = Vec::with_capacity(orig_chars.len());

    for idx in 0..orig_chars.len() {
        let (_, ch) = orig_chars[idx];
        let next_is_digit = idx + 1 < orig_chars.len() && orig_chars[idx + 1].1.is_ascii_digit();
        let prev_is_ascii_alnum = idx > 0 && orig_chars[idx - 1].1.is_ascii_alphanumeric();
        if matches!(
            ch,
            '+' | '-' | '\u{2212}' | '\u{00B1}' | '\u{2300}' | '\u{2205}' | '\u{00D8}'
        ) && next_is_digit
            && !prev_is_ascii_alnum
        {
            // Represent sign as ASCII digit '0' in the UAX #9 level resolver so it receives
            // the exact same EN numeric level (level 2 inside RTL) as the digits that follow it!
            // Note: paired brackets `(` and `)` surrounding `03.20` still behave identically under N0!
            proxy.push('0');
        } else {
            proxy.push(ch);
        }
        proxy_to_orig_idx.push(idx);
    }

    let bidi = BidiInfo::new(&proxy, base_level);
    let para = &bidi.paragraphs[0];
    let line_range = para.range.clone();
    let (levels, runs) = bidi.visual_runs(para, line_range);

    // Map proxy byte offsets to proxy char indices for O(1) lookup
    let mut proxy_byte_to_char_idx = vec![0usize; proxy.len() + 1];
    for (c_idx, (b_off, _)) in proxy.char_indices().enumerate() {
        proxy_byte_to_char_idx[b_off] = c_idx;
    }
    proxy_byte_to_char_idx[proxy.len()] = orig_chars.len();

    let mut visual_runs = Vec::with_capacity(runs.len());
    for run_range in runs {
        let level = levels[run_range.start];
        let is_rtl = level.is_rtl();
        let start_c = proxy_byte_to_char_idx[run_range.start];
        let end_c = proxy_byte_to_char_idx[run_range.end];

        let mut run_text = String::new();
        let mut offsets = Vec::with_capacity(end_c - start_c);

        if is_rtl {
            for c_idx in (start_c..end_c).rev() {
                let orig_i = proxy_to_orig_idx[c_idx];
                let (orig_byte, orig_ch) = orig_chars[orig_i];
                run_text.push(mirror_bracket(orig_ch));
                offsets.push(orig_byte);
            }
        } else {
            for &orig_i in &proxy_to_orig_idx[start_c..end_c] {
                let (orig_byte, orig_ch) = orig_chars[orig_i];
                run_text.push(orig_ch);
                offsets.push(orig_byte);
            }
        }

        visual_runs.push(VisualRun {
            visual_text: run_text,
            source_byte_offsets: offsets,
            level: level.number(),
            is_rtl,
        });
    }

    BidiLineVisual {
        base_rtl: para.level.is_rtl(),
        runs: visual_runs,
    }
}

/// Convert a visual-order left-to-right Hebrew CAD line back into canonical logical reading order,
/// keeping embedded numbers, ratios (`1:50`), dimensions (`120/210`), signed elevations (`+3.20`),
/// and English abbreviations in left-to-right order while turning mirrored brackets.
pub fn visual_to_logical_hebrew(visual: &str) -> String {
    #[derive(Debug)]
    enum VisToken {
        LtrRun(String),
        SingleChar(char),
    }

    let chars: Vec<char> = visual.chars().collect();
    let mut tokens: Vec<VisToken> = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        // Start of an LTR number / diameter / dimension / Latin run?
        let starts_signed_num = matches!(
            ch,
            '+' | '-' | '\u{2212}' | '\u{00B1}' | '\u{2300}' | '\u{2205}' | '\u{00D8}'
        ) && i + 1 < chars.len()
            && chars[i + 1].is_ascii_digit();
        if ch.is_ascii_alphanumeric() || starts_signed_num {
            let start = i;
            i += 1;
            while i < chars.len() {
                let c = chars[i];
                let keep_going = c.is_ascii_alphanumeric()
                    || (matches!(
                        c,
                        '.' | ','
                            | ':'
                            | '/'
                            | '+'
                            | '-'
                            | '\u{2212}'
                            | '\u{00B1}'
                            | '%'
                            | '°'
                            | '×'
                            | '*'
                    ) && i + 1 < chars.len()
                        && (chars[i + 1].is_ascii_alphanumeric()
                            || matches!(chars[i + 1], '%' | '°')))
                    || matches!(c, '%' | '°')
                    || (matches!(c, '+' | '-' | '\u{2212}' | '\u{00B1}') && start == i - 1);
                if keep_going {
                    i += 1;
                } else {
                    break;
                }
            }
            // Check for trailing sign like `3.20+` in visual order (which logically means `+3.20`!)
            let mut run: String = chars[start..i].iter().collect();
            if i < chars.len()
                && matches!(chars[i], '+' | '-' | '\u{2212}' | '\u{00B1}')
                && run.chars().all(|c| c.is_ascii_digit() || c == '.')
            {
                let sign = chars[i];
                i += 1;
                run = format!("{sign}{run}");
            }
            tokens.push(VisToken::LtrRun(run));
        } else {
            tokens.push(VisToken::SingleChar(ch));
            i += 1;
        }
    }

    let mut out = String::with_capacity(visual.len());
    for tok in tokens.into_iter().rev() {
        match tok {
            VisToken::LtrRun(s) => out.push_str(&s),
            VisToken::SingleChar(c) => out.push(mirror_bracket(c)),
        }
    }
    out
}

fn first_strong_is_rtl(s: &str) -> bool {
    for ch in s.chars() {
        if is_hebrew_letter(ch) || ('\u{0590}'..='\u{08FF}').contains(&ch) || ch == '\u{200F}' {
            return true;
        }
        if ch.is_ascii_alphabetic() || ch == '\u{200E}' {
            return false;
        }
    }
    false
}

fn extract_hebrew_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = s.chars().collect();

    for idx in 0..chars.len() {
        let ch = chars[idx];
        let is_internal_quote = matches!(ch, '"' | '״' | '\'' | '׳')
            && !current.is_empty()
            && idx + 1 < chars.len()
            && is_hebrew_letter(chars[idx + 1]);
        if is_hebrew_letter(ch) || is_internal_quote {
            current.push(ch);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn matches_architectural_lexicon(word: &str) -> bool {
    if ARCHITECTURAL_HEBREW_LEXICON.contains(&word) {
        return true;
    }
    // Check with single-letter Hebrew proclitic prefix (ה, ב, ל, מ, ו, ש, כ) stripped
    let mut chars = word.chars();
    if let Some(first) = chars.next() {
        if matches!(first, 'ה' | 'ב' | 'ל' | 'מ' | 'ו' | 'ש' | 'כ') {
            let rest = chars.as_str();
            if rest.chars().count() >= 2 && ARCHITECTURAL_HEBREW_LEXICON.contains(&rest) {
                return true;
            }
        }
    }
    false
}

fn has_visual_trailing_sign_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut has_dot = false;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                if bytes[i] == b'.' {
                    has_dot = true;
                }
                i += 1;
            }
            if has_dot && i - start >= 3 {
                let tail = &s[i..];
                if let Some(next_ch) = tail.chars().next() {
                    if matches!(next_ch, '+' | '-' | '\u{00B1}') {
                        let after = &tail[next_ch.len_utf8()..];
                        if after.is_empty()
                            || after.starts_with(char::is_whitespace)
                            || after.starts_with([')', '(', ']', '['])
                        {
                            return true;
                        }
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    false
}

/// Map an Israeli QWERTY lowercase key to its corresponding Hebrew letter (`sivan.shx`, `miryl.shx`, `michal.shx`).
pub fn map_israeli_keyboard_char(ch: char) -> char {
    match ch {
        'q' => '/',
        'w' => '\'',
        'e' => 'ק',
        'r' => 'ר',
        't' => 'א',
        'y' => 'ט',
        'u' => 'ו',
        'i' => 'ן',
        'o' => 'ם',
        'p' => 'פ',
        'a' => 'ש',
        's' => 'ד',
        'd' => 'ג',
        'f' => 'כ',
        'g' => 'ע',
        'h' => 'י',
        'j' => 'ח',
        'k' => 'ל',
        'l' => 'ך',
        ';' => 'ף',
        'z' => 'ז',
        'x' => 'ס',
        'c' => 'ב',
        'v' => 'ה',
        'b' => 'נ',
        'n' => 'מ',
        'm' => 'צ',
        ',' => 'ת',
        '.' => 'ץ',
        '/' => '.',
        other => other,
    }
}

fn try_detect_keyboard_hebrew(
    text: &str,
    ctx: &HebrewStyleContext,
) -> Option<HebrewDetectionResult> {
    let kb_font = is_known_keyboard_font(ctx);
    let alpha_count = text.chars().filter(|c| c.is_ascii_alphabetic()).count();
    if alpha_count < 2 {
        return None;
    }
    // Keyboard-mapped Hebrew SHX fonts use lowercase keys (plus `;`, `,`, `.`); uppercase English text is excluded.
    let upper_count = text.chars().filter(|c| c.is_ascii_uppercase()).count();
    if upper_count > 0 && kb_font.is_none() {
        return None;
    }
    if upper_count * 10 > alpha_count {
        return None;
    }

    // Check English CAD abbreviations
    let ascii_words: Vec<&str> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_ascii_alphabetic() && !matches!(c, ';' | ',' | '.'))
        })
        .filter(|w| w.len() >= 2)
        .collect();
    if ascii_words.is_empty() {
        return None;
    }
    let english_hits = ascii_words
        .iter()
        .filter(|w| ENGLISH_CAD_ABBREVS.contains(&w.to_ascii_lowercase().as_str()))
        .count();
    if kb_font.is_none() && english_hits > 0 {
        return None;
    }

    // Translate via Israeli keyboard layout (reversing digit sequences like `05:1` -> `1:50` when font draws RTL).
    let translated = translate_israeli_keyboard_string(text);
    let heb_words = extract_hebrew_words(&translated);
    let mut lexicon_hits = 0usize;
    let mut final_inside_violations = 0usize;

    for w in &heb_words {
        let letters: Vec<char> = w.chars().filter(|&c| is_hebrew_letter(c)).collect();
        if letters.len() >= 2 {
            let clean: String = letters.iter().collect();
            if matches_architectural_lexicon(&clean) {
                lexicon_hits += 1;
            }
            if letters[..letters.len() - 1]
                .iter()
                .any(|&c| is_hebrew_final_letter(c))
            {
                final_inside_violations += 1;
            }
        }
    }

    if final_inside_violations > 0 && kb_font.is_none() {
        return None;
    }

    if kb_font.is_some() || lexicon_hits >= 1 {
        let mut reasons = Vec::new();
        let mut conf: f64 = 0.72;
        if let Some(stem) = &kb_font {
            reasons.push(format!("legacy_keyboard_font:{stem}"));
            conf += 0.18;
        }
        if lexicon_hits > 0 {
            reasons.push(format!("keyboard_mapped_lexicon_hits:{lexicon_hits}"));
            conf += 0.08 * (lexicon_hits as f64);
        }
        let line_visual = logical_line_to_visual(&translated, Some(true));
        return Some(HebrewDetectionResult {
            order: HebrewStorageOrder::VisualKeyboardMapped,
            visual_order_detected: true,
            confidence: conf.clamp(0.70, 0.99),
            reasons,
            logical_text: translated,
            visual_display_text: line_visual.visual_text(),
            base_rtl: true,
        });
    }

    None
}

fn translate_israeli_keyboard_string(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() * 2);
    let mut i = 0;

    while i < chars.len() {
        // Number runs in right-to-left keyboard SHX fonts were typed reversed (e.g. `001:1` for `1:100`).
        if chars[i].is_ascii_digit() {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || matches!(chars[i], ':' | '.')) {
                i += 1;
            }
            let rev_num: String = chars[start..i].iter().rev().collect();
            out.push_str(&rev_num);
        } else {
            out.push(map_israeli_keyboard_char(chars[i].to_ascii_lowercase()));
            i += 1;
        }
    }
    out
}
