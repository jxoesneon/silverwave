//! Coverage closeout for the daemon accept loop, the OSC receive loop,
//! and the WAV chunk-size overflow guard. The daemon/OSC loops take
//! injected accept/recv/clone closures so their `Interrupted`, fatal,
//! and `try_clone`-failure arms can be driven deterministically instead
//! of relying on real-socket failures that cannot be produced on demand.

use silverwave_cli::cli::{
    DaemonArgs, OscBridgeArgs, SilverWaveExitCode, run_daemon_accept_loop, run_osc_loop_with_recv,
    write_daemon_pid_file,
};
use silverwave_cli::sampler_net::parse_wav;
use silverwave_mcp::{McpCliArgs, SilverWaveMcpServer};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn unique_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "sw-cli-closeout-{tag}-{}-{}",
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

fn daemon_args(root: &Path, pid_file: PathBuf) -> DaemonArgs {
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

/// A connected loopback pair whose client has already sent `command`.
fn tcp_pair_with_command(command: &str) -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(addr).unwrap();
    client.write_all(command.as_bytes()).unwrap();
    client.flush().unwrap();
    let (server_stream, _peer) = listener.accept().unwrap();
    (client, server_stream)
}

fn io_err(kind: io::ErrorKind, message: &str) -> io::Error {
    io::Error::new(kind, message.to_string())
}

#[test]
fn daemon_accept_interrupted_retries_then_stop_removes_pid_file() {
    let root = unique_root("accept-interrupted");
    let pid_file = root.join("silverwave.pid");
    write_daemon_pid_file(&pid_file, 4242).unwrap();
    assert!(pid_file.exists());
    let endpoint: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (client, stop_stream) = tcp_pair_with_command("STOP\n");

    let mut accepts: VecDeque<io::Result<TcpStream>> = VecDeque::new();
    accepts.push_back(Err(io_err(io::ErrorKind::Interrupted, "probe interrupt")));
    accepts.push_back(Ok(stop_stream));
    let accept = move || {
        accepts.pop_front().unwrap_or_else(|| {
            Err(io_err(
                io::ErrorKind::ConnectionAborted,
                "accepts exhausted",
            ))
        })
    };

    let args = daemon_args(&root, pid_file.clone());
    let mut server = SilverWaveMcpServer::new(McpCliArgs::default());
    let report = run_daemon_accept_loop(endpoint, &mut server, 4242, &args, accept, |stream| {
        stream.try_clone()
    });

    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert_eq!(report.stdout_text, "{\"status\":\"stopped\",\"pid\":4242}");
    assert!(report.stderr_text.is_empty(), "{report:?}");
    assert!(!pid_file.exists(), "STOP must remove the pid file");
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reply = String::new();
    BufReader::new(&client).read_line(&mut reply).unwrap();
    assert!(reply.contains("\"status\":\"stopping\""), "{reply}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_accept_fatal_error_removes_pid_file_and_reports_service_unavailable() {
    let root = unique_root("accept-fatal");
    let pid_file = root.join("silverwave.pid");
    write_daemon_pid_file(&pid_file, 4243).unwrap();
    assert!(pid_file.exists());
    let endpoint: SocketAddr = "127.0.0.1:0".parse().unwrap();

    let mut accepts: VecDeque<io::Result<TcpStream>> = VecDeque::new();
    accepts.push_back(Err(io_err(
        io::ErrorKind::ConnectionReset,
        "probe accept boom",
    )));
    let accept = move || {
        accepts.pop_front().unwrap_or_else(|| {
            Err(io_err(
                io::ErrorKind::ConnectionAborted,
                "accepts exhausted",
            ))
        })
    };

    let args = daemon_args(&root, pid_file.clone());
    let mut server = SilverWaveMcpServer::new(McpCliArgs::default());
    let report = run_daemon_accept_loop(endpoint, &mut server, 4243, &args, accept, |_| {
        panic!("clone must not run after a fatal accept error")
    });

    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    assert!(
        report
            .stderr_text
            .contains("service unavailable: accept failed on 127.0.0.1:0: probe accept boom"),
        "{report:?}"
    );
    assert!(
        !pid_file.exists(),
        "fatal accept error must remove the pid file"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn daemon_try_clone_failure_skips_connection_then_stop() {
    let root = unique_root("clone-failure");
    let pid_file = root.join("silverwave.pid");
    write_daemon_pid_file(&pid_file, 4244).unwrap();
    let endpoint: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (_skipped_client, skipped_stream) = tcp_pair_with_command("STATUS\n");
    let (_stop_client, stop_stream) = tcp_pair_with_command("STOP\n");

    let mut accepts: VecDeque<io::Result<TcpStream>> = VecDeque::new();
    accepts.push_back(Ok(skipped_stream));
    accepts.push_back(Ok(stop_stream));
    let accept = move || {
        accepts.pop_front().unwrap_or_else(|| {
            Err(io_err(
                io::ErrorKind::ConnectionAborted,
                "accepts exhausted",
            ))
        })
    };

    let mut clone_calls = 0usize;
    let clone_stream = move |stream: &TcpStream| {
        clone_calls += 1;
        if clone_calls == 1 {
            Err(io_err(io::ErrorKind::ConnectionReset, "probe clone boom"))
        } else {
            stream.try_clone()
        }
    };

    let args = daemon_args(&root, pid_file.clone());
    let mut server = SilverWaveMcpServer::new(McpCliArgs::default());
    let report = run_daemon_accept_loop(endpoint, &mut server, 4244, &args, accept, clone_stream);

    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert_eq!(report.stdout_text, "{\"status\":\"stopped\",\"pid\":4244}");
    assert!(!pid_file.exists(), "STOP must remove the pid file");
    let _ = std::fs::remove_dir_all(&root);
}

enum RecvStep {
    Packet(Vec<u8>),
    Fail(io::ErrorKind, String),
}

fn osc_quit_packet() -> Vec<u8> {
    let mut packet = b"/silverwave/quit".to_vec();
    packet.push(0);
    while !packet.len().is_multiple_of(4) {
        packet.push(0);
    }
    packet
}

fn osc_args(
    listen: SocketAddr,
    targets: Vec<SocketAddr>,
    clock_broadcast_hz: u32,
) -> OscBridgeArgs {
    OscBridgeArgs {
        listen,
        targets,
        dialect: "superdirt".to_string(),
        latency_secs: 0.0,
        clock_broadcast_hz,
    }
}

fn scripted_recv(
    steps: Vec<RecvStep>,
    peer: SocketAddr,
) -> impl FnMut(&UdpSocket, &mut [u8]) -> io::Result<(usize, SocketAddr)> {
    let mut queue: VecDeque<RecvStep> = steps.into();
    move |_socket, buf| match queue.pop_front() {
        Some(RecvStep::Packet(packet)) => {
            buf[..packet.len()].copy_from_slice(&packet);
            Ok((packet.len(), peer))
        }
        Some(RecvStep::Fail(kind, message)) => Err(io_err(kind, &message)),
        None => Err(io_err(
            io::ErrorKind::ConnectionAborted,
            "recv steps exhausted",
        )),
    }
}

#[test]
fn osc_loop_interrupted_recv_retries_then_quit_succeeds() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap();
    let args = osc_args(listen, Vec::new(), 0);
    let recv = scripted_recv(
        vec![
            RecvStep::Fail(io::ErrorKind::Interrupted, "probe interrupt".to_string()),
            RecvStep::Packet(osc_quit_packet()),
        ],
        listen,
    );
    let mut writer: Vec<u8> = Vec::new();
    let report = run_osc_loop_with_recv(&args, &socket, &mut writer, recv);

    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(report.stdout_text.is_empty(), "{report:?}");
    assert!(report.stderr_text.is_empty(), "{report:?}");
    let out = String::from_utf8_lossy(&writer).to_string();
    assert!(out.contains("quitting"), "{out}");
}

#[test]
fn osc_loop_timed_out_recv_broadcasts_clock_then_quit_succeeds() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap();
    let target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target_addr = target.local_addr().unwrap();
    let args = osc_args(listen, vec![target_addr], 1_000);
    let recv = scripted_recv(
        vec![
            RecvStep::Fail(io::ErrorKind::WouldBlock, "probe timeout".to_string()),
            RecvStep::Packet(osc_quit_packet()),
        ],
        listen,
    );
    let mut writer: Vec<u8> = Vec::new();
    let report = run_osc_loop_with_recv(&args, &socket, &mut writer, recv);

    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    target
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buf = [0u8; 256];
    let (count, _peer) = target.recv_from(&mut buf).unwrap();
    let clock = String::from_utf8_lossy(&buf[..count]).to_string();
    assert!(clock.contains("/silverwave/clock"), "{clock}");
}

#[test]
fn osc_loop_fatal_recv_error_is_io_error() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = socket.local_addr().unwrap();
    let args = osc_args(listen, Vec::new(), 0);
    let recv = scripted_recv(
        vec![
            RecvStep::Fail(
                io::ErrorKind::ConnectionReset,
                "probe recv boom".to_string(),
            ),
            RecvStep::Packet(osc_quit_packet()),
        ],
        listen,
    );
    let mut writer: Vec<u8> = Vec::new();
    let report = run_osc_loop_with_recv(&args, &socket, &mut writer, recv);

    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("OSC receive failed: probe recv boom"),
        "{report:?}"
    );
}

fn wav_with_declared_chunk(id: &[u8; 4], declared_size: u32) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(id);
    out.extend_from_slice(&declared_size.to_le_bytes());
    out
}

#[test]
fn parse_wav_chunk_size_beyond_u32_address_space_is_overflow_error() {
    // First chunk starts at byte 20; 20 + u32::MAX exceeds the WAV u32
    // address space even though it fits in a 64-bit `usize`.
    let bytes = wav_with_declared_chunk(b"data", u32::MAX);
    let err = parse_wav(&bytes).unwrap_err();
    assert!(err.contains("declared size overflows file"), "{err}");
    assert!(err.contains("data"), "{err}");
    assert!(!err.contains("remain in file"), "{err}");
}

#[test]
fn parse_wav_chunk_ending_exactly_at_u32_max_falls_through_to_truncated() {
    // 20 + (u32::MAX - 20) == u32::MAX exactly: not an overflow, so the
    // remaining-bytes check reports the truncation instead.
    let bytes = wav_with_declared_chunk(b"data", u32::MAX - 20);
    let err = parse_wav(&bytes).unwrap_err();
    assert!(err.contains("remain in file"), "{err}");
    assert!(err.contains("4294967275"), "{err}");
    assert!(!err.contains("overflows file"), "{err}");
}
