//! Round-6 coverage for the websocket bridge: SHA-1 padding boundaries,
//! handshake framing variants, fragmentation corner cases, extended-length
//! control replies, truncated/oversized frames, parser quirks reachable
//! through protocol inputs, bind failures, and concurrent clients.
//!
//! Every peer is a real loopback `TcpStream` writing hand-built RFC 6455
//! bytes; ports are ephemeral (`127.0.0.1:0`).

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
const MASK: [u8; 4] = [0xA5, 0x5A, 0x0F, 0xF0];

#[derive(Debug)]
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
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ MASK[i % 4]));
    } else {
        frame.extend_from_slice(payload);
    }
    frame
}

fn read_server_frame(stream: &mut TcpStream) -> ServerFrame {
    let mut header = [0u8; 2];
    stream.read_exact(&mut header).expect("server frame header");
    assert_eq!(header[1] & 0x80, 0, "server frames are never masked");
    let mut len = u64::from(header[1] & 0x7F);
    if len == 126 {
        let mut b = [0u8; 2];
        stream.read_exact(&mut b).expect("16-bit length");
        len = u64::from(u16::from_be_bytes(b));
    } else if len == 127 {
        let mut b = [0u8; 8];
        stream.read_exact(&mut b).expect("64-bit length");
        len = u64::from_be_bytes(b);
    }
    let mut payload = vec![0; len as usize];
    stream.read_exact(&mut payload).expect("server payload");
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
        stream.read_exact(&mut byte).expect("HTTP response byte");
        bytes.push(byte[0]);
        assert!(bytes.len() < 32 * 1024, "HTTP response too large");
    }
    String::from_utf8(bytes).expect("HTTP response is ASCII")
}

fn timeouts(stream: &TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    stream.set_nodelay(true).expect("nodelay");
}

struct Client {
    stream: TcpStream,
}

impl Client {
    fn connect(addr: SocketAddr) -> Self {
        let request = format!(
            "GET / HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {SAMPLE_KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        Self::connect_with_chunks(addr, &[request.as_bytes()])
    }

    /// Handshake with the request delivered as separate TCP writes.
    fn connect_with_chunks(addr: SocketAddr, chunks: &[&[u8]]) -> Self {
        let mut stream = TcpStream::connect(addr).expect("loopback connect");
        timeouts(&stream);
        for chunk in chunks {
            stream.write_all(chunk).expect("handshake chunk");
            stream.flush().expect("flush");
            std::thread::sleep(Duration::from_millis(15));
        }
        let head = read_http_head(&mut stream);
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        assert!(
            head.contains(&format!("Sec-WebSocket-Accept: {SAMPLE_ACCEPT}")),
            "{head}"
        );
        assert!(head.contains("Upgrade: websocket"), "{head}");
        assert!(head.contains("Connection: Upgrade"), "{head}");
        Self { stream }
    }

    fn send(&mut self, fin: bool, opcode: u8, payload: &[u8], masked: bool) {
        self.stream
            .write_all(&client_frame(fin, opcode, payload, masked))
            .expect("frame write");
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
        String::from_utf8(frame.payload).expect("UTF-8 reply")
    }

    fn close_with(mut self, reason: &[u8]) {
        self.send(true, OP_CLOSE, reason, true);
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
            "client count never reached {expected}; actual={}",
            bridge.client_count()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn start() -> (SocketAddr, WebSocketBridge) {
    WebSocketBridge::start("127.0.0.1:0").expect("bridge start")
}

// ---------------------------------------------------------------------------

#[test]
fn accept_key_matches_reference_across_sha1_padding_boundaries() {
    // Expected values computed with Python's hashlib/base64. The key
    // lengths straddle the 55/56/63/64-byte SHA-1 padding boundaries
    // (material = key + 36-byte GUID).
    let vectors: [(usize, &str); 11] = [
        (0, "Kfh9QIsMVZcl6xEPYxPHzW8SZ8w="),
        (1, "cai0HFWL7DEHZkyHxdyv1Pn3R6M="),
        (19, "tWclcP21hrR+xgjYVswtQRW71GQ="),
        (20, "tSsjsIAvEVIQ+IC5K8+T/OkG8nU="),
        (21, "x/P7iTrBI4GkBH/O+UWFYOJUJrc="),
        (27, "qUNe7W8rvas6tQS5F4QBTf/JpvE="),
        (28, "x9bmfLYIxLMaaT5h0sFuRlAhhb8="),
        (29, "23YR1Db+zw7wlQpr5c9wffHlaIs="),
        (91, "Mxd/SwBPfhz1zQHW7M6srlOA0TM="),
        (92, "LY9EluoxzTck+ySKVLqXrQNaqCc="),
        (200, "HXr7Nbki1tHdEVpq+a7G7IV4VJU="),
    ];
    for (n, expected) in vectors {
        assert_eq!(websocket_accept_key(&"k".repeat(n)), expected, "len {n}");
    }
    assert_eq!(websocket_accept_key(SAMPLE_KEY), SAMPLE_ACCEPT);
}

#[test]
fn start_reports_bind_failures_and_shutdown_is_idempotent() {
    let (addr, mut bridge) = start();
    // The port is held by the first bridge.
    assert!(WebSocketBridge::start(&addr.to_string()).is_err());
    assert!(WebSocketBridge::start_detached(&addr.to_string()).is_err());
    // Unparseable address.
    assert!(WebSocketBridge::start("definitely not an address").is_err());

    bridge.shutdown();
    // A second shutdown has no join handle left and must not hang or panic.
    bridge.shutdown();

    // A clone never owns the join handle; shutting it down only flags the
    // (already stopped) loop.
    let (_, mut original) = start();
    let mut clone = original.clone();
    clone.shutdown();
    original.shutdown();
}

#[test]
fn handshake_variants_split_writes_lowercase_header_and_noise_lines() {
    let (addr, mut bridge) = start();

    // Header block arrives in pieces; the terminator straddles a chunk
    // boundary, and a malformed (colon-less) line precedes the key.
    let c1 = Client::connect_with_chunks(
        addr,
        &[
            b"GET /x HTTP/1.1\r\nHost: localhost\r\nthis line has no colon\r\n",
            b"sec-websocket-key:   dGhlIHNhbXBsZSBub25jZQ==   \r\nUpgrade: websocket\r",
            b"\n\r",
            b"\n",
        ],
    );
    // An all-uppercase header name is matched case-insensitively too.
    let c2 = Client::connect_with_chunks(
        addr,
        &[b"GET / HTTP/1.1\r\nSEC-WEBSOCKET-KEY: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"],
    );
    wait_client_count(&bridge, 2);
    c1.close_with(b"");
    c2.close_with(b"");
    wait_client_count(&bridge, 0);

    // EOF after a partial (unterminated) header block: no client registered.
    let mut partial = TcpStream::connect(addr).expect("connect");
    timeouts(&partial);
    partial
        .write_all(b"GET / HTTP/1.1\r\nHost: partial\r\n")
        .unwrap();
    partial.shutdown(Shutdown::Write).unwrap();
    let mut sink = Vec::new();
    let _ = partial.read_to_end(&mut sink);
    assert!(sink.is_empty(), "no HTTP reply expected for partial head");
    assert_eq!(bridge.client_count(), 0);

    // Terminated head with a colon-less line only and no key: 400.
    let mut bad = TcpStream::connect(addr).expect("connect");
    timeouts(&bad);
    bad.write_all(b"GET / HTTP/1.1\r\nnocolon\r\n\r\n").unwrap();
    let head = read_http_head(&mut bad);
    assert!(head.starts_with("HTTP/1.1 400 Bad Request"), "{head}");
    assert!(head.contains("Content-Length: 0"), "{head}");

    bridge.shutdown();
}

#[test]
fn fragmentation_binary_start_replacement_empty_and_interleaved_control() {
    let (addr, mut bridge) = start();
    let mut c = Client::connect(addr);
    wait_client_count(&bridge, 1);

    // Binary-opcode fragmented start; empty middle fragment; 3 pieces.
    c.send(false, OP_BINARY, br#"{"op":"play","stream":"#, true);
    c.send(false, OP_CONTINUATION, b"", true);
    c.send(false, OP_CONTINUATION, br#""bin-frag","pattern":"#, false);
    // A ping between fragments is answered immediately and does not
    // disturb the pending message.
    c.send(true, OP_PING, b"mid", true);
    let pong = c.recv();
    assert_eq!(pong.opcode, OP_PONG);
    assert_eq!(pong.payload, b"mid");
    c.send(true, OP_CONTINUATION, br#""joined"}"#, true);
    assert_eq!(c.recv_text(), r#"{"op":"ack","stream":"bin-frag"}"#);
    assert_eq!(bridge.stream_pattern("bin-frag").as_deref(), Some("joined"));

    // A new non-final data frame replaces any partially accumulated one.
    c.send(false, OP_TEXT, br#"{"op":"play","stream":"stale","#, true);
    c.send(false, OP_TEXT, br#"{"op":"play","stream":"fresh","#, true);
    c.send(true, OP_CONTINUATION, br#""pattern":"p"}"#, true);
    assert_eq!(c.recv_text(), r#"{"op":"ack","stream":"fresh"}"#);
    assert_eq!(bridge.stream_pattern("fresh").as_deref(), Some("p"));
    assert_eq!(bridge.stream_pattern("stale"), None);

    // Mixed length encodings across fragments: 16-bit then 64-bit.
    let filler_a = "a".repeat(300);
    let filler_b = "b".repeat(70_000);
    let first = format!(r#"{{"op":"play","stream":"big","pattern":"{filler_a}"#);
    let second = format!(r#"{filler_b}"}}"#);
    c.send(false, OP_TEXT, first.as_bytes(), true);
    c.send(true, OP_CONTINUATION, second.as_bytes(), false);
    assert_eq!(c.recv_text(), r#"{"op":"ack","stream":"big"}"#);
    assert_eq!(
        bridge.stream_pattern("big").map(|p| p.len()),
        Some(300 + 70_000)
    );

    // Final continuation with no start is dropped; the connection lives on.
    c.send(true, OP_CONTINUATION, b"orphan", true);
    c.send_text(r#"{"op":"clock"}"#);
    assert_eq!(c.recv_text(), r#"{"op":"ack","stream":"clock"}"#);

    c.close_with(&[]);
    wait_client_count(&bridge, 0);
    // Streams outlive the connection that created them.
    assert_eq!(bridge.stream_pattern("bin-frag").as_deref(), Some("joined"));
    bridge.shutdown();
}

#[test]
fn control_replies_use_every_length_encoding() {
    let (addr, mut bridge) = start();
    let mut c = Client::connect(addr);
    wait_client_count(&bridge, 1);

    for len in [0usize, 125, 126, 65_535, 65_536, 70_000] {
        let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        c.send(true, OP_PING, &payload, len % 2 == 0);
        let pong = c.recv();
        assert!(pong.fin);
        assert_eq!(pong.opcode, OP_PONG, "len {len}");
        assert_eq!(pong.payload, payload, "len {len}");
    }

    // Close echo of a 126-byte payload uses the 16-bit length form.
    let reason = vec![0x42u8; 126];
    c.close_with(&reason);
    wait_client_count(&bridge, 0);
    bridge.shutdown();
}

#[test]
fn protocol_ops_default_ids_replacement_unicode_and_parser_quirks() {
    let (addr, mut bridge) = start();
    let mut one = Client::connect(addr);
    wait_client_count(&bridge, 1);
    let mut two = Client::connect(addr);
    wait_client_count(&bridge, 2);

    // Connection ids are allocated in accept order: ws-1, ws-2.
    one.send_text(r#"{"op":"play","pattern":"one"}"#);
    assert_eq!(one.recv_text(), r#"{"op":"ack","stream":"ws-1"}"#);
    two.send_text(r#"{"op":"play","pattern":"two"}"#);
    assert_eq!(two.recv_text(), r#"{"op":"ack","stream":"ws-2"}"#);
    assert_eq!(bridge.active_stream_ids(), vec!["ws-1", "ws-2"]);

    // play replaces the stored controls for a stream.
    two.send_text(r#"{"op":"play","stream":"ws-1","pattern":"replaced"}"#);
    assert_eq!(two.recv_text(), r#"{"op":"ack","stream":"ws-1"}"#);
    assert_eq!(bridge.stream_pattern("ws-1").as_deref(), Some("replaced"));

    // stop of an unknown stream still acks; stop from another connection
    // removes someone else's stream (the registry is shared).
    two.send_text(r#"{"op":"stop","stream":"never-existed"}"#);
    assert_eq!(two.recv_text(), r#"{"op":"ack","stream":"never-existed"}"#);
    two.send_text(r#"{"op":"stop","stream":"ws-1"}"#);
    assert_eq!(two.recv_text(), r#"{"op":"ack","stream":"ws-1"}"#);
    assert_eq!(bridge.active_stream_ids(), vec!["ws-2"]);

    // Whitespace (including newline/tab) between colon and opening quote.
    one.send_text("{\"op\" :\n\t \"play\", \"stream\":  \"spaced\", \"pattern\" : \t\"v\"}");
    assert_eq!(one.recv_text(), r#"{"op":"ack","stream":"spaced"}"#);
    assert_eq!(bridge.stream_pattern("spaced").as_deref(), Some("v"));

    // Non-ASCII stream id and \u escapes (upper/lower hex, BMP, and a
    // surrogate pair that decodes to two replacement characters).
    one.send_text(
        r#"{"op":"play","stream":"caf\u00E9-\u00e9-ñ-😀","pattern":"\u0041\u00df\uD83D\uDE00"}"#,
    );
    assert_eq!(
        one.recv_text(),
        "{\"op\":\"ack\",\"stream\":\"café-é-ñ-😀\"}"
    );
    assert_eq!(
        bridge.stream_pattern("café-é-ñ-😀").as_deref(),
        Some("Aß\u{FFFD}\u{FFFD}")
    );

    // The key text appearing inside a value is found first; the parser
    // then resyncs on the next colon, so the "op" resolves to "x".
    one.send_text(r#"{"stream":"op","pattern":"x"}"#);
    assert_eq!(one.recv_text(), r#"{"op":"error","error":"unknown op"}"#);

    // Field name present but value is not a string.
    one.send_text(r#"{"op":"play","stream":42}"#);
    assert_eq!(one.recv_text(), r#"{"op":"ack","stream":"ws-1"}"#);

    // A truncated \u escape in an optional field leaves it unterminated
    // (default stream id, empty pattern); in the required "op" field it is
    // invalid json.
    one.send_text(r#"{"op":"play","pattern":"\u00"#);
    assert_eq!(one.recv_text(), r#"{"op":"ack","stream":"ws-1"}"#);
    one.send_text(r#"{"op":"\u00"#);
    assert_eq!(one.recv_text(), r#"{"op":"error","error":"invalid json"}"#);

    // Empty payload and whitespace-only payload are invalid json.
    one.send(true, OP_TEXT, b"", true);
    assert_eq!(one.recv_text(), r#"{"op":"error","error":"invalid json"}"#);
    one.send_text("   ");
    assert_eq!(one.recv_text(), r#"{"op":"error","error":"invalid json"}"#);

    // Invalid UTF-8 in a binary frame is lossy-decoded, not rejected.
    let mut raw = br#"{"op":"play","stream":""#.to_vec();
    raw.extend_from_slice(&[0xFF, 0xFE]);
    raw.extend_from_slice(br#"","pattern":"b"}"#);
    one.send(true, OP_BINARY, &raw, true);
    assert_eq!(
        one.recv_text(),
        "{\"op\":\"ack\",\"stream\":\"\u{FFFD}\u{FFFD}\"}"
    );

    // clock op and unknown op.
    one.send_text(r#"{"op":"clock","cycle":1}"#);
    assert_eq!(one.recv_text(), r#"{"op":"ack","stream":"clock"}"#);
    one.send_text(r#"{"op":""}"#);
    assert_eq!(one.recv_text(), r#"{"op":"error","error":"unknown op"}"#);

    one.close_with(b"bye");
    wait_client_count(&bridge, 1);
    // Broadcast now reaches only the remaining client.
    assert_eq!(bridge.broadcast_clock(-1.5, 2.0), 1);
    assert_eq!(two.recv_text(), r#"{"op":"clock","cycle":-1.5,"cps":2}"#);
    two.close_with(b"");
    wait_client_count(&bridge, 0);
    assert_eq!(bridge.broadcast("nobody"), 0);
    bridge.shutdown();
}

#[test]
fn truncated_and_oversized_frames_drop_only_the_offender() {
    let (addr, mut bridge) = start();
    let mut healthy = Client::connect(addr);
    wait_client_count(&bridge, 1);

    // Each case writes a partial frame then hangs up; read_exact errors
    // propagate out of read_loop and the registry slot is released.
    let partials: Vec<Vec<u8>> = vec![
        // FIN+text, no second byte.
        vec![0x80 | OP_TEXT],
        // 16-bit length announced, only one length byte present.
        vec![0x80 | OP_TEXT, 0x80 | 126, 0x01],
        // 64-bit length announced, only three length bytes present.
        vec![0x80 | OP_TEXT, 0x80 | 127, 0, 0, 0],
        // Masked, mask key truncated.
        vec![0x80 | OP_TEXT, 0x80 | 5, 1, 2],
        // Masked, mask complete, payload truncated.
        vec![0x80 | OP_TEXT, 0x80 | 5, 1, 2, 3, 4, 9, 9],
        // Unmasked, payload truncated.
        vec![0x80 | OP_TEXT, 5, b'a', b'b'],
    ];
    for partial in partials {
        let mut bad = Client::connect(addr);
        wait_client_count(&bridge, 2);
        bad.stream.write_all(&partial).unwrap();
        bad.stream.shutdown(Shutdown::Both).unwrap();
        drop(bad);
        wait_client_count(&bridge, 1);
    }

    // Absurd 64-bit lengths are refused before any allocation, with and
    // without the mask bit.
    for second in [127u8, 0x80 | 127] {
        let mut bad = Client::connect(addr);
        wait_client_count(&bridge, 2);
        let mut head = vec![0x80 | OP_TEXT, second];
        head.extend_from_slice(&u64::MAX.to_be_bytes());
        bad.stream.write_all(&head).unwrap();
        let mut sink = [0u8; 8];
        // The server closes the socket; EOF or reset both mean "dropped".
        let _ = bad.stream.read(&mut sink);
        wait_client_count(&bridge, 1);
    }

    // The healthy client is unaffected throughout.
    healthy.send_text(r#"{"op":"play","stream":"alive","pattern":"yes"}"#);
    assert_eq!(healthy.recv_text(), r#"{"op":"ack","stream":"alive"}"#);
    healthy.close_with(b"");
    wait_client_count(&bridge, 0);
    bridge.shutdown();
}

#[test]
fn concurrent_clients_share_one_registry() {
    let (addr, mut bridge) = start();
    std::thread::scope(|scope| {
        for i in 0..8u32 {
            scope.spawn(move || {
                let mut c = Client::connect(addr);
                let stream = format!("cc{i}");
                c.send_text(&format!(
                    r#"{{"op":"play","stream":"{stream}","pattern":"p{i}"}}"#
                ));
                assert_eq!(
                    c.recv_text(),
                    format!(r#"{{"op":"ack","stream":"{stream}"}}"#)
                );
                c.close_with(b"");
            });
        }
    });
    wait_client_count(&bridge, 0);
    let expected: Vec<String> = (0..8).map(|i| format!("cc{i}")).collect();
    assert_eq!(bridge.active_stream_ids(), expected);
    for i in 0..8 {
        assert_eq!(
            bridge.stream_pattern(&format!("cc{i}")).as_deref(),
            Some(format!("p{i}").as_str())
        );
    }
    bridge.shutdown();
}

#[test]
fn broadcast_clock_reaches_two_clients_and_dead_peer_is_pruned() {
    let (addr, mut bridge) = start();
    let mut a = Client::connect(addr);
    let mut b = Client::connect(addr);
    wait_client_count(&bridge, 2);

    assert_eq!(bridge.broadcast_clock(0.0, 0.5), 2);
    for c in [&mut a, &mut b] {
        assert_eq!(c.recv_text(), r#"{"op":"clock","cycle":0,"cps":0.5}"#);
    }

    // Peer b disappears; the registry converges to one client and the
    // survivor keeps receiving (delivery count is >= 1 while the dead
    // socket is still registered, exactly 1 afterwards).
    b.stream.shutdown(Shutdown::Both).unwrap();
    drop(b);
    wait_client_count(&bridge, 1);
    assert_eq!(bridge.broadcast("after"), 1);
    assert_eq!(a.recv_text(), "after");

    a.close_with(b"");
    wait_client_count(&bridge, 0);
    bridge.shutdown();
}

#[test]
fn reset_with_unread_pong_drops_only_that_client() {
    let (addr, mut bridge) = start();
    // Closing a socket with unread received data makes the kernel abort
    // the connection (RST on Linux loopback) instead of a clean FIN, so
    // the server's frame read fails with an error rather than EOF. The
    // assertions hold either way; the offender is dropped and the
    // bridge keeps serving everyone else.
    for _ in 0..4 {
        let mut c = Client::connect(addr);
        wait_client_count(&bridge, 1);
        c.send(true, OP_PING, b"bye", true);
        // Let the pong land in this socket's receive buffer, unread.
        std::thread::sleep(Duration::from_millis(50));
        drop(c);
        wait_client_count(&bridge, 0);
    }
    let mut healthy = Client::connect(addr);
    wait_client_count(&bridge, 1);
    healthy.send_text(r#"{"op":"clock"}"#);
    assert_eq!(healthy.recv_text(), r#"{"op":"ack","stream":"clock"}"#);
    healthy.close_with(b"");
    wait_client_count(&bridge, 0);
    bridge.shutdown();
}
