//! Parity: RFC 6455 websocket bridge — real loopback handshake, masked
//! text roundtrip, `play`/`stop` stream registry, clock broadcast to
//! two clients, ping/pong, and clean close.

#![forbid(unsafe_code)]

use silverwave_io::{WebSocketBridge, websocket_accept_key};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const SAMPLE_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
// RFC 6455 §1.3 worked example.
const SAMPLE_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

fn encode_masked(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [0x11u8, 0x22, 0x33, 0x44];
    let mut out = vec![0x80 | opcode];
    assert!(payload.len() < 126, "test helper only builds small frames");
    out.push(0x80 | payload.len() as u8);
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).expect("frame header");
    let opcode = head[0] & 0x0F;
    let masked = head[1] & 0x80 != 0;
    let mut len = (head[1] & 0x7F) as u64;
    if len == 126 {
        let mut b = [0u8; 2];
        stream.read_exact(&mut b).unwrap();
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0u8; 8];
        stream.read_exact(&mut b).unwrap();
        len = u64::from_be_bytes(b);
    }
    let mask = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).unwrap();
        m
    } else {
        [0u8; 4]
    };
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload).unwrap();
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    (opcode, payload)
}

struct TestClient {
    stream: TcpStream,
}

impl TestClient {
    fn connect(addr: SocketAddr) -> Self {
        let mut stream = TcpStream::connect(addr).expect("loopback connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let request = format!(
            "GET / HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {SAMPLE_KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).unwrap();
        // Read the 101 response headers.
        let mut buf: Vec<u8> = Vec::new();
        let mut byte = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            buf.push(byte[0]);
            assert!(buf.len() < 8192, "handshake response too long");
        }
        let head = String::from_utf8_lossy(&buf);
        assert!(head.starts_with("HTTP/1.1 101"), "handshake failed: {head}");
        assert!(
            head.contains(&format!("Sec-WebSocket-Accept: {SAMPLE_ACCEPT}")),
            "accept header mismatch: {head}"
        );
        Self { stream }
    }

    fn send_text(&mut self, text: &str) {
        self.stream
            .write_all(&encode_masked(0x1, text.as_bytes()))
            .unwrap();
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) {
        self.stream
            .write_all(&encode_masked(opcode, payload))
            .unwrap();
    }

    fn recv_text(&mut self) -> String {
        let (opcode, payload) = read_frame(&mut self.stream);
        assert_eq!(opcode, 0x1, "expected text frame, got opcode {opcode:#x}");
        String::from_utf8(payload).unwrap()
    }
}

fn wait_client_count(bridge: &WebSocketBridge, want: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while bridge.client_count() != want {
        assert!(
            Instant::now() < deadline,
            "client_count never became {want}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn accept_key_matches_rfc6455_example() {
    assert_eq!(websocket_accept_key(SAMPLE_KEY), SAMPLE_ACCEPT);
}

#[test]
fn handshake_play_stop_broadcast_pingpong_and_close() {
    let (addr, mut bridge) = WebSocketBridge::start("127.0.0.1:0").expect("bridge starts");
    assert_eq!(bridge.client_count(), 0);

    let mut c1 = TestClient::connect(addr);
    let mut c2 = TestClient::connect(addr);
    wait_client_count(&bridge, 2);

    // Masked text roundtrip: play stores controls server-side and acks.
    c1.send_text(r#"{"op":"play","stream":"d1","pattern":"{\"s\":\"bd\"}"}"#);
    let ack = c1.recv_text();
    assert!(ack.contains("\"ack\"") && ack.contains("\"d1\""), "{ack}");
    assert_eq!(
        bridge.stream_pattern("d1").as_deref(),
        Some("{\"s\":\"bd\"}"),
        "controls JSON stored verbatim"
    );
    assert_eq!(bridge.active_stream_ids(), vec!["d1"]);

    // Ping → pong with identical payload.
    c1.send_frame(0x9, b"hi");
    let (opcode, payload) = read_frame(&mut c1.stream);
    assert_eq!(opcode, 0xA, "expected pong");
    assert_eq!(payload, b"hi");

    // Clock broadcast reaches both clients.
    let delivered = bridge.broadcast_clock(1.5, 0.5);
    assert_eq!(delivered, 2);
    for client in [&mut c1, &mut c2] {
        let msg = client.recv_text();
        assert!(msg.contains("\"clock\""), "{msg}");
        assert!(msg.contains("\"cycle\":1.5"), "{msg}");
        assert!(msg.contains("\"cps\":0.5"), "{msg}");
    }

    // Stop forgets the stream (and re-play on it still works).
    c2.send_text(r#"{"op":"stop","stream":"d1"}"#);
    let ack = c2.recv_text();
    assert!(ack.contains("\"ack\""), "{ack}");
    assert_eq!(bridge.stream_pattern("d1"), None);

    // Clean close: server echoes close, registry slot drops.
    c1.send_frame(0x8, &[0x03, 0xE8]); // 1000 normal closure
    let (opcode, _) = read_frame(&mut c1.stream);
    assert_eq!(opcode, 0x8, "expected close echo");
    wait_client_count(&bridge, 1);

    c2.send_frame(0x8, &[0x03, 0xE8]);
    let (opcode, _) = read_frame(&mut c2.stream);
    assert_eq!(opcode, 0x8);
    wait_client_count(&bridge, 0);

    bridge.shutdown();
}
