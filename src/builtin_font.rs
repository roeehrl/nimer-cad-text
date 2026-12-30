//! Clean-Room Apache-2.0 Architectural Vector Stroke Font & Font Substitution Reporter.
//!
//! Zero proprietary `.shx` font files are bundled or shipped. When a drawing references an
//! unavailable external `.shx` or `.ttf` font (such as `simplex.shx`, `txt.shx`, `romans.shx`,
//! `hebtxt.shx`, `sivan.shx`, or `arial.ttf`), `nimer-cad-text` supplies clean-room geometric
//! vector strokes cover-to-cover for ASCII, architectural/math symbols (`∅`, `°`, `±`, `²`,
//! `×`, `÷`, `₪`, `⌒`), and full Hebrew Alef–Tav (`א..ת` including all five final forms and
//! punctuation), scaled to calibrated architectural advance-width profiles so line wrapping
//! and bounding boxes match plotted sheets.
//!
//! Every substitution is recorded in [`FontSubstitutionReport`], which can be attached to file
//! import/export diagnostics.

use crate::shx::BoundingBox2D;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Capital height of the internal clean-room vector grid (`0..=21` above baseline, `-7..=0` descent).
pub const BUILTIN_GRID_CAP_HEIGHT: f64 = 21.0;

/// Calibrated advance-width profile chosen to match the metrics of a requested CAD font.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontWidthProfile {
    /// Single-stroke CAD plotter proportions (`simplex`, `txt`, `romans`, `iso`).
    ShxSimplex,
    /// Israeli Hebrew CAD SHX proportions (`hebtxt`, `sivan`, `miryl`, `michal`, `oreon`, `techno`).
    ShxHebrew,
    /// Proportional architectural sans-serif (`Heebo`, `Arial`, `Helvetica`), calibrated to `CAPITAL = 0.711`.
    ArchitecturalSans,
}

impl FontWidthProfile {
    /// Select the closest width profile for a requested CAD font name.
    pub fn for_font_name(font_name: &str) -> Self {
        let lower = font_name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(font_name)
            .to_ascii_lowercase();
        if lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc") {
            return FontWidthProfile::ArchitecturalSans;
        }
        let stem = lower.strip_suffix(".shx").unwrap_or(&lower);
        if matches!(
            stem,
            "hebtxt"
                | "heb"
                | "hebrew"
                | "sivan"
                | "miryl"
                | "mirym"
                | "moran"
                | "michal"
                | "oreon"
                | "orion"
                | "techno"
                | "techheb"
        ) || stem.contains("heb")
        {
            return FontWidthProfile::ShxHebrew;
        }
        if matches!(
            stem,
            "arial" | "heebo" | "helvetica" | "calibri" | "david" | "narkisim"
        ) {
            return FontWidthProfile::ArchitecturalSans;
        }
        FontWidthProfile::ShxSimplex
    }

    pub fn replacement_name(self) -> &'static str {
        match self {
            FontWidthProfile::ShxSimplex => "nimer-stroke-simplex",
            FontWidthProfile::ShxHebrew => "nimer-stroke-hebrew",
            FontWidthProfile::ArchitecturalSans => "nimer-stroke-sans",
        }
    }
}

/// One recorded font substitution entry (compatible with `FileReport.font_substitutions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontSubstitutionEntry {
    pub requested_font: String,
    pub replacement_font: String,
    pub matched_profile: FontWidthProfile,
    pub usage_count: usize,
    pub message_he: String,
    pub message_en: String,
}

/// Aggregated report of all font substitutions performed during layout or dimension generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontSubstitutionReport {
    entries: BTreeMap<String, FontSubstitutionEntry>,
}

impl FontSubstitutionReport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `requested_font` was substituted by the built-in metric-matched stroke font.
    pub fn record_substitution(&mut self, requested_font: &str, profile: FontWidthProfile) {
        let key = requested_font.trim().to_string();
        let key_lookup = if key.is_empty() {
            "txt.shx".to_string()
        } else {
            key
        };
        if let Some(existing) = self.entries.get_mut(&key_lookup) {
            existing.usage_count += 1;
            return;
        }
        let rep = profile.replacement_name().to_string();
        let message_he = format!(
            "הגופן '{}' אינו זמין; נעשה שימוש בגופן קווים תואם־רוחב ('{}')",
            key_lookup, rep
        );
        let message_en = format!(
            "Font '{}' not provided; substituted with metric-matched clean-room stroke font '{}'",
            key_lookup, rep
        );
        self.entries.insert(
            key_lookup.clone(),
            FontSubstitutionEntry {
                requested_font: key_lookup,
                replacement_font: rep,
                matched_profile: profile,
                usage_count: 1,
                message_he,
                message_en,
            },
        );
    }

    pub fn entries(&self) -> Vec<FontSubstitutionEntry> {
        self.entries.values().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Clean-room rendered stroke glyph scaled to a requested `cap_height`, `width_factor`, and `oblique_rad`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuiltinGlyphStrokes {
    pub ch: char,
    /// Open or closed 2D polylines in local character coordinates (baseline at `y = 0`, origin at `x = 0`).
    pub polylines: Vec<Vec<[f64; 2]>>,
    /// Calibrated horizontal advance in drawing units (already multiplied by `cap_height * width_factor`).
    pub advance_x: f64,
    pub bounds: BoundingBox2D,
}

/// Calibrated advance width of `ch` in multiples of `cap_height` (before `width_factor`).
pub fn calibrated_char_advance_ratio(ch: char, profile: FontWidthProfile) -> f64 {
    match profile {
        FontWidthProfile::ShxSimplex | FontWidthProfile::ShxHebrew => shx_advance_ratio(ch),
        FontWidthProfile::ArchitecturalSans => sans_advance_ratio(ch),
    }
}

fn shx_advance_ratio(ch: char) -> f64 {
    let units: f64 = match ch {
        'i' | 'l' | 'I' => 8.0,
        '.' | ',' | ':' | ';' | '\'' | '!' | '`' | '|' | '״' | '׳' => 10.0,
        'f' | 't' | 'ו' | 'ן' | 'י' | '־' => 12.0,
        'r' | 'ז' => 13.0,
        '(' | ')' | '[' | ']' | '{' | '}' | 'ג' | 'נ' => 14.0,
        ' ' | '\u{00A0}' | 'v' | '"' | 'j' | 'J' => 16.0,
        'k' | 'x' | 's' | 'T' | 'L' | '²' | '³' => 17.0,
        'A' | 'V' | 'c' | 'e' | 'z' | 'y' | 'F' | 'X' | '°' => 18.0,
        'a' | 'b' | 'd' | 'g' | 'h' | 'n' | 'o' | 'p' | 'q' | 'E' | 'u' | 'ד' | 'ך' | 'ר' | 'כ'
        | 'ל' | 'ץ' | 'צ' => 19.0,
        '0'..='9'
        | 'Y'
        | 'Z'
        | 'S'
        | '$'
        | 'א'
        | 'ב'
        | 'ה'
        | 'ח'
        | 'ט'
        | 'ם'
        | 'מ'
        | 'ס'
        | 'ע'
        | 'ף'
        | 'פ'
        | 'ק'
        | 'ת' => 20.0,
        'B' | 'C' | 'D' | 'G' | 'K' | 'P' | 'R' | '*' | '?' | '#' | '&' => 21.0,
        'H' | 'N' | 'O' | 'Q' | 'U' | 'w' | 'M' | '/' | '\\' | '_' | '∅' | '⌀' | 'Ø' | '⌒' => {
            22.0
        }
        'W' | 'ש' | '%' | '@' | '₪' | '–' => 24.0,
        '+' | '-' | '\u{2212}' | '=' | '<' | '>' | '±' | '×' | '÷' | '~' | '^' => 24.0,
        'm' | '—' => 28.0,
        'φ' => 20.0,
        _ => 20.0,
    };
    units / BUILTIN_GRID_CAP_HEIGHT
}

fn sans_advance_ratio(ch: char) -> f64 {
    const CAPITAL: f64 = 0.711;
    let ems: f64 = match ch {
        '׳' => 0.16,
        '\'' | '`' => 0.18,
        ',' => 0.20,
        ';' => 0.22,
        'i' | 'j' | 'l' | ' ' | '\u{00A0}' | ':' | '|' => 0.24,
        '.' | '[' | ']' | '!' => 0.26,
        'ן' | 'I' | '-' | '־' => 0.28,
        'ו' | 'י' => 0.30,
        't' | '"' | '״' => 0.32,
        'f' | 'r' | '(' | ')' | '{' | '}' => 0.34,
        'ז' | 'נ' | '²' | '³' => 0.36,
        'ג' | '°' => 0.38,
        '/' | '\\' => 0.42,
        '*' => 0.44,
        '_' => 0.46,
        'v' | 'y' | '?' => 0.48,
        'ך' | 'ר' | 'k' | 'x' | 'z' => 0.50,
        'ב' | 'ד' | 'ל' | 'c' | 's' => 0.52,
        'כ' | 'ץ' | 'צ' | 'L' | 'a' | 'e' | '+' | '=' | '±' | '<' | '>' | '×' | '÷' => 0.54,
        '0'..='9' | 'E' | 'F' | 'J' | 'b' | 'd' | 'g' | 'h' | 'n' | 'p' | 'q' | 'u' => 0.56,
        'ה' | 'ע' | 'o' | 'φ' => 0.58,
        'ח' | 'ף' | 'S' | 'T' | 'Y' | 'Z' => 0.60,
        'ט' | 'פ' | 'ק' | 'ת' | 'B' | 'K' | 'R' | 'X' | '#' | '&' | '₪' => 0.62,
        'א' | 'ם' | 'מ' | 'ס' | 'P' | 'U' | 'V' | '–' => 0.64,
        'A' | 'C' | 'D' | '∅' | '⌀' | 'Ø' | '⌒' => 0.66,
        'G' | 'O' | 'Q' => 0.68,
        'H' | 'N' => 0.72,
        '%' => 0.74,
        'w' => 0.76,
        'ש' | '@' => 0.80,
        'M' | 'W' | 'm' | '—' => 0.88,
        _ => 0.56,
    };
    ems / CAPITAL
}

/// Compact static `.rodata` stroke primitive in half-grid coordinates (`coord = val as f64 * 0.5`).
#[derive(Clone, Copy)]
enum StaticStroke {
    /// Connected polyline of `(2*x, 2*y)` integer coordinates.
    Poly(&'static [[i8; 2]]),
    /// Elliptical arc `(2*cx, 2*cy, 2*rx, 2*ry, start_deg, end_deg, steps)`.
    Oval(i8, i8, i8, i8, i16, i16, u8),
}

/// Generate clean-room vector strokes for `ch` at `cap_height`, `width_factor`, and `oblique_rad`.
pub fn render_builtin_glyph(
    ch: char,
    profile: FontWidthProfile,
    cap_height: f64,
    width_factor: f64,
    oblique_rad: f64,
) -> BuiltinGlyphStrokes {
    let adv_ratio = calibrated_char_advance_ratio(ch, profile);
    let advance_x = adv_ratio * cap_height * width_factor;

    let defs = static_glyph_defs(ch);
    if defs.is_empty() {
        return BuiltinGlyphStrokes {
            ch,
            polylines: Vec::new(),
            advance_x,
            bounds: BoundingBox2D {
                min: [0.0, 0.0],
                max: [advance_x, 0.0],
            },
        };
    }

    let mut raw_strokes: Vec<Vec<[f64; 2]>> = Vec::with_capacity(defs.len());
    for &def in defs {
        match def {
            StaticStroke::Poly(pts) => {
                raw_strokes.push(
                    pts.iter()
                        .map(|&[x2, y2]| [x2 as f64 * 0.5, y2 as f64 * 0.5])
                        .collect(),
                );
            }
            StaticStroke::Oval(cx2, cy2, rx2, ry2, s_deg, e_deg, steps) => {
                let cx = cx2 as f64 * 0.5;
                let cy = cy2 as f64 * 0.5;
                let rx = rx2 as f64 * 0.5;
                let ry = ry2 as f64 * 0.5;
                let s = (s_deg as f64).to_radians();
                let e = (e_deg as f64).to_radians();
                let n = (steps as usize).max(4);
                raw_strokes.push(
                    (0..=n)
                        .map(|i| {
                            let t = s + (e - s) * (i as f64 / n as f64);
                            [cx + rx * t.cos(), cy + ry * t.sin()]
                        })
                        .collect(),
                );
            }
        }
    }

    let (raw_min_x, raw_max_x) = raw_x_extent(&raw_strokes);
    let raw_span = (raw_max_x - raw_min_x).max(1.0);
    let scale_y = cap_height / BUILTIN_GRID_CAP_HEIGHT;
    let usable_w = (advance_x * 0.76).max(cap_height * 0.06 * width_factor);
    let natural_w = raw_span * scale_y * width_factor;
    let scale_x = if natural_w > usable_w {
        usable_w / raw_span
    } else {
        scale_y * width_factor
    };
    let drawn_w = raw_span * scale_x;
    let pad_x = ((advance_x - drawn_w) * 0.5).max(0.0) - raw_min_x * scale_x;
    let oblique_tan = oblique_rad.tan();

    let mut bounds = BoundingBox2D::empty();
    let polylines: Vec<Vec<[f64; 2]>> = raw_strokes
        .into_iter()
        .map(|poly| {
            poly.into_iter()
                .map(|[gx, gy]| {
                    let y = gy * scale_y;
                    let x = pad_x + gx * scale_x + y * oblique_tan;
                    bounds.include_point([x, y]);
                    [x, y]
                })
                .collect()
        })
        .collect();

    BuiltinGlyphStrokes {
        ch,
        polylines,
        advance_x,
        bounds: bounds.normalized_or_zero(),
    }
}

fn raw_x_extent(strokes: &[Vec<[f64; 2]>]) -> (f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for poly in strokes {
        for &[x, _] in poly {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
        }
    }
    if min_x <= max_x {
        (min_x, max_x)
    } else {
        (0.0, 14.0)
    }
}

/// Static `.rodata` clean-room single-stroke glyph table (`2*x, 2*y` on a `cap_height = 21` grid).
fn static_glyph_defs(ch: char) -> &'static [StaticStroke] {
    use StaticStroke::{Oval, Poly};
    match ch {
        ' ' | '\t' | '\u{00A0}' => &[],

        // Digits 0..9
        '0' => &[Oval(14, 21, 13, 21, 0, 360, 16)],
        '1' => &[
            Poly(&[[6, 32], [16, 42], [16, 0]]),
            Poly(&[[6, 0], [26, 0]]),
        ],
        '2' => &[Poly(&[
            [2, 32],
            [6, 40],
            [14, 42],
            [22, 40],
            [26, 32],
            [24, 24],
            [2, 0],
            [28, 0],
        ])],
        '3' => &[Poly(&[
            [4, 42],
            [26, 42],
            [14, 24],
            [22, 24],
            [27, 18],
            [27, 8],
            [22, 1],
            [13, 0],
            [4, 3],
        ])],
        '4' => &[Poly(&[[20, 0], [20, 42], [1, 14], [29, 14]])],
        '5' => &[Poly(&[
            [26, 42],
            [4, 42],
            [3, 24],
            [15, 27],
            [25, 22],
            [27, 12],
            [23, 3],
            [14, 0],
            [4, 3],
        ])],
        '6' => &[
            Poly(&[[24, 38], [16, 42], [7, 38], [2, 24], [2, 10]]),
            Oval(14, 12, 12, 12, 0, 360, 14),
        ],
        '7' => &[Poly(&[[2, 42], [28, 42], [10, 0]])],
        '8' => &[
            Oval(14, 32, 11, 10, 0, 360, 14),
            Oval(14, 11, 13, 11, 0, 360, 14),
        ],
        '9' => &[
            Oval(14, 30, 12, 12, 0, 360, 14),
            Poly(&[[26, 30], [26, 16], [21, 4], [12, 0], [4, 3]]),
        ],

        // Uppercase A..Z
        'A' => &[
            Poly(&[[0, 0], [15, 42], [30, 0]]),
            Poly(&[[6, 14], [24, 14]]),
        ],
        'B' => &[
            Poly(&[
                [2, 0],
                [2, 42],
                [19, 42],
                [26, 37],
                [26, 27],
                [19, 22],
                [2, 22],
            ]),
            Poly(&[[19, 22], [27, 17], [27, 5], [19, 0], [2, 0]]),
        ],
        'C' => &[Oval(16, 21, 14, 21, 40, 320, 14)],
        'D' => &[Poly(&[
            [2, 0],
            [2, 42],
            [16, 42],
            [25, 36],
            [29, 26],
            [29, 16],
            [25, 6],
            [16, 0],
            [2, 0],
        ])],
        'E' => &[
            Poly(&[[26, 42], [2, 42], [2, 0], [26, 0]]),
            Poly(&[[2, 22], [20, 22]]),
        ],
        'F' => &[
            Poly(&[[26, 42], [2, 42], [2, 0]]),
            Poly(&[[2, 22], [20, 22]]),
        ],
        'G' => &[
            Oval(16, 21, 14, 21, 45, 330, 14),
            Poly(&[[30, 10], [30, 20], [18, 20]]),
        ],
        'H' => &[
            Poly(&[[2, 42], [2, 0]]),
            Poly(&[[30, 42], [30, 0]]),
            Poly(&[[2, 22], [30, 22]]),
        ],
        'I' => &[
            Poly(&[[6, 42], [6, 0]]),
            Poly(&[[2, 42], [10, 42]]),
            Poly(&[[2, 0], [10, 0]]),
        ],
        'J' => &[Poly(&[
            [22, 42],
            [22, 10],
            [18, 2],
            [11, 0],
            [4, 3],
            [2, 10],
        ])],
        'K' => &[
            Poly(&[[2, 42], [2, 0]]),
            Poly(&[[28, 42], [2, 18]]),
            Poly(&[[11, 26], [29, 0]]),
        ],
        'L' => &[Poly(&[[2, 42], [2, 0], [26, 0]])],
        'M' => &[Poly(&[[2, 0], [2, 42], [18, 4], [34, 42], [34, 0]])],
        'N' => &[Poly(&[[2, 0], [2, 42], [30, 0], [30, 42]])],
        'O' => &[Oval(16, 21, 14, 21, 0, 360, 16)],
        'P' => &[Poly(&[
            [2, 0],
            [2, 42],
            [20, 42],
            [27, 37],
            [27, 26],
            [20, 21],
            [2, 21],
        ])],
        'Q' => &[
            Oval(16, 21, 14, 21, 0, 360, 16),
            Poly(&[[20, 10], [32, -2]]),
        ],
        'R' => &[
            Poly(&[
                [2, 0],
                [2, 42],
                [20, 42],
                [27, 37],
                [27, 26],
                [20, 21],
                [2, 21],
            ]),
            Poly(&[[17, 21], [29, 0]]),
        ],
        'S' => &[Poly(&[
            [26, 36],
            [20, 42],
            [9, 42],
            [3, 36],
            [3, 29],
            [9, 24],
            [21, 19],
            [27, 13],
            [27, 6],
            [20, 0],
            [8, 0],
            [2, 6],
        ])],
        'T' => &[Poly(&[[1, 42], [29, 42]]), Poly(&[[15, 42], [15, 0]])],
        'U' => &[Poly(&[
            [2, 42],
            [2, 12],
            [6, 3],
            [16, 0],
            [26, 3],
            [30, 12],
            [30, 42],
        ])],
        'V' => &[Poly(&[[1, 42], [15, 0], [29, 42]])],
        'W' => &[Poly(&[[1, 42], [10, 0], [19, 36], [28, 0], [37, 42]])],
        'X' => &[Poly(&[[2, 42], [28, 0]]), Poly(&[[28, 42], [2, 0]])],
        'Y' => &[
            Poly(&[[1, 42], [15, 22], [29, 42]]),
            Poly(&[[15, 22], [15, 0]]),
        ],
        'Z' => &[Poly(&[[2, 42], [28, 42], [2, 0], [28, 0]])],

        // Lowercase a..z
        'a' => &[Oval(12, 14, 10, 14, 0, 360, 12), Poly(&[[23, 28], [23, 0]])],
        'b' => &[Poly(&[[2, 42], [2, 0]]), Oval(13, 14, 11, 14, 0, 360, 12)],
        'c' => &[Oval(13, 14, 11, 14, 42, 318, 12)],
        'd' => &[Oval(12, 14, 10, 14, 0, 360, 12), Poly(&[[23, 42], [23, 0]])],
        'e' => &[Poly(&[[2, 15], [24, 15]]), Oval(13, 14, 11, 14, 0, 315, 12)],
        'f' => &[
            Poly(&[[16, 40], [12, 42], [8, 39], [8, 0]]),
            Poly(&[[2, 28], [16, 28]]),
        ],
        'g' => &[
            Oval(12, 14, 10, 14, 0, 360, 12),
            Poly(&[[23, 28], [23, -7], [18, -13], [9, -14], [4, -11]]),
        ],
        'h' => &[
            Poly(&[[2, 42], [2, 0]]),
            Poly(&[[2, 21], [9, 28], [18, 28], [23, 22], [23, 0]]),
        ],
        'i' => &[Poly(&[[5, 28], [5, 0]]), Poly(&[[5, 38], [5, 41]])],
        'j' => &[
            Poly(&[[11, 28], [11, -8], [7, -14], [2, -14]]),
            Poly(&[[11, 38], [11, 41]]),
        ],
        'k' => &[
            Poly(&[[2, 42], [2, 0]]),
            Poly(&[[22, 28], [2, 11]]),
            Poly(&[[9, 17], [23, 0]]),
        ],
        'l' => &[Poly(&[[5, 42], [5, 0]])],
        'm' => &[
            Poly(&[[2, 28], [2, 0]]),
            Poly(&[[2, 22], [8, 28], [15, 28], [19, 22], [19, 0]]),
            Poly(&[[19, 22], [25, 28], [32, 28], [36, 22], [36, 0]]),
        ],
        'n' => &[
            Poly(&[[2, 28], [2, 0]]),
            Poly(&[[2, 21], [9, 28], [18, 28], [23, 22], [23, 0]]),
        ],
        'o' => &[Oval(13, 14, 11, 14, 0, 360, 12)],
        'p' => &[Poly(&[[2, 28], [2, -14]]), Oval(13, 14, 11, 14, 0, 360, 12)],
        'q' => &[
            Oval(12, 14, 10, 14, 0, 360, 12),
            Poly(&[[23, 28], [23, -14]]),
        ],
        'r' => &[
            Poly(&[[2, 28], [2, 0]]),
            Poly(&[[2, 19], [8, 27], [15, 28]]),
        ],
        's' => &[Poly(&[
            [21, 24],
            [16, 28],
            [7, 28],
            [2, 24],
            [6, 17],
            [18, 12],
            [22, 6],
            [17, 0],
            [7, 0],
            [2, 4],
        ])],
        't' => &[
            Poly(&[[9, 38], [9, 5], [13, 0], [18, 1]]),
            Poly(&[[3, 28], [17, 28]]),
        ],
        'u' => &[
            Poly(&[[2, 28], [2, 7], [7, 0], [16, 0], [23, 7]]),
            Poly(&[[23, 28], [23, 0]]),
        ],
        'v' => &[Poly(&[[1, 28], [12, 0], [23, 28]])],
        'w' => &[Poly(&[[1, 28], [8, 0], [15, 23], [22, 0], [29, 28]])],
        'x' => &[Poly(&[[2, 28], [22, 0]]), Poly(&[[22, 28], [2, 0]])],
        'y' => &[
            Poly(&[[2, 28], [12, 0]]),
            Poly(&[[23, 28], [12, 0], [7, -13], [2, -14]]),
        ],
        'z' => &[Poly(&[[2, 28], [22, 28], [2, 0], [22, 0]])],

        // Full Hebrew Alphabet Alef (U+05D0) .. Tav (U+05EA) + Geresh / Gershayim / Maqaf
        'א' => &[
            Poly(&[[2, 40], [26, 0]]),
            Poly(&[[26, 40], [24, 28], [15, 21]]),
            Poly(&[[11, 24], [3, 11], [3, 0]]),
        ],
        'ב' => &[
            Poly(&[[4, 40], [22, 40], [23, 34], [23, 0]]),
            Poly(&[[2, 0], [27, 0]]),
        ],
        'ג' => &[
            Poly(&[[4, 40], [17, 40], [19, 32], [19, 0]]),
            Poly(&[[19, 15], [4, 0]]),
        ],
        'ד' => &[Poly(&[[2, 40], [26, 40]]), Poly(&[[21, 40], [21, 0]])],
        'ה' => &[
            Poly(&[[3, 40], [25, 40], [25, 0]]),
            Poly(&[[5, 27], [5, 0]]),
        ],
        'ו' => &[Poly(&[[6, 40], [11, 40], [11, 0]])],
        'ז' => &[Poly(&[[3, 40], [19, 40]]), Poly(&[[12, 40], [10, 0]])],
        'ח' => &[Poly(&[[3, 0], [3, 40], [25, 40], [25, 0]])],
        'ט' => &[Poly(&[
            [9, 40],
            [3, 34],
            [3, 7],
            [9, 0],
            [21, 0],
            [26, 8],
            [26, 35],
            [20, 40],
            [17, 31],
        ])],
        'י' => &[Poly(&[[5, 40], [11, 40], [11, 22]])],
        'ך' => &[Poly(&[[4, 40], [21, 40], [21, -12]])],
        'כ' => &[Poly(&[
            [5, 40],
            [20, 40],
            [25, 33],
            [25, 7],
            [20, 0],
            [4, 0],
        ])],
        'ל' => &[Poly(&[[4, 52], [4, 40], [24, 40], [24, 24], [11, 0]])],
        'ם' => &[Poly(&[[3, 0], [3, 40], [25, 40], [25, 0], [3, 0]])],
        'מ' => &[
            Poly(&[
                [3, 0],
                [3, 28],
                [11, 40],
                [24, 40],
                [26, 30],
                [26, 0],
                [13, 0],
            ]),
            Poly(&[[3, 40], [11, 33]]),
        ],
        'ן' => &[Poly(&[[5, 40], [11, 40], [11, -12]])],
        'נ' => &[Poly(&[[6, 40], [17, 40], [17, 0], [3, 0]])],
        'ס' => &[Oval(14, 20, 12, 20, 0, 360, 16)],
        'ע' => &[
            Poly(&[[25, 40], [22, 14], [14, 4], [2, 0]]),
            Poly(&[[5, 40], [10, 16], [17, 7]]),
        ],
        'ף' => &[
            Poly(&[[8, 24], [5, 30], [7, 40], [23, 40], [23, -12]]),
            Poly(&[[8, 24], [15, 24]]),
        ],
        'פ' => &[Poly(&[
            [4, 0],
            [23, 0],
            [26, 8],
            [26, 33],
            [21, 40],
            [6, 40],
            [3, 30],
            [8, 23],
            [16, 23],
        ])],
        'ץ' => &[
            Poly(&[[3, 40], [14, 21]]),
            Poly(&[[24, 40], [14, 21], [14, -12]]),
        ],
        'צ' => &[
            Poly(&[[4, 40], [17, 18]]),
            Poly(&[[25, 40], [17, 18], [24, 0], [3, 0]]),
        ],
        'ק' => &[
            Poly(&[[3, 40], [25, 40], [25, 16], [15, 6]]),
            Poly(&[[6, 28], [6, -12]]),
        ],
        'ר' => &[Poly(&[[3, 40], [23, 40], [24, 34], [24, 0]])],
        'ש' => &[
            Poly(&[[3, 40], [5, 0], [27, 0], [29, 40]]),
            Poly(&[[16, 40], [16, 0]]),
        ],
        'ת' => &[
            Poly(&[[6, 40], [25, 40], [25, 0]]),
            Poly(&[[8, 40], [8, 6], [2, 0]]),
        ],
        '׳' => &[Poly(&[[7, 44], [4, 33]])],
        '״' => &[Poly(&[[5, 44], [2, 33]]), Poly(&[[13, 44], [10, 33]])],
        '־' => &[Poly(&[[2, 30], [14, 30]])],

        // Punctuation & Architectural / Math Symbols
        '.' => &[Oval(5, 3, 2, 2, 0, 360, 8)],
        ',' => &[Poly(&[[6, 5], [6, 1], [3, -7]])],
        ':' => &[Oval(5, 25, 2, 2, 0, 360, 8), Oval(5, 4, 2, 2, 0, 360, 8)],
        ';' => &[
            Oval(5, 25, 2, 2, 0, 360, 8),
            Poly(&[[6, 5], [6, 1], [3, -7]]),
        ],
        '!' => &[Poly(&[[5, 42], [5, 12]]), Oval(5, 3, 2, 2, 0, 360, 8)],
        '?' => &[
            Poly(&[
                [3, 34],
                [8, 41],
                [18, 41],
                [23, 35],
                [23, 28],
                [13, 19],
                [13, 12],
            ]),
            Oval(13, 3, 2, 2, 0, 360, 8),
        ],
        '\'' | '`' => &[Poly(&[[5, 42], [5, 30]])],
        '"' => &[Poly(&[[4, 42], [4, 30]]), Poly(&[[12, 42], [12, 30]])],
        '-' | '\u{2212}' => &[Poly(&[[2, 20], [26, 20]])],
        '–' => &[Poly(&[[2, 20], [30, 20]])],
        '—' => &[Poly(&[[0, 20], [38, 20]])],
        'φ' => &[
            Oval(14, 18, 11, 11, 0, 360, 14),
            Poly(&[[14, 34], [14, -8]]),
        ],
        '+' => &[Poly(&[[2, 21], [28, 21]]), Poly(&[[15, 8], [15, 34]])],
        '=' => &[Poly(&[[2, 27], [28, 27]]), Poly(&[[2, 15], [28, 15]])],
        '±' => &[
            Poly(&[[2, 27], [28, 27]]),
            Poly(&[[15, 15], [15, 39]]),
            Poly(&[[2, 6], [28, 6]]),
        ],
        '*' => &[
            Poly(&[[14, 34], [14, 14]]),
            Poly(&[[5, 29], [23, 19]]),
            Poly(&[[23, 29], [5, 19]]),
        ],
        '×' => &[Poly(&[[4, 32], [24, 10]]), Poly(&[[24, 32], [4, 10]])],
        '÷' => &[
            Poly(&[[2, 21], [28, 21]]),
            Oval(15, 32, 3, 3, 0, 360, 8),
            Oval(15, 10, 3, 3, 0, 360, 8),
        ],
        '/' => &[Poly(&[[2, -4], [28, 44]])],
        '\\' => &[Poly(&[[2, 44], [28, -4]])],
        '|' => &[Poly(&[[5, 46], [5, -8]])],
        '_' => &[Poly(&[[0, -4], [28, -4]])],
        '(' => &[Poly(&[[15, 46], [7, 34], [4, 20], [7, 6], [15, -6]])],
        ')' => &[Poly(&[[4, 46], [12, 34], [15, 20], [12, 6], [4, -6]])],
        '[' => &[Poly(&[[14, 46], [4, 46], [4, -6], [14, -6]])],
        ']' => &[Poly(&[[4, 46], [14, 46], [14, -6], [4, -6]])],
        '{' => &[Poly(&[
            [15, 46],
            [9, 43],
            [9, 25],
            [3, 20],
            [9, 15],
            [9, -3],
            [15, -6],
        ])],
        '}' => &[Poly(&[
            [3, 46],
            [9, 43],
            [9, 25],
            [15, 20],
            [9, 15],
            [9, -3],
            [3, -6],
        ])],
        '<' => &[Poly(&[[24, 34], [4, 21], [24, 8]])],
        '>' => &[Poly(&[[4, 34], [24, 21], [4, 8]])],
        '%' => &[
            Oval(8, 35, 6, 6, 0, 360, 10),
            Poly(&[[4, 0], [32, 42]]),
            Oval(28, 7, 6, 6, 0, 360, 10),
        ],
        '°' => &[Oval(9, 35, 6, 6, 0, 360, 12)],
        '∅' | '⌀' | 'Ø' => &[Oval(16, 21, 14, 14, 0, 360, 16), Poly(&[[2, 2], [30, 40]])],
        '⌒' => &[Oval(16, 12, 15, 15, 25, 155, 12)],
        '²' => &[Poly(&[
            [2, 38],
            [7, 42],
            [14, 40],
            [14, 34],
            [2, 24],
            [15, 24],
        ])],
        '³' => &[Poly(&[
            [3, 42],
            [14, 42],
            [9, 34],
            [14, 31],
            [14, 26],
            [9, 23],
            [3, 25],
        ])],
        '₪' => &[
            Poly(&[[3, 0], [3, 38], [17, 38], [17, 10]]),
            Poly(&[[11, 28], [11, 0], [26, 0], [26, 38]]),
        ],
        '#' => &[
            Poly(&[[9, 42], [5, 0]]),
            Poly(&[[23, 42], [19, 0]]),
            Poly(&[[2, 28], [27, 28]]),
            Poly(&[[1, 14], [26, 14]]),
        ],
        '$' => &[
            Poly(&[
                [24, 35],
                [18, 40],
                [8, 40],
                [3, 35],
                [3, 28],
                [25, 16],
                [25, 7],
                [19, 2],
                [8, 2],
                [2, 7],
            ]),
            Poly(&[[14, 46], [14, -4]]),
        ],
        '&' => &[Poly(&[
            [27, 14],
            [14, 0],
            [5, 1],
            [2, 9],
            [5, 17],
            [20, 29],
            [21, 37],
            [16, 42],
            [9, 41],
            [6, 35],
            [8, 26],
            [27, 0],
        ])],
        '@' => &[
            Oval(17, 20, 6, 8, 0, 360, 12),
            Poly(&[[23, 27], [23, 13], [28, 13], [31, 21]]),
            Oval(17, 21, 14, 19, 15, 315, 16),
        ],
        '^' => &[Poly(&[[4, 28], [14, 42], [24, 28]])],
        '~' => &[Poly(&[[2, 20], [9, 27], [19, 15], [26, 22]])],

        _ => &[
            Poly(&[[3, 2], [25, 2], [25, 38], [3, 38], [3, 2]]),
            Poly(&[[8, 10], [20, 30]]),
        ],
    }
}
