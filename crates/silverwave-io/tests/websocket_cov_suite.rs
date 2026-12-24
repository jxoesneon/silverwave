//! Focused RFC 6455 coverage through the public websocket bridge API.
//! All peers are real loopback TCP clients; frames are deliberately built
//! byte-for-byte so masking, extended lengths, fragmentation, and failures
//! do not depend on a third-party websocket implementation.

#![forbid(unsafe_code)]

use silverwave_io::{
    OP_BINARY, OP_CLOSE, OP_CONTINUATION, OP_PING, OP_PONG, OP_TEXT, WebSocketBridge,
    websocket_accept_key,
};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const SAMPLE_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const SAMPLE_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
const MASK: [u8; 4] = [0x37, 0xFA, 0x21, 0x3D];

#[derive(Debug, Eq, PartialEq)]
struct ServerFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

fn client_frame(fin: bool, opcode: u8, payload: &[u8], masked: bool) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(if fin { 0x80 } else { 0 } | opcode);
    let mask_bit = if masked { 0x80 } else { 0 };
    match payload.len() {
        len @ 0..=125 => frame.push(mask_bit | len as u8),
        len @ 126..=65535 => {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    if masked {
        frame.extend_from_slice(&MASK);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ MASK[i % 4]),
        );
    } else {
        frame.extend_from_slice(payload);
    }
    frame
}

fn read_server_frame(stream: &mut TcpStream) -> ServerFrame {
    let mut header = [0u8; 2];
    stream.read_exact(&mut header).expect("server frame header");
    assert_eq!(header[1] & 0x80, 0, "server frames must be unmasked");
    let mut len = u64::from(header[1] & 0x7F);
    if len == 126 {
        let mut extended = [0u8; 2];
        stream.read_exact(&mut extended).expect("16-bit length");
        len = u64::from(u16::from_be_bytes(extended));
    } else if len == 127 {
        let mut extended = [0u8; 8];
        stream.read_exact(&mut extended).expect("64-bit length");
        len = u64::from_be_bytes(extended);
    }
    let mut payload = vec![0; len as usize];
    stream
        .read_exact(&mut payload)
        .expect("server frame payload");
    ServerFrame {
        fin: header[0] & 0x80 != 0,
        opcode: header[0] & 0x0F,
        payload,
    }
}

fn read_http_head(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    while !bytes.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("HTTP response header");
        bytes.push(byte[0]);
        assert!(bytes.len() < 32 * 1024, "HTTP response is too large");
    }
    String::from_utf8(bytes).expect("HTTP response is ASCII")
}

struct TestClient {
    stream: TcpStream,
}

impl TestClient {
    fn connect(addr: SocketAddr) -> Self {
        let mut stream = TcpStream::connect(addr).expect("loopback connection");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("write timeout");
        let request = format!(
            "GET /coverage HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {SAMPLE_KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .expect("handshake write");
        let response = read_http_head(&mut stream);
        assert!(response.starts_with("HTTP/1.1 101"), "{response}");
        assert!(
            response.contains(&format!("Sec-WebSocket-Accept: {SAMPLE_ACCEPT}")),
            "{response}"
        );
        Self { stream }
    }

    fn send(&mut self, fin: bool, opcode: u8, payload: &[u8], masked: bool) {
        self.stream
            .write_all(&client_frame(fin, opcode, payload, masked))
            .expect("client frame write");
    }

    fn send_text(&mut self, text: &str) {
        self.send(true, OP_TEXT, text.as_bytes(), true);
    }

    fn recv(&mut self) -> ServerFrame {
        read_server_frame(&mut self.stream)
    }

    fn recv_text(&mut self) -> String {
        let frame = self.recv();
        assert!(frame.fin);
        assert_eq!(frame.opcode, OP_TEXT);
        String::from_utf8(frame.payload).expect("text response is UTF-8")
    }

    fn close(mut self) {
        let reason = [0x03, 0xE8];
        self.send(true, OP_CLOSE, &reason, true);
        let frame = self.recv();
        assert_eq!(frame.opcode, OP_CLOSE);
        assert_eq!(frame.payload, reason);
    }
}

fn wait_client_count(bridge: &WebSocketBridge, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while bridge.client_count() != expected {
        assert!(
            Instant::now() < deadline,
            "client count did not become {expected}; actual={}",
            bridge.client_count()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn expect_error(client: &mut TestClient, message: &str) {
    let response = client.recv_text();
    assert_eq!(
        response,
        format!("{{\"op\":\"error\",\"error\":\"{message}\"}}")
    );
}

#[test]
fn public_handle_surface_accept_key_and_detached_start() {
    assert_eq!(websocket_accept_key(SAMPLE_KEY), SAMPLE_ACCEPT);

    // More than one SHA-1 block, while retaining the fixed 20-byte digest
    // (and therefore base64's two-byte final chunk).
    let long_key = "coverage-key-".repeat(16);
    let long_accept = websocket_accept_key(&long_key);
    assert_eq!(long_accept.len(), 28);
    assert_eq!(long_accept, websocket_accept_key(&long_key));
    assert_ne!(long_accept, SAMPLE_ACCEPT);

    let (addr, mut bridge) = WebSocketBridge::start("127.0.0.1:0").expect("bridge start");
    assert_eq!(bridge.addr(), addr);
    let clone = bridge.clone();
    assert_eq!(clone.addr(), addr);
    let debug = format!("{clone:?}");
    assert!(debug.contains("WebSocketBridge"), "{debug}");
    assert!(debug.contains("client_count: 0"), "{debug}");
    assert_eq!(clone.broadcast("no clients"), 0);
    bridge.shutdown();

    let (detached_addr, detached_join) =
        WebSocketBridge::start_detached("127.0.0.1:0").expect("detached bridge start");
    let mut client = TestClient::connect(detached_addr);
    client.send_text(r#"{"op":"clock"}"#);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"clock"}"#);
    client.close();
    // Detached mode intentionally has no owner that can call shutdown.
    drop(detached_join);
}

#[test]
fn frame_lengths_masking_control_frames_and_default_streams() {
    let (addr, mut bridge) = WebSocketBridge::start("127.0.0.1:0").expect("bridge start");
    let mut client = TestClient::connect(addr);
    wait_client_count(&bridge, 1);

    // Unmasked client frames are accepted as well as RFC-required masked ones.
    client.send(true, OP_TEXT, br#"{"op":"clock"}"#, false);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"clock"}"#);

    // Incoming 16-bit and 64-bit payload lengths, text and binary handlers.
    let mut text_16 = r#"{"op":"clock","padding":""#.to_string();
    text_16.push_str(&"a".repeat(300));
    text_16.push_str("\"}");
    assert!(text_16.len() > 125 && text_16.len() <= u16::MAX as usize);
    client.send(true, OP_TEXT, text_16.as_bytes(), true);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"clock"}"#);

    let mut binary_64 = r#"{"op":"clock","padding":""#.to_string();
    binary_64.push_str(&"b".repeat(65_536));
    binary_64.push_str("\"}");
    assert!(binary_64.len() > u16::MAX as usize);
    client.send(true, OP_BINARY, binary_64.as_bytes(), true);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"clock"}"#);

    for masked in [true, false] {
        client.send(true, OP_PING, b"ping-payload", masked);
        let pong = client.recv();
        assert_eq!(pong.opcode, OP_PONG);
        assert_eq!(pong.payload, b"ping-payload");
    }

    // Pong and unknown opcodes are ignored without dropping the connection.
    client.send(true, OP_PONG, b"unsolicited", true);
    client.send(true, 0x3, b"reserved", true);
    client.send_text(r#"{"op":"clock"}"#);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"clock"}"#);

    // This is the first client on this bridge, so its generated id is ws-1.
    client.send_text(r#"{"op":"play","pattern":"default-controls"}"#);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"ws-1"}"#);
    assert_eq!(
        bridge.stream_pattern("ws-1").as_deref(),
        Some("default-controls")
    );
    assert_eq!(bridge.active_stream_ids(), vec!["ws-1"]);
    client.send_text(r#"{"op":"stop"}"#);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"ws-1"}"#);
    assert_eq!(bridge.stream_pattern("ws-1"), None);

    client.send_text(r#"{"op":"dance"}"#);
    expect_error(&mut client, "unknown op");

    client.close();
    wait_client_count(&bridge, 0);
    bridge.shutdown();
}

#[test]
fn fragmentation_and_continuation_edges() {
    let (addr, mut bridge) = WebSocketBridge::start("127.0.0.1:0").expect("bridge start");
    let mut client = TestClient::connect(addr);
    wait_client_count(&bridge, 1);

    client.send(false, OP_TEXT, br#"{"op":"play","stream":"frag","#, true);
    client.send(false, OP_CONTINUATION, br#""pattern":"spl"#, false);
    client.send(true, OP_CONTINUATION, br#"it"}"#, true);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"frag"}"#);
    assert_eq!(bridge.stream_pattern("frag").as_deref(), Some("split"));

    // A final continuation without a fragmented start is discarded. A
    // non-final continuation remains pending across an interleaved pong.
    client.send(true, OP_CONTINUATION, b"orphan", true);
    client.send(false, OP_CONTINUATION, b"pending", true);
    client.send(true, OP_PONG, b"control", true);
    client.send(true, OP_CONTINUATION, b"-done", true);
    client.send_text(r#"{"op":"clock"}"#);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"clock"}"#);

    client.close();
    wait_client_count(&bridge, 0);
    bridge.shutdown();
}

#[test]
fn json_field_parser_escapes_failures_and_ack_escaping() {
    let (addr, mut bridge) = WebSocketBridge::start("127.0.0.1:0").expect("bridge start");
    let mut client = TestClient::connect(addr);
    wait_client_count(&bridge, 1);

    client.send_text(
        r#"{"op":"play","stream":"escapes","pattern":"quote:\" backslash:\\ solidus:\/ back:\b form:\f line:\n return:\r tab:\t unicode:\u0041 surrogate:\uD800 unknown:\q"}"#,
    );
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"escapes"}"#);
    assert_eq!(
        bridge.stream_pattern("escapes").as_deref(),
        Some(
            "quote:\" backslash:\\ solidus:/ back:\u{8} form:\u{c} line:\n return:\r tab:\t unicode:A surrogate:\u{FFFD} unknown:q"
        )
    );

    // Control characters in the stream id exercise every json_escape arm.
    client.send_text(r#"{"op":"play","stream":"q\"\\\n\r\t\u0001z","pattern":"x"}"#);
    assert_eq!(
        client.recv_text(),
        r#"{"op":"ack","stream":"q\"\\\n\r\t\u0001z"}"#
    );

    // A missing pattern is the empty controls string.
    client.send_text(r#"{"op":"play","stream":"empty"}"#);
    assert_eq!(client.recv_text(), r#"{"op":"ack","stream":"empty"}"#);
    assert_eq!(bridge.stream_pattern("empty").as_deref(), Some(""));

    for malformed in [
        "not json",
        r#"{"op" "play"}"#,
        r#"{"op":play}"#,
        r#"{"op": 7}"#,
        r#"{"op":"play"#,
        r#"{"op":"\u12xz"}"#,
        r#"{"op":"\"#,
    ] {
        client.send_text(malformed);
        expect_error(&mut client, "invalid json");
    }

    // An unterminated optional string also falls back to its default.
    client.send_text(r#"{"op":"play","stream":"unterminated"}"#);
    assert_eq!(
        client.recv_text(),
        r#"{"op":"ack","stream":"unterminated"}"#
    );
    client.send_text(r#"{"op":"stop","stream":"unterminated"}"#);
    assert_eq!(
        client.recv_text(),
        r#"{"op":"ack","stream":"unterminated"}"#
    );

    client.close();
    wait_client_count(&bridge, 0);
    bridge.shutdown();
}

#[test]
fn handshake_eof_oversized_headers_and_frames_and_truncation() {
    let (addr, mut bridge) = WebSocketBridge::start("127.0.0.1:0").expect("bridge start");

    // Clean EOF before any HTTP bytes: read_http_headers returns None.
    let raw = TcpStream::connect(addr).expect("raw connection");
    raw.shutdown(Shutdown::Both).expect("raw shutdown");
    drop(raw);

    // A syntactically complete upgrade without Sec-WebSocket-Key gets a 400.
    let mut missing_key = TcpStream::connect(addr).expect("raw connection");
    missing_key
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    missing_key
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\r\n")
        .unwrap();
    let response = read_http_head(&mut missing_key);
    assert!(
        response.starts_with("HTTP/1.1 400 Bad Request"),
        "{response}"
    );

    // Crossing MAX_HEADER_BYTES without a terminator is rejected by the
    // serve-connection task (and exercises its error-reporting path).
    let mut oversized_headers = TcpStream::connect(addr).expect("raw connection");
    oversized_headers
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    oversized_headers.write_all(&vec![b'X'; 20 * 1024]).unwrap();
    let mut ignored = [0u8; 1];
    let _ = oversized_headers.read(&mut ignored);

    // EOF immediately after the websocket handshake exits read_loop cleanly.
    let clean_eof = TestClient::connect(addr);
    wait_client_count(&bridge, 1);
    clean_eof.stream.shutdown(Shutdown::Both).unwrap();
    drop(clean_eof);
    wait_client_count(&bridge, 0);

    // A frame length above MAX_FRAME_BYTES is rejected before allocation.
    let mut oversized_frame = TestClient::connect(addr);
    wait_client_count(&bridge, 1);
    let mut header = vec![0x80 | OP_BINARY, 127];
    header.extend_from_slice(&((16 * 1024 * 1024 + 1) as u64).to_be_bytes());
    oversized_frame.stream.write_all(&header).unwrap();
    let _ = oversized_frame.stream.read(&mut ignored);
    wait_client_count(&bridge, 0);

    // Truncation after only the first frame byte propagates read_exact's
    // error through read_loop and removes the registered client.
    let mut truncated = TestClient::connect(addr);
    wait_client_count(&bridge, 1);
    truncated.stream.write_all(&[0x80 | OP_TEXT]).unwrap();
    truncated.stream.shutdown(Shutdown::Both).unwrap();
    wait_client_count(&bridge, 0);

    bridge.shutdown();
}

#[test]
fn broadcasts_all_output_lengths_and_prunes_dead_clients() {
    let (addr, mut bridge) = WebSocketBridge::start("127.0.0.1:0").expect("bridge start");
    let broadcaster = bridge.clone();
    let mut first = TestClient::connect(addr);
    let mut second = TestClient::connect(addr);
    wait_client_count(&bridge, 2);

    for payload in ["short".to_string(), "m".repeat(126), "L".repeat(65_536)] {
        assert_eq!(broadcaster.broadcast(&payload), 2);
        for client in [&mut first, &mut second] {
            assert_eq!(client.recv_text(), payload);
        }
    }
    assert_eq!(broadcaster.broadcast_clock(9.25, 0.75), 2);
    for client in [&mut first, &mut second] {
        assert_eq!(
            client.recv_text(),
            r#"{"op":"clock","cycle":9.25,"cps":0.75}"#
        );
    }

    // Race an aborted peer against broadcast's registry snapshot. Keeping a
    // healthy peer makes every iteration observable and also verifies that a
    // failed delivery does not prevent delivery to the remaining client.
    for _ in 0..32 {
        let dead = TestClient::connect(addr);
        wait_client_count(&bridge, 3);
        dead.stream.shutdown(Shutdown::Both).unwrap();
        drop(dead);
        assert!(broadcaster.broadcast("prune") >= 2);
        assert_eq!(first.recv_text(), "prune");
        assert_eq!(second.recv_text(), "prune");
        wait_client_count(&bridge, 2);
    }

    first.close();
    second.close();
    wait_client_count(&bridge, 0);
    assert_eq!(broadcaster.broadcast("empty"), 0);
    bridge.shutdown();
}
