//! `serve_http_sse` transport suite: raw-socket HTTP/1.1 requests against
//! the blocking server on an ephemeral port (ping, tools/list, JSON-RPC
//! errors, routing, bearer auth, CORS, and the SSE initial event).

#![forbid(unsafe_code)]

use silverwave_mcp::{ERR_EXTERNAL_IO, SilverWaveMcpServer};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe listener");
    listener.local_addr().expect("probe addr").port()
}

fn spawn_server(bearer: Option<&'static str>, origins: Vec<String>) -> SocketAddr {
    let addr: SocketAddr = SocketAddr::from(([127, 0, 0, 1], free_port()));
    let mut server = SilverWaveMcpServer::default();
    std::thread::spawn(move || {
        // The thread parks in `accept` for the life of the test process.
        let _ = server.serve_http_sse(addr, "/mcp", bearer, &origins);
    });
    for _ in 0..200 {
        if TcpStream::connect(addr).is_ok() {
            return addr;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("server did not come up on {addr}");
}

fn raw_request(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect to test server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    stream.write_all(request.as_bytes()).expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    response
}

fn status_line(response: &str) -> &str {
    response.lines().next().unwrap_or("")
}

fn post(addr: SocketAddr, path: &str, body: &str, extra_headers: &str) -> String {
    raw_request(
        addr,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
            body.len()
        ),
    )
}

const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

/// Tolerant exchange: reads until EOF or reset. Needed where the server
/// (correctly) replies and closes without consuming every request byte
/// (malformed request line, 405 before the body, chunked framing it does
/// not read), so the close may arrive as a TCP reset after the response.
fn exchange(addr: SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect to test server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    stream.write_all(request).expect("write request");
    let mut response = String::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => response.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(_) => break,
        }
    }
    response
}

/// Exchange that half-closes the write side after sending, so the server
/// sees EOF mid-headers or mid-body while its response can still arrive.
fn exchange_half_close(addr: SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect to test server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    stream.write_all(request).expect("write request");
    stream.shutdown(Shutdown::Write).expect("half-close");
    let mut response = String::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => response.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(_) => break,
        }
    }
    response
}

fn connect_stream(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(addr).expect("connect to test server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    stream
}

#[test]
fn post_ping_and_tools_list_return_200_json() {
    let addr = spawn_server(None, Vec::new());
    let ping = post(addr, "/mcp", PING, "");
    assert!(status_line(&ping).contains("200"), "{ping}");
    assert!(ping.contains("application/json"), "{ping}");
    assert!(ping.contains("\"result\":{}"), "{ping}");

    let list = post(
        addr,
        "/mcp",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "",
    );
    assert!(status_line(&list).contains("200"), "{list}");
    assert!(list.contains("evaluate_buffer"), "{list}");
}

#[test]
fn unknown_method_and_parse_error_return_error_bodies() {
    let addr = spawn_server(None, Vec::new());
    // Unknown methods come back (per the server's dispatch contract) as a
    // 200 carrying a JSON-RPC error object in the body.
    let unknown = post(
        addr,
        "/mcp",
        r#"{"jsonrpc":"2.0","id":9,"method":"nope"}"#,
        "",
    );
    assert!(unknown.contains("\"error\""), "{unknown}");
    assert!(unknown.contains("-32601"), "{unknown}");
    // Payloads the dispatcher itself rejects (parse errors) map to 400.
    let malformed = post(addr, "/mcp", "not json", "");
    assert!(status_line(&malformed).contains("400"), "{malformed}");
    assert!(malformed.contains("-32700"), "{malformed}");
    assert!(malformed.contains("\"id\":null"), "{malformed}");
}

#[test]
fn wrong_path_is_404_and_wrong_method_is_405() {
    let addr = spawn_server(None, Vec::new());
    let wrong_post = post(addr, "/wrong", PING, "");
    assert!(status_line(&wrong_post).contains("404"), "{wrong_post}");

    let wrong_get = raw_request(
        addr,
        "GET /wrong HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&wrong_get).contains("404"), "{wrong_get}");

    let put = raw_request(
        addr,
        "PUT /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&put).contains("405"), "{put}");
}

#[test]
fn bearer_token_required_and_accepted() {
    let addr = spawn_server(Some("s3cret"), Vec::new());
    let no_auth = post(addr, "/mcp", PING, "");
    assert!(status_line(&no_auth).contains("401"), "{no_auth}");
    let bad_auth = post(addr, "/mcp", PING, "Authorization: Bearer wrong\r\n");
    assert!(status_line(&bad_auth).contains("401"), "{bad_auth}");
    let good_auth = post(addr, "/mcp", PING, "Authorization: Bearer s3cret\r\n");
    assert!(status_line(&good_auth).contains("200"), "{good_auth}");
    assert!(good_auth.contains("\"result\":{}"), "{good_auth}");
}

#[test]
fn cors_preflight_and_origin_filtering() {
    let addr = spawn_server(None, vec!["https://example.com".to_string()]);
    let preflight = raw_request(
        addr,
        "OPTIONS /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://example.com\r\nAccess-Control-Request-Method: POST\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&preflight).contains("204"), "{preflight}");
    assert!(
        preflight.contains("Access-Control-Allow-Origin: https://example.com"),
        "{preflight}"
    );
    assert!(
        preflight.contains("Access-Control-Allow-Methods: GET, POST, OPTIONS"),
        "{preflight}"
    );
    assert!(
        preflight.contains("Access-Control-Allow-Headers: Content-Type, Authorization"),
        "{preflight}"
    );

    let allowed = post(addr, "/mcp", PING, "Origin: https://example.com\r\n");
    assert!(status_line(&allowed).contains("200"), "{allowed}");
    assert!(
        allowed.contains("Access-Control-Allow-Origin: https://example.com"),
        "{allowed}"
    );

    let disallowed = post(addr, "/mcp", PING, "Origin: https://evil.example\r\n");
    assert!(status_line(&disallowed).contains("200"), "{disallowed}");
    assert!(
        !disallowed.contains("Access-Control-Allow-Origin"),
        "{disallowed}"
    );
}

#[test]
fn get_sse_sends_initial_event_then_closes() {
    let addr = spawn_server(None, Vec::new());
    for path in ["/mcp", "/events"] {
        let resp = raw_request(
            addr,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(status_line(&resp).contains("200"), "{path}: {resp}");
        assert!(resp.contains("text/event-stream"), "{resp}");
        assert!(resp.contains("Cache-Control: no-cache"), "{resp}");
        assert!(resp.contains("data: "), "{resp}");
        assert!(
            resp.contains("notifications/resources/list_changed"),
            "{resp}"
        );
    }
}

#[test]
fn malformed_request_line_is_400_and_leading_blank_lines_are_tolerated() {
    let addr = spawn_server(None, Vec::new());
    // Fewer than two whitespace-separated tokens: 400 before headers are read.
    for request in [
        &b"GARBAGE\r\nHost: 127.0.0.1\r\n\r\n"[..],
        &b"ONLYONE\r\n\r\n"[..],
    ] {
        let resp = exchange(addr, request);
        assert!(status_line(&resp).contains("400"), "{resp}");
    }
    // Leading blank lines before the request line are skipped (HTTP practice).
    let resp = exchange(
        addr,
        b"\r\n\r\nGET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&resp).contains("200"), "{resp}");
    assert!(resp.contains("text/event-stream"), "{resp}");
    // The accept loop is unharmed by the malformed clients.
    let ping = post(addr, "/mcp", PING, "");
    assert!(status_line(&ping).contains("200"), "{ping}");
}

#[test]
fn missing_content_length_and_chunked_bodies_read_as_empty() {
    let addr = spawn_server(None, Vec::new());
    // No Content-Length at all: body length defaults to 0, so the
    // dispatcher sees an empty payload and returns a parse error (400).
    let no_length = exchange(
        addr,
        b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&no_length).contains("400"), "{no_length}");
    assert!(no_length.contains("-32700"), "{no_length}");
    assert!(no_length.contains("\"id\":null"), "{no_length}");

    // Transfer-Encoding: chunked is not decoded by this transport; there is
    // no Content-Length, so again an empty body reaches the dispatcher.
    let chunked = exchange(
        addr,
        b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
    );
    assert!(status_line(&chunked).contains("400"), "{chunked}");
    assert!(chunked.contains("-32700"), "{chunked}");

    // A non-numeric Content-Length also falls back to 0.
    let bogus_length = exchange(
        addr,
        b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: abc\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&bogus_length).contains("400"), "{bogus_length}");
    assert!(bogus_length.contains("-32700"), "{bogus_length}");
}

#[test]
fn empty_and_huge_post_bodies() {
    let addr = spawn_server(None, Vec::new());
    // Explicit empty body.
    let empty = post(addr, "/mcp", "", "");
    assert!(status_line(&empty).contains("400"), "{empty}");
    assert!(empty.contains("-32700"), "{empty}");

    // Huge malformed body: announced bytes are fully consumed, then the
    // dispatcher rejects the payload.
    let junk = "x".repeat(1_000_000);
    let huge_junk = post(addr, "/mcp", &junk, "");
    assert!(status_line(&huge_junk).contains("400"), "{huge_junk}");
    assert!(huge_junk.contains("-32700"), "{huge_junk}");

    // Huge valid body: a ping whose padding field is 512 KiB still reads
    // exactly to Content-Length and dispatches normally.
    let padded = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\",\"pad\":\"{}\"}}",
        "p".repeat(512 * 1024)
    );
    let huge_ping = post(addr, "/mcp", &padded, "");
    assert!(
        status_line(&huge_ping).contains("200"),
        "status for huge ping"
    );
    assert!(huge_ping.contains("\"result\":{}"), "huge ping dispatched");
}

#[test]
fn headers_terminated_by_eof_and_truncated_post_body() {
    let addr = spawn_server(None, Vec::new());
    // Header block ends at EOF (no blank line): the GET is still served,
    // and the SSE discard loop then sees EOF and ends the connection.
    let eof_headers = exchange_half_close(addr, b"GET /events HTTP/1.1\r\nHost: 127.0.0.1");
    assert!(status_line(&eof_headers).contains("200"), "{eof_headers}");
    assert!(
        eof_headers.contains("notifications/resources/list_changed"),
        "{eof_headers}"
    );

    // Announced 100-byte body, only 5 bytes arrive before EOF: 400.
    let truncated = exchange_half_close(
        addr,
        b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort",
    );
    assert!(status_line(&truncated).contains("400"), "{truncated}");

    let ping = post(addr, "/mcp", PING, "");
    assert!(status_line(&ping).contains("200"), "{ping}");
}

#[test]
fn get_sse_without_connection_close_waits_for_quit_line() {
    let addr = spawn_server(None, Vec::new());
    let mut stream = connect_stream(addr);
    // No Connection header: the server must keep the stream open and
    // discard input instead of returning immediately.
    stream
        .write_all(b"GET /events HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\n\r\n")
        .expect("write SSE request");
    // The response head + initial event arrive, then the server half-closes
    // its write side (FIN) while continuing to read. read_to_end therefore
    // returns now, without the client having sent `quit` yet.
    let mut initial = String::new();
    stream
        .read_to_string(&mut initial)
        .expect("read initial SSE event");
    assert!(status_line(&initial).contains("200"), "{initial}");
    assert!(initial.contains("text/event-stream"), "{initial}");
    assert!(
        initial.contains("notifications/resources/list_changed"),
        "{initial}"
    );
    // A chunk without `quit` is simply discarded and the loop continues...
    stream
        .write_all(b"ignored keepalive\n")
        .expect("write ignored chunk");
    stream.flush().expect("flush ignored chunk");
    std::thread::sleep(Duration::from_millis(200));
    // ... and a chunk containing `quit` ends the discard loop.
    stream.write_all(b"quit\n").expect("write quit line");
    stream.flush().expect("flush quit line");
    drop(stream);
    // ... after which the single-threaded accept loop serves a new client.
    let ping = post(addr, "/mcp", PING, "");
    assert!(status_line(&ping).contains("200"), "{ping}");
    assert!(ping.contains("\"result\":{}"), "{ping}");
}

#[test]
fn get_sse_without_connection_close_ends_on_client_disconnect() {
    let addr = spawn_server(None, Vec::new());
    {
        let mut stream = connect_stream(addr);
        stream
            .write_all(b"GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("write SSE request");
        let mut initial = String::new();
        stream
            .read_to_string(&mut initial)
            .expect("read initial SSE event");
        assert!(status_line(&initial).contains("200"), "{initial}");
        // Dropping the client (EOF, no `quit`) must end the discard loop.
    }
    let ping = post(addr, "/mcp", PING, "");
    assert!(status_line(&ping).contains("200"), "{ping}");
    assert!(ping.contains("\"result\":{}"), "{ping}");
}

#[test]
fn query_strings_http10_and_case_sensitive_methods() {
    let addr = spawn_server(None, Vec::new());
    // Query strings are stripped before routing.
    let post_query = post(addr, "/mcp?session=abc&n=1", PING, "");
    assert!(status_line(&post_query).contains("200"), "{post_query}");
    let post_wrong_query = post(addr, "/wrong?session=abc", PING, "");
    assert!(
        status_line(&post_wrong_query).contains("404"),
        "{post_wrong_query}"
    );
    let get_query = raw_request(
        addr,
        "GET /events?foo=bar HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&get_query).contains("200"), "{get_query}");
    assert!(get_query.contains("text/event-stream"), "{get_query}");

    // The HTTP version token is not consulted: HTTP/1.0 works for both.
    let get10 = raw_request(
        addr,
        "GET /mcp HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&get10).contains("200"), "{get10}");
    let ping10 = raw_request(
        addr,
        &format!(
            "POST /mcp HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n{PING}",
            PING.len()
        ),
    );
    assert!(status_line(&ping10).contains("200"), "{ping10}");
    assert!(ping10.contains("\"result\":{}"), "{ping10}");

    // Methods are case-sensitive: lowercase/mixed spellings are not
    // GET/POST/OPTIONS, so they fall into the 405 arm (body unread).
    for request in [
        &b"get /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"[..],
        &b"Get /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"[..],
        &b"post /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{}"[..],
        &b"options /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"[..],
    ] {
        let resp = exchange(addr, request);
        assert!(status_line(&resp).contains("405"), "{resp}");
    }
}

#[test]
fn head_put_delete_patch_and_trace_are_405() {
    let addr = spawn_server(None, Vec::new());
    for method in ["HEAD", "PUT", "DELETE", "PATCH", "TRACE"] {
        let resp = raw_request(
            addr,
            &format!(
                "{method} /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(status_line(&resp).contains("405"), "{method}: {resp}");
    }
    let ping = post(addr, "/mcp", PING, "");
    assert!(status_line(&ping).contains("200"), "{ping}");
}

#[test]
fn options_preflight_from_disallowed_origin_and_wildcard() {
    let addr = spawn_server(None, vec!["https://example.com".to_string()]);
    // Disallowed origin: preflight is still answered 204, but without any
    // Access-Control-Allow-Origin header.
    let disallowed = raw_request(
        addr,
        "OPTIONS /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nAccess-Control-Request-Method: POST\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&disallowed).contains("204"), "{disallowed}");
    assert!(
        !disallowed.contains("Access-Control-Allow-Origin"),
        "{disallowed}"
    );
    // No Origin header at all: likewise no CORS headers.
    let no_origin = raw_request(
        addr,
        "OPTIONS /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&no_origin).contains("204"), "{no_origin}");
    assert!(
        !no_origin.contains("Access-Control-Allow-Origin"),
        "{no_origin}"
    );

    // Wildcard allow-list admits any origin; per impl the request origin
    // itself (not `*`) is echoed in Access-Control-Allow-Origin.
    let wild = spawn_server(None, vec!["*".to_string()]);
    let wildcard = raw_request(
        wild,
        "OPTIONS /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://anything.example\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&wildcard).contains("204"), "{wildcard}");
    assert!(
        wildcard.contains("Access-Control-Allow-Origin: https://anything.example"),
        "{wildcard}"
    );
}

#[test]
fn bearer_scheme_variants_follow_implementation() {
    let addr = spawn_server(Some("s3cret"), Vec::new());
    // Accepted per impl: scheme is ASCII case-insensitive, and the token
    // comparison trims whatever follows the single separating space, so
    // extra spaces are tolerated. Header names are case-insensitive too.
    for header in [
        "Authorization: bearer s3cret\r\n",
        "Authorization: BEARER s3cret\r\n",
        "Authorization: Bearer  s3cret\r\n",
        "Authorization: Bearer   s3cret\r\n",
        "authorization: bearer s3cret\r\n",
    ] {
        let resp = post(addr, "/mcp", PING, header);
        assert!(status_line(&resp).contains("200"), "{header:?}: {resp}");
        assert!(resp.contains("\"result\":{}"), "{resp}");
    }
    // Rejected (401) per impl: the scheme must be exactly `Bearer` (case
    // aside) followed by one ASCII space. Tab separators, glued tokens,
    // other schemes, an empty value, a bare `Bearer`, and trailing junk
    // after the token all fail `http_bearer_authorized`.
    for header in [
        "Authorization: Bearer\ts3cret\r\n",
        "Authorization: Bearers3cret\r\n",
        "Authorization: Basic s3cret\r\n",
        "Authorization: Bearer\r\n",
        "Authorization:\r\n",
        "Authorization: Bearer s3cret extra\r\n",
        "Authorization: Bearer s3cretx\r\n",
    ] {
        let resp = exchange(
            addr,
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n{header}\r\n{PING}",
                PING.len()
            )
            .as_bytes(),
        );
        assert!(status_line(&resp).contains("401"), "{header:?}: {resp}");
    }
    // Leading spaces in the header value are trimmed by the header parser.
    let leading = post(addr, "/mcp", PING, "Authorization:  Bearer s3cret\r\n");
    assert!(status_line(&leading).contains("200"), "{leading}");
}

#[test]
fn server_loop_continues_after_each_error_class() {
    let addr = spawn_server(None, Vec::new());
    // Malformed request line, then a good request on a new connection.
    let bad_line = exchange(addr, b"GARBAGE\r\n\r\n");
    assert!(status_line(&bad_line).contains("400"), "{bad_line}");
    assert!(status_line(&post(addr, "/mcp", PING, "")).contains("200"));

    // Wrong method, then a good request.
    let wrong_method = exchange(
        addr,
        b"DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&wrong_method).contains("405"), "{wrong_method}");
    assert!(status_line(&post(addr, "/mcp", PING, "")).contains("200"));

    // Truncated body, then a good request.
    let truncated = exchange_half_close(
        addr,
        b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 50\r\n\r\nshort",
    );
    assert!(status_line(&truncated).contains("400"), "{truncated}");
    assert!(status_line(&post(addr, "/mcp", PING, "")).contains("200"));

    // Wrong paths (POST and GET), then a good request.
    assert!(status_line(&post(addr, "/nope", PING, "")).contains("404"));
    let get_wrong = raw_request(
        addr,
        "GET /nope HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    assert!(status_line(&get_wrong).contains("404"), "{get_wrong}");
    let ping = post(addr, "/mcp", PING, "");
    assert!(status_line(&ping).contains("200"), "{ping}");
    assert!(ping.contains("\"result\":{}"), "{ping}");
}

#[test]
fn bind_conflict_returns_external_io_error() {
    // Hold a listener on the port, then serve on the same address: binding
    // must fail fast with ERR_EXTERNAL_IO rather than block in accept.
    let occupier = TcpListener::bind(("127.0.0.1", 0)).expect("bind occupier");
    let addr = occupier.local_addr().expect("occupier addr");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut server = SilverWaveMcpServer::default();
        let _ = tx.send(server.serve_http_sse(addr, "/mcp", None, &[]));
    });
    let result = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("serve on an occupied port must return promptly");
    let err = result.expect_err("bind conflict must be an error");
    assert_eq!(err.code, ERR_EXTERNAL_IO, "{err:?}");
    assert!(
        err.message.contains("failed to bind HTTP-SSE listener"),
        "{err:?}"
    );
    drop(occupier);
}
