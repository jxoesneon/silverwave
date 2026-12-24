//! Line-coverage gap suite for `silverwave-lsp` — exercises the `?` error
//! edges in `SilverWaveLspServer::handle_request`: `Eval` on syntactically
//! invalid text (lib.rs:111) and `ExportAudio` with a non-positive cycle
//! count (lib.rs:173).

#![forbid(unsafe_code)]

use silverwave_gui::ReplError;
use silverwave_lsp::{EditorRpcRequest, PositionEncoding, SilverWaveLspServer};
use silverwave_viz::AudioExportFormat;

/// `Eval` with unbalanced delimiters -> `evaluate_buffer` fails and the `?`
/// propagates `ReplError::ParseError` out of `handle_request` (lib.rs:111).
#[test]
fn eval_with_invalid_text_propagates_parse_error() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    let err = server
        .handle_request(EditorRpcRequest::Eval {
            uri: "file:///bad.sw".to_string(),
            text: "s((bd".to_string(),
            range: None,
            version: 2,
        })
        .unwrap_err();
    assert!(matches!(err, ReplError::ParseError { .. }));
}

/// `ExportAudio` with `cycles <= 0` -> the deterministic exporter rejects the
/// config and the dispatch `?` propagates `ReplError::ExportError`
/// (lib.rs:173).
#[test]
fn export_audio_with_invalid_cycles_propagates_export_error() {
    let mut server = SilverWaveLspServer::new(PositionEncoding::Utf16);
    let err = server
        .handle_request(EditorRpcRequest::ExportAudio {
            uri: "file:///live.sw".to_string(),
            format: AudioExportFormat::WavPcm16,
            cycles: 0.0,
            output_path: "/tmp/out.wav".to_string(),
        })
        .unwrap_err();
    assert!(matches!(err, ReplError::ExportError { .. }));
}

/// `lib.rs` — `Default for SilverWaveLspServer` delegates to
/// `new(PositionEncoding::Utf16)` (negotiated UTF-16, sketch URI, v1).
#[test]
fn default_server_uses_utf16_encoding() {
    let server = SilverWaveLspServer::default();
    assert_eq!(server.encoding, PositionEncoding::Utf16);
    assert_eq!(server.last_uri, "file:///sketch.sw");
    assert_eq!(server.last_version, 1);
}
