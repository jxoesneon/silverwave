//! Daemon-backed [`DesktopBackend`]: a local [`ReplEngine`] drives all UI
//! state (evaluation, highlights, sliders, viz snapshots) while transport
//! commands are mirrored to the `silverwave` CLI daemon over its loopback
//! TCP line protocol (`STATUS` / `PING` / `HUSH` / `PANIC` / `SET_CPS <n>` /
//! `STOP`, one JSON reply line per command — see
//! `silverwave_cli::daemon_command_reply`).
//!
//! Protocol limitation (honest): the daemon line protocol has no
//! pattern-push command, so [`DesktopBackend::evaluate`] cannot send the
//! evaluated pattern's audio to the daemon — it syncs only the transport
//! tempo (`SET_CPS`) when it changed. Pattern audio rendered by the daemon
//! itself is driven by other clients; this backend is the GUI's local
//! evaluation + transport-control view. Send failures are best-effort: they
//! arm a one-shot [`BackendEvent::Closed`] from the next `poll()`.
//!
//! Cycle time is the local engine's `state.cycle`, advanced only while
//! playing via the trait's `advance_clock(dt)` (the shell scheduler owns
//! the tick) — never by wall clock read here.

use crate::backend::{BackendEvent, BackendKind, DesktopBackend};
use silverwave_gui::{ByteSpan, EvalOutcome, ReplEngine, ReplError, SliderPatch, WidgetId};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default loopback endpoint of the CLI daemon (`127.0.0.1:8765`).
pub const DEFAULT_ENDPOINT: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
    std::net::Ipv4Addr::new(127, 0, 0, 1),
    8765,
));

/// [`DesktopBackend`] talking to a `silverwave` daemon over TCP.
pub struct DaemonBackend {
    endpoint: SocketAddr,
    stream: Option<TcpStream>,
    engine: ReplEngine,
    last_cps: f64,
    pid_file: Option<PathBuf>,
    read_buf: String,
    closed_pending: bool,
    closed_reported: bool,
}

impl std::fmt::Debug for DaemonBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonBackend")
            .field("endpoint", &self.endpoint)
            .field("connected", &self.stream.is_some())
            .field("last_cps", &self.last_cps)
            .field("pid_file", &self.pid_file)
            .finish()
    }
}

impl DaemonBackend {
    /// Connects to the daemon at `endpoint` and probes it with `STATUS`.
    ///
    /// Fails when the connection is refused/times out, or when the peer's
    /// reply is not a JSON status line (e.g. an unrelated server on the
    /// port). On success the daemon's reported `cps` (when present in the
    /// `STATUS` reply) seeds both the local engine and `last_cps`, so no
    /// redundant `SET_CPS` is sent. `pid_file` is recorded (not read) for
    /// diagnostics / future pid-based discovery.
    pub fn connect(endpoint: SocketAddr, pid_file: PathBuf) -> Result<Self, String> {
        let stream = TcpStream::connect_timeout(&endpoint, Duration::from_secs(2))
            .map_err(|e| format!("connect to daemon at {endpoint}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let engine = ReplEngine::new();
        let last_cps = engine.state.cps;
        let mut backend = Self {
            endpoint,
            stream: Some(stream),
            engine,
            last_cps,
            pid_file: Some(pid_file),
            read_buf: String::new(),
            closed_pending: false,
            closed_reported: false,
        };
        let status = backend.send_command("STATUS")?;
        if !status.starts_with('{') {
            return Err(format!(
                "unexpected STATUS reply from daemon at {endpoint}: {status}"
            ));
        }
        if let Some(cps) = extract_cps(&status) {
            backend.engine.set_cps(cps);
            backend.last_cps = cps;
        }
        Ok(backend)
    }

    /// Probes the default endpoint (`127.0.0.1:8765`, pid file under the
    /// system temp dir) and connects if a real daemon answers `STATUS`.
    /// Returns `None` on any failure — probing never panics or blocks long.
    pub fn try_connect_default() -> Option<Self> {
        Self::connect(
            DEFAULT_ENDPOINT,
            std::env::temp_dir().join("silverwave.pid"),
        )
        .ok()
    }

    /// Endpoint this backend is (or was) connected to.
    pub fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }

    /// Pid-file path recorded at connect time, if any.
    pub fn pid_file(&self) -> Option<&Path> {
        self.pid_file.as_deref()
    }

    /// `true` while a TCP connection is held and no loss has been reported.
    pub fn is_connected(&self) -> bool {
        self.stream.is_some() && !self.closed_reported
    }

    /// Sends `STATUS` and returns the daemon's raw JSON reply line.
    pub fn status(&mut self) -> Result<String, String> {
        self.send_command("STATUS")
    }

    /// Sends one command line and returns its JSON reply line.
    ///
    /// The daemon answers exactly one line per command, so request/response
    /// stays in lock-step. Any `poll()` over-read is kept in `read_buf` and
    /// consumed here first.
    fn send_command(&mut self, command: &str) -> Result<String, String> {
        {
            let stream = self
                .stream
                .as_mut()
                .ok_or_else(|| "daemon connection is closed".to_string())?;
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .map_err(timeout_setup_err)?;
            stream
                .write_all(format!("{command}\n").as_bytes())
                .map_err(|e| format!("daemon write failed: {e}"))?;
            // No flush: `TcpStream` writes are unbuffered.
        }
        self.read_line_timeout(Duration::from_secs(2))
    }

    /// Reads one `\n`-terminated line (from `read_buf` first), or errors on
    /// timeout / EOF / oversized replies.
    fn read_line_timeout(&mut self, timeout: Duration) -> Result<String, String> {
        if let Some(line) = self.take_buffered_line() {
            return Ok(line);
        }
        let mut buf = [0u8; 1024];
        loop {
            // Read in a scope so the `&mut TcpStream` borrow ends before
            // `self` (buffer) is touched again.
            let n = {
                let stream = self
                    .stream
                    .as_mut()
                    .ok_or_else(|| "daemon connection is closed".to_string())?;
                stream
                    .set_read_timeout(Some(timeout))
                    .map_err(timeout_setup_err)?;
                match stream.read(&mut buf) {
                    Ok(0) => return Err("daemon closed the connection".to_string()),
                    Ok(n) => n,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        return Err(format!("timeout waiting for daemon reply: {e}"));
                    }
                    Err(e) => return Err(format!("daemon read failed: {e}")),
                }
            };
            self.read_buf.push_str(&String::from_utf8_lossy(&buf[..n]));
            if let Some(line) = self.take_buffered_line() {
                return Ok(line);
            }
            if self.read_buf.len() > 64 * 1024 {
                return Err("daemon reply exceeds 64 KiB".to_string());
            }
        }
    }

    /// Pops the first complete line from the read buffer, if present.
    fn take_buffered_line(&mut self) -> Option<String> {
        let pos = self.read_buf.find('\n')?;
        Some(
            self.read_buf
                .drain(..=pos)
                .collect::<String>()
                .trim()
                .to_string(),
        )
    }

    /// Mirrors the local engine's cps to the daemon when it drifted.
    fn sync_cps(&mut self) {
        let cps_now = self.engine.state.cps;
        if cps_now != self.last_cps {
            match self.send_command(&format!("SET_CPS {cps_now}")) {
                Ok(_) => self.last_cps = cps_now,
                Err(_) => self.closed_pending = true,
            }
        }
    }

    /// Latches the connection closed and reports [`BackendEvent::Closed`].
    fn close_once(&mut self) -> BackendEvent {
        self.stream = None;
        self.closed_reported = true;
        BackendEvent::Closed
    }
}

impl DesktopBackend for DaemonBackend {
    /// Evaluates locally (buffer or block span), then best-effort syncs a
    /// changed tempo to the daemon via `SET_CPS`. Local parse errors are
    /// returned unchanged and do not touch the daemon.
    fn evaluate(&mut self, code: &str, span: Option<ByteSpan>) -> Result<EvalOutcome, ReplError> {
        let outcome = match span {
            Some(span) => self.engine.evaluate_block(code, span),
            None => self.engine.evaluate_buffer(code),
        }?;
        self.sync_cps();
        Ok(outcome)
    }

    /// Halts locally and sends `PANIC` to the daemon (best effort).
    fn halt(&mut self) {
        self.engine.halt();
        if self.send_command("PANIC").is_err() {
            self.closed_pending = true;
        }
    }

    /// Updates the local tempo and mirrors it via `SET_CPS` when changed.
    fn set_cps(&mut self, cps: f64) {
        self.engine.set_cps(cps);
        self.sync_cps();
    }

    /// Local-engine-only slider drag (no daemon traffic).
    fn drag_slider(&mut self, id: WidgetId, v: f64) -> Option<SliderPatch> {
        self.engine.drag_slider(id, v)
    }

    /// Non-blocking-ish poll (1 ms read timeout):
    /// - connection loss (pending from a failed send, EOF, or read error)
    ///   yields [`BackendEvent::Closed`] exactly once, then `Meter(0, 0)`;
    /// - an unexpected complete line from the daemon yields
    ///   [`BackendEvent::ResourcesChanged`];
    /// - otherwise `Meter(0.0, 0.0)` — the daemon exposes no meters.
    fn poll(&mut self) -> BackendEvent {
        if self.closed_reported {
            return BackendEvent::Meter(0.0, 0.0);
        }
        if self.closed_pending {
            self.closed_pending = false;
            return self.close_once();
        }
        // A complete line may already sit in the buffer when an earlier
        // read over-read past a reply; surface it before reading more.
        if self.take_buffered_line().is_some() {
            return BackendEvent::ResourcesChanged;
        }
        // Read in a scope so the `&mut TcpStream` borrow ends before
        // `self` (buffer / close latch) is touched again.
        enum PollRead {
            Eof,
            Bytes(usize),
            WouldBlock,
            Failed,
        }
        let mut buf = [0u8; 1024];
        let read = {
            // Invariant: `stream` is `None` only after `close_once`, which
            // also sets `closed_reported` — and poll() returns early on
            // that flag above, so reaching here implies `Some`.
            let stream = self
                .stream
                .as_mut()
                .expect("stream is Some whenever closed_reported is false");
            if stream
                .set_read_timeout(Some(Duration::from_millis(1)))
                .is_err()
            {
                PollRead::Failed
            } else {
                match stream.read(&mut buf) {
                    Ok(0) => PollRead::Eof,
                    Ok(n) => PollRead::Bytes(n),
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        PollRead::WouldBlock
                    }
                    Err(_) => PollRead::Failed,
                }
            }
        };
        match read {
            PollRead::Eof | PollRead::Failed => self.close_once(),
            PollRead::Bytes(n) => {
                self.read_buf.push_str(&String::from_utf8_lossy(&buf[..n]));
                if self.take_buffered_line().is_some() {
                    BackendEvent::ResourcesChanged
                } else {
                    BackendEvent::Meter(0.0, 0.0)
                }
            }
            PollRead::WouldBlock => BackendEvent::Meter(0.0, 0.0),
        }
    }

    /// Local engine cycle (caller-advanced; see module docs).
    fn cycle(&self) -> f64 {
        self.engine.state.cycle
    }

    /// Local engine tempo (mirrored to the daemon by [`Self::set_cps`]).
    fn cps(&self) -> f64 {
        self.engine.state.cps
    }

    fn is_playing(&self) -> bool {
        self.engine.state.playing
    }

    fn kind(&self) -> BackendKind {
        BackendKind::Daemon
    }

    /// Advances the local engine cycle while playing (same rule as the
    /// in-process backend); the shell's scheduler owns the tick.
    fn advance_clock(&mut self, dt_secs: f64) {
        if self.engine.state.playing && dt_secs.is_finite() && dt_secs > 0.0 {
            self.engine.state.cycle += dt_secs * self.engine.state.cps;
        }
    }

    fn toggle_mute(&mut self) {
        self.engine.toggle_mute();
    }

    fn engine(&self) -> Option<&ReplEngine> {
        Some(&self.engine)
    }

    fn engine_mut(&mut self) -> Option<&mut ReplEngine> {
        Some(&mut self.engine)
    }

    /// Export is served by the local engine (deterministic bytes); the
    /// daemon protocol has no export command.
    fn export_audio_bytes(
        &self,
        format: silverwave_viz::AudioExportFormat,
        cycles: f64,
    ) -> Result<Vec<u8>, ReplError> {
        self.engine.export_audio_bytes(format, cycles)
    }

    fn viz_haps_in_arc(&self, begin: f64, end: f64) -> Vec<silverwave_viz::VizHap> {
        self.engine.viz_haps_in_arc(begin, end)
    }

    fn viz_haps_for_anchor(
        &self,
        anchor: &silverwave_gui::InlineVizAnchor,
        begin: f64,
        end: f64,
    ) -> Vec<silverwave_viz::VizHap> {
        self.engine.viz_haps_for_anchor(anchor, begin, end)
    }
    // `audio_tap` keeps the trait default (`None`): this backend owns no
    // local audio stream, and the daemon exposes no tap over TCP.
}

/// Formats a socket timeout-setup failure for either direction.
fn timeout_setup_err(e: std::io::Error) -> String {
    format!("daemon timeout setup failed: {e}")
}

/// Extracts the numeric `"cps":<number>` field from a daemon `STATUS` JSON
/// reply without a JSON parser. Returns `None` when absent or invalid.
fn extract_cps(reply: &str) -> Option<f64> {
    let start = reply.find("\"cps\"")? + "\"cps\"".len();
    let rest = reply[start..].trim_start().strip_prefix(':')?.trim_start();
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        .collect();
    let value: f64 = num.parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::timeout_setup_err;

    #[test]
    fn timeout_setup_err_formats_message() {
        let msg = timeout_setup_err(std::io::Error::other("boom"));
        assert_eq!(msg, "daemon timeout setup failed: boom");
    }
}
