//! `silverwave-lsp` — Unified Editor Protocol & JSON-RPC 2.0 Daemon for Neovim (`vim-tidal`),
//! VSCode (`vscode-tidalcycles`), Emacs (`tidal.el`), and Pulsar (`pulsar-tidalcycles`)
//! (`05-SPEC` §2.3 & §5.5, `LSP-01`, `LSP-02`).

#![forbid(unsafe_code)]

use silverwave_gui::{
    ActiveHighlight, ByteSpan, DocMetadata, InlineVizAnchor, LspPosition, LspRange, ReplEngine,
    ReplError, Utf16Span, WidgetDescriptor, WidgetId,
};
use silverwave_viz::{AudioExportFormat, DrawCmd, RgbaColor, VizTarget};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::time::Instant;

/// Negotiated LSP position encoding (`UTF-16` default for VSCode/Pulsar, `UTF-8` for Neovim/Emacs — `LSP-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionEncoding {
    Utf16,
    Utf8,
}

/// Incoming JSON-RPC 2.0 editor request (`05-SPEC` §2.3, `LSP-01`, `LSP-02`).
#[derive(Debug, Clone, PartialEq)]
pub enum EditorRpcRequest {
    Eval {
        uri: String,
        text: String,
        range: Option<LspRange>,
        version: i32,
    },
    Halt {
        uri: Option<String>,
    },
    UpdateWidget {
        uri: String,
        widget_id: WidgetId,
        value: f64,
    },
    ExportAudio {
        uri: String,
        format: AudioExportFormat,
        cycles: f64,
        output_path: String,
    },
}

/// Outbound JSON-RPC 2.0 notification pushed to the editor client (`05-SPEC` §2.3, `LSP-01`, `LSP-02`).
#[derive(Debug, Clone, PartialEq)]
pub enum EditorRpcNotification {
    ActiveHighlights {
        uri: String,
        version: i32,
        spans: Vec<ActiveHighlight>,
    },
    DocumentDecorations {
        uri: String,
        version: i32,
        widgets: Vec<WidgetDescriptor>,
        inline_viz_anchors: Vec<InlineVizAnchor>,
        metadata: DocMetadata,
    },
    EvalFlash {
        uri: String,
        range: LspRange,
        duration_ms: u32,
    },
    VizFrameReady {
        target: VizTarget,
        commands: Vec<DrawCmd>,
    },
}

/// Headless LSP / JSON-RPC 2.0 server state machine (`LSP-01`, `LSP-02`).
#[derive(Debug, Clone)]
pub struct SilverWaveLspServer {
    pub encoding: PositionEncoding,
    pub engine: ReplEngine,
    pub last_uri: String,
    pub last_version: i32,
    /// Wall-clock instant of the previous `handle_request` call. The
    /// eval/render paths advance the engine clock by the elapsed
    /// wall time since this instant (the server owns no frame loop,
    /// unlike the desktop frontend), then re-stamp it. `None` until
    /// the first request, which never advances the cycle. Tests can
    /// re-stamp it into the past, or call
    /// [`SilverWaveLspServer::advance_cycle`] with an explicit delta,
    /// for fully deterministic clock behaviour.
    pub last_handle_at: Option<Instant>,
}

impl Default for SilverWaveLspServer {
    fn default() -> Self {
        Self::new(PositionEncoding::Utf16)
    }
}

impl SilverWaveLspServer {
    /// Creates a new `SilverWaveLspServer` with the negotiated `PositionEncoding`.
    pub fn new(encoding: PositionEncoding) -> Self {
        Self {
            encoding,
            engine: ReplEngine::new(),
            last_uri: "file:///sketch.sw".to_string(),
            last_version: 1,
            last_handle_at: None,
        }
    }

    /// Explicitly advances the engine clock by `dt_seconds` (only
    /// while playing; see `ReplEngine::advance_cycle`) and re-stamps
    /// the wall-clock so the next request's elapsed-time advance
    /// starts from now. This is the deterministic counterpart to the
    /// automatic elapsed-since-last-handle advance: tests and
    /// embedders with their own clock drive time through here.
    pub fn advance_cycle(&mut self, dt_seconds: f64) -> bool {
        let advanced = self.engine.advance_cycle(dt_seconds);
        self.last_handle_at = Some(Instant::now());
        advanced
    }

    /// Advances the engine clock by the wall time elapsed since the
    /// previous handled request, then re-stamps `last_handle_at`.
    /// The first request after construction only stamps the clock.
    fn advance_clock_to_now(&mut self) -> bool {
        let advanced = match self.last_handle_at {
            Some(previous) => self.engine.advance_cycle(previous.elapsed().as_secs_f64()),
            None => false,
        };
        self.last_handle_at = Some(Instant::now());
        advanced
    }

    /// Processes an `EditorRpcRequest` and returns the ordered list of `EditorRpcNotification`s (`LSP-01`, `LSP-02`).
    pub fn handle_request(
        &mut self,
        request: EditorRpcRequest,
    ) -> Result<Vec<EditorRpcNotification>, ReplError> {
        // The LSP server is request-driven (no frame loop), so wall
        // time since the previous handle is the engine clock tick:
        // advance before eval/render so anchor frames render at the
        // current cycle. No-op on the first request and while halted
        // (`ReplEngine::advance_cycle` guards both conditions).
        self.advance_clock_to_now();
        match request {
            EditorRpcRequest::Eval {
                uri,
                text,
                range,
                version,
            } => {
                // A client-supplied range selects the block to evaluate; it
                // is interpreted in the negotiated encoding and converted
                // to a byte span. Invalid ranges are protocol errors.
                let outcome = match &range {
                    Some(r) => {
                        let span = byte_span_from_lsp_range(&text, *r, self.encoding)?;
                        self.engine.evaluate_block(&text, span)?
                    }
                    None => self.engine.evaluate_buffer(&text)?,
                };
                self.last_uri = uri.clone();
                self.last_version = version;
                let flash_range =
                    lsp_range_from_byte_span(&text, outcome.flash.span, self.encoding)?;
                let mut notifications = vec![
                    EditorRpcNotification::EvalFlash {
                        uri: uri.clone(),
                        range: flash_range,
                        duration_ms: outcome.flash.duration_ms,
                    },
                    EditorRpcNotification::DocumentDecorations {
                        uri: uri.clone(),
                        version,
                        widgets: outcome.widgets.clone(),
                        inline_viz_anchors: outcome.inline_viz_anchors.clone(),
                        metadata: outcome.metadata.clone(),
                    },
                    EditorRpcNotification::ActiveHighlights {
                        uri: uri.clone(),
                        version,
                        spans: self.convert_highlights(),
                    },
                ];
                // Real rendered frames for every inline anchor in the eval.
                let cycle = self.engine.state.cycle;
                for anchor in &outcome.inline_viz_anchors {
                    let commands = self.engine.render_anchor_frame(anchor, cycle);
                    if !commands.is_empty() {
                        notifications.push(EditorRpcNotification::VizFrameReady {
                            target: VizTarget::Inline {
                                id: anchor.id,
                                kind: anchor.kind,
                                anchor_line: anchor.anchor_line,
                            },
                            commands,
                        });
                    }
                }
                Ok(notifications)
            }
            EditorRpcRequest::Halt { uri } => Ok(self.halt_notifications(uri)),
            EditorRpcRequest::UpdateWidget {
                uri,
                widget_id,
                value,
            } => {
                if self.engine.drag_slider(widget_id, value).is_none() {
                    return Err(ReplError::ProtocolError {
                        code: -32602,
                        message: format!("unknown widget id {widget_id} for {uri}"),
                    });
                }
                Ok(vec![EditorRpcNotification::DocumentDecorations {
                    uri,
                    version: self.last_version,
                    widgets: self.engine.state.widgets.clone(),
                    inline_viz_anchors: self.engine.state.inline_viz_anchors.clone(),
                    metadata: self.engine.state.metadata.clone(),
                }])
            }
            EditorRpcRequest::ExportAudio {
                uri: _,
                format,
                cycles,
                output_path,
            } => self.export_audio_to_file(format, cycles, &output_path),
        }
    }

    /// Notifications for a halt. Guarantee: `Halt` is infallible —
    /// `ReplEngine::halt` returns `()` with no error path
    /// (`silverwave-gui/src/repl.rs`), and this helper is the whole
    /// `handle_request(Halt)` arm, so it always succeeds. The stdio
    /// dispatch calls it directly and needs no defensive `Err` arm.
    fn halt_notifications(&mut self, uri: Option<String>) -> Vec<EditorRpcNotification> {
        let target_uri = uri.unwrap_or_else(|| self.last_uri.clone());
        self.engine.halt();
        vec![EditorRpcNotification::ActiveHighlights {
            uri: target_uri,
            version: self.last_version,
            spans: Vec::new(),
        }]
    }

    /// Validates the output path, renders deterministic export bytes via
    /// `ReplEngine::export_audio_bytes` (the same construction
    /// `dispatch_command(ExportAudio)` wraps in `Some(..)`, called directly
    /// so there is no unreachable `None` arm), and writes them to disk.
    fn export_audio_to_file(
        &mut self,
        format: AudioExportFormat,
        cycles: f64,
        output_path: &str,
    ) -> Result<Vec<EditorRpcNotification>, ReplError> {
        if output_path.trim().is_empty() {
            return Err(ReplError::ExportError {
                message: "output_path must not be empty for LSP audio export".to_string(),
            });
        }
        let bytes = self.engine.export_audio_bytes(format, cycles)?;
        std::fs::write(output_path, &bytes).map_err(|e| ReplError::ExportError {
            message: format!("failed to write audio export to {output_path}: {e}"),
        })?;
        Ok(Vec::new())
    }

    /// Active highlights projected into the negotiated encoding: UTF-16
    /// spans verbatim for `Utf16` clients; byte offsets for `Utf8`
    /// clients (Neovim/Emacs), whose `character` units are bytes.
    fn convert_highlights(&self) -> Vec<ActiveHighlight> {
        match self.encoding {
            PositionEncoding::Utf16 => self.engine.state.active_highlights.clone(),
            PositionEncoding::Utf8 => self
                .engine
                .state
                .active_highlights
                .iter()
                .map(|h| ActiveHighlight {
                    span: h.span,
                    utf16_span: Utf16Span::new(h.span.start, h.span.end),
                    style: h.style.clone(),
                })
                .collect(),
        }
    }
}

fn protocol_invalid_params(message: String) -> ReplError {
    ReplError::ProtocolError {
        code: -32602,
        message,
    }
}

/// Splits `text` into (byte_start, line_content_without_eol) per line.
fn line_table(text: &str) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for segment in text.split_inclusive('\n') {
        let mut content = segment.strip_suffix('\n').unwrap_or(segment);
        content = content.strip_suffix('\r').unwrap_or(content);
        lines.push((start, content));
        start += segment.len();
    }
    if text.is_empty() || text.ends_with('\n') {
        lines.push((start, ""));
    }
    lines
}

fn position_to_byte(
    text: &str,
    lines: &[(usize, &str)],
    pos: LspPosition,
    encoding: PositionEncoding,
) -> Result<usize, ReplError> {
    let Some(&(line_start, content)) = lines.get(pos.line as usize) else {
        return Err(protocol_invalid_params(format!(
            "line {} out of range for document with {} lines",
            pos.line,
            lines.len()
        )));
    };
    let character = pos.character as usize;
    let byte_in_line = match encoding {
        PositionEncoding::Utf8 => {
            if character > content.len() {
                return Err(protocol_invalid_params(format!(
                    "character {} out of range for line {} ({} bytes)",
                    pos.character,
                    pos.line,
                    content.len()
                )));
            }
            if !content.is_char_boundary(character) {
                return Err(protocol_invalid_params(format!(
                    "character {} on line {} is not a UTF-8 char boundary",
                    pos.character, pos.line
                )));
            }
            character
        }
        PositionEncoding::Utf16 => {
            let mut units = 0usize;
            let mut found = None;
            for (byte_idx, ch) in content.char_indices() {
                if units == character {
                    found = Some(byte_idx);
                    break;
                }
                units += ch.len_utf16();
                if units > character {
                    return Err(protocol_invalid_params(format!(
                        "character {} on line {} splits a surrogate pair",
                        pos.character, pos.line
                    )));
                }
            }
            match found {
                Some(byte_idx) => byte_idx,
                None if units == character => content.len(),
                None => {
                    return Err(protocol_invalid_params(format!(
                        "character {} out of range for line {} ({} UTF-16 units)",
                        pos.character, pos.line, units
                    )));
                }
            }
        }
    };
    let _ = text;
    Ok(line_start + byte_in_line)
}

/// Converts a client `LspRange` (negotiated encoding) to a buffer
/// `ByteSpan`, rejecting out-of-range lines/characters and mid-surrogate
/// or mid-codepoint positions as `-32602` protocol errors.
pub fn byte_span_from_lsp_range(
    text: &str,
    range: LspRange,
    encoding: PositionEncoding,
) -> Result<ByteSpan, ReplError> {
    let lines = line_table(text);
    let start = position_to_byte(text, &lines, range.start, encoding)?;
    let end = position_to_byte(text, &lines, range.end, encoding)?;
    if end < start {
        return Err(protocol_invalid_params(format!(
            "range end {:?} precedes start {:?}",
            range.end, range.start
        )));
    }
    Ok(ByteSpan::new(start, end))
}

/// Converts a buffer `ByteSpan` to an `LspRange` in the negotiated
/// encoding (UTF-16 code units or UTF-8 bytes per line).
pub fn lsp_range_from_byte_span(
    text: &str,
    span: ByteSpan,
    encoding: PositionEncoding,
) -> Result<LspRange, ReplError> {
    let position = |byte: usize| -> Result<LspPosition, ReplError> {
        if byte > text.len() || !text.is_char_boundary(byte) {
            return Err(protocol_invalid_params(format!(
                "byte offset {byte} is not a char boundary in the document"
            )));
        }
        let prefix = &text[..byte];
        let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
        let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let segment = &prefix[line_start..];
        let character = match encoding {
            PositionEncoding::Utf16 => segment.encode_utf16().count(),
            PositionEncoding::Utf8 => segment.len(),
        };
        Ok(LspPosition {
            line,
            character: character as u32,
        })
    };
    Ok(LspRange {
        start: position(span.start)?,
        end: position(span.end)?,
    })
}

/// Error type returned by [`serve_stdio`].
#[derive(Debug)]
pub enum SilverWaveLspError {
    /// Underlying I/O failure reading from or writing to the transport.
    Io(std::io::Error),
    /// Malformed LSP base-protocol framing (bad/missing `Content-Length`,
    /// EOF inside the header block, or EOF in the middle of a body).
    InvalidFraming(String),
    /// A correctly framed body that is not valid UTF-8.
    InvalidMessage(String),
    /// A protocol/eval failure surfaced from the server state machine.
    Protocol { code: i32, message: String },
}

impl std::fmt::Display for SilverWaveLspError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "stdio transport I/O error: {e}"),
            Self::InvalidFraming(m) => write!(f, "invalid LSP framing: {m}"),
            Self::InvalidMessage(m) => write!(f, "invalid LSP message: {m}"),
            Self::Protocol { code, message } => write!(f, "LSP protocol error {code}: {message}"),
        }
    }
}

impl std::error::Error for SilverWaveLspError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for SilverWaveLspError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ReplError> for SilverWaveLspError {
    fn from(e: ReplError) -> Self {
        let (code, message) = repl_error_parts(&e);
        Self::Protocol { code, message }
    }
}

/// Extracts the JSON-RPC error code/message pair for a [`ReplError`].
/// `ProtocolError` keeps its own code; every other variant maps to
/// `-32602` (invalid params) with its message preserved verbatim.
fn repl_error_parts(e: &ReplError) -> (i32, String) {
    match e {
        ReplError::ProtocolError { code, message } => (*code, message.clone()),
        ReplError::ParseError { message, .. }
        | ReplError::EvalError { message, .. }
        | ReplError::AudioBackendError { message }
        | ReplError::ExportError { message }
        | ReplError::ShareDecodeError { message } => (-32602, message.clone()),
    }
}

fn lsp_json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[doc(hidden)]
pub fn lsp_json_num(v: f64) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "0".to_string()
    }
}

/// Byte index just past the `:` following `"key"`, searching from the start.
fn lsp_find_value_start(body: &str, key: &str) -> Option<usize> {
    let pat = format!("\"{key}\"");
    let mut search = 0usize;
    while let Some(rel) = body[search..].find(&pat) {
        let after_key = search + rel + pat.len();
        let rest = &body[after_key..];
        let trimmed = rest.trim_start();
        if trimmed.starts_with(':') {
            return Some(body.len() - trimmed.len() + 1);
        }
        search = after_key;
    }
    None
}

fn lsp_json_get_string(body: &str, key: &str) -> Option<String> {
    let start = lsp_find_value_start(body, key)?;
    let slice = body.get(start..)?;
    if !slice.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = slice[1..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('b') => out.push('\u{0008}'),
                Some('f') => out.push('\u{000C}'),
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        Some(c) => out.push(c),
                        None => out.push('\u{FFFD}'),
                    }
                }
                Some(other) => out.push(other),
                None => break,
            },
            c => out.push(c),
        }
    }
    None
}

fn lsp_json_get_number_raw(body: &str, key: &str) -> Option<String> {
    let start = lsp_find_value_start(body, key)?;
    let token: String = body[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E'))
        .collect();
    if token.is_empty() { None } else { Some(token) }
}

fn lsp_json_get_f64(body: &str, key: &str) -> Option<f64> {
    lsp_json_get_number_raw(body, key)?.parse::<f64>().ok()
}

fn lsp_json_get_i64(body: &str, key: &str) -> Option<i64> {
    lsp_json_get_f64(body, key).map(|v| v as i64)
}

/// Raw JSON token for the top-level `"id"` (quoted string preserved
/// verbatim, number as-is), or `None` for notifications.
fn lsp_json_get_id_raw(body: &str) -> Option<String> {
    let start = lsp_find_value_start(body, "id")?;
    let rest = &body[start..];
    if rest.starts_with('"') {
        let mut escaped = false;
        for (i, ch) in rest.char_indices().skip(1) {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return Some(rest[..=i].to_string());
            }
        }
        None
    } else {
        let token: String = rest
            .trim_start()
            .chars()
            .take_while(|c| !matches!(c, ',' | '}' | ']' | '\r' | '\n'))
            .collect();
        let token = token.trim();
        if token.is_empty() {
            None
        } else {
            Some(token.to_string())
        }
    }
}

/// Parses a `params.range` object (`start`/`end` line+character pairs in
/// order) from an eval request body, if a non-null range is present.
fn lsp_extract_range(body: &str) -> Option<LspRange> {
    let range_idx = body.find("\"range\"")?;
    if let Some(v) = lsp_find_value_start(body, "range")
        && body[v..].starts_with('n')
    {
        return None;
    }
    let slice = &body[range_idx..];
    // Numbers in order after the first `"line"`: line, character, line, character.
    let mut numbers: Vec<i64> = Vec::new();
    let mut offset = 0usize;
    for key in ["\"line\"", "\"character\"", "\"line\"", "\"character\""] {
        let rel = slice[offset..].find(key)?;
        let after = offset + rel + key.len();
        let rest = slice[after..].trim_start();
        let rest = rest.strip_prefix(':')?.trim_start();
        let token: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        numbers.push(token.parse::<i64>().ok()?);
        offset = after;
    }
    Some(LspRange {
        start: LspPosition {
            line: numbers[0] as u32,
            character: numbers[1] as u32,
        },
        end: LspPosition {
            line: numbers[2] as u32,
            character: numbers[3] as u32,
        },
    })
}

fn lsp_pos_json(p: LspPosition) -> String {
    format!("{{\"line\":{},\"character\":{}}}", p.line, p.character)
}

fn lsp_range_json(r: LspRange) -> String {
    format!(
        "{{\"start\":{},\"end\":{}}}",
        lsp_pos_json(r.start),
        lsp_pos_json(r.end)
    )
}

fn lsp_span_json(s: ByteSpan) -> String {
    format!("{{\"start\":{},\"end\":{}}}", s.start, s.end)
}

fn lsp_opt_string_json(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("\"{}\"", lsp_json_escape(s)),
        None => "null".to_string(),
    }
}

fn lsp_color_json(c: RgbaColor) -> String {
    format!("\"{}\"", c.to_css_hex())
}

fn lsp_color_opt_json(c: &Option<RgbaColor>) -> String {
    match c {
        Some(v) => lsp_color_json(*v),
        None => "null".to_string(),
    }
}

#[doc(hidden)]
pub fn lsp_draw_cmd_json(cmd: &DrawCmd) -> String {
    let n = |v: f32| lsp_json_num(f64::from(v));
    match cmd {
        DrawCmd::Clear { color } => {
            format!(
                "{{\"type\":\"Clear\",\"color\":{}}}",
                lsp_color_json(*color)
            )
        }
        DrawCmd::FillRect { x, y, w, h, color } => format!(
            "{{\"type\":\"FillRect\",\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"color\":{}}}",
            n(*x),
            n(*y),
            n(*w),
            n(*h),
            lsp_color_json(*color)
        ),
        DrawCmd::StrokeRect {
            x,
            y,
            w,
            h,
            thickness,
            color,
        } => format!(
            "{{\"type\":\"StrokeRect\",\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"thickness\":{},\"color\":{}}}",
            n(*x),
            n(*y),
            n(*w),
            n(*h),
            n(*thickness),
            lsp_color_json(*color)
        ),
        DrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            thickness,
            cap,
            color,
        } => format!(
            "{{\"type\":\"Line\",\"x1\":{},\"y1\":{},\"x2\":{},\"y2\":{},\"thickness\":{},\"cap\":\"{:?}\",\"color\":{}}}",
            n(*x1),
            n(*y1),
            n(*x2),
            n(*y2),
            n(*thickness),
            cap,
            lsp_color_json(*color)
        ),
        DrawCmd::Polyline {
            points,
            thickness,
            cap,
            color,
            closed,
        } => {
            let pts = points
                .iter()
                .map(|(x, y)| format!("[{},{}]", n(*x), n(*y)))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{{\"type\":\"Polyline\",\"points\":[{}],\"thickness\":{},\"cap\":\"{:?}\",\"color\":{},\"closed\":{}}}",
                pts,
                n(*thickness),
                cap,
                lsp_color_json(*color),
                closed
            )
        }
        DrawCmd::Circle {
            cx,
            cy,
            radius,
            fill,
            stroke,
        } => {
            let stroke_json = match stroke {
                Some((width, color)) => format!(
                    "{{\"width\":{},\"color\":{}}}",
                    n(*width),
                    lsp_color_json(*color)
                ),
                None => "null".to_string(),
            };
            format!(
                "{{\"type\":\"Circle\",\"cx\":{},\"cy\":{},\"radius\":{},\"fill\":{},\"stroke\":{}}}",
                n(*cx),
                n(*cy),
                n(*radius),
                lsp_color_opt_json(fill),
                stroke_json
            )
        }
        DrawCmd::Arc {
            cx,
            cy,
            radius,
            start_rad,
            end_rad,
            thickness,
            cap,
            color,
        } => format!(
            "{{\"type\":\"Arc\",\"cx\":{},\"cy\":{},\"radius\":{},\"start_rad\":{},\"end_rad\":{},\"thickness\":{},\"cap\":\"{:?}\",\"color\":{}}}",
            n(*cx),
            n(*cy),
            n(*radius),
            n(*start_rad),
            n(*end_rad),
            n(*thickness),
            cap,
            lsp_color_json(*color)
        ),
        DrawCmd::Text {
            x,
            y,
            content,
            font_family,
            size_px,
            color,
        } => format!(
            "{{\"type\":\"Text\",\"x\":{},\"y\":{},\"content\":\"{}\",\"fontFamily\":\"{}\",\"sizePx\":{},\"color\":{}}}",
            n(*x),
            n(*y),
            lsp_json_escape(content),
            lsp_json_escape(font_family),
            n(*size_px),
            lsp_color_json(*color)
        ),
    }
}

#[doc(hidden)]
pub fn lsp_notification_json(n: &EditorRpcNotification) -> String {
    let notify = |method: &str, params: String| {
        format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{method}\",\"params\":{params}}}")
    };
    match n {
        EditorRpcNotification::EvalFlash {
            uri,
            range,
            duration_ms,
        } => notify(
            "silverwave/evalFlash",
            format!(
                "{{\"uri\":\"{}\",\"range\":{},\"durationMs\":{}}}",
                lsp_json_escape(uri),
                lsp_range_json(*range),
                duration_ms
            ),
        ),
        EditorRpcNotification::DocumentDecorations {
            uri,
            version,
            widgets,
            inline_viz_anchors,
            metadata,
        } => {
            let widgets_json = widgets
                .iter()
                .map(|w| {
                    format!(
                        "{{\"id\":{},\"value\":{},\"min\":{},\"max\":{},\"step\":{},\"literalSpan\":{},\"callSpan\":{}}}",
                        w.id,
                        lsp_json_num(w.value),
                        lsp_json_num(w.min),
                        lsp_json_num(w.max),
                        lsp_json_num(w.step),
                        lsp_span_json(w.literal_span),
                        lsp_span_json(w.call_span)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let anchors_json = inline_viz_anchors
                .iter()
                .map(|a| {
                    format!(
                        "{{\"id\":{},\"kind\":\"{:?}\",\"anchorLine\":{},\"callSpan\":{}}}",
                        a.id,
                        a.kind,
                        a.anchor_line,
                        lsp_span_json(a.call_span)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let extra_json = metadata
                .extra
                .iter()
                .map(|(k, v)| format!("[\"{}\",\"{}\"]", lsp_json_escape(k), lsp_json_escape(v)))
                .collect::<Vec<_>>()
                .join(",");
            notify(
                "silverwave/documentDecorations",
                format!(
                    "{{\"uri\":\"{}\",\"version\":{},\"widgets\":[{}],\"inlineVizAnchors\":[{}],\"metadata\":{{\"title\":{},\"by\":{},\"genre\":{},\"license\":{},\"details\":{},\"extra\":[{}]}}}}",
                    lsp_json_escape(uri),
                    version,
                    widgets_json,
                    anchors_json,
                    lsp_opt_string_json(&metadata.title),
                    lsp_opt_string_json(&metadata.by),
                    lsp_opt_string_json(&metadata.genre),
                    lsp_opt_string_json(&metadata.license),
                    lsp_opt_string_json(&metadata.details),
                    extra_json
                ),
            )
        }
        EditorRpcNotification::ActiveHighlights {
            uri,
            version,
            spans,
        } => {
            let spans_json = spans
                .iter()
                .map(|h| {
                    let style = &h.style;
                    format!(
                        "{{\"span\":{},\"utf16Span\":{{\"start\":{},\"end\":{}}},\"style\":{{\"color\":{},\"markCss\":{},\"underline\":{},\"background\":{},\"foreground\":{}}}}}",
                        lsp_span_json(h.span),
                        h.utf16_span.start,
                        h.utf16_span.end,
                        lsp_color_json(style.color),
                        lsp_opt_string_json(&style.mark_css_raw),
                        style.native.underline,
                        lsp_color_opt_json(&style.native.background),
                        lsp_color_opt_json(&style.native.foreground)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            notify(
                "silverwave/activeHighlights",
                format!(
                    "{{\"uri\":\"{}\",\"version\":{},\"spans\":[{}]}}",
                    lsp_json_escape(uri),
                    version,
                    spans_json
                ),
            )
        }
        EditorRpcNotification::VizFrameReady { target, commands } => {
            let target_json = match target {
                VizTarget::Global { kind } => {
                    format!("{{\"kind\":\"Global\",\"vizKind\":\"{kind:?}\"}}")
                }
                VizTarget::Inline {
                    id,
                    kind,
                    anchor_line,
                } => format!(
                    "{{\"kind\":\"Inline\",\"id\":{id},\"vizKind\":\"{kind:?}\",\"anchorLine\":{anchor_line}}}"
                ),
            };
            let commands_json = commands
                .iter()
                .map(lsp_draw_cmd_json)
                .collect::<Vec<_>>()
                .join(",");
            notify(
                "silverwave/vizFrameReady",
                format!(
                    "{{\"target\":{},\"commands\":[{}]}}",
                    target_json, commands_json
                ),
            )
        }
    }
}

fn lsp_ok_response(id: Option<&str>, result: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
        id.unwrap_or("null"),
        result
    )
}

fn lsp_err_response(id: Option<&str>, code: i32, message: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{code},\"message\":\"{}\"}}}}",
        id.unwrap_or("null"),
        lsp_json_escape(message)
    )
}

/// Per-connection stdio session: the typed [`SilverWaveLspServer`] plus
/// the open-document table and lifecycle flags the JSON layer needs.
struct LspStdioSession {
    server: SilverWaveLspServer,
    documents: BTreeMap<String, (String, i32)>,
    shutdown: bool,
}

impl LspStdioSession {
    fn new() -> Self {
        Self {
            server: SilverWaveLspServer::default(),
            documents: BTreeMap::new(),
            shutdown: false,
        }
    }

    fn publish_diagnostics(&self, uri: &str, text: &str, error: Option<&ReplError>) -> String {
        let diagnostics = match error {
            None => "[]".to_string(),
            Some(e) => {
                let (code, message) = repl_error_parts(e);
                let _ = code;
                let zero = LspRange {
                    start: LspPosition {
                        line: 0,
                        character: 0,
                    },
                    end: LspPosition {
                        line: 0,
                        character: 0,
                    },
                };
                let span = match e {
                    ReplError::ParseError { span, .. } | ReplError::EvalError { span, .. } => *span,
                    _ => None,
                };
                let range = span
                    .and_then(|s| lsp_range_from_byte_span(text, s, self.server.encoding).ok())
                    .unwrap_or(zero);
                format!(
                    "[{{\"range\":{},\"severity\":1,\"source\":\"silverwave-lsp\",\"message\":\"{}\"}}]",
                    lsp_range_json(range),
                    lsp_json_escape(&message)
                )
            }
        };
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":\"{}\",\"diagnostics\":{}}}}}",
            lsp_json_escape(uri),
            diagnostics
        )
    }

    /// Evaluates a document through the typed server API and renders the
    /// full outbound message list: eval notifications (on success) plus a
    /// `publishDiagnostics` (empty on success, one error entry on failure).
    fn evaluate_document_messages(&mut self, uri: &str, text: &str, version: i32) -> Vec<String> {
        match self.server.handle_request(EditorRpcRequest::Eval {
            uri: uri.to_string(),
            text: text.to_string(),
            range: None,
            version,
        }) {
            Ok(notifs) => {
                let mut out: Vec<String> = notifs.iter().map(lsp_notification_json).collect();
                out.push(self.publish_diagnostics(uri, text, None));
                out
            }
            Err(e) => vec![self.publish_diagnostics(uri, text, Some(&e))],
        }
    }

    fn hover_result_json(&self, uri: &str, line: u32, character: u32) -> String {
        let Some((text, _version)) = self.documents.get(uri) else {
            return "null".to_string();
        };
        let encoding = self.server.encoding;
        let line_text = text.lines().nth(line as usize).unwrap_or("");
        // Byte offset of `position` in the negotiated encoding, if valid.
        let byte_at = |pos_line: u32, pos_char: u32| {
            byte_span_from_lsp_range(
                text,
                LspRange {
                    start: LspPosition {
                        line: pos_line,
                        character: pos_char,
                    },
                    end: LspPosition {
                        line: pos_line,
                        character: pos_char,
                    },
                },
                encoding,
            )
            .map(|s| s.start)
            .ok()
        };
        // Line start byte, for converting the position to a char index.
        let mut line_start = 0usize;
        for (idx, seg) in text.split_inclusive('\n').enumerate() {
            if idx as u32 == line {
                break;
            }
            line_start += seg.len();
        }
        let chars: Vec<char> = line_text.chars().collect();
        let mut char_idx = match byte_at(line, character) {
            Some(byte) if byte >= line_start => {
                let upto = byte - line_start;
                line_text
                    .get(..upto.min(line_text.len()))
                    .map_or(character as usize, |prefix| prefix.chars().count())
            }
            _ => (character as usize).min(chars.len()),
        };
        char_idx = char_idx.min(chars.len());
        let mut start = char_idx;
        while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
            start -= 1;
        }
        let mut end = char_idx;
        while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
            end += 1;
        }
        let word: String = chars[start..end].iter().collect();
        let range = lsp_range_from_byte_span(
            text,
            ByteSpan::new(line_start, line_start + line_text.len()),
            encoding,
        )
        .unwrap_or(LspRange {
            start: LspPosition { line, character: 0 },
            end: LspPosition {
                line,
                character: chars.len() as u32,
            },
        });
        let note = if word.is_empty() {
            format!("SilverWave document `{uri}`")
        } else {
            format!("`{word}`")
        };
        let value = format!("```silverwave\n{line_text}\n```\n\n{note}");
        format!(
            "{{\"contents\":{{\"kind\":\"markdown\",\"value\":\"{}\"}},\"range\":{}}}",
            lsp_json_escape(&value),
            lsp_range_json(range)
        )
    }

    /// Dispatches one decoded JSON-RPC body. Returns the outbound
    /// messages (responses and server notifications, in emission order)
    /// and whether the loop should terminate (`exit` notification).
    fn dispatch(&mut self, body: &str) -> (Vec<String>, bool) {
        let trimmed = body.trim();
        if !trimmed.starts_with('{') {
            return (vec![lsp_err_response(None, -32700, "Parse error")], false);
        }
        let id = lsp_json_get_id_raw(body);
        let Some(method) = lsp_json_get_string(body, "method") else {
            return if id.is_some() {
                (
                    vec![lsp_err_response(id.as_deref(), -32600, "Invalid Request")],
                    false,
                )
            } else {
                (Vec::new(), false)
            };
        };
        if method == "exit" {
            return (Vec::new(), true);
        }
        if self.shutdown {
            return if id.is_some() {
                (
                    vec![lsp_err_response(
                        id.as_deref(),
                        -32600,
                        "Server has shut down, not accepting further requests",
                    )],
                    false,
                )
            } else {
                (Vec::new(), false)
            };
        }
        match method.as_str() {
            "initialize" => {
                // Negotiate encoding: first of utf-8/utf-16 listed wins.
                if let Some(idx) = body.find("positionEncodings") {
                    let tail = &body[idx..];
                    let u8pos = tail.find("\"utf-8\"");
                    let u16pos = tail.find("\"utf-16\"");
                    self.server.encoding = match (u8pos, u16pos) {
                        (Some(a), Some(b)) if a < b => PositionEncoding::Utf8,
                        (Some(_), None) => PositionEncoding::Utf8,
                        _ => PositionEncoding::Utf16,
                    };
                }
                let enc = match self.server.encoding {
                    PositionEncoding::Utf8 => "utf-8",
                    PositionEncoding::Utf16 => "utf-16",
                };
                let result = format!(
                    "{{\"capabilities\":{{\"textDocumentSync\":1,\"hoverProvider\":true,\"positionEncoding\":\"{}\"}},\"serverInfo\":{{\"name\":\"silverwave-lsp\",\"version\":\"{}\"}}}}",
                    enc,
                    env!("CARGO_PKG_VERSION")
                );
                (vec![lsp_ok_response(id.as_deref(), &result)], false)
            }
            "initialized" => (Vec::new(), false),
            "shutdown" => {
                self.shutdown = true;
                if id.is_some() {
                    (vec![lsp_ok_response(id.as_deref(), "null")], false)
                } else {
                    (Vec::new(), false)
                }
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                let uri = lsp_json_get_string(body, "uri");
                let text = lsp_json_get_string(body, "text");
                if let (Some(uri), Some(text)) = (uri, text) {
                    let version = lsp_json_get_i64(body, "version")
                        .or_else(|| self.documents.get(&uri).map(|(_, v)| i64::from(*v)))
                        .unwrap_or(1) as i32;
                    self.documents.insert(uri.clone(), (text.clone(), version));
                    (self.evaluate_document_messages(&uri, &text, version), false)
                } else {
                    (Vec::new(), false)
                }
            }
            "textDocument/didSave" => {
                if let (Some(uri), Some(text)) = (
                    lsp_json_get_string(body, "uri"),
                    lsp_json_get_string(body, "text"),
                ) {
                    let version = lsp_json_get_i64(body, "version")
                        .or_else(|| self.documents.get(&uri).map(|(_, v)| i64::from(*v)))
                        .unwrap_or(1) as i32;
                    self.documents.insert(uri, (text, version));
                }
                (Vec::new(), false)
            }
            "textDocument/didClose" => {
                let mut out = Vec::new();
                if let Some(uri) = lsp_json_get_string(body, "uri") {
                    self.documents.remove(&uri);
                    out.push(self.publish_diagnostics(&uri, "", None));
                }
                (out, false)
            }
            "textDocument/hover" => {
                if id.is_none() {
                    return (Vec::new(), false);
                }
                let uri = lsp_json_get_string(body, "uri").unwrap_or_default();
                let line = lsp_json_get_i64(body, "line").unwrap_or(0).max(0) as u32;
                let character = lsp_json_get_i64(body, "character").unwrap_or(0).max(0) as u32;
                let result = self.hover_result_json(&uri, line, character);
                (vec![lsp_ok_response(id.as_deref(), &result)], false)
            }
            "silverwave/eval" | "textDocument/eval" => {
                let uri = lsp_json_get_string(body, "uri")
                    .or_else(|| self.documents.keys().next().cloned())
                    .unwrap_or_else(|| self.server.last_uri.clone());
                let text = lsp_json_get_string(body, "text")
                    .or_else(|| self.documents.get(&uri).map(|(t, _)| t.clone()))
                    .unwrap_or_default();
                let version = lsp_json_get_i64(body, "version")
                    .or_else(|| self.documents.get(&uri).map(|(_, v)| i64::from(*v)))
                    .unwrap_or(i64::from(self.server.last_version))
                    as i32;
                let range = lsp_extract_range(body);
                self.documents.insert(uri.clone(), (text.clone(), version));
                match self.server.handle_request(EditorRpcRequest::Eval {
                    uri: uri.clone(),
                    text: text.clone(),
                    range,
                    version,
                }) {
                    Ok(notifs) => {
                        let mut out: Vec<String> =
                            notifs.iter().map(lsp_notification_json).collect();
                        out.push(self.publish_diagnostics(&uri, &text, None));
                        if id.is_some() {
                            let result = format!(
                                "{{\"uri\":\"{}\",\"version\":{}}}",
                                lsp_json_escape(&uri),
                                version
                            );
                            out.push(lsp_ok_response(id.as_deref(), &result));
                        }
                        (out, false)
                    }
                    Err(e) => {
                        let mut out = vec![self.publish_diagnostics(&uri, &text, Some(&e))];
                        if id.is_some() {
                            let (code, message) = repl_error_parts(&e);
                            out.push(lsp_err_response(id.as_deref(), code, &message));
                        }
                        (out, false)
                    }
                }
            }
            "silverwave/halt" => {
                // `halt_notifications` is infallible (see its guarantee
                // on `SilverWaveLspServer`): `ReplEngine::halt` has no
                // error path, so there is no `Err` arm to dispatch.
                let uri = lsp_json_get_string(body, "uri");
                let notifs = self.server.halt_notifications(uri);
                let mut out: Vec<String> = notifs.iter().map(lsp_notification_json).collect();
                if id.is_some() {
                    out.push(lsp_ok_response(id.as_deref(), "null"));
                }
                (out, false)
            }
            "silverwave/updateWidget" => {
                let uri = lsp_json_get_string(body, "uri")
                    .unwrap_or_else(|| self.server.last_uri.clone());
                let widget_id = ["widgetId", "widget_id", "widgetID"]
                    .iter()
                    .find_map(|k| lsp_json_get_i64(body, k))
                    .unwrap_or(0)
                    .max(0) as u32;
                let value = lsp_json_get_f64(body, "value").unwrap_or(0.0);
                match self.server.handle_request(EditorRpcRequest::UpdateWidget {
                    uri,
                    widget_id,
                    value,
                }) {
                    Ok(notifs) => {
                        let mut out: Vec<String> =
                            notifs.iter().map(lsp_notification_json).collect();
                        if id.is_some() {
                            out.push(lsp_ok_response(id.as_deref(), "null"));
                        }
                        (out, false)
                    }
                    Err(e) => {
                        let (code, message) = repl_error_parts(&e);
                        (vec![lsp_err_response(id.as_deref(), code, &message)], false)
                    }
                }
            }
            "silverwave/exportAudio" => {
                let uri = lsp_json_get_string(body, "uri")
                    .unwrap_or_else(|| self.server.last_uri.clone());
                let format_name =
                    lsp_json_get_string(body, "format").unwrap_or_else(|| "wav".to_string());
                let normalized: String = format_name
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase();
                let format = match normalized.as_str() {
                    "wavpcm24" | "pcm24" | "wav24" => AudioExportFormat::WavPcm24,
                    "wavfloat32" | "float32" => AudioExportFormat::WavFloat32,
                    "flac16" | "flac" => AudioExportFormat::Flac16,
                    _ => AudioExportFormat::WavPcm16,
                };
                let cycles = lsp_json_get_f64(body, "cycles").unwrap_or(1.0);
                let output_path = ["outputPath", "output_path", "path"]
                    .iter()
                    .find_map(|k| lsp_json_get_string(body, k))
                    .unwrap_or_default();
                match self.server.handle_request(EditorRpcRequest::ExportAudio {
                    uri,
                    format,
                    cycles,
                    output_path,
                }) {
                    Ok(notifs) => {
                        let mut out: Vec<String> =
                            notifs.iter().map(lsp_notification_json).collect();
                        if id.is_some() {
                            out.push(lsp_ok_response(id.as_deref(), "null"));
                        }
                        (out, false)
                    }
                    Err(e) => {
                        let (code, message) = repl_error_parts(&e);
                        (vec![lsp_err_response(id.as_deref(), code, &message)], false)
                    }
                }
            }
            _ => {
                if id.is_some() {
                    (
                        vec![lsp_err_response(
                            id.as_deref(),
                            -32601,
                            &format!("Method not found: {method}"),
                        )],
                        false,
                    )
                } else {
                    (Vec::new(), false)
                }
            }
        }
    }
}

/// Reads one base-protocol framed message. `Ok(None)` is a clean EOF at a
/// message boundary; EOF mid-headers/body, a missing `Content-Length`,
/// or an unparseable length are [`SilverWaveLspError::InvalidFraming`].
/// Header lines tolerate `\n` or `\r\n`, are case-insensitive, and any
/// headers other than `Content-Length` are ignored.
fn lsp_read_framed_message<R: BufRead>(
    reader: &mut R,
) -> Result<Option<Vec<u8>>, SilverWaveLspError> {
    let mut content_length: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            if !saw_header && content_length.is_none() {
                return Ok(None);
            }
            return Err(SilverWaveLspError::InvalidFraming(
                "unexpected EOF inside message headers".to_string(),
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !saw_header {
                continue; // tolerate blank lines between messages
            }
            break;
        }
        saw_header = true;
        let Some((name, value)) = trimmed.split_once(':') else {
            return Err(SilverWaveLspError::InvalidFraming(format!(
                "malformed header line: {trimmed:?}"
            )));
        };
        if name.trim().eq_ignore_ascii_case("Content-Length") && content_length.is_none() {
            let parsed = value.trim().parse::<usize>().map_err(|_| {
                SilverWaveLspError::InvalidFraming(format!(
                    "invalid Content-Length value: {:?}",
                    value.trim()
                ))
            })?;
            content_length = Some(parsed);
        }
    }
    let len = content_length.ok_or_else(|| {
        SilverWaveLspError::InvalidFraming("missing Content-Length header".to_string())
    })?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            SilverWaveLspError::InvalidFraming(format!(
                "unexpected EOF in message body (expected {len} bytes)"
            ))
        } else {
            SilverWaveLspError::Io(e)
        }
    })?;
    Ok(Some(body))
}

fn lsp_write_framed_message<W: Write>(
    writer: &mut W,
    body: &str,
) -> Result<(), SilverWaveLspError> {
    writer.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())?;
    writer.write_all(body.as_bytes())?;
    Ok(())
}

/// Serves the LSP base protocol over a generic byte stream: reads framed
/// JSON-RPC messages, dispatches each through a fresh
/// [`SilverWaveLspServer`] (typed `handle_request` API), and writes every
/// response/notification the server emits back, framed. The `exit`
/// notification (or a clean EOF at a message boundary) ends the loop
/// with `Ok` and nothing extra printed; malformed framing is an `Err`.
pub fn serve_stdio<R: std::io::Read, W: std::io::Write>(
    reader: R,
    writer: W,
) -> Result<(), SilverWaveLspError> {
    let mut reader = BufReader::new(reader);
    let mut writer = writer;
    let mut session = LspStdioSession::new();
    while let Some(body_bytes) = lsp_read_framed_message(&mut reader)? {
        let body = String::from_utf8(body_bytes).map_err(|e| {
            SilverWaveLspError::InvalidMessage(format!("message body is not valid UTF-8: {e}"))
        })?;
        let (messages, exit) = session.dispatch(&body);
        for message in &messages {
            lsp_write_framed_message(&mut writer, message)?;
        }
        writer.flush()?;
        if exit {
            break;
        }
    }
    Ok(())
}

/// Returns the crate version of `silverwave-lsp`.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
