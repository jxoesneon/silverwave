//! Per-URI resource payload + real visualizer capture suite: proves every
//! canonical `silverwave://` URI returns state-backed JSON (buffer code,
//! streams, clock snapshot, highlights, sliders, orbits, sample banks,
//! core-tonal scales/voicings, pianoroll frame summary), unknown URIs keep
//! the `-32602` error, and `capture_visualizer_frame` renders through
//! `silverwave-viz` + `silverwave-mini` in all 3 formats × 6 kinds.

#![forbid(unsafe_code)]

use silverwave_core::Rational64;
use silverwave_mcp::{
    ActorOrigin, CaptureVisualizerFrameRequest, ControlStateEntry, ControlValue, DrawCmd,
    ERR_INVALID_PARAMS, EvaluateBufferRequest, MCP_RESOURCE_URIS, QuantizeGrid, SetCpsRequest,
    SetStreamRequest, SilverWaveMcpServer, SilverWaveMcpToolSurface, StreamToggleRequest,
    VisualizerKind, VisualizerOutputFormat,
};

fn note_server() -> SilverWaveMcpServer {
    let mut srv = SilverWaveMcpServer::default();
    srv.evaluate_buffer(EvaluateBufferRequest {
        code: Some("d1 $ note(\"c4 e4 g4 c5\")".to_string()),
        sync_to_editor: true,
        expected_revision: Some(1),
        quantize: QuantizeGrid::NextCycle,
        auto_start_clock: true,
    })
    .unwrap();
    srv
}

fn b64_decode(s: &str) -> Vec<u8> {
    fn val(b: u8) -> u32 {
        match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    }
    let clean: Vec<u8> = s.bytes().filter(|b| *b != b'=').collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let mut n: u32 = 0;
        for &b in chunk {
            n = (n << 6) | val(b);
        }
        n <<= 6 * (4 - chunk.len());
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        let take = match chunk.len() {
            4 => 3,
            3 => 2,
            _ => 1,
        };
        out.extend_from_slice(&bytes[..take]);
    }
    out
}

#[test]
fn every_resource_uri_returns_real_state_payload() {
    let srv = SilverWaveMcpServer::default();
    for uri in MCP_RESOURCE_URIS {
        let json = srv.read_resource_json(uri).unwrap();
        assert!(
            json.contains(&format!("\"uri\":\"{uri}\"")),
            "{uri}: {json}"
        );
        assert!(json.contains("\"revision\":1"), "{uri}: {json}");
        assert!(json.contains("\"cps\":"), "{uri}: {json}");
    }

    let buffer = srv
        .read_resource_json("silverwave://session/buffer")
        .unwrap();
    assert!(buffer.contains("\"code\":"), "{buffer}");
    assert!(buffer.contains("bd sd"), "{buffer}");
    assert!(buffer.contains("\"human_cursors\":[{"), "{buffer}");

    let streams = srv
        .read_resource_json("silverwave://session/streams")
        .unwrap();
    assert!(streams.contains("\"stream_id\":\"d1\""), "{streams}");
    assert!(streams.contains("\"muted\":false"), "{streams}");

    let clock = srv
        .read_resource_json("silverwave://session/clock")
        .unwrap();
    assert!(clock.contains("\"is_playing\":true"), "{clock}");
    assert!(clock.contains("\"bpm\":"), "{clock}");
    assert!(clock.contains("\"beats_per_cycle\":"), "{clock}");
    assert!(clock.contains("\"link\":{"), "{clock}");
    assert!(clock.contains("\"sample_rate\":48000"), "{clock}");

    let highlights = srv
        .read_resource_json("silverwave://session/highlights")
        .unwrap();
    assert!(highlights.contains("\"highlights\":["), "{highlights}");
    assert!(highlights.contains("\"start_byte\":"), "{highlights}");

    let widgets = srv
        .read_resource_json("silverwave://session/widgets")
        .unwrap();
    assert!(widgets.contains("\"widget_id\":\"slider:0\""), "{widgets}");
    assert!(widgets.contains("\"value\":0.500000"), "{widgets}");

    let orbits = srv.read_resource_json("silverwave://dsp/orbits").unwrap();
    assert!(orbits.contains("\"orbit_index\":0"), "{orbits}");
    assert!(orbits.contains("\"orbit_index\":15"), "{orbits}");
    assert!(orbits.contains("\"total_active_voices\":32"), "{orbits}");

    let samples = srv.read_resource_json("silverwave://dsp/samples").unwrap();
    assert!(
        samples.contains("\"bank_name\":\"dirt-samples\""),
        "{samples}"
    );
    assert!(
        samples.contains("\"total_memory_bytes\":12582912"),
        "{samples}"
    );

    let scales = srv
        .read_resource_json("silverwave://theory/scales")
        .unwrap();
    assert!(scales.contains("\"name\":\"major\""), "{scales}");
    assert!(
        scales.contains("\"intervals\":[0,2,4,5,7,9,11]"),
        "{scales}"
    );
    assert!(scales.contains("\"C4\""), "{scales}");
    assert!(scales.contains("\"name\":\"minor:pentatonic\""), "{scales}");

    let voicings = srv
        .read_resource_json("silverwave://theory/voicings")
        .unwrap();
    assert!(voicings.contains("\"symbol\":\"Cmaj7\""), "{voicings}");
    assert!(
        voicings.contains("\"notes_midi\":[60,64,67,71]"),
        "{voicings}"
    );
    assert!(
        voicings.contains("\"symbol\":\"Cmaj7@triad\""),
        "{voicings}"
    );

    let pianoroll = srv
        .read_resource_json("silverwave://viz/pianoroll")
        .unwrap();
    assert!(pianoroll.contains("\"kind\":\"pianoroll\""), "{pianoroll}");
    assert!(pianoroll.contains("\"draw_cmd_count\":"), "{pianoroll}");
    assert!(pianoroll.contains("\"playhead_cycle\":"), "{pianoroll}");
    assert!(pianoroll.contains("\"hap_count\":"), "{pianoroll}");
}

#[test]
fn resource_payloads_track_state_changes() {
    let mut srv = note_server();

    // Buffer code reflects the evaluated (synced) buffer.
    let buffer = srv
        .read_resource_json("silverwave://session/buffer")
        .unwrap();
    assert!(buffer.contains("c4 e4 g4 c5"), "{buffer}");
    assert!(buffer.contains("\"revision\":2"), "{buffer}");

    // Streams reflect set_stream + mute_stream.
    srv.set_stream(SetStreamRequest {
        stream_id: "d2".to_string(),
        pattern_code: "bd sd hh".to_string(),
        orbit: Some(1),
        quantize: QuantizeGrid::Immediate,
        sync_to_editor: false,
    })
    .unwrap();
    srv.mute_stream(StreamToggleRequest {
        stream_ids: vec!["d1".to_string()],
        quantize: QuantizeGrid::Immediate,
    })
    .unwrap();
    let streams = srv
        .read_resource_json("silverwave://session/streams")
        .unwrap();
    assert!(streams.contains("\"stream_id\":\"d2\""), "{streams}");
    assert!(streams.contains("bd sd hh"), "{streams}");
    assert!(streams.contains("\"stream_id\":\"d1\""), "{streams}");
    assert!(streams.contains("\"muted\":true"), "{streams}");

    // Clock reflects set_cps.
    srv.set_cps(SetCpsRequest {
        cps: 1.0,
        ramp_cycles: None,
    })
    .unwrap();
    let clock = srv
        .read_resource_json("silverwave://session/clock")
        .unwrap();
    assert!(clock.contains("\"cps\":1.000000"), "{clock}");
}

#[test]
fn unknown_resource_uri_keeps_invalid_params_error() {
    let srv = SilverWaveMcpServer::default();
    for uri in [
        "file:///etc/passwd",
        "silverwave://unknown/path",
        "silverwave://session",
    ] {
        let err = srv.read_resource_json(uri).unwrap_err();
        assert_eq!(err.code, ERR_INVALID_PARAMS, "{uri}");
        assert!(
            err.message.contains("Unsupported resource URI"),
            "{uri}: {err:?}"
        );
    }
}

#[test]
fn capture_all_kinds_all_formats_render_real_frames() {
    let srv = note_server();
    let kinds = [
        VisualizerKind::Pianoroll,
        VisualizerKind::Punchcard,
        VisualizerKind::Spiral,
        VisualizerKind::Scope,
        VisualizerKind::Pitchwheel,
        VisualizerKind::Spectrum,
    ];
    for kind in kinds {
        let ast = srv
            .capture_visualizer_frame(CaptureVisualizerFrameRequest {
                kind,
                format: VisualizerOutputFormat::DrawAstJson,
                stream_id: Some("d1".to_string()),
                window_cycles: 2.0,
                width_px: 320,
                height_px: 180,
            })
            .unwrap();
        let cmds = ast.draw_commands.as_ref().expect("draw commands");
        assert!(!cmds.is_empty(), "{kind:?} produced no commands");
        assert!(ast.svg_markup.is_none() && ast.png_base64.is_none());
        match kind {
            VisualizerKind::Pianoroll | VisualizerKind::Punchcard => {
                assert!(
                    cmds.iter().any(|c| matches!(c, DrawCmd::Rect { .. })),
                    "{kind:?}: {cmds:?}"
                );
            }
            VisualizerKind::Spiral | VisualizerKind::Pitchwheel => {
                assert!(
                    cmds.iter().any(|c| matches!(c, DrawCmd::ArcSegment { .. })),
                    "{kind:?}: {cmds:?}"
                );
            }
            VisualizerKind::Scope | VisualizerKind::Spectrum => {
                assert!(
                    cmds.iter().any(|c| matches!(c, DrawCmd::Polyline { .. })),
                    "{kind:?}: {cmds:?}"
                );
            }
        }

        let svg = srv
            .capture_visualizer_frame(CaptureVisualizerFrameRequest {
                kind,
                format: VisualizerOutputFormat::Svg,
                stream_id: Some("d1".to_string()),
                window_cycles: 2.0,
                width_px: 320,
                height_px: 180,
            })
            .unwrap();
        let markup = svg.svg_markup.as_ref().expect("svg markup");
        assert!(markup.contains("<svg "), "{kind:?}: {markup}");
        assert!(markup.contains("width=\"320\""), "{kind:?}: {markup}");
        assert!(markup.contains("height=\"180\""), "{kind:?}: {markup}");
        assert!(
            markup.contains('<') && markup.len() > 60,
            "{kind:?} svg too empty: {markup}"
        );
        assert!(svg.draw_commands.is_none() && svg.png_base64.is_none());

        let png = srv
            .capture_visualizer_frame(CaptureVisualizerFrameRequest {
                kind,
                format: VisualizerOutputFormat::PngBase64,
                stream_id: Some("d1".to_string()),
                window_cycles: 2.0,
                width_px: 320,
                height_px: 180,
            })
            .unwrap();
        let b64 = png.png_base64.as_ref().expect("png base64");
        let bytes = b64_decode(b64);
        assert_eq!(
            &bytes[..8],
            &[137, 80, 78, 71, 13, 10, 26, 10],
            "{kind:?} magic"
        );
        assert_eq!(&bytes[12..16], b"IHDR", "{kind:?} IHDR");
        assert_eq!(
            u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
            320,
            "{kind:?} IHDR width"
        );
        assert_eq!(
            u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
            180,
            "{kind:?} IHDR height"
        );
        assert!(png.draw_commands.is_none() && svg.svg_markup.is_some());
    }
}

#[test]
fn capture_pianoroll_marks_active_hap_and_png_dims_match_request() {
    let srv = note_server();
    let frame = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::DrawAstJson,
            stream_id: Some("d1".to_string()),
            window_cycles: 2.0,
            width_px: 400,
            height_px: 200,
        })
        .unwrap();
    let cmds = frame.draw_commands.as_ref().unwrap();
    // At cycle 0 the first note hap (c4) is active: amber fill, active_hap.
    assert!(
        cmds.iter().any(|c| matches!(
            c,
            DrawCmd::Rect {
                active_hap: true,
                ..
            }
        )),
        "{cmds:?}"
    );
    // Labels are on for MCP captures, exercising Text translation.
    assert!(
        cmds.iter()
            .any(|c| matches!(c, DrawCmd::Text { label, .. } if label == "c4")),
        "{cmds:?}"
    );

    let png = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::PngBase64,
            stream_id: None,
            window_cycles: 1.0,
            width_px: 123,
            height_px: 45,
        })
        .unwrap();
    let bytes = b64_decode(png.png_base64.as_ref().unwrap());
    assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 123);
    assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 45);
}

#[test]
fn buffer_resource_labels_every_actor_origin() {
    // `last_actor` provenance is rendered verbatim into the buffer
    // resource: MCP agent, MIDI controller, and Ableton Link peer
    // origins each get their canonical `mcp:`/`midi:`/`link:` label.
    let mut srv = SilverWaveMcpServer::default();
    srv.hub.last_actor = ActorOrigin::McpAgent {
        session_id: "sess-7".to_string(),
        client_name: "agent-x".to_string(),
        request_id: "req-9".to_string(),
    };
    let buffer = srv
        .read_resource_json("silverwave://session/buffer")
        .unwrap();
    assert!(
        buffer.contains("\"last_actor\":\"mcp:sess-7:agent-x:req-9\""),
        "{buffer}"
    );

    srv.hub.last_actor = ActorOrigin::MidiController {
        port_id: "keys".to_string(),
        channel: 3,
    };
    let buffer = srv
        .read_resource_json("silverwave://session/buffer")
        .unwrap();
    assert!(
        buffer.contains("\"last_actor\":\"midi:keys:3\""),
        "{buffer}"
    );

    srv.hub.last_actor = ActorOrigin::AbletonLinkPeer { peer_count: 4 };
    let buffer = srv
        .read_resource_json("silverwave://session/buffer")
        .unwrap();
    assert!(buffer.contains("\"last_actor\":\"link:4\""), "{buffer}");
}

#[test]
fn widgets_resource_serializes_every_control_value_kind() {
    // Every `ControlValue` variant (float, int, rational, text, bool)
    // round-trips through the widgets resource payload, and a
    // non-finite float falls back to the `0.000000` JSON number.
    let mut srv = SilverWaveMcpServer::default();
    let cycle = srv.hub.active_cycle;
    for (key, value) in [
        ("flt", ControlValue::Float(1.5)),
        ("nan", ControlValue::Float(f64::NAN)),
        ("int", ControlValue::Int(-42)),
        ("rat", ControlValue::Rational(Rational64::new_const(3, 4))),
        ("txt", ControlValue::Text("hello".to_string())),
        ("boo", ControlValue::Bool(true)),
    ] {
        srv.control_states.insert(
            key.to_string(),
            ControlStateEntry {
                key: key.to_string(),
                value,
                updated_at_cycle: cycle,
                origin: srv.hub.last_actor.clone(),
            },
        );
    }
    let widgets = srv
        .read_resource_json("silverwave://session/widgets")
        .unwrap();
    assert!(
        widgets.contains("\"key\":\"flt\",\"value\":1.500000"),
        "{widgets}"
    );
    assert!(
        widgets.contains("\"key\":\"nan\",\"value\":0.000000"),
        "{widgets}"
    );
    assert!(
        widgets.contains("\"key\":\"int\",\"value\":-42"),
        "{widgets}"
    );
    assert!(
        widgets.contains("\"key\":\"txt\",\"value\":\"hello\""),
        "{widgets}"
    );
    assert!(
        widgets.contains("\"key\":\"boo\",\"value\":true"),
        "{widgets}"
    );
    assert!(widgets.contains("\"key\":\"rat\""), "{widgets}");
}

#[test]
fn widgets_resource_slider_nan_value_uses_zero_fallback() {
    // A `slider(NaN, …)` literal in the buffer parses to a non-finite
    // widget value, which the resource serializes as `0.000000`.
    let mut srv = SilverWaveMcpServer::default();
    srv.hub.buffer_code = "d1 $ s(\"bd\").gain(slider(NaN, 0, 1))".to_string();
    let widgets = srv
        .read_resource_json("silverwave://session/widgets")
        .unwrap();
    assert!(widgets.contains("\"widget_id\":\"slider:0\""), "{widgets}");
    assert!(widgets.contains("\"value\":0.000000"), "{widgets}");
}

#[test]
fn highlights_resource_maps_multiline_locations() {
    // Hap locations on the second buffer line map to `start_line: 2`
    // (the line/col walker crosses the embedded newline).
    let mut srv = SilverWaveMcpServer::default();
    srv.hub.buffer_code = "d1 $ note(\"c4\")\nd2 $ note(\"e4 g4\")".to_string();
    let highlights = srv
        .read_resource_json("silverwave://session/highlights")
        .unwrap();
    assert!(
        highlights.contains("\"start_line\":2"),
        "expected a line-2 span: {highlights}"
    );
}

#[test]
fn pianoroll_resource_with_empty_buffer_reports_line_first_command() {
    // With no haps the pianoroll frame is just the playhead, so the
    // summary's first-command kind is `line`.
    let mut srv = SilverWaveMcpServer::default();
    srv.hub.buffer_code = String::new();
    let summary = srv
        .read_resource_json("silverwave://viz/pianoroll")
        .unwrap();
    assert!(
        summary.contains("\"first_command_kind\":\"line\""),
        "{summary}"
    );
    assert!(summary.contains("\"hap_count\":0"), "{summary}");
}

#[test]
fn capture_viewport_clamps_and_window_fallbacks() {
    let srv = note_server();
    // 1x1 viewport is honored exactly (PNG IHDR 1x1).
    let tiny = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::PngBase64,
            stream_id: None,
            window_cycles: 1.0,
            width_px: 1,
            height_px: 1,
        })
        .unwrap();
    let bytes = b64_decode(tiny.png_base64.as_ref().unwrap());
    assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 1);
    assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 1);

    // Zero/oversized dimensions clamp into 1..=4096 (seen in SVG attrs
    // without rasterizing a 4096px frame).
    let huge = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Scope,
            format: VisualizerOutputFormat::Svg,
            stream_id: None,
            window_cycles: 1.0,
            width_px: 99_999,
            height_px: 0,
        })
        .unwrap();
    let markup = huge.svg_markup.as_ref().unwrap();
    assert!(markup.contains("width=\"4096\""), "{markup}");
    assert!(markup.contains("height=\"1\""), "{markup}");

    // Non-finite / non-positive windows fall back to a 1-cycle window
    // instead of erroring, for every kind.
    for window_cycles in [f64::NAN, f64::INFINITY, 0.0, -2.5] {
        for kind in [
            VisualizerKind::Pianoroll,
            VisualizerKind::Punchcard,
            VisualizerKind::Spiral,
            VisualizerKind::Scope,
            VisualizerKind::Pitchwheel,
            VisualizerKind::Spectrum,
        ] {
            let frame = srv
                .capture_visualizer_frame(CaptureVisualizerFrameRequest {
                    kind,
                    format: VisualizerOutputFormat::DrawAstJson,
                    stream_id: None,
                    window_cycles,
                    width_px: 64,
                    height_px: 64,
                })
                .unwrap();
            assert!(
                frame.draw_commands.is_some(),
                "{kind:?} window {window_cycles}"
            );
        }
    }
}

#[test]
fn capture_empty_and_syntax_error_code_still_render() {
    // An empty buffer and a buffer whose mini code fails to compile
    // both yield honest (playhead-only / empty) frames, never errors.
    let mut srv = SilverWaveMcpServer::default();
    srv.hub.buffer_code = String::new();
    let frame = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::DrawAstJson,
            stream_id: None,
            window_cycles: 2.0,
            width_px: 120,
            height_px: 80,
        })
        .unwrap();
    let cmds = frame.draw_commands.as_ref().unwrap();
    assert!(
        cmds.iter().all(|c| matches!(c, DrawCmd::Line { .. })),
        "empty buffer should be playhead-only: {cmds:?}"
    );

    srv.hub.buffer_code = "d1 $ note(\"c4 [e4\")".to_string();
    for kind in [VisualizerKind::Pianoroll, VisualizerKind::Spiral] {
        let frame = srv
            .capture_visualizer_frame(CaptureVisualizerFrameRequest {
                kind,
                format: VisualizerOutputFormat::Svg,
                stream_id: None,
                window_cycles: 2.0,
                width_px: 120,
                height_px: 80,
            })
            .unwrap();
        assert!(frame.svg_markup.as_ref().unwrap().contains("<svg "));
    }
}

#[test]
fn capture_stream_filter_falls_back_through_expression_to_buffer() {
    // Stream selection precedence: buffer lines owned by the stream,
    // else the stored stream expression, else the whole buffer.
    let mut srv = note_server();
    srv.set_stream(SetStreamRequest {
        stream_id: "d9".to_string(),
        pattern_code: "d9 $ note(\"g4\")".to_string(),
        orbit: Some(0),
        quantize: QuantizeGrid::Immediate,
        sync_to_editor: false,
    })
    .unwrap();

    // d9 has no buffer line, so its stored expression drives the frame.
    let d9 = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::DrawAstJson,
            stream_id: Some("d9".to_string()),
            window_cycles: 2.0,
            width_px: 320,
            height_px: 180,
        })
        .unwrap();
    let cmds = d9.draw_commands.as_ref().unwrap();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, DrawCmd::Text { label, .. } if label == "g4")),
        "d9 expression frame: {cmds:?}"
    );

    // An unknown stream id falls back to the whole buffer (d1's c4).
    let unknown = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::DrawAstJson,
            stream_id: Some("nope99".to_string()),
            window_cycles: 2.0,
            width_px: 320,
            height_px: 180,
        })
        .unwrap();
    let cmds = unknown.draw_commands.as_ref().unwrap();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, DrawCmd::Text { label, .. } if label == "c4")),
        "unknown-stream fallback frame: {cmds:?}"
    );
}

#[test]
fn capture_numeric_note_and_pitch_name_fallback_tokens() {
    // String tokens that are plain numbers map to that MIDI pitch;
    // a bare pitch name with no octave (`C`) resolves through the
    // pitch-name fallback (C4 = 60). Both surface as text labels.
    let mut srv = SilverWaveMcpServer::default();
    srv.hub.buffer_code = "d1 $ s(\"60 62\")".to_string();
    let frame = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::DrawAstJson,
            stream_id: None,
            window_cycles: 2.0,
            width_px: 320,
            height_px: 180,
        })
        .unwrap();
    let cmds = frame.draw_commands.as_ref().unwrap();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, DrawCmd::Text { label, .. } if label == "60")),
        "numeric token labels: {cmds:?}"
    );

    srv.hub.buffer_code = "d1 $ note(\"C\")".to_string();
    let frame = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Pianoroll,
            format: VisualizerOutputFormat::DrawAstJson,
            stream_id: None,
            window_cycles: 2.0,
            width_px: 320,
            height_px: 180,
        })
        .unwrap();
    let cmds = frame.draw_commands.as_ref().unwrap();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, DrawCmd::Text { label, .. } if label == "C")),
        "bare pitch-name labels: {cmds:?}"
    );

    // A `.gain()` Float control lands on the viz hap velocity path.
    srv.hub.buffer_code = "d1 $ s(\"bd\").gain(0.8)".to_string();
    let frame = srv
        .capture_visualizer_frame(CaptureVisualizerFrameRequest {
            kind: VisualizerKind::Scope,
            format: VisualizerOutputFormat::DrawAstJson,
            stream_id: None,
            window_cycles: 2.0,
            width_px: 320,
            height_px: 180,
        })
        .unwrap();
    assert!(
        frame
            .draw_commands
            .as_ref()
            .unwrap()
            .iter()
            .any(|c| matches!(c, DrawCmd::Polyline { .. }))
    );
}

#[test]
fn orbits_resource_with_duck_and_streams_resource_with_solo() {
    let mut srv = note_server();
    srv.orbits[0].duck_target_orbit = Some(3);
    let orbits = srv.read_resource_json("silverwave://dsp/orbits").unwrap();
    assert!(orbits.contains("\"duck_target_orbit\":3"), "{orbits}");

    srv.set_stream(SetStreamRequest {
        stream_id: "d2".to_string(),
        pattern_code: "bd sd".to_string(),
        orbit: Some(1),
        quantize: QuantizeGrid::Immediate,
        sync_to_editor: false,
    })
    .unwrap();
    srv.stream_soloed.insert("d1".to_string(), true);
    let streams = srv
        .read_resource_json("silverwave://session/streams")
        .unwrap();
    assert!(
        streams.contains("\"stream_id\":\"d1\",\"expression\":\""),
        "{streams}"
    );
    assert!(
        streams.contains("\"soloed\":true,\"effectively_audible\":true"),
        "{streams}"
    );
    assert!(streams.contains("\"stream_id\":\"d2\""), "{streams}");
    assert!(
        streams.contains("\"soloed\":false,\"effectively_audible\":false"),
        "{streams}"
    );
}

#[test]
fn capture_stream_line_prefix_forms_all_match() {
    let mut srv = SilverWaveMcpServer::default();
    for code in [
        "d1 $ note(\"c4\")",
        "d1$note(\"c4\")",
        "d1: note(\"c4\")",
        "d1:note(\"c4\")",
    ] {
        srv.hub.buffer_code = code.to_string();
        let frame = srv
            .capture_visualizer_frame(CaptureVisualizerFrameRequest {
                kind: VisualizerKind::Pianoroll,
                format: VisualizerOutputFormat::DrawAstJson,
                stream_id: Some("d1".to_string()),
                window_cycles: 1.0,
                width_px: 120,
                height_px: 80,
            })
            .unwrap();
        assert!(frame.draw_commands.is_some(), "{code}");
    }
}

#[test]
fn jsonrpc_dispatch_defaults_for_share_url_and_midi_map() {
    fn call(srv: &mut SilverWaveMcpServer, name: &str, arguments: &str) -> String {
        let payload = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
        );
        srv.handle_jsonrpc_payload("jsonrpc-suite", &payload)
            .unwrap()
    }
    let mut srv = SilverWaveMcpServer::default();

    // No base_url/code: defaults apply (payload of the default buffer).
    let resp = call(&mut srv, "encode_share_url", "{}");
    assert!(resp.contains("payload_bytes"), "{resp}");

    for kind in ["stream_mute_toggle", "stream_solo_toggle", "slider_widget"] {
        let resp = call(
            &mut srv,
            "configure_midi_map",
            &format!("{{\"target_kind\":\"{kind}\"}}"),
        );
        assert!(resp.contains("mapping_id"), "{kind}: {resp}");
    }
}
