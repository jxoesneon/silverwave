//! Former `cli.rs` `#[cfg(test)]` unit tests, moved to an integration
//! suite. The helpers they exercise are exposed as `#[doc(hidden)] pub`
//! items in `silverwave_cli::cli`.

use silverwave_cli::cli::{
    DaemonArgs, EvalArgs, GlobalOptions, OscBridgeArgs, OscRecvAction, RecoveryMode, RenderArgs,
    ReplArgs, SilverWaveExitCode, Subcommand, await_daemon_ready, cli_json_escape,
    collect_sampler_wav_files, daemon_command_reply, daemon_tcp_command, execute_cli_subcommand,
    handle_daemon_connection, json_u64_field_after, osc_receive_failed_report, osc_recv_action,
    parse_json_string_after_quote, render_mini_audio, repl_eval_summary, repl_process_line,
    run_daemon_background_with_exe, run_osc_loop_with_writer, run_repl_loop, write_daemon_pid_file,
};
use silverwave_mcp::McpCliArgs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn unit_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "sw-cli-unit-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn unit_daemon_args(root: &Path, pid_file: PathBuf) -> DaemonArgs {
    DaemonArgs {
        socket: root.join("sw.sock"),
        listen_tcp: Some("127.0.0.1:0".parse().unwrap()),
        pid_file,
        foreground: false,
        realtime_priority: 0,
        lock_memory: false,
        watchdog_timeout_ms: 5000,
        stop: false,
        status: false,
    }
}

#[test]
fn json_escape_covers_every_escape_arm() {
    let escaped = cli_json_escape("\"\\\n\r\t\u{1}abc\u{7f}");
    assert_eq!(escaped, "\\\"\\\\\\n\\r\\t\\u0001abc\\u007f");
    assert_eq!(cli_json_escape("plain"), "plain");
}

#[test]
fn pid_file_write_errors_are_io_errors() {
    let root = unit_root("pidfile");
    // Parent component is a regular file: `create_dir_all` fails.
    let blocker = root.join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let under_file = blocker.join("silverwave.pid");
    let err = write_daemon_pid_file(&under_file, 4242).unwrap_err();
    assert_eq!(err.0, SilverWaveExitCode::IoError);
    assert!(err.1.contains("Failed to write pid file"), "{err:?}");

    // The pid path itself is a directory: the write fails.
    let pid_dir = root.join("pid-as-dir");
    std::fs::create_dir_all(&pid_dir).unwrap();
    let err = write_daemon_pid_file(&pid_dir, 4242).unwrap_err();
    assert_eq!(err.0, SilverWaveExitCode::IoError);
    assert!(err.1.contains("Failed to write pid file"), "{err:?}");

    // Happy path creates missing parents and writes the pid.
    let nested = root.join("deep/nested/silverwave.pid");
    write_daemon_pid_file(&nested, 777).unwrap();
    assert_eq!(std::fs::read_to_string(&nested).unwrap(), "777\n");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_tcp_command_empty_reply_is_an_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            // Close without replying: the client sees EOF.
            drop(reader);
            drop(stream);
        }
    });
    let err = daemon_tcp_command(addr, "STATUS", Duration::from_secs(2)).unwrap_err();
    assert_eq!(err, "empty reply from daemon");
    server.join().unwrap();
}

#[test]
fn daemon_command_reply_dispatch_and_read_only_errors() {
    let root = unit_root("dispatch");
    let args = unit_daemon_args(&root, root.join("sw.pid"));
    let endpoint = args.listen_tcp.unwrap();
    let mut server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs::default());

    let (reply, stopping) = daemon_command_reply("STATUS", "", &mut server, 4242, &args, endpoint);
    assert!(reply.contains("\"status\":\"running\""), "{reply}");
    assert!(reply.contains("\"pid\":4242"), "{reply}");
    assert!(!stopping);

    let (reply, _) = daemon_command_reply("PING", "", &mut server, 4242, &args, endpoint);
    assert!(reply.contains("\"pong\":true"), "{reply}");

    let (reply, _) = daemon_command_reply("HUSH", "", &mut server, 4242, &args, endpoint);
    assert!(reply.contains("\"hushed\":true"), "{reply}");

    let (reply, _) = daemon_command_reply("PANIC", "", &mut server, 4242, &args, endpoint);
    assert!(reply.contains("\"panicked\":true"), "{reply}");
    assert!(reply.contains("\"killed_voices\":32"), "{reply}");

    let (reply, _) = daemon_command_reply("SET_CPS", "1.25", &mut server, 4242, &args, endpoint);
    assert!(reply.contains("\"cps\":1.25"), "{reply}");

    let (reply, _) = daemon_command_reply("SET_CPS", "abc", &mut server, 4242, &args, endpoint);
    assert!(
        reply.contains("SET_CPS requires a numeric argument"),
        "{reply}"
    );

    // `inf` parses as f64 but the MCP server rejects non-finite cps.
    let (reply, _) = daemon_command_reply("SET_CPS", "inf", &mut server, 4242, &args, endpoint);
    assert!(reply.contains("\"error\""), "{reply}");
    assert!(reply.contains("must be finite"), "{reply}");

    let (reply, _) = daemon_command_reply("FROBNICATE", "", &mut server, 4242, &args, endpoint);
    assert!(
        reply.contains("unknown daemon command: FROBNICATE"),
        "{reply}"
    );

    let (reply, stopping) = daemon_command_reply("STOP", "", &mut server, 4242, &args, endpoint);
    assert!(reply.contains("\"status\":\"stopping\""), "{reply}");
    assert!(stopping);

    // A read-only server rejects every mutating command: error replies.
    let mut ro_server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs {
        read_only: true,
        ..McpCliArgs::default()
    });
    for command in ["HUSH", "PANIC"] {
        let (reply, _) = daemon_command_reply(command, "", &mut ro_server, 4242, &args, endpoint);
        assert!(reply.contains("\"error\""), "{command}: {reply}");
        assert!(reply.contains("read-only"), "{command}: {reply}");
    }
    let (reply, _) = daemon_command_reply("SET_CPS", "1.0", &mut ro_server, 4242, &args, endpoint);
    assert!(reply.contains("read-only"), "{reply}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn repl_process_line_blank_read_only_and_invalid_arms() {
    let args = ReplArgs {
        file: None,
        sample_rate: 48_000,
        buffer_size: 128,
        cps: 0.5,
        headless_repl: true,
        recovery_mode: RecoveryMode::ResumeLastGood,
    };
    let mut writer: Vec<u8> = Vec::new();
    let mut ro_server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs {
        read_only: true,
        ..McpCliArgs::default()
    });

    assert!(!repl_process_line("   ", &args, &mut ro_server, &mut writer).unwrap());
    assert!(writer.is_empty());

    assert!(!repl_process_line("hush", &args, &mut ro_server, &mut writer).unwrap());
    assert!(!repl_process_line("panic", &args, &mut ro_server, &mut writer).unwrap());
    let out = String::from_utf8_lossy(&writer).to_string();
    assert!(out.contains("hush error:"), "{out}");
    assert!(out.contains("panic error:"), "{out}");
    assert!(out.contains("read-only"), "{out}");

    let mut server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs::default());
    let mut writer: Vec<u8> = Vec::new();
    assert!(!repl_process_line("set_cps abc", &args, &mut server, &mut writer).unwrap());
    assert!(!repl_process_line("set_cps", &args, &mut server, &mut writer).unwrap());
    assert!(!repl_process_line("set_cps inf", &args, &mut server, &mut writer).unwrap());
    assert!(!repl_process_line("(((", &args, &mut server, &mut writer).unwrap());
    let out = String::from_utf8_lossy(&writer).to_string();
    assert_eq!(out.matches("set_cps error: expected").count(), 2, "{out}");
    assert!(out.contains("set_cps error:"), "{out}");
    assert!(out.contains("must be finite"), "{out}");
    assert!(out.contains("eval error:"), "{out}");
}

#[test]
fn osc_recv_action_classifies_every_kind() {
    let err = |kind| std::io::Error::new(kind, "probe");
    assert_eq!(
        osc_recv_action(&err(std::io::ErrorKind::WouldBlock)),
        OscRecvAction::Clock
    );
    assert_eq!(
        osc_recv_action(&err(std::io::ErrorKind::TimedOut)),
        OscRecvAction::Clock
    );
    assert_eq!(
        osc_recv_action(&err(std::io::ErrorKind::Interrupted)),
        OscRecvAction::Retry
    );
    assert_eq!(
        osc_recv_action(&err(std::io::ErrorKind::ConnectionReset)),
        OscRecvAction::Fatal
    );
    let report = osc_receive_failed_report(&err(std::io::ErrorKind::ConnectionReset));
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError);
    assert!(report.stderr_text.contains("OSC receive failed: probe"));
}

/// Sleeper child for the `await_daemon_ready` tests: when the marker env
/// var is present (set only on the spawned child's environment), sleep
/// long enough for the parent's deadline to fire; otherwise return at
/// once so the child exits "before becoming ready".
#[test]
fn zz_sleeper_child_marker_9x() {
    if std::env::var_os("SW_CLI_SLEEPER_CHILD").is_some() {
        std::thread::sleep(Duration::from_secs(30));
    }
}

fn spawn_marker_child(sleep: bool) -> std::process::Child {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.arg("zz_sleeper_child_marker_9x");
    if sleep {
        command.env("SW_CLI_SLEEPER_CHILD", "1");
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

fn closed_tcp_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    addr
}

#[test]
fn await_daemon_ready_times_out_and_kills_sleeper() {
    let mut child = spawn_marker_child(true);
    let pid = child.id();
    let report = await_daemon_ready(
        &mut child,
        closed_tcp_addr(),
        pid,
        Duration::from_millis(400),
    )
    .unwrap_err();
    assert_eq!(report.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(
        report.stderr_text.contains("did not answer STATUS"),
        "{report:?}"
    );
    // The helper killed the sleeper on deadline.
    assert!(child.wait().is_ok());
}

#[test]
fn await_daemon_ready_reports_early_child_exit() {
    let mut child = spawn_marker_child(false);
    let pid = child.id();
    let report =
        await_daemon_ready(&mut child, closed_tcp_addr(), pid, Duration::from_secs(5)).unwrap_err();
    assert_eq!(report.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(
        report.stderr_text.contains("exited before becoming ready"),
        "{report:?}"
    );
}

#[test]
fn daemon_background_spawn_and_pid_write_errors() {
    let root = unit_root("bg-errors");
    // Spawn failure: the configured executable does not exist.
    let args = unit_daemon_args(&root, root.join("sw.pid"));
    let report =
        run_daemon_background_with_exe(&args, Path::new("/definitely/not/here/sw-nope-xyz"));
    assert_eq!(report.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(
        report.stderr_text.contains("failed to spawn daemon"),
        "{report:?}"
    );

    // Pid write failure (pid path is a directory): child is killed and
    // the I/O error is reported. The test binary as "daemon" exits
    // immediately on the unknown daemon args, which is fine: the pid
    // write happens right after spawn.
    let pid_dir = root.join("pid-as-dir");
    std::fs::create_dir_all(&pid_dir).unwrap();
    let exe = std::env::current_exe().unwrap();
    let args = unit_daemon_args(&root, pid_dir);
    let report = run_daemon_background_with_exe(&args, &exe);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to write pid file"),
        "{report:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pid_file_bare_filename_skips_parent_creation() {
    // A bare filename has an empty parent: no directory creation, direct write.
    let pid_file = Path::new("sw-cli-unit-bare.pid");
    let _ = std::fs::remove_file(pid_file);
    write_daemon_pid_file(pid_file, 4242).unwrap();
    assert_eq!(std::fs::read_to_string(pid_file).unwrap(), "4242\n");
    let _ = std::fs::remove_file(pid_file);
}

struct AlwaysFailWriter;

impl Write for AlwaysFailWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "writer closed",
        ))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn daemon_connection_failing_writer_stops_without_stopping() {
    let root = unit_root("conn-fail");
    let args = unit_daemon_args(&root, root.join("sw.pid"));
    let endpoint = args.listen_tcp.unwrap();
    let mut server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs::default());
    let mut reader = std::io::Cursor::new(b"STATUS\n".as_slice());
    let mut writer = AlwaysFailWriter;
    let stopping =
        handle_daemon_connection(&mut reader, &mut writer, &mut server, 4242, &args, endpoint);
    assert!(!stopping);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_connection_stop_returns_true_and_eof_returns_false() {
    let root = unit_root("conn-stop");
    let args = unit_daemon_args(&root, root.join("sw.pid"));
    let endpoint = args.listen_tcp.unwrap();
    let mut server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs::default());

    let mut reader = std::io::Cursor::new(b"STOP\nSTATUS\n".as_slice());
    let mut writer: Vec<u8> = Vec::new();
    let stopping =
        handle_daemon_connection(&mut reader, &mut writer, &mut server, 4242, &args, endpoint);
    assert!(stopping);
    let out = String::from_utf8_lossy(&writer).to_string();
    assert!(out.contains("\"status\":\"stopping\""), "{out}");

    // EOF without STOP: handler returns false after answering STATUS.
    let mut reader = std::io::Cursor::new(b"STATUS\n".as_slice());
    let mut writer: Vec<u8> = Vec::new();
    let stopping =
        handle_daemon_connection(&mut reader, &mut writer, &mut server, 4242, &args, endpoint);
    assert!(!stopping);
    let out = String::from_utf8_lossy(&writer).to_string();
    assert!(out.contains("\"status\":\"running\""), "{out}");
    let _ = std::fs::remove_dir_all(&root);
}

fn repl_test_args() -> ReplArgs {
    ReplArgs {
        file: None,
        sample_rate: 48_000,
        buffer_size: 128,
        cps: 0.5,
        headless_repl: true,
        recovery_mode: RecoveryMode::ResumeLastGood,
    }
}

#[test]
fn repl_process_line_failing_writer_each_command_arm() {
    let args = repl_test_args();
    let mut server = silverwave_mcp::SilverWaveMcpServer::new(McpCliArgs::default());
    for line in [
        "hush",
        "panic",
        "set_cps 1.25",
        "set_cps inf",
        "set_cps abc",
        "s(\"bd sd\")",
        "(((",
    ] {
        let mut writer = AlwaysFailWriter;
        let res = repl_process_line(line, &args, &mut server, &mut writer);
        assert!(res.is_err(), "{line}");
    }
}

#[test]
fn repl_eval_summary_unterminated_quote_is_error() {
    let args = repl_test_args();
    assert!(repl_eval_summary("s(\"bd sd", &args).is_err());
}

#[test]
fn render_mini_audio_fallback_error_arms() {
    // No closing quote after the opening DSL quote.
    assert!(render_mini_audio("s(\"bd sd", 0.5, 8_000, 0).is_err());
    // Quoted payload that itself fails to parse.
    assert!(render_mini_audio(r##""((("x"##, 0.5, 8_000, 0).is_err());
}

#[test]
fn parse_json_string_after_quote_truncated_escapes() {
    // Backslash at end of input: the escaped byte is missing.
    assert_eq!(parse_json_string_after_quote("\"ab\\", 1), None);
    // Truncated \u escape.
    assert_eq!(parse_json_string_after_quote("\"ab\\u12", 1), None);
    // Well-formed escape still parses.
    assert_eq!(
        parse_json_string_after_quote("\"a\\nbd\"rest", 1),
        Some(("a\nbd".to_string(), 7))
    );
}

#[test]
fn json_u64_field_after_overflow_is_none() {
    assert_eq!(
        json_u64_field_after("{\"bytes\":99999999999999999999999}", 0, "bytes"),
        None
    );
    assert_eq!(
        json_u64_field_after("{\"bytes\":42}", 0, "bytes").map(|(v, _)| v),
        Some(42)
    );
}

#[test]
fn collect_sampler_wav_files_missing_dir_and_non_wav_children() {
    let root = unit_root("wavfiles");
    std::fs::write(root.join("a.wav"), b"x").unwrap();
    std::fs::write(root.join("b.txt"), b"x").unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/c.wav"), b"x").unwrap();
    let mut out: Vec<PathBuf> = Vec::new();
    collect_sampler_wav_files(&root, &mut out).unwrap();
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(out.iter().any(|p| p.ends_with("a.wav")), "{out:?}");
    assert!(out.iter().any(|p| p.ends_with("c.wav")), "{out:?}");
    let mut out2: Vec<PathBuf> = Vec::new();
    assert!(collect_sampler_wav_files(&root.join("missing"), &mut out2).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn run_repl_loop_zero_cps_skips_initial_set_cps() {
    let mut args = repl_test_args();
    args.cps = 0.0;
    let mut reader = std::io::Cursor::new(b"quit\n".as_slice());
    let mut writer: Vec<u8> = Vec::new();
    let report = run_repl_loop(&args, &mut reader, &mut writer);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
}

#[test]
fn osc_loop_huge_clock_hz_zero_timeout_is_io_error() {
    // hz = u32::MAX makes the recv timeout sub-millisecond, which std
    // rejects as a zero duration: the loop reports the set-timeout IoError
    // immediately instead of entering the receive loop.
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap();
    let args = OscBridgeArgs {
        listen,
        targets: Vec::new(),
        dialect: "superdirt".to_string(),
        latency_secs: 0.0,
        clock_broadcast_hz: u32::MAX,
    };
    let mut writer: Vec<u8> = Vec::new();
    let report = run_osc_loop_with_writer(&args, socket, &mut writer);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to set OSC read timeout"),
        "{report:?}"
    );
}

#[cfg(windows)]
fn deny_read(dir: &Path) -> String {
    let who = String::from_utf8_lossy(
        &std::process::Command::new("whoami")
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    let out = std::process::Command::new("icacls")
        .arg(dir)
        .arg("/deny")
        .arg(format!("{who}:(RD)"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "icacls deny failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    who
}

#[cfg(windows)]
fn restore_read(dir: &Path, who: &str) {
    let out = std::process::Command::new("icacls")
        .arg(dir)
        .arg("/remove:d")
        .arg(who)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "icacls restore failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(windows)]
#[test]
fn sampler_tree_recursion_into_denied_subdir_is_error() {
    let root = unit_root("denied-subdir");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/a.wav"), b"x").unwrap();
    let who = deny_read(&root.join("sub"));
    // Each tree walk recurses into sub/, whose listing now fails; the
    // recursion error propagates out of every walk.
    let mut wav_out: Vec<PathBuf> = Vec::new();
    assert!(collect_sampler_wav_files(&root, &mut wav_out).is_err());
    assert!(silverwave_cli::cli::count_sampler_tree(&root).is_err());
    let mut entries = Vec::new();
    assert!(silverwave_cli::cli::collect_sampler_tree(&root, &root, &mut entries, false).is_err());
    restore_read(&root.join("sub"), &who);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn render_bare_output_filename() {
    let root = unit_root("render-bare");
    let input = root.join("sketch.sw");
    std::fs::write(&input, "s(\"bd sd\")").unwrap();
    let bare = PathBuf::from(format!("sw-cli-render-bare-{}.wav", std::process::id()));
    let _ = std::fs::remove_file(&bare);
    let report = execute_cli_subcommand(
        &GlobalOptions::default(),
        Subcommand::Render(RenderArgs {
            input,
            output: bare.clone(),
            format: "wav16".to_string(),
            cycles: Some(0.0),
            duration_secs: None,
            tail_secs: 0.0,
            sample_rate: 48_000,
            bit_depth: 16,
            stem_split: false,
            seed: 0,
            normalize_lufs: None,
            video: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(bare.is_file());
    let _ = std::fs::remove_file(&bare);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_tcp_command_peer_closes_immediately_errors() {
    // Server accepts and drops every connection without reading: the
    // client write/read then fails (reset) or sees EOF — either way an
    // Err, never a reply.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..50 {
            match listener.accept() {
                Ok((stream, _)) => drop(stream),
                Err(_) => return,
            }
        }
    });
    let mut io_errors = 0usize;
    for _ in 0..50 {
        match daemon_tcp_command(addr, "STATUS", Duration::from_secs(2)) {
            Ok(reply) => panic!("unexpected reply: {reply}"),
            Err(e) => {
                if e != "empty reply from daemon" {
                    io_errors += 1;
                }
            }
        }
    }
    server.join().unwrap();
    assert!(
        io_errors > 0,
        "expected at least one reset io-error, got none in 50 attempts"
    );
}

#[test]
fn eval_unbalanced_and_valid_expr_dispatch() {
    let global = GlobalOptions::default();
    let eval = |expr: &str| {
        execute_cli_subcommand(
            &global,
            Subcommand::Eval(EvalArgs {
                expr: Some(expr.to_string()),
                file: None,
                cycles_start: 0.0,
                cycles_end: 1.0,
                cps: 0.5,
                format_json: false,
                send_daemon: false,
                slot: "d1".to_string(),
                hush: false,
            }),
        )
    };
    // Unbalanced / mismatched brackets: mini parse fails and the balance
    // scan also fails, so eval reports EvalError.
    for expr in ["(((", "s(\"bd\"", "]", "bd @ sd"] {
        let report = eval(expr);
        assert_eq!(
            report.exit_code,
            SilverWaveExitCode::EvalError,
            "{expr}: {report:?}"
        );
        assert!(report.stderr_text.contains("Eval error:"), "{report:?}");
    }
    // Balanced, well-formed expressions evaluate successfully.
    for expr in ["foo(bar)", "s(bd)", "{bd}"] {
        let report = eval(expr);
        assert_eq!(
            report.exit_code,
            SilverWaveExitCode::Success,
            "{expr}: {report:?}"
        );
    }
}

#[test]
fn osc_loop_clock_to_closed_port_is_fatal_io_error() {
    // Clock broadcasts go to a closed loopback port; the ICMP port-
    // unreachable makes a subsequent recv fail with a connection-reset
    // error, which the loop reports as a fatal IoError (no quit packet
    // is needed for the loop to return).
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap();
    let closed = {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = s.local_addr().unwrap();
        drop(s);
        addr
    };
    let args = OscBridgeArgs {
        listen,
        targets: vec![closed],
        dialect: "superdirt".to_string(),
        latency_secs: 0.0,
        clock_broadcast_hz: 1_000,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut writer: Vec<u8> = Vec::new();
        let report = run_osc_loop_with_writer(&args, socket, &mut writer);
        let _ = tx.send(format!(
            "code={:?} stderr={}",
            report.exit_code, report.stderr_text
        ));
    });
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(msg) => assert!(msg.contains("OSC receive failed"), "{msg}"),
        Err(_) => {
            // Fallback (no ICMP reset observed): stop the loop politely
            // so the test cannot hang, and require the clean quit path.
            let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut pkt = b"/silverwave/quit".to_vec();
            pkt.push(0);
            while !pkt.len().is_multiple_of(4) {
                pkt.push(0);
            }
            let _ = sender.send_to(&pkt, listen);
            let msg = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("osc loop should exit after quit");
            assert!(msg.contains("code=Success"), "{msg}");
        }
    }
}

#[test]
fn daemon_tcp_command_zero_timeout_is_error() {
    // A zero duration is rejected by TcpStream::set_read_timeout before
    // any reply can be read.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        // `connect_timeout(ZERO)` may fail before any connection is made
        // (nonblocking connect + zero poll timeout), so `accept` must not
        // block forever — poll with a deadline instead.
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => {
                    std::thread::sleep(Duration::from_millis(100));
                    drop(stream);
                    return;
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return,
            }
        }
    });
    let err = daemon_tcp_command(addr, "STATUS", Duration::ZERO).unwrap_err();
    assert!(err.contains("0 duration"), "{err}");
    server.join().unwrap();
}
