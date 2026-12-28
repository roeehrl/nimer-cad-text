//! Dimension, Leader, Multileader & Architectural Table 2D Vector Picture Generator.
//!
//! Generates exact 2D geometric primitives (extension lines, dimension lines/arcs, architectural
//! ticks, filled/open arrowheads, dots, center marks, tolerance stacks, leaders, multileaders,
//! and schedule grid tables) from [`DimensionStyle`].
//!
//! **Explicit Override Rule (`DESIGN.md` §10)**:
//! When `explicit_text` is provided and differs from the live `<>` placeholder (e.g. a draftsman
//! typed `"120"` on a wall measuring `118.4`, or typed `"בדיקה בשטח"`), the generator:
//! 1. **NEVER** silently recalculates or overwrites the user's typed string — `displayed_text`
//!    preserves their text verbatim.
//! 2. Sets `overridden_text_flagged = true` and records both `measured_value` and
//!    `formatted_measurement` so inspection tools and review checks can flag the discrepancy.

use crate::builtin_font::FontSubstitutionReport;
use crate::mtext::{
    layout_mtext, AttachmentPoint, CadTextColor, FontRegistry, MTextLayoutParams, TextLayoutResult,
};
use crate::shx::BoundingBox2D;
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Arrow / terminator symbol at the ends of dimension lines and leaders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TerminatorKind {
    /// Architectural 45° oblique slash tick (`/`), standard on Israeli & European permit plans.
    #[default]
    ArchitecturalTick,
    /// Closed filled 3:1 arrowhead triangle.
    ClosedFilled,
    /// Open 3:1 stroked arrowhead V.
    OpenArrow,
    /// Filled circular dot.
    Dot,
    /// No terminator mark.
    None,
}

/// Dimension tolerance mode (`DIMTOL` / `DIMLIM`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ToleranceMode {
    #[default]
    None,
    /// Appends `±value` (e.g. `120 ±0.5`).
    Symmetrical { value: f64 },
    /// Appends stacked `\S+upper^-lower;` MTEXT tolerance.
    Deviation { upper: f64, lower: f64 },
    /// Displays stacked upper and lower limit values `(measured + upper)` over `(measured - lower)`.
    Limits { upper: f64, lower: f64 },
}

/// CAD `DIMSTYLE` parameters controlling dimension, leader, and multileader geometry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimensionStyle {
    pub name: String,
    /// Nominal text height (`DIMTXT`).
    pub text_height: f64,
    /// Terminator / arrowhead size (`DIMASZ`).
    pub arrow_size: f64,
    pub terminator: TerminatorKind,
    /// Gap from measured origin point to start of extension line (`DIMEXO`).
    pub ext_line_offset: f64,
    /// Extension of extension line past the dimension line (`DIMEXE`).
    pub ext_line_extend: f64,
    /// Gap between dimension line and text (`DIMGAP`).
    pub text_gap: f64,
    /// `true` = place text above dimension line (architectural standard); `false` = split line centered.
    pub text_above_line: bool,
    /// Force dimension text horizontal regardless of dimension line angle (`DIMTIH`).
    pub text_horizontal: bool,
    /// Linear measurement scale factor (`DIMLFAC`, e.g. `1.0` or `100.0` for m->cm).
    pub linear_scale_factor: f64,
    /// Overall style feature multiplier (`DIMSCALE`, multiplies sizes/offsets/arrows).
    pub overall_scale: f64,
    /// Decimal precision (`DIMDEC`).
    pub decimal_places: usize,
    /// Decimal separator (`'.'` or `','`).
    pub decimal_separator: char,
    /// Suppress trailing decimal zeros (`DIMZIN`, e.g. `120.00` -> `120`, `3.20` -> `3.2`).
    pub suppress_trailing_zeros: bool,
    pub suppress_ext_line_1: bool,
    pub suppress_ext_line_2: bool,
    pub prefix: String,
    pub suffix: String,
    pub tolerance: ToleranceMode,
    /// Center cross mark half-size for radius/diameter (`DIMCEN`).
    pub center_mark_size: f64,
    pub font: String,
    pub line_color: CadTextColor,
    pub text_color: CadTextColor,
}

impl Default for DimensionStyle {
    fn default() -> Self {
        Self {
            name: "ISO-25-ARCH".to_string(),
            text_height: 2.5,
            arrow_size: 2.0,
            terminator: TerminatorKind::ArchitecturalTick,
            ext_line_offset: 1.25,
            ext_line_extend: 1.25,
            text_gap: 0.8,
            text_above_line: true,
            text_horizontal: false,
            linear_scale_factor: 1.0,
            overall_scale: 1.0,
            decimal_places: 2,
            decimal_separator: '.',
            suppress_trailing_zeros: true,
            suppress_ext_line_1: false,
            suppress_ext_line_2: false,
            prefix: String::new(),
            suffix: String::new(),
            tolerance: ToleranceMode::None,
            center_mark_size: 2.0,
            font: "simplex.shx".to_string(),
            line_color: CadTextColor::ByBlock,
            text_color: CadTextColor::ByBlock,
        }
    }
}

impl DimensionStyle {
    #[inline]
    fn sc(&self) -> f64 {
        if self.overall_scale > 0.0 {
            self.overall_scale
        } else {
            1.0
        }
    }

    /// Format a scalar measurement according to precision, trailing-zero suppression, prefix/suffix,
    /// and tolerance rules.
    pub fn format_number(&self, raw_val: f64) -> String {
        let mut s = format!("{:.prec$}", raw_val, prec = self.decimal_places);
        if self.suppress_trailing_zeros && self.decimal_places > 0 && s.contains('.') {
            s = s.trim_end_matches('0').trim_end_matches('.').to_string();
        }
        if s == "-0" {
            s = "0".to_string();
        }
        if self.decimal_separator != '.' {
            s = s.replace('.', &self.decimal_separator.to_string());
        }
        s
    }

    /// Build the default MTEXT measurement string (with prefix, suffix, and tolerance).
    pub fn format_measurement(
        &self,
        measured: f64,
        kind_prefix: &str,
        kind_suffix: &str,
    ) -> String {
        let base_num = match self.tolerance {
            ToleranceMode::Limits { upper, lower } => {
                let hi = self.format_number(measured + upper);
                let lo = self.format_number(measured - lower);
                format!("\\S{hi}^{lo};")
            }
            ToleranceMode::Symmetrical { value } => {
                let n = self.format_number(measured);
                let t = self.format_number(value.abs());
                format!("{n}\\~±{t}")
            }
            ToleranceMode::Deviation { upper, lower } => {
                let n = self.format_number(measured);
                let up_s = format!(
                    "{}{}",
                    if upper >= 0.0 { "+" } else { "-" },
                    self.format_number(upper.abs())
                );
                let lo_s = format!(
                    "{}{}",
                    if lower > 0.0 { "-" } else { "+" },
                    self.format_number(lower.abs())
                );
                format!("{n}\\S{up_s}^{lo_s};")
            }
            ToleranceMode::None => self.format_number(measured),
        };
        format!(
            "{}{}{}{}{}",
            self.prefix, kind_prefix, base_num, kind_suffix, self.suffix
        )
    }
}

/// 2D geometric primitive emitted inside a [`DimensionPicture`], [`LeaderPicture`], or [`TablePicture`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GeometryPrimitive2D {
    Line {
        start: [f64; 2],
        end: [f64; 2],
        color: CadTextColor,
        role: PrimitiveRole,
    },
    Arc {
        center: [f64; 2],
        radius: f64,
        start_angle_rad: f64,
        sweep_angle_rad: f64,
        color: CadTextColor,
        role: PrimitiveRole,
    },
    Polyline {
        points: Vec<[f64; 2]>,
        closed: bool,
        color: CadTextColor,
        role: PrimitiveRole,
    },
    FilledPolygon {
        points: Vec<[f64; 2]>,
        color: CadTextColor,
        role: PrimitiveRole,
    },
}

/// Semantic role of each generated vector primitive for layer/plot styling and selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimitiveRole {
    DimensionLine,
    ExtensionLine,
    Terminator,
    CenterMark,
    LeaderLine,
    CalloutFrame,
    TableGrid,
    TextStroke,
}

/// All 10 supported CAD dimension specifications.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DimensionSpec {
    /// Horizontal (`angle_rad = 0`), vertical (`FRAC_PI_2`), or rotated linear dimension.
    Linear {
        p1: [f64; 2],
        p2: [f64; 2],
        dim_line_point: [f64; 2],
        angle_rad: f64,
        explicit_text: Option<String>,
    },
    /// Dimension line parallel to `p1..p2`.
    Aligned {
        p1: [f64; 2],
        p2: [f64; 2],
        dim_line_point: [f64; 2],
        explicit_text: Option<String>,
    },
    /// Angle between two rays meeting at `vertex`, passing through `arc_point`.
    Angular {
        vertex: [f64; 2],
        ray1_point: [f64; 2],
        ray2_point: [f64; 2],
        arc_point: [f64; 2],
        explicit_text: Option<String>,
    },
    /// Radial dimension `R...` from `center` to `chord_point`.
    Radius {
        center: [f64; 2],
        chord_point: [f64; 2],
        leader_point: Option<[f64; 2]>,
        explicit_text: Option<String>,
    },
    /// Diametric dimension `∅...` across `chord_point1` and `chord_point2`.
    Diameter {
        chord_point1: [f64; 2],
        chord_point2: [f64; 2],
        leader_point: Option<[f64; 2]>,
        explicit_text: Option<String>,
    },
    /// Arc-length dimension `⌒...` along a circular arc.
    ArcLength {
        center: [f64; 2],
        radius: f64,
        start_angle_rad: f64,
        end_angle_rad: f64,
        offset_radius: f64,
        explicit_text: Option<String>,
    },
    /// Datum ordinate dimension measuring X (`measure_x = true`) or Y (`measure_x = false`) from `origin`.
    Ordinate {
        origin: [f64; 2],
        feature_point: [f64; 2],
        leader_endpoint: [f64; 2],
        measure_x: bool,
        explicit_text: Option<String>,
    },
    /// Large-radius jogged radial dimension (`R...` with lightning Z-jog).
    Jogged {
        true_center: [f64; 2],
        center_override: [f64; 2],
        chord_point: [f64; 2],
        jog_point: [f64; 2],
        explicit_text: Option<String>,
    },
    /// Stacked parallel dimensions sharing `base_point`, offset successively by `baseline_spacing`.
    Baseline {
        base_point: [f64; 2],
        target_points: Vec<[f64; 2]>,
        first_dim_line_point: [f64; 2],
        angle_rad: f64,
        baseline_spacing: f64,
        explicit_texts: Vec<Option<String>>,
    },
    /// Chained colinear dimensions end-to-end along `chain_points`.
    Continuous {
        chain_points: Vec<[f64; 2]>,
        dim_line_point: [f64; 2],
        angle_rad: f64,
        explicit_texts: Vec<Option<String>>,
    },
}

/// Evaluated 2D vector picture of one dimension (or baseline/continuous chain).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimensionPicture {
    pub primitives: Vec<GeometryPrimitive2D>,
    pub text_layouts: Vec<TextLayoutResult>,
    /// Primary measured scalar (in scaled drawing units, or degrees for `Angular`).
    pub measured_values: Vec<f64>,
    /// Computed measurement strings before any explicit override.
    pub formatted_measurements: Vec<String>,
    /// Actual MTEXT strings rendered (respecting `explicit_text` verbatim).
    pub displayed_texts: Vec<String>,
    /// `true` if any dimension text was explicitly typed without `<>` (`DESIGN.md` §10).
    pub overridden_text_flagged: bool,
    pub bounds: BoundingBox2D,
    pub substitutions: FontSubstitutionReport,
}

/// Resolve `explicit_text` against the computed `formatted_measurement` per `DESIGN.md` §10:
/// - `None` or `Some("")` or `Some("<>")` -> `(formatted_measurement, false)`
/// - `Some(template)` containing `"<>"` -> replaces `"<>"` with `formatted_measurement`, `overridden = false`
/// - `Some(typed)` without `"<>"` -> keeps `typed` **verbatim** without recalculating, `overridden = true`!
pub fn resolve_dimension_text(
    formatted_measurement: &str,
    explicit_text: Option<&str>,
) -> (String, bool) {
    match explicit_text {
        None => (formatted_measurement.to_string(), false),
        Some(raw) if raw.is_empty() || raw == "<>" => (formatted_measurement.to_string(), false),
        Some(raw) if raw.contains("<>") => (raw.replace("<>", formatted_measurement), false),
        Some(overridden) => (overridden.to_string(), true),
    }
}

/// Generate the complete 2D vector [`DimensionPicture`] for any [`DimensionSpec`].
pub fn generate_dimension_picture(
    spec: &DimensionSpec,
    style: &DimensionStyle,
    fonts: &FontRegistry,
) -> DimensionPicture {
    let mut pic = DimensionPicture {
        primitives: Vec::new(),
        text_layouts: Vec::new(),
        measured_values: Vec::new(),
        formatted_measurements: Vec::new(),
        displayed_texts: Vec::new(),
        overridden_text_flagged: false,
        bounds: BoundingBox2D::empty(),
        substitutions: FontSubstitutionReport::new(),
    };

    match spec {
        DimensionSpec::Linear {
            p1,
            p2,
            dim_line_point,
            angle_rad,
            explicit_text,
        } => {
            build_linear_or_aligned(
                *p1,
                *p2,
                *dim_line_point,
                *angle_rad,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::Aligned {
            p1,
            p2,
            dim_line_point,
            explicit_text,
        } => {
            let ang = (p2[1] - p1[1]).atan2(p2[0] - p1[0]);
            build_linear_or_aligned(
                *p1,
                *p2,
                *dim_line_point,
                ang,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::Angular {
            vertex,
            ray1_point,
            ray2_point,
            arc_point,
            explicit_text,
        } => {
            build_angular(
                *vertex,
                *ray1_point,
                *ray2_point,
                *arc_point,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::Radius {
            center,
            chord_point,
            leader_point,
            explicit_text,
        } => {
            build_radius(
                *center,
                *chord_point,
                *leader_point,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::Diameter {
            chord_point1,
            chord_point2,
            leader_point,
            explicit_text,
        } => {
            build_diameter(
                *chord_point1,
                *chord_point2,
                *leader_point,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::ArcLength {
            center,
            radius,
            start_angle_rad,
            end_angle_rad,
            offset_radius,
            explicit_text,
        } => {
            build_arc_length(
                *center,
                *radius,
                *start_angle_rad,
                *end_angle_rad,
                *offset_radius,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::Ordinate {
            origin,
            feature_point,
            leader_endpoint,
            measure_x,
            explicit_text,
        } => {
            build_ordinate(
                *origin,
                *feature_point,
                *leader_endpoint,
                *measure_x,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::Jogged {
            true_center,
            center_override,
            chord_point,
            jog_point,
            explicit_text,
        } => {
            build_jogged(
                *true_center,
                *center_override,
                *chord_point,
                *jog_point,
                explicit_text.as_deref(),
                style,
                fonts,
                &mut pic,
            );
        }
        DimensionSpec::Baseline {
            base_point,
            target_points,
            first_dim_line_point,
            angle_rad,
            baseline_spacing,
            explicit_texts,
        } => {
            let perp = [-angle_rad.sin(), angle_rad.cos()];
            // Determine side of first_dim_line_point from base_point
            let side_dot = (first_dim_line_point[0] - base_point[0]) * perp[0]
                + (first_dim_line_point[1] - base_point[1]) * perp[1];
            let step_sign = if side_dot >= 0.0 { 1.0 } else { -1.0 };
            for (idx, &target) in target_points.iter().enumerate() {
                let offset = (idx as f64) * baseline_spacing * step_sign;
                let dl_pt = [
                    first_dim_line_point[0] + perp[0] * offset,
                    first_dim_line_point[1] + perp[1] * offset,
                ];
                let exp = explicit_texts.get(idx).and_then(|o| o.as_deref());
                build_linear_or_aligned(
                    *base_point,
                    target,
                    dl_pt,
                    *angle_rad,
                    exp,
                    style,
                    fonts,
                    &mut pic,
                );
            }
        }
        DimensionSpec::Continuous {
            chain_points,
            dim_line_point,
            angle_rad,
            explicit_texts,
        } => {
            for idx in 0..chain_points.len().saturating_sub(1) {
                let exp = explicit_texts.get(idx).and_then(|o| o.as_deref());
                build_linear_or_aligned(
                    chain_points[idx],
                    chain_points[idx + 1],
                    *dim_line_point,
                    *angle_rad,
                    exp,
                    style,
                    fonts,
                    &mut pic,
                );
            }
        }
    }

    recompute_picture_bounds(&mut pic);
    pic
}

#[allow(clippy::too_many_arguments)]
fn build_linear_or_aligned(
    p1: [f64; 2],
    p2: [f64; 2],
    dim_line_point: [f64; 2],
    angle_rad: f64,
    explicit_text: Option<&str>,
    style: &DimensionStyle,
    fonts: &FontRegistry,
    pic: &mut DimensionPicture,
) {
    let sc = style.sc();
    let u = [angle_rad.cos(), angle_rad.sin()]; // unit vector along dimension line
    let n = [-u[1], u[0]]; // unit normal perpendicular to dimension line

    // Project p1, p2 onto u, and locate the dimension line along normal n through `dim_line_point`
    let d_line_n = dim_line_point[0] * n[0] + dim_line_point[1] * n[1];
    let p1_u = p1[0] * u[0] + p1[1] * u[1];
    let p2_u = p2[0] * u[0] + p2[1] * u[1];
    let d1 = [p1_u * u[0] + d_line_n * n[0], p1_u * u[1] + d_line_n * n[1]];
    let d2 = [p2_u * u[0] + d_line_n * n[0], p2_u * u[1] + d_line_n * n[1]];

    let raw_span = (p2_u - p1_u).abs();
    let measured = raw_span * style.linear_scale_factor;
    let formatted = style.format_measurement(measured, "", "");
    let (displayed, overridden) = resolve_dimension_text(&formatted, explicit_text);
    pic.measured_values.push(measured);
    pic.formatted_measurements.push(formatted);
    pic.displayed_texts.push(displayed.clone());
    if overridden {
        pic.overridden_text_flagged = true;
    }

    // Extension lines
    if !style.suppress_ext_line_1 {
        emit_extension_line(p1, d1, style, sc, &mut pic.primitives);
    }
    if !style.suppress_ext_line_2 {
        emit_extension_line(p2, d2, style, sc, &mut pic.primitives);
    }

    // Direction from d1 toward d2
    let dir_12 = if p2_u >= p1_u { u } else { [-u[0], -u[1]] };

    // Keep text upright/readable on drawings: angle in (-90°, +90°]
    let mut text_rot_deg = if style.text_horizontal {
        0.0
    } else {
        normalize_readable_angle_deg(angle_rad.to_degrees())
    };
    let tr_rad = text_rot_deg.to_radians();
    let text_up = [-tr_rad.sin(), tr_rad.cos()];
    let mid = [0.5 * (d1[0] + d2[0]), 0.5 * (d1[1] + d2[1])];
    let th = style.text_height * sc;
    let gap = style.text_gap * sc;

    let (text_anchor, attach) = if style.text_above_line {
        (
            [mid[0] + text_up[0] * gap, mid[1] + text_up[1] * gap],
            AttachmentPoint::BottomCenter,
        )
    } else {
        (mid, AttachmentPoint::MiddleCenter)
    };
    if text_rot_deg == -0.0 {
        text_rot_deg = 0.0;
    }

    let layout = place_dim_mtext(
        &displayed,
        text_anchor,
        th,
        text_rot_deg,
        attach,
        style,
        fonts,
    );
    let text_w = layout.bounds.width().max(th);

    // Dimension line(s): unbroken when `text_above_line`, or split around centered text when wide enough
    if style.text_above_line || raw_span <= text_w + 2.0 * gap {
        pic.primitives.push(GeometryPrimitive2D::Line {
            start: d1,
            end: d2,
            color: style.line_color,
            role: PrimitiveRole::DimensionLine,
        });
    } else {
        let half_gap = 0.5 * text_w + gap;
        let s1_end = [mid[0] - dir_12[0] * half_gap, mid[1] - dir_12[1] * half_gap];
        let s2_start = [mid[0] + dir_12[0] * half_gap, mid[1] + dir_12[1] * half_gap];
        pic.primitives.push(GeometryPrimitive2D::Line {
            start: d1,
            end: s1_end,
            color: style.line_color,
            role: PrimitiveRole::DimensionLine,
        });
        pic.primitives.push(GeometryPrimitive2D::Line {
            start: s2_start,
            end: d2,
            color: style.line_color,
            role: PrimitiveRole::DimensionLine,
        });
    }

    // Terminators at d1 (pointing outward toward d1: `-dir_12`) and d2 (pointing outward toward d2: `+dir_12`)
    emit_terminator(d1, [-dir_12[0], -dir_12[1]], style, sc, &mut pic.primitives);
    emit_terminator(d2, dir_12, style, sc, &mut pic.primitives);

    append_text_strokes_and_layout(layout, style.text_color, pic);
}

#[allow(clippy::too_many_arguments)]
fn build_angular(
    vertex: [f64; 2],
    ray1_point: [f64; 2],
    ray2_point: [f64; 2],
    arc_point: [f64; 2],
    explicit_text: Option<&str>,
    style: &DimensionStyle,
    fonts: &FontRegistry,
    pic: &mut DimensionPicture,
) {
    let sc = style.sc();
    let a1 = (ray1_point[1] - vertex[1]).atan2(ray1_point[0] - vertex[0]);
    let a2 = (ray2_point[1] - vertex[1]).atan2(ray2_point[0] - vertex[0]);
    let a_arc = (arc_point[1] - vertex[1]).atan2(arc_point[0] - vertex[0]);
    let radius = (arc_point[0] - vertex[0])
        .hypot(arc_point[1] - vertex[1])
        .max(1e-6);

    // Choose CCW arc from start_ang to end_ang that passes through `a_arc`
    let ccw_12 = wrap_pos_angle(a2 - a1);
    let ccw_1_arc = wrap_pos_angle(a_arc - a1);
    let (start_ang, sweep) = if ccw_1_arc <= ccw_12 + 1e-9 {
        (a1, ccw_12)
    } else {
        (a2, TAU - ccw_12)
    };

    let measured_deg = sweep.to_degrees();
    let formatted = style.format_measurement(measured_deg, "", "°");
    let (displayed, overridden) = resolve_dimension_text(&formatted, explicit_text);
    pic.measured_values.push(measured_deg);
    pic.formatted_measurements.push(formatted);
    pic.displayed_texts.push(displayed.clone());
    if overridden {
        pic.overridden_text_flagged = true;
    }

    let d1 = [
        vertex[0] + radius * start_ang.cos(),
        vertex[1] + radius * start_ang.sin(),
    ];
    let end_ang = start_ang + sweep;
    let d2 = [
        vertex[0] + radius * end_ang.cos(),
        vertex[1] + radius * end_ang.sin(),
    ];

    // Radial extension lines
    if !style.suppress_ext_line_1 {
        let orig1 = if start_ang == a1 {
            ray1_point
        } else {
            ray2_point
        };
        emit_extension_line(orig1, d1, style, sc, &mut pic.primitives);
    }
    if !style.suppress_ext_line_2 {
        let orig2 = if start_ang == a1 {
            ray2_point
        } else {
            ray1_point
        };
        emit_extension_line(orig2, d2, style, sc, &mut pic.primitives);
    }

    // Dimension circular arc
    pic.primitives.push(GeometryPrimitive2D::Arc {
        center: vertex,
        radius,
        start_angle_rad: start_ang,
        sweep_angle_rad: sweep,
        color: style.line_color,
        role: PrimitiveRole::DimensionLine,
    });

    // Tangent terminators at d1 and d2
    let tan1 = [start_ang.sin(), -start_ang.cos()]; // outward CW tangent at start_ang
    let tan2 = [-end_ang.sin(), end_ang.cos()]; // outward CCW tangent at end_ang
    emit_terminator(d1, tan1, style, sc, &mut pic.primitives);
    emit_terminator(d2, tan2, style, sc, &mut pic.primitives);

    let mid_ang = start_ang + 0.5 * sweep;
    let text_r = if style.text_above_line {
        radius + style.text_gap * sc + 0.5 * style.text_height * sc
    } else {
        radius
    };
    let text_pos = [
        vertex[0] + text_r * mid_ang.cos(),
        vertex[1] + text_r * mid_ang.sin(),
    ];
    let rot_deg = if style.text_horizontal {
        0.0
    } else {
        normalize_readable_angle_deg((mid_ang + FRAC_PI_2).to_degrees())
    };
    let layout = place_dim_mtext(
        &displayed,
        text_pos,
        style.text_height * sc,
        rot_deg,
        AttachmentPoint::MiddleCenter,
        style,
        fonts,
    );
    append_text_strokes_and_layout(layout, style.text_color, pic);
}

#[allow(clippy::too_many_arguments)]
fn build_radius(
    center: [f64; 2],
    chord_point: [f64; 2],
    leader_point: Option<[f64; 2]>,
    explicit_text: Option<&str>,
    style: &DimensionStyle,
    fonts: &FontRegistry,
    pic: &mut DimensionPicture,
) {
    let sc = style.sc();
    let dx = chord_point[0] - center[0];
    let dy = chord_point[1] - center[1];
    let r = dx.hypot(dy);
    let measured = r * style.linear_scale_factor;
    let formatted = style.format_measurement(measured, "R", "");
    let (displayed, overridden) = resolve_dimension_text(&formatted, explicit_text);
    pic.measured_values.push(measured);
    pic.formatted_measurements.push(formatted);
    pic.displayed_texts.push(displayed.clone());
    if overridden {
        pic.overridden_text_flagged = true;
    }

    emit_center_mark(center, style, sc, &mut pic.primitives);

    let u = if r > 1e-9 {
        [dx / r, dy / r]
    } else {
        [1.0, 0.0]
    };
    let tail = leader_point.unwrap_or([center[0] + u[0] * (0.5 * r), center[1] + u[1] * (0.5 * r)]);

    pic.primitives.push(GeometryPrimitive2D::Line {
        start: tail,
        end: chord_point,
        color: style.line_color,
        role: PrimitiveRole::DimensionLine,
    });
    emit_terminator(chord_point, u, style, sc, &mut pic.primitives);

    let rot_deg = if style.text_horizontal {
        0.0
    } else {
        normalize_readable_angle_deg(u[1].atan2(u[0]).to_degrees())
    };
    let tr = rot_deg.to_radians();
    let up = [-tr.sin(), tr.cos()];
    let mid = [
        0.5 * (tail[0] + chord_point[0]),
        0.5 * (tail[1] + chord_point[1]),
    ];
    let gap = style.text_gap * sc;
    let anchor = [mid[0] + up[0] * gap, mid[1] + up[1] * gap];

    let layout = place_dim_mtext(
        &displayed,
        anchor,
        style.text_height * sc,
        rot_deg,
        AttachmentPoint::BottomCenter,
        style,
        fonts,
    );
    append_text_strokes_and_layout(layout, style.text_color, pic);
}

#[allow(clippy::too_many_arguments)]
fn build_diameter(
    p1: [f64; 2],
    p2: [f64; 2],
    leader_point: Option<[f64; 2]>,
    explicit_text: Option<&str>,
    style: &DimensionStyle,
    fonts: &FontRegistry,
    pic: &mut DimensionPicture,
) {
    let sc = style.sc();
    let dx = p2[0] - p1[0];
    let dy = p2[1] - p1[1];
    let diam = dx.hypot(dy);
    let center = [0.5 * (p1[0] + p2[0]), 0.5 * (p1[1] + p2[1])];
    let measured = diam * style.linear_scale_factor;
    // Diameter symbol ∅ (`U+2300`)
    let formatted = style.format_measurement(measured, "∅", "");
    let (displayed, overridden) = resolve_dimension_text(&formatted, explicit_text);
    pic.measured_values.push(measured);
    pic.formatted_measurements.push(formatted);
    pic.displayed_texts.push(displayed.clone());
    if overridden {
        pic.overridden_text_flagged = true;
    }

    emit_center_mark(center, style, sc, &mut pic.primitives);

    let u = if diam > 1e-9 {
        [dx / diam, dy / diam]
    } else {
        [1.0, 0.0]
    };

    let line_end = leader_point.unwrap_or(p2);
    pic.primitives.push(GeometryPrimitive2D::Line {
        start: p1,
        end: line_end,
        color: style.line_color,
        role: PrimitiveRole::DimensionLine,
    });
    emit_terminator(p1, [-u[0], -u[1]], style, sc, &mut pic.primitives);
    emit_terminator(p2, u, style, sc, &mut pic.primitives);

    let text_base = leader_point.unwrap_or(center);
    let rot_deg = if style.text_horizontal {
        0.0
    } else {
        normalize_readable_angle_deg(u[1].atan2(u[0]).to_degrees())
    };
    let tr = rot_deg.to_radians();
    let up = [-tr.sin(), tr.cos()];
    let gap = style.text_gap * sc;
    let anchor = [text_base[0] + up[0] * gap, text_base[1] + up[1] * gap];

    let layout = place_dim_mtext(
        &displayed,
        anchor,
        style.text_height * sc,
        rot_deg,
        AttachmentPoint::BottomCenter,
        style,
        fonts,
    );
    append_text_strokes_and_layout(layout, style.text_color, pic);
}

#[allow(clippy::too_many_arguments)]
fn build_arc_length(
    center: [f64; 2],
    radius: f64,
    start_angle_rad: f64,
    end_angle_rad: f64,
    offset_radius: f64,
    explicit_text: Option<&str>,
    style: &DimensionStyle,
    fonts: &FontRegistry,
    pic: &mut DimensionPicture,
) {
    let sc = style.sc();
    let sweep = wrap_pos_angle(end_angle_rad - start_angle_rad);
    let arc_len = radius.abs() * sweep;
    let measured = arc_len * style.linear_scale_factor;
    // Arc-length symbol `⌒` (`U+2312`)
    let formatted = style.format_measurement(measured, "⌒", "");
    let (displayed, overridden) = resolve_dimension_text(&formatted, explicit_text);
    pic.measured_values.push(measured);
    pic.formatted_measurements.push(formatted);
    pic.displayed_texts.push(displayed.clone());
    if overridden {
        pic.overridden_text_flagged = true;
    }

    let dim_r = offset_radius.max(1e-6);
    let p1 = [
        center[0] + radius * start_angle_rad.cos(),
        center[1] + radius * start_angle_rad.sin(),
    ];
    let p2 = [
        center[0] + radius * (start_angle_rad + sweep).cos(),
        center[1] + radius * (start_angle_rad + sweep).sin(),
    ];
    let d1 = [
        center[0] + dim_r * start_angle_rad.cos(),
        center[1] + dim_r * start_angle_rad.sin(),
    ];
    let end_a = start_angle_rad + sweep;
    let d2 = [
        center[0] + dim_r * end_a.cos(),
        center[1] + dim_r * end_a.sin(),
    ];

    if !style.suppress_ext_line_1 {
        emit_extension_line(p1, d1, style, sc, &mut pic.primitives);
    }
    if !style.suppress_ext_line_2 {
        emit_extension_line(p2, d2, style, sc, &mut pic.primitives);
    }

    pic.primitives.push(GeometryPrimitive2D::Arc {
        center,
        radius: dim_r,
        start_angle_rad,
        sweep_angle_rad: sweep,
        color: style.line_color,
        role: PrimitiveRole::DimensionLine,
    });

    let tan1 = [start_angle_rad.sin(), -start_angle_rad.cos()];
    let tan2 = [-end_a.sin(), end_a.cos()];
    emit_terminator(d1, tan1, style, sc, &mut pic.primitives);
    emit_terminator(d2, tan2, style, sc, &mut pic.primitives);

    let mid_a = start_angle_rad + 0.5 * sweep;
    let text_r = dim_r + style.text_gap * sc;
    let anchor = [
        center[0] + text_r * mid_a.cos(),
        center[1] + text_r * mid_a.sin(),
    ];
    let rot_deg = if style.text_horizontal {
        0.0
    } else {
        normalize_readable_angle_deg((mid_a + FRAC_PI_2).to_degrees())
    };
    let layout = place_dim_mtext(
        &displayed,
        anchor,
        style.text_height * sc,
        rot_deg,
        AttachmentPoint::BottomCenter,
        style,
        fonts,
    );
    append_text_strokes_and_layout(layout, style.text_color, pic);
}

#[allow(clippy::too_many_arguments)]
fn build_ordinate(
    origin: [f64; 2],
    feature_point: [f64; 2],
    leader_endpoint: [f64; 2],
    measure_x: bool,
    explicit_text: Option<&str>,
    style: &DimensionStyle,
    fonts: &FontRegistry,
    pic: &mut DimensionPicture,
) {
    let sc = style.sc();
    let coord = if measure_x {
        feature_point[0] - origin[0]
    } else {
        feature_point[1] - origin[1]
    };
    let measured = coord * style.linear_scale_factor;
    let formatted = style.format_measurement(measured, "", "");
    let (displayed, overridden) = resolve_dimension_text(&formatted, explicit_text);
    pic.measured_values.push(measured);
    pic.formatted_measurements.push(formatted);
    pic.displayed_texts.push(displayed.clone());
    if overridden {
        pic.overridden_text_flagged = true;
    }

    // Orthogonal 3-segment dogleg leader from offset near `feature_point` to `leader_endpoint`
    let exo = style.ext_line_offset * sc;
    let arrow = style.arrow_size * sc;
    let (start_pt, knee1, knee2, rot_deg, attach) = if measure_x {
        // Measuring X -> leader extends vertically (Y)
        let dir_y = if leader_endpoint[1] >= feature_point[1] {
            1.0
        } else {
            -1.0
        };
        let s = [feature_point[0], feature_point[1] + dir_y * exo];
        let k1 = [feature_point[0], leader_endpoint[1] - dir_y * 2.0 * arrow];
        let k2 = [leader_endpoint[0], leader_endpoint[1] - dir_y * arrow];
        let attach = if dir_y >= 0.0 {
            AttachmentPoint::MiddleLeft
        } else {
            AttachmentPoint::MiddleRight
        };
        (s, k1, k2, 90.0, attach)
    } else {
        // Measuring Y -> leader extends horizontally (X)
        let dir_x = if leader_endpoint[0] >= feature_point[0] {
            1.0
        } else {
            -1.0
        };
        let s = [feature_point[0] + dir_x * exo, feature_point[1]];
        let k1 = [leader_endpoint[0] - dir_x * 2.0 * arrow, feature_point[1]];
        let k2 = [leader_endpoint[0] - dir_x * arrow, leader_endpoint[1]];
        let attach = if dir_x >= 0.0 {
            AttachmentPoint::MiddleLeft
        } else {
            AttachmentPoint::MiddleRight
        };
        (s, k1, k2, 0.0, attach)
    };

    pic.primitives.push(GeometryPrimitive2D::Polyline {
        points: vec![start_pt, knee1, knee2, leader_endpoint],
        closed: false,
        color: style.line_color,
        role: PrimitiveRole::LeaderLine,
    });

    let eff_rot: f64 = if style.text_horizontal { 0.0 } else { rot_deg };
    let gap = style.text_gap * sc;
    let rad = eff_rot.to_radians();
    let anchor = [
        leader_endpoint[0] + rad.cos() * gap,
        leader_endpoint[1] + rad.sin() * gap,
    ];
    let layout = place_dim_mtext(
        &displayed,
        anchor,
        style.text_height * sc,
        eff_rot,
        attach,
        style,
        fonts,
    );
    append_text_strokes_and_layout(layout, style.text_color, pic);
}

#[allow(clippy::too_many_arguments)]
fn build_jogged(
    true_center: [f64; 2],
    center_override: [f64; 2],
    chord_point: [f64; 2],
    jog_point: [f64; 2],
    explicit_text: Option<&str>,
    style: &DimensionStyle,
    fonts: &FontRegistry,
    pic: &mut DimensionPicture,
) {
    let sc = style.sc();
    // Measured radius ALWAYS reflects the true geometric arc radius (`true_center .. chord_point`),
    // while drawing a compact Z-jogged line from `center_override` through `jog_point` to `chord_point`.
    let true_r = (chord_point[0] - true_center[0]).hypot(chord_point[1] - true_center[1]);
    let measured = true_r * style.linear_scale_factor;
    let formatted = style.format_measurement(measured, "R", "");
    let (displayed, overridden) = resolve_dimension_text(&formatted, explicit_text);
    pic.measured_values.push(measured);
    pic.formatted_measurements.push(formatted);
    pic.displayed_texts.push(displayed.clone());
    if overridden {
        pic.overridden_text_flagged = true;
    }

    let dx = chord_point[0] - center_override[0];
    let dy = chord_point[1] - center_override[1];
    let len = dx.hypot(dy).max(1e-6);
    let u = [dx / len, dy / len];
    let n = [-u[1], u[0]];
    let jog_h = 1.5 * style.arrow_size * sc;

    let j1 = [
        jog_point[0] - u[0] * jog_h * 0.5 + n[0] * jog_h,
        jog_point[1] - u[1] * jog_h * 0.5 + n[1] * jog_h,
    ];
    let j2 = [
        jog_point[0] + u[0] * jog_h * 0.5 - n[0] * jog_h,
        jog_point[1] + u[1] * jog_h * 0.5 - n[1] * jog_h,
    ];

    pic.primitives.push(GeometryPrimitive2D::Polyline {
        points: vec![center_override, j1, j2, chord_point],
        closed: false,
        color: style.line_color,
        role: PrimitiveRole::DimensionLine,
    });
    emit_terminator(chord_point, u, style, sc, &mut pic.primitives);

    let mid = [
        0.5 * (j2[0] + chord_point[0]),
        0.5 * (j2[1] + chord_point[1]),
    ];
    let rot_deg = if style.text_horizontal {
        0.0
    } else {
        normalize_readable_angle_deg(u[1].atan2(u[0]).to_degrees())
    };
    let tr = rot_deg.to_radians();
    let up = [-tr.sin(), tr.cos()];
    let gap = style.text_gap * sc;
    let anchor = [mid[0] + up[0] * gap, mid[1] + up[1] * gap];

    let layout = place_dim_mtext(
        &displayed,
        anchor,
        style.text_height * sc,
        rot_deg,
        AttachmentPoint::BottomCenter,
        style,
        fonts,
    );
    append_text_strokes_and_layout(layout, style.text_color, pic);
}

// ---------------------------------------------------------------------------
// Leaders, Multileaders & Schedule Grid Tables
// ---------------------------------------------------------------------------

/// Specification for a single CAD `LEADER` with optional horizontal landing shoulder and MTEXT annotation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeaderSpec {
    /// Ordered vertices starting at the arrow tip `vertices[0]` and ending at the annotation landing.
    pub vertices: Vec<[f64; 2]>,
    pub add_landing_shoulder: bool,
    pub landing_length: f64,
    pub text: Option<String>,
    pub text_width: f64,
    pub box_frame: bool,
}

/// Specification for a `MULTILEADER` (`MLEADER`) with multiple leader branches converging on a callout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultiLeaderSpec {
    /// Each branch is a polyline starting at an arrow tip `branch[0]` and ending at the landing attachment.
    pub branches: Vec<Vec<[f64; 2]>>,
    pub landing_point: [f64; 2],
    pub dogleg_length: f64,
    /// `true` = dogleg extends right (`+X`), `false` = left (`-X`).
    pub dogleg_right: bool,
    pub content: MultiLeaderContent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MultiLeaderContent {
    MText {
        text: String,
        width: f64,
        frame: bool,
    },
    /// Architectural detail/grid/tag bubble (circle or hexagon around short tag text like `"W-04"` or `"א-א"`).
    TagBubble {
        tag: String,
        shape: BubbleShape,
        radius: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BubbleShape {
    Circle,
    Hexagon,
    Rectangle,
}

/// Evaluated 2D picture of a leader or multileader.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeaderPicture {
    pub primitives: Vec<GeometryPrimitive2D>,
    pub text_layouts: Vec<TextLayoutResult>,
    pub bounds: BoundingBox2D,
    pub substitutions: FontSubstitutionReport,
}

/// Generate a 2D [`LeaderPicture`] for a [`LeaderSpec`].
pub fn generate_leader_picture(
    spec: &LeaderSpec,
    style: &DimensionStyle,
    fonts: &FontRegistry,
) -> LeaderPicture {
    let sc = style.sc();
    let mut primitives = Vec::new();
    let mut text_layouts = Vec::new();
    let mut substitutions = FontSubstitutionReport::new();
    let mut bounds = BoundingBox2D::empty();

    if spec.vertices.len() >= 2 {
        let tip = spec.vertices[0];
        let second = spec.vertices[1];
        let dx = tip[0] - second[0];
        let dy = tip[1] - second[1];
        let len = dx.hypot(dy).max(1e-9);
        emit_terminator(tip, [dx / len, dy / len], style, sc, &mut primitives);

        let mut pts = spec.vertices.clone();
        let last = *pts.last().unwrap();
        let prev = pts[pts.len() - 2];
        let go_right = last[0] >= prev[0];

        if spec.add_landing_shoulder && spec.landing_length > 0.0 {
            let shoulder_x = if go_right {
                last[0] + spec.landing_length * sc
            } else {
                last[0] - spec.landing_length * sc
            };
            pts.push([shoulder_x, last[1]]);
        }
        let end_pt = *pts.last().unwrap();

        primitives.push(GeometryPrimitive2D::Polyline {
            points: pts,
            closed: false,
            color: style.line_color,
            role: PrimitiveRole::LeaderLine,
        });

        if let Some(txt) = &spec.text {
            let gap = style.text_gap * sc;
            let (anchor, attach) = if go_right {
                ([end_pt[0] + gap, end_pt[1]], AttachmentPoint::MiddleLeft)
            } else {
                ([end_pt[0] - gap, end_pt[1]], AttachmentPoint::MiddleRight)
            };
            let params = MTextLayoutParams {
                insert_point: anchor,
                nominal_height: style.text_height * sc,
                attachment: attach,
                reference_width: spec.text_width,
                default_font: style.font.clone(),
                default_color: style.text_color,
                ..Default::default()
            };
            let layout = layout_mtext(txt, &params, fonts);
            for e in layout.substitutions.entries() {
                substitutions.record_substitution(&e.requested_font, e.matched_profile);
            }
            if spec.box_frame && layout.bounds.is_valid() {
                let pad = gap;
                let b = layout.bounds;
                primitives.push(GeometryPrimitive2D::Polyline {
                    points: vec![
                        [b.min[0] - pad, b.min[1] - pad],
                        [b.max[0] + pad, b.min[1] - pad],
                        [b.max[0] + pad, b.max[1] + pad],
                        [b.min[0] - pad, b.max[1] + pad],
                    ],
                    closed: true,
                    color: style.line_color,
                    role: PrimitiveRole::CalloutFrame,
                });
            }
            emit_layout_polylines(&layout, style.text_color, &mut primitives);
            bounds.merge(&layout.bounds);
            text_layouts.push(layout);
        }
    }

    merge_primitives_into_bounds(&primitives, &mut bounds);
    LeaderPicture {
        primitives,
        text_layouts,
        bounds: bounds.normalized_or_zero(),
        substitutions,
    }
}

/// Generate a 2D [`LeaderPicture`] for a [`MultiLeaderSpec`].
pub fn generate_multileader_picture(
    spec: &MultiLeaderSpec,
    style: &DimensionStyle,
    fonts: &FontRegistry,
) -> LeaderPicture {
    let sc = style.sc();
    let mut primitives = Vec::new();
    let mut text_layouts = Vec::new();
    let mut substitutions = FontSubstitutionReport::new();
    let mut bounds = BoundingBox2D::empty();

    let sign = if spec.dogleg_right { 1.0 } else { -1.0 };
    let dogleg_end = [
        spec.landing_point[0] + sign * spec.dogleg_length * sc,
        spec.landing_point[1],
    ];

    for branch in &spec.branches {
        if branch.is_empty() {
            continue;
        }
        let tip = branch[0];
        let next = if branch.len() >= 2 {
            branch[1]
        } else {
            spec.landing_point
        };
        let dx = tip[0] - next[0];
        let dy = tip[1] - next[1];
        let len = dx.hypot(dy).max(1e-9);
        emit_terminator(tip, [dx / len, dy / len], style, sc, &mut primitives);

        let mut pts = branch.clone();
        pts.push(spec.landing_point);
        primitives.push(GeometryPrimitive2D::Polyline {
            points: pts,
            closed: false,
            color: style.line_color,
            role: PrimitiveRole::LeaderLine,
        });
    }

    if spec.dogleg_length > 0.0 {
        primitives.push(GeometryPrimitive2D::Line {
            start: spec.landing_point,
            end: dogleg_end,
            color: style.line_color,
            role: PrimitiveRole::LeaderLine,
        });
    }

    let gap = style.text_gap * sc;
    match &spec.content {
        MultiLeaderContent::MText { text, width, frame } => {
            let (anchor, attach) = if spec.dogleg_right {
                (
                    [dogleg_end[0] + gap, dogleg_end[1]],
                    AttachmentPoint::MiddleLeft,
                )
            } else {
                (
                    [dogleg_end[0] - gap, dogleg_end[1]],
                    AttachmentPoint::MiddleRight,
                )
            };
            let params = MTextLayoutParams {
                insert_point: anchor,
                nominal_height: style.text_height * sc,
                attachment: attach,
                reference_width: *width,
                default_font: style.font.clone(),
                default_color: style.text_color,
                ..Default::default()
            };
            let layout = layout_mtext(text, &params, fonts);
            for e in layout.substitutions.entries() {
                substitutions.record_substitution(&e.requested_font, e.matched_profile);
            }
            if *frame && layout.bounds.is_valid() {
                let b = layout.bounds;
                primitives.push(GeometryPrimitive2D::Polyline {
                    points: vec![
                        [b.min[0] - gap, b.min[1] - gap],
                        [b.max[0] + gap, b.min[1] - gap],
                        [b.max[0] + gap, b.max[1] + gap],
                        [b.min[0] - gap, b.max[1] + gap],
                    ],
                    closed: true,
                    color: style.line_color,
                    role: PrimitiveRole::CalloutFrame,
                });
            }
            emit_layout_polylines(&layout, style.text_color, &mut primitives);
            bounds.merge(&layout.bounds);
            text_layouts.push(layout);
        }
        MultiLeaderContent::TagBubble { tag, shape, radius } => {
            let r = radius * sc;
            let center = [dogleg_end[0] + sign * r, dogleg_end[1]];
            match shape {
                BubbleShape::Circle => {
                    primitives.push(GeometryPrimitive2D::Arc {
                        center,
                        radius: r,
                        start_angle_rad: 0.0,
                        sweep_angle_rad: TAU,
                        color: style.line_color,
                        role: PrimitiveRole::CalloutFrame,
                    });
                }
                BubbleShape::Hexagon => {
                    let pts: Vec<[f64; 2]> = (0..6)
                        .map(|i| {
                            let a = (i as f64) * PI / 3.0;
                            [center[0] + r * a.cos(), center[1] + r * a.sin()]
                        })
                        .collect();
                    primitives.push(GeometryPrimitive2D::Polyline {
                        points: pts,
                        closed: true,
                        color: style.line_color,
                        role: PrimitiveRole::CalloutFrame,
                    });
                }
                BubbleShape::Rectangle => {
                    primitives.push(GeometryPrimitive2D::Polyline {
                        points: vec![
                            [center[0] - r, center[1] - 0.7 * r],
                            [center[0] + r, center[1] - 0.7 * r],
                            [center[0] + r, center[1] + 0.7 * r],
                            [center[0] - r, center[1] + 0.7 * r],
                        ],
                        closed: true,
                        color: style.line_color,
                        role: PrimitiveRole::CalloutFrame,
                    });
                }
            }
            let params = MTextLayoutParams {
                insert_point: center,
                nominal_height: style.text_height * sc,
                attachment: AttachmentPoint::MiddleCenter,
                default_font: style.font.clone(),
                default_color: style.text_color,
                ..Default::default()
            };
            let layout = layout_mtext(tag, &params, fonts);
            for e in layout.substitutions.entries() {
                substitutions.record_substitution(&e.requested_font, e.matched_profile);
            }
            emit_layout_polylines(&layout, style.text_color, &mut primitives);
            bounds.merge(&layout.bounds);
            text_layouts.push(layout);
        }
    }

    merge_primitives_into_bounds(&primitives, &mut bounds);
    LeaderPicture {
        primitives,
        text_layouts,
        bounds: bounds.normalized_or_zero(),
        substitutions,
    }
}

/// Cell definition in a CAD schedule / legend [`TableSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableCellSpec {
    pub row: usize,
    pub col: usize,
    #[serde(default = "default_one")]
    pub row_span: usize,
    #[serde(default = "default_one")]
    pub col_span: usize,
    pub text: String,
    pub text_height: Option<f64>,
    pub align: Option<AttachmentPoint>,
}

fn default_one() -> usize {
    1
}

/// Architectural schedule / area / door-window table specification (`ACAD_TABLE`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableSpec {
    /// Top-left (or top-right when `rtl_columns = true` and `anchor_top_right = true`) corner in drawing units.
    pub top_left: [f64; 2],
    pub col_widths: Vec<f64>,
    pub row_heights: Vec<f64>,
    /// When `true` (Israeli Hebrew schedule convention), column `0` is the rightmost column!
    pub rtl_columns: bool,
    pub cell_padding_x: f64,
    pub cell_padding_y: f64,
    pub default_text_height: f64,
    pub font: String,
    pub grid_color: CadTextColor,
    pub text_color: CadTextColor,
    pub cells: Vec<TableCellSpec>,
}

/// Evaluated 2D picture of an architectural schedule table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TablePicture {
    pub primitives: Vec<GeometryPrimitive2D>,
    pub cell_layouts: Vec<TextLayoutResult>,
    pub bounds: BoundingBox2D,
    pub substitutions: FontSubstitutionReport,
}

/// Generate the 2D grid lines and wrapped cell MTEXT layouts for a [`TableSpec`].
pub fn generate_table_picture(spec: &TableSpec, fonts: &FontRegistry) -> TablePicture {
    let num_rows = spec.row_heights.len();
    let num_cols = spec.col_widths.len();
    let total_w: f64 = spec.col_widths.iter().sum();
    let total_h: f64 = spec.row_heights.iter().sum();

    // Precompute column X intervals `[x_left, x_right]` for each logical column `0..num_cols`
    let mut col_x_bounds: Vec<(f64, f64)> = Vec::with_capacity(num_cols);
    if spec.rtl_columns {
        let mut x_right = spec.top_left[0] + total_w;
        for &w in &spec.col_widths {
            col_x_bounds.push((x_right - w, x_right));
            x_right -= w;
        }
    } else {
        let mut x_left = spec.top_left[0];
        for &w in &spec.col_widths {
            col_x_bounds.push((x_left, x_left + w));
            x_left += w;
        }
    }

    // Precompute row Y intervals `[y_bottom, y_top]` going downward from `top_left[1]`
    let mut row_y_bounds: Vec<(f64, f64)> = Vec::with_capacity(num_rows);
    let mut y_top = spec.top_left[1];
    for &h in &spec.row_heights {
        row_y_bounds.push((y_top - h, y_top));
        y_top -= h;
    }

    // Track merged interior boundaries so spanned cells suppress internal grid dividers!
    // `occupied[r][c]` stores the owner merge id.
    let mut owner = vec![vec![None::<usize>; num_cols]; num_rows];
    for (idx, cell) in spec.cells.iter().enumerate() {
        let r_end = (cell.row + cell.row_span.max(1)).min(num_rows);
        let c_end = (cell.col + cell.col_span.max(1)).min(num_cols);
        for row_slots in owner.iter_mut().take(r_end).skip(cell.row) {
            for slot in row_slots.iter_mut().take(c_end).skip(cell.col) {
                *slot = Some(idx);
            }
        }
    }

    let mut primitives = Vec::new();

    // Outer table border
    let x0 = spec.top_left[0];
    let x1 = spec.top_left[0] + total_w;
    let y1 = spec.top_left[1];
    let y0 = spec.top_left[1] - total_h;
    primitives.push(GeometryPrimitive2D::Polyline {
        points: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
        closed: true,
        color: spec.grid_color,
        role: PrimitiveRole::TableGrid,
    });

    // Horizontal interior dividers between row `r` and `r + 1`
    for r in 0..num_rows.saturating_sub(1) {
        let y_div = row_y_bounds[r].0;
        for c in 0..num_cols {
            let merged_across = owner[r][c].is_some() && owner[r][c] == owner[r + 1][c];
            if !merged_across {
                let (cx0, cx1) = col_x_bounds[c];
                primitives.push(GeometryPrimitive2D::Line {
                    start: [cx0, y_div],
                    end: [cx1, y_div],
                    color: spec.grid_color,
                    role: PrimitiveRole::TableGrid,
                });
            }
        }
    }

    // Vertical interior dividers between logical col `c` and `c + 1`
    for c in 0..num_cols.saturating_sub(1) {
        let x_div = if spec.rtl_columns {
            col_x_bounds[c].0
        } else {
            col_x_bounds[c].1
        };
        for r in 0..num_rows {
            let merged_across = owner[r][c].is_some() && owner[r][c] == owner[r][c + 1];
            if !merged_across {
                let (ry0, ry1) = row_y_bounds[r];
                primitives.push(GeometryPrimitive2D::Line {
                    start: [x_div, ry0],
                    end: [x_div, ry1],
                    color: spec.grid_color,
                    role: PrimitiveRole::TableGrid,
                });
            }
        }
    }

    // Lay out MTEXT inside every non-empty cell
    let mut cell_layouts = Vec::new();
    let mut substitutions = FontSubstitutionReport::new();
    let default_attach = if spec.rtl_columns {
        AttachmentPoint::MiddleRight
    } else {
        AttachmentPoint::MiddleLeft
    };

    for cell in &spec.cells {
        if cell.row >= num_rows || cell.col >= num_cols || cell.text.is_empty() {
            continue;
        }
        let r_last = (cell.row + cell.row_span.max(1) - 1).min(num_rows - 1);
        let c_last = (cell.col + cell.col_span.max(1) - 1).min(num_cols - 1);

        let cell_x_min = col_x_bounds[cell.col].0.min(col_x_bounds[c_last].0);
        let cell_x_max = col_x_bounds[cell.col].1.max(col_x_bounds[c_last].1);
        let cell_y_max = row_y_bounds[cell.row].1;
        let cell_y_min = row_y_bounds[r_last].0;

        let inner_w = (cell_x_max - cell_x_min - 2.0 * spec.cell_padding_x).max(0.1);
        let attach = cell.align.unwrap_or(default_attach);
        let (acol, arow) = attach.grid_coords();
        let ax = match acol {
            0 => cell_x_min + spec.cell_padding_x,
            1 => 0.5 * (cell_x_min + cell_x_max),
            _ => cell_x_max - spec.cell_padding_x,
        };
        let ay = match arow {
            0 => cell_y_max - spec.cell_padding_y,
            1 => 0.5 * (cell_y_min + cell_y_max),
            _ => cell_y_min + spec.cell_padding_y,
        };

        let params = MTextLayoutParams {
            insert_point: [ax, ay],
            nominal_height: cell.text_height.unwrap_or(spec.default_text_height),
            attachment: attach,
            reference_width: inner_w,
            default_font: spec.font.clone(),
            default_color: spec.text_color,
            ..Default::default()
        };
        let layout = layout_mtext(&cell.text, &params, fonts);
        for e in layout.substitutions.entries() {
            substitutions.record_substitution(&e.requested_font, e.matched_profile);
        }
        emit_layout_polylines(&layout, spec.text_color, &mut primitives);
        cell_layouts.push(layout);
    }

    let mut bounds = BoundingBox2D::empty();
    merge_primitives_into_bounds(&primitives, &mut bounds);
    TablePicture {
        primitives,
        cell_layouts,
        bounds: bounds.normalized_or_zero(),
        substitutions,
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn emit_extension_line(
    origin: [f64; 2],
    dim_pt: [f64; 2],
    style: &DimensionStyle,
    sc: f64,
    out: &mut Vec<GeometryPrimitive2D>,
) {
    let dx = dim_pt[0] - origin[0];
    let dy = dim_pt[1] - origin[1];
    let dist = dx.hypot(dy);
    if dist < 1e-9 {
        return;
    }
    let u = [dx / dist, dy / dist];
    let exo = (style.ext_line_offset * sc).min(dist);
    let exe = style.ext_line_extend * sc;
    let start = [origin[0] + u[0] * exo, origin[1] + u[1] * exo];
    let end = [dim_pt[0] + u[0] * exe, dim_pt[1] + u[1] * exe];
    out.push(GeometryPrimitive2D::Line {
        start,
        end,
        color: style.line_color,
        role: PrimitiveRole::ExtensionLine,
    });
}

fn emit_terminator(
    tip: [f64; 2],
    outward_dir: [f64; 2],
    style: &DimensionStyle,
    sc: f64,
    out: &mut Vec<GeometryPrimitive2D>,
) {
    let sz = style.arrow_size * sc;
    if sz <= 1e-9 {
        return;
    }
    let u = outward_dir;
    let n = [-u[1], u[0]];

    match style.terminator {
        TerminatorKind::ArchitecturalTick => {
            // 45° slash centered at `tip`
            let half = 0.5 * sz;
            let d = [
                (u[0] + n[0]) * std::f64::consts::FRAC_1_SQRT_2,
                (u[1] + n[1]) * std::f64::consts::FRAC_1_SQRT_2,
            ];
            out.push(GeometryPrimitive2D::Line {
                start: [tip[0] - d[0] * half, tip[1] - d[1] * half],
                end: [tip[0] + d[0] * half, tip[1] + d[1] * half],
                color: style.line_color,
                role: PrimitiveRole::Terminator,
            });
        }
        TerminatorKind::ClosedFilled => {
            let base = [tip[0] - u[0] * sz, tip[1] - u[1] * sz];
            let hw = sz / 6.0;
            let p_left = [base[0] + n[0] * hw, base[1] + n[1] * hw];
            let p_right = [base[0] - n[0] * hw, base[1] - n[1] * hw];
            out.push(GeometryPrimitive2D::FilledPolygon {
                points: vec![tip, p_left, p_right],
                color: style.line_color,
                role: PrimitiveRole::Terminator,
            });
        }
        TerminatorKind::OpenArrow => {
            let base = [tip[0] - u[0] * sz, tip[1] - u[1] * sz];
            let hw = sz / 5.0;
            let p_left = [base[0] + n[0] * hw, base[1] + n[1] * hw];
            let p_right = [base[0] - n[0] * hw, base[1] - n[1] * hw];
            out.push(GeometryPrimitive2D::Polyline {
                points: vec![p_left, tip, p_right],
                closed: false,
                color: style.line_color,
                role: PrimitiveRole::Terminator,
            });
        }
        TerminatorKind::Dot => {
            let r = 0.25 * sz;
            let pts: Vec<[f64; 2]> = (0..12)
                .map(|i| {
                    let a = (i as f64 / 12.0) * TAU;
                    [tip[0] + r * a.cos(), tip[1] + r * a.sin()]
                })
                .collect();
            out.push(GeometryPrimitive2D::FilledPolygon {
                points: pts,
                color: style.line_color,
                role: PrimitiveRole::Terminator,
            });
        }
        TerminatorKind::None => {}
    }
}

fn emit_center_mark(
    center: [f64; 2],
    style: &DimensionStyle,
    sc: f64,
    out: &mut Vec<GeometryPrimitive2D>,
) {
    let cm = style.center_mark_size * sc;
    if cm <= 0.0 {
        return;
    }
    out.push(GeometryPrimitive2D::Line {
        start: [center[0] - cm, center[1]],
        end: [center[0] + cm, center[1]],
        color: style.line_color,
        role: PrimitiveRole::CenterMark,
    });
    out.push(GeometryPrimitive2D::Line {
        start: [center[0], center[1] - cm],
        end: [center[0], center[1] + cm],
        color: style.line_color,
        role: PrimitiveRole::CenterMark,
    });
}

fn place_dim_mtext(
    mtext_str: &str,
    anchor: [f64; 2],
    height: f64,
    rotation_deg: f64,
    attachment: AttachmentPoint,
    style: &DimensionStyle,
    fonts: &FontRegistry,
) -> TextLayoutResult {
    let params = MTextLayoutParams {
        insert_point: anchor,
        nominal_height: height,
        rotation_deg,
        attachment,
        reference_width: 0.0,
        line_spacing_factor: 1.0,
        default_font: style.font.clone(),
        style_name: Some(style.name.clone()),
        default_width_factor: 1.0,
        default_color: style.text_color,
        transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        from_dos862: false,
    };
    layout_mtext(mtext_str, &params, fonts)
}

fn append_text_strokes_and_layout(
    layout: TextLayoutResult,
    color: CadTextColor,
    pic: &mut DimensionPicture,
) {
    for entry in layout.substitutions.entries() {
        pic.substitutions
            .record_substitution(&entry.requested_font, entry.matched_profile);
    }
    emit_layout_polylines(&layout, color, &mut pic.primitives);
    pic.text_layouts.push(layout);
}

fn emit_layout_polylines(
    layout: &TextLayoutResult,
    color: CadTextColor,
    out: &mut Vec<GeometryPrimitive2D>,
) {
    for line in &layout.lines {
        for glyph in &line.glyphs {
            for poly in &glyph.polylines {
                if poly.len() == 2 {
                    out.push(GeometryPrimitive2D::Line {
                        start: poly[0],
                        end: poly[1],
                        color,
                        role: PrimitiveRole::TextStroke,
                    });
                } else if poly.len() > 2 {
                    out.push(GeometryPrimitive2D::Polyline {
                        points: poly.clone(),
                        closed: false,
                        color,
                        role: PrimitiveRole::TextStroke,
                    });
                }
            }
        }
        for dec in &line.decorations {
            out.push(GeometryPrimitive2D::Line {
                start: dec.start,
                end: dec.end,
                color: dec.color,
                role: PrimitiveRole::TextStroke,
            });
        }
    }
}

fn recompute_picture_bounds(pic: &mut DimensionPicture) {
    let mut bounds = BoundingBox2D::empty();
    merge_primitives_into_bounds(&pic.primitives, &mut bounds);
    for l in &pic.text_layouts {
        bounds.merge(&l.bounds);
    }
    pic.bounds = bounds.normalized_or_zero();
}

fn merge_primitives_into_bounds(prims: &[GeometryPrimitive2D], bounds: &mut BoundingBox2D) {
    for p in prims {
        match p {
            GeometryPrimitive2D::Line { start, end, .. } => {
                bounds.include_point(*start);
                bounds.include_point(*end);
            }
            GeometryPrimitive2D::Arc {
                center,
                radius,
                start_angle_rad,
                sweep_angle_rad,
                ..
            } => {
                let steps = 16usize;
                for i in 0..=steps {
                    let a = start_angle_rad + sweep_angle_rad * (i as f64 / steps as f64);
                    bounds.include_point([
                        center[0] + radius * a.cos(),
                        center[1] + radius * a.sin(),
                    ]);
                }
            }
            GeometryPrimitive2D::Polyline { points, .. }
            | GeometryPrimitive2D::FilledPolygon { points, .. } => {
                for &pt in points {
                    bounds.include_point(pt);
                }
            }
        }
    }
}

fn normalize_readable_angle_deg(deg: f64) -> f64 {
    let mut a = deg % 360.0;
    if a <= -180.0 {
        a += 360.0;
    } else if a > 180.0 {
        a -= 360.0;
    }
    if a > 90.0 {
        a -= 180.0;
    } else if a <= -90.0 {
        a += 180.0;
    }
    a
}

fn wrap_pos_angle(rad: f64) -> f64 {
    let mut a = rad % TAU;
    if a < 0.0 {
        a += TAU;
    }
    if a < 1e-12 {
        TAU
    } else {
        a
    }
}
