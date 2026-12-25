//! Sampler network import (`fetch_to_path`) and WAV -> FLAC conversion
//! (`convert_wav_to_flac`) for the `sampler import` subcommand.
//!
//! `fetch_to_path` speaks plain HTTP/1.1 over `std::net::TcpStream`
//! (status line, `Content-Length` and `Transfer-Encoding: chunked`
//! bodies, up to 5 redirects). HTTPS is delegated to a `curl`
//! subprocess because this crate carries no TLS stack. Malformed
//! responses are reported as [`FetchError`] values, never panics.
//!
//! `convert_wav_to_flac` parses RIFF/WAVE (PCM 16/24/32-bit int and
//! float32, 1..=8 channels) and encodes a FLAC stream with verbatim
//! subframes, following the STREAMINFO packing and CRC-8/CRC-16
//! polynomials used by `silverwave-viz`'s deterministic exporter.

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Failure modes of [`fetch_to_path`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// DNS/connect failure, malformed HTTP response, or unsupported URL scheme.
    Network(String),
    /// Server answered with a non-2xx, non-redirect HTTP status code.
    Http(u16),
    /// Creating directories or writing the destination file failed.
    LocalIo(String),
    /// HTTPS cannot be served (no `curl`, `curl` failed, or an HTTPS redirect).
    TlsUnavailable(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Network(msg) => write!(f, "network error: {msg}"),
            FetchError::Http(code) => write!(f, "http error: status {code}"),
            FetchError::LocalIo(msg) => write!(f, "local io error: {msg}"),
            FetchError::TlsUnavailable(msg) => write!(f, "tls unavailable: {msg}"),
        }
    }
}

impl std::error::Error for FetchError {}

/// Maximum number of redirects `fetch_to_path` follows for `http://` URLs.
const MAX_REDIRECTS: usize = 5;

/// Downloads `source` to `dest`, creating parent directories, and returns
/// the number of body bytes written.
///
/// * `http://host[:port]/path` is fetched over a plain `TcpStream` with
///   `Content-Length` or chunked decoding; 3xx responses with a
///   `Location` header are followed up to 5 times, non-2xx statuses
///   become [`FetchError::Http`].
/// * `https://...` is fetched with `curl -fsSL --max-time 60 -o <dest>`;
///   a missing or failing `curl` becomes [`FetchError::TlsUnavailable`].
///   An `http://` redirect to an `https://` location is likewise
///   `TlsUnavailable`.
/// * Any other scheme becomes `Network("unsupported scheme: ...")`.
pub fn fetch_to_path(source: &str, dest: &Path) -> Result<u64, FetchError> {
    let Some((scheme, _rest)) = source.split_once("://") else {
        return Err(FetchError::Network(format!(
            "unsupported scheme: {source} (missing scheme)"
        )));
    };
    match scheme.to_ascii_lowercase().as_str() {
        "https" => fetch_https_curl(source, dest),
        "http" => fetch_http_loop(source, dest),
        other => Err(FetchError::Network(format!("unsupported scheme: {other}"))),
    }
}

fn fetch_https_curl(url: &str, dest: &Path) -> Result<u64, FetchError> {
    fetch_https_curl_with_program("curl", url, dest)
}

/// Like `fetch_https_curl` but with an explicit curl program path; the
/// production path always passes `"curl"`. Exposed hidden (mirroring
/// `run_daemon_background_with_exe`) so integration tests can drive the
/// spawn-failure and missing-output arms with a controlled program.
#[doc(hidden)]
pub fn fetch_https_curl_with_program(
    program: &str,
    url: &str,
    dest: &Path,
) -> Result<u64, FetchError> {
    create_parent_dirs(dest)?;
    let output = Command::new(program)
        .args(["-fsSL", "--max-time", "60", "-o"])
        .arg(dest)
        .arg(url)
        .output();
    match output {
        Err(e) => Err(FetchError::TlsUnavailable(format!(
            "curl unavailable for {url}: {e}"
        ))),
        Ok(out) if out.status.success() => std::fs::metadata(dest).map(|m| m.len()).map_err(|e| {
            FetchError::LocalIo(format!(
                "failed to stat downloaded file {}: {e}",
                dest.display()
            ))
        }),
        Ok(out) => {
            let detail = curl_failure_detail(&out.stderr, &out.stdout);
            Err(FetchError::TlsUnavailable(format!(
                "curl failed for {url} (status {}): {detail}",
                out.status
            )))
        }
    }
}

fn create_parent_dirs(dest: &Path) -> Result<(), FetchError> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            FetchError::LocalIo(format!(
                "failed to create parent directory {}: {e}",
                parent.display()
            ))
        })?;
    }
    Ok(())
}

/// Failure detail for a failed `curl` run: the trimmed tail of stderr,
/// falling back to stdout when stderr carried nothing.
#[doc(hidden)]
pub fn curl_failure_detail(stderr: &[u8], stdout: &[u8]) -> String {
    let tail = tail_str(String::from_utf8_lossy(stderr).trim(), 500);
    if tail.is_empty() {
        tail_str(String::from_utf8_lossy(stdout).trim(), 500)
    } else {
        tail
    }
}

/// Last `max_chars` characters of `s` (char-boundary safe).
#[doc(hidden)]
pub fn tail_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let skip = s.chars().count() - max_chars;
    s.chars().skip(skip).collect()
}

#[derive(Debug, Clone)]
#[doc(hidden)]
pub struct ParsedHttpUrl {
    /// Host used for `TcpStream::connect` (IPv6 without brackets).
    pub connect_host: String,
    pub port: u16,
    /// Authority as written (userinfo stripped); used for `Host:` and redirects.
    pub authority: String,
    /// Request target: path plus optional query, always starting with `/`.
    pub path: String,
}

#[doc(hidden)]
pub fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, FetchError> {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let (authority_raw, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    let authority = match authority_raw.rfind('@') {
        Some(idx) => &authority_raw[idx + 1..],
        None => authority_raw,
    };
    if authority.is_empty() {
        return Err(FetchError::Network(format!(
            "malformed url {url}: missing host"
        )));
    }
    let (connect_host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // IPv6 literal: [host]:port or [host]
        let Some((host, tail)) = stripped.split_once(']') else {
            return Err(FetchError::Network(format!(
                "malformed url {url}: unterminated IPv6 host"
            )));
        };
        let port = if let Some(port_str) = tail.strip_prefix(':') {
            parse_port(port_str, url)?
        } else if tail.is_empty() {
            80
        } else {
            return Err(FetchError::Network(format!(
                "malformed url {url}: unexpected authority tail {tail:?}"
            )));
        };
        (host.to_string(), port)
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        (host.to_string(), parse_port(port_str, url)?)
    } else {
        (authority.to_string(), 80)
    };
    if connect_host.is_empty() {
        return Err(FetchError::Network(format!(
            "malformed url {url}: missing host"
        )));
    }
    Ok(ParsedHttpUrl {
        connect_host,
        port,
        authority: authority.to_string(),
        path,
    })
}

#[doc(hidden)]
pub fn parse_port(port_str: &str, url: &str) -> Result<u16, FetchError> {
    port_str
        .parse::<u16>()
        .map_err(|_| FetchError::Network(format!("malformed url {url}: invalid port {port_str:?}")))
}

enum HttpOutcome {
    Done(u64),
    Redirect(String),
}

#[doc(hidden)]
pub fn resolve_redirect(base: &ParsedHttpUrl, location: &str) -> Result<String, FetchError> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err(FetchError::Network(
            "malformed redirect: empty Location header".to_string(),
        ));
    }
    let lower = loc.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Err(FetchError::TlsUnavailable(format!(
            "redirect to https location is not available without curl/TLS: {loc}"
        )));
    }
    if lower.starts_with("http://") {
        return Ok(loc.to_string());
    }
    if let Some(stripped) = loc.strip_prefix("//") {
        return Ok(format!("http://{stripped}"));
    }
    if loc.starts_with('/') {
        return Ok(format!("http://{}{loc}", base.authority));
    }
    // Relative reference: resolve against the directory of the current path.
    let base_path = base.path.split('?').next().unwrap_or("/");
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    Ok(format!("http://{}{dir}{loc}", base.authority))
}

fn fetch_http_loop(source: &str, dest: &Path) -> Result<u64, FetchError> {
    let mut current = source.to_string();
    let mut redirect_count = 0usize;
    loop {
        let parsed = parse_http_url(&current)?;
        match fetch_http_once(&parsed, dest)? {
            HttpOutcome::Done(bytes) => return Ok(bytes),
            HttpOutcome::Redirect(location) => {
                if redirect_count >= MAX_REDIRECTS {
                    return Err(FetchError::Network(format!(
                        "too many redirects (max {MAX_REDIRECTS}) fetching {source}"
                    )));
                }
                redirect_count += 1;
                current = resolve_redirect(&parsed, &location)?;
            }
        }
    }
}

#[doc(hidden)]
pub fn read_line_capped(reader: &mut dyn BufRead, what: &str) -> Result<String, FetchError> {
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .map_err(|e| FetchError::Network(format!("failed to read {what}: {e}")))?;
    if n == 0 {
        return Err(FetchError::Network(format!(
            "unexpected EOF while reading {what}"
        )));
    }
    Ok(line)
}

/// Sends one HTTP/1.1 request, mapping write failures to the network
/// error surface used by [`fetch_to_path`]. Split out so the failure arm
/// is testable without depending on OS socket-buffer timing.
#[doc(hidden)]
pub fn send_http_request<W: Write + ?Sized>(
    writer: &mut W,
    request: &str,
) -> Result<(), FetchError> {
    writer
        .write_all(request.as_bytes())
        .map_err(|e| FetchError::Network(format!("failed to send HTTP request: {e}")))
}

fn fetch_http_once(url: &ParsedHttpUrl, dest: &Path) -> Result<HttpOutcome, FetchError> {
    let mut stream = TcpStream::connect((url.connect_host.as_str(), url.port)).map_err(|e| {
        FetchError::Network(format!(
            "connect to {}:{} failed: {e}",
            url.connect_host, url.port
        ))
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: silverwave-cli/{}\r\nAccept: */*\r\n\r\n",
        url.path,
        url.authority,
        env!("CARGO_PKG_VERSION")
    );
    send_http_request(&mut stream, &request)?;
    let mut reader = BufReader::new(stream);

    let status_line = read_line_capped(&mut reader, "HTTP status line")?;
    let status = parse_status_line(&status_line)?;

    let mut content_length: Option<u64> = None;
    let mut chunked = false;
    let mut location: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| FetchError::Network(format!("failed to read HTTP headers: {e}")))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let Some((name, value)) = trimmed.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => {
                content_length = value.parse::<u64>().ok();
            }
            "transfer-encoding" => {
                if value.to_ascii_lowercase().contains("chunked") {
                    chunked = true;
                }
            }
            "location" => location = Some(value.to_string()),
            _ => {}
        }
    }

    if (300..400).contains(&status)
        && let Some(loc) = location
    {
        return Ok(HttpOutcome::Redirect(loc));
    }
    if !(200..300).contains(&status) {
        return Err(FetchError::Http(status));
    }

    create_parent_dirs(dest)?;
    let mut file = std::fs::File::create(dest)
        .map_err(|e| FetchError::LocalIo(format!("failed to create {}: {e}", dest.display())))?;
    let written: u64 = if chunked {
        read_chunked_body(&mut reader, &mut file)?
    } else if let Some(len) = content_length {
        read_fixed_body(&mut reader, &mut file, len)?
    } else {
        read_to_eof_body(&mut reader, &mut file)?
    };
    file.flush()
        .map_err(|e| FetchError::LocalIo(format!("failed to flush {}: {e}", dest.display())))?;
    Ok(HttpOutcome::Done(written))
}

#[doc(hidden)]
pub fn parse_status_line(line: &str) -> Result<u16, FetchError> {
    let code = line.split_whitespace().nth(1).unwrap_or("");
    code.parse::<u16>().map_err(|_| {
        FetchError::Network(format!("malformed HTTP status line: {:?}", line.trim_end()))
    })
}

fn write_body_chunk(file: &mut std::fs::File, buf: &[u8]) -> Result<(), FetchError> {
    file.write_all(buf)
        .map_err(|e| FetchError::LocalIo(format!("failed to write body: {e}")))
}

#[doc(hidden)]
pub fn read_chunked_body(
    reader: &mut dyn BufRead,
    file: &mut std::fs::File,
) -> Result<u64, FetchError> {
    let mut written: u64 = 0;
    loop {
        let size_line = read_line_capped(reader, "chunk size")?;
        let size_str = size_line.trim().split(';').next().unwrap_or("").trim();
        let size = u64::from_str_radix(size_str, 16).map_err(|_| {
            FetchError::Network(format!(
                "malformed chunk size line: {:?}",
                size_line.trim_end()
            ))
        })?;
        if size == 0 {
            // Optional trailer headers, terminated by an empty line.
            loop {
                let mut trailer = String::new();
                let n = reader.read_line(&mut trailer).map_err(|e| {
                    FetchError::Network(format!("failed to read chunk trailers: {e}"))
                })?;
                if n == 0 || trailer.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            return Ok(written);
        }
        let mut remaining = size;
        while remaining > 0 {
            let mut buf = vec![0u8; remaining.min(8192) as usize];
            let n = reader
                .read(&mut buf)
                .map_err(|e| FetchError::Network(format!("failed to read chunk data: {e}")))?;
            if n == 0 {
                return Err(FetchError::Network(format!(
                    "truncated chunked body: wanted {size} byte chunk, got EOF after {} bytes",
                    size - remaining
                )));
            }
            buf.truncate(n);
            write_body_chunk(file, &buf)?;
            written += n as u64;
            remaining -= n as u64;
        }
        // Chunk data is followed by CRLF.
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|e| FetchError::Network(format!("malformed chunk terminator: {e}")))?;
    }
}

#[doc(hidden)]
pub fn read_fixed_body(
    reader: &mut dyn BufRead,
    file: &mut std::fs::File,
    len: u64,
) -> Result<u64, FetchError> {
    let mut written: u64 = 0;
    let mut remaining = len;
    while remaining > 0 {
        let mut buf = vec![0u8; remaining.min(8192) as usize];
        let n = reader
            .read(&mut buf)
            .map_err(|e| FetchError::Network(format!("failed to read body: {e}")))?;
        if n == 0 {
            return Err(FetchError::Network(format!(
                "truncated response body: expected {len} bytes, got {written}"
            )));
        }
        buf.truncate(n);
        write_body_chunk(file, &buf)?;
        written += n as u64;
        remaining -= n as u64;
    }
    Ok(written)
}

#[doc(hidden)]
pub fn read_to_eof_body(
    reader: &mut dyn BufRead,
    file: &mut std::fs::File,
) -> Result<u64, FetchError> {
    let mut written: u64 = 0;
    let mut buf = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| FetchError::Network(format!("failed to read body: {e}")))?;
        if n == 0 {
            return Ok(written);
        }
        write_body_chunk(file, &buf[..n])?;
        written += n as u64;
    }
}

// ---------------------------------------------------------------------------
// WAV -> FLAC
// ---------------------------------------------------------------------------

#[derive(Debug)]
#[doc(hidden)]
pub struct WavFmt {
    pub audio_format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
}

fn le_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[doc(hidden)]
pub fn parse_wav(bytes: &[u8]) -> Result<(WavFmt, std::ops::Range<usize>), String> {
    if bytes.len() < 12 {
        return Err(format!(
            "truncated WAV file: {} bytes is smaller than the 12-byte RIFF/WAVE header",
            bytes.len()
        ));
    }
    if &bytes[0..4] != b"RIFF" {
        return Err("unsupported WAV format: missing RIFF header".to_string());
    }
    if &bytes[8..12] != b"WAVE" {
        return Err("unsupported WAV format: missing WAVE identifier".to_string());
    }
    let mut fmt: Option<WavFmt> = None;
    let mut data_range: Option<std::ops::Range<usize>> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let declared_size = le_u32(bytes, offset + 4);
        let start = offset + 8;
        // A chunk end past the WAV u32 address space is an overflow even
        // on 64-bit hosts, where `start + size` fits in `usize`; chunk
        // sizes totalling exactly `u32::MAX` fall through to the
        // remaining-bytes check below.
        if start as u64 + u64::from(declared_size) > u64::from(u32::MAX) {
            return Err(format!(
                "truncated WAV chunk {:?}: declared size overflows file",
                String::from_utf8_lossy(id)
            ));
        }
        let size = declared_size as usize;
        let end = start + size;
        if end > bytes.len() {
            return Err(format!(
                "truncated WAV chunk {}: declared {} bytes but only {} remain in file",
                String::from_utf8_lossy(id).trim(),
                size,
                bytes.len() - start
            ));
        }
        if id == b"fmt " && fmt.is_none() {
            fmt = Some(parse_fmt_chunk(&bytes[start..end])?);
        } else if id == b"data" && data_range.is_none() {
            data_range = Some(start..end);
        }
        offset = end + (size & 1);
    }
    let fmt = fmt.ok_or_else(|| "invalid WAV: missing fmt chunk".to_string())?;
    let data = data_range.ok_or_else(|| "invalid WAV: missing data chunk".to_string())?;
    Ok((fmt, data))
}

#[doc(hidden)]
pub fn parse_fmt_chunk(payload: &[u8]) -> Result<WavFmt, String> {
    if payload.len() < 16 {
        return Err(format!(
            "truncated WAV fmt chunk: {} bytes, need at least 16",
            payload.len()
        ));
    }
    let mut audio_format = le_u16(payload, 0);
    // WAVE_FORMAT_EXTENSIBLE (0xFFFE): the real format tag is the first
    // two bytes of the SubFormat GUID at fmt offset 24.
    if audio_format == 0xFFFE {
        if payload.len() >= 26 {
            audio_format = le_u16(payload, 24);
        } else {
            return Err(
                "unsupported WAV format: WAVE_FORMAT_EXTENSIBLE fmt chunk too short".to_string(),
            );
        }
    }
    Ok(WavFmt {
        audio_format,
        channels: le_u16(payload, 2),
        sample_rate: le_u32(payload, 4),
        bits_per_sample: le_u16(payload, 14),
    })
}

/// Converts a WAV file (PCM 16/24/32-bit int or float32, 1..=8 channels)
/// to a FLAC file with verbatim subframes. Parent directories of `flac`
/// are created. Errors describe the unsupported feature or truncation.
pub fn convert_wav_to_flac(wav: &Path, flac: &Path) -> Result<(), String> {
    let bytes = std::fs::read(wav)
        .map_err(|e| format!("failed to read WAV file {}: {e}", wav.display()))?;
    let (fmt, data_range) = parse_wav(&bytes)?;
    let channels = fmt.channels as usize;
    if channels == 0 || channels > 8 {
        return Err(format!(
            "unsupported WAV channel count {channels} (FLAC verbatim supports 1..=8)"
        ));
    }
    if fmt.sample_rate == 0 {
        return Err("unsupported WAV sample rate 0".to_string());
    }
    if fmt.sample_rate > 0xF_FFFF {
        return Err(format!(
            "unsupported WAV sample rate {} exceeds the 20-bit FLAC STREAMINFO field",
            fmt.sample_rate
        ));
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Int,
        Float,
    }
    let (bps, bytes_per_sample, kind) = match (fmt.audio_format, fmt.bits_per_sample) {
        (1, 16) => (16u32, 2usize, Kind::Int),
        (1, 24) => (24, 3, Kind::Int),
        (1, 32) => (32, 4, Kind::Int),
        (3, 32) => (32, 4, Kind::Float),
        (1, bits) | (3, bits) => {
            return Err(format!(
                "unsupported WAV bit depth {bits} for audio format {} (supported: PCM 16/24/32, float32)",
                fmt.audio_format
            ));
        }
        (other, _) => {
            return Err(format!(
                "unsupported WAV audio format {other} (supported: PCM=1, IEEE float=3)"
            ));
        }
    };
    let data = &bytes[data_range];
    let frame_bytes = channels * bytes_per_sample;
    if !data.is_empty() && data.len() % frame_bytes != 0 {
        return Err(format!(
            "truncated WAV data chunk: {} bytes is not a whole number of {frame_bytes}-byte frames",
            data.len()
        ));
    }
    let frames = data.len() / frame_bytes;
    // Deinterleave into canonical i32 samples at the FLAC bit depth.
    let mut per_channel: Vec<Vec<i32>> = vec![vec![0; frames]; channels];
    for (frame_idx, frame_data) in data.chunks_exact(frame_bytes).enumerate() {
        for (ch, channel) in per_channel.iter_mut().enumerate() {
            let off = ch * bytes_per_sample;
            let raw = &frame_data[off..off + bytes_per_sample];
            channel[frame_idx] = match kind {
                Kind::Int => match bps {
                    16 => i32::from(i16::from_le_bytes([raw[0], raw[1]])),
                    24 => {
                        let v = u32::from(raw[0])
                            | (u32::from(raw[1]) << 8)
                            | (u32::from(raw[2]) << 16);
                        ((v << 8) as i32) >> 8
                    }
                    _ => i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                },
                Kind::Float => {
                    let v = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                    if v.is_nan() {
                        0
                    } else {
                        let scaled = (v.clamp(-1.0, 1.0) as f64 * 2_147_483_648.0).round();
                        scaled.clamp(i32::MIN as f64, i32::MAX as f64) as i32
                    }
                }
            };
        }
    }
    let encoded = encode_flac_verbatim(&per_channel, fmt.sample_rate, bps)?;
    if let Some(parent) = flac.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create parent directory {}: {e}",
                parent.display()
            )
        })?;
    }
    std::fs::write(flac, &encoded)
        .map_err(|e| format!("failed to write FLAC file {}: {e}", flac.display()))?;
    Ok(())
}

/// FLAC CRC-8: MSB-first polynomial division with polynomial `0x07`.
#[doc(hidden)]
pub fn flac_crc8(data: &[u8]) -> u8 {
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

/// FLAC CRC-16: MSB-first polynomial division with polynomial `0x8005`.
#[doc(hidden)]
pub fn flac_crc16(data: &[u8]) -> u16 {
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

/// FLAC UTF-8-style coded frame/sample number (1-6 byte forms).
#[doc(hidden)]
pub fn flac_push_coded_number(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
    } else if v < 0x800 {
        out.push(0xC0 | ((v >> 6) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else if v < 0x1_0000 {
        out.push(0xE0 | ((v >> 12) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else if v < 0x20_0000 {
        out.push(0xF0 | ((v >> 18) as u8));
        out.push(0x80 | (((v >> 12) & 0x3F) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else if v < 0x400_0000 {
        out.push(0xF8 | ((v >> 24) as u8));
        out.push(0x80 | (((v >> 18) & 0x3F) as u8));
        out.push(0x80 | (((v >> 12) & 0x3F) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else {
        out.push(0xFC | ((v >> 30) as u8));
        out.push(0x80 | (((v >> 24) & 0x3F) as u8));
        out.push(0x80 | (((v >> 18) & 0x3F) as u8));
        out.push(0x80 | (((v >> 12) & 0x3F) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    }
}

fn write_sample_be(out: &mut Vec<u8>, sample: i32, bps: u32) {
    match bps {
        16 => out.extend_from_slice(&((sample as u32 & 0xFFFF) as u16).to_be_bytes()),
        24 => {
            let u = sample as u32;
            out.push((u >> 16) as u8);
            out.push((u >> 8) as u8);
            out.push(u as u8);
        }
        _ => out.extend_from_slice(&(sample as u32).to_be_bytes()),
    }
}

/// Encodes deinterleaved samples as a FLAC stream: STREAMINFO followed
/// by fixed-max-blocksize frames whose subframes are VERBATIM.
#[doc(hidden)]
pub fn encode_flac_verbatim(
    per_channel: &[Vec<i32>],
    sample_rate: u32,
    bps: u32,
) -> Result<Vec<u8>, String> {
    let channels = per_channel.len();
    let frames = per_channel.first().map_or(0, Vec::len);
    let bps_code: u8 = match bps {
        16 => 0b100,
        24 => 0b110,
        32 => 0b111,
        _ => return Err(format!("unsupported FLAC bits-per-sample {bps}")),
    };
    const MAX_BLOCK: usize = 4096;
    let mut block_sizes: Vec<usize> = Vec::new();
    let mut remaining = frames;
    while remaining > 0 {
        let take = remaining.min(MAX_BLOCK);
        block_sizes.push(take);
        remaining -= take;
    }
    let min_block = block_sizes.iter().min().copied().unwrap_or(MAX_BLOCK) as u16;
    let max_block = block_sizes.iter().max().copied().unwrap_or(MAX_BLOCK) as u16;

    let mut streaminfo = [0u8; 34];
    streaminfo[0..2].copy_from_slice(&min_block.to_be_bytes());
    streaminfo[2..4].copy_from_slice(&max_block.to_be_bytes());
    // Bytes 4..10: min/max frame sizes = 0 (unknown, permitted).
    let packed: u64 = (u64::from(sample_rate) << 44)
        | (((channels as u64) - 1) << 41)
        | ((u64::from(bps) - 1) << 36)
        | ((frames as u64) & ((1u64 << 36) - 1));
    streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());
    // Bytes 18..34: MD5 of unencoded audio = 0 (unset, permitted).

    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    out.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
    out.extend_from_slice(&streaminfo);

    let mut frame_start = 0usize;
    for (frame_idx, &block_size) in block_sizes.iter().enumerate() {
        let mut frame: Vec<u8> = Vec::new();
        frame.push(0xFF);
        frame.push(0xF8); // sync tail + reserved 0 + blocking-strategy 0
        // FLAC blocksize codes 0110 / 0111 mean "8/16-bit blocksize-1
        // follows"; codes 1110/1111 would mean fixed 16384/32768-sample
        // blocks, so the trailing size bytes require 0110/0111 here.
        let (blocksize_code, extra): (u8, Vec<u8>) = if block_size <= 256 {
            (0b0110, vec![(block_size - 1) as u8])
        } else {
            (0b0111, ((block_size - 1) as u16).to_be_bytes().to_vec())
        };
        frame.push(blocksize_code << 4); // sample-rate code 0 = STREAMINFO
        frame.push((((channels - 1) as u8) << 4) | (bps_code << 1));
        flac_push_coded_number(&mut frame, frame_idx as u64);
        frame.extend_from_slice(&extra);
        let header_crc = flac_crc8(&frame);
        frame.push(header_crc);
        for channel_samples in per_channel {
            frame.push(0x02); // padding 0, subframe VERBATIM (000001), wasted-bits 0
            for &sample in &channel_samples[frame_start..frame_start + block_size] {
                write_sample_be(&mut frame, sample, bps);
            }
        }
        let footer_crc = flac_crc16(&frame);
        frame.extend_from_slice(&footer_crc.to_be_bytes());
        out.extend_from_slice(&frame);
        frame_start += block_size;
    }
    Ok(out)
}
