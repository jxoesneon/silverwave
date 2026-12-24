#![forbid(unsafe_code)]

//! Round-3 regression tests for the consolidated sampler file walks in
//! `cli.rs`: the shared `sorted_sampler_children` / `sampler_child_kind` /
//! `read_sampler_file` helpers, the unified flat+sub-bank list roots, and
//! the single-pass `pack` (no re-read pass).

use silverwave_cli::*;
use std::path::PathBuf;

fn unique_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sw-round3-{name}-{}", std::process::id()));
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

/// Creates a directory junction (needs no elevation, unlike file symlinks).
#[cfg(windows)]
fn make_junction(link: &std::path::Path, target: &std::path::Path) {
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

/// Opens `path` with share-mode 0 (exclusive) so other readers get a
/// sharing violation while metadata remains readable.
#[cfg(windows)]
fn lock_exclusive(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

/// A device path such as `\\.\NUL` is not statable through
/// `std::fs::metadata` on Windows (the call fails), so Rust-level
/// `exists()` is false and import reports NoInput rather than reaching
/// the file/directory dispatch at all.
#[cfg(windows)]
#[test]
fn import_device_source_is_no_input() {
    let root = unique_root("import-nul");
    let global = global_with_sample_dir(root.join("library"));
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: r"\\.\NUL".to_string(),
            bank_name: Some("devbank".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::NoInput, "{report:?}");
    assert!(
        report.stderr_text.contains("Import source does not exist"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The neither-file-nor-dir import arm is reachable when the source
/// vanishes between the `exists()` probe and the `is_dir()`/`is_file()`
/// dispatch. A flapping create/delete thread widens that race the same
/// way the round-2 stat races do; every attempt must be a clean
/// Success/NoInput/IoError/DataError report, and the DataError arm must
/// be hit within the attempt budget.
#[test]
fn import_source_deleted_mid_dispatch_is_data_error() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = unique_root("import-flap");
    let source = root.join("flap.wav");
    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let global = global_with_sample_dir(sample_dir);

    let stop = Arc::new(AtomicBool::new(false));
    let flap = {
        let stop = Arc::clone(&stop);
        let source = source.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let _ = std::fs::write(&source, b"x");
                let _ = std::fs::remove_file(&source);
            }
        })
    };
    let mut hit = false;
    for _attempt in 0..5_000 {
        let report = execute_cli_subcommand(
            &global,
            Subcommand::Sampler(SamplerSubcommand::Import {
                source: source.to_string_lossy().to_string(),
                bank_name: Some("flapbank".to_string()),
                convert_flac: false,
            }),
        );
        assert!(
            matches!(
                report.exit_code,
                SilverWaveExitCode::Success
                    | SilverWaveExitCode::NoInput
                    | SilverWaveExitCode::IoError
                    | SilverWaveExitCode::DataError
            ),
            "{report:?}"
        );
        if report.exit_code == SilverWaveExitCode::DataError
            && report
                .stderr_text
                .contains("Import source is not a file or directory")
        {
            hit = true;
            break;
        }
    }
    stop.store(true, Ordering::SeqCst);
    let _ = flap.join();
    assert!(hit, "import delete race never hit the neither arm");
    let _ = std::fs::remove_dir_all(&root);
}

/// Pack is single-pass: a locked (unreadable) file now fails during
/// collection with the shared read-file IoError, before any output is
/// written, exactly as a locked index does.
#[cfg(windows)]
#[test]
fn pack_locked_file_is_io_error_and_writes_nothing() {
    let root = unique_root("pack-locked");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    let kick = bank.join("kick.wav");
    std::fs::write(&kick, b"original").unwrap();
    let global = GlobalOptions::default();
    let pack_path = root.join("out.swpack");

    let _lock = lock_exclusive(&kick);
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Pack {
            dir: bank.clone(),
            output: pack_path.clone(),
        }),
    );
    drop(_lock);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to read sample file"),
        "{report:?}"
    );
    assert!(!pack_path.exists(), "failed pack must not write output");
    let _ = std::fs::remove_dir_all(&root);
}

/// Pack format is unchanged by the single-pass refactor: the manifest
/// header is byte-identical to the index manifest for the same directory,
/// each file body follows its `---FILE` header, and junctions inside the
/// bank are skipped (their targets are not packed).
#[test]
fn pack_contents_match_index_manifest_and_skip_links() {
    let root = unique_root("pack-contents");
    let bank = root.join("bank");
    std::fs::create_dir_all(bank.join("sub")).unwrap();
    std::fs::write(bank.join("kick.wav"), b"kick-bytes").unwrap();
    std::fs::write(bank.join("sub/snare.wav"), b"snare-bytes").unwrap();
    #[cfg(windows)]
    {
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("other.wav"), b"other-bytes").unwrap();
        make_junction(&bank.join("linkdir"), &outside);
    }
    let global = GlobalOptions::default();

    let manifest_path = root.join("samples.lock.json");
    let indexed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank.clone(),
            output: manifest_path.clone(),
        }),
    );
    assert_eq!(
        indexed.exit_code,
        SilverWaveExitCode::Success,
        "{indexed:?}"
    );
    let manifest = std::fs::read(&manifest_path).unwrap();

    let pack_path = root.join("bank.swpack");
    let packed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Pack {
            dir: bank.clone(),
            output: pack_path.clone(),
        }),
    );
    assert_eq!(packed.exit_code, SilverWaveExitCode::Success, "{packed:?}");
    assert!(packed.stdout_text.contains("\"files\":2"), "{packed:?}");

    let pack = std::fs::read(&pack_path).unwrap();
    let mut expected_prefix = b"SWPACK1\n".to_vec();
    expected_prefix.extend_from_slice(&manifest);
    expected_prefix.push(b'\n');
    assert!(
        pack.starts_with(&expected_prefix),
        "pack header must embed the index manifest verbatim"
    );
    let body = String::from_utf8_lossy(&pack);
    assert!(body.contains("---FILE kick.wav "), "{body}");
    assert!(body.contains("---FILE sub/snare.wav "), "{body}");
    assert!(body.contains("kick-bytes"), "{body}");
    assert!(body.contains("snare-bytes"), "{body}");
    assert!(!body.contains("other-bytes"), "{body}");
    let _ = std::fs::remove_dir_all(&root);
}

/// A sample directory whose only entries are junctions has no sub-banks,
/// so list takes the flat root: the sample directory itself is counted
/// (junction children skipped) under its own final-component name.
#[cfg(windows)]
#[test]
fn list_junction_only_library_is_flat_zero_variant_bank() {
    let root = unique_root("list-junction-flat");
    let sample_dir = root.join("flatlib");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("other.wav"), b"other").unwrap();
    make_junction(&sample_dir.join("linkdir"), &outside);
    let global = global_with_sample_dir(sample_dir);

    let listed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: true,
        }),
    );
    assert_eq!(listed.exit_code, SilverWaveExitCode::Success, "{listed:?}");
    assert!(
        listed.stdout_text.contains("\"bank\":\"flatlib\""),
        "{listed:?}"
    );
    assert!(listed.stdout_text.contains("\"variants\":0"), "{listed:?}");
    assert!(listed.stdout_text.contains("\"bytes\":0"), "{listed:?}");
    let _ = std::fs::remove_dir_all(&root);
}
