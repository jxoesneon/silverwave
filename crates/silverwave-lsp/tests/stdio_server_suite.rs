//! `serve_stdio` transport suite: LSP base-protocol framing over an
//! in-memory cursor/vector pair, lifecycle handling, document sync with
//! diagnostics/hover, and malformed-framing errors.

#![forbid(unsafe_code)]

use silverwave_gui::ReplError;
use silverwave_lsp::{
    EditorRpcNotification, SilverWaveLspError, lsp_draw_cmd_json, lsp_json_num,
    lsp_notification_json, serve_stdio,
};
use silverwave_viz::{DrawCmd, LineCap, RgbaColor, VizKind, VizTarget};
use std::error::Error as _;
use std::io::{Cursor, ErrorKind, Read, Write};

fn frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

fn run(input: &str) -> (Result<(), SilverWaveLspError>, Vec<String>, Vec<u8>) {
    let mut out: Vec<u8> = Vec::new();
    let result = serve_stdio(Cursor::new(input.as_bytes().to_vec()), &mut out);
    let bodies = parse_bodies(&out);
    (result, bodies, out)
}

fn run_bytes(input: Vec<u8>) -> (Result<(), SilverWaveLspError>, Vec<String>, Vec<u8>) {
    let mut out: Vec<u8> = Vec::new();
    let result = serve_stdio(Cursor::new(input), &mut out);
    let bodies = parse_bodies(&out);
    (result, bodies, out)
}

fn frame_bytes(body: &[u8]) -> Vec<u8> {
    let mut framed = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    framed.extend_from_slice(body);
    framed
}

fn body_with<'a>(bodies: &'a [String], needle: &str) -> &'a str {
    bodies
        .iter()
        .find(|b| b.contains(needle))
        .unwrap_or_else(|| panic!("no body contains {needle:?}: {bodies:?}"))
}

/// Reader that serves its buffered bytes once, then fails with a
/// non-EOF I/O error (drives the body-read `Io` arm, not `UnexpectedEof`).
struct FailAfterHeaders {
    data: Cursor<Vec<u8>>,
}

impl Read for FailAfterHeaders {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.data.position() >= self.data.get_ref().len() as u64 {
            Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "reader boom",
            ))
        } else {
            self.data.read(buf)
        }
    }
}

/// Reader that fails immediately (drives the header-read `Io` conversion).
struct FailReader;

impl Read for FailReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            ErrorKind::PermissionDenied,
            "reader boom",
        ))
    }
}

/// Writer that fails on the first write (drives the write-side `Io` path).
struct FailWriter;

impl Write for FailWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(ErrorKind::BrokenPipe, "writer boom"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn parse_bodies(raw: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(raw).into_owned();
    let mut bodies = Vec::new();
    let mut rest: &str = &text;
    while let Some(idx) = rest.find("\r\n\r\n") {
        let header = &rest[..idx];
        let len: usize = header
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse().ok())
            })
            .expect("framed response carries Content-Length");
        let start = idx + 4;
        bodies.push(rest[start..start + len].to_string());
        rest = &rest[start + len..];
    }
    bodies
}

const INITIALIZE: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#;
const EXIT: &str = r#"{"jsonrpc":"2.0","method":"exit"}"#;

#[test]
fn initialize_round_trip_is_framed() {
    let input = format!("{}{}{}", frame(INITIALIZE), frame(INITIALIZED), frame(EXIT));
    let (result, bodies, raw) = run(&input);
    result.expect("initialize + exit ends Ok");
    assert!(String::from_utf8_lossy(&raw).starts_with("Content-Length: "));
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    let body = &bodies[0];
    assert!(body.contains("\"id\":1"), "{body}");
    assert!(body.contains("\"capabilities\""), "{body}");
    assert!(body.contains("\"hoverProvider\":true"), "{body}");
    assert!(body.contains("\"silverwave-lsp\""), "{body}");
}

#[test]
fn lf_only_lowercase_and_extra_headers_are_tolerated() {
    let shutdown = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
    let mut input = format!(
        "content-length: {}\nX-Editor: test\n\n{}",
        INITIALIZE.len(),
        INITIALIZE
    );
    input.push_str(&format!(
        "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-LENGTH: {}\r\n\r\n{}",
        shutdown.len(),
        shutdown
    ));
    input.push_str(&frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("LF/lowercase/extra headers accepted");
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(bodies[0].contains("\"id\":1"), "{}", bodies[0]);
    assert!(bodies[1].contains("\"id\":2"), "{}", bodies[1]);
    assert!(bodies[1].contains("\"result\":null"), "{}", bodies[1]);
}

#[test]
fn did_open_emits_diagnostics_and_hover_responds() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///live.sw","languageId":"silverwave","version":1,"text":"s(\"bd sd\")"}}}"#;
    let hover = r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":1}}}"#;
    let shutdown = r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#;
    let input = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(INITIALIZED),
        frame(did_open),
        frame(hover),
        frame(shutdown)
    ) + &frame(EXIT);
    let (result, bodies, _raw) = run(&input);
    result.expect("didOpen/hover/shutdown/exit ends Ok");
    let joined = bodies.join("\n");
    // The didOpen evaluation emits the typed server notifications first,
    // then an (empty) publishDiagnostics.
    let flash = joined
        .find("silverwave/evalFlash")
        .expect("evalFlash notification emitted");
    let diag = joined
        .find("textDocument/publishDiagnostics")
        .expect("publishDiagnostics emitted");
    assert!(flash < diag, "notifications precede diagnostics: {joined}");
    assert!(joined.contains("\"diagnostics\":[]"), "{joined}");
    // Hover answers with the line contents in a markdown block.
    let hover_body = bodies
        .iter()
        .find(|b| b.contains("\"id\":2"))
        .expect("hover response present");
    assert!(hover_body.contains("\"contents\""), "{hover_body}");
    assert!(hover_body.contains("markdown"), "{hover_body}");
    assert!(hover_body.contains("bd sd"), "{hover_body}");
    let shutdown_body = bodies
        .iter()
        .find(|b| b.contains("\"id\":3"))
        .expect("shutdown response present");
    assert!(shutdown_body.contains("\"result\":null"), "{shutdown_body}");
}

#[test]
fn invalid_did_open_publishes_error_diagnostic() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///bad.sw","languageId":"silverwave","version":1,"text":"s((bd"}}}"#;
    let input = format!("{}{}{}", frame(INITIALIZE), frame(did_open), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("invalid document still ends Ok on exit");
    let joined = bodies.join("\n");
    assert!(joined.contains("publishDiagnostics"), "{joined}");
    assert!(joined.contains("\"severity\":1"), "{joined}");
    assert!(joined.contains("\"message\""), "{joined}");
}

#[test]
fn two_requests_in_one_stream_both_answer() {
    let eval = r#"{"jsonrpc":"2.0","id":2,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"bd\")","version":2}}"#;
    let input = format!("{}{}{}", frame(INITIALIZE), frame(eval), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("two-request stream ends Ok");
    let init = bodies
        .iter()
        .find(|b| b.contains("\"id\":1"))
        .expect("id 1");
    let eval_resp = bodies
        .iter()
        .find(|b| b.contains("\"id\":2"))
        .expect("id 2");
    assert!(init.contains("\"capabilities\""), "{init}");
    assert!(
        eval_resp.contains("\"uri\":\"file:///live.sw\""),
        "{eval_resp}"
    );
    assert!(eval_resp.contains("\"version\":2"), "{eval_resp}");
    assert!(
        bodies.join("\n").contains("silverwave/activeHighlights"),
        "{bodies:?}"
    );
}

#[test]
fn requests_after_shutdown_are_rejected_but_exit_still_ok() {
    let shutdown = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
    let hover = r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":0}}}"#;
    let input = format!(
        "{}{}{}{}",
        frame(INITIALIZE),
        frame(shutdown),
        frame(hover),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("exit after shutdown ends Ok");
    let late = bodies
        .iter()
        .find(|b| b.contains("\"id\":3"))
        .expect("id 3");
    assert!(late.contains("\"error\""), "{late}");
    assert!(late.contains("-32600"), "{late}");
}

#[test]
fn exit_ends_ok_and_ignores_trailing_input() {
    let input = format!("{}{}{}", frame(INITIALIZE), frame(EXIT), frame(INITIALIZE));
    let (result, bodies, _raw) = run(&input);
    result.expect("exit ends Ok");
    assert_eq!(
        bodies.len(),
        1,
        "nothing after exit is answered: {bodies:?}"
    );
}

#[test]
fn clean_eof_at_message_boundary_ends_ok() {
    let (result, bodies, _raw) = run(&frame(INITIALIZE));
    result.expect("clean EOF ends Ok");
    assert_eq!(bodies.len(), 1);
    let (result, bodies, _raw) = run("");
    result.expect("empty stream ends Ok");
    assert!(bodies.is_empty());
}

#[test]
fn truncated_body_is_err() {
    let input = "Content-Length: 100\r\n\r\n{\"jsonrpc\":\"2.0\"".to_string();
    let (result, bodies, _raw) = run(&input);
    match result {
        Err(SilverWaveLspError::InvalidFraming(ref m)) => {
            assert!(m.contains("EOF") || m.contains("body"), "{m}");
        }
        other => panic!("expected InvalidFraming, got {other:?}"),
    }
    assert!(bodies.is_empty());
}

#[test]
fn bad_content_length_is_err() {
    let (result, _bodies, _raw) = run("Content-Length: nope\r\n\r\n{}");
    assert!(
        matches!(result, Err(SilverWaveLspError::InvalidFraming(_))),
        "{result:?}"
    );
    let (result, _bodies, _raw) = run("X-Other: 1\r\n\r\n{}");
    assert!(
        matches!(result, Err(SilverWaveLspError::InvalidFraming(_))),
        "missing Content-Length: {result:?}"
    );
}

// ---------------------------------------------------------------------
// Round-2 stdio dispatch coverage: framing variants, preamble rules
// (non-object / missing method / id shapes), lifecycle, document sync,
// hover, eval/range, halt/widget/export, unknown methods, I/O errors.
// ---------------------------------------------------------------------

#[test]
fn eof_mid_headers_is_invalid_framing() {
    for input in [
        "Content-Length: 10\r\n".to_string(),
        "Content-Length: 10".to_string(),
        "X-Other: 1\r\nContent-Length: 10\r\n".to_string(),
    ] {
        let (result, bodies, _raw) = run(&input);
        match result {
            Err(SilverWaveLspError::InvalidFraming(ref m)) => {
                assert!(m.contains("EOF inside message headers"), "{m}");
            }
            other => panic!("expected InvalidFraming for {input:?}, got {other:?}"),
        }
        assert!(bodies.is_empty(), "{bodies:?}");
    }
}

#[test]
fn malformed_header_line_is_invalid_framing() {
    let (result, bodies, _raw) = run("GarbageWithoutColon\r\n\r\n{}");
    match result {
        Err(SilverWaveLspError::InvalidFraming(ref m)) => {
            assert!(m.contains("malformed header line"), "{m}");
        }
        other => panic!("expected InvalidFraming, got {other:?}"),
    }
    assert!(bodies.is_empty());
}

#[test]
fn duplicate_content_length_first_wins_second_ignored() {
    // First (correct) length wins; a second bogus/different header is
    // ignored entirely rather than parsed or reframing the body.
    let mut input = format!("Content-Length: {}\r\n", INITIALIZE.len());
    input.push_str("Content-Length: nope\r\n");
    input.push_str("Content-Length: 9999\r\n\r\n");
    input.push_str(INITIALIZE);
    input.push_str(&frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("first Content-Length wins, duplicates ignored");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(bodies[0].contains("\"id\":1"), "{}", bodies[0]);
}

#[test]
fn blank_lines_between_messages_are_tolerated() {
    let input = format!("\r\n\n{}{}{}", frame(INITIALIZE), "\r\n", frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("leading/inter-message blank lines tolerated");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
}

#[test]
fn non_utf8_body_is_invalid_message() {
    let mut input = frame_bytes(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}");
    input.extend_from_slice(&frame_bytes(&[0xff, 0xfe, 0x41]));
    // Second frame is reached only if the first dispatched; the invalid
    // UTF-8 body itself must surface as InvalidMessage.
    let (result, _bodies, _raw) = run_bytes(input);
    match result {
        Err(SilverWaveLspError::InvalidMessage(ref m)) => {
            assert!(m.contains("not valid UTF-8"), "{m}");
        }
        other => panic!("expected InvalidMessage, got {other:?}"),
    }
}

#[test]
fn negative_content_length_is_err_and_zero_length_is_parse_error() {
    let (result, _bodies, _raw) = run("Content-Length: -3\r\n\r\n{}");
    assert!(
        matches!(result, Err(SilverWaveLspError::InvalidFraming(_))),
        "{result:?}"
    );
    let input = format!("Content-Length: 0\r\n\r\n{}", frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("zero-length body still ends Ok on exit");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(bodies[0].contains("-32700"), "{}", bodies[0]);
    assert!(bodies[0].contains("Parse error"), "{}", bodies[0]);
}

#[test]
fn reader_writer_io_failures_are_io_errors() {
    // Header read fails immediately.
    let mut sink: Vec<u8> = Vec::new();
    let result = serve_stdio(FailReader, &mut sink);
    assert!(
        matches!(result, Err(SilverWaveLspError::Io(ref e)) if e.kind() == ErrorKind::PermissionDenied),
        "{result:?}"
    );
    // Body read fails with a non-EOF error after complete headers.
    let reader = FailAfterHeaders {
        data: Cursor::new(b"Content-Length: 10\r\n\r\n".to_vec()),
    };
    let mut sink: Vec<u8> = Vec::new();
    let result = serve_stdio(reader, &mut sink);
    assert!(
        matches!(result, Err(SilverWaveLspError::Io(ref e)) if e.kind() == ErrorKind::PermissionDenied),
        "{result:?}"
    );
    // Write fails on the first framed response.
    let result = serve_stdio(Cursor::new(frame(INITIALIZE).into_bytes()), FailWriter);
    assert!(
        matches!(result, Err(SilverWaveLspError::Io(ref e)) if e.kind() == ErrorKind::BrokenPipe),
        "{result:?}"
    );
}

#[test]
fn non_object_bodies_are_parse_errors() {
    let mut input = String::new();
    for body in ["[]", "\"hello\"", "123", "null", "   ", "true"] {
        input.push_str(&frame(body));
    }
    input.push_str(&frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("parse-error bodies do not end the loop");
    assert_eq!(bodies.len(), 6, "{bodies:?}");
    for body in &bodies {
        assert!(body.contains("\"id\":null"), "{body}");
        assert!(body.contains("-32700"), "{body}");
    }
}

#[test]
fn missing_method_with_and_without_id() {
    let with_num = r#"{"jsonrpc":"2.0","id":7}"#;
    let with_str = r#"{"jsonrpc":"2.0","id":"abc","params":{}}"#;
    let without = r#"{"jsonrpc":"2.0","params":{}}"#;
    let input = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(with_num),
        frame(with_str),
        frame(without),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("missing-method stream ends Ok");
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    let num = body_with(&bodies, "\"id\":7");
    assert!(num.contains("-32600"), "{num}");
    assert!(num.contains("Invalid Request"), "{num}");
    let string = body_with(&bodies, "\"id\":\"abc\"");
    assert!(string.contains("-32600"), "{string}");
}

#[test]
fn string_numeric_null_and_float_ids_are_echoed_verbatim() {
    let bodies_in = [
        r#"{"jsonrpc":"2.0","id":"req-1","method":"wat/nope"}"#,
        r#"{"jsonrpc":"2.0","id":42,"method":"wat/nope"}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"wat/nope"}"#,
        r#"{"jsonrpc":"2.0","id":1.5,"method":"wat/nope"}"#,
        r#"{"jsonrpc":"2.0","id":"a\"b\\c","method":"wat/nope"}"#,
    ];
    let mut input = String::new();
    for body in bodies_in {
        input.push_str(&frame(body));
    }
    // Empty numeric id token and unterminated string id both degrade to
    // "no id" (notification): unknown methods then stay silent.
    input.push_str(&frame(r#"{"jsonrpc":"2.0","id":,"method":"wat/nope"}"#));
    input.push_str(&frame(r#"{"method":"wat/nope","id":"abc}"#));
    input.push_str(&frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("id-shape stream ends Ok");
    assert_eq!(bodies.len(), 5, "{bodies:?}");
    assert!(body_with(&bodies, "\"id\":\"req-1\"").contains("-32601"));
    assert!(body_with(&bodies, "\"id\":42").contains("-32601"));
    assert!(body_with(&bodies, "\"id\":null").contains("-32601"));
    assert!(body_with(&bodies, "\"id\":1.5").contains("-32601"));
    let escaped = body_with(&bodies, r#""id":"a\"b\\c""#);
    assert!(escaped.contains("-32601"), "{escaped}");
}

#[test]
fn unknown_method_request_vs_notification() {
    let req = r#"{"jsonrpc":"2.0","id":9,"method":"foo/bar","params":{}}"#;
    let notif = r#"{"jsonrpc":"2.0","method":"foo/bar","params":{}}"#;
    let input = format!(
        "{}{}{}{}",
        frame(INITIALIZE),
        frame(req),
        frame(notif),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("unknown-method stream ends Ok");
    let err = body_with(&bodies, "\"id\":9");
    assert!(err.contains("-32601"), "{err}");
    assert!(err.contains("Method not found: foo/bar"), "{err}");
    assert_eq!(bodies.len(), 2, "notification stays silent: {bodies:?}");
}

#[test]
fn whitespace_prefixed_object_body_dispatches() {
    // Frame a body with leading spaces inside the frame itself.
    let padded = format!("  {}", INITIALIZE);
    let input = format!("{}{}", frame(&padded), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("whitespace-trimmed body accepted");
    assert_eq!(bodies.len(), 1, "{bodies:?}");
}

fn initialize_body(params_inner: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{{params_inner}}}}}"
    )
}

#[test]
fn initialize_negotiates_utf8_when_listed_first_or_only() {
    for encs in [
        r#""capabilities":{"positionEncodings":["utf-8","utf-16"]}"#,
        r#""capabilities":{"positionEncodings":["utf-8"]}"#,
        r#""capabilities":{"positionEncodings":["utf-32","utf-8"]}"#,
    ] {
        let input = format!("{}{}", frame(&initialize_body(encs)), frame(EXIT));
        let (result, bodies, _raw) = run(&input);
        result.expect("utf-8 initialize ends Ok");
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        assert!(
            bodies[0].contains("\"positionEncoding\":\"utf-8\""),
            "{}",
            bodies[0]
        );
    }
}

#[test]
fn initialize_negotiates_utf16_when_first_only_unknown_or_absent() {
    for encs in [
        r#""capabilities":{"positionEncodings":["utf-16","utf-8"]}"#,
        r#""capabilities":{"positionEncodings":["utf-16"]}"#,
        r#""capabilities":{"positionEncodings":["utf-32"]}"#,
        r#""capabilities":{"positionEncodings":[]}"#,
        r#""capabilities":{}"#,
    ] {
        let input = format!("{}{}", frame(&initialize_body(encs)), frame(EXIT));
        let (result, bodies, _raw) = run(&input);
        result.expect("utf-16 initialize ends Ok");
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        assert!(
            bodies[0].contains("\"positionEncoding\":\"utf-16\""),
            "{}",
            bodies[0]
        );
    }
}

#[test]
fn initialize_with_malformed_or_missing_params_still_answers() {
    for body in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":null}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":"nope"}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":[]}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":42}"#.to_string(),
        initialize_body(r#""capabilities":{"positionEncodings":"utf-8"}"#),
    ] {
        let input = format!("{}{}", frame(&body), frame(EXIT));
        let (result, bodies, _raw) = run(&input);
        result.expect("malformed-params initialize ends Ok");
        assert_eq!(bodies.len(), 1, "{body} -> {bodies:?}");
        assert!(bodies[0].contains("\"capabilities\""), "{}", bodies[0]);
    }
}

#[test]
fn shutdown_as_notification_then_requests_and_notifications_rejected() {
    let shutdown_notif = r#"{"jsonrpc":"2.0","method":"shutdown"}"#;
    let hover = r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":0}}}"#;
    let input = format!(
        "{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(shutdown_notif),
        frame(INITIALIZED),
        frame(hover),
        frame(r#"{"jsonrpc":"2.0","method":"silverwave/halt"}"#),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("exit after shutdown notification ends Ok");
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    let late = body_with(&bodies, "\"id\":3");
    assert!(late.contains("-32600"), "{late}");
    assert!(late.contains("shut down"), "{late}");
}

#[test]
fn exit_before_initialize_and_exit_with_id_end_without_response() {
    let (result, bodies, _raw) = run(&format!("{}{}", frame(EXIT), frame(INITIALIZE)));
    result.expect("exit-first stream ends Ok");
    assert!(bodies.is_empty(), "{bodies:?}");

    let exit_with_id = r#"{"jsonrpc":"2.0","id":5,"method":"exit"}"#;
    let input = format!(
        "{}{}{}",
        frame(INITIALIZE),
        frame(exit_with_id),
        frame(INITIALIZE)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("exit-with-id ends Ok");
    assert_eq!(bodies.len(), 1, "exit never gets a response: {bodies:?}");
}

#[test]
fn did_change_known_unknown_empty_and_missing_fields() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///live.sw","languageId":"silverwave","version":1,"text":"s(\"bd\")"}}}"#;
    let change_known = r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///live.sw","version":2},"contentChanges":[{"text":"s(\"sd\")"}]}}"#;
    let change_unknown = r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///new.sw","version":7},"contentChanges":[{"text":"s(\"hh\")"}]}}"#;
    let change_empty = r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///live.sw","version":3},"contentChanges":[]}}"#;
    let change_no_uri = r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"contentChanges":[{"text":"s(\"cp\")"}]}}"#;
    let change_no_text = r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///new.sw"}}}"#;
    let hover_new = r#"{"jsonrpc":"2.0","id":9,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///new.sw"},"position":{"line":0,"character":3}}}"#;
    let input = format!(
        "{}{}{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(change_known),
        frame(change_unknown),
        frame(change_empty),
        frame(change_no_uri),
        frame(change_no_text),
        frame(hover_new)
    ) + &frame(EXIT);
    let (result, bodies, _raw) = run(&input);
    result.expect("didChange stream ends Ok");
    let joined = bodies.join("\n");
    // init(1) + open(4) + change-known(4) + change-unknown(4) + hover(1);
    // empty / missing-field changes are silent.
    assert_eq!(bodies.len(), 14, "{bodies:?}");
    assert!(joined.contains("\"version\":2"), "{joined}");
    assert!(joined.contains("\"uri\":\"file:///new.sw\""), "{joined}");
    let hover = body_with(&bodies, "\"id\":9");
    assert!(hover.contains("hh"), "{hover}");
}

#[test]
fn did_open_without_version_unknown_and_non_string_fields() {
    let no_version = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///noversion.sw","languageId":"silverwave","text":"s(\"bd\")"},"unknownField":{"x":1}}}"#;
    let numeric_uri = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":123,"text":"s(\"bd\")"}}}"#;
    let numeric_text = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///numtext.sw","text":42}}}"#;
    let missing_text = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///notext.sw"}}}"#;
    let input = format!(
        "{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(no_version),
        frame(numeric_uri),
        frame(numeric_text),
        frame(missing_text),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("didOpen-variants stream ends Ok");
    // init(1) + only the well-formed didOpen(4); the rest are silent.
    assert_eq!(bodies.len(), 5, "{bodies:?}");
    let joined = bodies.join("\n");
    assert!(
        joined.contains("\"uri\":\"file:///noversion.sw\""),
        "{joined}"
    );
    // The decorations version defaults to 1 when no version is supplied.
    assert!(joined.contains("\"version\":1"), "{joined}");
}

#[test]
fn did_save_updates_document_silently_and_hover_sees_saved_text() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///live.sw","languageId":"silverwave","version":1,"text":"s(\"bd\")"}}}"#;
    let save_no_version = r#"{"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":"file:///live.sw"},"text":"s(\"sd hh\")"}}"#;
    let hover1 = r#"{"jsonrpc":"2.0","id":11,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":3}}}"#;
    let save_bad = r#"{"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":"file:///live.sw"}}}"#;
    let save_with_version = r#"{"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":"file:///live.sw","version":5},"text":"s(\"cp\")"}}"#;
    let hover2 = r#"{"jsonrpc":"2.0","id":12,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":3}}}"#;
    let input = format!(
        "{}{}{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(save_no_version),
        frame(hover1),
        frame(save_bad),
        frame(r#"{"jsonrpc":"2.0","method":"textDocument/didSave","params":{"text":"s(\"xx\")"}}"#),
        frame(save_with_version),
        frame(hover2)
    ) + &frame(EXIT);
    let (result, bodies, _raw) = run(&input);
    result.expect("didSave stream ends Ok");
    // init(1) + didOpen(4) + two hovers; every didSave is silent.
    assert_eq!(bodies.len(), 7, "{bodies:?}");
    assert!(body_with(&bodies, "\"id\":11").contains("sd hh"));
    assert!(body_with(&bodies, "\"id\":12").contains("cp"));
}

#[test]
fn did_close_known_unknown_and_missing_uri() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///live.sw","languageId":"silverwave","version":1,"text":"s(\"bd\")"}}}"#;
    let close_known = r#"{"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":"file:///live.sw"}}}"#;
    let hover_closed = r#"{"jsonrpc":"2.0","id":13,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":0}}}"#;
    let close_unknown = r#"{"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":"file:///ghost.sw"}}}"#;
    let close_no_uri = r#"{"jsonrpc":"2.0","method":"textDocument/didClose","params":{}}"#;
    let input = format!(
        "{}{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(close_known),
        frame(hover_closed),
        frame(close_unknown),
        frame(close_no_uri),
        frame(hover_closed)
    ) + &frame(EXIT);
    let (result, bodies, _raw) = run(&input);
    result.expect("didClose stream ends Ok");
    // init(1) + open(4) + close-diagnostics(1) + hover-null(1)
    // + unknown-close-diagnostics(1) + hover-null(1); missing-uri silent.
    assert_eq!(bodies.len(), 9, "{bodies:?}");
    let joined = bodies.join("\n");
    assert!(
        joined.contains("\"uri\":\"file:///ghost.sw\",\"diagnostics\":[]"),
        "{joined}"
    );
    assert!(body_with(&bodies, "\"id\":13").contains("\"result\":null"));
}

#[test]
fn hover_unknown_uri_word_boundaries_whitespace_and_out_of_range() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///live.sw","languageId":"silverwave","version":1,"text":"s(\"bd sd\")\nnote(\"c4\")"}}}"#;
    let hover_unknown = r#"{"jsonrpc":"2.0","id":20,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///nope.sw"},"position":{"line":0,"character":0}}}"#;
    let hover_word = r#"{"jsonrpc":"2.0","id":21,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":4}}}"#;
    let hover_far = r#"{"jsonrpc":"2.0","id":22,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":999}}}"#;
    let hover_line2 = r#"{"jsonrpc":"2.0","id":23,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":1,"character":2}}}"#;
    let hover_no_fields = r#"{"jsonrpc":"2.0","id":24,"method":"textDocument/hover","params":{}}"#;
    let hover_negative = r#"{"jsonrpc":"2.0","id":25,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":-3,"character":-2}}}"#;
    let hover_notif = r#"{"jsonrpc":"2.0","method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":0}}}"#;
    let hover_space = r#"{"jsonrpc":"2.0","id":26,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":0}}}"#;
    let input = format!(
        "{}{}{}{}{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(hover_unknown),
        frame(hover_word),
        frame(hover_far),
        frame(hover_line2),
        frame(hover_no_fields),
        frame(hover_negative),
        frame(hover_notif),
        frame(hover_space)
    ) + &frame(EXIT);
    let (result, bodies, _raw) = run(&input);
    result.expect("hover-variants stream ends Ok");
    // init(1) + didOpen(4) + 7 hover responses; the hover
    // notification is silent.
    assert_eq!(bodies.len(), 12, "{bodies:?}");
    assert!(body_with(&bodies, "\"id\":20").contains("\"result\":null"));
    let word = body_with(&bodies, "\"id\":21");
    assert!(word.contains("`bd`"), "{word}");
    let far = body_with(&bodies, "\"id\":22");
    assert!(far.contains("contents"), "{far}");
    let line2 = body_with(&bodies, "\"id\":23");
    assert!(line2.contains("note"), "{line2}");
    assert!(body_with(&bodies, "\"id\":24").contains("\"result\":null"));
    assert!(body_with(&bodies, "\"id\":25").contains("contents"));
    // Character 0 of `s("bd sd")` sits on `s`: the word is `s`.
    // (Whitespace-only word coverage uses a leading-space document in
    // the dedicated test below.)
    assert!(body_with(&bodies, "\"id\":26").contains("contents"));
}

#[test]
fn hover_on_whitespace_reports_document_note() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///space.sw","languageId":"silverwave","version":1,"text":"  s(\"bd\")"}}}"#;
    let hover = r#"{"jsonrpc":"2.0","id":30,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///space.sw"},"position":{"line":0,"character":1}}}"#;
    let input = format!(
        "{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(hover),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("hover-whitespace stream ends Ok");
    let body = body_with(&bodies, "\"id\":30");
    assert!(
        body.contains("SilverWave document `file:///space.sw`"),
        "{body}"
    );
}

#[test]
fn hover_utf8_vs_utf16_positions_and_ranges() {
    let doc = "s(\"🌀bd\")";
    // JSON body carries the astral character as raw UTF-8.
    let did_open = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"file:///uni.sw\",\"languageId\":\"silverwave\",\"version\":1,\"text\":{doc:?}}}}}}}"
    );
    // UTF-16 (default): line is 9 units; `b` is at character 5.
    let hover16 = r#"{"jsonrpc":"2.0","id":40,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///uni.sw"},"position":{"line":0,"character":5}}}"#;
    let input16 = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(&did_open),
        frame(hover16),
        frame(hover16),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input16);
    result.expect("utf16 hover stream ends Ok");
    let h16 = body_with(&bodies, "\"id\":40");
    assert!(
        h16.contains("\"end\":{\"line\":0,\"character\":9}"),
        "{h16}"
    );
    assert!(h16.contains("`bd`"), "{h16}");

    // UTF-8: line is 11 bytes; `b` is at byte 7, byte 4 splits the
    // astral character and must fall back gracefully.
    let init8 = initialize_body(r#""capabilities":{"positionEncodings":["utf-8"]}"#);
    let hover8 = r#"{"jsonrpc":"2.0","id":41,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///uni.sw"},"position":{"line":0,"character":7}}}"#;
    let hover8_split = r#"{"jsonrpc":"2.0","id":42,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///uni.sw"},"position":{"line":0,"character":4}}}"#;
    let input8 = format!(
        "{}{}{}{}{}{}",
        frame(&init8),
        frame(&did_open),
        frame(hover8),
        frame(hover8_split),
        frame(hover8),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input8);
    result.expect("utf8 hover stream ends Ok");
    let h8 = body_with(&bodies, "\"id\":41");
    assert!(h8.contains("\"end\":{\"line\":0,\"character\":11}"), "{h8}");
    assert!(h8.contains("`bd`"), "{h8}");
    assert!(body_with(&bodies, "\"id\":42").contains("contents"));
}

#[test]
fn eval_range_alias_null_range_and_notification_forms() {
    // Valid range: only line 0 is evaluated.
    let ranged = r#"{"jsonrpc":"2.0","id":50,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"bd\")\nnote(\"c4\")","version":3,"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":7}}}}"#;
    // Alias method with an explicit null range evaluates the buffer.
    let alias_null = r#"{"jsonrpc":"2.0","id":51,"method":"textDocument/eval","params":{"uri":"file:///live.sw","text":"s(\"bd\")","version":4,"range":null}}"#;
    // Notification form: notifications + diagnostics, no response.
    let notif = r#"{"jsonrpc":"2.0","method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"sd\")","version":5}}"#;
    // Malformed/incomplete range degrades to a full-buffer eval.
    let bad_range_shape = r#"{"jsonrpc":"2.0","id":52,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"hh\")","version":6,"range":{"start":{}}}}"#;
    let input = format!(
        "{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(ranged),
        frame(alias_null),
        frame(notif),
        frame(bad_range_shape),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("eval-forms stream ends Ok");
    let joined = bodies.join("\n");
    // init(1) + ranged(4+1) + alias(4+1) + notif(4) + bad-shape(4+1).
    assert_eq!(bodies.len(), 20, "{bodies:?}");
    let resp50 = body_with(&bodies, "\"id\":50");
    assert!(resp50.contains("\"version\":3"), "{resp50}");
    assert!(joined.contains("\"id\":51"), "{joined}");
    assert!(joined.contains("\"id\":52"), "{joined}");
    // The ranged flash covers exactly the requested line-0 span.
    assert!(
        joined.contains(
            "\"range\":{\"start\":{\"line\":0,\"character\":0},\"end\":{\"line\":0,\"character\":7}}"
        ),
        "{joined}"
    );
}

#[test]
fn eval_falls_back_to_stored_document_and_defaults() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///stored.sw","languageId":"silverwave","version":8,"text":"s(\"bd\")"}}}"#;
    let eval_bare = r#"{"jsonrpc":"2.0","id":60,"method":"silverwave/eval","params":{}}"#;
    let input = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(eval_bare),
        frame(EXIT),
        ""
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("stored-document eval ends Ok");
    let resp = body_with(&bodies, "\"id\":60");
    assert!(resp.contains("\"uri\":\"file:///stored.sw\""), "{resp}");
    assert!(resp.contains("\"version\":8"), "{resp}");

    // No stored document at all: uri falls back to the server's last
    // uri and text to empty, which the engine rejects as an empty
    // buffer; the diagnostics are still published for the fallback uri.
    let input = format!("{}{}{}", frame(INITIALIZE), frame(eval_bare), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("default-document eval ends Ok");
    let resp = body_with(&bodies, "\"id\":60");
    assert!(resp.contains("cannot evaluate empty buffer"), "{resp}");
    let joined = bodies.join("\n");
    assert!(joined.contains("\"uri\":\"file:///sketch.sw\""), "{joined}");
}

#[test]
fn eval_errors_with_and_without_id_publish_diagnostics_and_respond() {
    // Out-of-range range (protocol error, no span) with an id.
    let bad_range = r#"{"jsonrpc":"2.0","id":70,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"bd\")","version":2,"range":{"start":{"line":9,"character":0},"end":{"line":9,"character":1}}}}"#;
    // End before start (protocol error) as a notification.
    let reversed = r#"{"jsonrpc":"2.0","method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"bd\")","version":3,"range":{"start":{"line":0,"character":5},"end":{"line":0,"character":2}}}}"#;
    // Syntactically invalid code with an id (parse error).
    let bad_code = r#"{"jsonrpc":"2.0","id":71,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s((bd","version":4}}"#;
    let input = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(bad_range),
        frame(reversed),
        frame(bad_code),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("eval-error stream ends Ok");
    let joined = bodies.join("\n");
    // init(1) + diag+error(2) + diag-only(1) + diag+error(2).
    assert_eq!(bodies.len(), 6, "{bodies:?}");
    let err70 = body_with(&bodies, "\"id\":70");
    assert!(err70.contains("\"error\""), "{err70}");
    assert!(err70.contains("-32602"), "{err70}");
    assert!(err70.contains("out of range"), "{err70}");
    assert!(
        body_with(&bodies, "\"id\":71").contains("\"error\""),
        "{joined}"
    );
    // Both error diagnostics carry severity 1 at the zero range fallback.
    assert!(joined.contains("\"severity\":1"), "{joined}");
    assert!(
        joined.contains(
            "\"range\":{\"start\":{\"line\":0,\"character\":0},\"end\":{\"line\":0,\"character\":0}}"
        ),
        "{joined}"
    );
}

#[test]
fn eval_uri_and_text_string_escapes_round_trip() {
    // Every simple JSON escape inside the uri: \\ \/ \n \r \t \b \f.
    // The decoded uri is echoed back through the JSON escaper, so the
    // outbound bodies must contain the re-escaped spellings.
    let eval = r#"{"jsonrpc":"2.0","id":80,"method":"silverwave/eval","params":{"uri":"file:///esc\\aped\/tab\tcr\rnl\nbs\bf\f.sw","text":"s(\"bd\")","version":2}}"#;
    let input = format!("{}{}{}", frame(INITIALIZE), frame(eval), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("escape eval ends Ok");
    let joined = bodies.join("\n");
    assert!(joined.contains(r"esc\\aped"), "{joined}");
    assert!(joined.contains(r"tab\tcr\rnl\n"), "{joined}");
    assert!(joined.contains(r"bs\bf\f"), "{joined}");
    assert!(body_with(&bodies, "\"id\":80").contains("\"version\":2"));
}

#[test]
fn unicode_and_unknown_escapes_in_string_fields() {
    // \u0041 -> 'A'; \uD800 (lone surrogate) -> U+FFFD; \q -> 'q'.
    let valid = r#"{"jsonrpc":"2.0","id":81,"method":"silverwave/eval","params":{"uri":"file:///\u0041.sw","text":"s(\"bd\")","version":1}}"#;
    let surrogate = r#"{"jsonrpc":"2.0","id":82,"method":"silverwave/eval","params":{"uri":"file:///\uD800.sw","text":"s(\"bd\")","version":1}}"#;
    let unknown = r#"{"jsonrpc":"2.0","id":83,"method":"silverwave/eval","params":{"uri":"file:///\q\z.sw","text":"s(\"bd\")","version":1}}"#;
    let input = format!(
        "{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(valid),
        frame(surrogate),
        frame(unknown),
        frame(EXIT),
        ""
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("unicode-escape evals end Ok");
    let joined = bodies.join("\n");
    assert!(joined.contains("file:///A.sw"), "{joined}");
    assert!(joined.contains("file:///\u{FFFD}.sw"), "{joined}");
    assert!(joined.contains("file:///qz.sw"), "{joined}");
}

#[test]
fn unterminated_and_trailing_backslash_strings_degrade_to_missing() {
    // Unterminated uri string at end of body -> uri is None -> silent.
    let unterminated = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///x.sw"#;
    // Body ends immediately after a backslash escape introducer.
    let mut trailing_backslash = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///y\\"#;
    trailing_backslash = trailing_backslash.trim_end_matches('\\');
    let mut trailing = trailing_backslash.to_string();
    trailing.push('\\');
    let input = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(unterminated),
        frame(&trailing),
        frame(EXIT),
        ""
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("unterminated-string stream ends Ok");
    assert_eq!(bodies.len(), 1, "only initialize answered: {bodies:?}");
}

#[test]
fn string_value_equal_to_key_does_not_shadow_real_keys() {
    // The naive key search must skip `"uri"`/`"text"` appearing as
    // string *values* (followed by a comma, not a colon).
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"languageId":"uri","note":"text","uri":"file:///live.sw","version":1,"text":"s(\"bd\")"}}}"#;
    let hover = r#"{"jsonrpc":"2.0","id":90,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///live.sw"},"position":{"line":0,"character":3}}}"#;
    // Same trick for the id search: `"id"` as a param value precedes
    // the real top-level id in the raw body.
    let unknown = r#"{"jsonrpc":"2.0","method":"wat/nope","params":{"x":"id"},"id":77}"#;
    let input = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(hover),
        frame(unknown),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("value-equals-key stream ends Ok");
    assert!(body_with(&bodies, "\"id\":90").contains("bd"));
    let err = body_with(&bodies, "\"id\":77");
    assert!(err.contains("-32601"), "{err}");
}

#[test]
fn halt_with_explicit_and_fallback_uri_request_and_notification() {
    let eval = r#"{"jsonrpc":"2.0","id":95,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"bd\")","version":6}}"#;
    let halt_req = r#"{"jsonrpc":"2.0","id":96,"method":"silverwave/halt","params":{"uri":"file:///explicit.sw"}}"#;
    let halt_bare_req = r#"{"jsonrpc":"2.0","id":97,"method":"silverwave/halt","params":{}}"#;
    let halt_notif = r#"{"jsonrpc":"2.0","method":"silverwave/halt","params":{}}"#;
    let input = format!(
        "{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(eval),
        frame(halt_req),
        frame(halt_bare_req),
        frame(halt_notif),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("halt stream ends Ok");
    let joined = bodies.join("\n");
    assert_eq!(
        bodies.iter().filter(|b| b.contains("\"spans\":[]")).count(),
        3,
        "{bodies:?}"
    );
    assert!(
        joined.contains("\"uri\":\"file:///explicit.sw\""),
        "{joined}"
    );
    // Bare halt falls back to the last evaluated uri.
    assert!(
        joined.contains("\"uri\":\"file:///live.sw\",\"version\":6,\"spans\":[]"),
        "{joined}"
    );
    assert!(body_with(&bodies, "\"id\":96").contains("\"result\":null"));
    assert!(body_with(&bodies, "\"id\":97").contains("\"result\":null"));
}

#[test]
fn update_widget_known_unknown_key_variants_and_notification() {
    let eval = r#"{"jsonrpc":"2.0","id":100,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"s(\"bd\").gain(slider(0.5, 0, 1, 0.1))","version":2}}"#;
    let upd = r#"{"jsonrpc":"2.0","id":101,"method":"silverwave/updateWidget","params":{"uri":"file:///live.sw","widgetId":1,"value":0.8}}"#;
    let upd_snake = r#"{"jsonrpc":"2.0","id":102,"method":"silverwave/updateWidget","params":{"widget_id":1,"value":0.6}}"#;
    let upd_camel = r#"{"jsonrpc":"2.0","method":"silverwave/updateWidget","params":{"widgetID":1,"value":0.4}}"#;
    let upd_unknown = r#"{"jsonrpc":"2.0","id":103,"method":"silverwave/updateWidget","params":{"uri":"file:///live.sw","widgetId":999,"value":0.9}}"#;
    let upd_negative = r#"{"jsonrpc":"2.0","id":104,"method":"silverwave/updateWidget","params":{"widgetId":-5,"value":0.9}}"#;
    let upd_missing =
        r#"{"jsonrpc":"2.0","id":105,"method":"silverwave/updateWidget","params":{"value":0.9}}"#;
    let input = format!(
        "{}{}{}{}{}{}{}{}{}",
        frame(INITIALIZE),
        frame(eval),
        frame(upd),
        frame(upd_snake),
        frame(upd_camel),
        frame(upd_unknown),
        frame(upd_negative),
        frame(upd_missing),
        frame(EXIT)
    );
    let (result, bodies, _raw) = run(&input);
    result.expect("updateWidget stream ends Ok");
    let joined = bodies.join("\n");
    // The eval decorations themselves serialize the slider widget.
    assert!(
        joined.contains("\"widgets\":[{\"id\":1,\"value\":0.5"),
        "{joined}"
    );
    assert!(body_with(&bodies, "\"id\":101").contains("\"result\":null"));
    assert!(joined.contains("\"value\":0.8"), "{joined}");
    assert!(joined.contains("\"value\":0.6"), "{joined}");
    assert!(joined.contains("\"value\":0.4"), "{joined}");
    let err = body_with(&bodies, "\"id\":103");
    assert!(err.contains("-32602"), "{err}");
    assert!(err.contains("unknown widget id 999"), "{err}");
    assert!(body_with(&bodies, "\"id\":104").contains("unknown widget id 0"));
    assert!(body_with(&bodies, "\"id\":105").contains("unknown widget id 0"));
}

fn temp_export_path(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "silverwave_lsp_stdio_{}_{}.out",
        std::process::id(),
        tag
    ));
    let _ = std::fs::remove_file(&path);
    path
}

fn export_body(id: u32, extra_params: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"silverwave/exportAudio\",\"params\":{{{extra_params}}}}}"
    )
}

#[test]
fn export_audio_all_formats_path_keys_and_defaults() {
    let wav_default = temp_export_path("wav_default");
    let wav24 = temp_export_path("wav24");
    let float32 = temp_export_path("float32");
    let flac = temp_export_path("flac");
    let unknown_fmt = temp_export_path("unknown_fmt");
    let no_cycles = temp_export_path("no_cycles");
    let paths_out = [
        wav_default.clone(),
        wav24.clone(),
        float32.clone(),
        flac.clone(),
        unknown_fmt.clone(),
        no_cycles.clone(),
    ];
    let reqs = [
        // Default format arm (missing format): `outputPath` key.
        export_body(
            110,
            &format!(
                "\"uri\":\"file:///live.sw\",\"cycles\":0.25,\"outputPath\":{}",
                json_string(&wav_default)
            ),
        ),
        // 24-bit WAV via mixed-case name, `output_path` key.
        export_body(
            111,
            &format!(
                "\"uri\":\"file:///live.sw\",\"format\":\"WAV-PCM24\",\"cycles\":0.25,\"output_path\":{}",
                json_string(&wav24)
            ),
        ),
        // Float32 WAV, `path` key.
        export_body(
            112,
            &format!(
                "\"format\":\"float32\",\"cycles\":0.25,\"path\":{}",
                json_string(&float32)
            ),
        ),
        // FLAC via short name.
        export_body(
            113,
            &format!(
                "\"format\":\"flac\",\"cycles\":0.25,\"outputPath\":{}",
                json_string(&flac)
            ),
        ),
        // Unknown format string degrades to PCM16 WAV.
        export_body(
            114,
            &format!(
                "\"format\":\"banana\",\"cycles\":0.25,\"outputPath\":{}",
                json_string(&unknown_fmt)
            ),
        ),
        // Missing cycles defaults to 1.0.
        export_body(115, &format!("\"outputPath\":{}", json_string(&no_cycles))),
    ];
    let mut input = frame(INITIALIZE);
    for req in &reqs {
        input.push_str(&frame(req));
    }
    // One notification-form export (no id): writes the file, no reply.
    let notif_path = temp_export_path("notif");
    let notif = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"silverwave/exportAudio\",\"params\":{{\"cycles\":0.25,\"outputPath\":{}}}}}",
        json_string(&notif_path)
    );
    input.push_str(&frame(&notif));
    input.push_str(&frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("export stream ends Ok");
    for id in [110, 111, 112, 113, 114, 115] {
        let resp = body_with(&bodies, &format!("\"id\":{id}"));
        assert!(resp.contains("\"result\":null"), "{resp}");
    }
    for path in &paths_out {
        let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        assert!(!bytes.is_empty(), "{path:?}");
    }
    assert!(std::fs::read(&wav_default).unwrap().starts_with(b"RIFF"));
    assert!(std::fs::read(&wav24).unwrap().starts_with(b"RIFF"));
    assert!(std::fs::read(&float32).unwrap().starts_with(b"RIFF"));
    assert!(std::fs::read(&unknown_fmt).unwrap().starts_with(b"RIFF"));
    assert!(std::fs::read(&flac).unwrap().starts_with(b"fLaC"));
    assert!(notif_path.exists(), "notification export wrote its file");
    for path in paths_out.iter().chain(std::iter::once(&notif_path)) {
        let _ = std::fs::remove_file(path);
    }
}

fn json_string(path: &std::path::Path) -> String {
    format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\"))
}

#[test]
fn export_audio_empty_unwritable_and_invalid_cycles_are_errors() {
    let missing_dir = std::env::temp_dir().join("silverwave_lsp_stdio_no_such_dir");
    let _ = std::fs::remove_dir_all(&missing_dir);
    let unwritable = missing_dir.join("out.wav");
    let ok_path = temp_export_path("bad_cycles");
    let reqs = [
        export_body(120, "\"outputPath\":\"\""),
        export_body(121, "\"outputPath\":\"   \""),
        export_body(122, "\"cycles\":0.25"),
        export_body(
            123,
            &format!("\"cycles\":0,\"outputPath\":{}", json_string(&ok_path)),
        ),
        export_body(
            124,
            &format!("\"cycles\":-1,\"outputPath\":{}", json_string(&ok_path)),
        ),
        export_body(
            125,
            &format!(
                "\"cycles\":0.25,\"outputPath\":{}",
                json_string(&unwritable)
            ),
        ),
    ];
    // Notification-form empty-path export still yields a null-id error.
    let notif = r#"{"jsonrpc":"2.0","method":"silverwave/exportAudio","params":{"outputPath":""}}"#;
    let mut input = frame(INITIALIZE);
    for req in &reqs {
        input.push_str(&frame(req));
    }
    input.push_str(&frame(notif));
    input.push_str(&frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("export-error stream ends Ok");
    for id in [120, 121, 122] {
        let err = body_with(&bodies, &format!("\"id\":{id}"));
        assert!(err.contains("output_path must not be empty"), "{err}");
        assert!(err.contains("-32602"), "{err}");
    }
    for id in [123, 124] {
        let err = body_with(&bodies, &format!("\"id\":{id}"));
        assert!(err.contains("\"error\""), "{err}");
        assert!(err.contains("-32602"), "{err}");
    }
    let err125 = body_with(&bodies, "\"id\":125");
    assert!(
        err125.contains("failed to write audio export to"),
        "{err125}"
    );
    let null_err = bodies
        .iter()
        .find(|b| b.contains("\"id\":null") && b.contains("output_path"))
        .expect("notification export error carries null id");
    assert!(null_err.contains("\"error\""), "{null_err}");
    assert!(!ok_path.exists(), "invalid cycles must not write a file");
    assert!(!unwritable.exists());
}

#[test]
fn eval_with_slider_anchor_metadata_and_markcss_serializes_decorations() {
    // One document exercising widget + anchor + metadata +
    // markcss-highlight serialization in a single eval. The _scope /
    // _spectrum anchors render no frame (the engine owns no AudioTap),
    // while pianoroll/spiral/pitchwheel emit real draw commands.
    let text_lines = [
        "// @title My Sketch",
        "// @by Tester",
        "// @genre Techno",
        "// @license MIT",
        "// @details A test sketch",
        "// @mood energetic",
        "note(\"c4 e4\").gain(slider(0.5, 0, 1, 0.1)).markcss(\"background: red; color: blue; text-decoration: underline\")",
        "note(\"c4 e4\")._pianoroll()",
        "note(\"c4 e4\")._spiral()",
        "note(\"c4 e4\")._pitchwheel()",
        "s(\"bd\")._scope()",
        "s(\"bd\")._spectrum()",
    ];
    // Build the JSON text value with Rust's Debug escaping, which is
    // valid JSON string escaping for these ASCII lines.
    let text_json = format!("{:?}", text_lines.join("\n"));
    let did_open = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"file:///combo.sw\",\"languageId\":\"silverwave\",\"version\":1,\"text\":{text_json}}}}}}}"
    );
    let input = format!("{}{}{}", frame(INITIALIZE), frame(&did_open), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("combo eval ends Ok");
    let joined = bodies.join("\n");
    // Metadata (including the extra key) is serialized.
    assert!(joined.contains("\"title\":\"My Sketch\""), "{joined}");
    assert!(joined.contains("\"by\":\"Tester\""), "{joined}");
    assert!(joined.contains("\"genre\":\"Techno\""), "{joined}");
    assert!(joined.contains("\"license\":\"MIT\""), "{joined}");
    assert!(joined.contains("\"details\":\"A test sketch\""), "{joined}");
    assert!(joined.contains("[\"mood\",\"energetic\"]"), "{joined}");
    // Slider widget descriptor.
    assert!(
        joined.contains("\"widgets\":[{\"id\":1,\"value\":0.5"),
        "{joined}"
    );
    assert!(joined.contains("\"min\":0"), "{joined}");
    // Inline anchors (all five kinds present in decorations).
    assert!(joined.contains("\"inlineVizAnchors\":["), "{joined}");
    assert!(joined.contains("\"vizKind\":\"Pianoroll\""), "{joined}");
    assert!(joined.contains("\"vizKind\":\"Spiral\""), "{joined}");
    assert!(joined.contains("\"vizKind\":\"Pitchwheel\""), "{joined}");
    assert!(joined.contains("\"kind\":\"Scope\""), "{joined}");
    assert!(joined.contains("\"kind\":\"Spectrum\""), "{joined}");
    // Real rendered frames for pianoroll/spiral/pitchwheel.
    assert!(
        joined.contains("\"method\":\"silverwave/vizFrameReady\""),
        "{joined}"
    );
    assert!(joined.contains("\"type\":\"FillRect\""), "{joined}");
    assert!(joined.contains("\"type\":\"Line\""), "{joined}");
    assert!(joined.contains("\"type\":\"Arc\""), "{joined}");
    assert!(joined.contains("\"type\":\"Circle\""), "{joined}");
    assert!(joined.contains("\"kind\":\"Inline\""), "{joined}");
    assert_eq!(
        bodies
            .iter()
            .filter(|b| b.contains("silverwave/vizFrameReady"))
            .count(),
        3,
        "scope/spectrum anchors emit no frame: {bodies:?}"
    );
    assert!(joined.contains("\"diagnostics\":[]"), "{joined}");
}

#[test]
fn punchcard_anchor_emits_frame_via_stdio() {
    let eval = r#"{"jsonrpc":"2.0","id":130,"method":"silverwave/eval","params":{"uri":"file:///live.sw","text":"note(\"c4 e4\")._punchcard()","version":1}}"#;
    let input = format!("{}{}{}", frame(INITIALIZE), frame(eval), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("punchcard eval ends Ok");
    let joined = bodies.join("\n");
    assert!(joined.contains("\"vizKind\":\"Punchcard\""), "{joined}");
    assert!(joined.contains("silverwave/vizFrameReady"), "{joined}");
}

#[test]
fn lsp_error_display_source_and_from_conversions() {
    let io_err = SilverWaveLspError::Io(std::io::Error::other("boom"));
    assert_eq!(format!("{io_err}"), "stdio transport I/O error: boom");
    assert!(io_err.source().is_some());
    let io_src = io_err.source().expect("io source present");
    assert_eq!(format!("{io_src}"), "boom");

    let framing = SilverWaveLspError::InvalidFraming("bad frame".to_string());
    assert_eq!(format!("{framing}"), "invalid LSP framing: bad frame");
    assert!(framing.source().is_none());

    let message = SilverWaveLspError::InvalidMessage("bad body".to_string());
    assert_eq!(format!("{message}"), "invalid LSP message: bad body");
    assert!(message.source().is_none());

    let protocol = SilverWaveLspError::Protocol {
        code: -32602,
        message: "bad params".to_string(),
    };
    assert_eq!(
        format!("{protocol}"),
        "LSP protocol error -32602: bad params"
    );
    assert!(protocol.source().is_none());

    // From<io::Error> wraps as Io.
    let from_io: SilverWaveLspError = std::io::Error::new(ErrorKind::BrokenPipe, "pipe").into();
    assert!(matches!(from_io, SilverWaveLspError::Io(ref e) if e.kind() == ErrorKind::BrokenPipe));

    // From<ReplError>: ProtocolError keeps its code; every other
    // variant maps to -32602 with the message preserved verbatim.
    let cases: Vec<(ReplError, i32, &str)> = vec![
        (
            ReplError::ProtocolError {
                code: -32601,
                message: "proto".to_string(),
            },
            -32601,
            "proto",
        ),
        (
            ReplError::ParseError {
                message: "parse".to_string(),
                span: None,
            },
            -32602,
            "parse",
        ),
        (
            ReplError::EvalError {
                message: "eval".to_string(),
                span: None,
            },
            -32602,
            "eval",
        ),
        (
            ReplError::AudioBackendError {
                message: "audio".to_string(),
            },
            -32602,
            "audio",
        ),
        (
            ReplError::ExportError {
                message: "export".to_string(),
            },
            -32602,
            "export",
        ),
        (
            ReplError::ShareDecodeError {
                message: "share".to_string(),
            },
            -32602,
            "share",
        ),
    ];
    for (repl_err, code, needle) in cases {
        let converted = SilverWaveLspError::from(repl_err);
        assert!(
            matches!(converted, SilverWaveLspError::Protocol { code: c, ref message } if c == code && message == needle),
            "{converted:?} expected code {code} message {needle}"
        );
    }
}

// ---------------------------------------------------------------------
// Serializer coverage for branches `serve_stdio` cannot reach (moved
// from the former in-src `#[cfg(test)]` module; helpers are exposed
// `#[doc(hidden)] pub`): the engine renders anchors with default
// options, owns no `AudioTap`, and `handle_request` only ever
// constructs `Inline` viz targets.
// ---------------------------------------------------------------------

/// Serializer tests for branches `serve_stdio` cannot reach:
/// the engine renders anchors with default options (transparent
/// pianoroll background, no strokes/labels), owns no `AudioTap`
/// (scope/spectrum frames are empty), and `handle_request` only
/// ever constructs `Inline` viz targets. The JSON serializers are
/// exhaustive over the public `DrawCmd`/`VizTarget` enums, so each
/// variant is exercised here with a concrete expected spelling.
#[test]
fn json_num_maps_non_finite_to_zero() {
    assert_eq!(lsp_json_num(1.5), "1.5");
    assert_eq!(lsp_json_num(0.0), "0");
    assert_eq!(lsp_json_num(f64::INFINITY), "0");
    assert_eq!(lsp_json_num(f64::NEG_INFINITY), "0");
    assert_eq!(lsp_json_num(f64::NAN), "0");
}

#[test]
fn draw_cmd_json_covers_every_variant() {
    let color = RgbaColor::new(1, 2, 3, 255);
    let cmds = [
        DrawCmd::Clear { color },
        DrawCmd::FillRect {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
            color,
        },
        DrawCmd::StrokeRect {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
            thickness: 1.5,
            color,
        },
        DrawCmd::Line {
            x1: 0.0,
            y1: 1.0,
            x2: 2.0,
            y2: 3.0,
            thickness: 2.0,
            cap: LineCap::Round,
            color,
        },
        DrawCmd::Polyline {
            points: vec![(1.0, 2.0), (3.0, 4.0)],
            thickness: 2.5,
            cap: LineCap::Square,
            color,
            closed: true,
        },
        DrawCmd::Circle {
            cx: 5.0,
            cy: 6.0,
            radius: 7.0,
            fill: Some(color),
            stroke: Some((1.0, color)),
        },
        DrawCmd::Circle {
            cx: 5.0,
            cy: 6.0,
            radius: 7.0,
            fill: None,
            stroke: None,
        },
        DrawCmd::Arc {
            cx: 5.0,
            cy: 6.0,
            radius: 7.0,
            start_rad: 0.0,
            end_rad: 1.0,
            thickness: 2.0,
            cap: LineCap::Butt,
            color,
        },
        DrawCmd::Text {
            x: 1.0,
            y: 2.0,
            content: "hi \"x\"".to_string(),
            font_family: "monospace".to_string(),
            size_px: 10.0,
            color,
        },
    ];
    let rendered: Vec<String> = cmds.iter().map(lsp_draw_cmd_json).collect();
    let joined = rendered.join("\n");
    for needle in [
        "\"type\":\"Clear\"",
        "\"type\":\"FillRect\"",
        "\"type\":\"StrokeRect\"",
        "\"type\":\"Line\"",
        "\"type\":\"Polyline\"",
        "\"type\":\"Circle\"",
        "\"type\":\"Arc\"",
        "\"type\":\"Text\"",
        "\"color\":\"#010203\"",
        "\"points\":[[1,2],[3,4]]",
        "\"closed\":true",
        "\"stroke\":{\"width\":1,\"color\":\"#010203\"}",
        "\"stroke\":null",
        "hi \\\"x\\\"",
        "\"cap\":\"Round\"",
    ] {
        assert!(joined.contains(needle), "missing {needle} in {joined}");
    }
}

#[test]
fn notification_json_covers_global_viz_target() {
    let color = RgbaColor::new(9, 8, 7, 255);
    let notification = EditorRpcNotification::VizFrameReady {
        target: VizTarget::Global {
            kind: VizKind::Scope,
        },
        commands: vec![
            DrawCmd::Clear { color },
            DrawCmd::Text {
                x: 0.0,
                y: 0.0,
                content: "label".to_string(),
                font_family: "monospace".to_string(),
                size_px: 12.0,
                color,
            },
        ],
    };
    let json = lsp_notification_json(&notification);
    assert!(
        json.contains("\"kind\":\"Global\",\"vizKind\":\"Scope\""),
        "{json}"
    );
    assert!(json.contains("\"type\":\"Clear\""), "{json}");
    assert!(json.contains("\"type\":\"Text\""), "{json}");
    assert!(
        json.starts_with("{\"jsonrpc\":\"2.0\",\"method\":\"silverwave/vizFrameReady\""),
        "{json}"
    );
}

#[test]
fn control_character_in_eval_uri_escapes_as_unicode() {
    // A generic control character (\u0001 in the JSON body) in the uri
    // takes the `\u00XX` arm of the outbound JSON escaper.
    let eval = r#"{"jsonrpc":"2.0","id":120,"method":"silverwave/eval","params":{"uri":"file:///a\u0001b.sw","text":"s(\"bd\")","version":2}}"#;
    let input = format!("{}{}{}", frame(INITIALIZE), frame(eval), frame(EXIT));
    let (result, bodies, _raw) = run(&input);
    result.expect("control-char uri eval ends Ok");
    let resp = body_with(&bodies, "\"id\":120");
    assert!(resp.contains("\\u0001"), "{resp}");
}
