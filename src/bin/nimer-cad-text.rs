//! CLI binary for `nimer-cad-text`.
//!
//! Subcommands (all supporting `--json`):
//! - `nimer-cad-text layout --text "<MTEXT>" [--height 2.5] [--width 0] [--rotation 0] [--attach top_left] [--font simplex.shx] [--hit-test X,Y] [--caret-offset N] [--json]`
//! - `nimer-cad-text dimension [--spec '<JSON>' | --stdin | --kind linear --p1 0,0 --p2 120,0 --at 60,15 --explicit-text "..."] [--style '<JSON>'] [--json]`
//! - `nimer-cad-text detect-hebrew --text "<TEXT>" [--hex-bytes "<HEX>"] [--font hebtxt.shx] [--style HEBREW] [--backward] [--dos862] [--json]`
//! - `nimer-cad-text shx-render [--shx <path.shx> --code 65 | --builtin "<TEXT>"] [--height 2.5] [--vertical] [--json]`

use nimer_cad_text::bidi::{detect_hebrew_order, HebrewStyleContext};
use nimer_cad_text::builtin_font::{render_builtin_glyph, FontWidthProfile};
use nimer_cad_text::dimension::{
    generate_dimension_picture, generate_leader_picture, generate_multileader_picture,
    generate_table_picture, DimensionSpec, DimensionStyle, LeaderSpec, MultiLeaderSpec, TableSpec,
};
use nimer_cad_text::encoding::{CodePageHint, EditableText};
use nimer_cad_text::mtext::{
    layout_mtext, layout_single_text, AttachmentPoint, FontRegistry, MTextLayoutParams,
    SingleTextLayoutParams,
};
use nimer_cad_text::shx::{ShxEvalOptions, ShxFont};
use serde::Serialize;
use std::env;
use std::fs;
use std::io::{self, Read};
use std::process;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return;
    }
    if matches!(args[0].as_str(), "-V" | "--version" | "version") {
        println!("nimer-cad-text {}", nimer_cad_text::ENGINE_VERSION);
        return;
    }

    let sub = args[0].as_str();
    let rest = &args[1..];
    let result = match sub {
        "layout" => cmd_layout(rest),
        "dimension" => cmd_dimension(rest),
        "detect-hebrew" => cmd_detect_hebrew(rest),
        "shx-render" => cmd_shx_render(rest),
        other => Err(format!(
            "unknown subcommand '{other}'. Expected one of: layout, dimension, detect-hebrew, shx-render"
        )),
    };

    if let Err(err) = result {
        eprintln!("error: {err}");
        process::exit(1);
    }
}

fn print_usage() {
    println!(
        "\
nimer-cad-text {} — CAD Text, SHX, Rich MTEXT, Hebrew BiDi & Dimension Picture Engine

USAGE:
  nimer-cad-text <SUBCOMMAND> [OPTIONS]

SUBCOMMANDS:
  layout         Lay out rich MTEXT or single-line TEXT into positioned glyphs & caret geometry
  dimension      Generate 2D vector geometry for dimensions, leaders, multileaders, or tables
  detect-hebrew  Detect logical vs visual-order or keyboard-mapped Hebrew & decode bytes
  shx-render     Execute binary .shx shape/font opcodes or render clean-room stroke glyphs

COMMON OPTIONS:
  --json         Emit structured JSON output
  --stdin        Read input text or JSON payload from standard input
  -h, --help     Print help information
  -V, --version  Print engine version",
        nimer_cad_text::ENGINE_VERSION
    );
}

fn cmd_layout(args: &[String]) -> Result<(), String> {
    let mut text: Option<String> = None;
    let mut use_stdin = false;
    let mut single = false;
    let mut json = false;
    let mut height = 2.5f64;
    let mut width = 0.0f64;
    let mut rotation = 0.0f64;
    let mut attach = AttachmentPoint::TopLeft;
    let mut font = "simplex.shx".to_string();
    let mut shx_path: Option<String> = None;
    #[cfg(feature = "truetype")]
    let mut ttf_path: Option<String> = None;
    let mut hit_test: Option<[f64; 2]> = None;
    let mut caret_offset: Option<usize> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--text" => {
                i += 1;
                text = Some(need_arg(args, i, "--text")?);
            }
            "--stdin" => use_stdin = true,
            "--single" => single = true,
            "--json" => json = true,
            "--height" => {
                i += 1;
                height = parse_f64(&need_arg(args, i, "--height")?, "--height")?;
            }
            "--width" => {
                i += 1;
                width = parse_f64(&need_arg(args, i, "--width")?, "--width")?;
            }
            "--rotation" => {
                i += 1;
                rotation = parse_f64(&need_arg(args, i, "--rotation")?, "--rotation")?;
            }
            "--attach" => {
                i += 1;
                attach = parse_attachment(&need_arg(args, i, "--attach")?)?;
            }
            "--font" => {
                i += 1;
                font = need_arg(args, i, "--font")?;
            }
            "--shx-file" => {
                i += 1;
                shx_path = Some(need_arg(args, i, "--shx-file")?);
            }
            #[cfg(feature = "truetype")]
            "--ttf-file" => {
                i += 1;
                ttf_path = Some(need_arg(args, i, "--ttf-file")?);
            }
            "--hit-test" => {
                i += 1;
                hit_test = Some(parse_point2(
                    &need_arg(args, i, "--hit-test")?,
                    "--hit-test",
                )?);
            }
            "--caret-offset" => {
                i += 1;
                caret_offset = Some(
                    need_arg(args, i, "--caret-offset")?
                        .parse::<usize>()
                        .map_err(|_| "invalid integer for --caret-offset".to_string())?,
                );
            }
            other => return Err(format!("unrecognized layout option '{other}'")),
        }
        i += 1;
    }

    let raw_input = if let Some(t) = text {
        t
    } else if use_stdin {
        read_stdin_string()?
    } else {
        return Err("layout requires --text <STRING> or --stdin".to_string());
    };

    let mut registry = FontRegistry::new();
    if let Some(p) = shx_path {
        let bytes = fs::read(&p).map_err(|e| format!("failed to read {p}: {e}"))?;
        let parsed = ShxFont::parse(&bytes).map_err(|e| format!("failed to parse {p}: {e}"))?;
        registry.register_shx(&font, parsed);
    }
    #[cfg(feature = "truetype")]
    if let Some(p) = ttf_path {
        let bytes = fs::read(&p).map_err(|e| format!("failed to read {p}: {e}"))?;
        registry.register_truetype(&font, bytes);
    }

    let editable = EditableText::from_raw_str(&raw_input);
    let layout = if single {
        let params = SingleTextLayoutParams {
            height,
            rotation_deg: rotation,
            font,
            ..Default::default()
        };
        layout_single_text(editable.raw_string(), &params, &registry)
    } else {
        let params = MTextLayoutParams {
            nominal_height: height,
            reference_width: width,
            rotation_deg: rotation,
            attachment: attach,
            default_font: font,
            ..Default::default()
        };
        layout_mtext(editable.raw_string(), &params, &registry)
    };

    #[derive(Serialize)]
    struct LayoutCliOutput {
        layout: nimer_cad_text::mtext::TextLayoutResult,
        #[serde(skip_serializing_if = "Option::is_none")]
        hit_test: Option<nimer_cad_text::mtext::CaretHit>,
        #[serde(skip_serializing_if = "Option::is_none")]
        caret_rect: Option<nimer_cad_text::mtext::CaretRect>,
    }

    let hit = hit_test.map(|pt| layout.point_to_byte_offset(pt));
    let crect = caret_offset.map(|off| layout.byte_offset_to_caret_rect(off));

    if json {
        let out = LayoutCliOutput {
            layout,
            hit_test: hit,
            caret_rect: crect,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        println!("Plain text: {:?}", layout.plain_text);
        println!(
            "Hebrew order: {:?} (visual_detected={}, confidence={:.2})",
            layout.hebrew_detection.order,
            layout.hebrew_detection.visual_order_detected,
            layout.hebrew_detection.confidence
        );
        println!(
            "Lines: {}, Bounds: [{:.3}, {:.3}] .. [{:.3}, {:.3}]",
            layout.lines.len(),
            layout.bounds.min[0],
            layout.bounds.min[1],
            layout.bounds.max[0],
            layout.bounds.max[1]
        );
        for line in &layout.lines {
            println!(
                "  Line {}: visual={:?} width={:.3} glyphs={}",
                line.line_index,
                line.visual_text,
                line.width,
                line.glyphs.len()
            );
        }
    }
    Ok(())
}

fn cmd_dimension(args: &[String]) -> Result<(), String> {
    let mut spec_arg: Option<String> = None;
    let mut style_arg: Option<String> = None;
    let mut entity_type = "dimension".to_string(); // dimension | leader | multileader | table
    let mut use_stdin = false;
    let mut json = false;

    // Convenience flags for quick CLI invocation without writing full JSON
    let mut kind: Option<String> = None;
    let mut p1: Option<[f64; 2]> = None;
    let mut p2: Option<[f64; 2]> = None;
    let mut at: Option<[f64; 2]> = None;
    let mut angle_deg = 0.0f64;
    let mut explicit_text: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--spec" => {
                i += 1;
                spec_arg = Some(load_inline_or_file(&need_arg(args, i, "--spec")?)?);
            }
            "--style" => {
                i += 1;
                style_arg = Some(load_inline_or_file(&need_arg(args, i, "--style")?)?);
            }
            "--entity" => {
                i += 1;
                entity_type = need_arg(args, i, "--entity")?;
            }
            "--stdin" => use_stdin = true,
            "--json" => json = true,
            "--kind" => {
                i += 1;
                kind = Some(need_arg(args, i, "--kind")?);
            }
            "--p1" => {
                i += 1;
                p1 = Some(parse_point2(&need_arg(args, i, "--p1")?, "--p1")?);
            }
            "--p2" => {
                i += 1;
                p2 = Some(parse_point2(&need_arg(args, i, "--p2")?, "--p2")?);
            }
            "--at" => {
                i += 1;
                at = Some(parse_point2(&need_arg(args, i, "--at")?, "--at")?);
            }
            "--angle-deg" => {
                i += 1;
                angle_deg = parse_f64(&need_arg(args, i, "--angle-deg")?, "--angle-deg")?;
            }
            "--explicit-text" => {
                i += 1;
                explicit_text = Some(need_arg(args, i, "--explicit-text")?);
            }
            other => return Err(format!("unrecognized dimension option '{other}'")),
        }
        i += 1;
    }

    let style: DimensionStyle = match style_arg {
        Some(s) => serde_json::from_str(&s).map_err(|e| format!("invalid --style JSON: {e}"))?,
        None => DimensionStyle::default(),
    };
    let registry = FontRegistry::new();

    if let Some(k) = kind {
        let pt1 = p1.unwrap_or([0.0, 0.0]);
        let pt2 = p2.unwrap_or([100.0, 0.0]);
        let dl = at.unwrap_or([50.0, 15.0]);
        let spec = match k.as_str() {
            "linear" => DimensionSpec::Linear {
                p1: pt1,
                p2: pt2,
                dim_line_point: dl,
                angle_rad: angle_deg.to_radians(),
                explicit_text,
            },
            "aligned" => DimensionSpec::Aligned {
                p1: pt1,
                p2: pt2,
                dim_line_point: dl,
                explicit_text,
            },
            "radius" => DimensionSpec::Radius {
                center: pt1,
                chord_point: pt2,
                leader_point: at,
                explicit_text,
            },
            "diameter" => DimensionSpec::Diameter {
                chord_point1: pt1,
                chord_point2: pt2,
                leader_point: at,
                explicit_text,
            },
            other => {
                return Err(format!(
                    "unsupported quick --kind '{other}'; pass --spec '<JSON>' for full 10 dimension types"
                ))
            }
        };
        let pic = generate_dimension_picture(&spec, &style, &registry);
        return print_dim_output(&pic, json);
    }

    let raw_spec = if let Some(s) = spec_arg {
        s
    } else if use_stdin {
        read_stdin_string()?
    } else {
        return Err("dimension requires --spec '<JSON>', --stdin, or --kind <linear|aligned|radius|diameter>".to_string());
    };

    match entity_type.as_str() {
        "dimension" => {
            let spec: DimensionSpec = serde_json::from_str(&raw_spec)
                .map_err(|e| format!("invalid DimensionSpec JSON: {e}"))?;
            let pic = generate_dimension_picture(&spec, &style, &registry);
            print_dim_output(&pic, json)
        }
        "leader" => {
            let spec: LeaderSpec = serde_json::from_str(&raw_spec)
                .map_err(|e| format!("invalid LeaderSpec JSON: {e}"))?;
            let pic = generate_leader_picture(&spec, &style, &registry);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&pic).map_err(|e| e.to_string())?
                );
            } else {
                println!("Leader primitives: {}", pic.primitives.len());
            }
            Ok(())
        }
        "multileader" => {
            let spec: MultiLeaderSpec = serde_json::from_str(&raw_spec)
                .map_err(|e| format!("invalid MultiLeaderSpec JSON: {e}"))?;
            let pic = generate_multileader_picture(&spec, &style, &registry);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&pic).map_err(|e| e.to_string())?
                );
            } else {
                println!("Multileader primitives: {}", pic.primitives.len());
            }
            Ok(())
        }
        "table" => {
            let spec: TableSpec = serde_json::from_str(&raw_spec)
                .map_err(|e| format!("invalid TableSpec JSON: {e}"))?;
            let pic = generate_table_picture(&spec, &registry);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&pic).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "Table grid & text primitives: {}, cells laid out: {}",
                    pic.primitives.len(),
                    pic.cell_layouts.len()
                );
            }
            Ok(())
        }
        other => Err(format!(
            "unknown --entity '{other}' (expected dimension, leader, multileader, or table)"
        )),
    }
}

fn print_dim_output(
    pic: &nimer_cad_text::dimension::DimensionPicture,
    json: bool,
) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(pic).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Measured: {:?} | Displayed: {:?} | Overridden flagged: {} | Primitives: {}",
            pic.measured_values,
            pic.displayed_texts,
            pic.overridden_text_flagged,
            pic.primitives.len()
        );
    }
    Ok(())
}

fn cmd_detect_hebrew(args: &[String]) -> Result<(), String> {
    let mut text: Option<String> = None;
    let mut hex_bytes: Option<String> = None;
    let mut use_stdin = false;
    let mut json = false;
    let mut font_name: Option<String> = None;
    let mut style_name: Option<String> = None;
    let mut backward_flag = false;
    let mut from_dos862 = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--text" => {
                i += 1;
                text = Some(need_arg(args, i, "--text")?);
            }
            "--hex-bytes" => {
                i += 1;
                hex_bytes = Some(need_arg(args, i, "--hex-bytes")?);
            }
            "--stdin" => use_stdin = true,
            "--json" => json = true,
            "--font" => {
                i += 1;
                font_name = Some(need_arg(args, i, "--font")?);
            }
            "--style" => {
                i += 1;
                style_name = Some(need_arg(args, i, "--style")?);
            }
            "--backward" => backward_flag = true,
            "--dos862" => from_dos862 = true,
            other => return Err(format!("unrecognized detect-hebrew option '{other}'")),
        }
        i += 1;
    }

    let editable = if let Some(hex) = hex_bytes {
        let raw = decode_hex(&hex)?;
        let hint = if from_dos862 {
            CodePageHint::Dos862
        } else {
            CodePageHint::Auto
        };
        EditableText::from_bytes(&raw, hint)
    } else if let Some(t) = text {
        EditableText::from_raw_str(&t)
    } else if use_stdin {
        EditableText::from_raw_str(&read_stdin_string()?)
    } else {
        return Err("detect-hebrew requires --text, --hex-bytes, or --stdin".to_string());
    };

    let ctx = HebrewStyleContext {
        font_name,
        style_name,
        backward_flag,
        from_dos862: from_dos862
            || matches!(
                editable.detected_encoding(),
                nimer_cad_text::encoding::DetectedEncoding::Dos862
                    | nimer_cad_text::encoding::DetectedEncoding::Dos862ViaCp1252
            ),
    };
    let detection = detect_hebrew_order(editable.raw_string(), &ctx);

    #[derive(Serialize)]
    struct DetectCliOutput {
        detected_encoding: nimer_cad_text::encoding::DetectedEncoding,
        untouched_byte_len: usize,
        decoded_raw: String,
        hebrew: nimer_cad_text::bidi::HebrewDetectionResult,
    }

    if json {
        let out = DetectCliOutput {
            detected_encoding: editable.detected_encoding(),
            untouched_byte_len: editable.original_bytes().len(),
            decoded_raw: editable.raw_string().to_string(),
            hebrew: detection,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        println!("Encoding: {:?}", editable.detected_encoding());
        println!(
            "Order: {:?} (visual_order_detected={}, confidence={:.3})",
            detection.order, detection.visual_order_detected, detection.confidence
        );
        println!("Logical text: {:?}", detection.logical_text);
        println!("Visual text:  {:?}", detection.visual_display_text);
        println!("Reasons:      {:?}", detection.reasons);
    }
    Ok(())
}

fn cmd_shx_render(args: &[String]) -> Result<(), String> {
    let mut shx_path: Option<String> = None;
    let mut code: Option<u32> = None;
    let mut builtin_str: Option<String> = None;
    let mut height = 1.0f64;
    let mut width_factor = 1.0f64;
    let mut vertical = false;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--shx" => {
                i += 1;
                shx_path = Some(need_arg(args, i, "--shx")?);
            }
            "--code" => {
                i += 1;
                let s = need_arg(args, i, "--code")?;
                code = Some(
                    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                        u32::from_str_radix(hex, 16)
                            .map_err(|_| format!("invalid hex --code '{s}'"))?
                    } else {
                        s.parse::<u32>()
                            .map_err(|_| format!("invalid --code '{s}'"))?
                    },
                );
            }
            "--builtin" => {
                i += 1;
                builtin_str = Some(need_arg(args, i, "--builtin")?);
            }
            "--height" => {
                i += 1;
                height = parse_f64(&need_arg(args, i, "--height")?, "--height")?;
            }
            "--width-factor" => {
                i += 1;
                width_factor = parse_f64(&need_arg(args, i, "--width-factor")?, "--width-factor")?;
            }
            "--vertical" => vertical = true,
            "--json" => json = true,
            other => return Err(format!("unrecognized shx-render option '{other}'")),
        }
        i += 1;
    }

    if let Some(path) = shx_path {
        let bytes = fs::read(&path).map_err(|e| format!("failed to read {path}: {e}"))?;
        let font = ShxFont::parse(&bytes).map_err(|e| format!("failed to parse {path}: {e}"))?;
        let glyph_code = code.ok_or_else(|| "--shx requires --code <u32>".to_string())?;
        let opts = ShxEvalOptions {
            target_height: height,
            width_factor,
            vertical,
            ..Default::default()
        };
        let geom = font
            .evaluate_glyph(glyph_code, &opts)
            .map_err(|e| e.to_string())?;
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&geom).map_err(|e| e.to_string())?
            );
        } else {
            println!(
                "SHX glyph {:#X}: primitives={}, polylines={}, advance=[{:.3}, {:.3}]",
                geom.code,
                geom.primitives.len(),
                geom.polylines.len(),
                geom.advance[0],
                geom.advance[1]
            );
        }
        return Ok(());
    }

    if let Some(s) = builtin_str {
        let glyphs: Vec<_> = s
            .chars()
            .map(|ch| {
                render_builtin_glyph(ch, FontWidthProfile::ShxHebrew, height, width_factor, 0.0)
            })
            .collect();
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&glyphs).map_err(|e| e.to_string())?
            );
        } else {
            for g in &glyphs {
                println!(
                    "Builtin {:?}: polylines={}, advance_x={:.3}",
                    g.ch,
                    g.polylines.len(),
                    g.advance_x
                );
            }
        }
        return Ok(());
    }

    Err(
        "shx-render requires either (--shx <FILE> --code <CODE>) or (--builtin <STRING>)"
            .to_string(),
    )
}

fn need_arg(args: &[String], idx: usize, flag: &str) -> Result<String, String> {
    args.get(idx)
        .cloned()
        .ok_or_else(|| format!("missing value after {flag}"))
}

fn parse_f64(s: &str, flag: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .map_err(|_| format!("invalid floating-point number '{s}' for {flag}"))
}

fn parse_point2(s: &str, flag: &str) -> Result<[f64; 2], String> {
    let mut parts = s.split(',');
    let x = parts
        .next()
        .ok_or_else(|| format!("expected X,Y for {flag}"))?
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("invalid X coordinate in '{s}' for {flag}"))?;
    let y = parts
        .next()
        .ok_or_else(|| format!("expected X,Y for {flag}"))?
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("invalid Y coordinate in '{s}' for {flag}"))?;
    Ok([x, y])
}

fn parse_attachment(s: &str) -> Result<AttachmentPoint, String> {
    match s.to_ascii_lowercase().as_str() {
        "1" | "top_left" | "tl" => Ok(AttachmentPoint::TopLeft),
        "2" | "top_center" | "tc" => Ok(AttachmentPoint::TopCenter),
        "3" | "top_right" | "tr" => Ok(AttachmentPoint::TopRight),
        "4" | "middle_left" | "ml" => Ok(AttachmentPoint::MiddleLeft),
        "5" | "middle_center" | "mc" => Ok(AttachmentPoint::MiddleCenter),
        "6" | "middle_right" | "mr" => Ok(AttachmentPoint::MiddleRight),
        "7" | "bottom_left" | "bl" => Ok(AttachmentPoint::BottomLeft),
        "8" | "bottom_center" | "bc" => Ok(AttachmentPoint::BottomCenter),
        "9" | "bottom_right" | "br" => Ok(AttachmentPoint::BottomRight),
        _ => Err(format!(
            "invalid --attach '{s}' (expected 1..9 or top_left..bottom_right)"
        )),
    }
}

fn load_inline_or_file(s: &str) -> Result<String, String> {
    if let Some(path) = s.strip_prefix('@') {
        fs::read_to_string(path).map_err(|e| format!("failed to read {path}: {e}"))
    } else {
        Ok(s.to_string())
    }
}

fn read_stdin_string() -> Result<String, String> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("failed to read stdin: {e}"))?;
    Ok(buf)
}

fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 2 != 0 {
        return Err("hex byte string must have an even number of hex digits".to_string());
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.chunks_exact(2) {
        let s_pair = std::str::from_utf8(pair).map_err(|_| "invalid hex digits".to_string())?;
        let b =
            u8::from_str_radix(s_pair, 16).map_err(|_| format!("invalid hex byte '{s_pair}'"))?;
        out.push(b);
    }
    Ok(out)
}
