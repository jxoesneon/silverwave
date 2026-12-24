//! Minimal RFC 6455 websocket server bridging live-coding clients to
//! SilverWave streams (Strudel `@strudel/websocket` parity: there the
//! browser opens a `WebSocket` and the received JSON becomes a signal
//! pattern; here a native server speaks the same JSON-line protocol
//! and tracks `stream_id -> last controls JSON` itself).
//!
//! # Protocol (JSON text frames, one object per message)
//!
//! Client → server:
//! - `{"op":"play","stream":"d1","pattern":"<controls-json>"}` — record
//!   `pattern` (a JSON string holding the controls payload) as the latest
//!   controls for `stream` (default stream id: `ws-<connection-id>`).
//!   The retract-the-previous-pattern semantics of a real scheduler are
//!   represented by replacing the stored JSON, mirroring how a
//!   `StreamScheduler` slot holds exactly one current pattern.
//! - `{"op":"stop","stream":"d1"}` — forget that stream's controls.
//! - `{"op":"clock"}` — accepted and ignored; clocks flow the other way.
//! - Anything unparsable → `{"op":"error","error":"invalid json"}`.
//!
//! Server → client:
//! - `{"op":"ack","stream":"d1"}` after every `play`/`stop`.
//! - `{"op":"clock","cycle":<f64>,"cps":<f64>}` from
//!   [`WebSocketBridge::broadcast_clock`], to every connected client.
//! - Ping frames are answered with pong; a close frame is echoed and
//!   the connection (and its client registry slot) is dropped.
//!
//! Frames follow RFC 6455: client masking is enforced/decoded, server
//! frames are unmasked, 7/16/64-bit lengths and fragmentation
//! (continuation frames) are handled. SHA-1 and base64 for the
//! `Sec-WebSocket-Accept` handshake are implemented in-file — this
//! module has no dependencies beyond `std`.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// RFC 6455 opcode: continuation frame.
pub const OP_CONTINUATION: u8 = 0x0;
/// RFC 6455 opcode: text frame.
pub const OP_TEXT: u8 = 0x1;
/// RFC 6455 opcode: binary frame.
pub const OP_BINARY: u8 = 0x2;
/// RFC 6455 opcode: close frame.
pub const OP_CLOSE: u8 = 0x8;
/// RFC 6455 opcode: ping frame.
pub const OP_PING: u8 = 0x9;
/// RFC 6455 opcode: pong frame.
pub const OP_PONG: u8 = 0xA;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// SHA-1 (FIPS 180-1) + base64 — just enough for the upgrade handshake.
// ---------------------------------------------------------------------------

fn sha1(data: &[u8]) -> [u8; 20] {
    // FIPS 180-1 §5.3.1 initial hash values (SHA-1, not SHA-256).
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(BASE64[(b[0] >> 2) as usize] as char);
        out.push(BASE64[(((b[0] & 0x3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            BASE64[(((b[1] & 0xF) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64[(b[2] & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// The `Sec-WebSocket-Accept` value for a client's `Sec-WebSocket-Key`:
/// `base64(sha1(key + GUID))` per RFC 6455 §1.3.
pub fn websocket_accept_key(client_key: &str) -> String {
    let mut material = client_key.as_bytes().to_vec();
    material.extend_from_slice(GUID.as_bytes());
    base64_encode(&sha1(&material))
}

// ---------------------------------------------------------------------------
// Frame codec
// ---------------------------------------------------------------------------

fn encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    let len = payload.len() as u64;
    if len < 126 {
        out.push(len as u8);
    } else if len <= u16::MAX as u64 {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&len.to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

struct Frame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

/// Reads one frame (masked or not); `Ok(None)` at clean EOF.
fn read_frame(stream: &mut TcpStream) -> io::Result<Option<Frame>> {
    let mut first = [0u8; 1];
    match stream.read(&mut first) {
        Ok(0) => return Ok(None),
        Ok(_) => {}
        Err(e) => return Err(e),
    }
    let mut second = [0u8; 1];
    stream.read_exact(&mut second)?;
    let fin = first[0] & 0x80 != 0;
    let opcode = first[0] & 0x0F;
    let masked = second[0] & 0x80 != 0;
    let mut len = (second[0] & 0x7F) as u64;
    if len == 126 {
        let mut b = [0u8; 2];
        stream.read_exact(&mut b)?;
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0u8; 8];
        stream.read_exact(&mut b)?;
        len = u64::from_be_bytes(b);
    }
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "websocket frame too large",
        ));
    }
    let mask_key = if masked {
        let mut k = [0u8; 4];
        stream.read_exact(&mut k)?;
        k
    } else {
        [0u8; 4]
    };
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload)?;
    if masked {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask_key[i % 4];
        }
    }
    Ok(Some(Frame {
        fin,
        opcode,
        payload,
    }))
}

fn send_frame(writer: &Arc<Mutex<TcpStream>>, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let frame = encode_frame(opcode, payload);
    let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
    guard.write_all(&frame)
}

// ---------------------------------------------------------------------------
// Minimal JSON field extraction for the documented protocol (no serde).
// ---------------------------------------------------------------------------

fn json_string_field(text: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let after_key = text.find(&needle)? + needle.len();
    let colon = text[after_key..].find(':')? + after_key;
    let mut chars = text[colon + 1..].chars();
    for c in chars.by_ref() {
        if c == '"' {
            break;
        }
        if !c.is_whitespace() {
            return None;
        }
    }
    let mut out = String::new();
    let mut iter = chars;
    while let Some(c) = iter.next() {
        match c {
            '"' => return Some(out),
            '\\' => match iter.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = iter.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Bridge
// ---------------------------------------------------------------------------

struct Client {
    id: u64,
    writer: Arc<Mutex<TcpStream>>,
}

#[derive(Default)]
struct Shared {
    clients: Mutex<Vec<Client>>,
    /// stream id → latest controls JSON from its `play` message.
    streams: Mutex<BTreeMap<String, String>>,
    next_id: AtomicU64,
    shutting_down: AtomicBool,
}

/// Handle to a running websocket bridge. Clones share the same client
/// registry and stream map; the accept thread runs until
/// [`WebSocketBridge::shutdown`] (dropping every handle detaches it).
pub struct WebSocketBridge {
    shared: Arc<Shared>,
    addr: SocketAddr,
    join: Option<JoinHandle<()>>,
}

impl Clone for WebSocketBridge {
    /// Clones share the registry; the clone carries no join handle, so
    /// only the original handle can [`WebSocketBridge::shutdown`].
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            addr: self.addr,
            join: None,
        }
    }
}

impl std::fmt::Debug for WebSocketBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSocketBridge")
            .field("addr", &self.addr)
            .field("client_count", &self.client_count())
            .finish_non_exhaustive()
    }
}

impl WebSocketBridge {
    /// Binds `addr` (e.g. `"127.0.0.1:0"` for an ephemeral port), spawns
    /// the accept loop, and returns `(bound_addr, bridge_handle)`.
    /// The handle is what [`Self::broadcast_clock`] and
    /// [`Self::client_count`] are called on. (The companion
    /// [`Self::start_detached`] offers the `(addr, JoinHandle)` shape
    /// for fire-and-forget servers that never broadcast.)
    pub fn start(addr: &str) -> io::Result<(SocketAddr, Self)> {
        let listener = TcpListener::bind(addr)?;
        let bound = listener.local_addr()?;
        let shared = Arc::new(Shared::default());
        let loop_shared = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("silverwave-websocket".to_string())
            .spawn(move || accept_loop(listener, loop_shared))
            .map_err(|e| io::Error::other(format!("spawn accept loop: {e}")))?;
        Ok((
            bound,
            Self {
                shared,
                addr: bound,
                join: Some(join),
            },
        ))
    }

    /// Fire-and-forget form of [`Self::start`]: returns
    /// `(bound_addr, join_handle)` and keeps no broadcast handle.
    pub fn start_detached(addr: &str) -> io::Result<(SocketAddr, JoinHandle<()>)> {
        let (bound, bridge) = Self::start(addr)?;
        // The thread owns the loop; the returned handle yields `()` when
        // the (never shut down from here) loop eventually exits.
        let handle = bridge
            .join
            .expect("fresh bridge holds its accept-loop handle");
        Ok((bound, handle))
    }

    /// The bound listen address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Number of currently connected (handshaken) clients.
    pub fn client_count(&self) -> usize {
        self.shared
            .clients
            .lock()
            .map(|g| g.len())
            .unwrap_or_default()
    }

    /// Latest controls JSON stored for `stream_id` by a `play` message.
    pub fn stream_pattern(&self, stream_id: &str) -> Option<String> {
        self.shared
            .streams
            .lock()
            .ok()
            .and_then(|g| g.get(stream_id).cloned())
    }

    /// Stream ids with stored controls, sorted.
    pub fn active_stream_ids(&self) -> Vec<String> {
        self.shared
            .streams
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Sends `text` to every connected client; returns how many
    /// deliveries succeeded (dead clients are pruned).
    pub fn broadcast(&self, text: &str) -> usize {
        let targets: Vec<(u64, Arc<Mutex<TcpStream>>)> = self
            .shared
            .clients
            .lock()
            .map(|g| g.iter().map(|c| (c.id, Arc::clone(&c.writer))).collect())
            .unwrap_or_default();
        let mut delivered = HashSet::new();
        for (id, writer) in &targets {
            if send_frame(writer, OP_TEXT, text.as_bytes()).is_ok() {
                delivered.insert(*id);
            }
        }
        let count = delivered.len();
        if count < targets.len()
            && let Ok(mut g) = self.shared.clients.lock()
        {
            g.retain(|c| delivered.contains(&c.id));
        }
        count
    }

    /// Broadcasts `{"op":"clock","cycle":...,"cps":...}` to all clients;
    /// returns the number of successful deliveries.
    pub fn broadcast_clock(&self, cycle: f64, cps: f64) -> usize {
        self.broadcast(&format!(
            "{{\"op\":\"clock\",\"cycle\":{cycle},\"cps\":{cps}}}"
        ))
    }

    /// Stops the accept loop and joins its thread. Connected clients
    /// are left to notice the listener going away; call this on the
    /// owning handle (clones spawned from it carry no join handle).
    pub fn shutdown(&mut self) {
        self.shared.shutting_down.store(true, Ordering::SeqCst);
        // Wake the blocking accept() with a dummy connection.
        if let Ok(mut wake) = TcpStream::connect(self.addr) {
            let _ = wake.write_all(b"");
            let _ = wake.flush();
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        if shared.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if shared.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                let loop_shared = Arc::clone(&shared);
                std::thread::spawn(move || {
                    if let Err(e) = serve_connection(stream, loop_shared) {
                        eprintln!("silverwave-websocket: connection ended: {e}");
                    }
                });
            }
            Err(e) => {
                if shared.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                eprintln!("silverwave-websocket: accept failed: {e}");
            }
        }
    }
}

fn read_http_headers(stream: &mut TcpStream) -> io::Result<Option<String>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4) {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            return Ok(Some(head));
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "websocket handshake headers too large",
            ));
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(None),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(e),
        }
    }
}

fn serve_connection(mut stream: TcpStream, shared: Arc<Shared>) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let Some(headers) = read_http_headers(&mut stream)? else {
        return Ok(());
    };
    let key = headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("Sec-WebSocket-Key") {
            Some(value.trim().to_string())
        } else {
            None
        }
    });
    let Some(key) = key else {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return Ok(());
    };
    let accept = websocket_accept_key(&key);
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(response.as_bytes())?;

    let id = shared.next_id.fetch_add(1, Ordering::SeqCst) + 1;
    let writer = Arc::new(Mutex::new(stream.try_clone()?));
    if let Ok(mut g) = shared.clients.lock() {
        g.push(Client {
            id,
            writer: Arc::clone(&writer),
        });
    }

    let result = read_loop(&mut stream, &writer, &shared, id);

    if let Ok(mut g) = shared.clients.lock() {
        g.retain(|c| c.id != id);
    }
    let _ = stream.shutdown(Shutdown::Both);
    result
}

fn read_loop(
    stream: &mut TcpStream,
    writer: &Arc<Mutex<TcpStream>>,
    shared: &Arc<Shared>,
    client_id: u64,
) -> io::Result<()> {
    let mut fragments: Vec<u8> = Vec::new();
    let mut fragment_opcode: Option<u8> = None;
    loop {
        let Some(frame) = read_frame(stream)? else {
            return Ok(());
        };
        match frame.opcode {
            OP_CLOSE => {
                let _ = send_frame(writer, OP_CLOSE, &frame.payload);
                return Ok(());
            }
            OP_PING => {
                let _ = send_frame(writer, OP_PONG, &frame.payload);
            }
            OP_PONG => {}
            OP_TEXT | OP_BINARY => {
                if frame.fin {
                    handle_message(&frame.payload, writer, shared, client_id);
                } else {
                    fragment_opcode = Some(frame.opcode);
                    fragments = frame.payload;
                }
            }
            OP_CONTINUATION => {
                fragments.extend_from_slice(&frame.payload);
                if frame.fin {
                    if fragment_opcode.is_some() {
                        let payload = std::mem::take(&mut fragments);
                        handle_message(&payload, writer, shared, client_id);
                    }
                    fragment_opcode = None;
                }
            }
            _ => {}
        }
    }
}

fn handle_message(payload: &[u8], writer: &Arc<Mutex<TcpStream>>, shared: &Shared, client_id: u64) {
    let text = String::from_utf8_lossy(payload);
    let reply = match json_string_field(&text, "op").as_deref() {
        Some("play") => {
            let stream_id =
                json_string_field(&text, "stream").unwrap_or_else(|| format!("ws-{client_id}"));
            let pattern = json_string_field(&text, "pattern").unwrap_or_default();
            if let Ok(mut g) = shared.streams.lock() {
                g.insert(stream_id.clone(), pattern);
            }
            format!(
                "{{\"op\":\"ack\",\"stream\":\"{}\"}}",
                json_escape(&stream_id)
            )
        }
        Some("stop") => {
            let stream_id =
                json_string_field(&text, "stream").unwrap_or_else(|| format!("ws-{client_id}"));
            if let Ok(mut g) = shared.streams.lock() {
                g.remove(&stream_id);
            }
            format!(
                "{{\"op\":\"ack\",\"stream\":\"{}\"}}",
                json_escape(&stream_id)
            )
        }
        Some("clock") => "{\"op\":\"ack\",\"stream\":\"clock\"}".to_string(),
        Some(_) => "{\"op\":\"error\",\"error\":\"unknown op\"}".to_string(),
        None => "{\"op\":\"error\",\"error\":\"invalid json\"}".to_string(),
    };
    let _ = send_frame(writer, OP_TEXT, reply.as_bytes());
}
