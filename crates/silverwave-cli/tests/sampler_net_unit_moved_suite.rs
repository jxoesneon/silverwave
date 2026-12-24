//! Former `sampler_net.rs` `#[cfg(test)]` unit tests, moved to an
//! integration suite. The helpers they exercise are exposed as
//! `#[doc(hidden)] pub` items in `silverwave_cli::sampler_net`.

use silverwave_cli::sampler_net::{
    FetchError, ParsedHttpUrl, curl_failure_detail, encode_flac_verbatim, fetch_to_path, flac_crc8,
    flac_crc16, flac_push_coded_number, parse_fmt_chunk, parse_http_url, parse_port,
    parse_status_line, parse_wav, resolve_redirect, tail_str,
};
use std::path::Path;

#[test]
fn display_each_fetch_error_variant() {
    assert_eq!(
        FetchError::Network("boom".to_string()).to_string(),
        "network error: boom"
    );
    assert_eq!(FetchError::Http(404).to_string(), "http error: status 404");
    assert_eq!(
        FetchError::LocalIo("disk".to_string()).to_string(),
        "local io error: disk"
    );
    assert_eq!(
        FetchError::TlsUnavailable("no tls".to_string()).to_string(),
        "tls unavailable: no tls"
    );
    // FetchError is a proper std error.
    let _: &dyn std::error::Error = &FetchError::Http(500);
}

#[test]
fn tail_str_short_exact_and_long() {
    assert_eq!(tail_str("", 5), "");
    assert_eq!(tail_str("abc", 5), "abc");
    assert_eq!(tail_str("abcde", 5), "abcde");
    assert_eq!(tail_str("abcdef", 3), "def");
    // Char-boundary safe with multi-byte chars.
    assert_eq!(tail_str("héllo", 2), "lo");
    assert_eq!(tail_str("héllo", 4), "éllo");
}

#[test]
fn curl_failure_detail_stderr_then_stdout() {
    assert_eq!(curl_failure_detail(b"oops\n", b"ignored"), "oops");
    assert_eq!(curl_failure_detail(b"  \n", b"out\n"), "out");
    assert_eq!(curl_failure_detail(b"", b""), "");
    let long = "x".repeat(600) + "END";
    let detail = curl_failure_detail(long.as_bytes(), b"");
    assert_eq!(detail.chars().count(), 500);
    assert!(detail.ends_with("END"), "{detail}");
}

#[test]
fn parse_http_url_variants() {
    let p = parse_http_url("http://127.0.0.1:8080/a?b=1").unwrap();
    assert_eq!(p.connect_host, "127.0.0.1");
    assert_eq!(p.port, 8080);
    assert_eq!(p.authority, "127.0.0.1:8080");
    assert_eq!(p.path, "/a?b=1");

    let p = parse_http_url("http://example.com/only").unwrap();
    assert_eq!(p.port, 80);
    assert_eq!(p.path, "/only");

    // No path at all defaults to "/".
    let p = parse_http_url("http://example.com").unwrap();
    assert_eq!(p.path, "/");

    // Userinfo is stripped from the authority.
    let p = parse_http_url("http://user:pass@example.com:9/x").unwrap();
    assert_eq!(p.authority, "example.com:9");
    assert_eq!(p.connect_host, "example.com");
    assert_eq!(p.port, 9);

    // IPv6 literals with and without a port.
    let p = parse_http_url("http://[::1]:8080/x").unwrap();
    assert_eq!(p.connect_host, "::1");
    assert_eq!(p.port, 8080);
    let p = parse_http_url("http://[::1]/x").unwrap();
    assert_eq!(p.port, 80);

    // Malformed authorities.
    for url in [
        "http:///x",           // empty authority
        "http://:80/x",        // empty host before port
        "http://[::1/x",       // unterminated IPv6
        "http://[::1]x/x",     // junk after ]
        "http://[::1]:bad/x",  // bad IPv6 port
        "http://host:bad/x",   // bad port
        "http://host:99999/x", // port out of range
    ] {
        let err = parse_http_url(url).unwrap_err();
        assert!(
            matches!(err, FetchError::Network(ref m) if m.contains("malformed url")),
            "{url}: {err:?}"
        );
    }
    assert_eq!(parse_port("443", "http://h/").unwrap(), 443);
    assert!(parse_port("nope", "http://h/").is_err());
}

#[test]
fn resolve_redirect_variants() {
    let base = parse_http_url("http://127.0.0.1:8080/dir/page?q=1").unwrap();
    assert!(matches!(
        resolve_redirect(&base, "  "),
        Err(FetchError::Network(_))
    ));
    assert!(matches!(
        resolve_redirect(&base, "https://127.0.0.1/x"),
        Err(FetchError::TlsUnavailable(_))
    ));
    assert_eq!(
        resolve_redirect(&base, "http://other/x").unwrap(),
        "http://other/x"
    );
    assert_eq!(
        resolve_redirect(&base, "//127.0.0.1:9090/y").unwrap(),
        "http://127.0.0.1:9090/y"
    );
    assert_eq!(
        resolve_redirect(&base, "/abs").unwrap(),
        "http://127.0.0.1:8080/abs"
    );
    // Relative to the directory of the current path (query dropped).
    assert_eq!(
        resolve_redirect(&base, "next").unwrap(),
        "http://127.0.0.1:8080/dir/next"
    );
    // Base path without any slash falls back to "/".
    let bare = ParsedHttpUrl {
        connect_host: "h".to_string(),
        port: 80,
        authority: "h".to_string(),
        path: "page".to_string(),
    };
    assert_eq!(resolve_redirect(&bare, "f").unwrap(), "http://h/f");
}

#[test]
fn parse_status_line_variants() {
    assert_eq!(parse_status_line("HTTP/1.1 200 OK\r\n").unwrap(), 200);
    assert_eq!(parse_status_line("HTTP/1.0 404\r\n").unwrap(), 404);
    for bad in ["GARBAGE\r\n", "HTTP/1.1 nope\r\n", "", "\r\n"] {
        assert!(
            matches!(parse_status_line(bad), Err(FetchError::Network(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn missing_scheme_is_unsupported() {
    let dest = Path::new("does-not-matter.bin");
    let err = fetch_to_path("127.0.0.1/file.wav", dest).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("missing scheme")),
        "{err:?}"
    );
}

fn decode_coded_number(bytes: &[u8]) -> (u64, usize) {
    let first = bytes[0];
    let (len, lead_mask): (usize, u8) = if first < 0x80 {
        (1, 0x7F)
    } else if first < 0xE0 {
        (2, 0x1F)
    } else if first < 0xF0 {
        (3, 0x0F)
    } else if first < 0xF8 {
        (4, 0x07)
    } else if first < 0xFC {
        (5, 0x03)
    } else {
        (6, 0x03)
    };
    let mut value = u64::from(first & lead_mask);
    for &cont in &bytes[1..len] {
        assert_eq!(cont & 0xC0, 0x80);
        value = (value << 6) | u64::from(cont & 0x3F);
    }
    (value, len)
}

#[test]
fn coded_number_all_boundaries() {
    // (value, expected encoded length) at every form boundary.
    let cases: &[(u64, usize)] = &[
        (0, 1),
        (0x7F, 1),
        (0x80, 2),
        (0x7FF, 2),
        (0x800, 3),
        (0xFFFF, 3),
        (0x1_0000, 4),
        (0x1F_FFFF, 4),
        (0x20_0000, 5),
        (0x3FF_FFFF, 5),
        (0x400_0000, 6),
        (0xFFFF_FFFF, 6),
    ];
    for &(value, len) in cases {
        let mut out = Vec::new();
        flac_push_coded_number(&mut out, value);
        assert_eq!(out.len(), len, "value {value:#x}");
        let (decoded, used) = decode_coded_number(&out);
        assert_eq!(decoded, value, "value {value:#x}");
        assert_eq!(used, len);
    }
}

#[test]
fn crc_check_values() {
    assert_eq!(flac_crc8(b""), 0);
    assert_eq!(flac_crc8(b"123456789"), 0xF4);
    assert_eq!(flac_crc16(b""), 0);
    assert_eq!(flac_crc16(b"123456789"), 0xFEE8);
}

#[test]
fn encode_flac_bps_error_and_empty_inputs() {
    let err = encode_flac_verbatim(&[vec![0, 1]], 44_100, 8).unwrap_err();
    assert!(err.contains("bits-per-sample"), "{err}");
    let err = encode_flac_verbatim(&[vec![0]], 44_100, 0).unwrap_err();
    assert!(err.contains("bits-per-sample"), "{err}");
    // A channel with zero frames: header-only stream. (Zero channels
    // is outside the encoder contract: convert_wav_to_flac enforces
    // 1..=8 channels before calling, and the STREAMINFO packing
    // subtracts one from the channel count.)
    let out = encode_flac_verbatim(&[Vec::new()], 44_100, 16).unwrap();
    assert_eq!(out.len(), 42);
    assert_eq!(&out[0..4], b"fLaC");
    for bps in [16, 24, 32] {
        let out = encode_flac_verbatim(&[vec![1, -2]], 48_000, bps).unwrap();
        assert!(out.len() > 42, "bps {bps}");
    }
}

#[test]
fn parse_fmt_chunk_direct() {
    // Too short for the fixed 16-byte prefix.
    let err = parse_fmt_chunk(&[0u8; 8]).unwrap_err();
    assert!(err.contains("truncated"), "{err}");
    // WAVE_FORMAT_EXTENSIBLE but too short to hold the SubFormat GUID.
    let mut short_ext = vec![0u8; 16];
    short_ext[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes());
    let err = parse_fmt_chunk(&short_ext).unwrap_err();
    assert!(err.contains("EXTENSIBLE"), "{err}");
    // Plain PCM16.
    let mut pcm = vec![0u8; 16];
    pcm[0..2].copy_from_slice(&1u16.to_le_bytes());
    pcm[2..4].copy_from_slice(&2u16.to_le_bytes());
    pcm[4..8].copy_from_slice(&44_100u32.to_le_bytes());
    pcm[14..16].copy_from_slice(&16u16.to_le_bytes());
    let fmt = parse_fmt_chunk(&pcm).unwrap();
    assert_eq!(fmt.audio_format, 1);
    assert_eq!(fmt.channels, 2);
    assert_eq!(fmt.sample_rate, 44_100);
    assert_eq!(fmt.bits_per_sample, 16);
    // Extensible carrying float32 (subformat tag 3 at offset 24).
    let mut ext = vec![0u8; 40];
    ext[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes());
    ext[2..4].copy_from_slice(&1u16.to_le_bytes());
    ext[4..8].copy_from_slice(&48_000u32.to_le_bytes());
    ext[14..16].copy_from_slice(&32u16.to_le_bytes());
    ext[24..26].copy_from_slice(&3u16.to_le_bytes());
    let fmt = parse_fmt_chunk(&ext).unwrap();
    assert_eq!(fmt.audio_format, 3);
    assert_eq!(fmt.bits_per_sample, 32);
}

#[test]
fn parse_wav_header_direct_errors() {
    assert!(parse_wav(b"").unwrap_err().contains("12-byte"));
    assert!(parse_wav(b"RIFF").unwrap_err().contains("12-byte"));
    let mut bad_riff = b"RIFXxxxxWAVE".to_vec();
    bad_riff.resize(12, 0);
    assert!(parse_wav(&bad_riff).unwrap_err().contains("RIFF"));
    let mut bad_wave = b"RIFFxxxxXXXX".to_vec();
    bad_wave.resize(12, 0);
    assert!(parse_wav(&bad_wave).unwrap_err().contains("WAVE"));
}

fn wav_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn wav_header(chunks: &[u8]) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&((chunks.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(chunks);
    out
}

#[test]
fn parse_wav_missing_fmt_or_data_chunk() {
    // Only a data chunk: fmt is missing.
    let only_data = wav_header(&wav_chunk(b"data", b"xx"));
    let err = parse_wav(&only_data).unwrap_err();
    assert!(err.contains("missing fmt chunk"), "{err}");
    // Only a fmt chunk: data is missing.
    let mut fmt_payload = vec![0u8; 16];
    fmt_payload[0..2].copy_from_slice(&1u16.to_le_bytes());
    fmt_payload[2..4].copy_from_slice(&1u16.to_le_bytes());
    fmt_payload[4..8].copy_from_slice(&44_100u32.to_le_bytes());
    fmt_payload[14..16].copy_from_slice(&16u16.to_le_bytes());
    let only_fmt = wav_header(&wav_chunk(b"fmt ", &fmt_payload));
    let err = parse_wav(&only_fmt).unwrap_err();
    assert!(err.contains("missing data chunk"), "{err}");
}
