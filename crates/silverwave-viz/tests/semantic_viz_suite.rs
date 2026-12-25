//! Semantic braille/exporter/renderer-options suite: proves rasterization
//! fills/interpolates geometry (not just endpoints/centers), FLAC output
//! is a structurally complete stream, and previously ignored pianoroll
//! options (`overscan`, `fold`, `fill`/`fill_active`) affect output.

#![forbid(unsafe_code)]

use silverwave_viz::{
    AudioExportFormat, DeterministicAudioExporter, DrawCmd, ExportConfig, LineCap,
    PianorollOptions, PianorollRenderer, RgbaColor, SilverWavePianoroll, VizHap, VizViewport,
    render_draw_cmds_to_braille,
};

const COL: RgbaColor = RgbaColor::new(255, 255, 255, 255);
const BLANK: char = '\u{2800}';

fn crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[test]
fn braille_filled_rect_fills_and_stroked_rect_outlines() {
    let filled = render_draw_cmds_to_braille(
        &[DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 50.0,
            color: COL,
        }],
        4,
        1,
        200.0,
        50.0,
    );
    assert_eq!(filled, "\u{28FF}\u{28FF}\u{28FF}\u{28FF}");

    let rect = |filled: bool| {
        let cmd = if filled {
            DrawCmd::FillRect {
                x: 50.0,
                y: 10.0,
                w: 100.0,
                h: 30.0,
                color: COL,
            }
        } else {
            DrawCmd::StrokeRect {
                x: 50.0,
                y: 10.0,
                w: 100.0,
                h: 30.0,
                thickness: 1.0,
                color: COL,
            }
        };
        render_draw_cmds_to_braille(&[cmd], 10, 3, 200.0, 50.0)
    };
    let filled_count = rect(true).chars().filter(|&c| c != BLANK).count();
    let stroked_count = rect(false).chars().filter(|&c| c != BLANK).count();
    assert!(
        filled_count > stroked_count,
        "{filled_count} vs {stroked_count}"
    );
}

#[test]
fn braille_lines_and_polylines_are_continuous() {
    // A horizontal mid-line must touch every cell in the row (the old
    // fixed 8-step sampler left most cells blank).
    let out = render_draw_cmds_to_braille(
        &[DrawCmd::Line {
            x1: 0.0,
            y1: 25.0,
            x2: 200.0,
            y2: 25.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        }],
        32,
        1,
        200.0,
        50.0,
    );
    assert_eq!(out.chars().count(), 32);
    assert!(out.chars().all(|c| c == '\u{2824}'), "{out:?}");

    let out = render_draw_cmds_to_braille(
        &[DrawCmd::Polyline {
            points: vec![(0.0, 25.0), (200.0, 25.0)],
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
            closed: false,
        }],
        32,
        1,
        200.0,
        50.0,
    );
    assert!(out.chars().all(|c| c == '\u{2824}'), "{out:?}");
}

#[test]
fn braille_circle_uses_radius_and_fill_arc_uses_sweep() {
    let ring = render_draw_cmds_to_braille(
        &[DrawCmd::Circle {
            cx: 100.0,
            cy: 25.0,
            radius: 20.0,
            fill: None,
            stroke: Some((1.0, COL)),
        }],
        16,
        4,
        200.0,
        50.0,
    );
    let lines: Vec<&str> = ring.lines().collect();
    let top_mid = lines[0].chars().nth(8).unwrap();
    let centre = lines[1].chars().nth(8).unwrap();
    assert_ne!(top_mid, BLANK, "ring top should be plotted: {ring:?}");
    assert_eq!(centre, BLANK, "ring centre must stay empty: {ring:?}");

    let disc = render_draw_cmds_to_braille(
        &[DrawCmd::Circle {
            cx: 100.0,
            cy: 25.0,
            radius: 20.0,
            fill: Some(COL),
            stroke: None,
        }],
        16,
        4,
        200.0,
        50.0,
    );
    let centre = disc.lines().nth(1).unwrap().chars().nth(8).unwrap();
    assert_ne!(centre, BLANK, "filled disc centre: {disc:?}");

    // Quarter arc from top (-90°) to right (0°): bottom midpoint stays blank.
    let arc = render_draw_cmds_to_braille(
        &[DrawCmd::Arc {
            cx: 100.0,
            cy: 25.0,
            radius: 20.0,
            start_rad: -core::f32::consts::FRAC_PI_2,
            end_rad: 0.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        }],
        16,
        4,
        200.0,
        50.0,
    );
    let arc_lines: Vec<&str> = arc.lines().collect();
    assert_ne!(arc_lines[0].chars().nth(8).unwrap(), BLANK, "{arc:?}");
    assert_eq!(arc_lines[3].chars().nth(8).unwrap(), BLANK, "{arc:?}");
}

#[test]
fn braille_text_spreads_glyphs_and_clear_blanks() {
    let out = render_draw_cmds_to_braille(
        &[DrawCmd::Text {
            x: 0.0,
            y: 0.0,
            content: "abcd".to_string(),
            font_family: "mono".to_string(),
            size_px: 10.0,
            color: COL,
        }],
        16,
        1,
        200.0,
        50.0,
    );
    let cells: Vec<char> = out.chars().collect();
    assert_ne!(cells[0], BLANK, "{out:?}");
    assert_ne!(cells[1], BLANK, "{out:?}");
    assert_eq!(cells[2], BLANK, "{out:?}");

    let cleared = render_draw_cmds_to_braille(
        &[
            DrawCmd::Line {
                x1: 0.0,
                y1: 25.0,
                x2: 200.0,
                y2: 25.0,
                thickness: 1.0,
                cap: LineCap::Butt,
                color: COL,
            },
            DrawCmd::Clear { color: COL },
        ],
        4,
        1,
        200.0,
        50.0,
    );
    assert!(cleared.chars().all(|c| c == BLANK), "{cleared:?}");
}

fn braille_blank(cmd: DrawCmd) -> String {
    render_draw_cmds_to_braille(&[cmd], 8, 2, 200.0, 50.0)
}

fn nonblank_count(out: &str) -> usize {
    // Row separators are not plotted cells.
    out.chars().filter(|&c| c != BLANK && c != '\n').count()
}

#[test]
fn braille_nonfinite_and_negative_geometry_plots_nothing() {
    let nan = f32::NAN;
    let cases = [
        // Line endpoints rejected by the clipper's finite check.
        DrawCmd::Line {
            x1: nan,
            y1: 0.0,
            x2: 100.0,
            y2: 10.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        },
        DrawCmd::Line {
            x1: 0.0,
            y1: 0.0,
            x2: f32::INFINITY,
            y2: 10.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        },
        // Rects with a non-finite coordinate are dropped wholesale.
        DrawCmd::FillRect {
            x: nan,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            color: COL,
        },
        DrawCmd::StrokeRect {
            x: 0.0,
            y: f32::INFINITY,
            w: 10.0,
            h: 10.0,
            thickness: 1.0,
            color: COL,
        },
        // Negative radius / non-finite centre circles are dropped.
        DrawCmd::Circle {
            cx: 100.0,
            cy: 25.0,
            radius: -1.0,
            fill: Some(COL),
            stroke: Some((1.0, COL)),
        },
        DrawCmd::Circle {
            cx: nan,
            cy: 25.0,
            radius: 10.0,
            fill: None,
            stroke: Some((1.0, COL)),
        },
        // Negative radius / non-finite angles arcs are dropped.
        DrawCmd::Arc {
            cx: 100.0,
            cy: 25.0,
            radius: -5.0,
            start_rad: 0.0,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        },
        DrawCmd::Arc {
            cx: 100.0,
            cy: 25.0,
            radius: 5.0,
            start_rad: nan,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
        },
        // Text and single-point polylines at non-finite positions plot
        // through `plot_px`, which rejects them there.
        DrawCmd::Text {
            x: nan,
            y: 0.0,
            content: "a".to_string(),
            font_family: "m".to_string(),
            size_px: 10.0,
            color: COL,
        },
        DrawCmd::Text {
            x: 0.0,
            y: nan,
            content: "a".to_string(),
            font_family: "m".to_string(),
            size_px: 10.0,
            color: COL,
        },
        DrawCmd::Polyline {
            points: vec![(nan, 10.0)],
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
            closed: false,
        },
    ];
    for cmd in cases {
        let out = braille_blank(cmd);
        assert_eq!(
            nonblank_count(&out),
            0,
            "expected blank braille, got {out:?}"
        );
    }
}

#[test]
fn braille_zero_radius_and_single_point_centres_plot_one_dot() {
    // Radius-0 circle: exactly the centre sub-pixel is set, no ring.
    let out = braille_blank(DrawCmd::Circle {
        cx: 100.0,
        cy: 25.0,
        radius: 0.0,
        fill: None,
        stroke: None,
    });
    assert_eq!(nonblank_count(&out), 1, "{out:?}");
    // Radius-0 arc likewise collapses to its centre.
    let out = braille_blank(DrawCmd::Arc {
        cx: 100.0,
        cy: 25.0,
        radius: 0.0,
        start_rad: 0.0,
        end_rad: 2.0,
        thickness: 1.0,
        cap: LineCap::Butt,
        color: COL,
    });
    assert_eq!(nonblank_count(&out), 1, "{out:?}");
    // A one-point polyline is a single dot (and stays a dot even when
    // marked closed, since there is no closing segment to draw).
    for closed in [false, true] {
        let out = braille_blank(DrawCmd::Polyline {
            points: vec![(100.0, 25.0)],
            thickness: 1.0,
            cap: LineCap::Butt,
            color: COL,
            closed,
        });
        assert_eq!(nonblank_count(&out), 1, "closed={closed}: {out:?}");
    }
}

#[test]
fn braille_lines_clip_outside_parallel_and_corner_misses() {
    let line = |x1: f32, y1: f32, x2: f32, y2: f32| DrawCmd::Line {
        x1,
        y1,
        x2,
        y2,
        thickness: 1.0,
        cap: LineCap::Butt,
        color: COL,
    };
    // Parallel to a viewport edge and wholly outside it (q < 0 arm).
    assert_eq!(
        nonblank_count(&braille_blank(line(0.0, -10.0, 200.0, -10.0))),
        0
    );
    assert_eq!(
        nonblank_count(&braille_blank(line(300.0, 0.0, 300.0, 50.0))),
        0
    );
    assert_eq!(
        nonblank_count(&braille_blank(line(-100.0, -10.0, -50.0, -10.0))),
        0
    );
    // Diagonal that misses the corner: x enters range only after y has
    // left it, so t0 > t1 and the segment is rejected by the clipper.
    assert_eq!(
        nonblank_count(&braille_blank(line(-10.0, 5.0, 5.0, -10.0))),
        0
    );
    assert_eq!(
        nonblank_count(&braille_blank(line(-10.0, 45.0, 5.0, 60.0))),
        0
    );

    // Partially inside: only the in-viewport half is plotted.
    let out = render_draw_cmds_to_braille(&[line(-100.0, 25.0, 100.0, 25.0)], 16, 1, 200.0, 50.0);
    let cells: Vec<char> = out.chars().collect();
    assert_ne!(cells[0], BLANK, "{out:?}");
    // x=100 maps to sub-column 16 (cell 8); the right half stays blank.
    assert_eq!(cells[15], BLANK, "{out:?}");
    assert!(
        cells[9..].iter().all(|&c| c == BLANK),
        "clipped segment must not bleed past x=100: {out:?}"
    );
}

#[test]
fn braille_closed_polyline_draws_closing_segment_and_text_spaces_skip() {
    let pts = vec![(20.0, 10.0), (180.0, 10.0), (100.0, 40.0)];
    let render = |closed: bool| {
        render_draw_cmds_to_braille(
            &[DrawCmd::Polyline {
                points: pts.clone(),
                thickness: 1.0,
                cap: LineCap::Butt,
                color: COL,
                closed,
            }],
            16,
            4,
            200.0,
            50.0,
        )
    };
    let open = render(false);
    let closed = render(true);
    // Midpoint of the closing segment (100,40)->(20,10) is (60,25):
    // sub-column 9 (cell 4, dx 1), sub-row 8 (cell row 2, dy 0).
    let cell = |s: &str| s.lines().nth(2).unwrap().chars().nth(4).unwrap();
    assert_eq!(
        cell(&open),
        BLANK,
        "open polyline must miss the closing edge: {open:?}"
    );
    assert_ne!(
        cell(&closed),
        BLANK,
        "closed polyline must draw it: {closed:?}"
    );
    assert!(nonblank_count(&closed) > nonblank_count(&open));

    // Text: a space advances the pen but plots nothing, so `a b` puts
    // `b` one advance further than `ab` does.
    let text = |content: &str| {
        render_draw_cmds_to_braille(
            &[DrawCmd::Text {
                x: 0.0,
                y: 0.0,
                content: content.to_string(),
                font_family: "m".to_string(),
                size_px: 50.0,
                color: COL,
            }],
            32,
            1,
            200.0,
            50.0,
        )
    };
    let spaced: Vec<char> = text("a b").chars().collect();
    let tight: Vec<char> = text("ab").chars().collect();
    // y = 25 -> sub-row 2 (dy 2, bit 0x04 left / 0x20 right).
    assert_eq!(spaced[0], '\u{2804}', "{spaced:?}");
    assert_eq!(spaced[9], '\u{2820}', "b after a space at x=60: {spaced:?}");
    assert_eq!(spaced[4], BLANK, "space itself plots nothing: {spaced:?}");
    assert_ne!(
        tight[4], '\u{2800}',
        "unspaced b lands at x=30 (cell 4): {tight:?}"
    );
}

#[test]
fn flac_export_is_a_complete_verbatim_stream() {
    let exporter = DeterministicAudioExporter;
    let cfg = ExportConfig {
        format: AudioExportFormat::Flac16,
        sample_rate: 48_000,
        channels: 2,
        cycles: 0.01, // 960 frames at cps 0.5
        cps: 0.5,
        normalize_peak_db: None,
    };
    let bytes = exporter.export_bytes(&cfg).unwrap();
    assert!(bytes.starts_with(b"fLaC"));
    assert_eq!(&bytes[4..8], &[0x80, 0x00, 0x00, 0x22]);
    // STREAMINFO at offset 8: min/max blocksize = 960 (single block).
    assert_eq!(&bytes[8..10], &960u16.to_be_bytes());
    assert_eq!(&bytes[10..12], &960u16.to_be_bytes());
    let packed = u64::from_be_bytes(bytes[18..26].try_into().unwrap());
    assert_eq!(packed >> 44, 48_000);
    assert_eq!((packed >> 41) & 0x7, 1); // channels-1
    assert_eq!((packed >> 36) & 0x1F, 15); // bps-1
    assert_eq!(packed & ((1u64 << 36) - 1), 960); // total samples

    // One frame: 2 sync + 1 blocksize/sr-code + 1 chan/bps-code
    // + 1 coded number + 2 blocksize-1 + 1 CRC-8 header; then per channel
    // 1 verbatim-subframe byte + 960*2 zero samples; then CRC-16 footer.
    let expected_len = 42 + 8 + 2 * (1 + 960 * 2) + 2;
    assert_eq!(bytes.len(), expected_len);
    assert_eq!(bytes[42], 0xFF);
    assert_eq!(bytes[43], 0xF8);
    let header_crc = crc8(&bytes[42..49]);
    assert_eq!(bytes[49], header_crc);
    assert_eq!(bytes[50], 0x02); // verbatim subframe header, channel 0
    let footer_crc = crc16(&bytes[42..bytes.len() - 2]);
    assert_eq!(&bytes[bytes.len() - 2..], &footer_crc.to_be_bytes());

    // Flac24 mono: bps code and packed fields follow the config.
    let cfg24 = ExportConfig {
        format: AudioExportFormat::Flac24,
        channels: 1,
        cycles: 0.02, // 1920 frames
        ..cfg.clone()
    };
    let b24 = exporter.export_bytes(&cfg24).unwrap();
    let packed24 = u64::from_be_bytes(b24[18..26].try_into().unwrap());
    assert_eq!((packed24 >> 41) & 0x7, 0);
    assert_eq!((packed24 >> 36) & 0x1F, 23);
    assert_eq!(packed24 & ((1u64 << 36) - 1), 1920);
    assert_eq!(b24.len(), 42 + 8 + (1 + 1920 * 3) + 2);
}

#[test]
fn flac_export_rejects_unencodable_configs_explicitly() {
    let exporter = DeterministicAudioExporter;
    let base = ExportConfig {
        format: AudioExportFormat::Flac16,
        sample_rate: 48_000,
        channels: 9,
        cycles: 1.0,
        cps: 0.5,
        normalize_peak_db: None,
    };
    let err = exporter.export_bytes(&base).unwrap_err();
    assert!(err.contains("1..=8 channels"), "{err}");

    let hot = ExportConfig {
        sample_rate: 2_000_000,
        channels: 2,
        ..base.clone()
    };
    let err = exporter.export_bytes(&hot).unwrap_err();
    assert!(err.contains("20-bit"), "{err}");

    let nan_cfg = ExportConfig {
        channels: 2,
        cycles: f64::NAN,
        ..base.clone()
    };
    assert_eq!(
        exporter.export_bytes(&nan_cfg).unwrap_err(),
        "invalid export configuration"
    );
}

#[test]
fn pianoroll_overscan_fold_and_fill_options_take_effect() {
    let vp = VizViewport::default();
    // Overscan: hap before the default 4-cycle window only renders when widened.
    let hap = VizHap::new(0.8, 1.0, 60.0);
    let plain = SilverWavePianoroll::render_pianoroll(
        std::slice::from_ref(&hap),
        5.0,
        &PianorollOptions::default(),
        &vp,
    );
    assert_eq!(plain.len(), 1, "default window excludes hap: {plain:?}");
    let wide_opts = PianorollOptions {
        overscan: 4.0,
        ..PianorollOptions::default()
    };
    let wide =
        SilverWavePianoroll::render_pianoroll(std::slice::from_ref(&hap), 5.0, &wide_opts, &vp);
    assert!(
        wide.iter().any(|c| matches!(c, DrawCmd::FillRect { .. })),
        "{wide:?}"
    );

    // Fold: pitch 114 folds down two octaves to 78 instead of clamping.
    let high = VizHap::new(0.0, 1.0, 114.0);
    let y_of = |opts: &PianorollOptions| {
        SilverWavePianoroll::render_pianoroll(std::slice::from_ref(&high), 0.5, opts, &vp)
            .iter()
            .find_map(|c| match c {
                DrawCmd::FillRect { y, .. } => Some(*y),
                _ => None,
            })
            .expect("rect")
    };
    let y_clamped = y_of(&PianorollOptions::default());
    let y_folded = y_of(&PianorollOptions {
        fold: true,
        ..PianorollOptions::default()
    });
    assert!(
        y_folded > y_clamped && y_folded < vp.height * 0.5,
        "{y_clamped} {y_folded}"
    );

    // fill_active=false suppresses the active hap's fill; inactive still fills.
    let opts = PianorollOptions {
        fill: true,
        fill_active: false,
        ..PianorollOptions::default()
    };
    let active = SilverWavePianoroll::render_pianoroll(std::slice::from_ref(&hap), 0.9, &opts, &vp);
    assert!(
        !active.iter().any(|c| matches!(c, DrawCmd::FillRect { .. })),
        "{active:?}"
    );
    let inactive =
        SilverWavePianoroll::render_pianoroll(std::slice::from_ref(&hap), 2.0, &opts, &vp);
    assert!(
        inactive
            .iter()
            .any(|c| matches!(c, DrawCmd::FillRect { .. })),
        "{inactive:?}"
    );
}

#[test]
fn pianoroll_invalid_overscan_falls_back_to_default_window() {
    let vp = VizViewport::default();
    // Hap before the default window: only the playhead renders. Every
    // non-positive / non-finite overscan must behave exactly like 1.0.
    let hap = VizHap::new(0.8, 1.0, 60.0);
    for overscan in [0.0, -2.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let opts = PianorollOptions {
            overscan,
            ..PianorollOptions::default()
        };
        let cmds =
            SilverWavePianoroll::render_pianoroll(std::slice::from_ref(&hap), 5.0, &opts, &vp);
        assert_eq!(cmds.len(), 1, "overscan={overscan}: {cmds:?}");
        assert!(matches!(cmds[0], DrawCmd::Line { .. }));
    }
}

#[test]
fn pianoroll_fold_wraps_low_pitches_up_by_octaves() {
    let vp = VizViewport::default();
    // Pitch 0 is below min_midi 10: folding adds one octave (12),
    // instead of clamping onto the bottom edge row.
    let y_of = |midi: f32, opts: &PianorollOptions| {
        let hap = VizHap::new(0.0, 1.0, midi);
        SilverWavePianoroll::render_pianoroll(std::slice::from_ref(&hap), 0.5, opts, &vp)
            .iter()
            .find_map(|c| match c {
                DrawCmd::FillRect { y, .. } => Some(*y),
                _ => None,
            })
            .expect("rect")
    };
    let y_clamped = y_of(0.0, &PianorollOptions::default());
    let y_folded = y_of(
        0.0,
        &PianorollOptions {
            fold: true,
            ..PianorollOptions::default()
        },
    );
    assert!(
        y_folded < y_clamped,
        "folded low pitch must move up from the clamped edge: {y_clamped} {y_folded}"
    );
    // Deeper outlier (-10) folds by two octaves to 14, landing above
    // the one-octave fold of 0 (pitch 12) in screen space (smaller y).
    let y_deep = y_of(
        -10.0,
        &PianorollOptions {
            fold: true,
            ..PianorollOptions::default()
        },
    );
    assert!(y_deep < y_folded, "{y_deep} {y_folded}");
    // A pitch already inside [min_midi, max_midi) is untouched by fold:
    // it lands on exactly the row the unfolded render produces.
    let y_in_folded = y_of(
        60.0,
        &PianorollOptions {
            fold: true,
            ..PianorollOptions::default()
        },
    );
    let y_in_plain = y_of(60.0, &PianorollOptions::default());
    assert_eq!(y_in_folded, y_in_plain);
}

#[test]
fn flac_small_block_uses_one_byte_blocksize_field() {
    let exporter = DeterministicAudioExporter;
    // 96 frames, mono: a single block <= 256 uses FLAC blocksize code 0b0110
    // with a one-byte (blocksize-1) field instead of the two-byte form.
    let cfg = ExportConfig {
        format: AudioExportFormat::Flac16,
        sample_rate: 48_000,
        channels: 1,
        cycles: 0.001, // 96 frames at cps 0.5
        cps: 0.5,
        normalize_peak_db: None,
    };
    let bytes = exporter.export_bytes(&cfg).unwrap();
    assert_eq!(&bytes[8..10], &96u16.to_be_bytes());
    assert_eq!(&bytes[10..12], &96u16.to_be_bytes());
    // Frame header at 42: sync(2) + blocksize/sr code + chan/bps + coded
    // frame number (1 byte, value 0) + blocksize-1 (1 byte) + CRC-8.
    assert_eq!(
        bytes[44] >> 4,
        0b0110,
        "small-block code at 44: {:#x}",
        bytes[44]
    );
    assert_eq!(bytes[45] >> 4, 0, "mono channel code");
    assert_eq!(bytes[46], 0, "coded frame number 0 is one byte");
    assert_eq!(bytes[47], 95, "blocksize-1 in the one-byte field");
    assert_eq!(bytes[48], crc8(&bytes[42..48]));
    assert_eq!(bytes.len(), 42 + 7 + (1 + 96 * 2) + 2);
    assert_eq!(
        &bytes[bytes.len() - 2..],
        &crc16(&bytes[42..bytes.len() - 2]).to_be_bytes()
    );
}

#[test]
fn flac_many_blocks_uses_two_byte_coded_frame_number() {
    let exporter = DeterministicAudioExporter;
    // 528_000 frames = 128 full 4096-blocks + one 3712-block: frame
    // index 128 crosses into the two-byte UTF-8 coded-number form.
    let cfg = ExportConfig {
        format: AudioExportFormat::Flac16,
        sample_rate: 48_000,
        channels: 2,
        cycles: 5.5, // 5.5 / 0.5 * 48000 = 528_000 frames
        cps: 0.5,
        normalize_peak_db: None,
    };
    let bytes = exporter.export_bytes(&cfg).unwrap();
    // STREAMINFO min/max blocksize cover the short final block.
    assert_eq!(&bytes[8..10], &3712u16.to_be_bytes());
    assert_eq!(&bytes[10..12], &4096u16.to_be_bytes());

    // Walk every frame header to frame 128, validating sync and CRCs
    // on the way, then check its coded number + blocksize field.
    let mut off = 42usize;
    let mut found: Option<(usize, Vec<u8>, u16)> = None;
    for frame_idx in 0..129usize {
        assert_eq!(
            &bytes[off..off + 2],
            &[0xFF, 0xF8],
            "frame {frame_idx} sync"
        );
        let blocksize_code = bytes[off + 2] >> 4;
        let coded_at = off + 4;
        let first = bytes[coded_at];
        let coded_len = if first < 0x80 {
            1
        } else if first >= 0xC0 {
            2
        } else {
            panic!("unexpected coded-number lead byte {first:#x} at frame {frame_idx}")
        };
        let extra_at = coded_at + coded_len;
        let (block_size, extra_len): (usize, usize) = match blocksize_code {
            0b0110 => (bytes[extra_at] as usize + 1, 1),
            0b0111 => (
                u16::from_be_bytes([bytes[extra_at], bytes[extra_at + 1]]) as usize + 1,
                2,
            ),
            other => panic!("unexpected blocksize code {other:b}"),
        };
        let header_len = 4 + coded_len + extra_len + 1; // + CRC-8
        assert_eq!(
            bytes[off + header_len - 1],
            crc8(&bytes[off..off + header_len - 1]),
            "frame {frame_idx} header CRC-8"
        );
        if frame_idx == 128 {
            found = Some((
                coded_len,
                bytes[coded_at..coded_at + coded_len].to_vec(),
                block_size as u16,
            ));
        }
        let frame_len = header_len + 2 * (1 + block_size * 2) + 2; // footer CRC-16
        if frame_idx == 128 {
            assert_eq!(
                &bytes[off + frame_len - 2..off + frame_len],
                &crc16(&bytes[off..off + frame_len - 2]).to_be_bytes(),
                "frame 128 footer CRC-16"
            );
        }
        off += frame_len;
    }
    let (coded_len, coded, last_block) = found.expect("frame 128 visited");
    assert_eq!(coded_len, 2);
    assert_eq!(coded, vec![0xC2, 0x80], "128 in 2-byte UTF-8 coded form");
    assert_eq!(last_block, 3712);
    assert_eq!(off, bytes.len(), "walker must consume the whole stream");
}
