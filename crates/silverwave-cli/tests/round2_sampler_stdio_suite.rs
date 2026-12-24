#![forbid(unsafe_code)]

use silverwave_cli::*;
use std::io::Write as _;
use std::path::{Path, PathBuf};

fn unique_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sw-round2-{name}-{}", std::process::id()));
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

/// Denies the current user read-data permission (RD) on `dir` via `icacls`, so
/// `read_dir` on it fails while `exists`/`is_dir` still succeed. Returns the
/// `whoami` identity so [`restore_read`] can undo the deny.
#[cfg(windows)]
fn deny_read(dir: &Path) -> String {
    let who = String::from_utf8_lossy(
        &std::process::Command::new("whoami")
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    let out = std::process::Command::new("icacls")
        .arg(dir)
        .arg("/deny")
        .arg(format!("{who}:(RD)"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "icacls deny failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    who
}

#[cfg(windows)]
fn restore_read(dir: &Path, who: &str) {
    let out = std::process::Command::new("icacls")
        .arg(dir)
        .arg("/remove:d")
        .arg(who)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "icacls restore failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Opens `path` with share-mode 0 (exclusive) so other readers/writers get a
/// sharing violation while metadata remains readable.
#[cfg(windows)]
fn lock_exclusive(path: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

/// Creates a directory junction (needs no elevation, unlike file symlinks).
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

fn delete_file_after(path: PathBuf, delay_ms: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        let _ = std::fs::remove_file(path);
    });
}

fn write_many_files(dir: &Path, count: usize) {
    std::fs::create_dir_all(dir).unwrap();
    for i in 0..count {
        std::fs::write(dir.join(format!("f{i:05}.wav")), b"x").unwrap();
    }
    // Sorted last by the sampler traversal; the race tests delete this file
    // while the preceding entries are still being processed.
    std::fs::write(dir.join("zzzz.wav"), b"last").unwrap();
}

// ----------------------------------------------------------------------------
// Index / Verify: junction skipping, ACL-denied directories, locked files,
// and hand-written manifest parsing edges.
// ----------------------------------------------------------------------------
#[cfg(windows)]
#[test]
fn index_skips_junction_and_acl_denied_dir_is_io_error() {
    let root = unique_root("index-links-acl");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::write(bank.join("real.wav"), b"real").unwrap();
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("other.wav"), b"other").unwrap();
    make_junction(&bank.join("linkdir"), &outside);

    let global = GlobalOptions::default();
    let manifest = root.join("samples.lock.json");
    let indexed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank.clone(),
            output: manifest.clone(),
        }),
    );
    assert_eq!(
        indexed.exit_code,
        SilverWaveExitCode::Success,
        "{indexed:?}"
    );
    assert!(indexed.stdout_text.contains("\"files\":1"), "{indexed:?}");
    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(text.contains("real.wav"));
    assert!(!text.contains("other.wav"), "{text}");

    let denied_bank = root.join("denied-bank");
    std::fs::create_dir_all(&denied_bank).unwrap();
    std::fs::write(denied_bank.join("a.wav"), b"a").unwrap();
    let who = deny_read(&denied_bank);
    let denied = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: denied_bank.clone(),
            output: root.join("denied.lock.json"),
        }),
    );
    restore_read(&denied_bank, &who);
    assert_eq!(denied.exit_code, SilverWaveExitCode::IoError, "{denied:?}");
    assert!(
        denied
            .stderr_text
            .contains("Failed to read sample directory"),
        "{denied:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(windows)]
#[test]
fn index_and_verify_locked_file_read_errors_are_io_errors() {
    let root = unique_root("locked-files");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    let kick = bank.join("kick.wav");
    std::fs::write(&kick, b"original").unwrap();
    let global = GlobalOptions::default();
    let manifest = root.join("samples.lock.json");

    let _lock = lock_exclusive(&kick);
    let locked_index = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank.clone(),
            output: manifest.clone(),
        }),
    );
    assert_eq!(
        locked_index.exit_code,
        SilverWaveExitCode::IoError,
        "{locked_index:?}"
    );
    assert!(
        locked_index
            .stderr_text
            .contains("Failed to read sample file"),
        "{locked_index:?}"
    );
    drop(_lock);

    let indexed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank.clone(),
            output: manifest.clone(),
        }),
    );
    assert_eq!(
        indexed.exit_code,
        SilverWaveExitCode::Success,
        "{indexed:?}"
    );

    let _lock = lock_exclusive(&kick);
    let locked_verify = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest: manifest.clone(),
            strict_licenses: false,
        }),
    );
    drop(_lock);
    assert_eq!(
        locked_verify.exit_code,
        SilverWaveExitCode::IoError,
        "{locked_verify:?}"
    );
    assert!(
        locked_verify
            .stderr_text
            .contains("Failed to read sample file"),
        "{locked_verify:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn verify_manifest_is_a_directory_and_parsing_edges() {
    let root = unique_root("verify-parse");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::write(bank.join("kick.wav"), b"original").unwrap();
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
    let generated = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(generated.contains("\"bytes\":8,"), "{generated}");

    let verify = |manifest: PathBuf, strict: bool| {
        execute_cli_subcommand(
            &global,
            Subcommand::Sampler(SamplerSubcommand::Verify {
                manifest,
                strict_licenses: strict,
            }),
        )
    };

    // A directory passed as the manifest: read_to_string errors (not NotFound).
    let dir_manifest = verify(root.clone(), false);
    assert_eq!(
        dir_manifest.exit_code,
        SilverWaveExitCode::IoError,
        "{dir_manifest:?}"
    );
    assert!(
        dir_manifest
            .stderr_text
            .contains("Failed to read sample manifest"),
        "{dir_manifest:?}"
    );

    let variant = |name: &str, text: &str| -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, text).unwrap();
        path
    };

    // digest_alg marker present, entries array absent.
    let no_entries = verify(
        variant("no-entries.lock.json", r#"{"digest_alg":"fnv1a64"}"#),
        false,
    );
    assert_eq!(
        no_entries.exit_code,
        SilverWaveExitCode::DataError,
        "{no_entries:?}"
    );
    assert!(
        no_entries.stderr_text.contains("missing entries"),
        "{no_entries:?}"
    );

    // bytes value is not numeric -> empty digit run.
    let bad_bytes = generated.replace("\"bytes\":8", "\"bytes\":x");
    assert_ne!(bad_bytes, generated);
    let bad_bytes_report = verify(variant("bad-bytes.lock.json", &bad_bytes), false);
    assert_eq!(
        bad_bytes_report.exit_code,
        SilverWaveExitCode::DataError,
        "{bad_bytes_report:?}"
    );
    assert!(
        bad_bytes_report.stderr_text.contains("missing bytes"),
        "{bad_bytes_report:?}"
    );

    // bytes field absent entirely.
    let no_bytes = generated.replace("\"bytes\":8,", "");
    assert_ne!(no_bytes, generated);
    let no_bytes_report = verify(variant("no-bytes.lock.json", &no_bytes), false);
    assert_eq!(
        no_bytes_report.exit_code,
        SilverWaveExitCode::DataError,
        "{no_bytes_report:?}"
    );
    assert!(
        no_bytes_report.stderr_text.contains("missing bytes"),
        "{no_bytes_report:?}"
    );

    // digest field absent entirely.
    let digest_start = generated.find("\"digest\":\"").unwrap();
    let digest_end = generated[digest_start..].find("\",\"license\"").unwrap() + digest_start;
    let no_digest = format!(
        "{}{}",
        &generated[..digest_start],
        &generated[digest_end + 1..]
    );
    let no_digest_report = verify(variant("no-digest.lock.json", &no_digest), false);
    assert_eq!(
        no_digest_report.exit_code,
        SilverWaveExitCode::DataError,
        "{no_digest_report:?}"
    );
    assert!(
        no_digest_report.stderr_text.contains("missing digest"),
        "{no_digest_report:?}"
    );

    // Pretty spacing (`"key": value`) parses through the spaced patterns.
    let pretty = generated.replace("\":", "\": ");
    assert_ne!(pretty, generated);
    let pretty_report = verify(variant("pretty.lock.json", &pretty), false);
    assert_eq!(
        pretty_report.exit_code,
        SilverWaveExitCode::Success,
        "{pretty_report:?}"
    );

    // Every JSON escape form in the license field; strict mode passes
    // because the decoded license is neither empty nor UNKNOWN.
    let escaped_license = generated.replace(
        "\"license\":\"UNKNOWN\"",
        r#""license":"MIT\/x\n\r\t\b\f\u0041\"q\\""#,
    );
    assert_ne!(escaped_license, generated);
    let escaped_report = verify(variant("escaped.lock.json", &escaped_license), true);
    assert_eq!(
        escaped_report.exit_code,
        SilverWaveExitCode::Success,
        "{escaped_report:?}"
    );

    // \u escape inside the path decodes back to the real file name.
    let escaped_path = generated.replace("\"path\":\"kick.wav\"", r#""path":"kick\u002ewav""#);
    assert_ne!(escaped_path, generated);
    let escaped_path_report = verify(variant("escaped-path.lock.json", &escaped_path), false);
    assert_eq!(
        escaped_path_report.exit_code,
        SilverWaveExitCode::Success,
        "{escaped_path_report:?}"
    );

    // Invalid escape / invalid \u hex in the license: license falls back to
    // UNKNOWN, non-strict verification still succeeds on the digest.
    for (name, license) in [
        ("bad-escape.lock.json", r#""license":"bad\xescape""#),
        ("bad-unicode.lock.json", r#""license":"bad\uzzzz""#),
    ] {
        let text = generated.replace("\"license\":\"UNKNOWN\"", license);
        assert_ne!(text, generated);
        let report = verify(variant(name, &text), false);
        assert_eq!(
            report.exit_code,
            SilverWaveExitCode::Success,
            "{name}: {report:?}"
        );
    }

    // Lone surrogate \ud800 decodes to U+FFFD, a real (non-UNKNOWN) license.
    let surrogate = generated.replace("\"license\":\"UNKNOWN\"", r#""license":"\ud800""#);
    let surrogate_report = verify(variant("surrogate.lock.json", &surrogate), true);
    assert_eq!(
        surrogate_report.exit_code,
        SilverWaveExitCode::Success,
        "{surrogate_report:?}"
    );

    // Unterminated license string at EOF: license falls back to UNKNOWN.
    let license_at = generated.find("\"license\"").unwrap();
    let unterminated = format!("{}\"license\":\"unterminated", &generated[..license_at]);
    let unterminated_report = verify(variant("unterminated.lock.json", &unterminated), false);
    assert_eq!(
        unterminated_report.exit_code,
        SilverWaveExitCode::Success,
        "{unterminated_report:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

// ----------------------------------------------------------------------------
// List: flat sample_dir (no sub-banks), file-as-dir, ACL errors, junctions,
// and the concurrent-delete stat race behind count/collect/copy.
// ----------------------------------------------------------------------------
#[test]
fn list_flat_sample_dir_and_file_as_sample_dir() {
    let root = unique_root("list-flat");
    let sample_dir = root.join("flatlib");
    std::fs::create_dir_all(&sample_dir).unwrap();
    std::fs::write(sample_dir.join("a.wav"), b"aa").unwrap();
    std::fs::write(sample_dir.join("b.wav"), b"bbb").unwrap();
    let global = global_with_sample_dir(sample_dir.clone());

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
    assert!(listed.stdout_text.contains("\"variants\":2"), "{listed:?}");
    assert!(listed.stdout_text.contains("\"bytes\":5"), "{listed:?}");

    let text_listed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: false,
        }),
    );
    assert_eq!(
        text_listed.exit_code,
        SilverWaveExitCode::Success,
        "{text_listed:?}"
    );
    assert!(
        text_listed
            .stdout_text
            .contains("flatlib: 2 variants, 5 bytes"),
        "{text_listed:?}"
    );

    let file_global = global_with_sample_dir(sample_dir.join("a.wav"));
    let not_dir = execute_cli_subcommand(
        &file_global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: false,
        }),
    );
    assert_eq!(
        not_dir.exit_code,
        SilverWaveExitCode::DataError,
        "{not_dir:?}"
    );
    assert!(
        not_dir.stderr_text.contains("not a directory"),
        "{not_dir:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(windows)]
#[test]
fn list_acl_denied_dirs_and_junction_counts() {
    let root = unique_root("list-acl-junction");
    let sample_dir = root.join("library");
    let bank = sample_dir.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::write(bank.join("real.wav"), b"real").unwrap();
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("other.wav"), b"other").unwrap();
    make_junction(&bank.join("linkdir"), &outside);
    let global = global_with_sample_dir(sample_dir.clone());

    let listed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: true,
        }),
    );
    assert_eq!(listed.exit_code, SilverWaveExitCode::Success, "{listed:?}");
    assert!(listed.stdout_text.contains("\"variants\":1"), "{listed:?}");

    // sample_dir itself unreadable: the initial read_dir in list fails.
    let who = deny_read(&sample_dir);
    let denied_root = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: false,
        }),
    );
    restore_read(&sample_dir, &who);
    assert_eq!(
        denied_root.exit_code,
        SilverWaveExitCode::IoError,
        "{denied_root:?}"
    );
    assert!(
        denied_root
            .stderr_text
            .contains("Failed to read sample directory"),
        "{denied_root:?}"
    );

    // A bank subdir unreadable: count_sampler_tree fails and list propagates.
    let who = deny_read(&bank);
    let denied_bank = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: false,
        }),
    );
    restore_read(&bank, &who);
    assert_eq!(
        denied_bank.exit_code,
        SilverWaveExitCode::IoError,
        "{denied_bank:?}"
    );
    assert!(
        denied_bank
            .stderr_text
            .contains("Failed to read sample directory"),
        "{denied_bank:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sampler_stat_failure_races_are_reported_as_io_errors() {
    let root = unique_root("stat-races");
    let global = GlobalOptions::default();

    // Index (collect_sampler_tree): delete the sorted-last file after the
    // directory listing, while earlier files are being statted/read.
    let bank = root.join("index-bank");
    write_many_files(&bank, 6_000);
    let mut hit = false;
    for delay in [5_u64, 15, 30, 60] {
        std::fs::write(bank.join("zzzz.wav"), b"last").unwrap();
        delete_file_after(bank.join("zzzz.wav"), delay);
        let report = execute_cli_subcommand(
            &global,
            Subcommand::Sampler(SamplerSubcommand::Index {
                dir: bank.clone(),
                output: root.join(format!("race-{delay}.lock.json")),
            }),
        );
        if report.exit_code == SilverWaveExitCode::IoError
            && report.stderr_text.contains("Failed to stat sample file")
        {
            hit = true;
            break;
        }
    }
    assert!(hit, "index stat race never surfaced a stat IoError");

    // List (count_sampler_tree over a bank subdir).
    let sample_dir = root.join("library");
    let list_bank = sample_dir.join("bank");
    write_many_files(&list_bank, 6_000);
    let list_global = global_with_sample_dir(sample_dir);
    let mut hit = false;
    for delay in [2_u64, 5, 10, 25] {
        std::fs::write(list_bank.join("zzzz.wav"), b"last").unwrap();
        delete_file_after(list_bank.join("zzzz.wav"), delay);
        let report = execute_cli_subcommand(
            &list_global,
            Subcommand::Sampler(SamplerSubcommand::List {
                filter: None,
                format_json: false,
            }),
        );
        if report.exit_code == SilverWaveExitCode::IoError
            && report.stderr_text.contains("Failed to stat sample file")
        {
            hit = true;
            break;
        }
    }
    assert!(hit, "list stat race never surfaced a stat IoError");

    // Import (copy_sampler_tree).
    let source = root.join("import-source");
    write_many_files(&source, 6_000);
    let import_global = global_with_sample_dir(root.join("import-library"));
    let mut hit = false;
    for delay in [10_u64, 30, 60, 120] {
        std::fs::write(source.join("zzzz.wav"), b"last").unwrap();
        delete_file_after(source.join("zzzz.wav"), delay);
        let report = execute_cli_subcommand(
            &import_global,
            Subcommand::Sampler(SamplerSubcommand::Import {
                source: source.to_string_lossy().to_string(),
                bank_name: Some("raced".to_string()),
                convert_flac: false,
            }),
        );
        if report.exit_code == SilverWaveExitCode::IoError
            && report.stderr_text.contains("Failed to stat sample file")
        {
            hit = true;
            break;
        }
    }
    assert!(hit, "import stat race never surfaced a stat IoError");

    let _ = std::fs::remove_dir_all(&root);
}

// ----------------------------------------------------------------------------
// Import / copy error arms and pack write failures.
// ----------------------------------------------------------------------------
#[test]
fn import_blocked_destinations_are_io_errors() {
    let root = unique_root("import-blocked");
    let source_dir = root.join("srcbank");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::write(source_dir.join("kick.wav"), b"kick").unwrap();
    let source_file = root.join("ride.wav");
    std::fs::write(&source_file, b"ride").unwrap();

    // sample_dir itself is a regular file -> creating it fails.
    let blocker = root.join("library-file");
    std::fs::write(&blocker, b"x").unwrap();
    let dest_root_blocked = execute_cli_subcommand(
        &global_with_sample_dir(blocker.clone()),
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_dir.to_string_lossy().to_string(),
            bank_name: Some("bank".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(
        dest_root_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{dest_root_blocked:?}"
    );
    assert!(
        dest_root_blocked
            .stderr_text
            .contains("Failed to create sample directory"),
        "{dest_root_blocked:?}"
    );

    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let global = global_with_sample_dir(sample_dir.clone());

    // <sample_dir>/<bank> is a file -> copy create dest fails (dir import).
    std::fs::write(sample_dir.join("bankfile"), b"x").unwrap();
    let dir_dest_blocked = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_dir.to_string_lossy().to_string(),
            bank_name: Some("bankfile".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(
        dir_dest_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{dir_dest_blocked:?}"
    );
    assert!(
        dir_dest_blocked
            .stderr_text
            .contains("Failed to create sample directory"),
        "{dir_dest_blocked:?}"
    );

    // Same blocker for the single-file import create-dest arm.
    let file_dest_blocked = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_file.to_string_lossy().to_string(),
            bank_name: Some("bankfile".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(
        file_dest_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{file_dest_blocked:?}"
    );
    assert!(
        file_dest_blocked
            .stderr_text
            .contains("Failed to create sample directory"),
        "{file_dest_blocked:?}"
    );

    // Destination file path pre-created as a directory (single-file copy).
    std::fs::create_dir_all(sample_dir.join("bankdir/ride.wav")).unwrap();
    let file_copy_blocked = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_file.to_string_lossy().to_string(),
            bank_name: Some("bankdir".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(
        file_copy_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{file_copy_blocked:?}"
    );
    assert!(
        file_copy_blocked
            .stderr_text
            .contains("Failed to copy sample file"),
        "{file_copy_blocked:?}"
    );

    // Destination file path pre-created as a directory (tree copy).
    std::fs::create_dir_all(sample_dir.join("treedir/kick.wav")).unwrap();
    let tree_copy_blocked = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_dir.to_string_lossy().to_string(),
            bank_name: Some("treedir".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(
        tree_copy_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{tree_copy_blocked:?}"
    );
    assert!(
        tree_copy_blocked
            .stderr_text
            .contains("Failed to copy sample file"),
        "{tree_copy_blocked:?}"
    );

    // Importing a directory with no explicit bank name derives it from the
    // source directory name.
    let derived = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_dir.to_string_lossy().to_string(),
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(
        derived.exit_code,
        SilverWaveExitCode::Success,
        "{derived:?}"
    );
    assert!(
        derived.stdout_text.contains("\"bank\":\"srcbank\""),
        "{derived:?}"
    );
    assert!(sample_dir.join("srcbank/kick.wav").exists());

    // samples.lock.json pre-created as a directory: the copy succeeds but
    // writing the manifest at the end of import fails.
    let manifest_blocked_lib = root.join("manifest-library");
    std::fs::create_dir_all(manifest_blocked_lib.join("samples.lock.json")).unwrap();
    let manifest_blocked = execute_cli_subcommand(
        &global_with_sample_dir(manifest_blocked_lib),
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_dir.to_string_lossy().to_string(),
            bank_name: Some("mbank".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(
        manifest_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{manifest_blocked:?}"
    );
    assert!(
        manifest_blocked.stderr_text.contains("Failed to write"),
        "{manifest_blocked:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(windows)]
#[test]
fn import_acl_denied_subdir_junction_skip_and_root_bank_name() {
    let root = unique_root("import-acl-junction");
    let source = root.join("source");
    let locked_sub = source.join("lockedsub");
    std::fs::create_dir_all(&locked_sub).unwrap();
    std::fs::write(source.join("top.wav"), b"top").unwrap();
    std::fs::write(locked_sub.join("inner.wav"), b"inner").unwrap();
    let sample_dir = root.join("library");
    let global = global_with_sample_dir(sample_dir.clone());

    let who = deny_read(&locked_sub);
    let denied = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source.to_string_lossy().to_string(),
            bank_name: Some("deniedbank".to_string()),
            convert_flac: false,
        }),
    );
    restore_read(&locked_sub, &who);
    assert_eq!(denied.exit_code, SilverWaveExitCode::IoError, "{denied:?}");
    assert!(
        denied
            .stderr_text
            .contains("Failed to read sample directory"),
        "{denied:?}"
    );

    // Junctions inside the source tree are skipped by copy_sampler_tree.
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("other.wav"), b"other").unwrap();
    make_junction(&source.join("linkdir"), &outside);
    let imported = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source.to_string_lossy().to_string(),
            bank_name: Some("linkedbank".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(
        imported.exit_code,
        SilverWaveExitCode::Success,
        "{imported:?}"
    );
    assert!(imported.stdout_text.contains("\"files\":2"), "{imported:?}");
    assert!(sample_dir.join("linkedbank/top.wav").exists());
    assert!(sample_dir.join("linkedbank/lockedsub/inner.wav").exists());
    assert!(!sample_dir.join("linkedbank/other.wav").exists());

    // Drive-root source with no bank name cannot resolve a bank name.
    let root_import = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: "C:\\".to_string(),
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(
        root_import.exit_code,
        SilverWaveExitCode::UsageError,
        "{root_import:?}"
    );
    assert!(
        root_import
            .stderr_text
            .contains("could not resolve a bank name"),
        "{root_import:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pack_and_index_output_paths_that_are_directories_fail() {
    let root = unique_root("dir-outputs");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::write(bank.join("kick.wav"), b"kick").unwrap();
    let global = GlobalOptions::default();

    let out_dir = root.join("index-out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let indexed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank.clone(),
            output: out_dir.clone(),
        }),
    );
    assert_eq!(
        indexed.exit_code,
        SilverWaveExitCode::IoError,
        "{indexed:?}"
    );
    assert!(
        indexed.stderr_text.contains("Failed to write"),
        "{indexed:?}"
    );

    let pack_dir = root.join("pack-out");
    std::fs::create_dir_all(&pack_dir).unwrap();
    let packed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Pack {
            dir: bank.clone(),
            output: pack_dir.clone(),
        }),
    );
    assert_eq!(packed.exit_code, SilverWaveExitCode::IoError, "{packed:?}");
    assert!(packed.stderr_text.contains("Failed to write"), "{packed:?}");

    // Output with no parent component (filesystem root) skips parent creation
    // and fails at the write itself.
    let root_output = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank.clone(),
            output: PathBuf::from("/"),
        }),
    );
    assert_eq!(
        root_output.exit_code,
        SilverWaveExitCode::IoError,
        "{root_output:?}"
    );
    assert!(
        root_output.stderr_text.contains("Failed to write"),
        "{root_output:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pack_read_race_is_reported_without_panicking() {
    // Opportunistic: deleting the sorted-last file at varying delays may land
    // in the pack re-read pass, the earlier collect pass, or before listing.
    // Every outcome must be a clean Success/IoError report, never a panic.
    let root = unique_root("pack-race");
    let bank = root.join("bank");
    write_many_files(&bank, 3_000);
    let global = GlobalOptions::default();
    for (attempt, delay) in [20_u64, 40, 70, 110].iter().enumerate() {
        std::fs::write(bank.join("zzzz.wav"), b"last").unwrap();
        delete_file_after(bank.join("zzzz.wav"), *delay);
        let report = execute_cli_subcommand(
            &global,
            Subcommand::Sampler(SamplerSubcommand::Pack {
                dir: bank.clone(),
                output: root.join(format!("race-{attempt}.swpack")),
            }),
        );
        assert!(
            report.exit_code == SilverWaveExitCode::Success
                || report.exit_code == SilverWaveExitCode::IoError,
            "{report:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

// ----------------------------------------------------------------------------
// Plugin bundler: JSON escaping of free-form target triples, blocked
// intermediate paths, metadata/manifest write failures.
// ----------------------------------------------------------------------------
fn bundler_args(
    format: &str,
    out_dir: PathBuf,
    target_triple: &str,
    validate: bool,
) -> PluginBundlerArgs {
    PluginBundlerArgs {
        format: format.to_string(),
        target_triple: target_triple.to_string(),
        release: false,
        out_dir,
        install_user: false,
        sign_identity: None,
        validate,
    }
}

#[test]
fn plugin_bundler_escapes_target_triple_and_skips_validation() {
    let root = unique_root("bundler-escape");
    let global = GlobalOptions::default();
    let out_dir = root.join("out");
    let triple = "x\"y\nz\rw\tv\\u\u{1}";
    let report = execute_cli_subcommand(
        &global,
        Subcommand::PluginBundler(bundler_args("vst3", out_dir.clone(), triple, false)),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"validated\":false"),
        "{report:?}"
    );
    for escaped in ["\\\"", "\\n", "\\r", "\\t", "\\\\", "\\u0001"] {
        assert!(
            report.stdout_text.contains(escaped),
            "missing {escaped:?} in {report:?}"
        );
    }
    let manifest = std::fs::read_to_string(out_dir.join("bundle-manifest.json")).unwrap();
    assert!(manifest.contains("\\u0001"), "{manifest}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn plugin_bundler_blocked_paths_are_io_errors() {
    let root = unique_root("bundler-blocked");
    let global = GlobalOptions::default();

    // Contents pre-created as a file: creating an entry parent directory fails.
    let out1 = root.join("out1");
    std::fs::create_dir_all(out1.join("SilverWave.vst3")).unwrap();
    std::fs::write(out1.join("SilverWave.vst3/Contents"), b"x").unwrap();
    let parent_blocked = execute_cli_subcommand(
        &global,
        Subcommand::PluginBundler(bundler_args("vst3", out1, "x86_64-test", false)),
    );
    assert_eq!(
        parent_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{parent_blocked:?}"
    );
    assert!(
        parent_blocked
            .stderr_text
            .contains("Failed to create plugin bundle directory"),
        "{parent_blocked:?}"
    );

    // moduleinfo.json pre-created as a directory: writing metadata fails.
    let out2 = root.join("out2");
    std::fs::create_dir_all(out2.join("SilverWave.vst3/Contents/Resources/moduleinfo.json"))
        .unwrap();
    let metadata_blocked = execute_cli_subcommand(
        &global,
        Subcommand::PluginBundler(bundler_args("vst3", out2, "x86_64-test", false)),
    );
    assert_eq!(
        metadata_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{metadata_blocked:?}"
    );
    assert!(
        metadata_blocked
            .stderr_text
            .contains("Failed to write plugin metadata"),
        "{metadata_blocked:?}"
    );

    // bundle-manifest.json pre-created as a directory: manifest write fails.
    let out3 = root.join("out3");
    std::fs::create_dir_all(out3.join("bundle-manifest.json")).unwrap();
    let manifest_blocked = execute_cli_subcommand(
        &global,
        Subcommand::PluginBundler(bundler_args("clap", out3, "x86_64-test", false)),
    );
    assert_eq!(
        manifest_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{manifest_blocked:?}"
    );
    assert!(
        manifest_blocked
            .stderr_text
            .contains("Failed to write plugin bundle manifest"),
        "{manifest_blocked:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn plugin_bundler_validation_delete_race_is_reported_without_panicking() {
    // Opportunistic: a polling deleter may remove moduleinfo.json between
    // the bundler writing it and the validate pass reading it. The result
    // must be a clean Success or validation DataError, never a panic.
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = unique_root("bundler-validate-race");
    let global = GlobalOptions::default();
    for attempt in 0..6 {
        let out_dir = root.join(format!("out{attempt}"));
        let moduleinfo = out_dir.join("SilverWave.vst3/Contents/Resources/moduleinfo.json");
        let stop = Arc::new(AtomicBool::new(false));
        let deleter = {
            let stop = Arc::clone(&stop);
            let moduleinfo = moduleinfo.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    if moduleinfo.exists() {
                        let _ = std::fs::remove_file(&moduleinfo);
                    }
                    std::thread::sleep(std::time::Duration::from_micros(100));
                }
            })
        };
        let report = execute_cli_subcommand(
            &global,
            Subcommand::PluginBundler(bundler_args("vst3", out_dir, "x86_64-test", true)),
        );
        stop.store(true, Ordering::SeqCst);
        let _ = deleter.join();
        assert!(
            report.exit_code == SilverWaveExitCode::Success
                || report.exit_code == SilverWaveExitCode::DataError,
            "{report:?}"
        );
        if report.exit_code == SilverWaveExitCode::DataError {
            assert!(
                report
                    .stderr_text
                    .contains("Plugin bundle validation failed"),
                "{report:?}"
            );
            break;
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

// ----------------------------------------------------------------------------
// Daemon status pid-file directory, MCP stdio reader, positional args.
// ----------------------------------------------------------------------------
#[test]
fn daemon_status_pid_file_directory_is_io_error() {
    let root = unique_root("daemon-piddir");
    let pid_dir = root.join("pidfile-dir");
    std::fs::create_dir_all(&pid_dir).unwrap();
    // Use a known-closed endpoint (not the default 8765, which unrelated
    // local services may occupy): status must fall back to the pid file.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed: std::net::SocketAddr = probe.local_addr().unwrap();
    drop(probe);
    let report = execute_cli_subcommand(
        &GlobalOptions::default(),
        Subcommand::Daemon(DaemonArgs {
            socket: root.join("silverwave.sock"),
            listen_tcp: Some(closed),
            pid_file: pid_dir,
            foreground: false,
            realtime_priority: 0,
            lock_memory: false,
            watchdog_timeout_ms: 5000,
            stop: false,
            status: true,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to read pid file"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

struct FailingReader;

impl std::io::Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "simulated stdin failure",
        ))
    }
}

#[test]
fn mcp_stdio_reader_handles_blank_ping_and_malformed_lines() {
    let input = concat!(
        "\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
        "not json\n",
        "{}\n",
        "\n"
    );
    let report = run_mcp_stdio_with_reader(
        &silverwave_mcp::McpCliArgs::default(),
        &mut std::io::Cursor::new(input.as_bytes()),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    let lines: Vec<&str> = report.stdout_text.lines().collect();
    assert_eq!(lines.len(), 3, "{report:?}");
    assert!(lines[0].contains("\"result\":{}"), "{report:?}");
    assert!(lines[1].contains("-32700"), "{report:?}");
    assert!(lines[2].contains("-32600"), "{report:?}");
}

#[test]
fn mcp_stdio_reader_failure_is_io_error() {
    let report = run_mcp_stdio_with_reader(
        &silverwave_mcp::McpCliArgs::default(),
        &mut std::io::BufReader::new(FailingReader),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to read MCP stdin"),
        "{report:?}"
    );
}

#[test]
fn mcp_stdio_binary_answers_piped_requests() {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_silverwave-cli"))
        .args(["mcp"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}}"
        )
        .unwrap();
        writeln!(stdin).unwrap();
        writeln!(stdin, "bogus").unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("\"id\":9"), "{stdout}");
    assert!(stdout.contains("\"result\":{}"), "{stdout}");
    assert!(stdout.contains("-32700"), "{stdout}");
}

#[test]
fn sampler_import_positional_and_flag_only_forms() {
    let parse = |args: &[&str]| -> Subcommand {
        match parse_cli_args(args.iter().map(|s| (*s).to_string()).collect()).unwrap() {
            CliParseResult::Run(_, sub) => *sub,
            other => panic!("expected runnable subcommand, got {other:?}"),
        }
    };

    let Subcommand::Sampler(SamplerSubcommand::Import { source, .. }) =
        parse(&["sampler", "import", "localdir"])
    else {
        panic!("expected sampler import");
    };
    assert_eq!(source, "localdir");

    let Subcommand::Sampler(SamplerSubcommand::Import {
        source,
        convert_flac,
        ..
    }) = parse(&["sampler", "import", "--convert-flac"])
    else {
        panic!("expected sampler import");
    };
    assert_eq!(source, "");
    assert!(convert_flac);

    let Subcommand::Sampler(SamplerSubcommand::Import { source, .. }) =
        parse(&["sampler", "import"])
    else {
        panic!("expected sampler import");
    };
    assert_eq!(source, "");

    let Subcommand::Sampler(SamplerSubcommand::Import { source, .. }) =
        parse(&["samples", "import", "pos2"])
    else {
        panic!("expected sampler import alias");
    };
    assert_eq!(source, "pos2");
}
