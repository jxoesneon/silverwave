//! Coverage close-out suite for `silverwave-mcp` round-2 gaps in
//! `crates/silverwave-mcp/src/resources.rs` (DA missed = 4).
//!
//! Targeted lines:
//!
//! - `resources.rs:834` (round 3) — the `_ =>` arm of the
//!   `read_resource_json` match. The former early `MCP_RESOURCE_URIS`
//!   guard was removed and the arm now returns the same `-32602`
//!   error, so near-miss URIs (trailing slash, case change, extra
//!   segment, padding, empty) driven through both the direct API and
//!   the JSON-RPC `resources/read` dispatch exercise it, while every
//!   canonical URI still reads back through its explicit arm.
//! - `resources.rs:1448` (round 3) — `Err(_) => return` on the stream
//!   clone in the private `handle_http_connection`. The clone step is
//!   now injected (`handle_http_connection_with_clone`), and the
//!   in-file unit test forces its Err arm; this suite proves the
//!   surrounding contract through the public API: a client that
//!   connects and immediately disconnects is handled and the server
//!   answers the next request.
//!
//! The former round-2 gaps at lines 3668/3707 (inside the
//! `#[cfg(test)]` module of `resources.rs` itself) were closed by
//! refactoring `translate_viz_cmds_cover_every_variant` there: the
//! multi-line `matches!` assert and the panic arm both became
//! assert-plus-`if let` forms with no failure-only line.

#![forbid(unsafe_code)]

use silverwave_mcp::{ERR_INVALID_PARAMS, MCP_RESOURCE_URIS, SilverWaveMcpServer};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::Duration;

#[test]
fn near_miss_uris_return_32602_via_fallback_arm() {
    let srv = SilverWaveMcpServer::default();
    let near_misses = [
        "",
        "silverwave://session/buffer/",
        "silverwave://session/Buffer",
        "SILVERWAVE://session/buffer",
        "silverwave://session/buffer/extra",
        "silverwave://session/buffe",
        " silverwave://session/buffer",
        "silverwave://session/buffer ",
        "silverwave:/session/buffer",
        "silverwave://viz/pianoroll?x=1",
    ];
    for uri in near_misses {
        let err = srv.read_resource_json(uri).unwrap_err();
        assert_eq!(err.code, ERR_INVALID_PARAMS, "{uri:?}");
        assert!(
            err.message.contains("Unsupported resource URI"),
            "{uri:?}: {}",
            err.message
        );
    }

    // The JSON-RPC dispatch surfaces the same typed error.
    let mut srv = SilverWaveMcpServer::default();
    let resp = srv
        .handle_jsonrpc_payload(
            "cov-client",
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"resources/read\",\"params\":{\"uri\":\"silverwave://session/buffer/\"}}",
        )
        .unwrap();
    assert!(resp.contains("-32602"), "{resp}");
}

#[test]
fn every_canonical_uri_reads_back_through_the_match() {
    let srv = SilverWaveMcpServer::default();
    assert_eq!(MCP_RESOURCE_URIS.len(), 10);
    for uri in MCP_RESOURCE_URIS {
        let json = srv.read_resource_json(uri).unwrap();
        assert!(
            json.contains(&format!("\"uri\":\"{uri}\"")),
            "{uri}: {json}"
        );
        assert!(json.contains("\"revision\":"), "{uri}: {json}");
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe listener");
    listener.local_addr().expect("probe addr").port()
}

/// A client that connects and immediately disconnects exercises the
/// `handle_http_connection` entry path; the accept loop must survive
/// and answer the next well-formed request.
#[test]
fn http_client_disconnecting_immediately_does_not_kill_server() {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], free_port()));
    let mut server = SilverWaveMcpServer::default();
    let origins: Vec<String> = Vec::new();
    std::thread::spawn(move || {
        let _ = server.serve_http_sse(addr, "/mcp", None, &origins);
    });
    // Wait for the listener, using bare connects that disconnect at once.
    let mut up = false;
    for _ in 0..200 {
        if let Ok(s) = TcpStream::connect(addr) {
            up = true;
            drop(s);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(up, "server did not come up on {addr}");

    // One more connect-and-drop, then give the handler a beat to see EOF.
    let ghost = TcpStream::connect(addr).expect("connect ghost client");
    let _ = ghost.shutdown(Shutdown::Both);
    drop(ghost);
    std::thread::sleep(Duration::from_millis(50));

    // The next well-formed POST still gets a 200 JSON-RPC reply.
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let mut stream = TcpStream::connect(addr).expect("connect real client");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    assert!(
        response.lines().next().unwrap_or("").contains("200"),
        "server survived ghost connects: {response:?}"
    );
    assert!(response.contains("\"id\":1"), "{response:?}");
}
