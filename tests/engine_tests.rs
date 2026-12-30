use nimer_cad_text::bidi::{
    detect_hebrew_order, logical_line_to_visual, HebrewStorageOrder, HebrewStyleContext,
};
use nimer_cad_text::builtin_font::{
    render_builtin_glyph, FontSubstitutionReport, FontWidthProfile,
};
use nimer_cad_text::dimension::{
    generate_dimension_picture, generate_leader_picture, generate_multileader_picture,
    generate_table_picture, BubbleShape, DimensionSpec, DimensionStyle, LeaderSpec,
    MultiLeaderContent, MultiLeaderSpec, TableCellSpec, TableSpec, TerminatorKind, ToleranceMode,
};
use nimer_cad_text::encoding::{
    cp862_byte_to_char, expand_cad_escape_sequences, expand_cad_escape_sequences_with_hint,
    expand_cad_percent_codes, CodePageHint, DetectedEncoding, EditableText,
};
use nimer_cad_text::mtext::{
    layout_mtext, layout_single_text, AttachmentPoint, CadTextColor, FontRegistry,
    HorizontalTextAlign, MTextDocument, MTextLayoutParams, MTextNodeKind, SingleTextLayoutParams,
    VerticalTextAlign,
};
use nimer_cad_text::shx::{
    ShxError, ShxEvalOptions, ShxFont, ShxFontMetrics, ShxKind, StrokePrimitive,
};
use std::f64::consts::{FRAC_PI_2, PI};

// ============================================================================
// 1. Untouched String Guarantee & Legacy Encoding Decoder
// ============================================================================

#[test]
fn test_untouched_cp1255_and_edit_mutation() {
    // Windows-1255 bytes for "חדר מגורים " (with intentional trailing space + specific CP1255 bytes):
    // ח=0xE7, ד=0xE3, ר=0xF8, ' '=0x20, מ=0xEE, ג=0xE2, ו=0xE5, ר=0xF8, י=0xE9, ם=0xED, ' '=0x20
    let raw_cp1255: Vec<u8> = vec![
        0xE7, 0xE3, 0xF8, 0x20, 0xEE, 0xE2, 0xE5, 0xF8, 0xE9, 0xED, 0x20,
    ];
    let mut text = EditableText::from_bytes(&raw_cp1255, CodePageHint::Auto);

    assert_eq!(text.detected_encoding(), DetectedEncoding::Windows1255);
    assert_eq!(text.raw_string(), "חדר מגורים ");
    assert!(!text.is_edited());
    // Untouched guarantee: exact bytes come back bit-for-bit!
    assert_eq!(text.to_storage_bytes(), raw_cp1255);
    assert_eq!(
        text.to_storage_bytes_in(DetectedEncoding::Utf8),
        raw_cp1255,
        "even when requesting UTF-8 target, untouched text MUST return original_bytes verbatim"
    );

    // Explicit edit mutates and marks edited = true
    text.set_text("חדר שינה");
    assert!(text.is_edited());
    assert_eq!(
        text.to_storage_bytes(),
        vec![0xE7, 0xE3, 0xF8, 0x20, 0xF9, 0xE9, 0xF0, 0xE4]
    );
    assert_eq!(
        text.to_storage_bytes_in(DetectedEncoding::Utf8),
        "חדר שינה".as_bytes()
    );
}

#[test]
fn test_dos862_and_cp1252_mojibake_decoding() {
    // DOS-862 bytes for visual "המוק" ("קומה") + " ±0.00" (0x9E = ± in Israeli SHX):
    // ה=0x84, מ=0x8E, ו=0x85, ק=0x97, ' ', ±=0x9E, "0.00"
    let raw_dos = vec![0x84, 0x8E, 0x85, 0x97, b' ', 0x9E, b'0', b'.', b'0', b'0'];
    let decoded = EditableText::from_bytes(&raw_dos, CodePageHint::Auto);
    assert_eq!(decoded.detected_encoding(), DetectedEncoding::Dos862);
    assert_eq!(decoded.raw_string(), "המוק ±0.00");
    assert_eq!(decoded.to_storage_bytes(), raw_dos);

    // Same DOS-862 bytes arriving mis-decoded through Windows-1252 (`„Ž…— ž0.00`)
    let mojibake = "\u{201E}\u{017D}\u{2026}\u{2014} \u{017E}0.00";
    let recovered = EditableText::from_raw_str(mojibake);
    assert_eq!(
        recovered.detected_encoding(),
        DetectedEncoding::Dos862ViaCp1252
    );
    assert_eq!(recovered.raw_string(), "המוק ±0.00");
    // Still preserves exact original bytes when unedited!
    assert_eq!(recovered.to_storage_bytes(), mojibake.as_bytes());
}

#[test]
fn test_uplus_cif_and_cad_percent_specials() {
    let raw = b"\\U+05E7\\U+05D5\\U+05DE\\U+05D4 \\M+1817D0.00 \\\\U+05D0";
    let editable = EditableText::from_bytes(raw, CodePageHint::Auto);
    assert!(editable.had_unicode_escapes());
    assert!(editable.had_cif_escapes());
    // Note `\\U+05D0` had an escaped backslash so `\\` was preserved and `U+05D0` stayed literal!
    assert_eq!(editable.raw_string(), "קומה ±0.00 \\\\U+05D0");
    assert_eq!(editable.to_storage_bytes(), raw);

    let specials = expand_cad_percent_codes("%%c16@20 / 90%%d / %%p0.02 / 100%%% %%uOK%%u");
    assert_eq!(specials.text, "∅16@20 / 90° / ±0.02 / 100% OK");
    assert_eq!(specials.toggles.len(), 2);
}

// ============================================================================
// 2. Hebrew BiDi & Legacy Visual-Order Hebrew Detector
// ============================================================================

#[test]
fn test_logical_hebrew_bidi_numbers_slashes_and_signed_brackets() {
    let ctx = HebrewStyleContext::default();

    // 1. Scale label: "קנה מידה 1:50" -> left-to-right visual glyphs: "1:50 הדימ הנק"
    let r1 = detect_hebrew_order("קנה מידה 1:50", &ctx);
    assert_eq!(r1.order, HebrewStorageOrder::Logical);
    assert!(!r1.visual_order_detected);
    assert_eq!(r1.visual_display_text, "1:50 הדימ הנק");

    // 2. Opening size with slash: "חלון 120/210" -> "120/210 ןולח"
    let r2 = detect_hebrew_order("חלון 120/210", &ctx);
    assert_eq!(r2.order, HebrewStorageOrder::Logical);
    assert_eq!(r2.visual_display_text, "120/210 ןולח");

    // 3. Signed elevation in parentheses: "מפלס (+3.20)" -> "(+3.20) סלפמ"
    //    CRITICAL: sign '+' MUST stay on the left of 3.20, and parentheses must mirror cleanly!
    let r3 = detect_hebrew_order("מפלס (+3.20)", &ctx);
    assert_eq!(r3.order, HebrewStorageOrder::Logical);
    assert_eq!(r3.visual_display_text, "(+3.20) סלפמ");

    // 4. Standalone signed elevation in RTL context: "(+3.20)"
    let v4 = logical_line_to_visual("(+3.20)", Some(true));
    assert_eq!(v4.visual_text(), "(+3.20)");

    // 5. Plus-minus datum: "קרקע ±0.00" -> "±0.00 עקרק"
    let r5 = detect_hebrew_order("קרקע ±0.00", &ctx);
    assert_eq!(r5.visual_display_text, "±0.00 עקרק");
}

#[test]
fn test_visual_order_hebrew_detection_final_letters_and_lexicon() {
    let ctx = HebrewStyleContext::default();

    // Final letter 'ם' at word start: "םירוגמ רדח" (visual for "חדר מגורים")
    let det1 = detect_hebrew_order("םירוגמ רדח", &ctx);
    assert!(det1.visual_order_detected);
    assert_eq!(det1.order, HebrewStorageOrder::VisualRtl);
    assert!(det1.confidence >= 0.90);
    assert_eq!(det1.logical_text, "חדר מגורים");
    // Visual display stays "םירוגמ רדח" (NOT reversed a second time!)
    assert_eq!(det1.visual_display_text, "םירוגמ רדח");

    // Word without final letters: "המוק" (visual for "קומה")
    let det2 = detect_hebrew_order("המוק", &ctx);
    assert!(det2.visual_order_detected);
    assert_eq!(det2.order, HebrewStorageOrder::VisualRtl);
    assert_eq!(det2.logical_text, "קומה");
    assert_eq!(det2.visual_display_text, "המוק");

    // Visual mixed line with ratio: "1:50 הדימ הנק" -> logical "קנה מידה 1:50" (NOT "05:1"!)
    let det3 = detect_hebrew_order("1:50 הדימ הנק", &ctx);
    assert!(det3.visual_order_detected);
    assert_eq!(det3.logical_text, "קנה מידה 1:50");
    assert_eq!(det3.visual_display_text, "1:50 הדימ הנק");

    // Visual signed elevation: "3.20+ סלפמ" -> logical "מפלס +3.20"
    let det4 = detect_hebrew_order("3.20+ סלפמ", &ctx);
    assert!(det4.visual_order_detected);
    assert_eq!(det4.logical_text, "מפלס +3.20");
}

#[test]
fn test_israeli_keyboard_mapped_shx_font_detection() {
    // In `sivan.shx` / `miryl.shx` / `michal.shx`:
    // 'e'->'ק', 'u'->'ו', 'n'->'מ', 'v'->'ה' ("קומה"), and "05:1" was typed reversed for "1:50"
    let sivan_ctx = HebrewStyleContext {
        font_name: Some("sivan.shx".to_string()),
        ..Default::default()
    };
    let det = detect_hebrew_order("eunv 05:1", &sivan_ctx);
    assert!(det.visual_order_detected);
    assert_eq!(det.order, HebrewStorageOrder::VisualKeyboardMapped);
    assert_eq!(det.logical_text, "קומה 1:50");
    assert_eq!(det.visual_display_text, "1:50 המוק");

    // Ensure genuine English CAD annotations are NEVER misclassified as keyboard Hebrew
    let std_ctx = HebrewStyleContext::default();
    let eng = detect_hebrew_order("MAX 120 cm TYP", &std_ctx);
    assert_eq!(eng.order, HebrewStorageOrder::NoHebrew);
    assert!(!eng.visual_order_detected);
}

// ============================================================================
// 3. SHX Binary Parser & All 15 Opcodes (0x00..=0x0E + 16-compass vectors)
// ============================================================================

#[test]
fn test_shx_all_15_opcodes_and_containers() {
    let metrics = ShxFontMetrics {
        title: "CleanRoomTestFont".to_string(),
        above: 10.0,
        below: 2.0,
        modes: 2,
        is_extended_bigfont: false,
        cell_width: None,
    };

    // Subshape 10: simple unit horizontal tick using compass nibble 0x20 (len=2, dir=0 -> +2, 0)
    let sub_10: &[u8] = &[0x01, 0x20, 0x00];

    // Glyph 65 ('A'): exercises ALL opcodes:
    // - 0x01 (pen down), 0x24 (compass len=2, dir=4 -> 0, +2)
    // - 0x04, 2 (multiply scale by 2 -> scale=2)
    // - 0x03, 2 (divide scale by 2 -> scale=1)
    // - 0x05 (push [0, 2]), 0x08, 3, 4 (dx=3, dy=4 -> [3, 6]), 0x06 (pop back to [0, 2])
    // - 0x07, 10 (call subshape 10 -> draws +2, 0 to [2, 2])
    // - 0x09, 1, 1, 2, -1, 0, 0 (multi dx,dy -> [3, 3] -> [5, 2])
    // - 0x0A, 2, 0x04 (octant arc: radius=2, CCW from octant 0 spanning 4 octants = 180 deg:
    //     start at [5,2], octant 0 => center=[3,2], sweeps 180 deg CCW to [1,2])
    // - 0x0B, 0, 128, 0, 2, 0x01 (fractional arc: start_off=0, end_off=128 (half of 45°=22.5°), r=2, octant 0)
    // - 0x0C, 4, 0, 127 (bulge arc: dx=4, dy=0, bulge=127 => b=1.0 semicircle!)
    // - 0x0D, 2, 0, -64, 2, 0, 64, 0, 0 (multiple bulge arcs terminated by 0,0)
    // - 0x0E, 0x08, 0, -10 (vertical-only displacement: skipped in horizontal mode, executed in vertical mode!)
    // - 0x02 (pen up), 0x08, 2, 0 (advance pen +2 without drawing)
    // - 0x00 (end)
    let glyph_65: Vec<u8> = vec![
        0x01,
        0x24, // pen down, move (0, 2)
        0x04,
        2, // scale *= 2
        0x03,
        2,    // scale /= 2
        0x05, // push (0, 2)
        0x08,
        3,
        4,    // line to (3, 6)
        0x06, // pop to (0, 2)
        0x07,
        10, // subshape 10 -> line to (2, 2)
        0x09,
        1,
        1,
        2,
        (-1i8) as u8,
        0,
        0, // multi-line -> (3,3) -> (5,2)
        0x0A,
        2,
        0x04, // octant arc r=2, start_oct=0, span=4 -> ends at (1, 2)
        0x0B,
        0,
        128,
        0,
        2,
        0x01, // fractional arc
        0x0C,
        4,
        0,
        127, // bulge semicircle dx=4, dy=0
        0x0D,
        2,
        0,
        (-64i8) as u8,
        2,
        0,
        64,
        0,
        0, // multi-bulge arcs
        0x0E,
        0x08,
        0,
        (-10i8) as u8, // vertical-only move dy=-10
        0x02,
        0x08,
        2,
        0,    // pen up advance dx=+2
        0x00, // end
    ];

    let shx_bytes = ShxFont::compile_shapes_1_1(
        Some(&metrics),
        &[(10, "tick", sub_10), (65, "testA", &glyph_65)],
    );
    let parsed = ShxFont::parse(&shx_bytes).expect("parse compiled shapes 1.1");
    assert_eq!(parsed.kind, ShxKind::Shapes11);
    assert_eq!(parsed.metrics.above, 10.0);

    // Evaluate horizontally (target_height = 10.0 => unit_scale = 1.0, vertical = false)
    let horiz = parsed
        .evaluate_glyph(
            65,
            &ShxEvalOptions {
                target_height: 10.0,
                vertical: false,
                ..Default::default()
            },
        )
        .expect("eval horizontal");

    // Evaluate vertically (vertical = true => 0x0E executes `0x08, 0, -10`, shifting final advance.y by -10!)
    let vert = parsed
        .evaluate_glyph(
            65,
            &ShxEvalOptions {
                target_height: 10.0,
                vertical: true,
                ..Default::default()
            },
        )
        .expect("eval vertical");

    assert!(
        (vert.advance[1] - (horiz.advance[1] - 10.0)).abs() < 1e-6,
        "opcode 0x0E must skip multi-byte 0x08 in horizontal mode and execute it in vertical mode: horiz={:?}, vert={:?}",
        horiz.advance,
        vert.advance
    );
    assert!(
        horiz
            .primitives
            .iter()
            .any(|p| matches!(p, StrokePrimitive::Arc { .. })),
        "expected circular Arc primitives from 0x0A, 0x0B, 0x0C, 0x0D"
    );

    // Also test Unifont 1.0 container with Hebrew Unicode codepoint U+05D0 (Alef) calling 2-byte subshape!
    let unifont_bytes = ShxFont::compile_unifont_1_0(
        &metrics,
        &[
            (0x0010, "sub", &[0x01, 0x40, 0x00]),
            (0x05D0, "alef", &[0x07, 0x00, 0x10, 0x08, 6, 8, 0x00]),
        ],
    );
    let unifont = ShxFont::parse(&unifont_bytes).expect("parse unifont 1.0");
    assert_eq!(unifont.kind, ShxKind::Unifont10);
    let alef_geom = unifont
        .evaluate_glyph(
            0x05D0,
            &ShxEvalOptions {
                target_height: 10.0,
                ..Default::default()
            },
        )
        .expect("eval unifont alef");
    assert!((alef_geom.advance[0] - 10.0).abs() < 1e-6);
    assert!((alef_geom.advance[1] - 8.0).abs() < 1e-6);

    // Stack underflow protection on malformed pop 0x06
    let bad_bytes = ShxFont::compile_shapes_1_1(None, &[(1, "bad", &[0x06, 0x00])]);
    let bad_font = ShxFont::parse(&bad_bytes).unwrap();
    assert_eq!(
        bad_font.evaluate_glyph(1, &ShxEvalOptions::default()),
        Err(ShxError::StackUnderflow)
    );
}

#[test]
fn test_builtin_clean_room_font_full_hebrew_and_substitution_report() {
    // Verify every single Hebrew letter Alef..Tav (U+05D0..=U+05EA, 27 glyphs) + symbols produce non-empty strokes
    for cp in 0x05D0u32..=0x05EAu32 {
        let ch = char::from_u32(cp).unwrap();
        let g = render_builtin_glyph(ch, FontWidthProfile::ShxHebrew, 2.5, 1.0, 0.0);
        assert!(
            !g.polylines.is_empty(),
            "Hebrew glyph {:?} (U+{:04X}) must have vector strokes",
            ch,
            cp
        );
        assert!(g.advance_x > 0.5 && g.bounds.is_valid());
    }
    for sym in ['∅', '°', '±', '₪', '×', '÷', '⌒', '׳', '״'] {
        let g = render_builtin_glyph(sym, FontWidthProfile::ArchitecturalSans, 2.5, 1.0, 0.0);
        assert!(
            !g.polylines.is_empty(),
            "symbol {:?} must have strokes",
            sym
        );
    }

    let mut report = FontSubstitutionReport::new();
    report.record_substitution("hebtxt.shx", FontWidthProfile::ShxHebrew);
    report.record_substitution("hebtxt.shx", FontWidthProfile::ShxHebrew);
    let entries = report.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].usage_count, 2);
    assert!(entries[0].message_he.contains("hebtxt.shx"));
    assert!(entries[0].message_en.contains("hebtxt.shx"));
}

// ============================================================================
// 4. Rich MTEXT Parser, Lossless Untouched Serialization & Caret Hit-Testing
// ============================================================================

#[test]
fn test_mtext_nested_formatting_and_lossless_untouched_serialization() {
    // Intentional non-canonical formatting (e.g., `\H2.500;`, `\fHeebo|b1|i0|c177|p34;`)
    // that MUST survive letter-for-letter in untouched nodes!
    let raw = "{\\fHeebo|b1|i0|c177|p34;\\H2.500;\\C1;קומה א'\\P}{\\W0.85;\\L\\O\\Kמפלס\\l\\o\\k\\~\\S+3.20^-0.05; \\{בטון\\}}";
    let mut doc = MTextDocument::parse(raw);

    // 1. Completely untouched document serializes back byte-for-byte identical!
    assert_eq!(doc.serialize(), raw);
    assert_eq!(doc.plain_text(), "קומה א'\nמפלס\u{00A0}+3.20 -0.05 {בטון}");

    // 2. Edit ONLY the inner text node inside the first group ("קומה א'" -> "קומה ב'"),
    //    leaving `\fHeebo|b1|i0|c177|p34;`, `\H2.500;`, and the entire second `{...}` untouched!
    if let MTextNodeKind::Group { children } = &mut doc.nodes[0].node {
        // Find the Text node "קומה א'"
        let text_node = children
            .iter_mut()
            .find(|n| matches!(n.node, MTextNodeKind::Text { .. }))
            .expect("find text child");
        text_node.set_text("קומה ב'");
    } else {
        panic!("expected first node to be Group");
    }

    let reserialized = doc.serialize();
    assert_eq!(
        reserialized,
        "{\\fHeebo|b1|i0|c177|p34;\\H2.500;\\C1;קומה ב'\\P}{\\W0.85;\\L\\O\\Kמפלס\\l\\o\\k\\~\\S+3.20^-0.05; \\{בטון\\}}"
    );
}

#[test]
fn test_mtext_word_wrap_attachments_and_caret_hit_testing() {
    let fonts = FontRegistry::new();
    let params = MTextLayoutParams {
        insert_point: [10.0, 50.0],
        nominal_height: 2.5,
        rotation_deg: 0.0,
        attachment: AttachmentPoint::TopRight,
        reference_width: 24.0,
        default_font: "Heebo.ttf".to_string(),
        ..Default::default()
    };

    let layout = layout_mtext("חדר מגורים מרווח עם מרפסת שמש", &params, &fonts);
    assert!(
        layout.lines.len() >= 2,
        "expected wrapping into multiple lines at width 24.0, got {}",
        layout.lines.len()
    );
    assert!(!layout.substitutions.is_empty());

    // Round-trip caret hit-testing across every character boundary in `layout.plain_text`!
    for (byte_idx, ch) in layout.plain_text.char_indices() {
        if ch == '\n' {
            continue;
        }
        let rect = layout.byte_offset_to_caret_rect(byte_idx);
        assert!(rect.height > 0.0);
        // Click slightly inside the line near `rect.baseline_point`
        let mid_pt = [
            0.5 * (rect.baseline_point[0] + rect.top_point[0]),
            0.5 * (rect.baseline_point[1] + rect.top_point[1]),
        ];
        let hit = layout.point_to_byte_offset(mid_pt);
        assert_eq!(hit.line_index, rect.line_index);
        assert!(
            (hit.caret.baseline_point[0] - rect.baseline_point[0]).abs() < 1e-4,
            "caret hit-test at byte {} ({:?}) drifted: expected x={}, got x={}",
            byte_idx,
            ch,
            rect.baseline_point[0],
            hit.caret.baseline_point[0]
        );
    }

    // Also test single-line TEXT inside a mirrored block (`transform` with det < 0): stays readable!
    let single = layout_single_text(
        "%%c12",
        &SingleTextLayoutParams {
            first_point: [0.0, 0.0],
            second_point: Some([20.0, 0.0]),
            height: 2.5,
            horizontal_align: HorizontalTextAlign::Center,
            vertical_align: VerticalTextAlign::Middle,
            transform: [-1.0, 0.0, 100.0, 0.0, 1.0, 0.0], // mirrored X block
            ..Default::default()
        },
        &fonts,
    );
    assert_eq!(single.plain_text, "∅12");
    assert_eq!(single.lines.len(), 1);
    // dir_along must remain +X (+1, 0), NOT flipped to (-1, 0) backwards!
    assert!((single.lines[0].dir_along[0] - 1.0).abs() < 1e-6);
}

// ============================================================================
// 5. TrueType / OpenType Outline Triangulation & System Font Shaping
// ============================================================================

#[cfg(feature = "truetype")]
#[test]
fn test_truetype_hole_triangulation_and_shaping() {
    use nimer_cad_text::truetype::{
        shape_truetype_run, triangulate_glyph_contours, TrueTypeShapeOptions,
    };

    // 1. Test hole-aware polygon triangulator on a square outer contour with an interior square hole (like 'ם')
    let outer = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
    let hole = vec![[3.0, 3.0], [3.0, 7.0], [7.0, 7.0], [7.0, 3.0]];
    let tris = triangulate_glyph_contours(&[outer, hole]);
    assert!(
        tris.len() >= 6,
        "donut polygon with hole must triangulate into >= 6 triangles, got {}",
        tris.len()
    );
    let total_area: f64 = tris
        .iter()
        .map(|t| {
            0.5 * ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1])
                - (t[1][1] - t[0][1]) * (t[2][0] - t[0][0]))
                .abs()
        })
        .sum();
    // Outer area = 100, hole area = 16 => net filled area MUST equal 84.0!
    assert!(
        (total_area - 84.0).abs() < 1e-6,
        "expected triangulated area 84.0 (outer 100 - hole 16), got {total_area}"
    );

    // 2. If running on macOS/Linux with a standard system TrueType font available, shape real glyphs too
    for candidate in [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(candidate) {
            let run = shape_truetype_run(
                &bytes,
                "A0",
                &TrueTypeShapeOptions {
                    cap_height: 10.0,
                    ..Default::default()
                },
            )
            .expect("shape system TTF");
            assert_eq!(run.glyphs.len(), 2);
            assert!(run.total_advance_x > 8.0);
            assert!(!run.glyphs[0].contours.is_empty());
            assert!(!run.glyphs[0].triangles.is_empty());
            // Capital letter 'A' height should closely match requested `cap_height = 10.0`!
            assert!((run.bounds.height() - 10.0).abs() < 1.0);
            break;
        }
    }
}

// ============================================================================
// 6. All 10 Dimension Families, Explicit Override Rule, Leaders & Tables
// ============================================================================

#[test]
fn test_all_10_dimension_types_and_explicit_override_flagging() {
    let fonts = FontRegistry::new();
    let mut style = DimensionStyle::default();

    // 1. Linear dimension (automatic measurement `<>`)
    let lin = generate_dimension_picture(
        &DimensionSpec::Linear {
            p1: [0.0, 0.0],
            p2: [120.0, 0.0],
            dim_line_point: [60.0, 15.0],
            angle_rad: 0.0,
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert!(!lin.overridden_text_flagged);
    assert_eq!(lin.measured_values, vec![120.0]);
    assert_eq!(lin.displayed_texts, vec!["120"]);
    assert!(!lin.primitives.is_empty());

    // 1b. Linear dimension with `<>` affix template -> NOT flagged as overridden!
    let lin_template = generate_dimension_picture(
        &DimensionSpec::Linear {
            p1: [0.0, 0.0],
            p2: [120.0, 0.0],
            dim_line_point: [60.0, 15.0],
            angle_rad: 0.0,
            explicit_text: Some("<> ס\"מ".to_string()),
        },
        &style,
        &fonts,
    );
    assert!(!lin_template.overridden_text_flagged);
    assert_eq!(lin_template.displayed_texts, vec!["120 ס\"מ"]);

    // 1c. EXPLICIT OVERRIDE RULE: wall measures 118.4, user typed "120" ->
    //     MUST set `overridden_text_flagged = true` and preserve "120" verbatim!
    let lin_override = generate_dimension_picture(
        &DimensionSpec::Linear {
            p1: [0.0, 0.0],
            p2: [118.4, 0.0],
            dim_line_point: [59.2, 15.0],
            angle_rad: 0.0,
            explicit_text: Some("120".to_string()),
        },
        &style,
        &fonts,
    );
    assert!(
        lin_override.overridden_text_flagged,
        "typed dimension override MUST set overridden_text_flagged = true"
    );
    assert!((lin_override.measured_values[0] - 118.4).abs() < 1e-6);
    assert_eq!(lin_override.formatted_measurements, vec!["118.4"]);
    assert_eq!(
        lin_override.displayed_texts,
        vec!["120"],
        "typed dimension text MUST NEVER be recalculated or overwritten in silence"
    );

    // 2. Aligned dimension (3-4-5 triangle -> length 50.0) with filled arrowheads & deviation tolerance
    style.terminator = TerminatorKind::ClosedFilled;
    style.tolerance = ToleranceMode::Deviation {
        upper: 0.2,
        lower: 0.1,
    };
    let aligned = generate_dimension_picture(
        &DimensionSpec::Aligned {
            p1: [0.0, 0.0],
            p2: [30.0, 40.0],
            dim_line_point: [-10.0, 20.0],
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert!((aligned.measured_values[0] - 50.0).abs() < 1e-6);
    assert_eq!(aligned.displayed_texts, vec!["50\\S+0.2^-0.1;"]);
    style.tolerance = ToleranceMode::None;

    // 3. Angular dimension (90°)
    let angular = generate_dimension_picture(
        &DimensionSpec::Angular {
            vertex: [0.0, 0.0],
            ray1_point: [20.0, 0.0],
            ray2_point: [0.0, 20.0],
            arc_point: [10.0, 10.0],
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert!((angular.measured_values[0] - 90.0).abs() < 1e-6);
    assert_eq!(angular.displayed_texts, vec!["90°"]);

    // 4. Radius dimension (`R25`)
    let rad = generate_dimension_picture(
        &DimensionSpec::Radius {
            center: [0.0, 0.0],
            chord_point: [25.0, 0.0],
            leader_point: Some([10.0, 0.0]),
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert_eq!(rad.displayed_texts, vec!["R25"]);

    // 5. Diameter dimension (`∅40`)
    let dia = generate_dimension_picture(
        &DimensionSpec::Diameter {
            chord_point1: [-20.0, 0.0],
            chord_point2: [20.0, 0.0],
            leader_point: None,
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert_eq!(dia.displayed_texts, vec!["∅40"]);

    // 6. ArcLength dimension (`r = 10`, `0..PI/2` => `5 * PI` = `15.71`)
    let arclen = generate_dimension_picture(
        &DimensionSpec::ArcLength {
            center: [0.0, 0.0],
            radius: 10.0,
            start_angle_rad: 0.0,
            end_angle_rad: FRAC_PI_2,
            offset_radius: 14.0,
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert!((arclen.measured_values[0] - 5.0 * PI).abs() < 1e-6);
    assert!(arclen.displayed_texts[0].starts_with('⌒'));

    // 7. Ordinate dimension
    let ord = generate_dimension_picture(
        &DimensionSpec::Ordinate {
            origin: [100.0, 200.0],
            feature_point: [145.5, 230.0],
            leader_endpoint: [150.0, 260.0],
            measure_x: true,
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert!((ord.measured_values[0] - 45.5).abs() < 1e-6);
    assert_eq!(ord.displayed_texts, vec!["45.5"]);

    // 8. Jogged large-radius dimension
    let jogged = generate_dimension_picture(
        &DimensionSpec::Jogged {
            true_center: [-500.0, 0.0],
            center_override: [-40.0, 0.0],
            chord_point: [0.0, 0.0],
            jog_point: [-20.0, 0.0],
            explicit_text: None,
        },
        &style,
        &fonts,
    );
    assert!((jogged.measured_values[0] - 500.0).abs() < 1e-6);
    assert_eq!(jogged.displayed_texts, vec!["R500"]);

    // 9. Baseline dimension stack
    let base = generate_dimension_picture(
        &DimensionSpec::Baseline {
            base_point: [0.0, 0.0],
            target_points: vec![[100.0, 0.0], [240.0, 0.0], [360.0, 0.0]],
            first_dim_line_point: [50.0, 15.0],
            angle_rad: 0.0,
            baseline_spacing: 10.0,
            explicit_texts: vec![None, None, None],
        },
        &style,
        &fonts,
    );
    assert_eq!(base.measured_values, vec![100.0, 240.0, 360.0]);

    // 10. Continuous dimension chain (with an explicit override on segment 2!)
    let cont = generate_dimension_picture(
        &DimensionSpec::Continuous {
            chain_points: vec![[0.0, 0.0], [90.0, 0.0], [210.0, 0.0], [230.0, 0.0]],
            dim_line_point: [50.0, 15.0],
            angle_rad: 0.0,
            explicit_texts: vec![None, Some("120 נטו".to_string()), None],
        },
        &style,
        &fonts,
    );
    assert_eq!(cont.measured_values, vec![90.0, 120.0, 20.0]);
    assert_eq!(cont.displayed_texts, vec!["90", "120 נטו", "20"]);
    assert!(cont.overridden_text_flagged);
}

#[test]
fn test_leaders_multileaders_and_rtl_schedule_table() {
    let fonts = FontRegistry::new();
    let style = DimensionStyle::default();

    let leader = generate_leader_picture(
        &LeaderSpec {
            vertices: vec![[0.0, 0.0], [15.0, 20.0]],
            add_landing_shoulder: true,
            landing_length: 8.0,
            text: Some("קיר בטון 20 ס\"מ".to_string()),
            text_width: 40.0,
            box_frame: true,
        },
        &style,
        &fonts,
    );
    assert_eq!(leader.text_layouts.len(), 1);
    assert!(leader.bounds.width() > 15.0);

    let mleader = generate_multileader_picture(
        &MultiLeaderSpec {
            branches: vec![vec![[0.0, 0.0]], vec![[10.0, -5.0]]],
            landing_point: [25.0, 15.0],
            dogleg_length: 6.0,
            dogleg_right: true,
            content: MultiLeaderContent::TagBubble {
                tag: "ח-1".to_string(),
                shape: BubbleShape::Circle,
                radius: 5.0,
            },
        },
        &style,
        &fonts,
    );
    assert_eq!(mleader.text_layouts.len(), 1);
    assert!(!mleader.primitives.is_empty());

    // RTL Israeli opening schedule table with merged title header row (`col_span = 3`)
    let table = generate_table_picture(
        &TableSpec {
            top_left: [0.0, 100.0],
            col_widths: vec![25.0, 35.0, 30.0],
            row_heights: vec![10.0, 8.0, 8.0],
            rtl_columns: true,
            cell_padding_x: 2.0,
            cell_padding_y: 1.5,
            default_text_height: 2.5,
            font: "Heebo.ttf".to_string(),
            grid_color: CadTextColor::ByLayer,
            text_color: CadTextColor::ByLayer,
            cells: vec![
                TableCellSpec {
                    row: 0,
                    col: 0,
                    row_span: 1,
                    col_span: 3,
                    text: "רשימת פתחים".to_string(),
                    text_height: Some(3.2),
                    align: Some(AttachmentPoint::MiddleCenter),
                },
                TableCellSpec {
                    row: 1,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    text: "סימון".to_string(),
                    text_height: None,
                    align: None,
                },
                TableCellSpec {
                    row: 1,
                    col: 1,
                    row_span: 1,
                    col_span: 1,
                    text: "מידות".to_string(),
                    text_height: None,
                    align: None,
                },
                TableCellSpec {
                    row: 1,
                    col: 2,
                    row_span: 1,
                    col_span: 1,
                    text: "הערות".to_string(),
                    text_height: None,
                    align: None,
                },
                TableCellSpec {
                    row: 2,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    text: "ח-01".to_string(),
                    text_height: None,
                    align: None,
                },
                TableCellSpec {
                    row: 2,
                    col: 1,
                    row_span: 1,
                    col_span: 1,
                    text: "120/210".to_string(),
                    text_height: None,
                    align: None,
                },
                TableCellSpec {
                    row: 2,
                    col: 2,
                    row_span: 1,
                    col_span: 1,
                    text: "זכוכית בידודית".to_string(),
                    text_height: None,
                    align: None,
                },
            ],
        },
        &fonts,
    );
    assert_eq!(table.cell_layouts.len(), 7);
    assert!((table.bounds.width() - 90.0).abs() < 1e-6);
    assert!((table.bounds.height() - 26.0).abs() < 1e-6);
    // Because `rtl_columns = true`, col 0 ("ח-01") must sit to the RIGHT of col 2 ("זכוכית בידודית")!
    let col0_x = table.cell_layouts[4].bounds.min[0];
    let col2_x = table.cell_layouts[6].bounds.min[0];
    assert!(
        col0_x > col2_x,
        "in RTL schedule table, logical column 0 must be placed to the right of column 2: col0_x={col0_x}, col2_x={col2_x}"
    );
}

// ============================================================================
// 7. Track 3 Deep Verification: Mixed CP862, Escapes, MTEXT, BiDi, Builtin Glyphs
// ============================================================================

#[test]
fn test_mixed_dos862_symbols_and_short_israeli_strings() {
    // Direct CP862 symbol mapping: 0x9E=±, 0xF1=±, 0xF8=°, 0xED=⌀
    assert_eq!(cp862_byte_to_char(0x9E), '±');
    assert_eq!(cp862_byte_to_char(0xF1), '±');
    assert_eq!(cp862_byte_to_char(0xF8), '°');
    assert_eq!(cp862_byte_to_char(0xED), '⌀');

    // Mixed DOS-862 Hebrew + 0x9E (±), 0xF1 (±), 0xF8 (°), and 0xED (⌀ diameter)
    // Visual "המוק" (0x84, 0x8E, 0x85, 0x97) + " ±0.00 ±0.02 90° ⌀16"
    let raw_mixed = vec![
        0x84, 0x8E, 0x85, 0x97, b' ', 0x9E, b'0', b'.', b'0', b'0', b' ', 0xF1, b'0', b'.', b'0',
        b'2', b' ', b'9', b'0', 0xF8, b' ', 0xED, b'1', b'6',
    ];
    let decoded = EditableText::from_bytes(&raw_mixed, CodePageHint::Auto);
    assert_eq!(decoded.detected_encoding(), DetectedEncoding::Dos862);
    assert_eq!(decoded.raw_string(), "המוק ±0.00 ±0.02 90° ⌀16");
    assert_eq!(decoded.to_storage_bytes(), raw_mixed);

    // Edited DOS-862 round-trip with ⌀ symbol
    let mut editable_dos =
        EditableText::from_bytes(&[0x84, 0x8E, 0x85, 0x97], CodePageHint::Dos862);
    editable_dos.set_text("⌀16 ±0.00 90°");
    assert_eq!(
        editable_dos.to_storage_bytes(),
        vec![0xED, b'1', b'6', b' ', 0x9E, b'0', b'.', b'0', b'0', b' ', b'9', b'0', 0xF8]
    );

    // Short Israeli strings in UTF-8 must remain UTF-8 (never misclassified as DOS-862 mojibake)
    for s in ["ח.שינה", "ממ״ד", "קומה 4", "שטח 12.5"] {
        let ed = EditableText::from_bytes(s.as_bytes(), CodePageHint::Auto);
        assert_eq!(
            ed.detected_encoding(),
            DetectedEncoding::Utf8,
            "string: {s}"
        );
        assert_eq!(ed.raw_string(), s);
    }

    // Short Israeli strings in Windows-1255 must classify accurately as Windows-1255
    let cp1255_cases: &[(&[u8], &str)] = &[
        (&[0xE7, b'.', 0xF9, 0xE9, 0xF0, 0xE4], "ח.שינה"),
        (&[0xEE, 0xEE, 0xD8, 0xE3], "ממ״ד"),
        (&[0xF7, 0xE5, 0xEE, 0xE4, b' ', b'4'], "קומה 4"),
        (
            &[0xF9, 0xE8, 0xE7, b' ', b'1', b'2', b'.', b'5'],
            "שטח 12.5",
        ),
    ];
    for &(raw, expected) in cp1255_cases {
        let ed = EditableText::from_bytes(raw, CodePageHint::Auto);
        assert_eq!(
            ed.detected_encoding(),
            DetectedEncoding::Windows1255,
            "expected CP1255 for {expected}"
        );
        assert_eq!(ed.raw_string(), expected);
        assert_eq!(ed.to_storage_bytes(), raw);
    }

    // Single CP1252/CP1255 punctuation bytes must NOT be misclassified as DOS-862 Hebrew
    let en_dash = EditableText::from_bytes(&[b'1', b'0', 0x96, b'2', b'0'], CodePageHint::Auto);
    assert_eq!(en_dash.detected_encoding(), DetectedEncoding::Windows1252);
    assert_eq!(en_dash.raw_string(), "10–20");

    let tm = EditableText::from_bytes(&[b'A', b'C', b'M', b'E', 0x99], CodePageHint::Auto);
    assert_eq!(tm.detected_encoding(), DetectedEncoding::Windows1252);
    assert_eq!(tm.raw_string(), "ACME™");
}

#[test]
fn test_escapes_cif_planes_case_insensitive_uplus_and_rtf_hex() {
    // Case-insensitive \U+XXXX / \u+XXXX and \M+1XXXX..\M+5XXXX
    let (expanded, had_u, had_c) = expand_cad_escape_sequences(
        "\\u+05e7\\U+05D5\\u+05de\\U+05D4 \\M+1817D \\m+5a1e3 \\M+21234 \\M+31234 \\M+41234",
    );
    assert!(had_u);
    assert!(had_c);
    assert!(expanded.starts_with("קומה ± ° "));
    assert_eq!(expanded.chars().count(), "קומה ± ° ".chars().count() + 5);

    // RTF/MTEXT \'hh hex escapes with inline \ansicpg1255 directive
    let (rtf_he, _, _) =
        expand_cad_escape_sequences("{\\ansicpg1255 \\'e7\\'e3\\'f8 \\'f9\\'E9\\'F0\\'E4}");
    assert_eq!(rtf_he, "{\\ansicpg1255 חדר שינה}");
    // Parsing that through MTextDocument must strip \ansicpg1255 cleanly from plain_text while preserving raw
    let doc = MTextDocument::parse(&rtf_he);
    assert_eq!(doc.plain_text(), "חדר שינה");
    assert_eq!(doc.serialize(), rtf_he);

    // \'hh respecting explicit CodePageHint::Windows1255 and CodePageHint::Dos862
    let (he_1255, _, _) =
        expand_cad_escape_sequences_with_hint("\\'f7\\'e5\\'ee\\'e4 4", CodePageHint::Windows1255);
    assert_eq!(he_1255, "קומה 4");

    let (he_862, _, _) = expand_cad_escape_sequences_with_hint(
        "\\'84\\'8e\\'85\\'97 \\'9e0.00",
        CodePageHint::Dos862,
    );
    assert_eq!(he_862, "המוק ±0.00");

    // Escaped backslash \\'e7 must NOT be decoded as a hex escape
    let (escaped, _, _) =
        expand_cad_escape_sequences_with_hint("\\\\'e7", CodePageHint::Windows1255);
    assert_eq!(escaped, "\\\\'e7");

    // %%p/%%P -> ±, %%d/%%D -> °, %%c/%%C -> ∅, %%158 -> ± (Israeli SHX 0x9E)
    let p = expand_cad_percent_codes("%%p0.01 %%P0.02 %%d %%D %%c %%C %%1580.00");
    assert_eq!(p.text, "±0.01 ±0.02 ° ° ∅ ∅ ±0.00");
}

#[test]
fn test_mtext_all_inline_control_codes_and_hebrew_preservation() {
    let raw = concat!(
        "\\A1;\\C2;\\c16711680;",
        "\\fArial|B1|I1|C177|P34;\\H1.5x;\\W0.9;\\T1.1;\\Q12;",
        "\\pqr,i2,l1,r0.5,t10,20;",
        "{\\Fsimplex.shx;\\L\\O\\Kקומה\\l\\o\\k\\~+6.60}\\P",
        "\\S1/2; \\S3#4; \\S+0.05^-0.02; \\S+0.00^; \\\\ \\{ח.שינה\\}"
    );
    let doc = MTextDocument::parse(raw);
    assert_eq!(doc.serialize(), raw);
    assert_eq!(
        doc.plain_text(),
        "קומה\u{00A0}+6.60\n1/2 3/4 +0.05 -0.02 +0.00 \\ {ח.שינה}"
    );

    // Missing semicolon inside braces must NOT swallow closing brace or following text
    let malformed = "{\\H2.5}קומה 4";
    let doc_mal = MTextDocument::parse(malformed);
    assert_eq!(doc_mal.plain_text(), "קומה 4");
    assert_eq!(doc_mal.serialize(), malformed);
}

#[test]
fn test_bidi_logical_visual_keyboard_and_number_preservation() {
    let ctx = HebrewStyleContext::default();

    // Logical Hebrew phrases
    for (input, expected_visual) in [
        ("ח.שינה", "הניש.ח"),
        ("ממ״ד", "ד״ממ"),
        ("קומת קרקע", "עקרק תמוק"),
        ("דירה 3", "3 הריד"),
        ("מפלס +6.60", "+6.60 סלפמ"),
        ("מפלס -1.20", "-1.20 סלפמ"),
        ("מפלס ±0.00", "±0.00 סלפמ"),
        ("קרקע±0.00", "±0.00עקרק"),
        ("מפלס+6.60", "+6.60סלפמ"),
        ("מרתף-1.20", "-1.20ףתרמ"),
        ("צינור ⌀16", "⌀16 רוניצ"),
        ("ברזל Ø12", "Ø12 לזרב"),
    ] {
        let r = detect_hebrew_order(input, &ctx);
        assert_eq!(
            r.order,
            HebrewStorageOrder::Logical,
            "expected Logical for {input:?}, got {:?} ({:?})",
            r.order,
            r.reasons
        );
        assert!(!r.visual_order_detected);
        assert_eq!(r.logical_text, input);
        assert_eq!(r.visual_display_text, expected_visual, "input: {input:?}");
    }

    // Visual-order Hebrew phrases
    for (visual, expected_logical) in [
        ("הניש.ח", "ח.שינה"),
        ("ד״ממ", "ממ״ד"),
        ("עקרק תמוק", "קומת קרקע"),
        ("3 הריד", "דירה 3"),
        ("6.60+ סלפמ", "מפלס +6.60"),
        ("1.20− סלפמ", "מפלס −1.20"),
        ("⌀16 רוניצ", "צינור ⌀16"),
    ] {
        let r = detect_hebrew_order(visual, &ctx);
        assert_eq!(
            r.order,
            HebrewStorageOrder::VisualRtl,
            "expected VisualRtl for {visual:?}, got {:?} ({:?})",
            r.order,
            r.reasons
        );
        assert!(r.visual_order_detected);
        assert_eq!(r.logical_text, expected_logical, "visual: {visual:?}");
        assert_eq!(r.visual_display_text, visual);
    }

    // Style named "HEB" paired with a TrueType font MUST stay Logical (common in real DXFs)
    let heb_ttf_ctx = HebrewStyleContext {
        font_name: Some("arial.ttf".to_string()),
        style_name: Some("HEB".to_string()),
        ..Default::default()
    };
    let r_ttf = detect_hebrew_order("עולה", &heb_ttf_ctx);
    assert_eq!(r_ttf.order, HebrewStorageOrder::Logical);
    assert!(!r_ttf.visual_order_detected);

    // miriam.ttf is a logical TrueType font, NOT keyboard-mapped SHX
    let miriam_ttf_ctx = HebrewStyleContext {
        font_name: Some("miriam.ttf".to_string()),
        ..Default::default()
    };
    let r_mt = detect_hebrew_order("PLAN 1:50", &miriam_ttf_ctx);
    assert_eq!(r_mt.order, HebrewStorageOrder::NoHebrew);

    // All Israeli keyboard-mapped SHX fonts
    for font in [
        "sivan.shx",
        "miryl.shx",
        "mirym.shx",
        "miriam.shx",
        "michal.shx",
        "moran.shx",
    ] {
        let kb_ctx = HebrewStyleContext {
            font_name: Some(font.to_string()),
            ..Default::default()
        };
        let det = detect_hebrew_order("eunv 05:1", &kb_ctx);
        assert_eq!(
            det.order,
            HebrewStorageOrder::VisualKeyboardMapped,
            "font: {font}"
        );
        assert_eq!(det.logical_text, "קומה 1:50", "font: {font}");
    }

    // Known legacy visual-order SHX fonts (including real-world Israeli names)
    for font in ["hebtxt.shx", "oron.shx", "dimheb.shx", "simpheb.shx"] {
        let vis_ctx = HebrewStyleContext {
            font_name: Some(font.to_string()),
            ..Default::default()
        };
        let det = detect_hebrew_order("םולש", &vis_ctx);
        assert_eq!(det.order, HebrewStorageOrder::VisualRtl, "font: {font}");
        assert_eq!(det.logical_text, "שלום", "font: {font}");
    }

    // Multi-digit numbers, decimals, ratios, and signed spot elevations must NEVER be mirrored
    for num in [
        "577", "4.21", "+6.60", "-1.20", "±0.00", "1:50", "102", "1142",
    ] {
        let vis_rtl = logical_line_to_visual(num, Some(true)).visual_text();
        assert_eq!(vis_rtl, num, "RTL line mirrored number {num:?}");
        let vis_ltr = logical_line_to_visual(num, Some(false)).visual_text();
        assert_eq!(vis_ltr, num, "LTR line mirrored number {num:?}");
        let back = nimer_cad_text::bidi::visual_to_logical_hebrew(num);
        assert_eq!(back, num, "visual_to_logical mirrored number {num:?}");
    }
}

#[test]
fn test_builtin_font_all_hebrew_letters_and_required_symbols_no_missing_box() {
    // Missing-glyph fallback signature (sentinel unassigned private-use char U+E000)
    let fallback = render_builtin_glyph('\u{E000}', FontWidthProfile::ShxHebrew, 2.5, 1.0, 0.0);
    assert!(!fallback.polylines.is_empty());

    // All 27 Hebrew letters U+05D0..=U+05EA including final ך ם ן ף ץ
    for cp in 0x05D0u32..=0x05EAu32 {
        let ch = char::from_u32(cp).unwrap();
        let g = render_builtin_glyph(ch, FontWidthProfile::ShxHebrew, 2.5, 1.0, 0.0);
        assert!(!g.polylines.is_empty(), "missing strokes for {ch:?}");
        assert_ne!(
            g.polylines, fallback.polylines,
            "Hebrew letter {ch:?} (U+{cp:04X}) fell back to missing-glyph box"
        );
    }

    // Required punctuation, currency, math, and technical symbols
    for sym in [
        '׳', '״', '±', '°', '⌀', '∅', 'Ø', '₪', '²', '³', '×', '–', '—', '[', ']', '{', '}', 'φ',
    ] {
        let g = render_builtin_glyph(sym, FontWidthProfile::ShxHebrew, 2.5, 1.0, 0.0);
        assert!(!g.polylines.is_empty(), "missing strokes for {sym:?}");
        assert_ne!(
            g.polylines, fallback.polylines,
            "symbol {sym:?} fell back to missing-glyph box"
        );
    }
}

#[test]
fn test_israeli_7bit_shx_font_detection_and_decoding() {
    use nimer_cad_text::{decode_israeli_7bit_shx_text, is_israeli_7bit_shx_font, EditableText};

    assert!(is_israeli_7bit_shx_font("SIVAN_M"));
    assert!(is_israeli_7bit_shx_font("sivan_m.shx"));
    assert!(is_israeli_7bit_shx_font("C:\\Fonts\\MORAN_M.shx"));
    assert!(is_israeli_7bit_shx_font("SIMPHEB"));
    assert!(is_israeli_7bit_shx_font("hebtxt"));
    assert!(is_israeli_7bit_shx_font("HEB2"));
    assert!(is_israeli_7bit_shx_font("michal_m.shx"));
    assert!(is_israeli_7bit_shx_font("oron.shx"));
    assert!(!is_israeli_7bit_shx_font("arial.ttf"));
    assert!(!is_israeli_7bit_shx_font("Miriam.ttf"));
    assert!(!is_israeli_7bit_shx_font("txt.shx"));
    assert!(!is_israeli_7bit_shx_font("simplex"));

    // Mirrored (`_m` / flag bit 2) Israeli SI-1452 SHX strings
    assert_eq!(
        decode_israeli_7bit_shx_text("p/ tufk", "SIVAN_M", 2).as_deref(),
        Some("פ. אוכל")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("eu emv prdukv", "SIVAN_M", 2).as_deref(),
        Some("קו קצה פרגולה")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("xuko", "SIVAN_M", 2).as_deref(),
        Some("סולם")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("01/1+ = H", "SIVAN_M", 2).as_deref(),
        Some("H = +1.10")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("ngev gs 90/1+", "SIVAN_M", 2).as_deref(),
        Some("מעקה עד +1.09")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("eun, ereg", "MORAN_M", 2).as_deref(),
        Some("קומת קרקע")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("j/ ahbv nn\"s", "SIVAN_M", 2).as_deref(),
        Some("ח. שינה ממ\"ד")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("nrpx,", "SIVAN_M", 2).as_deref(),
        Some("מרפסת")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("ncutv", "sivan_m", 2).as_deref(),
        Some("מבואה")
    );
    assert_eq!(
        decode_israeli_7bit_shx_text("jzh, ngrch, eb\"n 001 : 1", "MORAN_M", 2).as_deref(),
        Some("חזית מערבית קנ\"מ 1 : 100")
    );

    // Visual-order non-mirrored SHX font (`SIMPHEB`, flag 0)
    assert_eq!(
        decode_israeli_7bit_shx_text("vbha /j", "SIMPHEB", 0).as_deref(),
        Some("ח. שינה")
    );

    // Ambiguous `heb`/`hebtxt` must NOT corrupt English or area formulas
    assert_eq!(decode_israeli_7bit_shx_text("h=+2.30", "HEB", 0), None);
    assert_eq!(
        decode_israeli_7bit_shx_text("9.53 x 2.86 = 27.42", "HEB", 0),
        None
    );
    assert_eq!(decode_israeli_7bit_shx_text("ROOM 1", "hebtxt", 0), None);
    assert_eq!(decode_israeli_7bit_shx_text("1234", "SIVAN_M", 2), None);
    // Already-Unicode Hebrew must never be remapped
    assert_eq!(decode_israeli_7bit_shx_text("חדר שינה", "SIVAN_M", 2), None);

    // Untouched bytes round-trip guarantee remains intact
    let raw = b"p/ tufk";
    let editable = EditableText::from_bytes(raw, nimer_cad_text::CodePageHint::Auto);
    assert_eq!(editable.to_storage_bytes(), raw);
}

#[test]
fn israeli_encodings_mojibake_quotes_and_visual_normalization() {
    use nimer_cad_text::{
        decode_iso8859_8, normalize_hebrew_label, normalize_hebrew_quotes,
        normalize_israeli_cad_text, strip_bidi_controls, try_recover_cp1255_from_cp1252_str,
        CodePageHint, DetectedEncoding, EditableText, HebrewStyleContext,
    };

    // ISO-8859-8 Hebrew bytes: "שלום" (0xF9 0xEC 0xE5 0xED)
    let iso_bytes = [0xF9u8, 0xEC, 0xE5, 0xED];
    assert_eq!(decode_iso8859_8(&iso_bytes), "שלום");
    let ed_iso = EditableText::from_bytes(&iso_bytes, CodePageHint::Iso8859_8);
    assert_eq!(ed_iso.detected_encoding(), DetectedEncoding::Iso8859_8);
    assert_eq!(ed_iso.raw_string(), "שלום");
    assert_eq!(ed_iso.to_storage_bytes(), iso_bytes);

    // Windows-1255 bytes mis-decoded as Latin-1/CP1252: "קומת קרקע", "ממ\"ד", "חדר רטוב"
    let cp1255_floor = "÷åîú ÷ø÷ò";
    assert_eq!(
        try_recover_cp1255_from_cp1252_str(cp1255_floor).as_deref(),
        Some("קומת קרקע")
    );
    let cp1255_mamad = "îî\"ã";
    assert_eq!(
        try_recover_cp1255_from_cp1252_str(cp1255_mamad).as_deref(),
        Some("ממ\"ד")
    );
    let cp1255_wet = "çãø øèåá";
    assert_eq!(
        try_recover_cp1255_from_cp1252_str(cp1255_wet).as_deref(),
        Some("חדר רטוב")
    );

    // European words must NOT be misclassified as CP1255 Hebrew mojibake
    assert_eq!(try_recover_cp1255_from_cp1252_str("café"), None);
    assert_eq!(try_recover_cp1255_from_cp1252_str("résumé"), None);
    assert_eq!(try_recover_cp1255_from_cp1252_str("Straße"), None);
    assert_eq!(try_recover_cp1255_from_cp1252_str("Büro"), None);

    // \U+00xx escapes encoding DOS-862 Hebrew bytes: "ממד" = 0x8E 0x8E 0x83
    let uplus_dos = EditableText::from_raw_str(r"\U+008E\U+008E\U+0083");
    assert_eq!(uplus_dos.raw_string(), "ממד");

    // BiDi control stripping and Hebrew double-apostrophe quote normalization
    assert_eq!(
        strip_bidi_controls("\u{200F}\u{202B}ממ\"ד\u{202C}\u{FEFF}"),
        "ממ\"ד"
    );
    assert_eq!(
        normalize_hebrew_quotes("ממ''ד קנ''מ מ''ר"),
        "ממ\"ד קנ\"מ מ\"ר"
    );
    assert_eq!(
        normalize_hebrew_quotes("don't ''literal''"),
        "don't ''literal''"
    );

    // Full pipeline: visual RTL Hebrew stems, acronyms, trailing elevation signs, %%p
    assert_eq!(normalize_hebrew_label("ד\"ממ"), "ממ\"ד");
    assert_eq!(normalize_hebrew_label("ד''ממ"), "ממ\"ד");
    assert_eq!(normalize_hebrew_label("בוטר רדח"), "חדר רטוב");
    assert_eq!(normalize_hebrew_label("%%p0.00"), "±0.00");
    assert_eq!(normalize_hebrew_label("3.06+"), "+3.06");
    let ctx_visual = HebrewStyleContext {
        font_name: Some("hebtxt.shx".to_string()),
        ..Default::default()
    };
    let vis_res = normalize_israeli_cad_text("1:50 מ''נק", &ctx_visual);
    assert!(vis_res.visual_order_detected);
    assert_eq!(vis_res.logical_text, "קנ\"מ 1:50");
    // Logical Hebrew stays untouched
    assert_eq!(normalize_hebrew_label("קומת קרקע ±0.00"), "קומת קרקע ±0.00");
}
