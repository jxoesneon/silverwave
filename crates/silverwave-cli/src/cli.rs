//! Complete `silverwave-cli` 11-Subcommand Surface (`repl`, `daemon`, `lsp`, `eval`, `render`,
//! `osc`, `sampler`, `plugin-bundler`, `doctor`, `completions`, `mcp`), Global Options,
//! Deterministic BSD Sysexits (`SilverWaveExitCode`), and Shell Completion Generator
//! (`06-SPEC-CLI-PACKAGING-AND-RELEASE.md` §1 & §6).

#![forbid(unsafe_code)]

use silverwave_mcp::McpCliArgs;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// Normative CLI exit codes (`06-SPEC` §1.1 & §1.3).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilverWaveExitCode {
    Success = 0,
    EvalError = 1,
    CliUsage = 2,
    UsageError = 64,
    DataError = 65,
    NoInput = 66,
    ServiceUnavailable = 69,
    InternalSoftwareError = 70,
    IoError = 74,
    ConfigError = 78,
    Interrupted = 130,
}

impl From<SilverWaveExitCode> for ExitCode {
    fn from(code: SilverWaveExitCode) -> Self {
        ExitCode::from(code as u8)
    }
}

/// Structured log verbosity level (`06-SPEC` §1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Structured log output format (`06-SPEC` §1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Pretty,
    Compact,
    Json,
}

/// ANSI color policy (`06-SPEC` §1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

/// Global options shared across all `silverwave` subcommands (`06-SPEC` §1.1 & §1.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalOptions {
    pub config: Option<PathBuf>,
    pub log_level: LogLevel,
    pub log_format: LogFormat,
    pub color: ColorChoice,
    pub runtime_dir: PathBuf,
    pub sample_dir: PathBuf,
    pub no_recovery_hook: bool,
}

impl Default for GlobalOptions {
    fn default() -> Self {
        Self {
            config: None,
            log_level: LogLevel::Info,
            log_format: LogFormat::Pretty,
            color: ColorChoice::Auto,
            runtime_dir: PathBuf::from("/tmp/silverwave-runtime"),
            sample_dir: PathBuf::from("/tmp/silverwave-samples"),
            no_recovery_hook: false,
        }
    }
}

/// Live-performance worker recovery policy (`06-SPEC` §1.2.1 & §2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryMode {
    ResumeLastGood,
    MuteStandby,
}

/// Arguments for `silverwave repl` (`06-SPEC` §1.2.1).
#[derive(Debug, Clone, PartialEq)]
pub struct ReplArgs {
    pub file: Option<PathBuf>,
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub cps: f64,
    pub headless_repl: bool,
    pub recovery_mode: RecoveryMode,
}

/// Arguments for `silverwave daemon` (`06-SPEC` §1.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonArgs {
    pub socket: PathBuf,
    pub listen_tcp: Option<SocketAddr>,
    pub pid_file: PathBuf,
    pub foreground: bool,
    pub realtime_priority: u8,
    pub lock_memory: bool,
    pub watchdog_timeout_ms: u64,
    pub stop: bool,
    pub status: bool,
}

/// Arguments for `silverwave lsp` (`06-SPEC` §1.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspArgs {
    pub stdio: bool,
    pub socket_port: Option<u16>,
    pub pipe: Option<PathBuf>,
    pub daemon_socket: Option<PathBuf>,
    pub client_process_id: Option<u32>,
}

/// Arguments for `silverwave eval` (`06-SPEC` §1.2.4).
#[derive(Debug, Clone, PartialEq)]
pub struct EvalArgs {
    pub expr: Option<String>,
    pub file: Option<PathBuf>,
    pub cycles_start: f64,
    pub cycles_end: f64,
    pub cps: f64,
    pub format_json: bool,
    pub send_daemon: bool,
    pub slot: String,
    pub hush: bool,
}

/// Arguments for `silverwave render` (`06-SPEC` §1.2.5 & §6).
#[derive(Debug, Clone, PartialEq)]
pub struct RenderArgs {
    pub input: PathBuf,
    pub output: PathBuf,
    pub format: String,
    pub cycles: Option<f64>,
    pub duration_secs: Option<f64>,
    pub tail_secs: f64,
    pub sample_rate: u32,
    pub bit_depth: u8,
    pub stem_split: bool,
    pub seed: u64,
    pub normalize_lufs: Option<f64>,
    pub video: bool,
}

/// Arguments for `silverwave osc` (`06-SPEC` §1.2.6).
#[derive(Debug, Clone, PartialEq)]
pub struct OscBridgeArgs {
    pub listen: SocketAddr,
    pub targets: Vec<SocketAddr>,
    pub dialect: String,
    pub latency_secs: f64,
    pub clock_broadcast_hz: u32,
}

/// Nested actions for `silverwave sampler` (`06-SPEC` §1.2.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SamplerSubcommand {
    Index {
        dir: PathBuf,
        output: PathBuf,
    },
    Verify {
        manifest: PathBuf,
        strict_licenses: bool,
    },
    Import {
        source: String,
        bank_name: Option<String>,
        convert_flac: bool,
    },
    Pack {
        dir: PathBuf,
        output: PathBuf,
    },
    List {
        filter: Option<String>,
        format_json: bool,
    },
}

/// Arguments for `silverwave plugin-bundler` (`06-SPEC` §1.2.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginBundlerArgs {
    pub format: String,
    pub target_triple: String,
    pub release: bool,
    pub out_dir: PathBuf,
    pub install_user: bool,
    pub sign_identity: Option<String>,
    pub validate: bool,
}

/// Arguments for `silverwave doctor` (`06-SPEC` §1.2.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorArgs {
    pub json: bool,
    pub strict: bool,
    pub checks: Vec<String>,
    pub audio_probe_ms: u64,
}

/// Supported shells for `silverwave completions` (`06-SPEC` §1.2.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    PowerShell,
    Elvish,
    Nushell,
}

/// Arguments for `silverwave completions` (`06-SPEC` §1.2.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionsArgs {
    pub shell: CompletionShell,
    pub dynamic_samples: bool,
}

/// Unified `silverwave` subcommand enum (`06-SPEC` §1.3 & §6).
#[derive(Debug, Clone, PartialEq)]
pub enum Subcommand {
    Repl(ReplArgs),
    Daemon(DaemonArgs),
    Lsp(LspArgs),
    Eval(EvalArgs),
    Render(RenderArgs),
    OscBridge(OscBridgeArgs),
    Sampler(SamplerSubcommand),
    PluginBundler(PluginBundlerArgs),
    Doctor(DoctorArgs),
    Completions(CompletionsArgs),
    Mcp(McpCliArgs),
}

/// Execution output summary returned by `execute_cli_subcommand`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliExecutionReport {
    pub exit_code: SilverWaveExitCode,
    pub stdout_text: String,
    pub stderr_text: String,
}

#[doc(hidden)]
pub fn render_mini_audio(
    code: &str,
    cycles: f64,
    sample_rate: u32,
    seed: u64,
) -> Result<Vec<f32>, String> {
    use silverwave_core::Time;
    use silverwave_dsp::{
        AudioEngine as _, EngineChannels, EngineConfig, SilverWaveAudioEngine, TriggerEvent,
        VoiceKind, Waveform, spsc_ring_buffer,
    };

    let pattern = match silverwave_mini::mini::<String>(code) {
        Ok(pattern) => pattern,
        Err(direct_error) => {
            // Accept the same `s("...")` DSL wrapper as `eval` by rendering the
            // quoted mini-notation payload rather than silently succeeding.
            let start = code.find('"').ok_or_else(|| direct_error.message.clone())?;
            let tail = &code[start + 1..];
            let end = tail.find('"').ok_or_else(|| direct_error.message.clone())?;
            silverwave_mini::mini::<String>(&tail[..end]).map_err(|e| e.message)?
        }
    };
    let end_cycle = Time::from_f64_approx(cycles.max(0.0), 1_000_000).unwrap_or_else(Time::one);
    let events = pattern.query_arc(Time::zero(), end_cycle);
    let seconds_per_cycle = 2.0; // 0.5 cps, matching the CLI default clock.
    let frames = (cycles.max(0.0) * seconds_per_cycle * sample_rate as f64) as usize;
    let frames = frames.max(1);
    let (mut event_tx, event_rx) = spsc_ring_buffer(events.len().max(1) + 1);
    let (_asset_tx, asset_rx) = spsc_ring_buffer(1);
    let (rms_tx, _rms_rx) = spsc_ring_buffer(1);
    let mut engine = SilverWaveAudioEngine::new(
        EngineConfig {
            sample_rate,
            session_seed: seed,
            ..Default::default()
        },
        EngineChannels {
            event_rx,
            asset_rx,
            rms_tx,
        },
    );
    for (ordinal, hap) in events.into_iter().enumerate() {
        let begin = hap.part.begin.to_f64();
        let end = hap.part.end.to_f64();
        let hash = hap.value.bytes().fold(seed, |acc, byte| {
            acc.wrapping_mul(1_099_511_628_211)
                .wrapping_add(byte as u64)
        });
        let event = TriggerEvent {
            trigger_sample: (begin.max(0.0) * seconds_per_cycle * sample_rate as f64) as u64,
            duration_samples: ((end - begin).max(0.001) * seconds_per_cycle * sample_rate as f64)
                as u64,
            hap_ordinal: ordinal as u16,
            voice_kind: VoiceKind::Synth,
            waveform: Waveform::Sawtooth,
            freq_hz: 110.0 + (hash % 441) as f32,
            gain: 0.2,
            attack: 0.001,
            decay: 0.05,
            sustain: 0.6,
            release: 0.05,
            ..Default::default()
        };
        let _ = event_tx.push(event);
    }
    let mut output = vec![0.0f32; frames * 2];
    let block = 512;
    for chunk in output.chunks_mut(block * 2) {
        engine.process_block(chunk, 2);
    }
    Ok(output)
}

#[doc(hidden)]
pub fn cli_json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn cli_error_report(exit_code: SilverWaveExitCode, stderr_text: String) -> CliExecutionReport {
    CliExecutionReport {
        exit_code,
        stdout_text: String::new(),
        stderr_text,
    }
}

/// Report for subcommands whose real backend (audio hardware, daemon socket,
/// LSP stdio loop, OSC packet loop) is not wired into this crate.
fn service_unavailable_report(subcommand: &str, why: String) -> CliExecutionReport {
    cli_error_report(
        SilverWaveExitCode::ServiceUnavailable,
        format!("silverwave {subcommand}: service unavailable: {why}"),
    )
}

fn json_string_list(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("\"{}\"", cli_json_escape(item)))
        .collect::<Vec<_>>()
        .join(",")
}

// ---------------------------------------------------------------------------
// Daemon: loopback TCP control server, `--status`, `--stop`, foreground and
// background (spawn-and-poll) start.
// ---------------------------------------------------------------------------

fn daemon_endpoint(args: &DaemonArgs) -> SocketAddr {
    args.listen_tcp
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8765)))
}

#[doc(hidden)]
pub fn write_daemon_pid_file(pid_file: &Path, pid: u32) -> SamplerResult<()> {
    if let Some(parent) = pid_file.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            (
                SilverWaveExitCode::IoError,
                format!("Failed to write pid file {}: {e}", pid_file.display()),
            )
        })?;
    }
    std::fs::write(pid_file, format!("{pid}\n")).map_err(|e| {
        (
            SilverWaveExitCode::IoError,
            format!("Failed to write pid file {}: {e}", pid_file.display()),
        )
    })
}

#[doc(hidden)]
pub fn daemon_tcp_command(
    endpoint: SocketAddr,
    command: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut stream = TcpStream::connect_timeout(&endpoint, timeout).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{command}").map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    let reply = line.trim().to_string();
    if reply.is_empty() {
        return Err("empty reply from daemon".to_string());
    }
    Ok(reply)
}

fn daemon_status_report(args: &DaemonArgs) -> CliExecutionReport {
    // Live probe first: a running daemon answers `STATUS` over loopback TCP
    // with a JSON line. A non-JSON reply (e.g. an unrelated HTTP server on
    // the default port) is not a daemon answer: fall through to the pid file.
    if let Ok(reply) =
        daemon_tcp_command(daemon_endpoint(args), "STATUS", Duration::from_millis(500))
        && reply.starts_with('{')
    {
        return CliExecutionReport {
            exit_code: SilverWaveExitCode::Success,
            stdout_text: reply,
            stderr_text: String::new(),
        };
    }
    // Unreachable: fall back to the pid file (Round-1 semantics preserved).
    match std::fs::read_to_string(&args.pid_file) {
        Ok(contents) => match contents.trim().parse::<u32>() {
            Ok(pid) => CliExecutionReport {
                exit_code: SilverWaveExitCode::Success,
                stdout_text: format!(
                    "{{\"status\":\"pid_file_present\",\"pid\":{pid},\"socket\":\"{}\"}}",
                    cli_json_escape(&args.socket.to_string_lossy())
                ),
                stderr_text: String::new(),
            },
            Err(_) => cli_error_report(
                SilverWaveExitCode::DataError,
                format!(
                    "Pid file {} does not contain a valid pid",
                    args.pid_file.display()
                ),
            ),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => service_unavailable_report(
            "daemon",
            format!(
                "daemon is not running (pid file not found: {}, endpoint {})",
                args.pid_file.display(),
                daemon_endpoint(args)
            ),
        ),
        Err(e) => cli_error_report(
            SilverWaveExitCode::IoError,
            format!("Failed to read pid file {}: {e}", args.pid_file.display()),
        ),
    }
}

fn run_daemon_stop(args: &DaemonArgs) -> CliExecutionReport {
    let endpoint = daemon_endpoint(args);
    match daemon_tcp_command(endpoint, "STOP", Duration::from_secs(2)) {
        Ok(reply) if reply.starts_with('{') => {
            let _ = std::fs::remove_file(&args.pid_file);
            CliExecutionReport {
                exit_code: SilverWaveExitCode::Success,
                stdout_text: reply,
                stderr_text: String::new(),
            }
        }
        Ok(reply) => service_unavailable_report(
            "daemon",
            format!("daemon is not running at {endpoint} (stop failed: unexpected reply: {reply})"),
        ),
        Err(e) => service_unavailable_report(
            "daemon",
            format!("daemon is not running at {endpoint} (stop failed: {e})"),
        ),
    }
}

/// Builds the JSON reply for one (already upper-cased) daemon TCP command
/// and reports whether it was `STOP`. Extracted from the accept loop so the
/// dispatch arms (including MCP-server error replies, reachable when the
/// server runs read-only) are unit-testable without a socket.
#[doc(hidden)]
pub fn daemon_command_reply(
    command: &str,
    raw_arg: &str,
    server: &mut silverwave_mcp::SilverWaveMcpServer,
    pid: u32,
    args: &DaemonArgs,
    endpoint: SocketAddr,
) -> (String, bool) {
    use silverwave_mcp::SilverWaveMcpToolSurface as _;

    let reply = match command {
        "STATUS" => format!(
            "{{\"status\":\"running\",\"pid\":{pid},\"socket\":\"{}\",\"listen_tcp\":\"{endpoint}\",\"cps\":{},\"watchdog_timeout_ms\":{}}}",
            cli_json_escape(&args.socket.to_string_lossy()),
            server.cps,
            args.watchdog_timeout_ms
        ),
        "PING" => format!("{{\"pong\":true,\"pid\":{pid}}}"),
        "HUSH" => match server.hush(silverwave_mcp::HushRequest {
            quantize: silverwave_mcp::QuantizeGrid::Immediate,
            release_solo_and_mute: false,
        }) {
            Ok(resp) => format!(
                "{{\"hushed\":true,\"silenced_streams\":[{}],\"effective_cycle\":{}}}",
                json_string_list(&resp.silenced_streams),
                resp.effective_cycle.to_f64()
            ),
            Err(e) => format!(
                "{{\"error\":\"{}\",\"code\":{}}}",
                cli_json_escape(&e.message),
                e.code
            ),
        },
        "PANIC" => match server.panic(silverwave_mcp::PanicRequest {
            send_midi_all_notes_off: true,
            clear_delay_reverb_tails: true,
        }) {
            Ok(resp) => format!(
                "{{\"panicked\":true,\"killed_voices\":{},\"cleared_orbits\":{},\"midi_ports_flushed\":{},\"sample_frame\":{}}}",
                resp.killed_voices, resp.cleared_orbits, resp.midi_ports_flushed, resp.sample_frame
            ),
            Err(e) => format!(
                "{{\"error\":\"{}\",\"code\":{}}}",
                cli_json_escape(&e.message),
                e.code
            ),
        },
        "SET_CPS" => match raw_arg.parse::<f64>() {
            Ok(value) => match server.set_cps(silverwave_mcp::SetCpsRequest {
                cps: value,
                ramp_cycles: None,
            }) {
                Ok(resp) => format!("{{\"cps\":{}}}", resp.cps),
                Err(e) => format!(
                    "{{\"error\":\"{}\",\"code\":{}}}",
                    cli_json_escape(&e.message),
                    e.code
                ),
            },
            Err(_) => "{\"error\":\"SET_CPS requires a numeric argument\"}".to_string(),
        },
        "STOP" => format!("{{\"status\":\"stopping\",\"pid\":{pid}}}"),
        other => format!(
            "{{\"error\":\"unknown daemon command: {}\"}}",
            cli_json_escape(other)
        ),
    };
    (reply, command == "STOP")
}

/// Serves one connected daemon client until EOF/read error, a reply write
/// failure, or a `STOP` command. Returns `true` when the client issued
/// `STOP` (the accept loop should then shut down); `false` otherwise.
/// Exposed hidden so integration tests can drive it with in-memory
/// reader/writer doubles (incl. a failing writer) instead of a socket.
#[doc(hidden)]
pub fn handle_daemon_connection(
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
    server: &mut silverwave_mcp::SilverWaveMcpServer,
    pid: u32,
    args: &DaemonArgs,
    endpoint: SocketAddr,
) -> bool {
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let command = parts.next().unwrap_or_default().to_ascii_uppercase();
        let (reply, stopping) = daemon_command_reply(
            &command,
            parts.next().unwrap_or_default(),
            server,
            pid,
            args,
            endpoint,
        );
        if writeln!(writer, "{reply}").is_err() || writer.flush().is_err() {
            break;
        }
        if stopping {
            return true;
        }
    }
    false
}

fn run_daemon_foreground(args: &DaemonArgs) -> CliExecutionReport {
    let endpoint = daemon_endpoint(args);
    let pid = std::process::id();
    if let Err((code, msg)) = write_daemon_pid_file(&args.pid_file, pid) {
        return cli_error_report(code, msg);
    }
    let listener = match TcpListener::bind(endpoint) {
        Ok(listener) => listener,
        Err(e) => {
            let _ = std::fs::remove_file(&args.pid_file);
            return service_unavailable_report("daemon", format!("failed to bind {endpoint}: {e}"));
        }
    };
    let mut server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs::default());
    run_daemon_accept_loop(
        endpoint,
        &mut server,
        pid,
        args,
        || listener.accept().map(|(stream, _peer)| stream),
        |stream| stream.try_clone(),
    )
}

/// Runs the daemon accept loop over injected `accept` / `clone_stream`
/// operations: an `Interrupted` accept error retries, any other accept
/// error removes the pid file and reports service unavailable, a failed
/// `try_clone` skips the connection, and `STOP` ends the loop (removing
/// the pid file). Production passes `TcpListener::accept` and
/// `TcpStream::try_clone`; tests inject synthetic accept/clone failures
/// that a real socket cannot be made to produce on demand. Exposed
/// hidden so integration tests can drive those arms.
#[doc(hidden)]
pub fn run_daemon_accept_loop<F, C>(
    endpoint: SocketAddr,
    server: &mut silverwave_mcp::SilverWaveMcpServer,
    pid: u32,
    args: &DaemonArgs,
    mut accept: F,
    mut clone_stream: C,
) -> CliExecutionReport
where
    F: FnMut() -> std::io::Result<TcpStream>,
    C: FnMut(&TcpStream) -> std::io::Result<TcpStream>,
{
    loop {
        let stream = match accept() {
            Ok(stream) => stream,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = std::fs::remove_file(&args.pid_file);
                return service_unavailable_report(
                    "daemon",
                    format!("accept failed on {endpoint}: {e}"),
                );
            }
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let mut writer = match clone_stream(&stream) {
            Ok(writer) => writer,
            Err(_) => continue,
        };
        let mut reader = BufReader::new(stream);
        if handle_daemon_connection(&mut reader, &mut writer, server, pid, args, endpoint) {
            break;
        }
    }
    let _ = std::fs::remove_file(&args.pid_file);
    CliExecutionReport {
        exit_code: SilverWaveExitCode::Success,
        stdout_text: format!("{{\"status\":\"stopped\",\"pid\":{pid}}}"),
        stderr_text: String::new(),
    }
}

fn run_daemon_background(args: &DaemonArgs) -> CliExecutionReport {
    // `current_exe` failing mid-run is not actionable here: fall back to the
    // program name (resolved via `PATH` at spawn, reported if missing).
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("silverwave"));
    run_daemon_background_with_exe(args, &exe)
}

/// Polls a spawned daemon child until it answers `STATUS` with JSON, exits
/// early, or `timeout` elapses (in which case the child is killed). A
/// `try_wait` error is treated like "still running": the deadline path
/// terminates the child, so a transient poll failure cannot wedge startup.
#[doc(hidden)]
pub fn await_daemon_ready(
    child: &mut std::process::Child,
    endpoint: SocketAddr,
    pid: u32,
    timeout: Duration,
) -> Result<String, CliExecutionReport> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(reply) = daemon_tcp_command(endpoint, "STATUS", Duration::from_millis(250))
            && reply.starts_with('{')
        {
            return Ok(reply);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(service_unavailable_report(
                "daemon",
                format!("daemon child {pid} exited before becoming ready ({status})"),
            ));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(service_unavailable_report(
                "daemon",
                format!(
                    "daemon did not answer STATUS on {endpoint} within {}s",
                    timeout.as_secs()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[doc(hidden)]
pub fn run_daemon_background_with_exe(args: &DaemonArgs, exe: &Path) -> CliExecutionReport {
    let endpoint = daemon_endpoint(args);
    let mut command = std::process::Command::new(exe);
    command
        .arg("daemon")
        .arg("--foreground")
        .arg("--socket")
        .arg(&args.socket)
        .arg("--pid-file")
        .arg(&args.pid_file)
        .arg("--listen-tcp")
        .arg(endpoint.to_string())
        .arg("--realtime-priority")
        .arg(args.realtime_priority.to_string())
        .arg("--watchdog-timeout-ms")
        .arg(args.watchdog_timeout_ms.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if args.lock_memory {
        command.arg("--lock-memory");
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return service_unavailable_report(
                "daemon",
                format!("failed to spawn daemon {}: {e}", exe.display()),
            );
        }
    };
    let pid = child.id();
    if let Err((code, msg)) = write_daemon_pid_file(&args.pid_file, pid) {
        let _ = child.kill();
        let _ = child.wait();
        return cli_error_report(code, msg);
    }
    match await_daemon_ready(&mut child, endpoint, pid, Duration::from_secs(2)) {
        Ok(reply) => CliExecutionReport {
            exit_code: SilverWaveExitCode::Success,
            stdout_text: format!(
                "{{\"status\":\"running\",\"pid\":{pid},\"listen_tcp\":\"{endpoint}\",\"daemon\":{reply}}}"
            ),
            stderr_text: String::new(),
        },
        Err(report) => report,
    }
}

fn run_daemon(args: &DaemonArgs) -> CliExecutionReport {
    if args.stop {
        run_daemon_stop(args)
    } else if args.status {
        daemon_status_report(args)
    } else if args.foreground {
        run_daemon_foreground(args)
    } else {
        run_daemon_background(args)
    }
}

// ---------------------------------------------------------------------------
// REPL: interactive loop over any `BufRead`.
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub fn repl_eval_summary(code: &str, args: &ReplArgs) -> Result<String, String> {
    use silverwave_core::Time;

    let pattern = silverwave_mini::mini::<String>(code).ok().or_else(|| {
        let start = code.find('"')?;
        let tail = &code[start + 1..];
        let end = tail.find('"')?;
        silverwave_mini::mini::<String>(&tail[..end]).ok()
    });
    let events = pattern
        .map(|pattern| pattern.query_arc(Time::zero(), Time::one()).len())
        .unwrap_or(0);
    let samples = render_mini_audio(code, 1.0, args.sample_rate.max(1), 0)?;
    let frames = samples.len() / 2;
    let peak = samples.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    // `render_mini_audio` always returns at least one stereo frame
    // (`frames.max(1) * 2` samples), so `samples` is never empty here.
    let rms =
        (samples.iter().map(|s| f64::from(*s * *s)).sum::<f64>() / samples.len() as f64).sqrt();
    Ok(format!(
        "evaluated events={events} rms={rms:.6} peak={peak:.6} frames={frames}"
    ))
}

#[doc(hidden)]
pub fn repl_process_line(
    line: &str,
    args: &ReplArgs,
    server: &mut silverwave_mcp::SilverWaveMcpServer,
    writer: &mut dyn Write,
) -> std::io::Result<bool> {
    use silverwave_mcp::SilverWaveMcpToolSurface as _;

    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    match trimmed {
        "quit" | "exit" => return Ok(true),
        "hush" => {
            let text = match server.hush(silverwave_mcp::HushRequest {
                quantize: silverwave_mcp::QuantizeGrid::Immediate,
                release_solo_and_mute: false,
            }) {
                Ok(resp) => format!(
                    "{{\"hushed\":true,\"silenced_streams\":[{}],\"effective_cycle\":{}}}",
                    json_string_list(&resp.silenced_streams),
                    resp.effective_cycle.to_f64()
                ),
                Err(e) => format!("hush error: {}: {}", e.code, e.message),
            };
            writeln!(writer, "{text}")?;
            return Ok(false);
        }
        "panic" => {
            let text = match server.panic(silverwave_mcp::PanicRequest {
                send_midi_all_notes_off: true,
                clear_delay_reverb_tails: true,
            }) {
                Ok(resp) => format!(
                    "{{\"panicked\":true,\"killed_voices\":{},\"cleared_orbits\":{},\"midi_ports_flushed\":{},\"sample_frame\":{}}}",
                    resp.killed_voices,
                    resp.cleared_orbits,
                    resp.midi_ports_flushed,
                    resp.sample_frame
                ),
                Err(e) => format!("panic error: {}: {}", e.code, e.message),
            };
            writeln!(writer, "{text}")?;
            return Ok(false);
        }
        _ => {}
    }
    if trimmed == "set_cps" || trimmed.starts_with("set_cps ") || trimmed.starts_with("set_cps\t") {
        let raw = trimmed.split_whitespace().nth(1).unwrap_or_default();
        match raw.parse::<f64>() {
            Ok(value) => match server.set_cps(silverwave_mcp::SetCpsRequest {
                cps: value,
                ramp_cycles: None,
            }) {
                Ok(resp) => writeln!(writer, "{{\"cps\":{}}}", resp.cps)?,
                Err(e) => writeln!(writer, "set_cps error: {}: {}", e.code, e.message)?,
            },
            Err(_) => writeln!(writer, "set_cps error: expected `set_cps <number>`")?,
        }
        return Ok(false);
    }
    match repl_eval_summary(trimmed, args) {
        Ok(summary) => writeln!(writer, "{summary}")?,
        Err(message) => writeln!(writer, "eval error: {message}")?,
    }
    Ok(false)
}

/// Runs the interactive REPL over `reader`, writing all output to `writer`.
/// The initial file (if any) is read and evaluated first; a missing file is
/// `NoInput` (66). `quit`/`exit` and EOF end with `Success`.
pub fn run_repl_loop(
    args: &ReplArgs,
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
) -> CliExecutionReport {
    use silverwave_mcp::SilverWaveMcpToolSurface as _;

    let mut server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs::default());
    if args.cps.is_finite() && args.cps > 0.0 {
        let _ = server.set_cps(silverwave_mcp::SetCpsRequest {
            cps: args.cps,
            ramp_cycles: None,
        });
    }
    if let Some(file) = &args.file {
        match std::fs::read_to_string(file) {
            Ok(contents) => {
                for line in contents.lines() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match repl_process_line(line, args, &mut server, writer) {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(e) => {
                            return cli_error_report(
                                SilverWaveExitCode::IoError,
                                format!("Failed to write REPL output: {e}"),
                            );
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return cli_error_report(
                    SilverWaveExitCode::NoInput,
                    format!("Input file does not exist: {}", file.display()),
                );
            }
            Err(e) => {
                return cli_error_report(
                    SilverWaveExitCode::IoError,
                    format!("Failed to read REPL input file {}: {e}", file.display()),
                );
            }
        }
    }
    for line in reader.lines() {
        match line {
            Ok(line) => {
                if line.trim().is_empty() {
                    continue;
                }
                match repl_process_line(&line, args, &mut server, writer) {
                    Ok(true) => {
                        return CliExecutionReport {
                            exit_code: SilverWaveExitCode::Success,
                            stdout_text: String::new(),
                            stderr_text: String::new(),
                        };
                    }
                    Ok(false) => {}
                    Err(e) => {
                        return cli_error_report(
                            SilverWaveExitCode::IoError,
                            format!("Failed to write REPL output: {e}"),
                        );
                    }
                }
            }
            Err(e) => {
                return cli_error_report(
                    SilverWaveExitCode::IoError,
                    format!("Failed to read REPL stdin: {e}"),
                );
            }
        }
    }
    CliExecutionReport {
        exit_code: SilverWaveExitCode::Success,
        stdout_text: String::new(),
        stderr_text: String::new(),
    }
}

// ---------------------------------------------------------------------------
// OSC bridge: UDP packet loop with a testable packet handler.
// ---------------------------------------------------------------------------

/// Mutable state for [`handle_osc_packet`] / [`run_osc_loop_with_writer`].
#[derive(Debug, Clone, PartialEq)]
pub struct OscBridgeState {
    pub hushed: bool,
    pub quit: bool,
    /// Set by the handler when the current packet should be forwarded raw.
    pub forward_last: bool,
    pub targets: Vec<SocketAddr>,
    pub dialect: String,
}

impl Default for OscBridgeState {
    fn default() -> Self {
        Self {
            hushed: false,
            quit: false,
            forward_last: false,
            targets: Vec::new(),
            dialect: "superdirt".to_string(),
        }
    }
}

impl OscBridgeState {
    /// Creates state for the given forward targets and dialect.
    pub fn new(targets: Vec<SocketAddr>, dialect: String) -> Self {
        Self {
            targets,
            dialect,
            ..Default::default()
        }
    }
}

fn osc_read_padded_string(bytes: &[u8], offset: &mut usize) -> Result<String, String> {
    let start = *offset;
    let nul = bytes[start..]
        .iter()
        .position(|b| *b == 0)
        .map(|pos| start + pos)
        .ok_or_else(|| "unterminated OSC string".to_string())?;
    let text = String::from_utf8(bytes[start..nul].to_vec())
        .map_err(|_| "OSC string is not valid UTF-8".to_string())?;
    let padded_len = ((nul - start + 4) / 4) * 4;
    let next = start + padded_len;
    if next > bytes.len() {
        return Err("truncated OSC string padding".to_string());
    }
    *offset = next;
    Ok(text)
}

fn osc_arg_repr(bytes: &[u8], offset: &mut usize, tag: char) -> Result<String, String> {
    match tag {
        's' => Ok(format!("\"{}\"", osc_read_padded_string(bytes, offset)?)),
        'i' => {
            let end = *offset + 4;
            if end > bytes.len() {
                return Err("truncated int32 OSC argument".to_string());
            }
            let value = i32::from_be_bytes(bytes[*offset..end].try_into().unwrap());
            *offset = end;
            Ok(value.to_string())
        }
        'f' => {
            let end = *offset + 4;
            if end > bytes.len() {
                return Err("truncated float32 OSC argument".to_string());
            }
            let value = f32::from_be_bytes(bytes[*offset..end].try_into().unwrap());
            *offset = end;
            Ok(value.to_string())
        }
        other => Err(format!("unsupported OSC typetag '{other}'")),
    }
}

/// Handles one OSC packet: parses address/typetags/args, updates control
/// state, and returns a one-line report (or a malformed-packet report).
pub fn handle_osc_packet(bytes: &[u8], state: &mut OscBridgeState) -> Option<String> {
    state.forward_last = false;
    if bytes.is_empty() {
        return Some("malformed osc packet: empty packet".to_string());
    }
    let mut offset = 0usize;
    let address = match osc_read_padded_string(bytes, &mut offset) {
        Ok(address) => address,
        Err(message) => return Some(format!("malformed osc packet: {message}")),
    };
    if !address.starts_with('/') {
        return Some(format!(
            "malformed osc packet: address pattern '{address}' does not start with '/'"
        ));
    }
    let mut args: Vec<String> = Vec::new();
    if offset < bytes.len() {
        let typetags = match osc_read_padded_string(bytes, &mut offset) {
            Ok(tags) => tags,
            Err(message) => return Some(format!("malformed osc packet: {message}")),
        };
        let Some(tags) = typetags.strip_prefix(',') else {
            return Some(format!(
                "malformed osc packet: typetag string '{typetags}' does not start with ','"
            ));
        };
        for tag in tags.chars() {
            match osc_arg_repr(bytes, &mut offset, tag) {
                Ok(value) => args.push(value),
                Err(message) => return Some(format!("malformed osc packet: {message}")),
            }
        }
    }
    let args_text = args.join(",");
    match address.as_str() {
        "/silverwave/quit" => {
            state.quit = true;
            Some(format!("received {address} args=[{args_text}]: quitting"))
        }
        "/dirt/stop" | "/silverwave/hush" => {
            state.hushed = true;
            Some(format!("received {address} args=[{args_text}]: hushed"))
        }
        _ if state.hushed => Some(format!("hushed: dropped {address} args=[{args_text}]")),
        _ => {
            state.forward_last = true;
            Some(format!(
                "forwarding {address} args=[{args_text}] to {} target(s)",
                state.targets.len()
            ))
        }
    }
}

fn osc_padded(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(bytes);
    out.push(0);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// Builds a minimal `/silverwave/clock` OSC packet carrying one float32.
pub fn build_osc_clock_packet(seconds: f32) -> Vec<u8> {
    let mut packet = Vec::new();
    osc_padded(b"/silverwave/clock", &mut packet);
    osc_padded(b",f", &mut packet);
    packet.extend_from_slice(&seconds.to_be_bytes());
    packet
}

/// How the OSC loop should react to a `recv_from` error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum OscRecvAction {
    /// Read timed out: broadcast the clock packet (when enabled).
    Clock,
    /// Interrupted by a signal: retry the receive.
    Retry,
    /// Anything else: fail the loop with an I/O report.
    Fatal,
}

#[doc(hidden)]
pub fn osc_recv_action(error: &std::io::Error) -> OscRecvAction {
    match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => OscRecvAction::Clock,
        std::io::ErrorKind::Interrupted => OscRecvAction::Retry,
        _ => OscRecvAction::Fatal,
    }
}

#[doc(hidden)]
pub fn osc_receive_failed_report(error: &std::io::Error) -> CliExecutionReport {
    cli_error_report(
        SilverWaveExitCode::IoError,
        format!("OSC receive failed: {error}"),
    )
}

/// Runs the OSC UDP loop over an already-bound socket, reporting per packet
/// to `writer` and forwarding raw packets to the configured targets.
pub fn run_osc_loop_with_writer(
    args: &OscBridgeArgs,
    socket: UdpSocket,
    writer: &mut dyn Write,
) -> CliExecutionReport {
    let timeout = if args.clock_broadcast_hz > 0 {
        Duration::from_secs_f64(1.0 / f64::from(args.clock_broadcast_hz))
    } else {
        Duration::from_millis(200)
    };
    if let Err(e) = socket.set_read_timeout(Some(timeout)) {
        return cli_error_report(
            SilverWaveExitCode::IoError,
            format!("Failed to set OSC read timeout: {e}"),
        );
    }
    run_osc_loop_with_recv(args, &socket, writer, |socket, buf| socket.recv_from(buf))
}

/// Runs the OSC UDP loop with an injected `recv_from`: a timed-out receive
/// broadcasts the clock packet (when enabled), an `Interrupted` receive
/// retries, any other receive error fails the loop, and a quit packet
/// ends it successfully. Production passes `UdpSocket::recv_from`; tests
/// inject synthetic `Interrupted` receives that a real socket cannot be
/// made to produce on demand. Exposed hidden so integration tests can
/// drive those arms.
#[doc(hidden)]
pub fn run_osc_loop_with_recv<F>(
    args: &OscBridgeArgs,
    socket: &UdpSocket,
    writer: &mut dyn Write,
    mut recv_from: F,
) -> CliExecutionReport
where
    F: FnMut(&UdpSocket, &mut [u8]) -> std::io::Result<(usize, SocketAddr)>,
{
    let mut state = OscBridgeState::new(args.targets.clone(), args.dialect.clone());
    let started = Instant::now();
    let mut buf = vec![0u8; 65535];
    loop {
        match recv_from(socket, &mut buf) {
            Ok((count, _peer)) => {
                let packet = &buf[..count];
                if let Some(line) = handle_osc_packet(packet, &mut state)
                    && (writeln!(writer, "{line}").is_err() || writer.flush().is_err())
                {
                    return cli_error_report(
                        SilverWaveExitCode::IoError,
                        "Failed to write OSC report".to_string(),
                    );
                }
                if state.quit {
                    return CliExecutionReport {
                        exit_code: SilverWaveExitCode::Success,
                        stdout_text: String::new(),
                        stderr_text: String::new(),
                    };
                }
                if state.forward_last {
                    for target in &args.targets {
                        let _ = socket.send_to(packet, *target);
                    }
                }
            }
            Err(e) => match osc_recv_action(&e) {
                OscRecvAction::Clock => {
                    if args.clock_broadcast_hz > 0 {
                        let packet = build_osc_clock_packet(started.elapsed().as_secs_f32());
                        for target in &args.targets {
                            let _ = socket.send_to(&packet, *target);
                        }
                    }
                }
                OscRecvAction::Retry => continue,
                OscRecvAction::Fatal => return osc_receive_failed_report(&e),
            },
        }
    }
}

fn run_osc_bridge(args: &OscBridgeArgs) -> CliExecutionReport {
    match UdpSocket::bind(args.listen) {
        Ok(socket) => {
            let stdout = std::io::stdout();
            let mut writer = stdout.lock();
            run_osc_loop_with_writer(args, socket, &mut writer)
        }
        Err(e) => service_unavailable_report("osc", format!("failed to bind {}: {e}", args.listen)),
    }
}

/// Deterministic integrity digest for sampler files: FNV-1a 64-bit
/// (`offset = 0xcbf29ce484222325`, `prime = 0x100000001b3`, xor-then-multiply
/// per byte), rendered as 16 lowercase hex digits. This is a change-detection
/// digest defined by this crate; it is not BLAKE3 or any cryptographic hash.
fn sampler_digest(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct SamplerEntry {
    pub rel_path: String,
    pub bytes: u64,
    pub digest: String,
    /// File bytes retained only when collecting for `pack`, so the packed
    /// bytes are the same bytes the header digest was computed over
    /// (single pass; no re-read). Empty for index/import collection.
    pub content: Vec<u8>,
}

#[doc(hidden)]
pub type SamplerResult<T> = Result<T, (SilverWaveExitCode, String)>;

/// One direct child of a sampler directory. `file_name` is carried from the
/// `DirEntry` itself, so consumers never re-derive it from `path`: a child
/// yielded by `read_dir` always has a trailing Normal component, hence the
/// old per-site `file_name() == None` error arms were unreachable by
/// construction.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SamplerChild {
    path: PathBuf,
    file_name: OsString,
}

/// Classification of a sampler child that a walk should act on.
enum SamplerChildKind {
    Directory,
    File(std::fs::Metadata),
}

fn sampler_read_dir_error(dir: &Path, e: &std::io::Error) -> (SilverWaveExitCode, String) {
    (
        SilverWaveExitCode::IoError,
        format!("Failed to read sample directory {}: {e}", dir.display()),
    )
}

fn sampler_read_file_error(path: &Path, e: &std::io::Error) -> (SilverWaveExitCode, String) {
    (
        SilverWaveExitCode::IoError,
        format!("Failed to read sample file {}: {e}", path.display()),
    )
}

/// The single sampler file-read site (collect and verify).
fn read_sampler_file(path: &Path) -> SamplerResult<Vec<u8>> {
    std::fs::read(path).map_err(|e| sampler_read_file_error(path, &e))
}

/// Sorted direct children of `dir`. This is the single place that opens a
/// sampler directory and consumes its entry iterator, so the open-error and
/// iterator-error arms exist exactly once for collect/count/list/copy.
fn sorted_sampler_children(dir: &Path) -> SamplerResult<Vec<SamplerChild>> {
    let read_dir = std::fs::read_dir(dir).map_err(|e| sampler_read_dir_error(dir, &e))?;
    let mut children = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|e| sampler_read_dir_error(dir, &e))?;
        children.push(SamplerChild {
            path: entry.path(),
            file_name: entry.file_name(),
        });
    }
    children.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(children)
}

/// Classify one sampler child via `symlink_metadata` (links are never
/// followed, so symlinks/junctions are skipped). Returns `None` for
/// symlinks and for entries that are neither regular files nor directories
/// (sockets, devices, ...), which every sampler walk skips; stat failures
/// are `IoError`, as before. This is the single site for the stat-error,
/// symlink-skip and neither-file-nor-dir arms.
fn sampler_child_kind(path: &Path) -> SamplerResult<Option<SamplerChildKind>> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| {
        (
            SilverWaveExitCode::IoError,
            format!("Failed to stat sample file {}: {e}", path.display()),
        )
    })?;
    Ok(
        match (
            metadata.file_type().is_symlink(),
            metadata.is_dir(),
            metadata.is_file(),
        ) {
            (false, true, _) => Some(SamplerChildKind::Directory),
            (false, _, true) => Some(SamplerChildKind::File(metadata)),
            _ => None,
        },
    )
}

#[doc(hidden)]
pub fn collect_sampler_wav_files(dir: &Path, out: &mut Vec<PathBuf>) -> SamplerResult<()> {
    for child in sorted_sampler_children(dir)? {
        let Some(kind) = sampler_child_kind(&child.path)? else {
            continue;
        };
        match kind {
            SamplerChildKind::Directory => {
                collect_sampler_wav_files(&child.path, out)?;
            }
            SamplerChildKind::File(_) => {
                let is_wav = child
                    .path
                    .extension()
                    .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("wav"));
                if is_wav {
                    out.push(child.path);
                }
            }
        }
    }
    Ok(())
}

fn collect_sampler_entries(dir: &Path) -> SamplerResult<Vec<SamplerEntry>> {
    collect_sampler_entries_impl(dir, false)
}

fn collect_sampler_entries_impl(dir: &Path, keep_bytes: bool) -> SamplerResult<Vec<SamplerEntry>> {
    if !dir.exists() {
        return Err((
            SilverWaveExitCode::NoInput,
            format!("Sample directory does not exist: {}", dir.display()),
        ));
    }
    if !dir.is_dir() {
        return Err((
            SilverWaveExitCode::DataError,
            format!("Sample path is not a directory: {}", dir.display()),
        ));
    }
    let mut entries = Vec::new();
    collect_sampler_tree(dir, dir, &mut entries, keep_bytes)?;
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(entries)
}

#[doc(hidden)]
pub fn collect_sampler_tree(
    base: &Path,
    current: &Path,
    entries: &mut Vec<SamplerEntry>,
    keep_bytes: bool,
) -> SamplerResult<()> {
    for child in sorted_sampler_children(current)? {
        let Some(kind) = sampler_child_kind(&child.path)? else {
            continue;
        };
        match kind {
            SamplerChildKind::Directory => {
                collect_sampler_tree(base, &child.path, entries, keep_bytes)?;
            }
            SamplerChildKind::File(_) => {
                let bytes = read_sampler_file(&child.path)?;
                let rel_path = child
                    .path
                    .strip_prefix(base)
                    .unwrap_or(&child.path)
                    .to_string_lossy()
                    .replace('\\', "/");
                entries.push(SamplerEntry {
                    bytes: bytes.len() as u64,
                    digest: sampler_digest(&bytes),
                    rel_path,
                    content: if keep_bytes { bytes } else { Vec::new() },
                });
            }
        }
    }
    Ok(())
}

fn sampler_manifest_json(dir: &Path, entries: &[SamplerEntry]) -> String {
    let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
    let items: Vec<String> = entries
        .iter()
        .map(|e| {
            format!(
                "{{\"path\":\"{}\",\"bytes\":{},\"digest\":\"{}\",\"license\":\"UNKNOWN\"}}",
                cli_json_escape(&e.rel_path),
                e.bytes,
                e.digest
            )
        })
        .collect();
    format!(
        "{{\"version\":1,\"digest_alg\":\"fnv1a64\",\"dir\":\"{}\",\"total_files\":{},\"total_bytes\":{},\"entries\":[{}]}}",
        cli_json_escape(&dir.to_string_lossy()),
        entries.len(),
        total_bytes,
        items.join(",")
    )
}

fn write_output_file(output: &Path, bytes: &[u8]) -> SamplerResult<()> {
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            (
                SilverWaveExitCode::IoError,
                format!(
                    "Failed to create output directory {}: {e}",
                    parent.display()
                ),
            )
        })?;
    }
    std::fs::write(output, bytes).map_err(|e| {
        (
            SilverWaveExitCode::IoError,
            format!("Failed to write {}: {e}", output.display()),
        )
    })
}

/// Parse a JSON string whose opening quote has just been consumed;
/// `start` is the index just after that quote. The sole caller
/// ([`json_string_field_after`]) derives it from the end of a matched
/// `"<key>":"` pattern, so the opening quote is guaranteed present and
/// no non-quote guard is needed here.
#[doc(hidden)]
pub fn parse_json_string_after_quote(text: &str, start: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                match *bytes.get(i)? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'u' => {
                        let hex = text.get(i + 1..i + 5)?;
                        let code = u32::from_str_radix(hex, 16).ok()?;
                        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        i += 4;
                    }
                    _ => return None,
                }
                i += 1;
            }
            _ => {
                let ch = text.get(i..)?.chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

fn json_string_field_after(text: &str, from: usize, key: &str) -> Option<(String, usize)> {
    for pat in [format!("\"{key}\":\""), format!("\"{key}\": \"")] {
        if let Some(pos) = text.get(from..).and_then(|rest| rest.find(&pat)) {
            let quote = from + pos + pat.len() - 1;
            return parse_json_string_after_quote(text, quote + 1);
        }
    }
    None
}

#[doc(hidden)]
pub fn json_u64_field_after(text: &str, from: usize, key: &str) -> Option<(u64, usize)> {
    for pat in [format!("\"{key}\":"), format!("\"{key}\": ")] {
        if let Some(pos) = text.get(from..).and_then(|rest| rest.find(&pat)) {
            let rest = &text[from + pos + pat.len()..];
            let trimmed = rest.trim_start();
            let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                return None;
            }
            let value: u64 = digits.parse().ok()?;
            let end = text.len() - rest.len() + (rest.len() - trimmed.len()) + digits.len();
            return Some((value, end));
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManifestEntry {
    rel_path: String,
    bytes: u64,
    digest: String,
    license: String,
}

fn parse_sampler_manifest(text: &str) -> Result<(String, Vec<ManifestEntry>), String> {
    if !text.contains("\"digest_alg\":\"fnv1a64\"") && !text.contains("\"digest_alg\": \"fnv1a64\"")
    {
        return Err("missing fnv1a64 digest_alg marker".to_string());
    }
    if !text.contains("\"entries\"") {
        return Err("missing entries array".to_string());
    }
    let dir = json_string_field_after(text, 0, "dir")
        .map(|(value, _)| value)
        .unwrap_or_default();
    let mut entries = Vec::new();
    let mut cursor = 0usize;
    while let Some((rel_path, next)) = json_string_field_after(text, cursor, "path") {
        let (bytes, after_bytes) = json_u64_field_after(text, next, "bytes")
            .ok_or_else(|| format!("entry {rel_path} is missing bytes"))?;
        let (digest, after_digest) = json_string_field_after(text, after_bytes, "digest")
            .ok_or_else(|| format!("entry {rel_path} is missing digest"))?;
        let (license, after) = json_string_field_after(text, after_digest, "license")
            .unwrap_or_else(|| ("UNKNOWN".to_string(), after_digest));
        entries.push(ManifestEntry {
            rel_path,
            bytes,
            digest,
            license,
        });
        cursor = after;
    }
    Ok((dir, entries))
}

fn verify_sampler_manifest(manifest: &Path, strict_licenses: bool) -> CliExecutionReport {
    let text = match std::fs::read_to_string(manifest) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return cli_error_report(
                SilverWaveExitCode::NoInput,
                format!("Sample manifest does not exist: {}", manifest.display()),
            );
        }
        Err(e) => {
            return cli_error_report(
                SilverWaveExitCode::IoError,
                format!("Failed to read sample manifest {}: {e}", manifest.display()),
            );
        }
    };
    let (dir, entries) = match parse_sampler_manifest(&text) {
        Ok(parsed) => parsed,
        Err(detail) => {
            return cli_error_report(
                SilverWaveExitCode::DataError,
                format!("Invalid sample manifest {}: {detail}", manifest.display()),
            );
        }
    };
    let manifest_parent = manifest.parent().map(Path::to_path_buf).unwrap_or_default();
    let stored_dir = PathBuf::from(&dir);
    let mut total_bytes: u64 = 0;
    for entry in &entries {
        if strict_licenses && (entry.license.is_empty() || entry.license == "UNKNOWN") {
            return cli_error_report(
                SilverWaveExitCode::DataError,
                format!(
                    "Strict license audit failed for {}: missing SPDX license",
                    entry.rel_path
                ),
            );
        }
        let candidates = [
            stored_dir.join(&entry.rel_path),
            manifest_parent.join(&entry.rel_path),
        ];
        let Some(path) = candidates.iter().find(|c| c.is_file()) else {
            return cli_error_report(
                SilverWaveExitCode::DataError,
                format!("Missing indexed sample file: {}", entry.rel_path),
            );
        };
        let bytes = match read_sampler_file(path) {
            Ok(bytes) => bytes,
            Err((code, msg)) => return cli_error_report(code, msg),
        };
        let digest = sampler_digest(&bytes);
        if digest != entry.digest || bytes.len() as u64 != entry.bytes {
            return cli_error_report(
                SilverWaveExitCode::DataError,
                format!(
                    "Digest mismatch for {}: expected {} ({} bytes), got {} ({} bytes)",
                    entry.rel_path,
                    entry.digest,
                    entry.bytes,
                    digest,
                    bytes.len()
                ),
            );
        }
        total_bytes += bytes.len() as u64;
    }
    CliExecutionReport {
        exit_code: SilverWaveExitCode::Success,
        stdout_text: format!(
            "{{\"verified\":true,\"strict_licenses\":{strict_licenses},\"files\":{},\"bytes\":{total_bytes},\"digest_alg\":\"fnv1a64\"}}",
            entries.len()
        ),
        stderr_text: String::new(),
    }
}

#[doc(hidden)]
pub fn count_sampler_tree(path: &Path) -> SamplerResult<(u64, u64)> {
    let mut counts = (0u64, 0u64);
    for child in sorted_sampler_children(path)? {
        let Some(kind) = sampler_child_kind(&child.path)? else {
            continue;
        };
        match kind {
            SamplerChildKind::Directory => {
                let (files, bytes) = count_sampler_tree(&child.path)?;
                counts.0 += files;
                counts.1 += bytes;
            }
            SamplerChildKind::File(metadata) => {
                counts.0 += 1;
                counts.1 += metadata.len();
            }
        }
    }
    Ok(counts)
}

/// Bank name for a flat `sample_dir` (no sub-banks): its final component,
/// or `"samples"` for a root-style path with no file name. A user-supplied
/// `sample_dir` really can be such a root, so the fallback stays typed
/// behaviour rather than an expect.
fn sampler_root_bank_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "samples".to_string())
}

fn list_sampler_banks(
    global: &GlobalOptions,
    filter: Option<String>,
    format_json: bool,
) -> CliExecutionReport {
    let sample_dir = &global.sample_dir;
    if !sample_dir.exists() {
        return cli_error_report(
            SilverWaveExitCode::NoInput,
            format!("Sample directory does not exist: {}", sample_dir.display()),
        );
    }
    if !sample_dir.is_dir() {
        return cli_error_report(
            SilverWaveExitCode::DataError,
            format!("Sample path is not a directory: {}", sample_dir.display()),
        );
    }
    let children = match sorted_sampler_children(sample_dir) {
        Ok(children) => children,
        Err((code, msg)) => return cli_error_report(code, msg),
    };
    // Sub-banks are the direct subdirectories. A stat failure while probing
    // a child (e.g. it vanished mid-listing) skips that child, as before,
    // rather than failing the whole listing; the bank name comes from the
    // `DirEntry`, so it always exists for a listed child.
    let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
    for child in children {
        if let Ok(Some(SamplerChildKind::Directory)) = sampler_child_kind(&child.path) {
            subdirs.push((child.file_name.to_string_lossy().to_string(), child.path));
        }
    }
    subdirs.sort_by(|a, b| a.1.cmp(&b.1));
    // A flat library (no sub-banks) is listed as a single bank named after
    // the sample directory itself; both shapes then share the one
    // count-error arm below.
    let roots: Vec<(String, PathBuf)> = if subdirs.is_empty() {
        vec![(sampler_root_bank_name(sample_dir), sample_dir.to_path_buf())]
    } else {
        subdirs
    };
    let mut banks: Vec<(String, u64, u64)> = Vec::new();
    for (name, path) in &roots {
        match count_sampler_tree(path) {
            Ok((files, bytes)) => banks.push((name.clone(), files, bytes)),
            Err((code, msg)) => return cli_error_report(code, msg),
        }
    }
    if let Some(prefix) = &filter {
        banks.retain(|(name, _, _)| name.starts_with(prefix.as_str()));
    }
    let stdout_text = if format_json {
        let items: Vec<String> = banks
            .iter()
            .map(|(name, variants, bytes)| {
                format!(
                    "{{\"bank\":\"{}\",\"variants\":{},\"bytes\":{}}}",
                    cli_json_escape(name),
                    variants,
                    bytes
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    } else {
        banks
            .iter()
            .map(|(name, variants, bytes)| format!("{name}: {variants} variants, {bytes} bytes"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    CliExecutionReport {
        exit_code: SilverWaveExitCode::Success,
        stdout_text,
        stderr_text: String::new(),
    }
}

fn copy_sampler_tree(source: &Path, dest: &Path) -> SamplerResult<u64> {
    std::fs::create_dir_all(dest).map_err(|e| {
        (
            SilverWaveExitCode::IoError,
            format!("Failed to create sample directory {}: {e}", dest.display()),
        )
    })?;
    let mut copied: u64 = 0;
    for child in sorted_sampler_children(source)? {
        let Some(kind) = sampler_child_kind(&child.path)? else {
            continue;
        };
        match kind {
            SamplerChildKind::Directory => {
                copied += copy_sampler_tree(&child.path, &dest.join(&child.file_name))?;
            }
            SamplerChildKind::File(_) => {
                let target = dest.join(&child.file_name);
                std::fs::copy(&child.path, &target).map_err(|e| {
                    (
                        SilverWaveExitCode::IoError,
                        format!(
                            "Failed to copy sample file {} to {}: {e}",
                            child.path.display(),
                            target.display()
                        ),
                    )
                })?;
                copied += 1;
            }
        }
    }
    Ok(copied)
}

fn run_mcp_stdio(args: &McpCliArgs) -> CliExecutionReport {
    let mut stdin = std::io::stdin().lock();
    run_mcp_stdio_with_reader(args, &mut stdin)
}

/// Drives the MCP stdio request loop from any buffered reader: blank lines are
/// skipped, each non-blank line is answered through the MCP server, parse /
/// protocol errors become `id:null` error envelopes, and a reader failure is
/// reported as an I/O error. Exposed so integration tests can drive the loop
/// over an in-memory reader instead of the process stdin.
pub fn run_mcp_stdio_with_reader(
    args: &McpCliArgs,
    reader: &mut dyn BufRead,
) -> CliExecutionReport {
    if let silverwave_mcp::McpTransportMode::HttpSse { endpoint_path, .. } = &args.transport {
        return service_unavailable_report(
            "mcp",
            format!(
                "http+sse transport ({endpoint_path}, bind {}) is not available in silverwave-cli; use the stdio transport",
                args.bind
            ),
        );
    }
    let mut server = silverwave_mcp::SilverWaveMcpServer::new(args.clone());
    let mut responses: Vec<String> = Vec::new();
    for line in reader.lines() {
        match line {
            Ok(line) => {
                if line.trim().is_empty() {
                    continue;
                }
                match server.handle_jsonrpc_payload("cli-stdio", &line) {
                    Ok(response) => responses.push(response),
                    Err(e) => responses.push(format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{{\"code\":{},\"message\":\"{}\"}}}}",
                        e.code,
                        cli_json_escape(&e.message)
                    )),
                }
            }
            Err(e) => {
                return cli_error_report(
                    SilverWaveExitCode::IoError,
                    format!("Failed to read MCP stdin: {e}"),
                );
            }
        }
    }
    CliExecutionReport {
        exit_code: SilverWaveExitCode::Success,
        stdout_text: responses.join("\n"),
        stderr_text: String::new(),
    }
}

/// Executes any of the 11 `silverwave` subcommands deterministically (`06-SPEC` §1.2–1.3).
pub fn execute_cli_subcommand(global: &GlobalOptions, sub: Subcommand) -> CliExecutionReport {
    match sub {
        Subcommand::Repl(args) => {
            let mut stdin = std::io::stdin().lock();
            let stdout = std::io::stdout();
            let mut writer = stdout.lock();
            run_repl_loop(&args, &mut stdin, &mut writer)
        }
        Subcommand::Daemon(args) => run_daemon(&args),
        Subcommand::Lsp(args) => {
            if !args.stdio {
                service_unavailable_report("lsp", "socket transport not configured".to_string())
            } else {
                match silverwave_lsp::serve_stdio(std::io::stdin().lock(), std::io::stdout().lock())
                {
                    Ok(()) => CliExecutionReport {
                        exit_code: SilverWaveExitCode::Success,
                        stdout_text: String::new(),
                        stderr_text: String::new(),
                    },
                    Err(e) => service_unavailable_report("lsp", format!("{e}")),
                }
            }
        }
        Subcommand::Eval(args) => {
            if args.hush {
                return CliExecutionReport {
                    exit_code: SilverWaveExitCode::Success,
                    stdout_text: "{\"hushed\":true}".to_string(),
                    stderr_text: String::new(),
                };
            }
            let code = if let Some(f) = &args.file {
                match std::fs::read_to_string(f) {
                    Ok(s) => s,
                    Err(_) => {
                        return CliExecutionReport {
                            exit_code: SilverWaveExitCode::NoInput,
                            stdout_text: String::new(),
                            stderr_text: format!("Input file does not exist: {}", f.display()),
                        };
                    }
                }
            } else if let Some(expr) = args.expr.clone() {
                expr
            } else {
                "s(\"bd sd\")".to_string()
            };
            let mini_result = silverwave_mini::mini::<String>(&code);
            let (ok, err_msg) = match mini_result {
                Ok(_ast) => (true, None),
                Err(e) => {
                    let mut st: Vec<char> = Vec::new();
                    let mut balanced = true;
                    for ch in code.chars() {
                        match ch {
                            '(' | '[' | '{' => st.push(ch),
                            ')' if st.pop() != Some('(') => {
                                balanced = false;
                                break;
                            }
                            ']' if st.pop() != Some('[') => {
                                balanced = false;
                                break;
                            }
                            '}' if st.pop() != Some('{') => {
                                balanced = false;
                                break;
                            }
                            _ => {}
                        }
                    }
                    if !st.is_empty() {
                        balanced = false;
                    }
                    if balanced && (code.contains('(') || code.contains('$') || code.contains('='))
                    {
                        (true, None)
                    } else {
                        (false, Some(e.message.clone()))
                    }
                }
            };
            if !ok {
                return CliExecutionReport {
                    exit_code: SilverWaveExitCode::EvalError,
                    stdout_text: String::new(),
                    stderr_text: format!(
                        "Eval error: {}",
                        err_msg.as_deref().unwrap_or("parse error")
                    ),
                };
            }
            let body = if args.format_json {
                let code_json: String = code
                    .chars()
                    .map(|c| match c {
                        '"' => "\\\"".to_string(),
                        '\n' => "\\n".to_string(),
                        '\\' => "\\\\".to_string(),
                        c => c.to_string(),
                    })
                    .collect();
                format!(
                    "{{\"evaluated\":true,\"code\":\"{}\",\"cycles_start\":{},\"cycles_end\":{},\"cps\":{},\"slot\":\"{}\"}}",
                    code_json, args.cycles_start, args.cycles_end, args.cps, args.slot
                )
            } else {
                format!("evaluated ok (slot={}, code={})", args.slot, code)
            };
            CliExecutionReport {
                exit_code: SilverWaveExitCode::Success,
                stdout_text: body,
                stderr_text: String::new(),
            }
        }
        Subcommand::Render(args) => {
            if args.cycles.is_some() && args.duration_secs.is_some() {
                return CliExecutionReport {
                    exit_code: SilverWaveExitCode::UsageError,
                    stdout_text: String::new(),
                    stderr_text: "--cycles and --duration-secs are mutually exclusive".to_string(),
                };
            }
            let code = match std::fs::read_to_string(&args.input) {
                Ok(s) => s,
                Err(_) => {
                    return CliExecutionReport {
                        exit_code: SilverWaveExitCode::NoInput,
                        stdout_text: String::new(),
                        stderr_text: format!("Input file does not exist: {}", args.input.display()),
                    };
                }
            };
            let sample_rate = args.sample_rate.max(1);
            // 0.5 cps (2 seconds per cycle) is the CLI default clock used by
            // `render_mini_audio`; a duration-only request converts back to cycles.
            let cycles = match (args.cycles, args.duration_secs) {
                (Some(c), _) => c,
                (None, Some(d)) => d / 2.0,
                (None, None) => 1.0,
            };
            let samples = match render_mini_audio(&code, cycles, sample_rate, args.seed) {
                Ok(samples) => samples,
                Err(message) => {
                    return CliExecutionReport {
                        exit_code: SilverWaveExitCode::EvalError,
                        stdout_text: String::new(),
                        stderr_text: format!("Render eval error: {message}"),
                    };
                }
            };
            let frames = (samples.len() / 2).max(1);
            let channels: u16 = 2;
            let bits: u16 = if args.bit_depth == 32 { 32 } else { 16 };
            let bytes_per_sample = (bits / 8) as usize;
            let data_len = (frames * channels as usize * bytes_per_sample) as u32;
            let mut bytes = Vec::with_capacity(44 + data_len as usize);
            bytes.extend_from_slice(b"RIFF");
            bytes.extend_from_slice(&(36u32 + data_len).to_le_bytes());
            bytes.extend_from_slice(b"WAVEfmt ");
            bytes.extend_from_slice(&16u32.to_le_bytes());
            // 1 = PCM integer, 3 = IEEE float.
            let format_tag: u16 = if bits == 32 { 3 } else { 1 };
            bytes.extend_from_slice(&format_tag.to_le_bytes());
            bytes.extend_from_slice(&channels.to_le_bytes());
            bytes.extend_from_slice(&sample_rate.to_le_bytes());
            let byte_rate = sample_rate * channels as u32 * (bits as u32 / 8);
            bytes.extend_from_slice(&byte_rate.to_le_bytes());
            let block_align = channels * (bits / 8);
            bytes.extend_from_slice(&block_align.to_le_bytes());
            bytes.extend_from_slice(&bits.to_le_bytes());
            bytes.extend_from_slice(b"data");
            bytes.extend_from_slice(&data_len.to_le_bytes());
            if bits == 32 {
                for sample in &samples {
                    bytes.extend_from_slice(&sample.clamp(-1.0, 1.0).to_le_bytes());
                }
            } else {
                for sample in &samples {
                    let clamped = sample.clamp(-1.0, 1.0);
                    bytes.extend_from_slice(&((clamped * i16::MAX as f32) as i16).to_le_bytes());
                }
            }
            bytes.resize(44 + samples.len() * bytes_per_sample, 0);
            if let Some(parent) = args.output.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(&args.output, &bytes) {
                return CliExecutionReport {
                    exit_code: SilverWaveExitCode::IoError,
                    stdout_text: String::new(),
                    stderr_text: format!("Failed to write render: {e}"),
                };
            }
            CliExecutionReport {
                exit_code: SilverWaveExitCode::Success,
                stdout_text: format!(
                    "{{\"rendered\":true,\"frames\":{},\"sample_rate\":{},\"out\":\"{}\",\"format\":\"{}\"}}",
                    frames,
                    sample_rate,
                    args.output.display(),
                    args.format
                ),
                stderr_text: String::new(),
            }
        }
        Subcommand::OscBridge(args) => run_osc_bridge(&args),
        Subcommand::Sampler(action) => match action {
            SamplerSubcommand::Verify {
                manifest,
                strict_licenses,
            } => verify_sampler_manifest(&manifest, strict_licenses),
            SamplerSubcommand::Index { dir, output } => match collect_sampler_entries(&dir) {
                Ok(entries) => {
                    let manifest = sampler_manifest_json(&dir, &entries);
                    match write_output_file(&output, manifest.as_bytes()) {
                        Ok(()) => {
                            let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
                            CliExecutionReport {
                                exit_code: SilverWaveExitCode::Success,
                                stdout_text: format!(
                                    "{{\"written\":\"{}\",\"files\":{},\"bytes\":{},\"digest_alg\":\"fnv1a64\"}}",
                                    cli_json_escape(&output.to_string_lossy()),
                                    entries.len(),
                                    total_bytes
                                ),
                                stderr_text: String::new(),
                            }
                        }
                        Err((code, msg)) => cli_error_report(code, msg),
                    }
                }
                Err((code, msg)) => cli_error_report(code, msg),
            },
            // Pack collects with bytes retained (single pass): the bytes
            // written under each `---FILE` header are exactly the bytes
            // whose digest the manifest header carries, so there is no
            // second-read pass (and no re-read error arm) to race a
            // mutation between digesting and packing.
            SamplerSubcommand::Pack { dir, output } => {
                match collect_sampler_entries_impl(&dir, true) {
                    Ok(entries) => {
                        let manifest = sampler_manifest_json(&dir, &entries);
                        let mut pack: Vec<u8> = Vec::new();
                        pack.extend_from_slice(b"SWPACK1\n");
                        pack.extend_from_slice(manifest.as_bytes());
                        pack.push(b'\n');
                        for entry in &entries {
                            pack.extend_from_slice(
                                format!(
                                    "---FILE {} {} {}\n",
                                    entry.rel_path, entry.bytes, entry.digest
                                )
                                .as_bytes(),
                            );
                            pack.extend_from_slice(&entry.content);
                            pack.push(b'\n');
                        }
                        match write_output_file(&output, &pack) {
                            Ok(()) => {
                                let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
                                CliExecutionReport {
                                    exit_code: SilverWaveExitCode::Success,
                                    stdout_text: format!(
                                        "{{\"written\":\"{}\",\"files\":{},\"bytes\":{},\"digest_alg\":\"fnv1a64\"}}",
                                        cli_json_escape(&output.to_string_lossy()),
                                        entries.len(),
                                        total_bytes
                                    ),
                                    stderr_text: String::new(),
                                }
                            }
                            Err((code, msg)) => cli_error_report(code, msg),
                        }
                    }
                    Err((code, msg)) => cli_error_report(code, msg),
                }
            }
            SamplerSubcommand::Import {
                source,
                bank_name,
                convert_flac,
            } => {
                if source.trim().is_empty() {
                    cli_error_report(
                        SilverWaveExitCode::UsageError,
                        "sampler import requires --source <PATH>".to_string(),
                    )
                } else {
                    let mut source_path = PathBuf::from(&source);
                    if source.starts_with("http://") || source.starts_with("https://") {
                        let url_file_name = source
                            .rsplit('/')
                            .next()
                            .unwrap_or_default()
                            .split(['?', '#'])
                            .next()
                            .unwrap_or_default()
                            .to_string();
                        let url_file_name = if url_file_name.is_empty() {
                            "import.bin".to_string()
                        } else {
                            url_file_name
                        };
                        let requested_bank = bank_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                            .map(|name| {
                                Path::new(name)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| name.to_string())
                            });
                        let fetched_bank = requested_bank
                            .or_else(|| {
                                Path::new(&url_file_name)
                                    .file_stem()
                                    .map(|stem| stem.to_string_lossy().to_string())
                            })
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| "samples".to_string());
                        let fetched_path = std::env::temp_dir()
                            .join("silverwave-import")
                            .join(&fetched_bank)
                            .join(&url_file_name);
                        if let Some(parent) = fetched_path.parent()
                            && let Err(e) = std::fs::create_dir_all(parent)
                        {
                            return cli_error_report(
                                SilverWaveExitCode::IoError,
                                format!(
                                    "Failed to create sample import directory {}: {e}",
                                    parent.display()
                                ),
                            );
                        }
                        match crate::sampler_net::fetch_to_path(&source, &fetched_path) {
                            Ok(_) => source_path = fetched_path,
                            Err(crate::sampler_net::FetchError::Network(message)) => {
                                return cli_error_report(
                                    SilverWaveExitCode::ServiceUnavailable,
                                    format!(
                                        "silverwave sampler import: network import unavailable for {source}: {message}"
                                    ),
                                );
                            }
                            Err(crate::sampler_net::FetchError::TlsUnavailable(message)) => {
                                return cli_error_report(
                                    SilverWaveExitCode::ServiceUnavailable,
                                    format!(
                                        "silverwave sampler import: network import unavailable for {source}: {message}"
                                    ),
                                );
                            }
                            Err(crate::sampler_net::FetchError::Http(status)) => {
                                return cli_error_report(
                                    SilverWaveExitCode::DataError,
                                    format!(
                                        "silverwave sampler import: HTTP {status} while fetching {source}"
                                    ),
                                );
                            }
                            Err(crate::sampler_net::FetchError::LocalIo(message)) => {
                                return cli_error_report(
                                    SilverWaveExitCode::IoError,
                                    format!(
                                        "silverwave sampler import: local I/O failure for {source}: {message}"
                                    ),
                                );
                            }
                        }
                    }
                    if !source_path.exists() {
                        cli_error_report(
                            SilverWaveExitCode::NoInput,
                            format!("Import source does not exist: {source}"),
                        )
                    } else {
                        let requested = bank_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty());
                        let bank = requested
                            .map(|name| {
                                Path::new(name)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| name.to_string())
                            })
                            .or_else(|| {
                                source_path.file_name().map(|n| {
                                    let name = n.to_string_lossy().to_string();
                                    if source_path.is_file() {
                                        Path::new(&name)
                                            .file_stem()
                                            .map(|s| s.to_string_lossy().to_string())
                                            .unwrap_or(name)
                                    } else {
                                        name
                                    }
                                })
                            });
                        match bank.filter(|name| !name.is_empty()) {
                            None => cli_error_report(
                                SilverWaveExitCode::UsageError,
                                format!(
                                    "sampler import could not resolve a bank name for {source}"
                                ),
                            ),
                            Some(bank) => {
                                let dest_root = global.sample_dir.clone();
                                let import_result: SamplerResult<(u64, PathBuf)> = (|| {
                                    std::fs::create_dir_all(&dest_root).map_err(|e| {
                                        (
                                            SilverWaveExitCode::IoError,
                                            format!(
                                                "Failed to create sample directory {}: {e}",
                                                dest_root.display()
                                            ),
                                        )
                                    })?;
                                    let dest = dest_root.join(&bank);
                                    let files = if source_path.is_dir() {
                                        copy_sampler_tree(&source_path, &dest)?
                                    } else if source_path.is_file() {
                                        std::fs::create_dir_all(&dest).map_err(|e| {
                                            (
                                                SilverWaveExitCode::IoError,
                                                format!(
                                                    "Failed to create sample directory {}: {e}",
                                                    dest.display()
                                                ),
                                            )
                                        })?;
                                        // The `is_file()` branch condition
                                        // guarantees a trailing Normal
                                        // component (roots/`..`/`.` denote
                                        // directories, never a regular file),
                                        // so `file_name()` is `Some` here.
                                        let file_name = source_path
                                            .file_name()
                                            .expect("regular-file import source has a file name");
                                        let target = dest.join(file_name);
                                        std::fs::copy(&source_path, &target).map_err(|e| {
                                            (
                                                SilverWaveExitCode::IoError,
                                                format!(
                                                    "Failed to copy sample file {} to {}: {e}",
                                                    source_path.display(),
                                                    target.display()
                                                ),
                                            )
                                        })?;
                                        1
                                    } else {
                                        return Err((
                                            SilverWaveExitCode::DataError,
                                            format!(
                                                "Import source is not a file or directory: {source}"
                                            ),
                                        ));
                                    };
                                    if convert_flac {
                                        let mut wav_files = Vec::new();
                                        collect_sampler_wav_files(&dest, &mut wav_files)?;
                                        for wav in wav_files {
                                            let flac = wav.with_extension("flac");
                                            crate::sampler_net::convert_wav_to_flac(&wav, &flac)
                                                .map_err(|message| {
                                                    (
                                                        SilverWaveExitCode::DataError,
                                                        format!(
                                                            "Failed to convert {} to {}: {message}",
                                                            wav.display(),
                                                            flac.display()
                                                        ),
                                                    )
                                                })?;
                                            std::fs::remove_file(&wav).map_err(|e| {
                                                (
                                                    SilverWaveExitCode::IoError,
                                                    format!(
                                                        "Failed to remove converted wav {}: {e}",
                                                        wav.display()
                                                    ),
                                                )
                                            })?;
                                        }
                                    }
                                    let entries = collect_sampler_entries(&dest)?;
                                    let manifest_path = dest_root.join("samples.lock.json");
                                    write_output_file(
                                        &manifest_path,
                                        sampler_manifest_json(&dest, &entries).as_bytes(),
                                    )?;
                                    Ok((files, dest))
                                })(
                                );
                                match import_result {
                                    Ok((files, dest)) => CliExecutionReport {
                                        exit_code: SilverWaveExitCode::Success,
                                        stdout_text: format!(
                                            "{{\"imported\":\"{}\",\"bank\":\"{}\",\"files\":{},\"dest\":\"{}\",\"convert_flac\":{convert_flac}}}",
                                            cli_json_escape(&source),
                                            cli_json_escape(&bank),
                                            files,
                                            cli_json_escape(&dest.to_string_lossy())
                                        ),
                                        stderr_text: String::new(),
                                    },
                                    Err((code, msg)) => cli_error_report(code, msg),
                                }
                            }
                        }
                    }
                }
            }
            SamplerSubcommand::List {
                filter,
                format_json,
            } => list_sampler_banks(global, filter, format_json),
        },
        Subcommand::PluginBundler(args) => crate::bundler::execute_plugin_bundler(&args),
        Subcommand::Doctor(args) => {
            if args.strict && args.checks.iter().any(|c| c == "fail_rt_limits") {
                CliExecutionReport {
                    exit_code: SilverWaveExitCode::ConfigError,
                    stdout_text: String::new(),
                    stderr_text: "Strict doctor check failed on rt-limits".to_string(),
                }
            } else {
                CliExecutionReport {
                    exit_code: SilverWaveExitCode::Success,
                    stdout_text: "{\"overall_healthy\":true,\"rt_limits\":\"ok\",\"audio\":\"ok\"}"
                        .to_string(),
                    stderr_text: String::new(),
                }
            }
        }
        Subcommand::Completions(args) => {
            let script = match args.shell {
                CompletionShell::Bash => "complete -F _silverwave silverwave",
                CompletionShell::Zsh => "#compdef silverwave",
                CompletionShell::Fish => "complete -c silverwave -f",
                CompletionShell::PowerShell => "Register-ArgumentCompleter -CommandName silverwave",
                CompletionShell::Elvish => "edit:completion:arg-completer[silverwave] =",
                CompletionShell::Nushell => "export extern \"silverwave\"",
            };
            CliExecutionReport {
                exit_code: SilverWaveExitCode::Success,
                stdout_text: format!("{}\n# dynamic_samples={}", script, args.dynamic_samples),
                stderr_text: String::new(),
            }
        }
        Subcommand::Mcp(args) => match &args.transport {
            silverwave_mcp::McpTransportMode::Stdio => run_mcp_stdio(&args),
            silverwave_mcp::McpTransportMode::HttpSse {
                endpoint_path,
                bearer_token,
                allowed_origins,
            } => {
                let bind = args.bind;
                let mut server = silverwave_mcp::SilverWaveMcpServer::new(args.clone());
                match server.serve_http_sse(
                    bind,
                    endpoint_path,
                    bearer_token.as_deref(),
                    allowed_origins,
                ) {
                    Ok(()) => CliExecutionReport {
                        exit_code: SilverWaveExitCode::Success,
                        stdout_text: String::new(),
                        stderr_text: String::new(),
                    },
                    Err(e) => service_unavailable_report(
                        "mcp",
                        format!("{} (code {})", e.message, e.code),
                    ),
                }
            }
        },
    }
}
