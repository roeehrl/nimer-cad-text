//! SHX Binary Shape / Font / Unifont / Bigfont Parser & 15-Opcode Vector Stroke Virtual Machine.
//!
//! Compiled `.shx` files store vector shapes and stroke fonts in four binary container formats:
//! - `shapes 1.0` and `shapes 1.1` (8-bit character / shape codes `0..=255` or `1..=65535`)
//! - `unifont 1.0` (16-bit Unicode code points)
//! - `bigfont 1.0` (multi-byte CJK / extended regional character codes with escape ranges)
//!
//! Inside every glyph or shape record, geometry is encoded as compact bytecode comprising
//! control opcodes `0x00..=0x0E` and 16-compass vector nibbles `0x10..=0xFF`.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

/// Magic file headers found at byte 0 of compiled `.shx` files.
const HEADER_SHAPES_1_0: &[u8] = b"AutoCAD-86 shapes 1.0\r\n\x1a";
const HEADER_SHAPES_1_1: &[u8] = b"AutoCAD-86 shapes 1.1\r\n\x1a";
const HEADER_UNIFONT_1_0: &[u8] = b"AutoCAD-86 unifont 1.0\r\n\x1a";
const HEADER_BIGFONT_1_0: &[u8] = b"AutoCAD-86 bigfont 1.0\r\n\x1a";

/// Container variant of a compiled `.shx` binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShxKind {
    Shapes10,
    Shapes11,
    Unifont10,
    Bigfont10,
}

/// Font-level metric header extracted from shape `0` (when the `.shx` defines a text font).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShxFontMetrics {
    pub title: String,
    /// Capital letter ascent in internal SHX grid units.
    pub above: f64,
    /// Maximum descender depth below baseline in internal SHX grid units.
    pub below: f64,
    /// `0` = horizontal only, `2` = dual horizontal & vertical orientation (`0x0E` supported).
    pub modes: u8,
    /// Whether this is an extended bigfont with explicit cell height & width.
    pub is_extended_bigfont: bool,
    pub cell_width: Option<f64>,
}

impl Default for ShxFontMetrics {
    fn default() -> Self {
        Self {
            title: String::new(),
            above: 21.0,
            below: 7.0,
            modes: 0,
            is_extended_bigfont: false,
            cell_width: None,
        }
    }
}

/// One compiled shape / glyph entry inside an [`ShxFont`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShxShapeDef {
    pub code: u32,
    pub name: String,
    pub bytecode: Vec<u8>,
}

/// Parsed compiled `.shx` font or shape file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShxFont {
    pub kind: ShxKind,
    pub metrics: ShxFontMetrics,
    /// Multi-byte lead-byte escape ranges `(start_byte, end_byte)` for `Bigfont10`.
    pub bigfont_escape_ranges: Vec<(u8, u8)>,
    shapes: HashMap<u32, ShxShapeDef>,
}

/// Exact 2D geometric stroke primitive emitted by the SHX interpreter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StrokePrimitive {
    Segment {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        center: [f64; 2],
        radius: f64,
        /// Start angle in radians (`[-PI, PI]` or `[0, 2*PI]`).
        start_angle_rad: f64,
        /// Signed sweep angle in radians (`> 0` counter-clockwise, `< 0` clockwise).
        sweep_angle_rad: f64,
    },
}

/// Axis-aligned 2D bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoundingBox2D {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl BoundingBox2D {
    pub fn empty() -> Self {
        Self {
            min: [f64::INFINITY, f64::INFINITY],
            max: [f64::NEG_INFINITY, f64::NEG_INFINITY],
        }
    }

    pub fn is_valid(&self) -> bool {
        self.min[0] <= self.max[0] && self.min[1] <= self.max[1]
    }

    pub fn include_point(&mut self, p: [f64; 2]) {
        self.min[0] = self.min[0].min(p[0]);
        self.min[1] = self.min[1].min(p[1]);
        self.max[0] = self.max[0].max(p[0]);
        self.max[1] = self.max[1].max(p[1]);
    }

    pub fn merge(&mut self, other: &BoundingBox2D) {
        if other.is_valid() {
            self.include_point(other.min);
            self.include_point(other.max);
        }
    }

    pub fn width(&self) -> f64 {
        if self.is_valid() {
            self.max[0] - self.min[0]
        } else {
            0.0
        }
    }

    pub fn height(&self) -> f64 {
        if self.is_valid() {
            self.max[1] - self.min[1]
        } else {
            0.0
        }
    }

    pub fn normalized_or_zero(self) -> Self {
        if self.is_valid() {
            self
        } else {
            Self {
                min: [0.0, 0.0],
                max: [0.0, 0.0],
            }
        }
    }
}

/// Options controlling SHX glyph evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShxEvalOptions {
    /// Target capital height in drawing units (scales internal grid `1.0 / metrics.above * target_height`).
    pub target_height: f64,
    /// Horizontal width factor (`1.0` = nominal).
    pub width_factor: f64,
    /// Oblique (italic slant) angle in radians (`x' = x + y * tan(oblique_rad)`).
    pub oblique_rad: f64,
    /// Execute `0x0E` vertical-only instructions (`true` = vertical text orientation).
    pub vertical: bool,
    /// Number of segments per full circle (`2*PI`) when flattening arcs to polylines.
    pub arc_segments_per_circle: usize,
}

impl Default for ShxEvalOptions {
    fn default() -> Self {
        Self {
            target_height: 1.0,
            width_factor: 1.0,
            oblique_rad: 0.0,
            vertical: false,
            arc_segments_per_circle: 32,
        }
    }
}

/// Output of evaluating a single SHX shape or glyph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShxGlyphGeometry {
    pub code: u32,
    pub primitives: Vec<StrokePrimitive>,
    /// Connected open/closed polylines ready for GPU line batching or PDF stroke emission.
    pub polylines: Vec<Vec<[f64; 2]>>,
    /// Final pen position `(advance_x, advance_y)` after evaluating the glyph.
    pub advance: [f64; 2],
    pub bounds: BoundingBox2D,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShxError {
    InvalidHeader,
    UnexpectedEof(&'static str),
    ShapeNotFound(u32),
    StackUnderflow,
    StackOverflow,
    MaxRecursionExceeded,
}

impl std::fmt::Display for ShxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShxError::InvalidHeader => write!(f, "unrecognized .shx file header signature"),
            ShxError::UnexpectedEof(ctx) => {
                write!(f, "unexpected end of .shx file while reading {ctx}")
            }
            ShxError::ShapeNotFound(c) => write!(f, "shape/glyph code {c:#X} not found in .shx"),
            ShxError::StackUnderflow => write!(f, "SHX opcode 0x06 pop on empty position stack"),
            ShxError::StackOverflow => {
                write!(f, "SHX opcode 0x05 push exceeded maximum stack depth (64)")
            }
            ShxError::MaxRecursionExceeded => write!(
                f,
                "SHX opcode 0x07 subshape exceeded maximum nesting depth (16)"
            ),
        }
    }
}

impl std::error::Error for ShxError {}

impl ShxFont {
    /// Parse a compiled `.shx` file (`shapes 1.0`, `1.1`, `unifont 1.0`, or `bigfont 1.0`).
    pub fn parse(bytes: &[u8]) -> Result<Self, ShxError> {
        if bytes.starts_with(HEADER_SHAPES_1_0) {
            Self::parse_shapes(bytes, HEADER_SHAPES_1_0.len(), ShxKind::Shapes10)
        } else if bytes.starts_with(HEADER_SHAPES_1_1) {
            Self::parse_shapes(bytes, HEADER_SHAPES_1_1.len(), ShxKind::Shapes11)
        } else if bytes.starts_with(HEADER_UNIFONT_1_0) {
            Self::parse_unifont(bytes, HEADER_UNIFONT_1_0.len())
        } else if bytes.starts_with(HEADER_BIGFONT_1_0) {
            Self::parse_bigfont(bytes, HEADER_BIGFONT_1_0.len())
        } else {
            Err(ShxError::InvalidHeader)
        }
    }

    /// Construct a clean-room `Shapes11` binary `.shx` byte buffer from definitions (useful for
    /// custom vector shape libraries and deterministic opcode tests).
    pub fn compile_shapes_1_1(
        metrics: Option<&ShxFontMetrics>,
        entries: &[(u16, &str, &[u8])],
    ) -> Vec<u8> {
        let mut all_entries: Vec<(u16, Vec<u8>)> = Vec::new();
        if let Some(m) = metrics {
            let mut def0 = Vec::new();
            def0.extend_from_slice(m.title.as_bytes());
            def0.push(0);
            def0.push(m.above.round().clamp(1.0, 255.0) as u8);
            def0.push(m.below.round().clamp(0.0, 255.0) as u8);
            def0.push(m.modes);
            def0.push(0);
            all_entries.push((0, def0));
        }
        for &(code, name, bc) in entries {
            let mut payload = Vec::with_capacity(name.len() + 1 + bc.len());
            payload.extend_from_slice(name.as_bytes());
            payload.push(0);
            payload.extend_from_slice(bc);
            if bc.last().copied() != Some(0x00) {
                payload.push(0x00);
            }
            all_entries.push((code, payload));
        }

        let start_code = all_entries.iter().map(|e| e.0).min().unwrap_or(0);
        let end_code = all_entries.iter().map(|e| e.0).max().unwrap_or(0);
        let count = all_entries.len() as u16;

        let mut out = Vec::new();
        out.extend_from_slice(HEADER_SHAPES_1_1);
        out.extend_from_slice(&start_code.to_le_bytes());
        out.extend_from_slice(&end_code.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        for (code, payload) in &all_entries {
            out.extend_from_slice(&code.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        }
        for (_, payload) in &all_entries {
            out.extend_from_slice(payload);
        }
        out
    }

    /// Construct a clean-room `Unifont 1.0` binary `.shx` byte buffer.
    pub fn compile_unifont_1_0(
        metrics: &ShxFontMetrics,
        entries: &[(u16, &str, &[u8])],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(HEADER_UNIFONT_1_0);
        let count = entries.len() as u32;
        out.extend_from_slice(&count.to_le_bytes());

        let mut hdr = Vec::new();
        hdr.extend_from_slice(metrics.title.as_bytes());
        hdr.push(0);
        hdr.push(metrics.above.round().clamp(1.0, 255.0) as u8);
        hdr.push(metrics.below.round().clamp(0.0, 255.0) as u8);
        hdr.push(metrics.modes);
        hdr.push(0); // Unicode encoding marker
        hdr.push(0); // Embedded font type
        hdr.push(0);
        out.extend_from_slice(&(hdr.len() as u16).to_le_bytes());
        out.extend_from_slice(&hdr);

        for &(code, name, bc) in entries {
            let mut payload = Vec::with_capacity(name.len() + 1 + bc.len());
            payload.extend_from_slice(name.as_bytes());
            payload.push(0);
            payload.extend_from_slice(bc);
            if bc.last().copied() != Some(0x00) {
                payload.push(0x00);
            }
            out.extend_from_slice(&code.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
            out.extend_from_slice(&payload);
        }
        out
    }

    pub fn has_glyph(&self, code: u32) -> bool {
        self.shapes.contains_key(&code)
    }

    pub fn glyph_codes(&self) -> Vec<u32> {
        let mut codes: Vec<u32> = self.shapes.keys().copied().collect();
        codes.sort_unstable();
        codes
    }

    pub fn shape_def(&self, code: u32) -> Option<&ShxShapeDef> {
        self.shapes.get(&code)
    }

    /// Evaluate a single glyph/shape code through the 15-opcode SHX virtual machine.
    pub fn evaluate_glyph(
        &self,
        code: u32,
        opts: &ShxEvalOptions,
    ) -> Result<ShxGlyphGeometry, ShxError> {
        let base_units = if self.metrics.above > 0.0 {
            self.metrics.above
        } else {
            21.0
        };
        let unit_scale = opts.target_height / base_units;
        let oblique_tan = opts.oblique_rad.tan();

        let mut vm = ShxVm {
            font: self,
            opts: *opts,
            x: 0.0,
            y: 0.0,
            scale: unit_scale,
            pen_down: true,
            stack: Vec::new(),
            primitives: Vec::new(),
            polylines: Vec::new(),
            current_poly: Vec::new(),
        };

        vm.exec_shape(code, 0)?;
        vm.flush_polyline();

        // Apply width_factor and oblique shear to all emitted primitives and polylines
        let xf = |p: [f64; 2]| -> [f64; 2] {
            let sx = p[0] * opts.width_factor + p[1] * oblique_tan;
            [sx, p[1]]
        };

        let mut bounds = BoundingBox2D::empty();
        let polylines: Vec<Vec<[f64; 2]>> = vm
            .polylines
            .into_iter()
            .map(|poly| {
                poly.into_iter()
                    .map(|pt| {
                        let t = xf(pt);
                        bounds.include_point(t);
                        t
                    })
                    .collect()
            })
            .collect();

        let primitives: Vec<StrokePrimitive> = vm
            .primitives
            .into_iter()
            .map(|prim| match prim {
                StrokePrimitive::Segment { start, end } => StrokePrimitive::Segment {
                    start: xf(start),
                    end: xf(end),
                },
                StrokePrimitive::Arc {
                    center,
                    radius,
                    start_angle_rad,
                    sweep_angle_rad,
                } => {
                    // When width_factor == 1.0 and oblique == 0.0, keep true circular arc parameters;
                    // under shear/anisotropic scale, polylines hold the exact sheared curve while arc center scales.
                    StrokePrimitive::Arc {
                        center: xf(center),
                        radius: radius * opts.width_factor,
                        start_angle_rad,
                        sweep_angle_rad,
                    }
                }
            })
            .collect();

        let advance = [vm.x * opts.width_factor, vm.y];

        Ok(ShxGlyphGeometry {
            code,
            primitives,
            polylines,
            advance,
            bounds: bounds.normalized_or_zero(),
        })
    }

    fn parse_shapes(bytes: &[u8], mut pos: usize, kind: ShxKind) -> Result<Self, ShxError> {
        let _start_code = read_u16_le(bytes, &mut pos, "shapes start_code")?;
        let _end_code = read_u16_le(bytes, &mut pos, "shapes end_code")?;
        let num_entries = read_u16_le(bytes, &mut pos, "shapes num_entries")? as usize;

        let mut dir = Vec::with_capacity(num_entries);
        for _ in 0..num_entries {
            let shape_num = read_u16_le(bytes, &mut pos, "directory shape_num")?;
            let byte_len = read_u16_le(bytes, &mut pos, "directory byte_len")? as usize;
            dir.push((shape_num, byte_len));
        }

        let mut metrics = ShxFontMetrics::default();
        let mut shapes = HashMap::with_capacity(num_entries);

        for (shape_num, byte_len) in dir {
            if pos + byte_len > bytes.len() {
                return Err(ShxError::UnexpectedEof("shape record payload"));
            }
            let record = &bytes[pos..pos + byte_len];
            pos += byte_len;

            let (name, rest) = split_cstring(record);
            if shape_num == 0 && rest.len() >= 3 {
                metrics.title = name;
                metrics.above = (rest[0] as f64).max(1.0);
                metrics.below = rest[1] as f64;
                metrics.modes = rest[2];
            } else {
                shapes.insert(
                    shape_num as u32,
                    ShxShapeDef {
                        code: shape_num as u32,
                        name,
                        bytecode: rest.to_vec(),
                    },
                );
            }
        }

        Ok(Self {
            kind,
            metrics,
            bigfont_escape_ranges: Vec::new(),
            shapes,
        })
    }

    fn parse_unifont(bytes: &[u8], mut pos: usize) -> Result<Self, ShxError> {
        let num_entries = read_u32_le(bytes, &mut pos, "unifont num_entries")? as usize;
        let hdr_len = read_u16_le(bytes, &mut pos, "unifont header_len")? as usize;
        if pos + hdr_len > bytes.len() {
            return Err(ShxError::UnexpectedEof("unifont header block"));
        }
        let hdr_block = &bytes[pos..pos + hdr_len];
        pos += hdr_len;

        let mut metrics = ShxFontMetrics::default();
        let (title, rest) = split_cstring(hdr_block);
        metrics.title = title;
        if rest.len() >= 3 {
            metrics.above = (rest[0] as f64).max(1.0);
            metrics.below = rest[1] as f64;
            metrics.modes = rest[2];
        }

        let mut shapes = HashMap::with_capacity(num_entries.min(65536));
        for _ in 0..num_entries {
            if pos >= bytes.len() {
                break;
            }
            let code = read_u16_le(bytes, &mut pos, "unifont glyph code")? as u32;
            let byte_len = read_u16_le(bytes, &mut pos, "unifont glyph len")? as usize;
            if pos + byte_len > bytes.len() {
                return Err(ShxError::UnexpectedEof("unifont glyph payload"));
            }
            let record = &bytes[pos..pos + byte_len];
            pos += byte_len;
            let (name, bc) = split_cstring(record);
            shapes.insert(
                code,
                ShxShapeDef {
                    code,
                    name,
                    bytecode: bc.to_vec(),
                },
            );
        }

        Ok(Self {
            kind: ShxKind::Unifont10,
            metrics,
            bigfont_escape_ranges: Vec::new(),
            shapes,
        })
    }

    fn parse_bigfont(bytes: &[u8], mut pos: usize) -> Result<Self, ShxError> {
        let num_entries = read_u16_le(bytes, &mut pos, "bigfont num_entries")? as usize;
        let num_ranges = read_u16_le(bytes, &mut pos, "bigfont num_ranges")? as usize;
        let mut ranges = Vec::with_capacity(num_ranges);
        for _ in 0..num_ranges {
            let start_b = read_u16_le(bytes, &mut pos, "bigfont range start")? as u8;
            let end_b = read_u16_le(bytes, &mut pos, "bigfont range end")? as u8;
            ranges.push((start_b, end_b));
        }

        let mut dir = Vec::with_capacity(num_entries);
        for _ in 0..num_entries {
            let char_code = read_u16_le(bytes, &mut pos, "bigfont char_code")?;
            let byte_len = read_u16_le(bytes, &mut pos, "bigfont byte_len")? as usize;
            let offset = read_u32_le(bytes, &mut pos, "bigfont offset")? as usize;
            dir.push((char_code, byte_len, offset));
        }

        let mut metrics = ShxFontMetrics::default();
        let mut shapes = HashMap::with_capacity(num_entries);

        for (char_code, byte_len, offset) in dir {
            if byte_len == 0 || offset == 0 {
                continue;
            }
            if offset + byte_len > bytes.len() {
                return Err(ShxError::UnexpectedEof("bigfont glyph data"));
            }
            let record = &bytes[offset..offset + byte_len];
            let (name, rest) = split_cstring(record);
            if char_code == 0 {
                metrics.title = name;
                if rest.len() >= 5 && rest[1] == 0 {
                    // Extended bigfont: height, 0, below, width, modes
                    metrics.above = (rest[0] as f64).max(1.0);
                    metrics.below = rest[2] as f64;
                    metrics.cell_width = Some(rest[3] as f64);
                    metrics.modes = rest[4];
                    metrics.is_extended_bigfont = true;
                } else if rest.len() >= 4 {
                    metrics.above = (rest[0] as f64).max(1.0);
                    metrics.below = rest[1] as f64;
                    metrics.modes = rest[2];
                }
            } else {
                shapes.insert(
                    char_code as u32,
                    ShxShapeDef {
                        code: char_code as u32,
                        name,
                        bytecode: rest.to_vec(),
                    },
                );
            }
        }

        Ok(Self {
            kind: ShxKind::Bigfont10,
            metrics,
            bigfont_escape_ranges: ranges,
            shapes,
        })
    }
}

struct ShxVm<'a> {
    font: &'a ShxFont,
    opts: ShxEvalOptions,
    x: f64,
    y: f64,
    scale: f64,
    pen_down: bool,
    stack: Vec<(f64, f64)>,
    primitives: Vec<StrokePrimitive>,
    polylines: Vec<Vec<[f64; 2]>>,
    current_poly: Vec<[f64; 2]>,
}

impl<'a> ShxVm<'a> {
    fn flush_polyline(&mut self) {
        if self.current_poly.len() >= 2 {
            self.polylines.push(std::mem::take(&mut self.current_poly));
        } else {
            self.current_poly.clear();
        }
    }

    fn move_or_draw_line(&mut self, nx: f64, ny: f64) {
        let sx = self.x;
        let sy = self.y;
        self.x = nx;
        self.y = ny;

        if self.pen_down {
            if (nx - sx).abs() > 1e-12 || (ny - sy).abs() > 1e-12 {
                self.primitives.push(StrokePrimitive::Segment {
                    start: [sx, sy],
                    end: [nx, ny],
                });
                if self.current_poly.is_empty() {
                    self.current_poly.push([sx, sy]);
                }
                self.current_poly.push([nx, ny]);
            }
        } else {
            self.flush_polyline();
        }
    }

    fn move_or_draw_arc(&mut self, center: [f64; 2], radius: f64, start_angle: f64, sweep: f64) {
        let end_angle = start_angle + sweep;
        let nx = center[0] + radius * end_angle.cos();
        let ny = center[1] + radius * end_angle.sin();

        if self.pen_down && radius > 1e-12 && sweep.abs() > 1e-12 {
            self.primitives.push(StrokePrimitive::Arc {
                center,
                radius,
                start_angle_rad: start_angle,
                sweep_angle_rad: sweep,
            });

            if self.current_poly.is_empty() {
                self.current_poly.push([self.x, self.y]);
            }
            let steps = (((sweep.abs() / TAU) * (self.opts.arc_segments_per_circle as f64)).ceil()
                as usize)
                .max(2);
            for step in 1..=steps {
                let t = (step as f64) / (steps as f64);
                let ang = start_angle + sweep * t;
                self.current_poly.push([
                    center[0] + radius * ang.cos(),
                    center[1] + radius * ang.sin(),
                ]);
            }
        } else if !self.pen_down {
            self.flush_polyline();
        }

        self.x = nx;
        self.y = ny;
    }

    fn draw_bulge_segment(&mut self, dx: f64, dy: f64, bulge_i8: i8) {
        let nx = self.x + dx;
        let ny = self.y + dy;
        if bulge_i8 == 0 || (dx.abs() < 1e-12 && dy.abs() < 1e-12) {
            self.move_or_draw_line(nx, ny);
            return;
        }
        // SHX bulge byte in [-127, 127] represents b = tan(theta / 4) = bulge / 127.0
        let b = (bulge_i8 as f64) / 127.0;
        let sweep = 4.0 * b.atan(); // signed central angle (>0 CCW, <0 CW)
        let chord = dx.hypot(dy);
        let half_sweep = sweep * 0.5;
        let sin_half = half_sweep.sin();
        if sin_half.abs() < 1e-12 {
            self.move_or_draw_line(nx, ny);
            return;
        }
        let radius = (chord * 0.5) / sin_half.abs();
        let mid_x = (self.x + nx) * 0.5;
        let mid_y = (self.y + ny) * 0.5;
        // Unit normal to chord (left of chord for CCW b > 0)
        let ux = -dy / chord;
        let uy = dx / chord;
        // Signed distance from chord midpoint to center: d = (chord / 2) * cot(sweep / 2)
        // Note: when |sweep| < PI, cot(sweep/2) has same sign as b; when |sweep| > PI, center crosses chord.
        let cot_half = half_sweep.cos() / sin_half;
        let dist = (chord * 0.5) * cot_half;
        let cx = mid_x + ux * dist;
        let cy = mid_y + uy * dist;
        let start_angle = (self.y - cy).atan2(self.x - cx);

        self.move_or_draw_arc([cx, cy], radius, start_angle, sweep);
        // Snap exact endpoint to avoid floating-point drift on glyph advance
        self.x = nx;
        self.y = ny;
        if let Some(last) = self.current_poly.last_mut() {
            *last = [nx, ny];
        }
    }

    fn exec_shape(&mut self, code: u32, depth: usize) -> Result<(), ShxError> {
        if depth > 16 {
            return Err(ShxError::MaxRecursionExceeded);
        }
        let def = self
            .font
            .shapes
            .get(&code)
            .ok_or(ShxError::ShapeNotFound(code))?;
        let bc = &def.bytecode;
        let mut pc = 0usize;
        let mut skip_next = false;

        while pc < bc.len() {
            let op = bc[pc];
            pc += 1;

            if skip_next {
                skip_next = false;
                self.skip_instruction(op, bc, &mut pc)?;
                continue;
            }

            match op {
                // 0x00: End of shape definition
                0x00 => break,
                // 0x01: Activate draw mode (pen down)
                0x01 => {
                    self.pen_down = true;
                }
                // 0x02: Deactivate draw mode (pen up)
                0x02 => {
                    self.pen_down = false;
                    self.flush_polyline();
                }
                // 0x03: Divide vector lengths by next byte
                0x03 => {
                    let factor = read_u8(bc, &mut pc, "opcode 0x03 divisor")?;
                    if factor != 0 {
                        self.scale /= factor as f64;
                    }
                }
                // 0x04: Multiply vector lengths by next byte
                0x04 => {
                    let factor = read_u8(bc, &mut pc, "opcode 0x04 multiplier")?;
                    if factor != 0 {
                        self.scale *= factor as f64;
                    }
                }
                // 0x05: Push current location onto stack
                0x05 => {
                    if self.stack.len() >= 64 {
                        return Err(ShxError::StackOverflow);
                    }
                    self.stack.push((self.x, self.y));
                }
                // 0x06: Pop current location from stack (jumps without drawing a stroke)
                0x06 => {
                    let (px, py) = self.stack.pop().ok_or(ShxError::StackUnderflow)?;
                    self.flush_polyline();
                    self.x = px;
                    self.y = py;
                }
                // 0x07: Draw subshape
                0x07 => {
                    match self.font.kind {
                        ShxKind::Unifont10 => {
                            let hi = read_u8(bc, &mut pc, "unifont subshape hi")? as u32;
                            let lo = read_u8(bc, &mut pc, "unifont subshape lo")? as u32;
                            let sub_code = (hi << 8) | lo;
                            self.exec_shape(sub_code, depth + 1)?;
                        }
                        ShxKind::Bigfont10 if self.font.metrics.is_extended_bigfont => {
                            let first = read_u8(bc, &mut pc, "bigfont subshape lead")?;
                            if first == 0 {
                                // Extended bigfont subshape: code(2 BE), origin_x, origin_y, width, height
                                let hi = read_u8(bc, &mut pc, "ext subshape hi")? as u32;
                                let lo = read_u8(bc, &mut pc, "ext subshape lo")? as u32;
                                let ox =
                                    read_u8(bc, &mut pc, "ext subshape ox")? as f64 * self.scale;
                                let oy =
                                    read_u8(bc, &mut pc, "ext subshape oy")? as f64 * self.scale;
                                let _w = read_u8(bc, &mut pc, "ext subshape w")?;
                                let h = read_u8(bc, &mut pc, "ext subshape h")? as f64;
                                let saved_pos = (self.x, self.y);
                                let saved_scale = self.scale;
                                self.flush_polyline();
                                self.x += ox;
                                self.y += oy;
                                if h > 0.0 && self.font.metrics.above > 0.0 {
                                    self.scale *= h / self.font.metrics.above;
                                }
                                let sub_code = (hi << 8) | lo;
                                self.exec_shape(sub_code, depth + 1)?;
                                self.scale = saved_scale;
                                self.x = saved_pos.0;
                                self.y = saved_pos.1;
                            } else {
                                self.exec_shape(first as u32, depth + 1)?;
                            }
                        }
                        _ => {
                            let sub = read_u8(bc, &mut pc, "subshape number")? as u32;
                            self.exec_shape(sub, depth + 1)?;
                        }
                    }
                }
                // 0x08: X-Y displacement (dx: i8, dy: i8)
                0x08 => {
                    let dx = read_i8(bc, &mut pc, "opcode 0x08 dx")? as f64 * self.scale;
                    let dy = read_i8(bc, &mut pc, "opcode 0x08 dy")? as f64 * self.scale;
                    self.move_or_draw_line(self.x + dx, self.y + dy);
                }
                // 0x09: Multiple X-Y displacements terminated by (0, 0)
                0x09 => loop {
                    let dx_b = read_i8(bc, &mut pc, "opcode 0x09 dx")?;
                    let dy_b = read_i8(bc, &mut pc, "opcode 0x09 dy")?;
                    if dx_b == 0 && dy_b == 0 {
                        break;
                    }
                    let dx = (dx_b as f64) * self.scale;
                    let dy = (dy_b as f64) * self.scale;
                    self.move_or_draw_line(self.x + dx, self.y + dy);
                },
                // 0x0A: Octant arc (radius, [-]0SC)
                0x0A => {
                    let r_raw = read_u8(bc, &mut pc, "opcode 0x0A radius")? as f64;
                    let spec = read_u8(bc, &mut pc, "opcode 0x0A octant spec")?;
                    let clockwise = (spec & 0x80) != 0;
                    let start_octant = ((spec >> 4) & 0x07) as f64;
                    let octant_span_raw = spec & 0x07;
                    let octant_span = if octant_span_raw == 0 {
                        8.0
                    } else {
                        octant_span_raw as f64
                    };

                    let radius = r_raw * self.scale;
                    let oct_angle = PI * 0.25; // 45 degrees
                    let start_angle = start_octant * oct_angle;
                    let sweep = if clockwise {
                        -octant_span * oct_angle
                    } else {
                        octant_span * oct_angle
                    };
                    let cx = self.x - radius * start_angle.cos();
                    let cy = self.y - radius * start_angle.sin();
                    self.move_or_draw_arc([cx, cy], radius, start_angle, sweep);
                }
                // 0x0B: Fractional arc (start_offset, end_offset, high_radius, low_radius, [-]0SC)
                0x0B => {
                    let start_offset = read_u8(bc, &mut pc, "opcode 0x0B start_offset")? as f64;
                    let end_offset = read_u8(bc, &mut pc, "opcode 0x0B end_offset")? as f64;
                    let high_r = read_u8(bc, &mut pc, "opcode 0x0B high_radius")? as u16;
                    let low_r = read_u8(bc, &mut pc, "opcode 0x0B low_radius")? as u16;
                    let spec = read_u8(bc, &mut pc, "opcode 0x0B octant spec")?;

                    let clockwise = (spec & 0x80) != 0;
                    let start_octant = ((spec >> 4) & 0x07) as f64;
                    let octant_span_raw = spec & 0x07;
                    let octant_span = if octant_span_raw == 0 {
                        8.0
                    } else {
                        octant_span_raw as f64
                    };

                    let radius = (((high_r << 8) | low_r) as f64) * self.scale;
                    let oct_angle = PI * 0.25;
                    let frac_unit = oct_angle / 256.0;
                    let sign = if clockwise { -1.0 } else { 1.0 };

                    let start_angle = start_octant * oct_angle + sign * start_offset * frac_unit;
                    let span_octs = if end_offset == 0.0 {
                        octant_span * oct_angle - start_offset * frac_unit
                    } else {
                        (octant_span - 1.0).max(0.0) * oct_angle
                            + (end_offset - start_offset) * frac_unit
                    };
                    let sweep = sign * span_octs;
                    let cx = self.x - radius * start_angle.cos();
                    let cy = self.y - radius * start_angle.sin();
                    self.move_or_draw_arc([cx, cy], radius, start_angle, sweep);
                }
                // 0x0C: Bulge-specified arc (dx: i8, dy: i8, bulge: i8)
                0x0C => {
                    let dx = read_i8(bc, &mut pc, "opcode 0x0C dx")? as f64 * self.scale;
                    let dy = read_i8(bc, &mut pc, "opcode 0x0C dy")? as f64 * self.scale;
                    let bulge = read_i8(bc, &mut pc, "opcode 0x0C bulge")?;
                    self.draw_bulge_segment(dx, dy, bulge);
                }
                // 0x0D: Multiple bulge-specified arcs terminated by (0, 0)
                0x0D => loop {
                    let dx_b = read_i8(bc, &mut pc, "opcode 0x0D dx")?;
                    let dy_b = read_i8(bc, &mut pc, "opcode 0x0D dy")?;
                    if dx_b == 0 && dy_b == 0 {
                        break;
                    }
                    let bulge = read_i8(bc, &mut pc, "opcode 0x0D bulge")?;
                    let dx = (dx_b as f64) * self.scale;
                    let dy = (dy_b as f64) * self.scale;
                    self.draw_bulge_segment(dx, dy, bulge);
                },
                // 0x0E: Process next command only if vertical text orientation is active
                0x0E => {
                    if !self.opts.vertical {
                        skip_next = true;
                    }
                }
                // 0x0F: Reserved / no-op in legacy shape files
                0x0F => {}
                // 0x10..=0xFF: Standard 16-compass vector byte (high nibble = length 1..15, low nibble = dir 0..15)
                vec_byte => {
                    let len = ((vec_byte >> 4) & 0x0F) as f64 * self.scale;
                    let dir = vec_byte & 0x0F;
                    let (ux, uy) = compass_direction_16(dir);
                    self.move_or_draw_line(self.x + len * ux, self.y + len * uy);
                }
            }
        }
        Ok(())
    }

    fn skip_instruction(&self, op: u8, bc: &[u8], pc: &mut usize) -> Result<(), ShxError> {
        match op {
            0x00 | 0x01 | 0x02 | 0x05 | 0x06 | 0x0E | 0x0F | 0x10..=0xFF => {}
            0x03 | 0x04 => {
                let _ = read_u8(bc, pc, "skip 0x03/0x04")?;
            }
            0x07 => match self.font.kind {
                ShxKind::Unifont10 => {
                    let _ = read_u8(bc, pc, "skip unifont subshape hi")?;
                    let _ = read_u8(bc, pc, "skip unifont subshape lo")?;
                }
                ShxKind::Bigfont10 if self.font.metrics.is_extended_bigfont => {
                    let first = read_u8(bc, pc, "skip ext bigfont subshape")?;
                    if first == 0 {
                        for _ in 0..6 {
                            let _ = read_u8(bc, pc, "skip ext bigfont subshape arg")?;
                        }
                    }
                }
                _ => {
                    let _ = read_u8(bc, pc, "skip subshape")?;
                }
            },
            0x08 | 0x0A => {
                let _ = read_u8(bc, pc, "skip 2-byte arg 1")?;
                let _ = read_u8(bc, pc, "skip 2-byte arg 2")?;
            }
            0x09 => loop {
                let a = read_i8(bc, pc, "skip 0x09 dx")?;
                let b = read_i8(bc, pc, "skip 0x09 dy")?;
                if a == 0 && b == 0 {
                    break;
                }
            },
            0x0B => {
                for _ in 0..5 {
                    let _ = read_u8(bc, pc, "skip 0x0B arg")?;
                }
            }
            0x0C => {
                for _ in 0..3 {
                    let _ = read_u8(bc, pc, "skip 0x0C arg")?;
                }
            }
            0x0D => loop {
                let a = read_i8(bc, pc, "skip 0x0D dx")?;
                let b = read_i8(bc, pc, "skip 0x0D dy")?;
                if a == 0 && b == 0 {
                    break;
                }
                let _ = read_i8(bc, pc, "skip 0x0D bulge")?;
            },
        }
        Ok(())
    }
}

/// Exact 16-compass direction grid vectors used by SHX nibbles `0x0..=0xF`.
#[inline]
pub fn compass_direction_16(dir: u8) -> (f64, f64) {
    match dir & 0x0F {
        0x0 => (1.0, 0.0),
        0x1 => (1.0, 0.5),
        0x2 => (1.0, 1.0),
        0x3 => (0.5, 1.0),
        0x4 => (0.0, 1.0),
        0x5 => (-0.5, 1.0),
        0x6 => (-1.0, 1.0),
        0x7 => (-1.0, 0.5),
        0x8 => (-1.0, 0.0),
        0x9 => (-1.0, -0.5),
        0xA => (-1.0, -1.0),
        0xB => (-0.5, -1.0),
        0xC => (0.0, -1.0),
        0xD => (0.5, -1.0),
        0xE => (1.0, -1.0),
        0xF => (1.0, -0.5),
        _ => unreachable!(),
    }
}

fn split_cstring(buf: &[u8]) -> (String, &[u8]) {
    if let Some(nul_idx) = buf.iter().position(|&b| b == 0) {
        let name = String::from_utf8_lossy(&buf[..nul_idx]).into_owned();
        (name, &buf[nul_idx + 1..])
    } else {
        (String::new(), buf)
    }
}

fn read_u8(buf: &[u8], pos: &mut usize, ctx: &'static str) -> Result<u8, ShxError> {
    if *pos >= buf.len() {
        return Err(ShxError::UnexpectedEof(ctx));
    }
    let v = buf[*pos];
    *pos += 1;
    Ok(v)
}

fn read_i8(buf: &[u8], pos: &mut usize, ctx: &'static str) -> Result<i8, ShxError> {
    Ok(read_u8(buf, pos, ctx)? as i8)
}

fn read_u16_le(buf: &[u8], pos: &mut usize, ctx: &'static str) -> Result<u16, ShxError> {
    if *pos + 2 > buf.len() {
        return Err(ShxError::UnexpectedEof(ctx));
    }
    let v = u16::from_le_bytes([buf[*pos], buf[*pos + 1]]);
    *pos += 2;
    Ok(v)
}

fn read_u32_le(buf: &[u8], pos: &mut usize, ctx: &'static str) -> Result<u32, ShxError> {
    if *pos + 4 > buf.len() {
        return Err(ShxError::UnexpectedEof(ctx));
    }
    let v = u32::from_le_bytes([buf[*pos], buf[*pos + 1], buf[*pos + 2], buf[*pos + 3]]);
    *pos += 4;
    Ok(v)
}
