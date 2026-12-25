//! Round tests for `sampler_net`: local HTTP server fetch (content-length,
//! chunked, 404, redirects) and WAV -> FLAC conversion decoded back with
//! an independent test-side FLAC parser (STREAMINFO, verbatim subframes,
//! CRC-8/CRC-16).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use silverwave_cli::sampler_net::{
    FetchError, convert_wav_to_flac, fetch_https_curl_with_program, fetch_to_path,
    read_chunked_body, read_fixed_body, read_line_capped, read_to_eof_body,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Serializes the two tests that depend on PATH contents (the missing-curl
/// test empties PATH; the fake-curl test compiles with gcc from PATH).
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn fresh_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root =
        std::env::temp_dir().join(format!("sw-sampler-net-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// Binds a loopback listener and serves `connections` requests on a thread.
/// `handler(path, port)` returns the full raw HTTP response bytes.
fn start_server<F>(connections: usize, handler: F) -> u16
where
    F: Fn(&str, u16) -> Vec<u8> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for _ in 0..connections {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let Ok(mut reader) = stream.try_clone().map(BufReader::new) else {
                return;
            };
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                return;
            }
            // Drain remaining request headers.
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.trim().is_empty() => break,
                    Ok(_) => {}
                }
            }
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .to_string();
            let response = handler(&path, port);
            let _ = stream.write_all(&response);
            let _ = stream.flush();
        }
    });
    port
}

fn ok_response(body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn redirect_response(location: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

fn routes(path: &str, port: u16) -> Vec<u8> {
    match path {
        "/hello" => ok_response(b"hello sampler\n"),
        "/chunked" => {
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n4\r\ndefg\r\n0\r\nX-Trailer: 1\r\n\r\n".to_vec()
        }
        "/notfound" => {
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found".to_vec()
        }
        "/redir1" => redirect_response("/redir2"),
        "/redir2" => redirect_response(&format!("http://127.0.0.1:{port}/final")),
        "/final" => ok_response(b"landed"),
        "/to-https" => redirect_response("https://127.0.0.1/final"),
        "/loop" => redirect_response("/loop"),
        _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
    }
}

#[test]
fn fetch_content_length_body() {
    let port = start_server(1, routes);
    let root = fresh_dir("cl");
    let dest = root.join("nested/dir/hello.txt");
    let url = format!("http://127.0.0.1:{port}/hello");
    let n = fetch_to_path(&url, &dest).unwrap();
    assert_eq!(n, b"hello sampler\n".len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello sampler\n");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_chunked_body() {
    let port = start_server(1, routes);
    let root = fresh_dir("chunked");
    let dest = root.join("body.bin");
    let url = format!("http://127.0.0.1:{port}/chunked");
    let n = fetch_to_path(&url, &dest).unwrap();
    assert_eq!(n, 7);
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcdefg");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_404_is_http_error() {
    let port = start_server(1, routes);
    let root = fresh_dir("404");
    let dest = root.join("missing.bin");
    let url = format!("http://127.0.0.1:{port}/notfound");
    let err = fetch_to_path(&url, &dest).unwrap_err();
    assert_eq!(err, FetchError::Http(404));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_follows_redirect_chain() {
    let port = start_server(3, routes);
    let root = fresh_dir("redir");
    let dest = root.join("final.txt");
    let url = format!("http://127.0.0.1:{port}/redir1");
    let n = fetch_to_path(&url, &dest).unwrap();
    assert_eq!(n, 6);
    assert_eq!(std::fs::read(&dest).unwrap(), b"landed");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_https_redirect_is_tls_unavailable() {
    let port = start_server(1, routes);
    let root = fresh_dir("tohttps");
    let dest = root.join("x.bin");
    let url = format!("http://127.0.0.1:{port}/to-https");
    match fetch_to_path(&url, &dest).unwrap_err() {
        FetchError::TlsUnavailable(_) => {}
        other => panic!("expected TlsUnavailable, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_redirect_loop_errors_after_limit() {
    let port = start_server(6, routes);
    let root = fresh_dir("loop");
    let dest = root.join("x.bin");
    let url = format!("http://127.0.0.1:{port}/loop");
    match fetch_to_path(&url, &dest).unwrap_err() {
        FetchError::Network(msg) => {
            assert!(msg.contains("too many redirects"), "{msg}")
        }
        other => panic!("expected Network too-many-redirects, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_unsupported_scheme_and_refused_connect() {
    let root = fresh_dir("scheme");
    let dest = root.join("x.bin");
    match fetch_to_path("ftp://127.0.0.1/file.wav", &dest).unwrap_err() {
        FetchError::Network(msg) => {
            assert!(msg.contains("unsupported scheme"), "{msg}");
            assert!(msg.contains("ftp"), "{msg}");
        }
        other => panic!("expected Network unsupported scheme, got {other:?}"),
    }
    // Bind then release a port so connecting is refused.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    match fetch_to_path(&format!("http://127.0.0.1:{port}/hello"), &dest).unwrap_err() {
        FetchError::Network(_) => {}
        other => panic!("expected Network connect failure, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// WAV synthesis + independent FLAC decode checks
// ---------------------------------------------------------------------------

fn write_wav(
    path: &std::path::Path,
    format_tag: u16,
    channels: u16,
    bits: u16,
    sample_rate: u32,
    data: &[u8],
) {
    let block_align = channels * bits / 8;
    let byte_rate = sample_rate * u32::from(block_align);
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&format_tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    std::fs::write(path, out).unwrap();
}

fn write_wav16(path: &std::path::Path, channels: u16, sample_rate: u32, samples: &[i16]) {
    let mut data = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        data.extend_from_slice(&s.to_le_bytes());
    }
    write_wav(path, 1, channels, 16, sample_rate, &data);
}

fn test_crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn test_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn decode_coded_number(bytes: &[u8]) -> (u64, usize) {
    let first = bytes[0];
    let (len, lead_mask): (usize, u8) = if first < 0x80 {
        (1, 0x7F)
    } else if first < 0xC0 {
        panic!("continuation byte used as lead: {first:#x}");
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
        assert_eq!(cont & 0xC0, 0x80, "continuation byte {cont:#x}");
        value = (value << 6) | u64::from(cont & 0x3F);
    }
    (value, len)
}

struct ParsedFlac {
    sample_rate: u32,
    channels: usize,
    bps: u32,
    total_samples: u64,
    min_block: u16,
    max_block: u16,
    per_channel: Vec<Vec<i32>>,
    frame_count: usize,
}

fn sign_extend_be(bytes: &[u8], bps: u32) -> i32 {
    match bps {
        16 => i32::from(i16::from_be_bytes([bytes[0], bytes[1]])),
        24 => {
            let v = (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]);
            ((v << 8) as i32) >> 8
        }
        32 => i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        other => panic!("unexpected bps {other}"),
    }
}

/// Independent decode-side FLAC parser: validates magic, STREAMINFO
/// fields, frame headers, CRC-8, verbatim subframes, and CRC-16.
fn parse_flac(bytes: &[u8]) -> ParsedFlac {
    assert_eq!(&bytes[0..4], b"fLaC", "missing fLaC magic");
    assert_eq!(
        &bytes[4..8],
        [0x80, 0x00, 0x00, 0x22],
        "unexpected first metadata block header"
    );
    let si = &bytes[8..42];
    let min_block = u16::from_be_bytes([si[0], si[1]]);
    let max_block = u16::from_be_bytes([si[2], si[3]]);
    let packed = u64::from_be_bytes(si[10..18].try_into().unwrap());
    let sample_rate = ((packed >> 44) & 0xF_FFFF) as u32;
    let channels = (((packed >> 41) & 0x7) + 1) as usize;
    let bps = (((packed >> 36) & 0x1F) + 1) as u32;
    let total_samples = packed & ((1u64 << 36) - 1);

    let bytes_per_sample = (bps / 8) as usize;
    let mut per_channel: Vec<Vec<i32>> = vec![Vec::new(); channels];
    let mut pos = 42usize;
    let mut frame_count = 0usize;
    while pos < bytes.len() {
        let frame_start = pos;
        assert_eq!(bytes[pos], 0xFF, "frame sync byte 0");
        assert_eq!(bytes[pos + 1], 0xF8, "frame sync byte 1 / strategy");
        let blocksize_code = bytes[pos + 2] >> 4;
        assert_eq!(
            bytes[pos + 2] & 0x0F,
            0,
            "sample-rate code must be STREAMINFO (0)"
        );
        let channel_code = (bytes[pos + 3] >> 4) as usize;
        let bps_code = (bytes[pos + 3] >> 1) & 0x7;
        assert_eq!(bytes[pos + 3] & 0x1, 0, "reserved bit must be 0");
        assert_eq!(
            channel_code + 1,
            channels,
            "frame channel code vs STREAMINFO"
        );
        let frame_bps = match bps_code {
            4 => 16,
            6 => 24,
            7 => 32,
            other => panic!("unexpected bps code {other}"),
        };
        assert_eq!(frame_bps, bps, "frame bps vs STREAMINFO bps");
        pos += 4;
        let (frame_index, coded_len) = decode_coded_number(&bytes[pos..]);
        assert_eq!(frame_index, frame_count as u64, "frame index");
        pos += coded_len;
        let block_size = match blocksize_code {
            6 => {
                let v = bytes[pos];
                pos += 1;
                usize::from(v) + 1
            }
            7 => {
                let v = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
                pos += 2;
                usize::from(v) + 1
            }
            other => panic!("unexpected blocksize code {other}"),
        };
        let header_crc = bytes[pos];
        assert_eq!(
            header_crc,
            test_crc8(&bytes[frame_start..pos]),
            "frame header CRC-8 mismatch"
        );
        pos += 1;
        for channel in per_channel.iter_mut().take(channels) {
            assert_eq!(bytes[pos], 0x02, "subframe must be VERBATIM (0x02)");
            pos += 1;
            for _ in 0..block_size {
                let sample = sign_extend_be(&bytes[pos..pos + bytes_per_sample], bps);
                channel.push(sample);
                pos += bytes_per_sample;
            }
        }
        let footer_crc = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
        assert_eq!(
            footer_crc,
            test_crc16(&bytes[frame_start..pos]),
            "frame footer CRC-16 mismatch"
        );
        pos += 2;
        frame_count += 1;
    }
    ParsedFlac {
        sample_rate,
        channels,
        bps,
        total_samples,
        min_block,
        max_block,
        per_channel,
        frame_count,
    }
}

fn converted(tag: &str, wav: &std::path::Path) -> (PathBuf, Vec<u8>) {
    let _ = tag;
    let flac = wav.with_extension("flac");
    convert_wav_to_flac(wav, &flac).unwrap();
    let bytes = std::fs::read(&flac).unwrap();
    (flac, bytes)
}

#[test]
fn wav16_stereo_roundtrip_sample_for_sample() {
    let root = fresh_dir("wav16");
    let wav = root.join("stereo.wav");
    let left: Vec<i16> = vec![0, 1000, -1000, 32767, -32768, 12345];
    let right: Vec<i16> = vec![-1, 2222, -2222, 30000, -30000, 0];
    let mut interleaved = Vec::new();
    for i in 0..left.len() {
        interleaved.push(left[i]);
        interleaved.push(right[i]);
    }
    write_wav16(&wav, 2, 44_100, &interleaved);
    let (flac, bytes) = converted("wav16", &wav);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.sample_rate, 44_100);
    assert_eq!(parsed.channels, 2);
    assert_eq!(parsed.bps, 16);
    assert_eq!(parsed.total_samples, 6);
    assert_eq!(parsed.min_block, 6);
    assert_eq!(parsed.max_block, 6);
    assert_eq!(parsed.frame_count, 1);
    assert_eq!(
        parsed.per_channel[0],
        left.iter().map(|&s| i32::from(s)).collect::<Vec<_>>()
    );
    assert_eq!(
        parsed.per_channel[1],
        right.iter().map(|&s| i32::from(s)).collect::<Vec<_>>()
    );
    let _ = std::fs::remove_file(&flac);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav16_multi_block_roundtrip() {
    let root = fresh_dir("wav16multi");
    let wav = root.join("long.wav");
    let frames = 5000usize;
    let mut interleaved: Vec<i16> = Vec::with_capacity(frames * 2);
    let mut expected: Vec<Vec<i32>> = vec![Vec::new(), Vec::new()];
    for i in 0..frames {
        for (ch, channel) in expected.iter_mut().enumerate().take(2) {
            let v = ((i * 37 + ch * 11) % 2000) as i32 - 1000;
            interleaved.push(v as i16);
            channel.push(v);
        }
    }
    write_wav16(&wav, 2, 48_000, &interleaved);
    let (_, bytes) = converted("multi", &wav);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.total_samples, frames as u64);
    assert_eq!(
        parsed.frame_count, 2,
        "5000 frames at max block 4096 -> 2 frames"
    );
    assert_eq!(parsed.max_block, 4096);
    assert_eq!(parsed.min_block, 5000 - 4096);
    assert_eq!(parsed.per_channel, expected);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav24_mono_and_float32_roundtrip() {
    let root = fresh_dir("wav2432");
    // PCM24 mono
    let values24: Vec<i32> = vec![0, 8_388_607, -8_388_608, 123_456, -1];
    let mut data24 = Vec::new();
    for v in &values24 {
        let u = (*v as u32).to_le_bytes();
        data24.extend_from_slice(&u[..3]);
    }
    let wav24 = root.join("mono24.wav");
    write_wav(&wav24, 1, 1, 24, 48_000, &data24);
    let (_, bytes) = converted("24", &wav24);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.bps, 24);
    assert_eq!(parsed.channels, 1);
    assert_eq!(parsed.per_channel[0], values24);

    // float32 stereo
    let floats: Vec<f32> = vec![0.0, 0.5, -0.5, 1.0, -1.0, 0.25];
    let mut dataf = Vec::new();
    for v in &floats {
        dataf.extend_from_slice(&v.to_le_bytes());
    }
    let wavf = root.join("stereo-f32.wav");
    write_wav(&wavf, 3, 2, 32, 44_100, &dataf);
    let (_, bytes) = converted("f32", &wavf);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.bps, 32);
    assert_eq!(parsed.channels, 2);
    // Interleaved: L = [0.0, -0.5, -1.0], R = [0.5, 1.0, 0.25]
    assert_eq!(parsed.per_channel[0], vec![0, -1_073_741_824, i32::MIN]);
    assert_eq!(
        parsed.per_channel[1],
        vec![1_073_741_824, i32::MAX, 536_870_912]
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav_conversion_error_cases() {
    let root = fresh_dir("waverr");
    // Truncated: chop bytes off a valid WAV so the data chunk overruns.
    let wav = root.join("trunc.wav");
    write_wav16(&wav, 1, 44_100, &[1, 2, 3, 4, 5, 6, 7, 8]);
    let mut bytes = std::fs::read(&wav).unwrap();
    bytes.truncate(bytes.len() - 5);
    std::fs::write(&wav, &bytes).unwrap();
    let err = convert_wav_to_flac(&wav, &root.join("trunc.flac")).unwrap_err();
    assert!(err.contains("truncated"), "{err}");

    // 24 channels exceeds FLAC verbatim support.
    let wav24ch = root.join("ch24.wav");
    write_wav16(&wav24ch, 24, 44_100, &[0i16; 24]);
    let err = convert_wav_to_flac(&wav24ch, &root.join("ch24.flac")).unwrap_err();
    assert!(err.contains("channel"), "{err}");

    // 8-bit PCM is not a supported depth.
    let wav8 = root.join("pcm8.wav");
    write_wav(&wav8, 1, 1, 8, 44_100, &[128, 128, 128, 128]);
    let err = convert_wav_to_flac(&wav8, &root.join("pcm8.flac")).unwrap_err();
    assert!(err.contains("bit depth"), "{err}");

    // Missing file.
    let err = convert_wav_to_flac(&root.join("nope.wav"), &root.join("nope.flac")).unwrap_err();
    assert!(err.contains("failed to read"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav_extensible_and_oddball_chunks() {
    // fmt-extensible (0xFFFE) with subformat PCM and an odd-size junk chunk before data.
    let root = fresh_dir("wavext");
    let wav = root.join("ext.wav");
    let samples: Vec<i16> = vec![10, -20, 30];
    let mut data = Vec::new();
    for s in &samples {
        data.extend_from_slice(&s.to_le_bytes());
    }
    let mut fmt_payload: Vec<u8> = Vec::new();
    fmt_payload.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt_payload.extend_from_slice(&1u16.to_le_bytes()); // channels
    fmt_payload.extend_from_slice(&44_100u32.to_le_bytes());
    fmt_payload.extend_from_slice(&(44_100u32 * 2).to_le_bytes()); // byte rate
    fmt_payload.extend_from_slice(&2u16.to_le_bytes()); // block align
    fmt_payload.extend_from_slice(&16u16.to_le_bytes()); // bits
    fmt_payload.extend_from_slice(&22u16.to_le_bytes()); // cbSize
    fmt_payload.extend_from_slice(&0u16.to_le_bytes()); // samples
    fmt_payload.extend_from_slice(&0u32.to_le_bytes()); // channel mask
    // SubFormat GUID: first u16 LE is the format tag (1 = PCM), rest zero-ish.
    fmt_payload.extend_from_slice(&1u16.to_le_bytes());
    fmt_payload.extend_from_slice(&[0u8; 14]);
    assert_eq!(fmt_payload.len(), 40);

    let mut out: Vec<u8> = Vec::new();
    let chunk_bytes = 4 + 4 + fmt_payload.len() + 4 + 3 + 1 + 4 + 4 + data.len();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(chunk_bytes as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&(fmt_payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&fmt_payload);
    out.extend_from_slice(b"JUNK");
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(b"abc");
    out.push(0); // pad byte for odd chunk size
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(&wav, &out).unwrap();

    let (_, bytes) = converted("ext", &wav);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.per_channel[0], vec![10, -20, 30]);
    let _ = std::fs::remove_dir_all(&root);
}

// Keep TcpStream referenced for handler-adjacent helpers on all cfgs.
#[allow(dead_code)]
fn _unused(_: &TcpStream) {}

// ---------------------------------------------------------------------------
// Crafted-response HTTP parser arms
// ---------------------------------------------------------------------------

fn raw_server(response: Vec<u8>, connections: usize) -> u16 {
    start_server(connections, move |_path, _port| response.clone())
}

#[test]
fn fetch_malformed_status_line() {
    let port = raw_server(b"GARBAGE\r\n\r\n".to_vec(), 1);
    let root = fresh_dir("badstatus");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("malformed HTTP status line")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_immediate_eof_status_line() {
    // Server accepts and closes without sending anything.
    let port = raw_server(Vec::new(), 1);
    let root = fresh_dir("immediateeof");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("unexpected EOF")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_headers_eof_without_terminator() {
    // Headers end by EOF (no blank line) and no body framing: empty file.
    let port = raw_server(b"HTTP/1.1 200 OK\r\nX-Test: 1\r\n".to_vec(), 1);
    let root = fresh_dir("headereof");
    let dest = root.join("empty.bin");
    let n = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &dest).unwrap();
    assert_eq!(n, 0);
    assert_eq!(std::fs::read(&dest).unwrap(), b"");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_header_without_colon_is_skipped() {
    let port = raw_server(
        b"HTTP/1.1 200 OK\r\nGarbageNoColon\r\nContent-Length: 2\r\n\r\nhi".to_vec(),
        1,
    );
    let root = fresh_dir("badheader");
    let dest = root.join("x.bin");
    let n = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &dest).unwrap();
    assert_eq!(n, 2);
    assert_eq!(std::fs::read(&dest).unwrap(), b"hi");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_bad_chunk_size_line() {
    let port = raw_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nZZZ\r\nabc\r\n".to_vec(),
        1,
    );
    let root = fresh_dir("badchunk");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("malformed chunk size")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_chunk_extensions_and_trailers() {
    let port = raw_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;foo=bar;baz\r\nabc\r\n0;done=yes\r\nX-Trailer: 1\r\n\r\n"
            .to_vec(),
        1,
    );
    let root = fresh_dir("chunkext");
    let dest = root.join("x.bin");
    let n = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &dest).unwrap();
    assert_eq!(n, 3);
    assert_eq!(std::fs::read(&dest).unwrap(), b"abc");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_truncated_chunk_data_eof() {
    let port = raw_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab".to_vec(),
        1,
    );
    let root = fresh_dir("truncchunk");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("truncated chunked body")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_chunk_missing_crlf_terminator() {
    // Chunk data complete but the CRLF after it never arrives (EOF).
    let port = raw_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab".to_vec(),
        1,
    );
    let root = fresh_dir("chunkterm");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("chunk terminator")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_content_length_larger_than_body() {
    let port = raw_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc".to_vec(),
        1,
    );
    let root = fresh_dir("shortbody");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("truncated response body")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_body_until_eof_without_framing() {
    let port = raw_server(
        b"HTTP/1.1 200 OK\r\nX-A: b\r\n\r\nstreamed-body".to_vec(),
        1,
    );
    let root = fresh_dir("eofbody");
    let dest = root.join("x.bin");
    let n = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &dest).unwrap();
    assert_eq!(n, b"streamed-body".len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), b"streamed-body");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_empty_location_redirect_errors() {
    let port = raw_server(
        b"HTTP/1.1 302 Found\r\nLocation: \r\nContent-Length: 0\r\n\r\n".to_vec(),
        1,
    );
    let root = fresh_dir("emptyloc");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("empty Location")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_scheme_relative_and_relative_redirects() {
    let port = start_server(4, |path, port| match path {
        "/scheme" => redirect_response(&format!("//127.0.0.1:{port}/sfinal")),
        "/sfinal" => ok_response(b"scheme-landed"),
        "/dir/page" => redirect_response("next"),
        "/dir/next" => ok_response(b"relative-landed"),
        _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
    });
    let root = fresh_dir("redirforms");
    let dest = root.join("s.bin");
    let n = fetch_to_path(&format!("http://127.0.0.1:{port}/scheme"), &dest).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"scheme-landed");
    assert_eq!(n, b"scheme-landed".len() as u64);
    let dest2 = root.join("r.bin");
    fetch_to_path(&format!("http://127.0.0.1:{port}/dir/page"), &dest2).unwrap();
    assert_eq!(std::fs::read(&dest2).unwrap(), b"relative-landed");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_dest_is_directory_and_parent_blocked() {
    // Destination path is an existing directory -> LocalIo on create.
    let port = raw_server(ok_response(b"data"), 1);
    let root = fresh_dir("destdir");
    let err = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root).unwrap_err();
    assert!(
        matches!(err, FetchError::LocalIo(_)),
        "expected LocalIo, got {err:?}"
    );
    // Parent chain is blocked by a regular file -> LocalIo on mkdir.
    let port = raw_server(ok_response(b"data"), 1);
    let blocker = root.join("blocker");
    std::fs::write(&blocker, b"file").unwrap();
    let dest = blocker.join("sub/file.bin");
    let err = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &dest).unwrap_err();
    assert!(
        matches!(err, FetchError::LocalIo(_)),
        "expected LocalIo, got {err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_userinfo_and_ipv6_urls() {
    let port = start_server(1, routes);
    let root = fresh_dir("userinfo");
    let dest = root.join("x.bin");
    let n = fetch_to_path(&format!("http://user:pass@127.0.0.1:{port}/hello"), &dest).unwrap();
    assert_eq!(n, b"hello sampler\n".len() as u64);
    let _ = std::fs::remove_dir_all(&root);
}

fn start_server_v6<F>(connections: usize, handler: F) -> u16
where
    F: Fn(&str, u16) -> Vec<u8> + Send + 'static,
{
    let listener = TcpListener::bind("[::1]:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for _ in 0..connections {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let Ok(mut reader) = stream.try_clone().map(BufReader::new) else {
                return;
            };
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                return;
            }
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.trim().is_empty() => break,
                    Ok(_) => {}
                }
            }
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .to_string();
            let response = handler(&path, port);
            let _ = stream.write_all(&response);
            let _ = stream.flush();
        }
    });
    port
}

#[test]
fn fetch_ipv6_loopback_url() {
    let port = start_server_v6(1, routes);
    let root = fresh_dir("ipv6");
    let dest = root.join("x.bin");
    let n = fetch_to_path(&format!("http://[::1]:{port}/hello"), &dest).unwrap();
    assert_eq!(n, b"hello sampler\n".len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello sampler\n");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_https_to_plain_server_is_tls_unavailable() {
    let port = raw_server(ok_response(b"plain"), 1);
    let root = fresh_dir("httpsplain");
    match fetch_to_path(
        &format!("https://127.0.0.1:{port}/hello"),
        &root.join("x.bin"),
    )
    .unwrap_err()
    {
        FetchError::TlsUnavailable(_) => {}
        other => panic!("expected TlsUnavailable, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_https_curl_missing_from_path() {
    let _guard = lock_env();
    // An empty PATH makes the curl spawn fail. The other https test in
    // this binary asserts only the TlsUnavailable variant, so a brief
    // empty-PATH window cannot flake it.
    let root = fresh_dir("nocurl");
    let empty_bin = root.join("empty-bin");
    std::fs::create_dir_all(&empty_bin).unwrap();
    let old_path = std::env::var_os("PATH");
    // SAFETY: restored below before returning; only curl spawns in this
    // binary are affected and they assert the same error variant.
    unsafe {
        std::env::set_var("PATH", &empty_bin);
    }
    let result = fetch_to_path("https://127.0.0.1:1/x", &root.join("x.bin"));
    // SAFETY: see above.
    unsafe {
        match old_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }
    match result.unwrap_err() {
        FetchError::TlsUnavailable(msg) => {
            assert!(msg.contains("curl"), "{msg}")
        }
        other => panic!("expected TlsUnavailable, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// WAV parser / encoder edge cases
// ---------------------------------------------------------------------------

fn wav_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn fmt_payload(tag: u16, channels: u16, sample_rate: u32, bits: u16) -> Vec<u8> {
    let block_align = channels * bits / 8;
    let mut p = Vec::new();
    p.extend_from_slice(&tag.to_le_bytes());
    p.extend_from_slice(&channels.to_le_bytes());
    p.extend_from_slice(&sample_rate.to_le_bytes());
    p.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
    p.extend_from_slice(&block_align.to_le_bytes());
    p.extend_from_slice(&bits.to_le_bytes());
    p
}

fn riff_bytes(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = chunks.concat();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(&body);
    out
}

fn pcm16_data(samples: &[i16]) -> Vec<u8> {
    let mut data = Vec::new();
    for s in samples {
        data.extend_from_slice(&s.to_le_bytes());
    }
    data
}

fn convert_bytes(root: &std::path::Path, name: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let wav = root.join(name);
    std::fs::write(&wav, bytes).unwrap();
    let flac = wav.with_extension("flac");
    convert_wav_to_flac(&wav, &flac)?;
    Ok(std::fs::read(&flac).unwrap())
}

#[test]
fn wav_header_magic_errors() {
    let root = fresh_dir("wavmagic");
    // Empty file.
    let err = convert_bytes(&root, "empty.wav", b"").unwrap_err();
    assert!(err.contains("12-byte"), "{err}");
    // Missing RIFF.
    let mut bad = b"NOPE".to_vec();
    bad.extend_from_slice(&[0u8; 8]);
    let err = convert_bytes(&root, "noriff.wav", &bad).unwrap_err();
    assert!(err.contains("missing RIFF"), "{err}");
    // RIFF present, WAVE missing.
    let mut bad = b"RIFF".to_vec();
    bad.extend_from_slice(&[0u8; 4]);
    bad.extend_from_slice(b"XXXX");
    let err = convert_bytes(&root, "nowave.wav", &bad).unwrap_err();
    assert!(err.contains("missing WAVE"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav_fmt_after_data_and_odd_junk_chunk() {
    let root = fresh_dir("wavorder");
    let bytes = riff_bytes(&[
        wav_chunk(b"JUNK", &[9, 9, 9]), // odd size -> pad byte
        wav_chunk(b"data", &pcm16_data(&[5, -6, 7])),
        wav_chunk(b"fmt ", &fmt_payload(1, 1, 44_100, 16)),
    ]);
    let flac = convert_bytes(&root, "order.wav", &bytes).unwrap();
    let parsed = parse_flac(&flac);
    assert_eq!(parsed.per_channel[0], vec![5, -6, 7]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav_extensible_float32_and_pcm32_and_nan() {
    let root = fresh_dir("wavwide");
    // WAVE_FORMAT_EXTENSIBLE with IEEE-float subformat.
    let mut ext = fmt_payload(0xFFFE, 1, 48_000, 32);
    ext.extend_from_slice(&22u16.to_le_bytes());
    ext.extend_from_slice(&32u16.to_le_bytes());
    ext.extend_from_slice(&0u32.to_le_bytes());
    ext.extend_from_slice(&3u16.to_le_bytes()); // SubFormat = float
    ext.extend_from_slice(&[0u8; 14]);
    let mut data = Vec::new();
    for v in [0.5f32, -0.25] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    let bytes = riff_bytes(&[wav_chunk(b"fmt ", &ext), wav_chunk(b"data", &data)]);
    let flac = convert_bytes(&root, "extf.wav", &bytes).unwrap();
    let parsed = parse_flac(&flac);
    assert_eq!(parsed.bps, 32);
    assert_eq!(parsed.per_channel[0], vec![1_073_741_824, -536_870_912]);

    // Plain PCM32 int.
    let mut data = Vec::new();
    for v in [0i32, i32::MAX, i32::MIN, -1] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    let wav32 = root.join("pcm32.wav");
    write_wav(&wav32, 1, 1, 32, 48_000, &data);
    let (_, bytes32) = converted("pcm32", &wav32);
    let parsed = parse_flac(&bytes32);
    assert_eq!(parsed.bps, 32);
    assert_eq!(parsed.per_channel[0], vec![0, i32::MAX, i32::MIN, -1]);

    // NaN float samples convert to 0.
    let mut data = Vec::new();
    for v in [f32::NAN, 0.5f32] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    let wavnan = root.join("nan.wav");
    write_wav(&wavnan, 3, 1, 32, 48_000, &data);
    let (_, bytesnan) = converted("nan", &wavnan);
    let parsed = parse_flac(&bytesnan);
    assert_eq!(parsed.per_channel[0], vec![0, 1_073_741_824]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav_unsupported_variants_error() {
    let root = fresh_dir("wavunsup");
    // Unsupported audio format tag (6 = mu-law).
    let bytes = riff_bytes(&[
        wav_chunk(b"fmt ", &fmt_payload(6, 1, 44_100, 16)),
        wav_chunk(b"data", &pcm16_data(&[1, 2])),
    ]);
    let err = convert_bytes(&root, "mulaw.wav", &bytes).unwrap_err();
    assert!(err.contains("audio format 6"), "{err}");
    // Sample rate 0.
    let bytes = riff_bytes(&[
        wav_chunk(b"fmt ", &fmt_payload(1, 1, 0, 16)),
        wav_chunk(b"data", &pcm16_data(&[1])),
    ]);
    let err = convert_bytes(&root, "rate0.wav", &bytes).unwrap_err();
    assert!(err.contains("sample rate 0"), "{err}");
    // Sample rate beyond the 20-bit STREAMINFO field.
    let bytes = riff_bytes(&[
        wav_chunk(b"fmt ", &fmt_payload(1, 1, 0x10_0000, 16)),
        wav_chunk(b"data", &pcm16_data(&[1])),
    ]);
    let err = convert_bytes(&root, "ratebig.wav", &bytes).unwrap_err();
    assert!(err.contains("20-bit"), "{err}");
    // fmt chunk shorter than 16 bytes.
    let bytes = riff_bytes(&[
        wav_chunk(b"fmt ", &[1, 0, 1, 0, 0, 0, 0, 0]),
        wav_chunk(b"data", &pcm16_data(&[1])),
    ]);
    let err = convert_bytes(&root, "shortfmt.wav", &bytes).unwrap_err();
    assert!(err.contains("fmt chunk"), "{err}");
    // EXTENSIBLE fmt too short for the SubFormat GUID.
    let mut ext = fmt_payload(0xFFFE, 1, 44_100, 16); // exactly 16 bytes
    assert_eq!(ext.len(), 16);
    ext.extend_from_slice(&[]);
    let bytes = riff_bytes(&[
        wav_chunk(b"fmt ", &ext),
        wav_chunk(b"data", &pcm16_data(&[1])),
    ]);
    let err = convert_bytes(&root, "shortext.wav", &bytes).unwrap_err();
    assert!(err.contains("EXTENSIBLE"), "{err}");
    // Data chunk not a whole number of frames (3 bytes of mono 16-bit).
    let bytes = riff_bytes(&[
        wav_chunk(b"fmt ", &fmt_payload(1, 1, 44_100, 16)),
        wav_chunk(b"data", &[1, 2, 3]),
    ]);
    let err = convert_bytes(&root, "unaligned.wav", &bytes).unwrap_err();
    assert!(err.contains("whole number"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav_blocksize_boundary_256_and_257_and_8ch() {
    let root = fresh_dir("wavblock");
    // Exactly 256 frames: 8-bit blocksize form (code 0110).
    let samples256: Vec<i16> = (0..256).map(|i| i as i16 - 128).collect();
    let wav = root.join("b256.wav");
    write_wav16(&wav, 1, 44_100, &samples256);
    let (_, bytes) = converted("b256", &wav);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.frame_count, 1);
    assert_eq!(parsed.max_block, 256);
    assert_eq!(parsed.per_channel[0].len(), 256);
    // 257 frames: 16-bit blocksize form (code 0111).
    let samples257: Vec<i16> = (0..257).map(|i| i as i16 - 128).collect();
    let wav = root.join("b257.wav");
    write_wav16(&wav, 1, 44_100, &samples257);
    let (_, bytes) = converted("b257", &wav);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.frame_count, 1);
    assert_eq!(parsed.max_block, 257);
    assert_eq!(parsed.per_channel[0].len(), 257);
    // Eight channels is the supported maximum.
    let interleaved: Vec<i16> = (0..16).collect();
    let wav = root.join("ch8.wav");
    write_wav16(&wav, 8, 44_100, &interleaved);
    let (_, bytes) = converted("ch8", &wav);
    let parsed = parse_flac(&bytes);
    assert_eq!(parsed.channels, 8);
    assert_eq!(parsed.per_channel.len(), 8);
    assert_eq!(parsed.per_channel[7], vec![7, 15]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wav_flac_dest_parent_blocked_by_file() {
    let root = fresh_dir("wavdestblock");
    let wav = root.join("ok.wav");
    write_wav16(&wav, 1, 44_100, &[1, 2, 3]);
    let blocker = root.join("blocker");
    std::fs::write(&blocker, b"file").unwrap();
    let err = convert_wav_to_flac(&wav, &blocker.join("sub/out.flac")).unwrap_err();
    assert!(err.contains("failed to create parent"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Remaining reachable arms: curl spawn failure / missing output, chunk
// trailer read failure, and bare-filename destinations (empty parent).
// ---------------------------------------------------------------------------

#[test]
fn fetch_https_curl_spawn_failure_is_tls_unavailable() {
    let root = fresh_dir("nocurlprog");
    let err = fetch_https_curl_with_program(
        "sw-curl-definitely-missing-prog-xyz",
        "https://127.0.0.1:1/x",
        &root.join("x.bin"),
    )
    .unwrap_err();
    assert!(
        matches!(&err, FetchError::TlsUnavailable(m) if m.contains("curl unavailable")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_https_curl_success_without_output_file_is_local_io() {
    let _guard = lock_env();
    // Fake curl (gcc, same pattern as the bundler suite's fake signtool)
    // exits 0 but creates no output file: stat of the dest must fail.
    let root = fresh_dir("fakecurl");
    let src = root.join("curl.c");
    let exe = root.join("curl.exe");
    std::fs::write(&src, "int main(void) { return 0; }\n").unwrap();
    let compiled = std::process::Command::new("gcc")
        .arg("-o")
        .arg(&exe)
        .arg(&src)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !compiled || !exe.is_file() {
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    let dest = root.join("x.bin");
    let err = fetch_https_curl_with_program(exe.to_str().unwrap(), "https://127.0.0.1:1/x", &dest)
        .unwrap_err();
    assert!(
        matches!(&err, FetchError::LocalIo(m) if m.contains("failed to stat downloaded file")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

struct TrailerFailReader {
    data: Vec<u8>,
    pos: usize,
    fail_after: usize,
}

impl Read for TrailerFailReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let end = self.fail_after.min(self.data.len());
        if self.pos >= end {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "reset while reading trailers",
            ));
        }
        let n = (end - self.pos).min(buf.len());
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl BufRead for TrailerFailReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        let end = self.fail_after.min(self.data.len());
        if self.pos >= end {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "reset while reading trailers",
            ));
        }
        Ok(&self.data[self.pos..end])
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
    }
}

#[test]
fn fetch_chunk_trailer_read_error_is_network_error() {
    let root = fresh_dir("trailerfail");
    let body: &[u8] = b"5\r\nhello\r\n0\r\n";
    let mut reader = TrailerFailReader {
        data: body.to_vec(),
        pos: 0,
        fail_after: body.len(),
    };
    let out_path = root.join("chunked-out.bin");
    let mut file = std::fs::File::create(&out_path).unwrap();
    let err = read_chunked_body(&mut reader, &mut file).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read chunk trailers")),
        "{err:?}"
    );
    drop(file);
    assert_eq!(std::fs::read(&out_path).unwrap(), b"hello");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_http_bare_dest_filename() {
    // Bare filename dest: parent is empty, so no directory creation runs
    // and the file is written into the process working directory.
    let port = raw_server(ok_response(b"bare"), 1);
    let dest = PathBuf::from(format!("sw-loop3-bare-{}.bin", std::process::id()));
    let _ = std::fs::remove_file(&dest);
    let n = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &dest).unwrap();
    assert_eq!(n, 4);
    assert_eq!(std::fs::read(&dest).unwrap(), b"bare");
    let _ = std::fs::remove_file(&dest);
}

#[test]
fn convert_wav_to_flac_bare_dest_filename() {
    let root = fresh_dir("bareflac");
    let wav = root.join("in.wav");
    write_wav16(&wav, 1, 44_100, &[1, -2, 3]);
    let bare = PathBuf::from(format!("sw-loop3-bare-{}.flac", std::process::id()));
    let _ = std::fs::remove_file(&bare);
    convert_wav_to_flac(&wav, &bare).unwrap();
    let bytes = std::fs::read(&bare).unwrap();
    assert_eq!(&bytes[0..4], b"fLaC");
    let _ = std::fs::remove_file(&bare);
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Body-reader arms driven directly with stub readers / read-only files:
// read errors and write errors for the fixed/eof/chunked body readers and
// the capped line reader.
// ---------------------------------------------------------------------------

struct FailReadReader;

impl Read for FailReadReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset by peer",
        ))
    }
}

impl BufRead for FailReadReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset by peer",
        ))
    }

    fn consume(&mut self, _amt: usize) {}
}

fn read_only_file(root: &std::path::Path, name: &str) -> std::fs::File {
    let path = root.join(name);
    std::fs::write(&path, b"x").unwrap();
    std::fs::OpenOptions::new().read(true).open(&path).unwrap()
}

#[test]
fn read_line_capped_failing_reader_is_network_error() {
    let mut reader = FailReadReader;
    let err = read_line_capped(&mut reader, "chunk size").unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read chunk size")),
        "{err:?}"
    );
}

#[test]
fn read_fixed_body_read_and_write_errors() {
    let root = fresh_dir("fixedbody");
    let mut fail = FailReadReader;
    let mut file = std::fs::File::create(root.join("out.bin")).unwrap();
    let err = read_fixed_body(&mut fail, &mut file, 4).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read body")),
        "{err:?}"
    );
    drop(file);

    let mut cursor = std::io::Cursor::new(b"hello".to_vec());
    let mut ro = read_only_file(&root, "ro.bin");
    let err = read_fixed_body(&mut cursor, &mut ro, 5).unwrap_err();
    assert!(
        matches!(&err, FetchError::LocalIo(m) if m.contains("failed to write body")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_to_eof_body_read_and_write_errors() {
    let root = fresh_dir("eofbody");
    let mut fail = FailReadReader;
    let mut file = std::fs::File::create(root.join("out.bin")).unwrap();
    let err = read_to_eof_body(&mut fail, &mut file).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read body")),
        "{err:?}"
    );
    drop(file);

    let mut cursor = std::io::Cursor::new(b"hello".to_vec());
    let mut ro = read_only_file(&root, "ro.bin");
    let err = read_to_eof_body(&mut cursor, &mut ro).unwrap_err();
    assert!(
        matches!(&err, FetchError::LocalIo(m) if m.contains("failed to write body")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_chunked_body_data_read_and_write_errors() {
    let root = fresh_dir("chunkerrs");
    let full: &[u8] = b"5\r\nhello\r\n0\r\n";
    // Data read fails mid-chunk.
    let mut reader = TrailerFailReader {
        data: full.to_vec(),
        pos: 0,
        fail_after: 5,
    };
    let mut file = std::fs::File::create(root.join("out.bin")).unwrap();
    let err = read_chunked_body(&mut reader, &mut file).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read chunk data")),
        "{err:?}"
    );
    drop(file);
    // Body write fails (read-only destination file).
    let mut reader = TrailerFailReader {
        data: full.to_vec(),
        pos: 0,
        fail_after: full.len(),
    };
    let mut ro = read_only_file(&root, "ro.bin");
    let err = read_chunked_body(&mut reader, &mut ro).unwrap_err();
    assert!(
        matches!(&err, FetchError::LocalIo(m) if m.contains("failed to write body")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn convert_wav_unsupported_bit_depth_and_dest_is_directory() {
    let root = fresh_dir("convbad");
    let wav = root.join("in.wav");
    write_wav(&wav, 1, 1, 8, 44_100, &[0u8; 8]);
    let err = convert_wav_to_flac(&wav, &root.join("out.flac")).unwrap_err();
    assert!(err.contains("unsupported WAV bit depth 8"), "{err}");

    let wav2 = root.join("ok.wav");
    write_wav16(&wav2, 1, 44_100, &[1, -2, 3]);
    let dest_dir = root.join("dest-dir");
    std::fs::create_dir_all(&dest_dir).unwrap();
    let err = convert_wav_to_flac(&wav2, &dest_dir).unwrap_err();
    assert!(err.contains("failed to write FLAC file"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_redirect_to_malformed_url_is_network_error() {
    let port = raw_server(redirect_response("http://:99999/x"), 1);
    let root = fresh_dir("badredirect");
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("malformed url")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_transfer_encoding_non_chunked_uses_content_length() {
    let mut response =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\nContent-Length: 5\r\n\r\n".to_vec();
    response.extend_from_slice(b"hello");
    let port = raw_server(response, 1);
    let root = fresh_dir("tegzip");
    let dest = root.join("x.bin");
    let n = fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &dest).unwrap();
    assert_eq!(n, 5);
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_chunked_body_size_line_read_error() {
    let root = fresh_dir("chunksizefail");
    let mut reader = FailReadReader;
    let mut file = std::fs::File::create(root.join("out.bin")).unwrap();
    let err = read_chunked_body(&mut reader, &mut file).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read chunk size")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_https_curl_parent_blocked_by_file_is_local_io() {
    let root = fresh_dir("curlparent");
    let blocker = root.join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let dest = blocker.join("x.bin");
    let err = fetch_https_curl_with_program("curl", "https://127.0.0.1:1/x", &dest).unwrap_err();
    assert!(
        matches!(&err, FetchError::LocalIo(m) if m.contains("failed to create parent directory")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn convert_wav_float_unsupported_bit_depth() {
    let root = fresh_dir("convfloat8");
    let wav = root.join("in.wav");
    write_wav(&wav, 3, 1, 8, 44_100, &[0u8; 8]);
    let err = convert_wav_to_flac(&wav, &root.join("out.flac")).unwrap_err();
    assert!(err.contains("unsupported WAV bit depth 8"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

fn rst_server(response: Vec<u8>) -> u16 {
    // Accepts one connection, writes the response, then closes without
    // reading the request: the unread request data makes the close a RST,
    // so the client's next read fails with a connection-reset error.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(&response);
            let _ = stream.flush();
            drop(stream);
        }
    });
    port
}

#[test]
fn fetch_headers_reset_is_network_error() {
    let root = fresh_dir("rstheaders");
    let port = rst_server(b"HTTP/1.1 200 OK\r\nX-A: 1\r\n".to_vec());
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    // Depending on platform TCP reset/buffering timing the RST can surface
    // at the status line, mid-headers, or the first body read — all are the
    // same network-failure surface.
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_eof_body_reset_is_network_error() {
    let root = fresh_dir("rsteofbody");
    let port = rst_server(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello".to_vec());
    let err =
        fetch_to_path(&format!("http://127.0.0.1:{port}/x"), &root.join("x.bin")).unwrap_err();
    assert!(
        matches!(&err, FetchError::Network(m) if m.contains("failed to read body")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
