//! Semantic LSP suite: negotiated encoding conversion, range-scoped
//! block evaluation, explicit widget/export errors with real file
//! writes, and real `VizFrameReady` frames.

#![forbid(unsafe_code)]

use silverwave_gui::{ByteSpan, LspPosition, LspRange, ReplError};
use silverwave_lsp::{
    EditorRpcNotification, EditorRpcRequest, PositionEncoding, SilverWaveLspServer,
    byte_span_from_lsp_range, lsp_range_from_byte_span,
};
use silverwave_viz::{AudioExportFormat, DrawCmd};

fn range(sl: u32, sc: u32, el: u32, ec: u32) -> LspRange {
    LspRange {
        start: LspPosition {
            line: sl,
            character: sc,
        },
        end: LspPosition {
            line: el,
            character: ec,
        },
    }
}

#[test]
fn utf16_and_utf8_range_conversion_round_trip() {
    // Line 0: `s("bé")` (é = 1 UTF-16 unit, 2 UTF-8 bytes); line 1: `note("c4")`.
    let text = "s(\"bé\")\nnote(\"c4\")";
    // UTF-16: end of line 0 is character 7 (`s("bé")` = 7 units).
    let span16 =
        byte_span_from_lsp_range(text, range(0, 7, 1, 9), PositionEncoding::Utf16).unwrap();
    assert_eq!(span16, ByteSpan::new(8, 18), "{span16:?}");
    // UTF-8: end of line 0 is byte 8 — the same physical position as
    // UTF-16 character 7, so both encodings yield the same byte span.
    let span8 = byte_span_from_lsp_range(text, range(0, 8, 1, 9), PositionEncoding::Utf8).unwrap();
    assert_eq!(span8, ByteSpan::new(8, 18), "{span8:?}");

    // Back-conversion matches the negotiated encoding.
    let back16 = lsp_range_from_byte_span(text, span16, PositionEncoding::Utf16).unwrap();
    assert_eq!(back16, range(0, 7, 1, 9));
    let back8 = lsp_range_from_byte_span(text, span8, PositionEncoding::Utf8).unwrap();
    assert_eq!(back8, range(0, 8, 1, 9));
}

#[test]
fn invalid_ranges_are_protocol_errors_not_clamped() {
    let text = "s(\"bd\")\ns(\"sd\")";
    for (r, enc, needle) in [
        (range(5, 0, 5, 0), PositionEncoding::Utf16, "out of range"),
        (range(0, 99, 0, 99), PositionEncoding::Utf16, "out of range"),
        (range(0, 3, 0, 2), PositionEncoding::Utf8, "precedes"),
    ] {
        let err = byte_span_from_lsp_range(text, r, enc).unwrap_err();
        assert!(
            matches!(err, ReplError::ProtocolError { code: -32602, ref message } if message.contains(needle)),
            "{err:?}"
        );
    }
    // Mid-surrogate UTF-16 position inside an astral character.
    let astral = "s(\"🌀\")";
    let err =
        byte_span_from_lsp_range(astral, range(0, 4, 0, 4), PositionEncoding::Utf16).unwrap_err();
    assert!(
        matches!(err, ReplError::ProtocolError { ref message, .. } if message.contains("surrogate")),
        "{err:?}"
    );
}

#[test]
fn eval_with_range_evaluates_only_that_block() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    let text = "s(\"bd\")\nnote(\"c4(3,)\")";
    // Line 0 alone is valid; the invalid mini on line 1 is not evaluated.
    let notifs = server
        .handle_request(EditorRpcRequest::Eval {
            uri: "file:///live.sw".to_string(),
            text: text.to_string(),
            range: Some(range(0, 0, 0, 7)),
            version: 3,
        })
        .unwrap();
    match &notifs[0] {
        EditorRpcNotification::EvalFlash { range: flash, .. } => {
            assert_eq!(*flash, range(0, 0, 0, 7));
        }
        other => panic!("expected EvalFlash, got {other:?}"),
    }
    // Evaluating the invalid line by range surfaces the mini parse error.
    let err = server
        .handle_request(EditorRpcRequest::Eval {
            uri: "file:///live.sw".to_string(),
            text: text.to_string(),
            range: Some(range(1, 0, 1, 14)),
            version: 4,
        })
        .unwrap_err();
    assert!(
        matches!(err, ReplError::ParseError { ref message, .. } if message.contains("SW-E016")),
        "{err:?}"
    );
}

#[test]
fn utf8_encoding_projects_flash_and_highlights_in_bytes() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf8);
    let text = "s(\"bé\")";
    let notifs = server
        .handle_request(EditorRpcRequest::Eval {
            uri: "file:///live.sw".to_string(),
            text: text.to_string(),
            range: None,
            version: 1,
        })
        .unwrap();
    match &notifs[0] {
        EditorRpcNotification::EvalFlash { range: flash, .. } => {
            // Whole buffer flash in UTF-8 bytes: end character 8, not 7.
            assert_eq!(
                flash.end,
                LspPosition {
                    line: 0,
                    character: 8
                }
            );
        }
        other => panic!("expected EvalFlash, got {other:?}"),
    }
    match &notifs[2] {
        EditorRpcNotification::ActiveHighlights { spans, .. } => {
            assert!(!spans.is_empty());
            // Highlight span covers `bé` content bytes 3..6 (é is 2 bytes);
            // the encoding-projected span uses byte offsets, not UTF-16's 3..5.
            assert_eq!(spans[0].utf16_span.start, 3);
            assert_eq!(spans[0].utf16_span.end, 6);
        }
        other => panic!("expected ActiveHighlights, got {other:?}"),
    }
}

#[test]
fn eval_emits_real_viz_frames_for_anchors() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    let notifs = server
        .handle_request(EditorRpcRequest::Eval {
            uri: "file:///live.sw".to_string(),
            text: r#"note("c4 e4")._pianoroll()"#.to_string(),
            range: None,
            version: 1,
        })
        .unwrap();
    let frames: Vec<&Vec<DrawCmd>> = notifs
        .iter()
        .filter_map(|n| match n {
            EditorRpcNotification::VizFrameReady { commands, .. } => Some(commands),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 1);
    assert!(
        frames[0]
            .iter()
            .any(|c| matches!(c, DrawCmd::FillRect { .. })),
        "{:?}",
        frames[0]
    );
}

#[test]
fn update_widget_unknown_id_is_protocol_error() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    server
        .handle_request(EditorRpcRequest::Eval {
            uri: "file:///live.sw".to_string(),
            text: r#"s("bd").gain(slider(0.5, 0, 1, 0.1))"#.to_string(),
            range: None,
            version: 1,
        })
        .unwrap();
    let err = server
        .handle_request(EditorRpcRequest::UpdateWidget {
            uri: "file:///live.sw".to_string(),
            widget_id: 999,
            value: 0.9,
        })
        .unwrap_err();
    assert!(
        matches!(err, ReplError::ProtocolError { code: -32602, .. }),
        "{err:?}"
    );
}

#[test]
fn utf8_encoding_rejects_out_of_range_and_mid_codepoint_positions() {
    // UTF-8 clients address by byte: past the line end and inside a
    // multi-byte codepoint are both explicit -32602 protocol errors.
    let err =
        byte_span_from_lsp_range("ab", range(0, 3, 0, 3), PositionEncoding::Utf8).unwrap_err();
    assert!(
        matches!(err, ReplError::ProtocolError { code: -32602, ref message }
            if message.contains("out of range for line 0 (2 bytes)")),
        "{err:?}"
    );
    // `é` occupies bytes 1..3 in `bé`; character 2 splits it.
    let err =
        byte_span_from_lsp_range("bé", range(0, 2, 0, 2), PositionEncoding::Utf8).unwrap_err();
    assert!(
        matches!(err, ReplError::ProtocolError { code: -32602, ref message }
            if message.contains("not a UTF-8 char boundary")),
        "{err:?}"
    );
    // The boundary positions themselves still convert exactly.
    let span = byte_span_from_lsp_range("bé", range(0, 1, 0, 3), PositionEncoding::Utf8).unwrap();
    assert_eq!(span, ByteSpan::new(1, 3));
}

#[test]
fn byte_span_to_lsp_range_rejects_invalid_byte_offsets() {
    let text = "béx"; // é = bytes 1..3
    for span in [
        ByteSpan::new(2, 3),
        ByteSpan::new(0, 2),
        ByteSpan::new(0, 99),
    ] {
        let err = lsp_range_from_byte_span(text, span, PositionEncoding::Utf16).unwrap_err();
        assert!(
            matches!(err, ReplError::ProtocolError { code: -32602, ref message }
                if message.contains("not a char boundary")),
            "{span:?}: {err:?}"
        );
        let err8 = lsp_range_from_byte_span(text, span, PositionEncoding::Utf8).unwrap_err();
        assert!(matches!(
            err8,
            ReplError::ProtocolError { code: -32602, .. }
        ));
    }
    // Valid astral round-trip: `🌀` is 2 UTF-16 units / 4 bytes, then `x`.
    let astral = "🌀x";
    let span =
        byte_span_from_lsp_range(astral, range(0, 2, 0, 3), PositionEncoding::Utf16).unwrap();
    assert_eq!(span, ByteSpan::new(4, 5));
    let back = lsp_range_from_byte_span(astral, span, PositionEncoding::Utf16).unwrap();
    assert_eq!(back, range(0, 2, 0, 3));
    let back8 = lsp_range_from_byte_span(astral, span, PositionEncoding::Utf8).unwrap();
    assert_eq!(back8, range(0, 4, 0, 5));
}

#[test]
fn empty_and_trailing_newline_documents_have_a_final_empty_line() {
    // Empty document: line 0 exists at byte 0.
    let span = byte_span_from_lsp_range("", range(0, 0, 0, 0), PositionEncoding::Utf16).unwrap();
    assert_eq!(span, ByteSpan::new(0, 0));
    // Trailing newline spawns a final empty line at EOF.
    let span =
        byte_span_from_lsp_range("ab\n", range(1, 0, 1, 0), PositionEncoding::Utf16).unwrap();
    assert_eq!(span, ByteSpan::new(3, 3));
    // CRLF: line 0 content excludes `\r`, so character 2 is byte 2 and
    // line 1 starts after the `\n` at byte 4.
    let span =
        byte_span_from_lsp_range("ab\r\ncd", range(0, 2, 1, 2), PositionEncoding::Utf16).unwrap();
    assert_eq!(span, ByteSpan::new(2, 6));
    // A line past the trailing empty line is still out of range.
    let err =
        byte_span_from_lsp_range("ab\n", range(2, 0, 2, 0), PositionEncoding::Utf16).unwrap_err();
    assert!(matches!(err, ReplError::ProtocolError { .. }), "{err:?}");
}

#[test]
fn export_audio_write_failure_is_an_explicit_export_error() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    // Parent directory does not exist: the exporter succeeds but the
    // file write must surface as `ExportError`, not a silent no-op.
    let missing_dir = std::env::temp_dir().join("silverwave_lsp_no_such_dir_r2");
    let _ = std::fs::remove_dir_all(&missing_dir);
    let out_path = missing_dir.join("out.flac");
    let err = server
        .handle_request(EditorRpcRequest::ExportAudio {
            uri: "file:///live.sw".to_string(),
            format: AudioExportFormat::Flac16,
            cycles: 0.25,
            output_path: out_path.to_string_lossy().into_owned(),
        })
        .unwrap_err();
    assert!(
        matches!(err, ReplError::ExportError { ref message }
            if message.contains("failed to write audio export to")),
        "{err:?}"
    );
    assert!(!out_path.exists());
}

#[test]
fn export_audio_writes_file_and_rejects_empty_path() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    let err = server
        .handle_request(EditorRpcRequest::ExportAudio {
            uri: "file:///live.sw".to_string(),
            format: AudioExportFormat::Flac16,
            cycles: 1.0,
            output_path: "   ".to_string(),
        })
        .unwrap_err();
    assert!(
        matches!(err, ReplError::ExportError { ref message } if message.contains("output_path")),
        "{err:?}"
    );

    let out_path = std::env::temp_dir().join("silverwave_lsp_semantic.flac");
    server
        .handle_request(EditorRpcRequest::ExportAudio {
            uri: "file:///live.sw".to_string(),
            format: AudioExportFormat::Flac16,
            cycles: 0.25,
            output_path: out_path.to_string_lossy().into_owned(),
        })
        .unwrap();
    let written = std::fs::read(&out_path).expect("flac file written");
    assert!(written.starts_with(b"fLaC"));
    let _ = std::fs::remove_file(&out_path);
}

#[test]
fn server_clock_advances_explicitly_and_from_elapsed_wall_time() {
    use std::time::{Duration, Instant};

    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    // First handle only stamps the clock (no advance), then the
    // engine is playing after Eval.
    server.handle_request(eval_request(r#"s("bd")"#)).unwrap();
    assert_eq!(server.engine.state.cycle, 0.0);
    assert!(server.last_handle_at.is_some());

    // Deterministic explicit advance: 2s at cps 0.5 = 1 cycle.
    server.engine.set_cps(0.5);
    assert!(server.advance_cycle(2.0));
    assert!((server.engine.state.cycle - 1.0).abs() < 1e-12);
    // Bogus deltas never move the playhead.
    assert!(!server.advance_cycle(0.0));
    assert!(!server.advance_cycle(f64::NAN));
    assert!((server.engine.state.cycle - 1.0).abs() < 1e-12);

    // Wall-clock path: back-dating the stored instant by 2s makes
    // the next handled request advance by ~2s * cps.
    server.last_handle_at = Instant::now().checked_sub(Duration::from_secs(2));
    server.handle_request(eval_request(r#"s("sd")"#)).unwrap();
    assert!(
        (server.engine.state.cycle - 2.0).abs() < 0.05,
        "cycle {}",
        server.engine.state.cycle
    );

    // Halted: neither explicit nor wall-clock advance moves it.
    server
        .handle_request(EditorRpcRequest::Halt { uri: None })
        .unwrap();
    let frozen = server.engine.state.cycle;
    assert!(!server.advance_cycle(2.0));
    server.last_handle_at = Instant::now().checked_sub(Duration::from_secs(2));
    server
        .handle_request(EditorRpcRequest::Halt { uri: None })
        .unwrap();
    assert_eq!(server.engine.state.cycle, frozen);
}

fn eval_request(text: &str) -> EditorRpcRequest {
    EditorRpcRequest::Eval {
        uri: "file:///live.sw".to_string(),
        text: text.to_string(),
        range: None,
        version: 1,
    }
}
