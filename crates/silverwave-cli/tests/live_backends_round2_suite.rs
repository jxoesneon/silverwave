//! Round-2 live-backend suite (Slot A): error/edge arms of the daemon TCP
//! loop (PANIC, unknown command, invalid `SET_CPS`, blank lines, bind
//! conflicts, pid-file failures, background spawn failures), REPL loop
//! error arms (invalid `set_cps`, eval errors, failing reader/writer,
//! initial-file edges), OSC malformed-packet variants plus clock broadcast
//! and writer failure, MCP stdio with an HTTP-SSE transport, LSP malformed
//! framing, and sampler HTTP import error mapping plus convert-flac edges.

#![forbid(unsafe_code)]

use silverwave_cli::{
    DaemonArgs, GlobalOptions, OscBridgeArgs, OscBridgeState, RecoveryMode, ReplArgs,
    SamplerSubcommand, SilverWaveExitCode, Subcommand, build_osc_clock_packet,
    execute_cli_subcommand, handle_osc_packet, run_mcp_stdio_with_reader, run_osc_loop_with_writer,
    run_repl_loop,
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
        "sw-live2-{tag}-{}-{}",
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

fn binary_exe() -> &'static str {
    env!("CARGO_BIN_EXE_silverwave-cli")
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

fn daemon_args(
    socket: PathBuf,
    addr: SocketAddr,
    pid_file: PathBuf,
    foreground: bool,
    stop: bool,
    status: bool,
) -> DaemonArgs {
    DaemonArgs {
        socket,
        listen_tcp: Some(addr),
        pid_file,
        foreground,
        realtime_priority: 0,
        lock_memory: false,
        watchdog_timeout_ms: 5000,
        stop,
        status,
    }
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

struct FailingWriter;

impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "simulated write failure",
        ))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "simulated flush failure",
        ))
    }
}

struct FailingReader;

impl Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "simulated read failure",
        ))
    }
}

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

fn minimal_wav_bytes() -> Vec<u8> {
    let sample_rate: u32 = 8000;
    let data: Vec<i16> = vec![0, 4000, -4000, 0];
    let data_len = (data.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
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

fn daemon_ask(stream: &mut TcpStream, reader: &mut BufReader<TcpStream>, command: &str) -> String {
    writeln!(stream, "{command}").unwrap();
    stream.flush().unwrap();
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .unwrap_or_else(|e| panic!("read daemon reply for {command}: {e}"));
    line.trim().to_string()
}

// ---------------------------------------------------------------------------
// Daemon: binary foreground dispatch arms (blank lines, PANIC, bad SET_CPS)
// ---------------------------------------------------------------------------

#[test]
fn daemon_binary_dispatch_panic_unknown_bad_set_cps_and_blank_lines() {
    let root = unique_root("daemon-dispatch");
    let addr = free_tcp_addr();
    let pid_file = root.join("silverwave.pid");
    let mut child = std::process::Command::new(binary_exe())
        .args([
            "daemon",
            "--foreground",
            "--listen-tcp",
            &addr.to_string(),
            "--pid-file",
            pid_file.to_str().unwrap(),
            "--socket",
            root.join("silverwave.sock").to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn foreground daemon");
    let status = wait_for_daemon_status(addr);
    assert!(status.contains("\"status\":\"running\""), "{status}");

    // One connection, several commands: blank lines produce no reply and
    // must not disturb the following command on the same connection.
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());

    writeln!(stream).unwrap();
    writeln!(stream).unwrap();
    stream.flush().unwrap();
    let status = daemon_ask(&mut stream, &mut reader, "STATUS");
    assert!(status.contains("\"status\":\"running\""), "{status}");

    let panic = daemon_ask(&mut stream, &mut reader, "PANIC");
    assert!(panic.contains("\"panicked\":true"), "{panic}");
    assert!(panic.contains("\"killed_voices\":32"), "{panic}");
    assert!(panic.contains("\"cleared_orbits\":16"), "{panic}");

    let bad = daemon_ask(&mut stream, &mut reader, "SET_CPS abc");
    assert!(bad.contains("SET_CPS requires a numeric argument"), "{bad}");

    // `inf` parses as f64, then the MCP server rejects it as non-finite.
    let inf = daemon_ask(&mut stream, &mut reader, "SET_CPS inf");
    assert!(inf.contains("\"error\""), "{inf}");
    assert!(inf.contains("must be finite"), "{inf}");

    let unknown = daemon_ask(&mut stream, &mut reader, "FROBNICATE xyz");
    assert!(
        unknown.contains("unknown daemon command: FROBNICATE"),
        "{unknown}"
    );

    writeln!(stream).unwrap();
    stream.flush().unwrap();
    let set = daemon_ask(&mut stream, &mut reader, "SET_CPS 2.5");
    assert!(set.contains("\"cps\":2.5"), "{set}");

    let stop = daemon_ask(&mut stream, &mut reader, "STOP");
    assert!(stop.contains("stopping"), "{stop}");
    drop(reader);
    drop(stream);

    let exit = wait_child_exit(&mut child, "foreground daemon");
    assert!(exit.success(), "{exit:?}");
    assert!(!pid_file.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_foreground_bind_conflict_binary_exits_service_unavailable() {
    let root = unique_root("daemon-bindconflict");
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap();
    let out = std::process::Command::new(binary_exe())
        .args([
            "daemon",
            "--foreground",
            "--listen-tcp",
            &addr.to_string(),
            "--pid-file",
            root.join("sw.pid").to_str().unwrap(),
            "--socket",
            root.join("sw.sock").to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run foreground daemon on occupied port");
    assert_eq!(out.status.code(), Some(69), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(stderr.contains("failed to bind"), "{stderr}");
    drop(held);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_foreground_pid_file_is_directory_is_io_error() {
    let root = unique_root("daemon-fg-piddir");
    let pid_dir = root.join("pid-as-dir");
    std::fs::create_dir_all(&pid_dir).unwrap();
    let report = execute_cli_subcommand(
        &GlobalOptions::default(),
        Subcommand::Daemon(daemon_args(
            root.join("sw.sock"),
            free_tcp_addr(),
            pid_dir,
            true,
            false,
            false,
        )),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to write pid file"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_stop_unexpected_reply_and_empty_reply_are_service_unavailable() {
    let root = unique_root("daemon-stop-fake");
    let global = GlobalOptions::default();

    // Fake server: answers STOP with a non-JSON line.
    let addr = free_tcp_addr();
    let listener = TcpListener::bind(addr).unwrap();
    let fake = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = writeln!(stream, "hello-not-json");
            let _ = stream.flush();
        }
    });
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Daemon(daemon_args(
            root.join("sw.sock"),
            addr,
            root.join("sw.pid"),
            false,
            true,
            false,
        )),
    );
    fake.join().unwrap();
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    assert!(
        report
            .stderr_text
            .contains("unexpected reply: hello-not-json"),
        "{report:?}"
    );

    // Fake server: accepts STOP then closes without replying.
    let addr = free_tcp_addr();
    let listener = TcpListener::bind(addr).unwrap();
    let fake = std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
        }
    });
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Daemon(daemon_args(
            root.join("sw.sock"),
            addr,
            root.join("sw.pid"),
            false,
            true,
            false,
        )),
    );
    fake.join().unwrap();
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    assert!(report.stderr_text.contains("empty reply"), "{report:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_background_lock_memory_then_binary_stop() {
    let root = unique_root("daemon-bg-lock");
    let addr = free_tcp_addr();
    let pid_file = root.join("silverwave.pid");
    let socket_path = root.join("silverwave.sock");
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
            "--lock-memory",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(report_file)
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn background launcher");
    let launch = wait_child_exit(&mut launcher, "background launcher");
    assert!(launch.success(), "{launch:?}");
    let stdout = std::fs::read_to_string(&report_path).unwrap();
    assert!(stdout.contains("\"status\":\"running\""), "{stdout}");

    let stopped = std::process::Command::new(binary_exe())
        .args([
            "daemon",
            "--stop",
            "--listen-tcp",
            &addr.to_string(),
            "--pid-file",
            pid_file.to_str().unwrap(),
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run daemon --stop");
    assert!(stopped.status.success(), "{stopped:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!pid_file.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_background_child_bind_conflict_is_service_unavailable() {
    let root = unique_root("daemon-bg-conflict");
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap();
    let out = std::process::Command::new(binary_exe())
        .args([
            "daemon",
            "--listen-tcp",
            &addr.to_string(),
            "--pid-file",
            root.join("sw.pid").to_str().unwrap(),
            "--socket",
            root.join("sw.sock").to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run background daemon on occupied port");
    assert_eq!(out.status.code(), Some(69), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(stderr.contains("exited before becoming ready"), "{stderr}");
    drop(held);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_background_pid_file_is_directory_is_io_error() {
    let root = unique_root("daemon-bg-piddir");
    let pid_dir = root.join("pid-as-dir");
    std::fs::create_dir_all(&pid_dir).unwrap();
    let out = std::process::Command::new(binary_exe())
        .args([
            "daemon",
            "--listen-tcp",
            &free_tcp_addr().to_string(),
            "--pid-file",
            pid_dir.to_str().unwrap(),
            "--socket",
            root.join("sw.sock").to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run background daemon with pid dir");
    assert_eq!(out.status.code(), Some(74), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(stderr.contains("Failed to write pid file"), "{stderr}");
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// REPL loop error arms
// ---------------------------------------------------------------------------

#[test]
fn repl_invalid_set_cps_and_eval_error_lines() {
    let mut writer: Vec<u8> = Vec::new();
    let input = b"\nset_cps abc\nset_cps\nset_cps inf\n(((\nquit\nbd sd\n";
    let report = run_repl_loop(
        &repl_args(),
        &mut std::io::Cursor::new(input.as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    let out = String::from_utf8_lossy(&writer).to_string();
    assert_eq!(out.matches("set_cps error: expected").count(), 2, "{out}");
    assert!(out.contains("must be finite"), "{out}");
    assert!(out.contains("eval error:"), "{out}");
    // The line after `quit` is never evaluated.
    assert!(!out.contains("events=2"), "{out}");
}

#[test]
fn repl_initial_file_blank_lines_then_quit_breaks_file_loop() {
    let root = unique_root("repl-file-quit");
    let file = root.join("sketch.sw");
    std::fs::write(&file, "\nbd sd\nquit\ns(\"never evaluated\")\n").unwrap();
    let mut args = repl_args();
    args.file = Some(file);
    let mut writer: Vec<u8> = Vec::new();
    let report = run_repl_loop(
        &args,
        &mut std::io::Cursor::new(b"quit\n".as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    let out = String::from_utf8_lossy(&writer).to_string();
    assert!(out.contains("events=2"), "{out}");
    assert_eq!(out.matches("evaluated").count(), 1, "{out}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn repl_initial_file_is_directory_is_io_error() {
    let root = unique_root("repl-file-dir");
    let mut args = repl_args();
    args.file = Some(root.clone());
    let mut writer: Vec<u8> = Vec::new();
    let report = run_repl_loop(
        &args,
        &mut std::io::Cursor::new(b"quit\n".as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to read REPL input file"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn repl_failing_writer_stdin_and_initial_file_are_io_errors() {
    // Stdin path: `hush` writes, the writer fails.
    let mut writer = FailingWriter;
    let report = run_repl_loop(
        &repl_args(),
        &mut std::io::Cursor::new(b"hush\n".as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to write REPL output"),
        "{report:?}"
    );

    // Initial-file path: same failure while draining the file.
    let root = unique_root("repl-file-writer");
    let file = root.join("sketch.sw");
    std::fs::write(&file, "hush\n").unwrap();
    let mut args = repl_args();
    args.file = Some(file);
    let mut writer = FailingWriter;
    let report = run_repl_loop(
        &args,
        &mut std::io::Cursor::new(b"".as_slice()),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to write REPL output"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn repl_failing_reader_is_io_error() {
    let mut writer: Vec<u8> = Vec::new();
    let report = run_repl_loop(
        &repl_args(),
        &mut BufReader::new(FailingReader),
        &mut writer,
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to read REPL stdin"),
        "{report:?}"
    );
}

// ---------------------------------------------------------------------------
// OSC: malformed variants, clock bytes, clock broadcast, writer failure
// ---------------------------------------------------------------------------

#[test]
fn osc_malformed_variants_and_clock_packet_bytes() {
    let mut state = OscBridgeState::default();

    let line = handle_osc_packet(&[], &mut state).unwrap();
    assert!(
        line.contains("malformed osc packet: empty packet"),
        "{line}"
    );

    // Truncated string padding: "/a" + NUL is 3 bytes, padding needs 4.
    let line = handle_osc_packet(b"/a\0", &mut state).unwrap();
    assert!(line.contains("truncated OSC string padding"), "{line}");

    // Address pattern does not start with '/'.
    let mut pkt = Vec::new();
    osc_string_padded("abc", &mut pkt);
    let line = handle_osc_packet(&pkt, &mut state).unwrap();
    assert!(line.contains("does not start with '/'"), "{line}");

    // Typetag string without a terminating NUL.
    let mut pkt = Vec::new();
    osc_string_padded("/x", &mut pkt);
    pkt.extend_from_slice(b",sif");
    let line = handle_osc_packet(&pkt, &mut state).unwrap();
    assert!(line.contains("unterminated OSC string"), "{line}");

    // Typetag string not starting with ','.
    let line = handle_osc_packet(&osc_packet("/x", "xf", &[]), &mut state).unwrap();
    assert!(line.contains("does not start with ','"), "{line}");

    // Unsupported typetag (also exercises the arg-error return).
    let line = handle_osc_packet(&osc_packet("/x", ",x", &[]), &mut state).unwrap();
    assert!(line.contains("unsupported OSC typetag 'x'"), "{line}");

    // Truncated int32 / float32 arguments.
    let line = handle_osc_packet(&osc_packet("/x", ",i", &[0, 1]), &mut state).unwrap();
    assert!(line.contains("truncated int32 OSC argument"), "{line}");
    let line = handle_osc_packet(&osc_packet("/x", ",f", &[0, 1]), &mut state).unwrap();
    assert!(line.contains("truncated float32 OSC argument"), "{line}");

    // String argument: unterminated, and invalid UTF-8.
    let line = handle_osc_packet(&osc_packet("/x", ",s", b"abc"), &mut state).unwrap();
    assert!(line.contains("unterminated OSC string"), "{line}");
    let line = handle_osc_packet(&osc_packet("/x", ",s", &[0xff, 0, 0, 0]), &mut state).unwrap();
    assert!(line.contains("not valid UTF-8"), "{line}");

    // Hushed state drops otherwise-forwardable packets.
    state.hushed = true;
    let line = handle_osc_packet(&play_packet(), &mut state).unwrap();
    assert!(line.contains("hushed: dropped /dirt/play"), "{line}");
    assert!(!state.forward_last);

    // Clock packet wire bytes: "/silverwave/clock" padded to 20 bytes,
    // ",f" padded to 4, then the big-endian f32 payload.
    let clock = build_osc_clock_packet(1.5);
    assert_eq!(clock.len(), 28, "{clock:?}");
    assert!(clock.starts_with(b"/silverwave/clock\0\0\0"), "{clock:?}");
    assert_eq!(&clock[20..24], b",f\0\0", "{clock:?}");
    assert_eq!(&clock[24..28], &1.5f32.to_be_bytes(), "{clock:?}");

    let mut clock_state = OscBridgeState::default();
    let line = handle_osc_packet(&clock, &mut clock_state).unwrap();
    assert!(line.contains("forwarding /silverwave/clock"), "{line}");
    assert!(line.contains("1.5"), "{line}");
}

#[test]
fn osc_loop_clock_broadcast_empty_datagram_and_quit() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target = receiver.local_addr().unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap();
    let args = OscBridgeArgs {
        listen,
        targets: vec![target],
        dialect: "superdirt".to_string(),
        latency_secs: 0.0,
        clock_broadcast_hz: 20,
    };
    let loop_args = args.clone();
    let handle = std::thread::spawn(move || {
        let mut writer: Vec<u8> = Vec::new();
        let report = run_osc_loop_with_writer(&loop_args, socket, &mut writer);
        (report, String::from_utf8_lossy(&writer).to_string())
    });

    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buf = vec![0u8; 4096];
    let (n, _src) = receiver
        .recv_from(&mut buf)
        .expect("clock broadcast packet within 2s");
    let packet = &buf[..n];
    assert_eq!(packet.len(), 28, "{packet:?}");
    assert!(packet.starts_with(b"/silverwave/clock"), "{packet:?}");
    assert_eq!(&packet[20..24], b",f\0\0", "{packet:?}");

    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.send_to(&[], listen).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    client
        .send_to(&osc_packet("/silverwave/quit", "", &[]), listen)
        .unwrap();

    let (report, out) = handle.join().unwrap();
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(out.contains("malformed osc packet: empty packet"), "{out}");
    assert!(out.contains("quitting"), "{out}");
}

#[test]
fn osc_loop_failing_writer_is_io_error() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap();
    let args = OscBridgeArgs {
        listen,
        targets: Vec::new(),
        dialect: "superdirt".to_string(),
        latency_secs: 0.0,
        clock_broadcast_hz: 0,
    };
    let handle = std::thread::spawn(move || {
        let mut writer = FailingWriter;
        run_osc_loop_with_writer(&args, socket, &mut writer)
    });
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.send_to(&play_packet(), listen).unwrap();
    let report = handle.join().unwrap();
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to write OSC report"),
        "{report:?}"
    );
}

// ---------------------------------------------------------------------------
// MCP stdio with HTTP-SSE transport; LSP malformed framing via the binary
// ---------------------------------------------------------------------------

#[test]
fn mcp_stdio_reader_with_http_sse_transport_is_service_unavailable() {
    let args = silverwave_mcp::McpCliArgs {
        transport: silverwave_mcp::McpTransportMode::HttpSse {
            endpoint_path: "/mcp".to_string(),
            bearer_token: None,
            allowed_origins: Vec::new(),
        },
        bind: free_tcp_addr(),
        ..silverwave_mcp::McpCliArgs::default()
    };
    let report = run_mcp_stdio_with_reader(&args, &mut std::io::Cursor::new(b"".as_slice()));
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    assert!(
        report.stderr_text.contains("http+sse transport"),
        "{report:?}"
    );
}

#[test]
fn lsp_binary_malformed_framing_is_service_unavailable() {
    let mut child = std::process::Command::new(binary_exe())
        .arg("lsp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn lsp binary");
    {
        let stdin = child.stdin.as_mut().unwrap();
        write!(stdin, "garbage\r\n\r\n").unwrap();
        stdin.flush().unwrap();
    }
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(69), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(stderr.contains("lsp: service unavailable"), "{stderr}");
}

// ---------------------------------------------------------------------------
// Sampler import: HTTP mapping edges ( explicit bank, root URL, network
// refusal, local-I/O, fetched-parent failure) and convert-flac edges.
// ---------------------------------------------------------------------------

#[test]
fn sampler_import_http_mapping_edges() {
    let root = unique_root("sampler-http2");
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };
    let import = |global: &GlobalOptions, source: String, bank: Option<String>| {
        execute_cli_subcommand(
            global,
            Subcommand::Sampler(SamplerSubcommand::Import {
                source,
                bank_name: bank,
                convert_flac: false,
            }),
        )
    };

    // Explicit bank name wins over the URL-derived name.
    let addr = serve_http_once("200 OK", "audio/wav", b"track-bytes");
    let report = import(
        &global,
        format!("http://127.0.0.1:{}/track.wav", addr.port()),
        Some("mybank".to_string()),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"bank\":\"mybank\""),
        "{report:?}"
    );
    assert_eq!(
        std::fs::read(sample_dir.join("mybank/track.wav")).unwrap(),
        b"track-bytes"
    );

    // Root URL (empty file name) falls back to `import.bin` / bank `import`.
    let addr = serve_http_once("200 OK", "audio/wav", b"root-bytes");
    let report = import(&global, format!("http://127.0.0.1:{}/", addr.port()), None);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert_eq!(
        std::fs::read(sample_dir.join("import/import.bin")).unwrap(),
        b"root-bytes"
    );

    // Connection refused -> ServiceUnavailable (network import unavailable).
    let closed = free_tcp_addr();
    let report = import(
        &global,
        format!("http://127.0.0.1:{}/kick.wav", closed.port()),
        Some("netbank".to_string()),
    );
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    assert!(
        report.stderr_text.contains("network import unavailable"),
        "{report:?}"
    );

    // Fetched destination pre-created as a directory -> local I/O failure.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let local_bank = format!("localio{}-{nanos}", std::process::id());
    let fetched_dir = std::env::temp_dir()
        .join("silverwave-import")
        .join(&local_bank)
        .join("kick.wav");
    std::fs::create_dir_all(&fetched_dir).unwrap();
    let addr = serve_http_once("200 OK", "audio/wav", b"kick-bytes");
    let report = import(
        &global,
        format!("http://127.0.0.1:{}/kick.wav", addr.port()),
        Some(local_bank.clone()),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("local I/O failure"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(
        std::env::temp_dir()
            .join("silverwave-import")
            .join(&local_bank),
    );

    // Fetched bank path pre-created as a regular file: creating the fetched
    // parent directory fails before any network traffic.
    let parent_bank = format!("parentfile{}-{nanos}", std::process::id());
    let fetched_parent = std::env::temp_dir()
        .join("silverwave-import")
        .join(&parent_bank);
    std::fs::create_dir_all(fetched_parent.parent().unwrap()).unwrap();
    std::fs::write(&fetched_parent, b"x").unwrap();
    let report = import(
        &global,
        format!("http://127.0.0.1:{}/kick.wav", closed.port()),
        Some(parent_bank.clone()),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to create sample import directory"),
        "{report:?}"
    );
    let _ = std::fs::remove_file(&fetched_parent);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sampler_import_convert_flac_recurses_into_subdirectories() {
    let root = unique_root("sampler-flac-sub");
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };
    let src_dir = root.join("src");
    std::fs::create_dir_all(src_dir.join("sub")).unwrap();
    std::fs::write(src_dir.join("top.wav"), minimal_wav_bytes()).unwrap();
    std::fs::write(src_dir.join("sub/kick.wav"), minimal_wav_bytes()).unwrap();

    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: src_dir.to_string_lossy().to_string(),
            bank_name: Some("convsub".to_string()),
            convert_flac: true,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(sample_dir.join("convsub/top.flac").is_file(), "{report:?}");
    assert!(
        sample_dir.join("convsub/sub/kick.flac").is_file(),
        "{report:?}"
    );
    assert!(!sample_dir.join("convsub/sub/kick.wav").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(windows)]
fn make_junction(link: &std::path::Path, target: &std::path::Path) {
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(windows)]
#[test]
fn sampler_import_convert_flac_skips_junction_preexisting_in_dest() {
    let root = unique_root("sampler-flac-junction");
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };
    // Pre-existing dest bank containing a junction: the wav collector must
    // skip the junction instead of walking into the outside tree.
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("other.wav"), b"other").unwrap();
    std::fs::create_dir_all(sample_dir.join("linkbank")).unwrap();
    // Nested joins on purpose: a forward slash inside the mklink argument
    // is parsed by `cmd` as a switch introducer.
    make_junction(&sample_dir.join("linkbank").join("linkdir"), &outside);

    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("top.wav"), minimal_wav_bytes()).unwrap();

    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: src_dir.to_string_lossy().to_string(),
            bank_name: Some("linkbank".to_string()),
            convert_flac: true,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(sample_dir.join("linkbank/top.flac").is_file(), "{report:?}");
    assert!(outside.join("other.wav").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

/// Large-enough mono WAV (8000 Hz, `samples` frames) so the convert pass
/// spends measurable time encoding after reading the source file.
/// Windows-only: its sole caller is the held-WAV import test below.
#[cfg(windows)]
fn large_wav_bytes(samples: usize) -> Vec<u8> {
    let sample_rate: u32 = 8000;
    let data_len = (samples * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..samples {
        let value: i16 = if i % 2 == 0 { 1000 } else { -1000 };
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[cfg(windows)]
#[test]
fn sampler_import_convert_flac_remove_failure_when_wav_held_without_delete_share() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let root = unique_root("sampler-flac-held");
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };
    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("kick.wav"), large_wav_bytes(800_000)).unwrap();
    let dest_wav = sample_dir.join("heldbank").join("kick.wav");

    // Hold the copied destination WAV open with FILE_SHARE_READ only (no
    // FILE_SHARE_DELETE): the converter can still read it, but the import's
    // post-conversion `remove_file` is denied while the handle is held.
    // The poller retries until the copy handle closes and lands during the
    // (comparatively long) encode pass.
    let stop = Arc::new(AtomicBool::new(false));
    let holder = {
        let stop = Arc::clone(&stop);
        let dest_wav = dest_wav.clone();
        std::thread::spawn(move || {
            let mut held = None;
            while !stop.load(Ordering::SeqCst) {
                if held.is_none() {
                    // FILE_SHARE_READ == 0x0000_0001
                    if let Ok(file) = std::fs::OpenOptions::new()
                        .read(true)
                        .share_mode(0x0000_0001)
                        .open(&dest_wav)
                    {
                        held = Some(file);
                    } else {
                        std::thread::sleep(Duration::from_micros(200));
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            drop(held);
        })
    };

    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: src_dir.to_string_lossy().to_string(),
            bank_name: Some("heldbank".to_string()),
            convert_flac: true,
        }),
    );
    stop.store(true, Ordering::SeqCst);
    holder.join().unwrap();

    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to remove converted wav"),
        "{report:?}"
    );
    assert!(
        sample_dir.join("heldbank/kick.flac").is_file(),
        "{report:?}"
    );
    // The WAV survived because its removal was denied.
    assert!(dest_wav.is_file(), "{report:?}");
    let _ = std::fs::remove_dir_all(&root);
}
