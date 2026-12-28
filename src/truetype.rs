//! Optional TrueType / OpenType Shaping (`rustybuzz`) & Glyph Outline / Mesh Extraction (`ttf-parser`).
//!
//! Both `rustybuzz` (MIT) and `ttf-parser` (MIT / Apache-2.0) are pure-Rust, permissive crates
//! that compile to `wasm32-unknown-unknown` with zero C dependencies.
//!
//! Given raw `.ttf` or `.otf` font bytes (such as Heebo), this module:
//! 1. Shapes logical runs (LTR or RTL Hebrew with diacritics, kerning, and OpenType features)
//!    into positioned glyph clusters scaled to CAD `cap_height`.
//! 2. Extracts exact quadratic/cubic Bezier glyph outlines, flattens them adaptively into closed
//!    2D polylines, and triangulates filled contours (including interior holes such as `ם`, `ס`,
//!    `O`, `8`, `B`) into `triangles_xy` ready for 2D/3D GPU rendering (`DisplayList`) and PDF plotting.

use crate::shx::BoundingBox2D;
#[cfg(feature = "shaping")]
use rustybuzz::{Direction, Face as BuzzFace, UnicodeBuffer};
use serde::{Deserialize, Serialize};
use ttf_parser::{Face as TtfFace, GlyphId, OutlineBuilder};

/// Exact vector outline command scaled to drawing units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OutlineVerb {
    MoveTo {
        p: [f64; 2],
    },
    LineTo {
        p: [f64; 2],
    },
    QuadTo {
        c: [f64; 2],
        p: [f64; 2],
    },
    CubicTo {
        c1: [f64; 2],
        c2: [f64; 2],
        p: [f64; 2],
    },
    Close,
}

/// Positioned, shaped TrueType glyph with outlines, flattened contours, and triangulated fill mesh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapedTtfGlyph {
    pub glyph_id: u16,
    /// Byte offset of the source character cluster in the shaped run string.
    pub cluster_byte_offset: usize,
    pub x_offset: f64,
    pub y_offset: f64,
    pub x_advance: f64,
    pub y_advance: f64,
    pub verbs: Vec<OutlineVerb>,
    /// Closed 2D contour rings in run-local coordinates (offset already applied).
    pub contours: Vec<Vec<[f64; 2]>>,
    /// Filled triangle vertices `[[x, y]; 3]` flattened as triples for GPU `DisplayList.triangles_xy`.
    pub triangles: Vec<[[f64; 2]; 3]>,
    pub bounds: BoundingBox2D,
}

/// Shaped TrueType run output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapedTtfRun {
    pub glyphs: Vec<ShapedTtfGlyph>,
    pub total_advance_x: f64,
    pub bounds: BoundingBox2D,
    /// Capital height ratio (`cap_height_units / units_per_em`, e.g. `0.711` for Heebo).
    pub cap_to_em_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrueTypeError {
    InvalidFontData,
}

impl std::fmt::Display for TrueTypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrueTypeError::InvalidFontData => {
                write!(f, "failed to parse TrueType/OpenType font face")
            }
        }
    }
}

impl std::error::Error for TrueTypeError {}

/// Options for TrueType shaping & outline extraction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrueTypeShapeOptions {
    /// CAD capital letter height in drawing units.
    pub cap_height: f64,
    /// Width factor (`1.0` = nominal).
    pub width_factor: f64,
    /// Tracking multiplier (`1.0` = nominal, `> 1.0` adds inter-glyph tracking).
    pub tracking: f64,
    /// Oblique slant angle in radians.
    pub oblique_rad: f64,
    /// Whether this run is right-to-left (`Direction::RightToLeft` vs `Direction::LeftToRight`).
    pub rtl: bool,
    /// Font collection face index (`0` for `.ttf`/`.otf`).
    pub face_index: u32,
    /// Curve flattening chord tolerance in fraction of `cap_height` (default `0.008`).
    pub flatten_tolerance_ratio: f64,
    /// Whether to compute filled 2D triangles (`triangles`) in addition to contours.
    pub triangulate: bool,
}

impl Default for TrueTypeShapeOptions {
    fn default() -> Self {
        Self {
            cap_height: 1.0,
            width_factor: 1.0,
            tracking: 1.0,
            oblique_rad: 0.0,
            rtl: false,
            face_index: 0,
            flatten_tolerance_ratio: 0.008,
            triangulate: true,
        }
    }
}

/// Shape `text` using `font_bytes` (`ttf-parser`, plus `rustybuzz` OpenType GSUB/GPOS when the
/// `shaping` feature is enabled), scaling font units so capital letters equal `opts.cap_height`.
pub fn shape_truetype_run(
    font_bytes: &[u8],
    text: &str,
    opts: &TrueTypeShapeOptions,
) -> Result<ShapedTtfRun, TrueTypeError> {
    let ttf_face =
        TtfFace::parse(font_bytes, opts.face_index).map_err(|_| TrueTypeError::InvalidFontData)?;

    let upem = (ttf_face.units_per_em() as f64).max(1.0);
    // CAD text height specifies the height of a capital letter ('H' / OS/2 sCapHeight), not the em square.
    let cap_units = ttf_face
        .capital_height()
        .filter(|&h| h > 0)
        .map(|h| h as f64)
        .or_else(|| {
            ttf_face
                .glyph_index('H')
                .and_then(|gid| ttf_face.glyph_bounding_box(gid))
                .filter(|bb| bb.y_max > 0)
                .map(|bb| bb.y_max as f64)
        })
        .unwrap_or_else(|| (ttf_face.ascender() as f64 * 0.75).max(upem * 0.711));

    let cap_to_em_ratio = cap_units / upem;
    let unit_scale_y = opts.cap_height / cap_units;
    let unit_scale_x = unit_scale_y * opts.width_factor;
    let oblique_tan = opts.oblique_rad.tan();
    let flat_tol = (opts.cap_height * opts.flatten_tolerance_ratio).max(1e-5);

    let raw_positioned = compute_glyph_positions(&ttf_face, font_bytes, text, opts)?;

    let mut pen_x = 0.0f64;
    let mut pen_y = 0.0f64;
    let mut shaped_glyphs = Vec::with_capacity(raw_positioned.len());
    let mut run_bounds = BoundingBox2D::empty();

    for item in raw_positioned {
        let gid = item.glyph_id;
        let x_off = item.x_offset_units * unit_scale_x;
        let y_off = item.y_offset_units * unit_scale_y;
        let x_adv = item.x_advance_units * unit_scale_x * opts.tracking;
        let y_adv = item.y_advance_units * unit_scale_y;

        let base_x = pen_x + x_off;
        let base_y = pen_y + y_off;

        let mut collector = TtfOutlineCollector {
            base_x,
            base_y,
            scale_x: unit_scale_x,
            scale_y: unit_scale_y,
            oblique_tan,
            verbs: Vec::new(),
        };
        let _ = ttf_face.outline_glyph(GlyphId(gid), &mut collector);

        let contours = flatten_verbs_to_contours(&collector.verbs, flat_tol);
        let mut glyph_bounds = BoundingBox2D::empty();
        for ring in &contours {
            for &pt in ring {
                glyph_bounds.include_point(pt);
            }
        }
        run_bounds.merge(&glyph_bounds);

        let triangles = if opts.triangulate && !contours.is_empty() {
            triangulate_glyph_contours(&contours)
        } else {
            Vec::new()
        };

        shaped_glyphs.push(ShapedTtfGlyph {
            glyph_id: gid,
            cluster_byte_offset: item.cluster,
            x_offset: base_x,
            y_offset: base_y,
            x_advance: x_adv,
            y_advance: y_adv,
            verbs: collector.verbs,
            contours,
            triangles,
            bounds: glyph_bounds.normalized_or_zero(),
        });

        pen_x += x_adv;
        pen_y += y_adv;
    }

    Ok(ShapedTtfRun {
        glyphs: shaped_glyphs,
        total_advance_x: pen_x,
        bounds: run_bounds.normalized_or_zero(),
        cap_to_em_ratio,
    })
}

struct RawGlyphPlacement {
    glyph_id: u16,
    cluster: usize,
    x_offset_units: f64,
    y_offset_units: f64,
    x_advance_units: f64,
    y_advance_units: f64,
}

#[cfg(feature = "shaping")]
fn compute_glyph_positions(
    _ttf_face: &TtfFace<'_>,
    font_bytes: &[u8],
    text: &str,
    opts: &TrueTypeShapeOptions,
) -> Result<Vec<RawGlyphPlacement>, TrueTypeError> {
    let buzz_face =
        BuzzFace::from_slice(font_bytes, opts.face_index).ok_or(TrueTypeError::InvalidFontData)?;
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.set_direction(if opts.rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    let output = rustybuzz::shape(&buzz_face, &[], buffer);
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();
    Ok(infos
        .iter()
        .zip(positions.iter())
        .map(|(info, pos)| RawGlyphPlacement {
            glyph_id: info.glyph_id as u16,
            cluster: info.cluster as usize,
            x_offset_units: pos.x_offset as f64,
            y_offset_units: pos.y_offset as f64,
            x_advance_units: pos.x_advance as f64,
            y_advance_units: pos.y_advance as f64,
        })
        .collect())
}

#[cfg(not(feature = "shaping"))]
fn compute_glyph_positions(
    ttf_face: &TtfFace<'_>,
    _font_bytes: &[u8],
    text: &str,
    opts: &TrueTypeShapeOptions,
) -> Result<Vec<RawGlyphPlacement>, TrueTypeError> {
    let mut chars: Vec<(usize, char)> = text.char_indices().collect();
    if opts.rtl {
        chars.reverse();
    }
    let mut out = Vec::with_capacity(chars.len());
    let mut prev_gid: Option<GlyphId> = None;

    for (byte_off, ch) in chars {
        let gid = ttf_face.glyph_index(ch).unwrap_or(GlyphId(0));
        // Apply horizontal kerning pair if `kern` table is present
        let mut kern_adjust = 0.0f64;
        if let Some(prev) = prev_gid {
            if let Some(kern) = ttf_face.tables().kern {
                for sub in kern.subtables {
                    if sub.horizontal && !sub.variable {
                        if let Some(k) = sub.glyphs_kerning(prev, gid) {
                            kern_adjust += k as f64;
                        }
                    }
                }
            }
        }
        if kern_adjust != 0.0 {
            if let Some(last) = out.last_mut() {
                let l: &mut RawGlyphPlacement = last;
                l.x_advance_units += kern_adjust;
            }
        }
        let adv = ttf_face
            .glyph_hor_advance(gid)
            .map(|a| a as f64)
            .unwrap_or_else(|| ttf_face.units_per_em() as f64 * 0.56);

        out.push(RawGlyphPlacement {
            glyph_id: gid.0,
            cluster: byte_off,
            x_offset_units: 0.0,
            y_offset_units: 0.0,
            x_advance_units: adv,
            y_advance_units: 0.0,
        });
        prev_gid = Some(gid);
    }
    Ok(out)
}

struct TtfOutlineCollector {
    base_x: f64,
    base_y: f64,
    scale_x: f64,
    scale_y: f64,
    oblique_tan: f64,
    verbs: Vec<OutlineVerb>,
}

impl TtfOutlineCollector {
    #[inline]
    fn map_pt(&self, x: f32, y: f32) -> [f64; 2] {
        let sy = self.base_y + (y as f64) * self.scale_y;
        let sx =
            self.base_x + (x as f64) * self.scale_x + (y as f64) * self.scale_y * self.oblique_tan;
        [sx, sy]
    }
}

impl OutlineBuilder for TtfOutlineCollector {
    fn move_to(&mut self, x: f32, y: f32) {
        self.verbs.push(OutlineVerb::MoveTo {
            p: self.map_pt(x, y),
        });
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.verbs.push(OutlineVerb::LineTo {
            p: self.map_pt(x, y),
        });
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.verbs.push(OutlineVerb::QuadTo {
            c: self.map_pt(x1, y1),
            p: self.map_pt(x, y),
        });
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.verbs.push(OutlineVerb::CubicTo {
            c1: self.map_pt(x1, y1),
            c2: self.map_pt(x2, y2),
            p: self.map_pt(x, y),
        });
    }

    fn close(&mut self) {
        self.verbs.push(OutlineVerb::Close);
    }
}

/// Flatten Bezier outline verbs into closed 2D polygonal rings within `tolerance`.
pub fn flatten_verbs_to_contours(verbs: &[OutlineVerb], tolerance: f64) -> Vec<Vec<[f64; 2]>> {
    let mut contours = Vec::new();
    let mut current: Vec<[f64; 2]> = Vec::new();
    let mut cur_pt = [0.0, 0.0];

    for &verb in verbs {
        match verb {
            OutlineVerb::MoveTo { p } => {
                if current.len() >= 3 {
                    dedup_closing_point(&mut current);
                    if current.len() >= 3 {
                        contours.push(std::mem::take(&mut current));
                    }
                }
                current.clear();
                current.push(p);
                cur_pt = p;
            }
            OutlineVerb::LineTo { p } => {
                push_distinct(&mut current, p);
                cur_pt = p;
            }
            OutlineVerb::QuadTo { c, p } => {
                flatten_quad(cur_pt, c, p, tolerance, 0, &mut current);
                cur_pt = p;
            }
            OutlineVerb::CubicTo { c1, c2, p } => {
                flatten_cubic(cur_pt, c1, c2, p, tolerance, 0, &mut current);
                cur_pt = p;
            }
            OutlineVerb::Close => {
                dedup_closing_point(&mut current);
                if current.len() >= 3 {
                    contours.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
        }
    }
    dedup_closing_point(&mut current);
    if current.len() >= 3 {
        contours.push(current);
    }
    contours
}

fn push_distinct(pts: &mut Vec<[f64; 2]>, p: [f64; 2]) {
    if let Some(&last) = pts.last() {
        if (last[0] - p[0]).hypot(last[1] - p[1]) <= 1e-9 {
            return;
        }
    }
    pts.push(p);
}

fn dedup_closing_point(pts: &mut Vec<[f64; 2]>) {
    while pts.len() >= 2 {
        let first = pts[0];
        let last = *pts.last().unwrap();
        if (first[0] - last[0]).hypot(first[1] - last[1]) <= 1e-8 {
            pts.pop();
        } else {
            break;
        }
    }
}

fn flatten_quad(
    p0: [f64; 2],
    c: [f64; 2],
    p1: [f64; 2],
    tol: f64,
    depth: u8,
    out: &mut Vec<[f64; 2]>,
) {
    // Midpoint deviation of quadratic Bezier from chord is 0.5 * |c - 0.5*(p0 + p1)|
    let mx = 0.5 * (p0[0] + p1[0]);
    let my = 0.5 * (p0[1] + p1[1]);
    let err = 0.5 * (c[0] - mx).hypot(c[1] - my);
    if err <= tol || depth >= 8 {
        push_distinct(out, p1);
        return;
    }
    let q0 = [0.5 * (p0[0] + c[0]), 0.5 * (p0[1] + c[1])];
    let q1 = [0.5 * (c[0] + p1[0]), 0.5 * (c[1] + p1[1])];
    let mid = [0.5 * (q0[0] + q1[0]), 0.5 * (q0[1] + q1[1])];
    flatten_quad(p0, q0, mid, tol, depth + 1, out);
    flatten_quad(mid, q1, p1, tol, depth + 1, out);
}

fn flatten_cubic(
    p0: [f64; 2],
    c1: [f64; 2],
    c2: [f64; 2],
    p1: [f64; 2],
    tol: f64,
    depth: u8,
    out: &mut Vec<[f64; 2]>,
) {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let len = dx.hypot(dy).max(1e-9);
    let d1 = ((c1[0] - p0[0]) * dy - (c1[1] - p0[1]) * dx).abs() / len;
    let d2 = ((c2[0] - p0[0]) * dy - (c2[1] - p0[1]) * dx).abs() / len;
    if d1.max(d2) <= tol || depth >= 8 {
        push_distinct(out, p1);
        return;
    }
    let p01 = [0.5 * (p0[0] + c1[0]), 0.5 * (p0[1] + c1[1])];
    let p12 = [0.5 * (c1[0] + c2[0]), 0.5 * (c1[1] + c2[1])];
    let p23 = [0.5 * (c2[0] + p1[0]), 0.5 * (c2[1] + p1[1])];
    let p012 = [0.5 * (p01[0] + p12[0]), 0.5 * (p01[1] + p12[1])];
    let p123 = [0.5 * (p12[0] + p23[0]), 0.5 * (p12[1] + p23[1])];
    let mid = [0.5 * (p012[0] + p123[0]), 0.5 * (p012[1] + p123[1])];
    flatten_cubic(p0, p01, p012, mid, tol, depth + 1, out);
    flatten_cubic(mid, p123, p23, p1, tol, depth + 1, out);
}

/// Clean-room polygon triangulator supporting multiple outer rings and interior holes
/// (via X-ray bridge-stitching + ear-clipping) for TrueType/OpenType glyph contours.
pub fn triangulate_glyph_contours(contours: &[Vec<[f64; 2]>]) -> Vec<[[f64; 2]; 3]> {
    if contours.is_empty() {
        return Vec::new();
    }

    // Classify rings into outer loops and holes using containment parity (even depth = outer, odd = hole),
    // which handles both TrueType (CW outer) and OpenType CFF (CCW outer) winding conventions seamlessly!
    let n = contours.len();
    let areas: Vec<f64> = contours.iter().map(|c| signed_area(c)).collect();
    let mut parents: Vec<Option<usize>> = vec![None; n];
    let mut depths: Vec<usize> = vec![0; n];

    for i in 0..n {
        if contours[i].len() < 3 || areas[i].abs() < 1e-12 {
            continue;
        }
        let sample = contours[i][0];
        let mut best_parent: Option<usize> = None;
        let mut best_area = f64::INFINITY;
        let mut depth = 0usize;
        for j in 0..n {
            if i == j || contours[j].len() < 3 {
                continue;
            }
            let aj = areas[j].abs();
            if aj > areas[i].abs() && point_in_ring(sample, &contours[j]) {
                depth += 1;
                if aj < best_area {
                    best_area = aj;
                    best_parent = Some(j);
                }
            }
        }
        depths[i] = depth;
        if depth % 2 == 1 {
            parents[i] = best_parent;
        }
    }

    let mut all_tris = Vec::new();

    for outer_idx in 0..n {
        if depths[outer_idx] % 2 != 0
            || contours[outer_idx].len() < 3
            || areas[outer_idx].abs() < 1e-12
        {
            continue;
        }
        // Normalize outer ring to CCW (positive signed area)
        let mut poly = contours[outer_idx].clone();
        if signed_area(&poly) < 0.0 {
            poly.reverse();
        }

        // Collect immediate holes of `outer_idx`, normalized to CW (negative signed area),
        // sorted from rightmost max-X descending for clean horizontal bridge insertion.
        let mut holes: Vec<Vec<[f64; 2]>> = (0..n)
            .filter(|&h| parents[h] == Some(outer_idx) && contours[h].len() >= 3)
            .map(|h| {
                let mut ring = contours[h].clone();
                if signed_area(&ring) > 0.0 {
                    ring.reverse();
                }
                ring
            })
            .collect();

        holes.sort_by(|a, b| {
            let max_a = a.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
            let max_b = b.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
            max_b
                .partial_cmp(&max_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        for hole in holes {
            stitch_hole_into_outer(&mut poly, &hole);
        }

        ear_clip_ccw(&poly, &mut all_tris);
    }

    all_tris
}

fn signed_area(ring: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum
}

fn point_in_ring(p: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let pi = ring[i];
        let pj = ring[j];
        if ((pi[1] > p[1]) != (pj[1] > p[1]))
            && (p[0] < (pj[0] - pi[0]) * (p[1] - pi[1]) / (pj[1] - pi[1]) + pi[0])
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn stitch_hole_into_outer(outer: &mut Vec<[f64; 2]>, hole: &[[f64; 2]]) {
    if outer.is_empty() || hole.is_empty() {
        return;
    }
    // Find rightmost vertex M of `hole`
    let (h_idx, &m_pt) = hole
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a[0].partial_cmp(&b[0]).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap();

    // Cast horizontal ray +X from m_pt to find closest visible vertex on `outer`
    let mut best_outer_idx = 0usize;
    let mut best_dist = f64::INFINITY;
    for (idx, &op) in outer.iter().enumerate() {
        if op[0] >= m_pt[0] - 1e-9 {
            let d = (op[0] - m_pt[0]).hypot(op[1] - m_pt[1]);
            if d < best_dist {
                best_dist = d;
                best_outer_idx = idx;
            }
        }
    }

    let bridge_outer_pt = outer[best_outer_idx];
    let mut merged = Vec::with_capacity(outer.len() + hole.len() + 2);
    merged.extend_from_slice(&outer[..=best_outer_idx]);
    for offset in 0..hole.len() {
        merged.push(hole[(h_idx + offset) % hole.len()]);
    }
    merged.push(m_pt);
    merged.push(bridge_outer_pt);
    if best_outer_idx + 1 < outer.len() {
        merged.extend_from_slice(&outer[best_outer_idx + 1..]);
    }
    *outer = merged;
}

fn ear_clip_ccw(poly: &[[f64; 2]], tris: &mut Vec<[[f64; 2]; 3]>) {
    if poly.len() < 3 {
        return;
    }
    let mut indices: Vec<usize> = (0..poly.len()).collect();
    let mut guard = poly.len() * poly.len() + 16;

    while indices.len() > 3 && guard > 0 {
        guard -= 1;
        let m = indices.len();
        let mut clipped = false;

        for i in 0..m {
            let prev = poly[indices[(i + m - 1) % m]];
            let curr = poly[indices[i]];
            let next = poly[indices[(i + 1) % m]];

            let cross = (curr[0] - prev[0]) * (next[1] - curr[1])
                - (curr[1] - prev[1]) * (next[0] - curr[0]);
            if cross <= 1e-12 {
                continue; // reflex or collinear vertex
            }

            let mut any_inside = false;
            for (k, &v_idx) in indices.iter().enumerate() {
                if k == (i + m - 1) % m || k == i || k == (i + 1) % m {
                    continue;
                }
                let pt = poly[v_idx];
                if (pt[0] - prev[0]).hypot(pt[1] - prev[1]) <= 1e-9
                    || (pt[0] - curr[0]).hypot(pt[1] - curr[1]) <= 1e-9
                    || (pt[0] - next[0]).hypot(pt[1] - next[1]) <= 1e-9
                {
                    continue;
                }
                if point_in_triangle_ccw(pt, prev, curr, next) {
                    any_inside = true;
                    break;
                }
            }

            if !any_inside {
                tris.push([prev, curr, next]);
                indices.remove(i);
                clipped = true;
                break;
            }
        }

        if !clipped {
            // Degenerate self-touching bridge edge: clip least-reflex convex candidate to guarantee termination
            let prev = poly[indices[0]];
            let curr = poly[indices[1]];
            let next = poly[indices[2]];
            if ((curr[0] - prev[0]) * (next[1] - curr[1])
                - (curr[1] - prev[1]) * (next[0] - curr[0]))
                .abs()
                > 1e-12
            {
                tris.push([prev, curr, next]);
            }
            indices.remove(1);
        }
    }

    if indices.len() == 3 {
        let a = poly[indices[0]];
        let b = poly[indices[1]];
        let c = poly[indices[2]];
        if ((b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0])).abs() > 1e-12 {
            tris.push([a, b, c]);
        }
    }
}

fn point_in_triangle_ccw(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let c1 = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let c2 = (c[0] - b[0]) * (p[1] - b[1]) - (c[1] - b[1]) * (p[0] - b[0]);
    let c3 = (a[0] - c[0]) * (p[1] - c[1]) - (a[1] - c[1]) * (p[0] - c[0]);
    c1 >= -1e-11 && c2 >= -1e-11 && c3 >= -1e-11
}
