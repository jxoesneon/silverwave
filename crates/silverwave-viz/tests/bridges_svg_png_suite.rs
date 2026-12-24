//! SVG/PNG bridge suite: proves `render_draw_cmds_to_svg` emits real
//! elements for every command kind, `render_draw_cmds_to_png` emits a
//! decodable PNG (magic, IHDR dims, CRC-checked chunks, stored-DEFLATE
//! scanlines) with rasterized geometry, and the previously ignored
//! renderer options (`SpiralOptions.playhead_length`/`fade`,
//! `SpectrumOptions.speed`, `PianorollOptions.smear`) change output.

#![forbid(unsafe_code)]

use silverwave_viz::{
    DrawCmd, LineCap, PianorollOptions, PianorollRenderer, RgbaColor, SilverWavePianoroll,
    SilverWaveSpectrum, SilverWaveSpiral, SpectrumOptions, SpectrumRenderer, SpiralOptions,
    SpiralRenderer, VizHap, VizViewport, base64_encode, render_draw_cmds_to_png,
    render_draw_cmds_to_svg,
};

const COL: RgbaColor = RgbaColor::new(255, 0, 0, 255);
const TAU: f32 = core::f32::consts::TAU;

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

/// Parses chunks, verifying each chunk CRC, and concatenates IDAT payloads.
fn png_idat(png: &[u8]) -> Vec<u8> {
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10], "PNG magic");
    let mut off = 8usize;
    let mut idat = Vec::new();
    let mut saw_iend = false;
    while off < png.len() {
        let len = u32::from_be_bytes(png[off..off + 4].try_into().unwrap()) as usize;
        let kind = &png[off + 4..off + 8];
        let data = &png[off + 8..off + 8 + len];
        let stored_crc = u32::from_be_bytes(png[off + 8 + len..off + 12 + len].try_into().unwrap());
        let mut crc_data = Vec::with_capacity(4 + len);
        crc_data.extend_from_slice(kind);
        crc_data.extend_from_slice(data);
        assert_eq!(stored_crc, crc32(&crc_data), "CRC for {kind:02x?}");
        if kind == b"IDAT" {
            idat.extend_from_slice(data);
        }
        if kind == b"IEND" {
            saw_iend = true;
        }
        off += 12 + len;
    }
    assert!(saw_iend, "IEND chunk present");
    idat
}

/// Inflates the zlib stream produced by the encoder (stored blocks only,
/// which is all `zlib_stored` emits) and returns the raw scanlines.
fn inflate_stored(zlib: &[u8]) -> Vec<u8> {
    assert_eq!(&zlib[..2], &[0x78, 0x01], "zlib header");
    let mut out = Vec::new();
    let mut off = 2usize;
    loop {
        let header = zlib[off];
        let fin = header & 1;
        assert_eq!(header & 0b110, 0, "stored block type");
        let len = u16::from_le_bytes(zlib[off + 1..off + 3].try_into().unwrap()) as usize;
        let nlen = u16::from_le_bytes(zlib[off + 3..off + 5].try_into().unwrap());
        assert_eq!(nlen, !(len as u16), "NLEN complement");
        out.extend_from_slice(&zlib[off + 5..off + 5 + len]);
        off += 5 + len;
        if fin == 1 {
            break;
        }
    }
    // Trailing Adler-32 of the inflated data.
    let adler = u32::from_be_bytes(zlib[off..off + 4].try_into().unwrap());
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in &out {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    assert_eq!(adler, (b << 16) | a, "Adler-32 of scanlines");
    out
}

fn decode_png(png: &[u8]) -> (u32, u32, Vec<[u8; 4]>) {
    let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert_eq!(&png[12..16], b"IHDR");
    let raw = inflate_stored(&png_idat(png));
    assert_eq!(raw.len(), h as usize * (1 + w as usize * 4));
    let mut px = Vec::with_capacity((w * h) as usize);
    for row in 0..h as usize {
        let start = row * (1 + w as usize * 4);
        assert_eq!(raw[start], 0, "filter byte 0");
        for x in 0..w as usize {
            let i = start + 1 + x * 4;
            px.push([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
        }
    }
    (w, h, px)
}

fn px(pixels: &[[u8; 4]], w: u32, x: u32, y: u32) -> [u8; 4] {
    pixels[(y * w + x) as usize]
}

#[test]
fn svg_emits_real_elements_for_every_command_kind() {
    let cmds = vec![
        DrawCmd::Clear { color: COL },
        DrawCmd::FillRect {
            x: 1.0,
            y: 2.0,
            w: 30.0,
            h: 10.0,
            color: COL,
        },
        DrawCmd::StrokeRect {
            x: 5.0,
            y: 5.0,
            w: 20.0,
            h: 8.0,
            thickness: 2.0,
            color: COL,
        },
        DrawCmd::Line {
            x1: 0.0,
            y1: 0.0,
            x2: 50.0,
            y2: 50.0,
            thickness: 1.5,
            cap: LineCap::Round,
            color: COL,
        },
        DrawCmd::Polyline {
            points: vec![(0.0, 0.0), (10.0, 5.0), (20.0, 0.0)],
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
            closed: false,
        },
        DrawCmd::Polyline {
            points: vec![(0.0, 0.0), (10.0, 5.0), (20.0, 0.0)],
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
            closed: true,
        },
        DrawCmd::Circle {
            cx: 25.0,
            cy: 25.0,
            radius: 10.0,
            fill: Some(COL),
            stroke: Some((2.0, COL)),
        },
        DrawCmd::Arc {
            cx: 25.0,
            cy: 25.0,
            radius: 12.0,
            start_rad: 0.0,
            end_rad: core::f32::consts::FRAC_PI_2,
            thickness: 2.0,
            cap: LineCap::Square,
            color: COL,
        },
        DrawCmd::Text {
            x: 3.0,
            y: 9.0,
            content: "a<b>&\"c\"".to_string(),
            font_family: "mono\"x".to_string(),
            size_px: 12.0,
            color: COL,
        },
    ];
    let svg = render_draw_cmds_to_svg(&cmds, 200, 100);
    assert!(svg.starts_with("<svg "), "{svg}");
    assert!(svg.contains("width=\"200\""), "{svg}");
    assert!(svg.contains("height=\"100\""), "{svg}");
    assert!(svg.contains("viewBox=\"0 0 200 100\""), "{svg}");
    assert!(
        svg.contains("<rect x=\"0\" y=\"0\" width=\"200\" height=\"100\""),
        "{svg}"
    );
    assert!(
        svg.contains("<rect x=\"1\" y=\"2\" width=\"30\" height=\"10\""),
        "{svg}"
    );
    assert!(
        svg.contains("fill=\"none\" stroke=\"#ff0000\" stroke-width=\"2\""),
        "{svg}"
    );
    assert!(
        svg.contains("<line x1=\"0\" y1=\"0\" x2=\"50\" y2=\"50\""),
        "{svg}"
    );
    assert!(svg.contains("<polyline points=\"0,0 10,5 20,0\""), "{svg}");
    assert!(svg.contains("<polygon points=\"0,0 10,5 20,0\""), "{svg}");
    assert!(
        svg.contains("<circle cx=\"25\" cy=\"25\" r=\"10\""),
        "{svg}"
    );
    assert!(svg.contains("<path d=\"M "), "{svg}");
    assert!(svg.contains("A 12 12 0 0 1"), "{svg}");
    assert!(svg.contains("stroke-linecap=\"round\""), "{svg}");
    assert!(svg.contains("<text x=\"3\" y=\"9\""), "{svg}");
    assert!(svg.contains("a&lt;b&gt;&amp;&quot;c&quot;"), "{svg}");
    assert!(svg.ends_with("</svg>"), "{svg}");
}

#[test]
fn svg_full_turn_arc_is_circle_and_nonfinite_is_skipped() {
    let full = render_draw_cmds_to_svg(
        &[DrawCmd::Arc {
            cx: 10.0,
            cy: 10.0,
            radius: 5.0,
            start_rad: 0.0,
            end_rad: TAU,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        }],
        20,
        20,
    );
    assert!(full.contains("<circle"), "{full}");
    let bad = render_draw_cmds_to_svg(
        &[DrawCmd::FillRect {
            x: f32::NAN,
            y: 0.0,
            w: 5.0,
            h: 5.0,
            color: COL,
        }],
        20,
        20,
    );
    assert!(!bad.contains("<rect"), "{bad}");
}

#[test]
fn png_magic_ihdr_dims_and_chunk_crcs() {
    let png = render_draw_cmds_to_png(
        &[DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 17.0,
            h: 9.0,
            color: COL,
        }],
        17,
        9,
    );
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    let (w, h, pixels) = decode_png(&png);
    assert_eq!((w, h), (17, 9));
    assert_eq!(px(&pixels, w, 3, 3), [255, 0, 0, 255]);

    // Zero dimensions clamp to a valid 1x1 PNG.
    let tiny = render_draw_cmds_to_png(&[], 0, 0);
    let (w, h, pixels) = decode_png(&tiny);
    assert_eq!((w, h), (1, 1));
    assert_eq!(pixels[0], [0, 0, 0, 0]);
}

#[test]
fn png_rasterizes_rect_line_polyline_circle_arc_and_text_placeholder() {
    let green = RgbaColor::new(0, 255, 0, 255);
    let blue = RgbaColor::new(0, 0, 255, 255);
    let cmds = vec![
        DrawCmd::Clear {
            color: RgbaColor::new(0, 0, 0, 255),
        },
        DrawCmd::FillRect {
            x: 2.0,
            y: 2.0,
            w: 6.0,
            h: 4.0,
            color: COL,
        },
        DrawCmd::Line {
            x1: 0.0,
            y1: 12.0,
            x2: 39.0,
            y2: 12.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: green,
        },
        DrawCmd::Circle {
            cx: 32.0,
            cy: 6.0,
            radius: 4.0,
            fill: Some(blue),
            stroke: None,
        },
        DrawCmd::Arc {
            cx: 32.0,
            cy: 6.0,
            radius: 4.0,
            start_rad: -core::f32::consts::FRAC_PI_2,
            end_rad: 0.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: green,
        },
        DrawCmd::Text {
            x: 1.0,
            y: 19.0,
            content: "abcd".to_string(),
            font_family: "mono".to_string(),
            size_px: 4.0,
            color: COL,
        },
    ];
    let png = render_draw_cmds_to_png(&cmds, 40, 20);
    let (w, _h, pixels) = decode_png(&png);
    assert_eq!(px(&pixels, w, 3, 3), [255, 0, 0, 255], "fill rect");
    assert_eq!(px(&pixels, w, 20, 12), [0, 255, 0, 255], "horizontal line");
    assert_eq!(
        px(&pixels, w, 32, 6),
        [0, 0, 255, 255],
        "circle fill centre"
    );
    // Arc top point (32, 2) is on the radius-4 ring at -90°.
    assert_eq!(px(&pixels, w, 32, 2), [0, 255, 0, 255], "arc top");
    // Text placeholder: x=1 width 4*4*0.6=9.6, y in [15,19).
    assert_eq!(px(&pixels, w, 5, 17), [255, 0, 0, 255], "text placeholder");
    assert_eq!(
        px(&pixels, w, 39, 2),
        [0, 0, 0, 255],
        "untouched stays clear-black"
    );
}

#[test]
fn base64_known_vectors() {
    assert_eq!(base64_encode(&[]), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
    let png = render_draw_cmds_to_png(&[], 2, 2);
    assert!(base64_encode(&png).starts_with("iVBORw0KGgo"));
}

#[test]
fn spiral_playhead_length_changes_hand_length() {
    let vp = VizViewport::default();
    let hap = VizHap::new(0.0, 1.0, 60.0);
    let hand_len = |playhead_length: f32| {
        let opts = SpiralOptions {
            playhead_length,
            fade: false,
            ..SpiralOptions::default()
        };
        let cmds = SilverWaveSpiral::render_spiral(std::slice::from_ref(&hap), 0.5, &opts, &vp);
        match cmds.last().unwrap() {
            DrawCmd::Line { x2, y2, .. } => {
                ((x2 - vp.width * 0.5).powi(2) + (y2 - vp.height * 0.5).powi(2)).sqrt()
            }
            other => panic!("expected playhead Line, got {other:?}"),
        }
    };
    let short = hand_len(0.25);
    let long = hand_len(0.75);
    assert!(long > short, "{short} vs {long}");
    assert!(((long / short) - 3.0).abs() < 0.01, "{short} {long}");
    // Non-finite falls back to the legacy 0.9 fraction.
    let fallback = hand_len(f32::NAN);
    let max_r = vp.width.min(vp.height) * 0.5;
    assert!(
        (fallback - max_r * 0.9).abs() < 0.01,
        "{fallback} vs {}",
        max_r * 0.9
    );
}

#[test]
fn spiral_fade_dims_distant_haps_only() {
    let vp = VizViewport::default();
    let arc_color = |hap: &VizHap, now: f64, fade: bool| {
        let opts = SpiralOptions {
            fade,
            ..SpiralOptions::default()
        };
        let cmds = SilverWaveSpiral::render_spiral(std::slice::from_ref(hap), now, &opts, &vp);
        match &cmds[0] {
            DrawCmd::Arc { color, .. } => *color,
            other => panic!("expected Arc, got {other:?}"),
        }
    };
    let future = VizHap::new(3.0, 4.0, 60.0);
    let faded = arc_color(&future, 0.25, true);
    let solid = arc_color(&future, 0.25, false);
    assert_ne!(faded, solid);
    assert!(faded.a < solid.a, "{faded:?} vs {solid:?}");
    assert_eq!((faded.r, faded.g, faded.b), (solid.r, solid.g, solid.b));

    // Active hap (distance 0) is unaffected by fade.
    let active = VizHap::new(0.0, 1.0, 60.0);
    assert_eq!(
        arc_color(&active, 0.25, true),
        arc_color(&active, 0.25, false)
    );
}

#[test]
fn spectrum_speed_scrolls_bins_by_speed_times_now() {
    let vp = VizViewport::default();
    let bins = [-80.0f32, -10.0, -70.0, -20.0, -60.0, -30.0, -50.0, -40.0];
    let points_at = |speed: u32, now: f64| {
        let opts = SpectrumOptions {
            speed,
            ..SpectrumOptions::default()
        };
        let cmds = SilverWaveSpectrum::render_spectrum_at(&bins, 48_000, &opts, &vp, now);
        match &cmds[0] {
            DrawCmd::Polyline { points, .. } => points.clone(),
            other => panic!("expected Polyline, got {other:?}"),
        }
    };
    let still = points_at(0, 2.0);
    let fast = points_at(3, 2.0);
    assert_ne!(still, fast, "speed must change the trace");
    // now=0: every speed collapses to the stateless legacy output.
    let legacy =
        SilverWaveSpectrum::render_spectrum(&bins, 48_000, &SpectrumOptions::default(), &vp);
    if let DrawCmd::Polyline { points, .. } = &legacy[0] {
        assert_eq!(*points, points_at(1, 0.0));
        assert_eq!(*points, points_at(9, 0.0));
    } else {
        panic!("expected Polyline");
    }
    // Trait entry point agrees with the inherent one.
    let via_trait = <SilverWaveSpectrum as SpectrumRenderer>::render_spectrum_at(
        &bins,
        48_000,
        &SpectrumOptions {
            speed: 3,
            ..SpectrumOptions::default()
        },
        &vp,
        2.0,
    );
    if let DrawCmd::Polyline { points, .. } = &via_trait[0] {
        assert_eq!(*points, fast);
    } else {
        panic!("expected Polyline");
    }
}

#[test]
fn pianoroll_smear_adds_faded_ghosts_behind_the_hap() {
    let vp = VizViewport::default();
    let hap = VizHap::new(0.0, 1.0, 60.0);
    let plain = SilverWavePianoroll::render_pianoroll(
        std::slice::from_ref(&hap),
        0.5,
        &PianorollOptions::default(),
        &vp,
    );
    assert_eq!(plain.len(), 2, "rect + playhead: {plain:?}");

    let smeared = SilverWavePianoroll::render_pianoroll(
        std::slice::from_ref(&hap),
        0.5,
        &PianorollOptions {
            smear: true,
            ..PianorollOptions::default()
        },
        &vp,
    );
    assert_eq!(smeared.len(), 4, "2 ghosts + rect + playhead: {smeared:?}");
    let (ghost_x, ghost_a) = match &smeared[0] {
        DrawCmd::FillRect { x, color, .. } => (*x, color.a),
        other => panic!("expected ghost FillRect, got {other:?}"),
    };
    let (main_x, main_a) = match &smeared[2] {
        DrawCmd::FillRect { x, color, .. } => (*x, color.a),
        other => panic!("expected main FillRect, got {other:?}"),
    };
    assert!(
        ghost_x < main_x,
        "ghost trails behind: {ghost_x} vs {main_x}"
    );
    assert!(ghost_a < main_a, "ghost is faded: {ghost_a} vs {main_a}");
    assert_eq!(ghost_a, 89, "255 * 0.35 rounded");
}

#[test]
fn svg_skips_degenerate_variants_and_escapes_apostrophes() {
    // Every command kind with non-finite geometry (or a negative
    // radius, or a neither-fill-nor-stroke circle) is skipped, so
    // the document stays valid XML with no stray elements.
    let skipped: Vec<DrawCmd> = vec![
        DrawCmd::StrokeRect {
            x: f32::NAN,
            y: 0.0,
            w: 5.0,
            h: 5.0,
            thickness: 1.0,
            color: COL,
        },
        DrawCmd::StrokeRect {
            x: 0.0,
            y: 0.0,
            w: 5.0,
            h: 5.0,
            thickness: f32::INFINITY,
            color: COL,
        },
        DrawCmd::Line {
            x1: 0.0,
            y1: f32::NAN,
            x2: 5.0,
            y2: 5.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        },
        DrawCmd::Polyline {
            points: Vec::new(),
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
            closed: false,
        },
        DrawCmd::Polyline {
            points: vec![(0.0, 0.0), (f32::NAN, 1.0)],
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
            closed: true,
        },
        DrawCmd::Polyline {
            points: vec![(0.0, 0.0), (1.0, 1.0)],
            thickness: f32::NAN,
            cap: LineCap::Butt,
            color: COL,
            closed: false,
        },
        DrawCmd::Circle {
            cx: 5.0,
            cy: 5.0,
            radius: -1.0,
            fill: Some(COL),
            stroke: None,
        },
        DrawCmd::Circle {
            cx: f32::INFINITY,
            cy: 5.0,
            radius: 2.0,
            fill: Some(COL),
            stroke: None,
        },
        DrawCmd::Circle {
            cx: 5.0,
            cy: 5.0,
            radius: 2.0,
            fill: None,
            stroke: None,
        },
        DrawCmd::Arc {
            cx: 5.0,
            cy: 5.0,
            radius: -2.0,
            start_rad: 0.0,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        },
        DrawCmd::Arc {
            cx: 5.0,
            cy: 5.0,
            radius: 2.0,
            start_rad: f32::NAN,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        },
        DrawCmd::Text {
            x: f32::NAN,
            y: 5.0,
            content: "x".to_string(),
            font_family: "mono".to_string(),
            size_px: 10.0,
            color: COL,
        },
    ];
    for cmd in &skipped {
        let svg = render_draw_cmds_to_svg(std::slice::from_ref(cmd), 20, 20);
        assert!(
            !svg.contains("<rect x=\"0\"")
                && !svg.contains("<line")
                && !svg.contains("<polyline")
                && !svg.contains("<polygon")
                && !svg.contains("<circle")
                && !svg.contains("<path")
                && !svg.contains("<text"),
            "degenerate {cmd:?} should be skipped: {svg}"
        );
    }

    // Apostrophes escape in both content and font-family.
    let svg = render_draw_cmds_to_svg(
        &[DrawCmd::Text {
            x: 1.0,
            y: 2.0,
            content: "it's".to_string(),
            font_family: "o'clock".to_string(),
            size_px: 10.0,
            color: COL,
        }],
        20,
        20,
    );
    assert!(svg.contains("it&apos;s"), "{svg}");
    assert!(svg.contains("o&apos;clock"), "{svg}");

    // Non-finite stroke thickness formats as 0 via svg_num, and a
    // tiny negative coordinate that rounds to -0.00 collapses to 0.
    let svg = render_draw_cmds_to_svg(
        &[
            DrawCmd::Circle {
                cx: 5.0,
                cy: 5.0,
                radius: 2.0,
                fill: Some(COL),
                stroke: Some((f32::NAN, COL)),
            },
            DrawCmd::FillRect {
                x: -0.001,
                y: -0.0,
                w: 5.0,
                h: 5.0,
                color: COL,
            },
        ],
        20,
        20,
    );
    assert!(svg.contains("stroke-width=\"0\""), "{svg}");
    assert!(svg.contains("<rect x=\"0\" y=\"0\""), "{svg}");
    assert!(!svg.contains("-0"), "{svg}");
}

#[test]
fn png_stroke_rect_polyline_closed_and_degenerate_shapes() {
    let green = RgbaColor::new(0, 255, 0, 255);
    // StrokeRect: border bands only, interior untouched. Negative
    // w/h normalize; NaN thickness falls back to 1px.
    let png = render_draw_cmds_to_png(
        &[
            DrawCmd::Clear {
                color: RgbaColor::new(0, 0, 0, 255),
            },
            DrawCmd::StrokeRect {
                x: 12.0,
                y: 10.0,
                w: -8.0,
                h: -6.0,
                thickness: f32::NAN,
                color: green,
            },
        ],
        20,
        16,
    );
    let (w, _h, pixels) = decode_png(&png);
    assert_eq!(px(&pixels, w, 4, 4), [0, 255, 0, 255], "top-left corner");
    assert_eq!(
        px(&pixels, w, 11, 9),
        [0, 255, 0, 255],
        "bottom-right corner"
    );
    assert_eq!(px(&pixels, w, 8, 7), [0, 0, 0, 255], "interior stays clear");

    // Closed polyline draws the closing segment; open does not.
    let tri = [(2.0, 2.0), (12.0, 2.0), (7.0, 10.0)];
    let closed_png = render_draw_cmds_to_png(
        &[DrawCmd::Polyline {
            points: tri.to_vec(),
            thickness: 1.0,
            cap: LineCap::Butt,
            color: green,
            closed: true,
        }],
        16,
        14,
    );
    let (w, _h, closed_px) = decode_png(&closed_png);
    assert_eq!(px(&closed_px, w, 4, 6), [0, 255, 0, 255], "closing segment");

    let open_png = render_draw_cmds_to_png(
        &[DrawCmd::Polyline {
            points: tri.to_vec(),
            thickness: 1.0,
            cap: LineCap::Butt,
            color: green,
            closed: false,
        }],
        16,
        14,
    );
    let (_w, _h, open_px) = decode_png(&open_png);
    assert_eq!(
        px(&open_px, w, 4, 6),
        [0, 0, 0, 0],
        "open polyline has no closing segment"
    );

    // Single-point polyline stamps one dot; a NaN point stamps none.
    let dot_png = render_draw_cmds_to_png(
        &[DrawCmd::Polyline {
            points: vec![(5.5, 5.5)],
            thickness: 1.0,
            cap: LineCap::Butt,
            color: green,
            closed: false,
        }],
        12,
        12,
    );
    let (w, _h, dot_px) = decode_png(&dot_png);
    assert_eq!(px(&dot_px, w, 5, 5), [0, 255, 0, 255], "single-point stamp");

    let nan_png = render_draw_cmds_to_png(
        &[
            DrawCmd::FillRect {
                x: f32::NAN,
                y: 0.0,
                w: 5.0,
                h: 5.0,
                color: green,
            },
            DrawCmd::Line {
                x1: f32::NAN,
                y1: 0.0,
                x2: 5.0,
                y2: 5.0,
                thickness: 1.0,
                cap: LineCap::Butt,
                color: green,
            },
            DrawCmd::Polyline {
                points: vec![(f32::NAN, 5.0)],
                thickness: 1.0,
                cap: LineCap::Butt,
                color: green,
                closed: false,
            },
            DrawCmd::Circle {
                cx: 5.0,
                cy: 5.0,
                radius: -3.0,
                fill: Some(green),
                stroke: None,
            },
            DrawCmd::Circle {
                cx: f32::NAN,
                cy: 5.0,
                radius: 3.0,
                fill: Some(green),
                stroke: None,
            },
            DrawCmd::Arc {
                cx: 5.0,
                cy: 5.0,
                radius: f32::NAN,
                start_rad: 0.0,
                end_rad: 1.0,
                thickness: 1.0,
                cap: LineCap::Butt,
                color: green,
            },
            DrawCmd::Text {
                x: 1.0,
                y: 5.0,
                content: String::new(),
                font_family: "mono".to_string(),
                size_px: 10.0,
                color: green,
            },
            DrawCmd::Text {
                x: 1.0,
                y: 5.0,
                content: "x".to_string(),
                font_family: "mono".to_string(),
                size_px: 0.0,
                color: green,
            },
            DrawCmd::Text {
                x: f32::NAN,
                y: 5.0,
                content: "x".to_string(),
                font_family: "mono".to_string(),
                size_px: 10.0,
                color: green,
            },
        ],
        12,
        12,
    );
    let (_w, _h, nan_px) = decode_png(&nan_png);
    assert!(
        nan_px.iter().all(|p| *p == [0, 0, 0, 0]),
        "all degenerate shapes skipped: {nan_px:?}"
    );

    // Circle with a non-finite/zero stroke thickness contributes its
    // fill only (stroke radius contribution collapses to 0).
    for t in [f32::NAN, 0.0, -1.0] {
        let png = render_draw_cmds_to_png(
            &[DrawCmd::Circle {
                cx: 6.0,
                cy: 6.0,
                radius: 3.0,
                fill: Some(green),
                stroke: Some((t, COL)),
            }],
            14,
            14,
        );
        let (w, _h, pixels) = decode_png(&png);
        assert_eq!(px(&pixels, w, 6, 6), [0, 255, 0, 255], "fill centre t={t}");
    }
}

#[test]
fn png_alpha_compositing_and_transparent_noop() {
    let png = render_draw_cmds_to_png(
        &[
            DrawCmd::FillRect {
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                color: RgbaColor::new(255, 0, 0, 255),
            },
            DrawCmd::FillRect {
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                color: RgbaColor::new(0, 0, 255, 0),
            },
        ],
        8,
        8,
    );
    let (w, _h, pixels) = decode_png(&png);
    assert_eq!(px(&pixels, w, 4, 4), [255, 0, 0, 255], "transparent source");

    // Half-alpha blue over opaque red alpha-composites per channel:
    // r = 255*(1-128/255) = 127, b = 255*(128/255) = 128.
    let png = render_draw_cmds_to_png(
        &[
            DrawCmd::FillRect {
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                color: RgbaColor::new(255, 0, 0, 255),
            },
            DrawCmd::FillRect {
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                color: RgbaColor::new(0, 0, 255, 128),
            },
        ],
        8,
        8,
    );
    let (w, _h, pixels) = decode_png(&png);
    let blended = px(&pixels, w, 4, 4);
    assert!(
        blended[0].abs_diff(127) <= 1 && blended[2].abs_diff(128) <= 1 && blended[3] == 255,
        "alpha composite: {blended:?}"
    );

    // Semi-transparent source over empty canvas lands verbatim.
    let png = render_draw_cmds_to_png(
        &[DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 4.0,
            color: RgbaColor::new(0, 0, 255, 128),
        }],
        4,
        4,
    );
    let (w, _h, pixels) = decode_png(&png);
    assert_eq!(px(&pixels, w, 2, 2), [0, 0, 255, 128]);
}

#[test]
fn png_dimension_clamp_bounds() {
    let png = render_draw_cmds_to_png(&[], 5000, 2);
    let (w, h, _pixels) = decode_png(&png);
    assert_eq!((w, h), (4096, 2));
    let png = render_draw_cmds_to_png(&[], 3, 7000);
    let (w, h, _pixels) = decode_png(&png);
    assert_eq!((w, h), (3, 4096));
}

#[test]
fn spectrum_trait_default_ignores_now_and_phase_wraps() {
    struct Legacy;
    impl SpectrumRenderer for Legacy {
        fn render_spectrum(
            bins_db: &[f32],
            sample_rate: u32,
            opts: &SpectrumOptions,
            viewport: &VizViewport,
        ) -> Vec<DrawCmd> {
            SilverWaveSpectrum::render_spectrum(bins_db, sample_rate, opts, viewport)
        }
    }
    let vp = VizViewport::default();
    let bins = [-80.0f32, -10.0, -70.0, -20.0, -60.0, -30.0, -50.0, -40.0];
    let opts = SpectrumOptions {
        speed: 3,
        ..SpectrumOptions::default()
    };
    let stateless = Legacy::render_spectrum(&bins, 48_000, &opts, &vp);
    let at_now = Legacy::render_spectrum_at(&bins, 48_000, &opts, &vp, 7.5);
    assert_eq!(stateless, at_now, "trait default must ignore now");

    let points_at = |speed: u32, now: f64| {
        let o = SpectrumOptions {
            speed,
            ..SpectrumOptions::default()
        };
        match &SilverWaveSpectrum::render_spectrum_at(&bins, 48_000, &o, &vp, now)[0] {
            DrawCmd::Polyline { points, .. } => points.clone(),
            other => panic!("expected Polyline, got {other:?}"),
        }
    };
    let legacy = points_at(3, 0.0);
    assert_eq!(points_at(3, -5.0), legacy);
    assert_eq!(points_at(3, f64::NAN), legacy);
    assert_eq!(points_at(3, f64::INFINITY), legacy);
    assert_eq!(points_at(3, 1_000_000_000.0), legacy);
    assert_eq!(points_at(u32::MAX, 1.0e300), points_at(u32::MAX, 0.0));
    assert_eq!(points_at(4, 2.0), legacy);
}

#[test]
fn pianoroll_smear_vertical_flip_and_stroke_ghost_combos() {
    let vp = VizViewport::default();
    let hap = VizHap::new(0.0, 1.0, 60.0);
    for (vertical, flip_time) in [(true, false), (true, true), (false, true)] {
        let opts = PianorollOptions {
            vertical,
            flip_time,
            smear: true,
            stroke: true,
            ..PianorollOptions::default()
        };
        let cmds =
            SilverWavePianoroll::render_pianoroll(std::slice::from_ref(&hap), 0.5, &opts, &vp);
        assert_eq!(cmds.len(), 4, "v={vertical} flip={flip_time}: {cmds:?}");
        assert!(
            matches!(&cmds[0], DrawCmd::StrokeRect { .. }),
            "stroke ghost expected: {cmds:?}"
        );
        assert!(
            matches!(&cmds[2], DrawCmd::StrokeRect { .. }),
            "stroke main rect expected: {cmds:?}"
        );
        let (ghost, main) = match (&cmds[0], &cmds[2]) {
            (
                DrawCmd::StrokeRect { x: gx, y: gy, .. },
                DrawCmd::StrokeRect { x: mx, y: my, .. },
            ) => ((*gx, *gy), (*mx, *my)),
            (g, m) => panic!("expected stroke rects, got {g:?} and {m:?}"),
        };
        if vertical {
            assert_eq!(ghost.0, main.0, "vertical ghost keeps x");
            if flip_time {
                assert!(
                    ghost.1 > main.1,
                    "flipped ghost trails +y: {ghost:?} vs {main:?}"
                );
            } else {
                assert!(ghost.1 < main.1, "ghost trails -y: {ghost:?} vs {main:?}");
            }
        } else {
            assert_eq!(ghost.1, main.1, "horizontal ghost keeps y");
            assert!(
                ghost.0 > main.0,
                "flipped ghost trails +x: {ghost:?} vs {main:?}"
            );
        }
    }

    let folded = SilverWavePianoroll::render_pianoroll(
        &[VizHap::new(0.0, 1.0, 120.0)],
        0.5,
        &PianorollOptions {
            vertical: true,
            smear: true,
            fold: true,
            ..PianorollOptions::default()
        },
        &vp,
    );
    assert_eq!(folded.len(), 4, "folded smear frame: {folded:?}");
}

#[test]
fn spiral_playhead_length_clamps_and_steady_mode_is_time_invariant() {
    let vp = VizViewport::default();
    let hap = VizHap::new(0.0, 1.0, 60.0);
    let hand_len = |playhead_length: f32, steady: f32, now: f64| {
        let opts = SpiralOptions {
            playhead_length,
            steady,
            fade: false,
            ..SpiralOptions::default()
        };
        let cmds = SilverWaveSpiral::render_spiral(std::slice::from_ref(&hap), now, &opts, &vp);
        match cmds.last().unwrap() {
            DrawCmd::Line { x2, y2, .. } => {
                ((x2 - vp.width * 0.5).powi(2) + (y2 - vp.height * 0.5).powi(2)).sqrt()
            }
            other => panic!("expected playhead Line, got {other:?}"),
        }
    };
    let max_r = vp.width.min(vp.height) * 0.5;
    assert_eq!(hand_len(-1.0, 0.0, 0.5), 0.0);
    assert!((hand_len(2.0, 0.0, 0.5) - max_r).abs() < 0.01);
    assert!((hand_len(f32::INFINITY, 0.0, 0.5) - max_r * 0.9).abs() < 0.01);
    assert!((hand_len(f32::NEG_INFINITY, 0.0, 0.5) - max_r * 0.9).abs() < 0.01);

    let arc_at = |now: f64| {
        let opts = SpiralOptions {
            steady: 1.0,
            fade: true,
            ..SpiralOptions::default()
        };
        let cmds = SilverWaveSpiral::render_spiral(std::slice::from_ref(&hap), now, &opts, &vp);
        match &cmds[0] {
            DrawCmd::Arc {
                radius,
                start_rad,
                end_rad,
                color,
                ..
            } => (*radius, *start_rad, *end_rad, *color),
            other => panic!("expected Arc, got {other:?}"),
        }
    };
    assert_eq!(arc_at(0.25), arc_at(3.75));
    let steady_col = arc_at(0.25).3;
    assert_eq!(
        steady_col, vp.theme_gutter_fg,
        "steady arcs use the inactive color unfaded"
    );
    assert_ne!(hand_len(0.9, 1.0, 0.25), hand_len(0.9, 1.0, 0.75) + 1.0);
}

#[test]
fn svg_and_png_negative_size_rects_normalize() {
    // Negative w/h rects normalize to their positive-extent form in
    // both bridges (start corner moves, extent flips sign).
    let svg = render_draw_cmds_to_svg(
        &[
            DrawCmd::FillRect {
                x: 10.0,
                y: 20.0,
                w: -4.0,
                h: -6.0,
                color: COL,
            },
            DrawCmd::StrokeRect {
                x: 30.0,
                y: 40.0,
                w: -8.0,
                h: -2.0,
                thickness: 1.0,
                color: COL,
            },
        ],
        100,
        100,
    );
    assert!(
        svg.contains("<rect x=\"6\" y=\"14\" width=\"4\" height=\"6\""),
        "{svg}"
    );
    assert!(
        svg.contains("<rect x=\"22\" y=\"38\" width=\"8\" height=\"2\""),
        "{svg}"
    );

    // Zero-length arc (start == end) emits nothing, not a circle.
    let svg = render_draw_cmds_to_svg(
        &[DrawCmd::Arc {
            cx: 10.0,
            cy: 10.0,
            radius: 4.0,
            start_rad: 1.0,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        }],
        30,
        30,
    );
    assert!(!svg.contains("<circle"), "{svg}");
    assert!(!svg.contains("<path"), "{svg}");

    // PNG fill with negative extents paints the normalized box, and
    // a finite-thickness stroke paints a multi-pixel border.
    let png = render_draw_cmds_to_png(
        &[
            DrawCmd::FillRect {
                x: 10.0,
                y: 8.0,
                w: -6.0,
                h: -4.0,
                color: COL,
            },
            DrawCmd::StrokeRect {
                x: 1.0,
                y: 1.0,
                w: 8.0,
                h: 6.0,
                thickness: 2.0,
                color: RgbaColor::new(0, 255, 0, 255),
            },
        ],
        16,
        12,
    );
    let (w, _h, pixels) = decode_png(&png);
    assert_eq!(
        px(&pixels, w, 9, 7),
        [255, 0, 0, 255],
        "normalized fill box"
    );
    assert_eq!(px(&pixels, w, 1, 1), [0, 255, 0, 255], "2px stroke corner");
    assert_eq!(
        px(&pixels, w, 2, 2),
        [0, 255, 0, 255],
        "2px stroke inner band"
    );
    assert_eq!(
        px(&pixels, w, 4, 3),
        [0, 0, 0, 0],
        "stroke interior untouched"
    );

    // PNG arc with non-positive thickness falls back to 1px, and a
    // full-turn arc paints the whole ring.
    let green = RgbaColor::new(0, 255, 0, 255);
    let png = render_draw_cmds_to_png(
        &[DrawCmd::Arc {
            cx: 8.0,
            cy: 8.0,
            radius: 4.0,
            start_rad: 0.0,
            end_rad: TAU,
            thickness: 0.0,
            cap: LineCap::Butt,
            color: green,
        }],
        18,
        18,
    );
    let (w, _h, pixels) = decode_png(&png);
    assert_eq!(
        px(&pixels, w, 11, 8),
        [0, 255, 0, 255],
        "full-turn ring east"
    );
    assert_eq!(
        px(&pixels, w, 4, 8),
        [0, 255, 0, 255],
        "full-turn ring west"
    );
    assert_eq!(
        px(&pixels, w, 8, 11),
        [0, 255, 0, 255],
        "full-turn ring south"
    );
    assert_eq!(px(&pixels, w, 8, 8), [0, 0, 0, 0], "ring centre untouched");
}
