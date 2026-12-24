//! Round-3 per-instantiation gate suite for `silverwave-lsp` (and for
//! the `silverwave-gui` instantiation linked into this crate).
//!
//! The round-3 lcov reports `lsp/src/lib.rs` with every physical line
//! hit somewhere (DA misses = 0) but 2 gate-counted misses. The
//! snapshot's per-function regions show the segments never executed
//! in this crate's instantiation: the stored-version fallback
//! closure in `didOpen`/`didChange` dispatch (a change that omits
//! `version` for an already-open document), the `didSave` twin, the
//! body-write `?` in `lsp_write_framed_message`, and the `flush()?`
//! in `serve_stdio`. This suite drives each of those through the
//! public stdio transport with purpose-built readers/writers.
//!
//! It also drives every `apply_string_chain` arm that the gui
//! instantiation linked into *this* crate never saw in the snapshot
//! (`fast`/`slow`/`density`/`rev`/`palindrome`/`early`/`late`/
//! `rotL`/`rotR`/`segment`/`linger`/`swing`/`ply`/`degrade`/
//! `degradeBy`/`undegrade`/`step`/`expand`/`pace`) through
//! `silverwave/eval` requests, covering the repl per-instantiation
//! misses for the LSP-linked gui instance (the gui crate's own
//! instance is covered by the gui test suite).

#![forbid(unsafe_code)]

use silverwave_lsp::{SilverWaveLspError, serve_stdio};
use std::io::{Cursor, ErrorKind, Write};

fn frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

const INITIALIZE: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
const EXIT: &str = r#"{"jsonrpc":"2.0","method":"exit"}"#;

fn run(input: &str) -> (Result<(), SilverWaveLspError>, Vec<String>) {
    let mut out: Vec<u8> = Vec::new();
    let result = serve_stdio(Cursor::new(input.as_bytes().to_vec()), &mut out);
    (result, parse_bodies(&out))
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

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[test]
fn did_change_without_version_falls_back_to_stored_version() {
    // The version-fallback closure in didOpen/didChange dispatch
    // (`.or_else(|| self.documents.get(&uri)...)`) only runs when the
    // incoming document omits `version` AND the uri is already open.
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///gate.sw","languageId":"silverwave","version":7,"text":"s(\"bd\")"}}}"#;
    let did_change_no_version = r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///gate.sw"},"contentChanges":[{"text":"s(\"sd\")"}]}}"#;
    let input = format!(
        "{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(did_change_no_version),
        frame(EXIT)
    );
    let (result, bodies) = run(&input);
    result.expect("didChange-without-version stream ends Ok");
    let joined = bodies.join("\n");
    // Both the open and the change decorations carry version 7 (the
    // change had no version of its own and fell back to the stored one).
    assert!(
        joined.matches("\"version\":7").count() >= 2,
        "stored-version fallback not used: {joined}"
    );
}

#[test]
fn did_save_without_version_for_open_document_updates_text() {
    let did_open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///save.sw","languageId":"silverwave","version":3,"text":"s(\"bd\")"}}}"#;
    let did_save_no_version = r#"{"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":"file:///save.sw"},"text":"s(\"hh\")"}}"#;
    let hover = r#"{"jsonrpc":"2.0","id":9,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///save.sw"},"position":{"line":0,"character":3}}}"#;
    let input = format!(
        "{}{}{}{}{}",
        frame(INITIALIZE),
        frame(did_open),
        frame(did_save_no_version),
        frame(hover),
        frame(EXIT)
    );
    let (result, bodies) = run(&input);
    result.expect("didSave-without-version stream ends Ok");
    let hover_body = bodies
        .iter()
        .find(|b| b.contains("\"id\":9"))
        .expect("hover response present");
    assert!(hover_body.contains("hh"), "{hover_body}");
}

/// Writer whose writes succeed but whose flush always fails (drives
/// the `writer.flush()?` arm at the end of each `serve_stdio` loop
/// iteration — a plain Vec writer can never fail there).
struct FlushFailWriter;

impl Write for FlushFailWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::new(ErrorKind::BrokenPipe, "flush boom"))
    }
}

/// Writer that accepts the header `write_all` and fails the body
/// `write_all` (drives the second `?` in `lsp_write_framed_message`).
struct FailOnSecondWrite {
    writes: usize,
}

impl Write for FailOnSecondWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writes += 1;
        if self.writes == 1 {
            Ok(buf.len())
        } else {
            Err(std::io::Error::new(ErrorKind::BrokenPipe, "body boom"))
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn flush_failure_is_an_io_error() {
    let result = serve_stdio(Cursor::new(frame(INITIALIZE).into_bytes()), FlushFailWriter);
    assert!(
        matches!(result, Err(SilverWaveLspError::Io(ref e)) if e.kind() == ErrorKind::BrokenPipe),
        "{result:?}"
    );
}

#[test]
fn body_write_failure_is_an_io_error() {
    let result = serve_stdio(
        Cursor::new(frame(INITIALIZE).into_bytes()),
        FailOnSecondWrite { writes: 0 },
    );
    assert!(
        matches!(result, Err(SilverWaveLspError::Io(ref e)) if e.kind() == ErrorKind::BrokenPipe),
        "{result:?}"
    );
}

#[test]
fn eval_drives_every_string_chain_arm_through_lsp() {
    // Each chain arm of the LSP-linked gui `apply_string_chain`
    // instantiation, in valid form, plus two invalid-argument forms.
    let codes = [
        r#"s("bd sd").fast(2)"#,
        r#"s("bd sd").slow(2)"#,
        r#"s("bd sd").density(2)"#,
        r#"s("bd sd").rev()"#,
        r#"s("bd sd").palindrome()"#,
        r#"s("bd sd").early(0.25)"#,
        r#"s("bd sd").late(0.25)"#,
        r#"s("bd sd").rotL(0.25)"#,
        r#"s("bd sd").rotR(0.25)"#,
        r#"s("bd sd").segment(2)"#,
        r#"s("bd sd").linger(0.5)"#,
        r#"s("bd sd").swing(2)"#,
        r#"s("bd sd").ply(2)"#,
        r#"s("bd sd").degrade()"#,
        r#"s("bd sd").degradeBy(0.5)"#,
        r#"s("bd sd").undegrade()"#,
        r#"s("bd sd").step(2)"#,
        r#"s("bd sd").expand(2)"#,
        r#"s("bd sd").pace(2)"#,
        r#"s("bd sd").fast(abc)"#,
        r#"s("bd sd").slow(abc)"#,
    ];
    let mut input = frame(INITIALIZE);
    for (i, code) in codes.iter().enumerate() {
        let id = 100 + i as u32;
        let body = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"silverwave/eval\",\"params\":{{\"uri\":\"file:///gate.sw\",\"text\":{},\"version\":{id}}}}}",
            json_escape(code)
        );
        input.push_str(&frame(&body));
    }
    input.push_str(&frame(EXIT));
    let (result, bodies) = run(&input);
    result.expect("chain-arm eval stream ends Ok");
    for (i, code) in codes.iter().enumerate() {
        let id = 100 + i as u32;
        let needle = format!("\"id\":{id}");
        let resp = bodies
            .iter()
            .find(|b| b.contains(&needle))
            .unwrap_or_else(|| panic!("no response for {code} (id {id}): {bodies:?}"));
        assert!(
            !resp.contains("\"error\""),
            "{code} (id {id}) errored: {resp}"
        );
    }
}
