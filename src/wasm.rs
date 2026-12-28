//! Coarse JavaScript <-> WebAssembly boundary (`wasm-bindgen`).
//!
//! Designed per `DESIGN.md` §1 & `ENGINE_SPEC.md` §3: callers send a coarse JSON command or
//! byte buffer and receive either a structured JSON payload or a flat `Float32Array` segment
//! buffer ready for direct WebGPU / WebGL2 upload.
//!
//! Input JSON objects are decoded from a single `serde_json::Value` parser pass (avoiding
//! `#[serde(tag = ...)]` `ContentDeserializer` bloat in WebAssembly), while outputs serialize
//! directly via `serde_json::to_string`.

use crate::bidi::{detect_hebrew_order, HebrewStyleContext};
use crate::dimension::{
    generate_dimension_picture, generate_leader_picture, generate_multileader_picture,
    generate_table_picture, BubbleShape, DimensionSpec, DimensionStyle, LeaderSpec,
    MultiLeaderContent, MultiLeaderSpec, TableCellSpec, TableSpec, TerminatorKind, ToleranceMode,
};
use crate::encoding::{CodePageHint, EditableText};
use crate::mtext::{layout_mtext, AttachmentPoint, CadTextColor, FontRegistry, MTextLayoutParams};
use crate::shx::{ShxEvalOptions, ShxFont};
use serde::Serialize;
use serde_json::Value;
use wasm_bindgen::prelude::*;

#[inline(never)]
fn parse_json(s: &str) -> Result<Value, JsValue> {
    serde_json::from_str(s).map_err(|e| JsValue::from_str(&e.to_string()))
}

fn to_json<T: Serialize>(val: &T) -> Result<String, JsValue> {
    serde_json::to_string(val).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Crate version string exposed to JavaScript / WebWorkers.
#[wasm_bindgen]
pub fn wasm_engine_version() -> String {
    crate::ENGINE_VERSION.to_string()
}

/// Decode raw stored CAD bytes with an optional code page hint (`"auto"`, `"utf8"`, `"windows1255"`,
/// `"dos862"`, `"windows1252"`), returning JSON metadata + decoded UTF-8 string.
#[wasm_bindgen]
pub fn wasm_decode_text_bytes(bytes: &[u8], hint: Option<String>) -> Result<String, JsValue> {
    let cp_hint = match hint.as_deref().unwrap_or("auto") {
        "utf8" | "utf-8" => CodePageHint::Utf8,
        "windows1255" | "cp1255" => CodePageHint::Windows1255,
        "dos862" | "cp862" => CodePageHint::Dos862,
        "windows1252" | "cp1252" => CodePageHint::Windows1252,
        _ => CodePageHint::Auto,
    };
    let editable = EditableText::from_bytes(bytes, cp_hint);
    to_json(&editable)
}

/// Detect Hebrew storage convention (logical, visual RTL, keyboard-mapped SHX, or backward flag)
/// and return both `logical_text` and `visual_display_text` as JSON.
#[wasm_bindgen]
pub fn wasm_detect_hebrew(text: &str, context_json: Option<String>) -> Result<String, JsValue> {
    let ctx = match context_json {
        Some(s) if !s.trim().is_empty() => decode_hebrew_ctx(&parse_json(&s)?),
        _ => HebrewStyleContext::default(),
    };
    let res = detect_hebrew_order(text, &ctx);
    to_json(&res)
}

/// Lay out rich MTEXT and return the complete [`crate::mtext::TextLayoutResult`] as JSON.
#[wasm_bindgen]
pub fn wasm_layout_mtext(raw_mtext: &str, params_json: Option<String>) -> Result<String, JsValue> {
    let params = decode_opt_mtext_params(params_json)?;
    let registry = FontRegistry::new();
    let res = layout_mtext(raw_mtext, &params, &registry);
    to_json(&res)
}

/// Lay out rich MTEXT directly into a flat `[x0, y0, x1, y1, ...]` `Float32Array` segment buffer
/// for zero-overhead WebGPU / WebGL2 `DisplayList.lines_xy` batching.
#[wasm_bindgen]
pub fn wasm_layout_mtext_flat_f32(
    raw_mtext: &str,
    params_json: Option<String>,
) -> Result<Vec<f32>, JsValue> {
    let params = decode_opt_mtext_params(params_json)?;
    let registry = FontRegistry::new();
    let res = layout_mtext(raw_mtext, &params, &registry);

    let mut segments_f32 = Vec::new();
    for line in &res.lines {
        for g in &line.glyphs {
            for poly in &g.polylines {
                for w in poly.windows(2) {
                    segments_f32.push(w[0][0] as f32);
                    segments_f32.push(w[0][1] as f32);
                    segments_f32.push(w[1][0] as f32);
                    segments_f32.push(w[1][1] as f32);
                }
            }
        }
        for dec in &line.decorations {
            segments_f32.push(dec.start[0] as f32);
            segments_f32.push(dec.start[1] as f32);
            segments_f32.push(dec.end[0] as f32);
            segments_f32.push(dec.end[1] as f32);
        }
    }
    Ok(segments_f32)
}

/// Hit-test a 2D canvas click `(x, y)` against an MTEXT layout to position an HTML `<textarea>` caret.
#[wasm_bindgen]
pub fn wasm_caret_hit_test(
    raw_mtext: &str,
    params_json: Option<String>,
    x: f64,
    y: f64,
) -> Result<String, JsValue> {
    let params = decode_opt_mtext_params(params_json)?;
    let registry = FontRegistry::new();
    let res = layout_mtext(raw_mtext, &params, &registry);
    let hit = res.point_to_byte_offset([x, y]);
    to_json(&hit)
}

/// Compute the world-space caret rectangle for `plain_byte_offset` in an MTEXT layout.
#[wasm_bindgen]
pub fn wasm_caret_rect_for_offset(
    raw_mtext: &str,
    params_json: Option<String>,
    plain_byte_offset: usize,
) -> Result<String, JsValue> {
    let params = decode_opt_mtext_params(params_json)?;
    let registry = FontRegistry::new();
    let res = layout_mtext(raw_mtext, &params, &registry);
    let rect = res.byte_offset_to_caret_rect(plain_byte_offset);
    to_json(&rect)
}

/// Generate a 2D vector picture for a [`DimensionSpec`] serialized as JSON.
#[wasm_bindgen]
pub fn wasm_generate_dimension(
    spec_json: &str,
    style_json: Option<String>,
) -> Result<String, JsValue> {
    let spec = decode_dimension_spec(&parse_json(spec_json)?)?;
    let style = decode_opt_dim_style(style_json)?;
    let registry = FontRegistry::new();
    let pic = generate_dimension_picture(&spec, &style, &registry);
    to_json(&pic)
}

/// Generate a 2D vector picture for a [`LeaderSpec`] serialized as JSON.
#[wasm_bindgen]
pub fn wasm_generate_leader(
    spec_json: &str,
    style_json: Option<String>,
) -> Result<String, JsValue> {
    let spec = decode_leader_spec(&parse_json(spec_json)?);
    let style = decode_opt_dim_style(style_json)?;
    let registry = FontRegistry::new();
    let pic = generate_leader_picture(&spec, &style, &registry);
    to_json(&pic)
}

/// Generate a 2D vector picture for a [`MultiLeaderSpec`] serialized as JSON.
#[wasm_bindgen]
pub fn wasm_generate_multileader(
    spec_json: &str,
    style_json: Option<String>,
) -> Result<String, JsValue> {
    let spec = decode_multileader_spec(&parse_json(spec_json)?);
    let style = decode_opt_dim_style(style_json)?;
    let registry = FontRegistry::new();
    let pic = generate_multileader_picture(&spec, &style, &registry);
    to_json(&pic)
}

/// Generate a 2D vector picture for an architectural schedule [`TableSpec`] serialized as JSON.
#[wasm_bindgen]
pub fn wasm_generate_table(spec_json: &str) -> Result<String, JsValue> {
    let spec = decode_table_spec(&parse_json(spec_json)?);
    let registry = FontRegistry::new();
    let pic = generate_table_picture(&spec, &registry);
    to_json(&pic)
}

/// Parse a binary `.shx` buffer and evaluate `glyph_code` at `target_height`.
#[wasm_bindgen]
pub fn wasm_render_shx_glyph(
    shx_bytes: &[u8],
    glyph_code: u32,
    target_height: f64,
    vertical: bool,
) -> Result<String, JsValue> {
    let font = ShxFont::parse(shx_bytes).map_err(|e| JsValue::from_str(&e.to_string()))?;
    let opts = ShxEvalOptions {
        target_height,
        vertical,
        ..Default::default()
    };
    let geom = font
        .evaluate_glyph(glyph_code, &opts)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    to_json(&geom)
}

// ---------------------------------------------------------------------------
// Compact Value Decoders (shared across WASM entry points)
// ---------------------------------------------------------------------------

fn v_f64(v: &Value, key: &str, default: f64) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(default)
}

fn v_bool(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn v_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn v_pt2(v: &Value, key: &str) -> [f64; 2] {
    v.get(key).map(val_to_pt2).unwrap_or([0.0, 0.0])
}

fn val_to_pt2(v: &Value) -> [f64; 2] {
    if let Some(arr) = v.as_array() {
        if arr.len() >= 2 {
            return [
                arr[0].as_f64().unwrap_or(0.0),
                arr[1].as_f64().unwrap_or(0.0),
            ];
        }
    }
    [0.0, 0.0]
}

fn v_attach(s: &str) -> AttachmentPoint {
    match s {
        "top_center" => AttachmentPoint::TopCenter,
        "top_right" => AttachmentPoint::TopRight,
        "middle_left" => AttachmentPoint::MiddleLeft,
        "middle_center" => AttachmentPoint::MiddleCenter,
        "middle_right" => AttachmentPoint::MiddleRight,
        "bottom_left" => AttachmentPoint::BottomLeft,
        "bottom_center" => AttachmentPoint::BottomCenter,
        "bottom_right" => AttachmentPoint::BottomRight,
        _ => AttachmentPoint::TopLeft,
    }
}

fn v_color(v: &Value, key: &str, default: CadTextColor) -> CadTextColor {
    let Some(obj) = v.get(key) else {
        return default;
    };
    match obj.get("kind").and_then(Value::as_str).unwrap_or("") {
        "by_layer" => CadTextColor::ByLayer,
        "by_block" => CadTextColor::ByBlock,
        "aci" => CadTextColor::Aci(obj.get("value").and_then(Value::as_u64).unwrap_or(7) as u16),
        "true_color_rgb" => {
            if let Some(arr) = obj.get("value").and_then(Value::as_array) {
                if arr.len() >= 3 {
                    return CadTextColor::TrueColorRgb([
                        arr[0].as_u64().unwrap_or(0) as u8,
                        arr[1].as_u64().unwrap_or(0) as u8,
                        arr[2].as_u64().unwrap_or(0) as u8,
                    ]);
                }
            }
            default
        }
        _ => default,
    }
}

fn decode_hebrew_ctx(v: &Value) -> HebrewStyleContext {
    HebrewStyleContext {
        font_name: v_str(v, "font_name"),
        style_name: v_str(v, "style_name"),
        backward_flag: v_bool(v, "backward_flag", false),
        from_dos862: v_bool(v, "from_dos862", false),
    }
}

fn decode_opt_mtext_params(opt: Option<String>) -> Result<MTextLayoutParams, JsValue> {
    let Some(s) = opt else {
        return Ok(MTextLayoutParams::default());
    };
    if s.trim().is_empty() {
        return Ok(MTextLayoutParams::default());
    }
    let v = parse_json(&s)?;
    let d = MTextLayoutParams::default();
    let mut transform = d.transform;
    if let Some(arr) = v.get("transform").and_then(Value::as_array) {
        if arr.len() == 6 {
            for (dst, src) in transform.iter_mut().zip(arr.iter()) {
                *dst = src.as_f64().unwrap_or(0.0);
            }
        }
    }
    Ok(MTextLayoutParams {
        insert_point: v
            .get("insert_point")
            .map(val_to_pt2)
            .unwrap_or(d.insert_point),
        nominal_height: v_f64(&v, "nominal_height", d.nominal_height),
        rotation_deg: v_f64(&v, "rotation_deg", d.rotation_deg),
        attachment: v
            .get("attachment")
            .and_then(Value::as_str)
            .map(v_attach)
            .unwrap_or(d.attachment),
        reference_width: v_f64(&v, "reference_width", d.reference_width),
        line_spacing_factor: v_f64(&v, "line_spacing_factor", d.line_spacing_factor),
        default_font: v_str(&v, "default_font").unwrap_or(d.default_font),
        style_name: v_str(&v, "style_name"),
        default_width_factor: v_f64(&v, "default_width_factor", d.default_width_factor),
        default_color: v_color(&v, "default_color", d.default_color),
        transform,
        from_dos862: v_bool(&v, "from_dos862", d.from_dos862),
    })
}

fn decode_opt_dim_style(opt: Option<String>) -> Result<DimensionStyle, JsValue> {
    let Some(s) = opt else {
        return Ok(DimensionStyle::default());
    };
    if s.trim().is_empty() {
        return Ok(DimensionStyle::default());
    }
    let v = parse_json(&s)?;
    let d = DimensionStyle::default();
    let terminator = match v.get("terminator").and_then(Value::as_str).unwrap_or("") {
        "closed_filled" => TerminatorKind::ClosedFilled,
        "open_arrow" => TerminatorKind::OpenArrow,
        "dot" => TerminatorKind::Dot,
        "none" => TerminatorKind::None,
        _ => d.terminator,
    };
    let tolerance = if let Some(tol) = v.get("tolerance") {
        match tol.get("mode").and_then(Value::as_str).unwrap_or("none") {
            "symmetrical" => ToleranceMode::Symmetrical {
                value: v_f64(tol, "value", 0.0),
            },
            "deviation" => ToleranceMode::Deviation {
                upper: v_f64(tol, "upper", 0.0),
                lower: v_f64(tol, "lower", 0.0),
            },
            "limits" => ToleranceMode::Limits {
                upper: v_f64(tol, "upper", 0.0),
                lower: v_f64(tol, "lower", 0.0),
            },
            _ => ToleranceMode::None,
        }
    } else {
        d.tolerance
    };
    Ok(DimensionStyle {
        name: v_str(&v, "name").unwrap_or(d.name),
        text_height: v_f64(&v, "text_height", d.text_height),
        arrow_size: v_f64(&v, "arrow_size", d.arrow_size),
        terminator,
        ext_line_offset: v_f64(&v, "ext_line_offset", d.ext_line_offset),
        ext_line_extend: v_f64(&v, "ext_line_extend", d.ext_line_extend),
        text_gap: v_f64(&v, "text_gap", d.text_gap),
        text_above_line: v_bool(&v, "text_above_line", d.text_above_line),
        text_horizontal: v_bool(&v, "text_horizontal", d.text_horizontal),
        linear_scale_factor: v_f64(&v, "linear_scale_factor", d.linear_scale_factor),
        overall_scale: v_f64(&v, "overall_scale", d.overall_scale),
        decimal_places: v
            .get("decimal_places")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(d.decimal_places),
        decimal_separator: v
            .get("decimal_separator")
            .and_then(Value::as_str)
            .and_then(|s| s.chars().next())
            .unwrap_or(d.decimal_separator),
        suppress_trailing_zeros: v_bool(&v, "suppress_trailing_zeros", d.suppress_trailing_zeros),
        suppress_ext_line_1: v_bool(&v, "suppress_ext_line_1", d.suppress_ext_line_1),
        suppress_ext_line_2: v_bool(&v, "suppress_ext_line_2", d.suppress_ext_line_2),
        prefix: v_str(&v, "prefix").unwrap_or(d.prefix),
        suffix: v_str(&v, "suffix").unwrap_or(d.suffix),
        tolerance,
        center_mark_size: v_f64(&v, "center_mark_size", d.center_mark_size),
        font: v_str(&v, "font").unwrap_or(d.font),
        line_color: v_color(&v, "line_color", d.line_color),
        text_color: v_color(&v, "text_color", d.text_color),
    })
}

fn decode_dimension_spec(v: &Value) -> Result<DimensionSpec, JsValue> {
    let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
    let explicit_text = v_str(v, "explicit_text");
    let explicit_texts = || -> Vec<Option<String>> {
        v.get("explicit_texts")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    let pt_list = |key: &str| -> Vec<[f64; 2]> {
        v.get(key)
            .and_then(Value::as_array)
            .map(|arr| arr.iter().map(val_to_pt2).collect())
            .unwrap_or_default()
    };

    match kind {
        "linear" => Ok(DimensionSpec::Linear {
            p1: v_pt2(v, "p1"),
            p2: v_pt2(v, "p2"),
            dim_line_point: v_pt2(v, "dim_line_point"),
            angle_rad: v_f64(v, "angle_rad", 0.0),
            explicit_text,
        }),
        "aligned" => Ok(DimensionSpec::Aligned {
            p1: v_pt2(v, "p1"),
            p2: v_pt2(v, "p2"),
            dim_line_point: v_pt2(v, "dim_line_point"),
            explicit_text,
        }),
        "angular" => Ok(DimensionSpec::Angular {
            vertex: v_pt2(v, "vertex"),
            ray1_point: v_pt2(v, "ray1_point"),
            ray2_point: v_pt2(v, "ray2_point"),
            arc_point: v_pt2(v, "arc_point"),
            explicit_text,
        }),
        "radius" => Ok(DimensionSpec::Radius {
            center: v_pt2(v, "center"),
            chord_point: v_pt2(v, "chord_point"),
            leader_point: v
                .get("leader_point")
                .filter(|x| !x.is_null())
                .map(val_to_pt2),
            explicit_text,
        }),
        "diameter" => Ok(DimensionSpec::Diameter {
            chord_point1: v_pt2(v, "chord_point1"),
            chord_point2: v_pt2(v, "chord_point2"),
            leader_point: v
                .get("leader_point")
                .filter(|x| !x.is_null())
                .map(val_to_pt2),
            explicit_text,
        }),
        "arc_length" => Ok(DimensionSpec::ArcLength {
            center: v_pt2(v, "center"),
            radius: v_f64(v, "radius", 1.0),
            start_angle_rad: v_f64(v, "start_angle_rad", 0.0),
            end_angle_rad: v_f64(v, "end_angle_rad", 1.0),
            offset_radius: v_f64(v, "offset_radius", 2.0),
            explicit_text,
        }),
        "ordinate" => Ok(DimensionSpec::Ordinate {
            origin: v_pt2(v, "origin"),
            feature_point: v_pt2(v, "feature_point"),
            leader_endpoint: v_pt2(v, "leader_endpoint"),
            measure_x: v_bool(v, "measure_x", true),
            explicit_text,
        }),
        "jogged" => Ok(DimensionSpec::Jogged {
            true_center: v_pt2(v, "true_center"),
            center_override: v_pt2(v, "center_override"),
            chord_point: v_pt2(v, "chord_point"),
            jog_point: v_pt2(v, "jog_point"),
            explicit_text,
        }),
        "baseline" => Ok(DimensionSpec::Baseline {
            base_point: v_pt2(v, "base_point"),
            target_points: pt_list("target_points"),
            first_dim_line_point: v_pt2(v, "first_dim_line_point"),
            angle_rad: v_f64(v, "angle_rad", 0.0),
            baseline_spacing: v_f64(v, "baseline_spacing", 8.0),
            explicit_texts: explicit_texts(),
        }),
        "continuous" => Ok(DimensionSpec::Continuous {
            chain_points: pt_list("chain_points"),
            dim_line_point: v_pt2(v, "dim_line_point"),
            angle_rad: v_f64(v, "angle_rad", 0.0),
            explicit_texts: explicit_texts(),
        }),
        other => Err(JsValue::from_str(&format!(
            "unknown DimensionSpec kind '{other}'"
        ))),
    }
}

fn decode_leader_spec(v: &Value) -> LeaderSpec {
    let vertices = v
        .get("vertices")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(val_to_pt2).collect())
        .unwrap_or_default();
    LeaderSpec {
        vertices,
        add_landing_shoulder: v_bool(v, "add_landing_shoulder", true),
        landing_length: v_f64(v, "landing_length", 5.0),
        text: v_str(v, "text"),
        text_width: v_f64(v, "text_width", 0.0),
        box_frame: v_bool(v, "box_frame", false),
    }
}

fn decode_multileader_spec(v: &Value) -> MultiLeaderSpec {
    let branches = v
        .get("branches")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_array)
                .map(|b| b.iter().map(val_to_pt2).collect())
                .collect()
        })
        .unwrap_or_default();
    let content = if let Some(c) = v.get("content") {
        match c.get("kind").and_then(Value::as_str).unwrap_or("m_text") {
            "tag_bubble" => {
                let shape = match c.get("shape").and_then(Value::as_str).unwrap_or("circle") {
                    "hexagon" => BubbleShape::Hexagon,
                    "rectangle" => BubbleShape::Rectangle,
                    _ => BubbleShape::Circle,
                };
                MultiLeaderContent::TagBubble {
                    tag: v_str(c, "tag").unwrap_or_default(),
                    shape,
                    radius: v_f64(c, "radius", 5.0),
                }
            }
            _ => MultiLeaderContent::MText {
                text: v_str(c, "text").unwrap_or_default(),
                width: v_f64(c, "width", 0.0),
                frame: v_bool(c, "frame", false),
            },
        }
    } else {
        MultiLeaderContent::MText {
            text: String::new(),
            width: 0.0,
            frame: false,
        }
    };
    MultiLeaderSpec {
        branches,
        landing_point: v_pt2(v, "landing_point"),
        dogleg_length: v_f64(v, "dogleg_length", 5.0),
        dogleg_right: v_bool(v, "dogleg_right", true),
        content,
    }
}

fn decode_table_spec(v: &Value) -> TableSpec {
    let f64_vec = |key: &str| -> Vec<f64> {
        v.get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default()
    };
    let cells = v
        .get("cells")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|c| TableCellSpec {
                    row: c.get("row").and_then(Value::as_u64).unwrap_or(0) as usize,
                    col: c.get("col").and_then(Value::as_u64).unwrap_or(0) as usize,
                    row_span: c.get("row_span").and_then(Value::as_u64).unwrap_or(1) as usize,
                    col_span: c.get("col_span").and_then(Value::as_u64).unwrap_or(1) as usize,
                    text: v_str(c, "text").unwrap_or_default(),
                    text_height: c.get("text_height").and_then(Value::as_f64),
                    align: c.get("align").and_then(Value::as_str).map(v_attach),
                })
                .collect()
        })
        .unwrap_or_default();

    TableSpec {
        top_left: v_pt2(v, "top_left"),
        col_widths: f64_vec("col_widths"),
        row_heights: f64_vec("row_heights"),
        rtl_columns: v_bool(v, "rtl_columns", false),
        cell_padding_x: v_f64(v, "cell_padding_x", 2.0),
        cell_padding_y: v_f64(v, "cell_padding_y", 1.5),
        default_text_height: v_f64(v, "default_text_height", 2.5),
        font: v_str(v, "font").unwrap_or_else(|| "simplex.shx".to_string()),
        grid_color: v_color(v, "grid_color", CadTextColor::ByLayer),
        text_color: v_color(v, "text_color", CadTextColor::ByLayer),
        cells,
    }
}
