//! Live-backend integration suite for Slot A wiring: real daemon TCP server
//! (binary-level foreground + background spawn), REPL loop over an in-memory
//! reader, OSC packet handling + UDP loop, LSP stdio framing via the binary,
//! MCP HTTP-SSE bind/serve via `execute_cli_subcommand`, and sampler import
//! over local HTTP plus WAV->FLAC conversion.

#![forbid(unsafe_code)]

use silverwave_cli::{
    DaemonArgs, GlobalOptions, LspArgs, OscBridgeArgs, OscBridgeState, RecoveryMode, ReplArgs,
    SamplerSubcommand, SilverWaveExitCode, Subcommand, build_osc_clock_packet,
    execute_cli_subcommand, handle_osc_packet, run_osc_loop_with_writer, run_repl_loop,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn unique_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "sw-live-{tag}-{}-{}",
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

fn free_tcp_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    addr
}

fn free_udp_addr() -> SocketAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    drop(socket);
    addr
}

fn daemon_command(addr: SocketAddr, command: &str) -> String {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .unwrap_or_else(|e| panic!("connect to daemon {addr} for {command}: {e}"));
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    writeln!(stream, "{command}").unwrap();
    stream.flush().unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .unwrap_or_else(|e| panic!("read daemon reply for {command}: {e}"));
    line.trim().to_string()
}

fn wait_for_daemon_status(addr: SocketAddr) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            if writeln!(stream, "STATUS").is_ok() && stream.flush().is_ok() {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() && !line.trim().is_empty() {
                    return line.trim().to_string();
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not answer STATUS on {addr} within 5s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_child_exit(child: &mut std::process::Child, what: &str) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait().unwrap() {
            Some(status) => return status,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    panic!("{what} did not exit within 5s");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn binary_exe() -> &'static str {
    env!("CARGO_BIN_EXE_silverwave-cli")
}

fn repl_args() -> ReplArgs {
    ReplArgs {
        file: None,
        sample_rate: 48_000,
        buffer_size: 128,
        cps: 0.5,
        headless_repl: true,
        recovery_mode: RecoveryMode::ResumeLastGood,
    }
}

// ---------------------------------------------------------------------------
// Daemon: binary-level foreground server (STATUS / SET_CPS / HUSH / STOP)
// ---------------------------------------------------------------------------

#[test]
fn daemon_foreground_binary_status_set_cps_hush_stop() {
    let root = unique_root("daemon-fg");
    let addr = free_tcp_addr();
    let pid_file = root.join("silverwave.pid");
    let socket_path = root.join("silverwave.sock");
    let mut child = std::process::Command::new(binary_exe())
        .args([
            "daemon",
            "--foreground",
            "--listen-tcp",
            &addr.to_string(),
            "--pid-file",
            pid_file.to_str().unwrap(),
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn foreground daemon");
    let child_pid = child.id();

    let status = wait_for_daemon_status(addr);
    assert!(status.contains("\"status\":\"running\""), "{status}");
    assert!(status.contains(&format!("\"pid\":{child_pid}")), "{status}");
    // Pid file holds the daemon's own pid while it runs.
    let pid_text = std::fs::read_to_string(&pid_file).unwrap();
    assert_eq!(pid_text.trim(), child_pid.to_string());

    let set_cps = daemon_command(addr, "SET_CPS 1.25");
    assert!(set_cps.contains("1.25"), "{set_cps}");
    let after = daemon_command(addr, "STATUS");
    assert!(after.contains("1.25"), "{after}");

    let hush = daemon_command(addr, "HUSH");
    assert!(hush.contains("\"hushed\":true"), "{hush}");

    let ping = daemon_command(addr, "PING");
    assert!(ping.contains("\"pong\":true"), "{ping}");

    let stop = daemon_command(addr, "STOP");
    assert!(stop.contains("stopping"), "{stop}");

    let status_code = wait_child_exit(&mut child, "foreground daemon");
    assert!(status_code.success(), "{status_code:?}");
    assert!(!pid_file.exists(), "pid file must be removed on STOP");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_background_binary_start_status_stop_via_execute() {
    let root = unique_root("daemon-bg");
    let addr = free_tcp_addr();
    let pid_file = root.join("silverwave.pid");
    let socket_path = root.join("silverwave.sock");
    // Non-foreground start spawns a grandchild daemon and polls STATUS.
    // Redirect the launcher's stdout to a file (not a pipe): on Windows a
    // long-lived grandchild inherits the launcher's pipe handles, so
    // `Command::output()` would block reading EOF until the daemon stops
    // (a deadlock for a test that must stop it via a later command).
    let report_path = root.join("bg-report.txt");
    let report_file = std::fs::File::create(&report_path).unwrap();
    let mut launcher = std::process::Command::new(binary_exe())
        .args([
            "daemon",
            "--listen-tcp",
            &addr.to_string(),
            "--pid-file",
            pid_file.to_str().unwrap(),
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(report_file)
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn background-start binary");
    let launch_status = wait_child_exit(&mut launcher, "background launcher");
    assert!(launch_status.success(), "{launch_status:?}");
    let stdout = std::fs::read_to_string(&report_path).unwrap();
    assert!(stdout.contains("\"status\":\"running\""), "{stdout}");
    let grandchild_pid_text = std::fs::read_to_string(&pid_file).unwrap();
    let grandchild_pid: u32 = grandchild_pid_text.trim().parse().unwrap();
    assert!(
        stdout.contains(&format!("\"pid\":{grandchild_pid}")),
        "{stdout}"
    );

    let global = GlobalOptions::default();
    let daemon_args = |stop: bool, status: bool| DaemonArgs {
        socket: socket_path.clone(),
        listen_tcp: Some(addr),
        pid_file: pid_file.clone(),
        foreground: false,
        realtime_priority: 0,
        lock_memory: false,
        watchdog_timeout_ms: 5000,
        stop,
        status,
    };

    let status_report =
        execute_cli_subcommand(&global, Subcommand::Daemon(daemon_args(false, true)));
    assert_eq!(
        status_report.exit_code,
        SilverWaveExitCode::Success,
        "{status_report:?}"
    );
    assert!(
        status_report.stdout_text.contains("\"status\":\"running\""),
        "{status_report:?}"
    );

    let stop_report = execute_cli_subcommand(&global, Subcommand::Daemon(daemon_args(true, false)));
    assert_eq!(
        stop_report.exit_code,
        SilverWaveExitCode::Success,
        "{stop_report:?}"
    );
    assert!(!pid_file.exists());

    // After STOP (and the grandchild exiting) status must be unavailable.
    std::thread::sleep(Duration::from_millis(200));
    let gone = execute_cli_subcommand(&global, Subcommand::Daemon(daemon_args(false, true)));
    assert_eq!(gone.exit_code, SilverWaveExitCode::ServiceUnavailable);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_status_garbage_pid_and_missing_both() {
    let root = unique_root("daemon-status");
    let addr = free_tcp_addr();
    let pid_file = root.join("silverwave.pid");
    let global = GlobalOptions::default();
    let args = |pid_file: PathBuf| DaemonArgs {
        socket: root.join("sw.sock"),
        listen_tcp: Some(addr),
        pid_file,
        foreground: false,
        realtime_priority: 0,
        lock_memory: false,
        watchdog_timeout_ms: 5000,
        stop: false,
        status: true,
    };

    // Missing both endpoint and pid file -> 69.
    let missing =
        execute_cli_subcommand(&global, Subcommand::Daemon(args(root.join("absent.pid"))));
    assert_eq!(missing.exit_code, SilverWaveExitCode::ServiceUnavailable);

    // Garbage pid file while endpoint is unreachable -> 65.
    std::fs::write(&pid_file, "not-a-pid").unwrap();
    let garbage = execute_cli_subcommand(&global, Subcommand::Daemon(args(pid_file.clone())));
    assert_eq!(garbage.exit_code, SilverWaveExitCode::DataError);

    // Parseable pid file while endpoint is unreachable -> pid_file_present.
    std::fs::write(&pid_file, "4242\n").unwrap();
    let present = execute_cli_subcommand(&global, Subcommand::Daemon(args(pid_file)));
    assert_eq!(present.exit_code, SilverWaveExitCode::Success);
    assert!(present.stdout_text.contains("pid_file_present"));
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// REPL loop
// ---------------------------------------------------------------------------

#[test]
fn repl_loop_cursor_commands_eval_quit() {
    let mut writer: Vec<u8> = Vec::new();
    let input = b"hush\npanic\nset_cps 1.25\ns(\"bd sd\")\nquit\ns(\"never evaluated\")\n";
    let report = run_repl_loop(
        &repl_args(),
        &mut std::io::Cursor::new(input.as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    let out = String::from_utf8_lossy(&writer).to_string();
    assert!(out.contains("\"hushed\":true"), "{out}");
    assert!(out.contains("\"killed_voices\":32"), "{out}");
    assert!(out.contains("\"cps\":1.25"), "{out}");
    assert!(out.contains("events=2"), "{out}");
    assert!(out.contains("rms="), "{out}");
    assert!(out.contains("peak="), "{out}");
    // Lines after `quit` are not evaluated.
    assert_eq!(out.matches("evaluated").count(), 1, "{out}");
}

#[test]
fn repl_loop_missing_initial_file_is_no_input() {
    let mut args = repl_args();
    args.file = Some(unique_root("repl-missing").join("does-not-exist.sw"));
    let mut writer: Vec<u8> = Vec::new();
    let report = run_repl_loop(
        &args,
        &mut std::io::Cursor::new(b"quit\n".as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::NoInput, "{report:?}");
    assert!(writer.is_empty());
}

#[test]
fn repl_loop_initial_file_then_eof() {
    let root = unique_root("repl-file");
    let file = root.join("sketch.sw");
    std::fs::write(&file, "bd sd hh\n").unwrap();
    let mut args = repl_args();
    args.file = Some(file);
    let mut writer: Vec<u8> = Vec::new();
    let report = run_repl_loop(
        &args,
        &mut std::io::Cursor::new(b"".as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    let out = String::from_utf8_lossy(&writer).to_string();
    assert!(out.contains("events=3"), "{out}");
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// OSC packet handling + UDP loop
// ---------------------------------------------------------------------------

fn osc_string_padded(text: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn osc_packet(address: &str, typetags: &str, args: &[u8]) -> Vec<u8> {
    let mut packet = Vec::new();
    osc_string_padded(address, &mut packet);
    if !typetags.is_empty() {
        osc_string_padded(typetags, &mut packet);
    }
    packet.extend_from_slice(args);
    packet
}

fn play_packet() -> Vec<u8> {
    let mut args = Vec::new();
    osc_string_padded("kick", &mut args);
    args.extend_from_slice(&1i32.to_be_bytes());
    args.extend_from_slice(&0.5f32.to_be_bytes());
    osc_packet("/dirt/play", ",sif", &args)
}

#[test]
fn osc_handle_packet_states() {
    let target: SocketAddr = "127.0.0.1:57120".parse().unwrap();
    let mut state = OscBridgeState::new(vec![target], "superdirt".to_string());

    let line = handle_osc_packet(&play_packet(), &mut state).unwrap();
    assert!(line.contains("forwarding /dirt/play"), "{line}");
    assert!(line.contains("\"kick\""), "{line}");
    assert!(state.forward_last);
    assert!(!state.hushed);

    let line = handle_osc_packet(&osc_packet("/silverwave/hush", "", &[]), &mut state).unwrap();
    assert!(line.contains("hushed"), "{line}");
    assert!(state.hushed);
    assert!(!state.forward_last);

    let line = handle_osc_packet(&play_packet(), &mut state).unwrap();
    assert!(line.contains("hushed: dropped /dirt/play"), "{line}");
    assert!(!state.forward_last);

    let line = handle_osc_packet(b"no-nul-here", &mut state).unwrap();
    assert!(line.contains("malformed osc packet"), "{line}");

    // Clock packets parse through the same handler (typetag `f`).
    let mut clock_state = OscBridgeState::default();
    let line = handle_osc_packet(&build_osc_clock_packet(1.5), &mut clock_state).unwrap();
    assert!(line.contains("/silverwave/clock"), "{line}");
    assert!(line.contains("1.5"), "{line}");
    assert!(clock_state.forward_last);

    let line = handle_osc_packet(&osc_packet("/silverwave/quit", "", &[]), &mut state).unwrap();
    assert!(line.contains("quitting"), "{line}");
    assert!(state.quit);
}

#[test]
fn osc_loop_forwards_hushes_and_quits_over_udp() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target = receiver.local_addr().unwrap();
    let listen = free_udp_addr();
    let args = OscBridgeArgs {
        listen,
        targets: vec![target],
        dialect: "superdirt".to_string(),
        latency_secs: 0.0,
        clock_broadcast_hz: 0,
    };
    let loop_args = args.clone();
    let handle = std::thread::spawn(move || {
        let socket = UdpSocket::bind(loop_args.listen).unwrap();
        let mut writer: Vec<u8> = Vec::new();
        let report = run_osc_loop_with_writer(&loop_args, socket, &mut writer);
        (report, String::from_utf8_lossy(&writer).to_string())
    });

    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    // Give the loop thread a moment to bind.
    std::thread::sleep(Duration::from_millis(100));

    let play = play_packet();
    client.send_to(&play, listen).unwrap();
    let mut buf = vec![0u8; 4096];
    let (n, _src) = receiver.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], play.as_slice(), "raw packet must be forwarded");

    client
        .send_to(&osc_packet("/silverwave/hush", "", &[]), listen)
        .unwrap();
    std::thread::sleep(Duration::from_millis(50));
    client.send_to(&play, listen).unwrap();
    // Hushed play packets are dropped: nothing arrives at the target.
    receiver
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    assert!(receiver.recv_from(&mut buf).is_err());

    client.send_to(b"junk-no-nul", listen).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    client
        .send_to(&osc_packet("/silverwave/quit", "", &[]), listen)
        .unwrap();

    let (report, out) = handle.join().unwrap();
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(out.contains("forwarding /dirt/play"), "{out}");
    assert!(out.contains("hushed: dropped /dirt/play"), "{out}");
    assert!(out.contains("malformed osc packet"), "{out}");
    assert!(out.contains("quitting"), "{out}");
}

#[test]
fn osc_binary_spawn_forwards_and_quits() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target = receiver.local_addr().unwrap();
    let listen = free_udp_addr();
    let mut child = std::process::Command::new(binary_exe())
        .args([
            "osc",
            "--listen",
            &listen.to_string(),
            "--target",
            &target.to_string(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn osc binary");
    std::thread::sleep(Duration::from_millis(200));
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    let play = play_packet();
    client.send_to(&play, listen).unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buf = vec![0u8; 4096];
    let (n, _src) = receiver.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], play.as_slice());

    client
        .send_to(&osc_packet("/silverwave/quit", "", &[]), listen)
        .unwrap();
    let status = wait_child_exit(&mut child, "osc binary");
    assert!(status.success(), "{status:?}");
}

// ---------------------------------------------------------------------------
// LSP stdio (binary-level) and non-stdio configuration error
// ---------------------------------------------------------------------------

#[test]
fn lsp_non_stdio_is_service_unavailable() {
    let report = execute_cli_subcommand(
        &GlobalOptions::default(),
        Subcommand::Lsp(LspArgs {
            stdio: false,
            socket_port: Some(9255),
            pipe: None,
            daemon_socket: None,
            client_process_id: None,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(
        report
            .stderr_text
            .contains("socket transport not configured")
    );
}

#[test]
fn lsp_binary_stdio_initialize_then_eof() {
    let mut child = std::process::Command::new(binary_exe())
        .arg("lsp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn lsp binary");
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
    {
        let stdin = child.stdin.as_mut().unwrap();
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        stdin.flush().unwrap();
    }
    // Closing stdin is a clean EOF at a message boundary for serve_stdio.
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(stdout.contains("Content-Length:"), "{stdout}");
    assert!(stdout.contains("\"id\":1"), "{stdout}");
}

// ---------------------------------------------------------------------------
// MCP HTTP-SSE: bind conflict is 69; a live POST ping is answered
// ---------------------------------------------------------------------------

fn http_mcp_args(bind: SocketAddr) -> silverwave_mcp::McpCliArgs {
    silverwave_mcp::McpCliArgs {
        transport: silverwave_mcp::McpTransportMode::HttpSse {
            endpoint_path: "/mcp".to_string(),
            bearer_token: None,
            allowed_origins: vec![],
        },
        bind,
        ..Default::default()
    }
}

#[test]
fn mcp_http_sse_bind_conflict_is_service_unavailable() {
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap();
    let report = execute_cli_subcommand(
        &GlobalOptions::default(),
        Subcommand::Mcp(http_mcp_args(addr)),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(report.stderr_text.contains("mcp: service unavailable"));
    assert!(report.stderr_text.contains("failed to bind"));
    drop(held);
}

#[test]
fn mcp_http_sse_serves_post_ping() {
    let addr = free_tcp_addr();
    let args = http_mcp_args(addr);
    // serve_http_sse blocks accepting forever; run the execute arm on a
    // thread (the test process exit reaps it) and drive one POST ping.
    std::thread::spawn(move || {
        let _ = execute_cli_subcommand(&GlobalOptions::default(), Subcommand::Mcp(args));
    });
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut response = String::new();
    loop {
        match TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
            Ok(mut stream) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream.write_all(request.as_bytes()).unwrap();
                stream.flush().unwrap();
                let mut buf = [0u8; 4096];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => response.push_str(&String::from_utf8_lossy(&buf[..n])),
                        Err(_) => break,
                    }
                }
                break;
            }
            Err(_) => {
                assert!(
                    Instant::now() < deadline,
                    "mcp http server never bound {addr}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    assert!(response.contains("200"), "{response}");
    assert!(response.contains("\"result\":{}"), "{response}");
}

// ---------------------------------------------------------------------------
// Sampler import: HTTP fetch via sampler_net + WAV->FLAC conversion
// ---------------------------------------------------------------------------

/// Serves exactly one HTTP request with the given status/body on a thread.
fn serve_http_once(status_line: &str, content_type: &str, body: &[u8]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let response = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut bytes = response.into_bytes();
    bytes.extend_from_slice(body);
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    addr
}

fn minimal_wav_bytes() -> Vec<u8> {
    // 16-bit PCM mono 8000 Hz, 4 samples.
    let sample_rate: u32 = 8000;
    let data: Vec<i16> = vec![0, 4000, -4000, 0];
    let data_len = (data.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in data {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[test]
fn sampler_import_http_fetch_and_404_mapping() {
    let root = unique_root("sampler-http");
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };

    // 200: body lands in the bank derived from the URL file name.
    let addr = serve_http_once("200 OK", "audio/wav", b"kick-bytes");
    let url = format!("http://127.0.0.1:{}/kick.wav", addr.port());
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: url,
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert_eq!(
        std::fs::read(sample_dir.join("kick/kick.wav")).unwrap(),
        b"kick-bytes"
    );
    assert!(sample_dir.join("samples.lock.json").is_file());

    // 404 -> DataError (65), not a successful import.
    let addr404 = serve_http_once("404 Not Found", "text/plain", b"nope");
    let url404 = format!("http://127.0.0.1:{}/missing.wav", addr404.port());
    let report404 = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: url404,
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(report404.exit_code, SilverWaveExitCode::DataError);
    assert!(report404.stderr_text.contains("404"), "{report404:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sampler_import_convert_flac_success_and_failure() {
    let root = unique_root("sampler-flac");
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };

    // Valid WAV + convert_flac: wav replaced by flac, manifest regenerated.
    let src_dir = root.join("src-good");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("kick.wav"), minimal_wav_bytes()).unwrap();
    let ok = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: src_dir.to_string_lossy().to_string(),
            bank_name: Some("drums".to_string()),
            convert_flac: true,
        }),
    );
    assert_eq!(ok.exit_code, SilverWaveExitCode::Success, "{ok:?}");
    assert!(sample_dir.join("drums/kick.flac").is_file(), "{ok:?}");
    assert!(!sample_dir.join("drums/kick.wav").exists(), "{ok:?}");
    let manifest = std::fs::read_to_string(sample_dir.join("samples.lock.json")).unwrap();
    assert!(manifest.contains("kick.flac"), "{manifest}");
    assert!(!manifest.contains("kick.wav"), "{manifest}");

    // Invalid WAV bytes + convert_flac -> DataError (65).
    let bad_dir = root.join("src-bad");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(bad_dir.join("hat.wav"), b"not-a-wav").unwrap();
    let bad = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: bad_dir.to_string_lossy().to_string(),
            bank_name: Some("bad".to_string()),
            convert_flac: true,
        }),
    );
    assert_eq!(bad.exit_code, SilverWaveExitCode::DataError, "{bad:?}");
    let _ = std::fs::remove_dir_all(&root);
}
