//! Round-3 per-instantiation gate suite for `cli.rs`, `sampler_net.rs`,
//! and `bundler.rs`.
//!
//! The round-3 lcov reports these files with every physical line hit
//! somewhere (DA misses = 0) but gate-counted misses (cli 19,
//! sampler_net 3, bundler 2). The snapshot's per-function regions in
//! the CLI crate instance show the never-executed segments: the
//! `daemon_endpoint` default-socket fallback closure, the
//! entry-error arm of `sorted_sampler_children`, the
//! symlink/junction-skip arm of `collect_sampler_wav_files`, the
//! invalid-UTF-8-boundary `?` in `parse_json_string_after_quote`,
//! the root-bank-name fallback and the ≥2-subdir sort comparator in
//! `list_sampler_banks`, the three bank-name `unwrap_or_else`
//! closures in sampler import (`..` bank names and the
//! stem-less URL fallback), the convert-flac import walk, the
//! fake-curl stat-failure closure in `sampler_net`, and the
//! mid-iteration entry-error arm of `copy_tree_recursive`.
//!
//! Two snapshot segments are not targeted because they are
//! unreachable through the public API: `set_write_timeout`'s error
//! closure (line 423 — the preceding read-timeout call rejects the
//! same durations first, including zero) and `TcpStream::flush`'s
//! error closure in `daemon_tcp_command` (line 425 — `TcpStream`
//! flush is a no-op that always succeeds), the `current_exe`
//! fallback in `run_daemon_background` (line 703 — `current_exe`
//! does not fail for a running test binary), the HTTP
//! `file.flush()` error closure (sampler_net line 371 — flushing a
//! regular file whose writes already succeeded does not fail), and
//! the `encode_flac_verbatim` error propagation in
//! `convert_wav_to_flac` (line 675 — the bit depth is validated to
//! {16, 24, 32} before the call, the encoder's only error case).

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use silverwave_cli::bundler::copy_tree_recursive;
use silverwave_cli::sampler_net::{FetchError, fetch_https_curl_with_program, fetch_to_path};
use silverwave_cli::*;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_root(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("sw-gate-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn global_with_sample_dir(sample_dir: PathBuf) -> GlobalOptions {
    GlobalOptions {
        sample_dir,
        ..GlobalOptions::default()
    }
}

fn write_wav16(path: &Path, channels: u16, sample_rate: u32, samples: &[i16]) {
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let mut data = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        data.extend_from_slice(&s.to_le_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

/// Serves `connections` requests with a fixed 200 response on a thread.
fn start_server(connections: usize, body: &'static [u8]) -> u16 {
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
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                return;
            }
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.trim().is_empty() => break,
                    Ok(_) => {}
                }
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
        }
    });
    port
}

#[cfg(windows)]
fn make_junction(link: &Path, target: &Path) {
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---------------------------------------------------------------------------
// daemon_endpoint default fallback (cli.rs:388 closure)
// ---------------------------------------------------------------------------

#[test]
fn daemon_status_without_listen_tcp_uses_default_endpoint() {
    let root = unique_root("daemon-default");
    let args = DaemonArgs {
        socket: root.join("daemon.sock"),
        listen_tcp: None,
        pid_file: root.join("absent.pid"),
        foreground: false,
        realtime_priority: 0,
        lock_memory: false,
        watchdog_timeout_ms: 0,
        stop: false,
        status: true,
    };
    let report = execute_cli_subcommand(&GlobalOptions::default(), Subcommand::Daemon(args));
    // Nothing answers on the default loopback endpoint and no pid
    // file exists: the not-running report names the default endpoint
    // (the `unwrap_or_else` fallback in `daemon_endpoint`).
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    assert!(report.stderr_text.contains("127.0.0.1:8765"), "{report:?}");
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// parse_json_string_after_quote boundary arms (cli.rs:1539 `?`)
// ---------------------------------------------------------------------------

#[test]
fn parse_json_string_after_quote_invalid_inputs() {
    // Normal termination at the closing quote.
    assert_eq!(
        parse_json_string_after_quote("\"abc\"rest", 1),
        Some(("abc".to_string(), 5))
    );
    // Start index inside a multi-byte char: `text.get(i..)` is None
    // (not a char boundary) and the `?` returns None.
    assert_eq!(parse_json_string_after_quote("aé", 2), None);
    // Start beyond the end: the loop never runs.
    assert_eq!(parse_json_string_after_quote("ab", 5), None);
    // Trailing backslash: the escaped-byte `get` is None.
    assert_eq!(parse_json_string_after_quote("\"ab\\", 1), None);
    // Unknown escape letter.
    assert_eq!(parse_json_string_after_quote("\"a\\q\"", 1), None);
    // Truncated \u escape (fewer than 4 hex digits remain).
    assert_eq!(parse_json_string_after_quote("\"a\\u00\"", 1), None);
    // Lone surrogate decodes to U+FFFD.
    assert_eq!(
        parse_json_string_after_quote("\"\\ud800\"", 1),
        Some(("\u{fffd}".to_string(), 8))
    );
    // Simple escapes.
    assert_eq!(
        parse_json_string_after_quote("\"a\\n\\t\"", 1),
        Some(("a\n\t".to_string(), 7))
    );
}

// ---------------------------------------------------------------------------
// collect_sampler_wav_files junction skip (cli.rs:1381 else arm)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn collect_sampler_wav_files_skips_junction_children() {
    let root = unique_root("collect-junction");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    write_wav16(&bank.join("a.wav"), 1, 44_100, &[1, 2, 3]);
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    write_wav16(&outside.join("b.wav"), 1, 44_100, &[4, 5, 6]);
    make_junction(&bank.join("linkdir"), &outside);
    // A plain subdirectory is walked normally.
    let sub = bank.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    write_wav16(&sub.join("c.wav"), 1, 44_100, &[7]);

    let mut out: Vec<PathBuf> = Vec::new();
    collect_sampler_wav_files(&bank, &mut out).unwrap();
    let names: Vec<String> = out
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    assert_eq!(names, ["a.wav", "c.wav"]);
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// sorted_sampler_children entry-error arm (cli.rs:1342) via flap race
// ---------------------------------------------------------------------------

#[test]
fn collect_sampler_wav_files_dir_deleted_mid_scan_errors() {
    // A flapping thread repeatedly deletes and recreates the sample
    // directory while `collect_sampler_wav_files` walks it: some
    // attempts must surface the read-directory IoError (open or
    // mid-iteration entry arm), never a panic or partial success
    // presented as complete.
    let root = unique_root("collect-flap");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    for i in 0..40 {
        std::fs::write(bank.join(format!("f{i}.wav")), b"x").unwrap();
    }
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flap = {
        let stop = std::sync::Arc::clone(&stop);
        let bank = bank.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let _ = std::fs::remove_dir_all(&bank);
                let _ = std::fs::create_dir_all(&bank);
                for i in 0..40 {
                    let _ = std::fs::write(bank.join(format!("f{i}.wav")), b"x");
                }
            }
        })
    };
    // On Windows the std ReadDir iterator ends cleanly when the
    // directory is deleted under it, so the surfaced IoError is
    // usually the per-child stat race (a listed child vanished
    // before `sampler_child_kind`); the read-directory arm itself
    // fires when the flap lands between the open and the first
    // entries. Either IoError proves the walk raced the flap
    // instead of silently returning a partial success.
    let mut hit = false;
    for _ in 0..300 {
        let mut out: Vec<PathBuf> = Vec::new();
        if let Err((code, msg)) = collect_sampler_wav_files(&bank, &mut out) {
            assert_eq!(code, SilverWaveExitCode::IoError);
            assert!(
                msg.contains("Failed to read sample directory")
                    || msg.contains("Failed to stat sample file"),
                "{msg}"
            );
            hit = true;
            break;
        }
    }
    stop.store(true, Ordering::SeqCst);
    let _ = flap.join();
    assert!(hit, "directory flap never surfaced a read-directory error");
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// list_sampler_banks: sort comparator (1758) + root-name fallback (1723)
// ---------------------------------------------------------------------------

#[test]
fn sampler_list_sorts_multiple_subbanks_by_path() {
    let root = unique_root("list-sort");
    let sample_dir = root.join("library");
    // Create in reverse order so the children sort and the bank
    // sort comparator both have work to do.
    for bank in ["zeta", "alpha", "mid"] {
        let dir = sample_dir.join(bank);
        std::fs::create_dir_all(&dir).unwrap();
        write_wav16(&dir.join("hit.wav"), 1, 44_100, &[1]);
    }
    let global = global_with_sample_dir(sample_dir);
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: true,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    let alpha = report.stdout_text.find("\"bank\":\"alpha\"").unwrap();
    let mid = report.stdout_text.find("\"bank\":\"mid\"").unwrap();
    let zeta = report.stdout_text.find("\"bank\":\"zeta\"").unwrap();
    assert!(alpha < mid && mid < zeta, "{}", report.stdout_text);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(windows)]
#[test]
fn sampler_list_flat_library_via_dotdot_path_uses_fallback_name() {
    // sample_dir = <lib>/link/.. : the path has no file-name
    // component, so the flat root bank is named by the
    // `sampler_root_bank_name` fallback ("samples") rather than a
    // final component. The junction child itself is skipped as a
    // symlink, so the library still counts as flat.
    let root = unique_root("list-dotdot");
    let lib = root.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    write_wav16(&lib.join("kick.wav"), 1, 44_100, &[1]);
    make_junction(&lib.join("link"), &lib);
    let sample_dir = lib.join("link").join("..");
    let global = global_with_sample_dir(sample_dir);
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: true,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"bank\":\"samples\""),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Sampler import bank-name fallbacks (2210 / 2219 / 2286) + convert (2363/2388)
// ---------------------------------------------------------------------------

#[test]
fn sampler_import_url_with_dotdot_bank_name() {
    let root = unique_root("import-url-dotdot");
    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let port = start_server(1, b"hello-samples");
    let source = format!("http://127.0.0.1:{port}/file.wav");
    let global = global_with_sample_dir(sample_dir.clone());
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source,
            bank_name: Some("..".to_string()),
            convert_flac: false,
        }),
    );
    // The fetched file lands in <temp>/silverwave-import/../file.wav
    // (parent resolution of the ".." bank): clean it up explicitly.
    let fetched = std::env::temp_dir()
        .join("silverwave-import")
        .join("..")
        .join("file.wav");
    let fetched_exists = fetched.exists();
    let _ = std::fs::remove_file(std::env::temp_dir().join("file.wav"));
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(fetched_exists, "fetched file missing at {fetched:?}");
    assert!(report.stdout_text.contains("\"bank\":\"..\""), "{report:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sampler_import_url_without_stem_falls_back_to_samples_bank() {
    let root = unique_root("import-url-stemless");
    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let port = start_server(1, b"abc");
    // URL file name ".." has no file stem and no bank was requested:
    // the fetched bank falls back to "samples", whose dest path
    // (".../samples/..") is a directory, so file creation fails as
    // a local I/O import error.
    let source = format!("http://127.0.0.1:{port}/..");
    let global = global_with_sample_dir(sample_dir);
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source,
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("local I/O failure"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sampler_import_local_with_dotdot_bank_name() {
    let root = unique_root("import-local-dotdot");
    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let incoming = root.join("incoming");
    std::fs::create_dir_all(&incoming).unwrap();
    let source_file = incoming.join("src.wav");
    write_wav16(&source_file, 1, 44_100, &[1, 2, 3]);
    let global = global_with_sample_dir(sample_dir);
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_file.to_string_lossy().to_string(),
            bank_name: Some("..".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(report.stdout_text.contains("\"bank\":\"..\""), "{report:?}");
    // dest is sample_dir/.. == root, so the file landed there.
    assert!(root.join("src.wav").is_file(), "{report:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sampler_import_wav_with_convert_flac_produces_flac() {
    let root = unique_root("import-convert");
    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let incoming = root.join("incoming");
    std::fs::create_dir_all(&incoming).unwrap();
    let source_file = incoming.join("tone.wav");
    write_wav16(&source_file, 1, 44_100, &[0, 1000, -1000, 2000, -2000]);
    let global = global_with_sample_dir(sample_dir.clone());
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_file.to_string_lossy().to_string(),
            bank_name: Some("convbank".to_string()),
            convert_flac: true,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"convert_flac\":true"),
        "{report:?}"
    );
    let dest = sample_dir.join("convbank");
    assert!(dest.join("tone.flac").is_file(), "flac missing in {dest:?}");
    assert!(
        !dest.join("tone.wav").exists(),
        "wav not removed in {dest:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// sampler_net: fake-curl stat failure (102) + HTTP write race (312)
// ---------------------------------------------------------------------------

#[test]
fn fetch_https_curl_success_without_output_is_local_io() {
    let root = unique_root("fakecurl-gate");
    // Batch-file fake curl: exits 0 and creates no output file, so
    // stat-ing the dest must fail. (Modern std launches .bat/.cmd
    // through cmd.exe; if that is unavailable here, fall back to a
    // gcc-compiled fake, mirroring round_sampler_net_suite.)
    let bat = root.join("fake-curl.bat");
    std::fs::write(&bat, "@echo off\r\nexit /b 0\r\n").unwrap();
    let dest = root.join("x.bin");
    let err = fetch_https_curl_with_program(bat.to_str().unwrap(), "https://127.0.0.1:1/x", &dest)
        .unwrap_err();
    if matches!(&err, FetchError::LocalIo(m) if m.contains("failed to stat downloaded file")) {
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    // Fallback: gcc-compiled fake curl (same pattern as the existing
    // round_sampler_net_suite fake-curl test).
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
    assert!(
        compiled && exe.is_file(),
        "no working fake-curl route: bat gave {err:?}, gcc unavailable"
    );
    let err = fetch_https_curl_with_program(exe.to_str().unwrap(), "https://127.0.0.1:1/x", &dest)
        .unwrap_err();
    assert!(
        matches!(&err, FetchError::LocalIo(m) if m.contains("failed to stat downloaded file")),
        "{err:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fetch_http_peer_reset_surfaces_network_errors() {
    // Server accepts and immediately drops every connection: the
    // client's request write/read must fail with a Network error on
    // (at least most) attempts, never a false success. Depending on
    // scheduling the reset lands on the write (the sampler_net
    // "failed to send HTTP request" arm) or the header read.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for _ in 0..200 {
            match listener.accept() {
                Ok((stream, _)) => drop(stream),
                Err(_) => return,
            }
        }
    });
    let root = unique_root("fetch-reset");
    let dest = root.join("x.wav");
    let mut network_errors = 0usize;
    for _ in 0..200 {
        match fetch_to_path(&format!("http://127.0.0.1:{port}/x.wav"), &dest) {
            Err(FetchError::Network(_)) => network_errors += 1,
            Err(other) => panic!("unexpected fetch error kind: {other:?}"),
            Ok(_) => panic!("fetch unexpectedly succeeded against a dropping peer"),
        }
    }
    let _ = server.join();
    assert!(
        network_errors > 150,
        "expected the overwhelming majority to be Network errors, got {network_errors}/200"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// bundler copy_tree_recursive mid-iteration entry error (bundler.rs:341)
// ---------------------------------------------------------------------------

#[test]
fn copy_tree_recursive_dir_deleted_mid_scan_errors() {
    // A flapping thread repeatedly deletes and recreates the source
    // tree while `copy_tree_recursive` walks it. Some attempts must
    // surface the "failed to read entry" / "failed to read
    // directory" errors; a clean success is only acceptable when a
    // whole scan raced through between recreations.
    let root = unique_root("copytree-flap");
    let src = root.join("src");
    let dst = root.join("dst");
    std::fs::create_dir_all(&src).unwrap();
    for i in 0..60 {
        std::fs::write(src.join(format!("f{i}.txt")), b"x").unwrap();
    }
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flap = {
        let stop = std::sync::Arc::clone(&stop);
        let src = src.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let _ = std::fs::remove_dir_all(&src);
                let _ = std::fs::create_dir_all(&src);
                for i in 0..60 {
                    let _ = std::fs::write(src.join(format!("f{i}.txt")), b"x");
                }
            }
        })
    };
    let mut hit = false;
    for _ in 0..200 {
        match copy_tree_recursive(&src, &dst) {
            Err(e)
                if e.contains("failed to read entry") || e.contains("failed to read directory") =>
            {
                hit = true;
                break;
            }
            Err(_) | Ok(()) => {}
        }
    }
    stop.store(true, Ordering::SeqCst);
    let _ = flap.join();
    assert!(hit, "mid-scan delete never surfaced a read error");
    let _ = std::fs::remove_dir_all(&root);
}
