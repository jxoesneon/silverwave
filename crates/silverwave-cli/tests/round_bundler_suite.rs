//! Round tests for `bundler::execute_plugin_bundler` with
//! `SILVERWAVE_SKIP_CARGO_BUILD=1` (except the bogus-target case, which
//! asserts the cargo-failure -> DataError path). Env-mutating tests are
//! serialized with a mutex because env vars are process-global.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use silverwave_cli::bundler::execute_plugin_bundler;
#[cfg(windows)]
use silverwave_cli::bundler::{find_plugin_artifact, workspace_root};
use silverwave_cli::{PluginBundlerArgs, SilverWaveExitCode};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);
const SKIP_ENV: &str = "SILVERWAVE_SKIP_CARGO_BUILD";

fn lock_env() -> MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn set_env(key: &str, value: &str) -> Option<OsString> {
    let old = std::env::var_os(key);
    // SAFETY: tests in this binary that mutate env hold ENV_LOCK.
    unsafe {
        std::env::set_var(key, value);
    }
    old
}

fn restore_env(key: &str, old: Option<OsString>) {
    unsafe {
        match old {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
}

fn fresh_root(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root =
        std::env::temp_dir().join(format!("sw-bundler-round-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn make_args(format: &str, out_dir: PathBuf, validate: bool) -> PluginBundlerArgs {
    PluginBundlerArgs {
        format: format.to_string(),
        target_triple: String::new(),
        release: false,
        out_dir,
        install_user: false,
        sign_identity: None,
        validate,
    }
}

#[test]
fn bundler_vst3_trees_moduleinfo_and_validate() {
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "1");
    let root = fresh_root("vst3");
    let out_dir = root.join("out");
    let mut args = make_args("VST3", out_dir.clone(), true);
    args.target_triple = "x86_64-pc-windows-msvc".to_string();
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report
            .stdout_text
            .contains("\"bundled\":[\"SilverWave.vst3\"]"),
        "{report:?}"
    );
    assert!(
        report.stdout_text.contains("\"validated\":true"),
        "{report:?}"
    );
    assert!(
        report.stdout_text.contains("\"signed\":false"),
        "{report:?}"
    );
    assert!(
        report.stdout_text.contains("\"installed\":false"),
        "{report:?}"
    );
    let bundle = out_dir.join("SilverWave.vst3");
    assert!(bundle.is_dir());
    let moduleinfo = bundle.join("Contents/Resources/moduleinfo.json");
    let text = std::fs::read_to_string(&moduleinfo).unwrap();
    assert!(text.contains("8F4B9A206C1E4D3A9B127E5F0A3C1101"), "{text}");
    assert!(bundle.join("Contents/Info.plist").is_file());
    assert!(out_dir.join("bundle-manifest.json").is_file());
    assert!(!out_dir.join("SilverWave.clap").exists());
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_all_formats() {
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "1");
    let root = fresh_root("all");
    let out_dir = root.join("out");
    let args = make_args("all", out_dir.clone(), true);
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(report.stdout_text.contains("SilverWave.vst3"), "{report:?}");
    assert!(report.stdout_text.contains("SilverWave.clap"), "{report:?}");
    assert!(out_dir.join("SilverWave.vst3").is_dir());
    assert!(out_dir.join("SilverWave.clap").is_dir());
    assert!(
        out_dir
            .join("SilverWave.clap/Contents/Info.plist")
            .is_file()
    );
    let manifest = std::fs::read_to_string(out_dir.join("bundle-manifest.json")).unwrap();
    assert!(manifest.contains("\"format\":\"all\""), "{manifest}");
    assert!(manifest.contains("SilverWave.vst3"), "{manifest}");
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_bad_format_is_usage_error() {
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "1");
    let root = fresh_root("badfmt");
    let args = make_args("ladspa", root.join("out"), false);
    let report = execute_plugin_bundler(&args);
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::UsageError,
        "{report:?}"
    );
    assert!(report.stderr_text.contains("vst3|clap|all"), "{report:?}");
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_bogus_target_triple_without_skip_is_data_error() {
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "0");
    let root = fresh_root("bogus");
    let bogus_triple = if cfg!(target_os = "windows") {
        "x86_64-pc-windows-bogusenv"
    } else if cfg!(target_os = "macos") {
        "x86_64-apple-darwin-bogusenv"
    } else {
        "x86_64-unknown-linux-bogusenv"
    };
    let mut args = make_args("vst3", root.join("out"), false);
    args.target_triple = bogus_triple.to_string();
    let report = execute_plugin_bundler(&args);
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::DataError,
        "{report:?}"
    );
    assert!(report.stderr_text.contains("cargo build"), "{report:?}");
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_install_user_copies_bundle_tree() {
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("install");
    let fake_home = root.join("home");
    std::fs::create_dir_all(&fake_home).unwrap();

    #[cfg(target_os = "windows")]
    let (env_key, expected_bundle) = ("LOCALAPPDATA", fake_home.join("VST3/SilverWave.vst3"));
    #[cfg(target_os = "macos")]
    let (env_key, expected_bundle) = (
        "HOME",
        fake_home.join("Library/Audio/Plug-Ins/VST3/SilverWave.vst3"),
    );
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let (env_key, expected_bundle) = ("HOME", fake_home.join(".vst3/SilverWave.vst3"));

    let old_home = set_env(env_key, fake_home.to_string_lossy().as_ref());
    let out_dir = root.join("out");
    let mut args = make_args("vst3", out_dir.clone(), true);
    args.install_user = true;
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"installed\":true"),
        "{report:?}"
    );
    assert!(report.stdout_text.contains("install_paths"), "{report:?}");
    let installed_moduleinfo = expected_bundle.join("Contents/Resources/moduleinfo.json");
    assert!(
        installed_moduleinfo.is_file(),
        "expected {installed_moduleinfo:?}"
    );
    let text = std::fs::read_to_string(&installed_moduleinfo).unwrap();
    assert!(text.contains("8F4B9A206C1E4D3A9B127E5F0A3C1101"), "{text}");
    assert!(out_dir.join("SilverWave.vst3").is_dir());
    restore_env(env_key, old_home);
    restore_env(SKIP_ENV, old_skip);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_signing_never_fake_succeeds() {
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "1");
    let root = fresh_root("sign");
    let mut args = make_args("vst3", root.join("out"), false);
    // 40-hex-char bogus thumbprint / identity.
    args.sign_identity = Some("DEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEF".to_string());
    let report = execute_plugin_bundler(&args);
    match report.exit_code {
        SilverWaveExitCode::Success => {
            assert!(
                report.stdout_text.contains("\"signed\":true"),
                "success must mean truly signed: {report:?}"
            );
        }
        SilverWaveExitCode::ServiceUnavailable => {
            let lower = report.stderr_text.to_lowercase();
            assert!(lower.contains("sign"), "{report:?}");
            assert!(
                !report.stdout_text.contains("\"signed\":true"),
                "{report:?}"
            );
        }
        other => panic!("unexpected signing report: {other:?} {report:?}"),
    }
    #[cfg(target_os = "linux")]
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
}

/// True when a previously built plugin artifact exists under the real
/// workspace target dir (the search paths are `target/<profile>/...`
/// relative to the workspace root and do not honor CARGO_TARGET_DIR).
/// Copy-stage tests skip gracefully when no artifact was ever built.
/// Windows-only: its callers are the Windows copy/signing tests below.
#[cfg(windows)]
fn workspace_artifact_present() -> bool {
    let deps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/deps");
    let Ok(read) = std::fs::read_dir(&deps) else {
        return false;
    };
    read.filter_map(Result::ok).any(|entry| {
        let path = entry.path();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        path.is_file()
            && name.contains("silverwave_plugin")
            && matches!(ext.as_str(), "rlib" | "so" | "dll" | "dylib" | "a")
    })
}

#[test]
fn bundler_format_case_and_whitespace_variants() {
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "1");
    let root = fresh_root("fmtcase");
    // Whitespace + upper case still select both bundles.
    let out_all = root.join("out-all");
    let report = execute_plugin_bundler(&make_args(" ALL ", out_all.clone(), false));
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"format\":\"all\""),
        "{report:?}"
    );
    assert!(out_all.join("SilverWave.vst3").is_dir());
    assert!(out_all.join("SilverWave.clap").is_dir());
    // Mixed case selects exactly one.
    let out_clap = root.join("out-clap");
    let report = execute_plugin_bundler(&make_args("ClAp", out_clap.clone(), false));
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"format\":\"clap\""),
        "{report:?}"
    );
    assert!(out_clap.join("SilverWave.clap").is_dir());
    assert!(!out_clap.join("SilverWave.vst3").exists());
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "windows")]
#[test]
fn bundler_skip_copy_stage_failures_are_io_errors() {
    if !workspace_artifact_present() {
        return;
    }
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "1");
    // Dest path pre-created as a directory: fs::copy onto it fails.
    let root = fresh_root("copydestdir");
    let out_dir = root.join("out");
    let dest_dir = out_dir.join("SilverWave.clap/Contents/x86_64-win/SilverWave.clap");
    std::fs::create_dir_all(&dest_dir).unwrap();
    let mut args = make_args("clap", out_dir, false);
    args.target_triple = "x86_64-pc-windows-msvc".to_string();
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to copy plugin binary"),
        "{report:?}"
    );
    // Dest parent blocked by a regular file: mkdir of the parent fails.
    // (The x86_64-win directory is not a CLAP layout entry, so the
    // bundle-tree step cannot trip over the blocker first.)
    let root2 = fresh_root("copyparentfile");
    let out_dir2 = root2.join("out");
    let blocker = out_dir2.join("SilverWave.clap/Contents/x86_64-win");
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, b"file").unwrap();
    let mut args = make_args("clap", out_dir2, false);
    args.target_triple = "x86_64-pc-windows-msvc".to_string();
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to create plugin bundle directory"),
        "{report:?}"
    );
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

#[cfg(target_os = "windows")]
#[test]
fn bundler_install_user_failure_when_root_blocked_by_file() {
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("installblocked");
    let fake_local = root.join("localappdata");
    std::fs::create_dir_all(&fake_local).unwrap();
    // A regular file where the VST3 install parent directory must go.
    std::fs::write(fake_local.join("VST3"), b"file").unwrap();
    let old_home = set_env("LOCALAPPDATA", fake_local.to_string_lossy().as_ref());
    let mut args = make_args("vst3", root.join("out"), false);
    args.install_user = true;
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to install plugin bundle"),
        "{report:?}"
    );
    restore_env("LOCALAPPDATA", old_home);
    restore_env(SKIP_ENV, old_skip);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "windows")]
#[test]
fn bundler_nonskip_shorthand_triple_builds_and_copies() {
    if !workspace_artifact_present() {
        return;
    }
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "0");
    let root = fresh_root("nonskip");
    let out_dir = root.join("out");
    let mut args = make_args("vst3", out_dir.clone(), true);
    // Shorthand host triple: no --target flag, host build + host copy.
    args.target_triple = "x86_64".to_string();
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"validated\":true"),
        "{report:?}"
    );
    let binary = out_dir.join("SilverWave.vst3/Contents/x86_64-win/SilverWave.vst3");
    assert!(binary.is_file(), "{binary:?}");
    assert!(std::fs::metadata(&binary).unwrap().len() > 0);
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "windows")]
#[test]
fn bundler_nonskip_copy_stage_failures_are_io_errors() {
    if !workspace_artifact_present() {
        return;
    }
    let _guard = lock_env();
    let old = set_env(SKIP_ENV, "0");
    // Dest directory: copy fails after a successful (incremental) build.
    let root = fresh_root("nonskipcpy");
    let out_dir = root.join("out");
    std::fs::create_dir_all(out_dir.join("SilverWave.clap/Contents/x86_64-win/SilverWave.clap"))
        .unwrap();
    let mut args = make_args("clap", out_dir.clone(), false);
    args.target_triple = "x86_64".to_string();
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to copy plugin binary"),
        "{report:?}"
    );
    // Dest parent blocked by a file.
    let root2 = fresh_root("nonskippar");
    let out_dir2 = root2.join("out");
    let blocker = out_dir2.join("SilverWave.clap/Contents/x86_64-win");
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, b"file").unwrap();
    let mut args = make_args("clap", out_dir2, false);
    args.target_triple = "x86_64".to_string();
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to create plugin bundle directory"),
        "{report:?}"
    );
    restore_env(SKIP_ENV, old);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

/// Compiles a fake `signtool.exe` with gcc when available and prepends
/// its directory to PATH. Caller holds ENV_LOCK and must restore via
/// the returned old PATH (see bundler.rs unit tests for the same trick).
#[cfg(target_os = "windows")]
fn install_fake_signtool(
    exit_code: i32,
    message: &str,
    root: &std::path::Path,
) -> Option<OsString> {
    let dir = root.join("fakebin");
    std::fs::create_dir_all(&dir).ok()?;
    let src = dir.join("signtool.c");
    let exe = dir.join("signtool.exe");
    let code = format!(
        "#include <stdio.h>\nint main(void){{ fprintf(stderr, \"{message}\"); return {exit_code}; }}\n"
    );
    std::fs::write(&src, code).ok()?;
    let compiled = std::process::Command::new("gcc")
        .arg("-o")
        .arg(&exe)
        .arg(&src)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !compiled || !exe.is_file() {
        return None;
    }
    let old_path = std::env::var_os("PATH");
    let mut new_path = dir.as_os_str().to_owned();
    if let Some(old) = &old_path {
        new_path.push(";");
        new_path.push(old);
    }
    // SAFETY: caller holds ENV_LOCK for the whole test.
    unsafe {
        std::env::set_var("PATH", &new_path);
    }
    Some(old_path.unwrap_or_default())
}

#[cfg(target_os = "windows")]
#[test]
fn bundler_signing_with_fake_tool_success_and_failure() {
    if !workspace_artifact_present() {
        return;
    }
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("signfake");
    let Some(old_path) = install_fake_signtool(0, "", &root) else {
        restore_env(SKIP_ENV, old_skip);
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let mut args = make_args("vst3", root.join("out-ok"), false);
    args.target_triple = "x86_64-pc-windows-msvc".to_string();
    args.sign_identity = Some("DEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEF".to_string());
    let report = execute_plugin_bundler(&args);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"signed\":true"),
        "fake tool exited 0, so signed=true is the real tool outcome: {report:?}"
    );
    // Swap in a failing tool: must be exit 69, never fake success.
    let Some(old_path2) = install_fake_signtool(7, "bogus thumbprint", &root) else {
        restore_env("PATH", Some(old_path));
        restore_env(SKIP_ENV, old_skip);
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let _ = old_path2;
    let mut args = make_args("vst3", root.join("out-fail"), false);
    args.target_triple = "x86_64-pc-windows-msvc".to_string();
    args.sign_identity = Some("DEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEF".to_string());
    let report = execute_plugin_bundler(&args);
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{report:?}"
    );
    assert!(report.stderr_text.contains("signtool failed"), "{report:?}");
    assert!(
        report.stderr_text.contains("bogus thumbprint"),
        "{report:?}"
    );
    // Restore the genuine PATH captured before the first fake install:
    // install_fake_signtool captured the already-faked PATH the second
    // time, so restore from the first capture.
    restore_env("PATH", Some(old_path));
    restore_env(SKIP_ENV, old_skip);
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Missing-artifact arms: a succeeding cargo build (fake cargo on PATH)
// with no artifact under the release profile, and the skipped-build
// no-artifact case reporting `"binary":null`.
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn install_fake_cargo(root: &std::path::Path) -> Option<OsString> {
    let dir = root.join("fakebin");
    std::fs::create_dir_all(&dir).ok()?;
    let src = dir.join("cargo.c");
    let exe = dir.join("cargo.exe");
    std::fs::write(&src, "int main(void) { return 0; }\n").ok()?;
    let compiled = std::process::Command::new("gcc")
        .arg("-o")
        .arg(&exe)
        .arg(&src)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !compiled || !exe.is_file() {
        return None;
    }
    let old_path = std::env::var_os("PATH");
    let mut new_path = dir.as_os_str().to_owned();
    if let Some(old) = &old_path {
        new_path.push(";");
        new_path.push(old);
    }
    // SAFETY: caller holds ENV_LOCK for the whole test.
    unsafe {
        std::env::set_var("PATH", &new_path);
    }
    Some(old_path.unwrap_or_default())
}

#[cfg(target_os = "windows")]
#[test]
fn bundler_missing_artifact_after_successful_build_is_data_error() {
    let triple = "sparc64-unknown-linux-gnu";
    if find_plugin_artifact(&workspace_root(), triple, true).is_some() {
        return;
    }
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "0");
    let root = fresh_root("noartifact");
    let Some(old_path) = install_fake_cargo(&root) else {
        restore_env(SKIP_ENV, old_skip);
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let mut args = make_args("vst3", root.join("out"), false);
    args.target_triple = triple.to_string();
    args.release = true;
    let report = execute_plugin_bundler(&args);
    restore_env("PATH", Some(old_path));
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::DataError,
        "{report:?}"
    );
    assert!(
        report
            .stderr_text
            .contains("plugin binary artifact not found"),
        "{report:?}"
    );
    assert!(report.stderr_text.contains("release"), "{report:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "windows")]
#[test]
fn bundler_skipped_build_without_artifact_reports_null_binary() {
    let triple = "sparc64-unknown-linux-gnu";
    if find_plugin_artifact(&workspace_root(), triple, true).is_some() {
        return;
    }
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("nullbinary");
    let out_dir = root.join("out");
    let mut args = make_args("vst3", out_dir.clone(), false);
    args.target_triple = triple.to_string();
    args.release = true;
    let report = execute_plugin_bundler(&args);
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(report.stdout_text.contains("\"binary\":null"), "{report:?}");
    let manifest = std::fs::read_to_string(out_dir.join("bundle-manifest.json")).unwrap();
    assert!(manifest.contains("\"binary\":null"), "{manifest}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_cargo_spawn_failure_is_data_error() {
    let _guard = lock_env();
    let root = fresh_root("nocargo");
    let empty_bin = root.join("empty-bin");
    std::fs::create_dir_all(&empty_bin).unwrap();
    let old_path = std::env::var_os("PATH");
    let old_skip = set_env(SKIP_ENV, "0");
    // SAFETY: caller holds ENV_LOCK for the whole test.
    unsafe {
        std::env::set_var("PATH", &empty_bin);
    }
    let mut args = make_args("vst3", root.join("out"), false);
    args.target_triple = "x86_64".to_string();
    let report = execute_plugin_bundler(&args);
    restore_env("PATH", old_path);
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::DataError,
        "{report:?}"
    );
    assert!(
        report.stderr_text.contains("failed to run cargo build"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
