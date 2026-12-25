//! Coverage tests for lines reported uncovered by the Ubuntu CI run in
//! `bundler.rs`, `cli.rs`, and `sampler_net.rs`.
//!
//! The bundler tests use a rustc-compiled fake `cargo`/`rustup` (and, on
//! Windows/macOS, fake `signtool`/`codesign`) prepended to `PATH`, plus a
//! fake plugin artifact written under the workspace `target/` tree that
//! `find_plugin_artifact` searches, so no real cargo build is spawned.
//! All env-mutating tests hold one mutex: env vars are process-global
//! and cargo runs this test binary as a single process.
//!
//! Lines intentionally not exercised here (unreachable by construction
//! or platform, documented in the task report): `bundler.rs:382`
//! (`read_dir` children always have a file name), `bundler.rs:732`
//! (`signed = true`; the non-Windows/macOS `sign_binaries` stub always
//! errors), `bundler.rs:439` is exercised on Linux below, `cli.rs:420`
//! and `cli.rs:423` (`connect_timeout` rejects the zero duration that
//! is the only documented `set_*_timeout` failure before those calls,
//! and every other duration saturates), `cli.rs:1723` (root bank-name
//! fallback; reachable only through Windows junction `..` semantics,
//! see `parity_gate_cli_suite`), and `sampler_net.rs:371`
//! (`std::fs::File::flush` is a no-op that always returns `Ok`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use silverwave_cli::bundler::{
    execute_plugin_bundler, find_plugin_artifact, installed_target_available, workspace_root,
};
use silverwave_cli::sampler_net::FetchError;
use silverwave_cli::{
    GlobalOptions, PluginBundlerArgs, SamplerSubcommand, SilverWaveExitCode, Subcommand,
    execute_cli_subcommand,
};

#[cfg(unix)]
use silverwave_cli::{collect_sampler_tree, collect_sampler_wav_files, count_sampler_tree};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);
const SKIP_ENV: &str = "SILVERWAVE_SKIP_CARGO_BUILD";
/// A full triple whose bundle binary path is platform-independent
/// (`Contents/x86_64-win/...`) and whose CLAP parent directory is not a
/// bundle-layout entry, so copy-stage failures can be staged without
/// tripping the earlier bundle-tree creation step.
const WINDOWS_TRIPLE: &str = "x86_64-pc-windows-msvc";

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

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn clear_env(key: &str) -> Option<OsString> {
    let old = std::env::var_os(key);
    // SAFETY: tests in this binary that mutate env hold ENV_LOCK.
    unsafe {
        std::env::remove_var(key);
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
    let root = std::env::temp_dir().join(format!("sw-uncovered-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[cfg(unix)]
fn write_wav16(path: &Path, samples: &[i16]) {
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
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&44_100u32.to_le_bytes());
    out.extend_from_slice(&88_200u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, out).unwrap();
}

fn global_with_sample_dir(sample_dir: PathBuf) -> GlobalOptions {
    GlobalOptions {
        sample_dir,
        ..GlobalOptions::default()
    }
}

// ---------------------------------------------------------------------------
// Fake tool binaries (cargo / rustup / signtool / codesign)
// ---------------------------------------------------------------------------

const FAKE_TOOL_RS: &str = r##"
use std::io::Write;
fn main() {
    let mut args = std::env::args();
    let arg0 = args.next().unwrap_or_default();
    let base = arg0
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let rest: Vec<String> = args.collect();
    if base.contains("rustup") {
        if std::env::var("SW_FAKE_RUSTUP_MODE").ok().as_deref() == Some("fail") {
            eprintln!("fake rustup failure");
            std::process::exit(3);
        }
        println!("x86_64-unknown-linux-gnu");
        println!("aarch64-unknown-linux-gnu");
        println!("x86_64-pc-windows-msvc");
        println!("x86_64-pc-windows-gnu");
        println!("aarch64-apple-darwin");
        println!("x86_64-apple-darwin");
        println!("sparc64-unknown-linux-gnu");
        return;
    }
    if base.contains("cargo") {
        let _ = write!(std::io::stderr(), "fake-cargo-args: {}\n", rest.join(" "));
        if std::env::var("SW_FAKE_CARGO_MODE").ok().as_deref() == Some("ok") {
            return;
        }
        eprintln!("fake cargo build failure detail");
        std::process::exit(7);
    }
    if base.contains("signtool") || base.contains("codesign") {
        if std::env::var("SW_FAKE_SIGN_MODE").ok().as_deref() == Some("fail") {
            eprintln!("fake sign failure");
            std::process::exit(9);
        }
        return;
    }
}
"##;

const FAKE_TOOL_C: &str = r##"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int argc, char **argv) {
    const char *arg0 = argc > 0 ? argv[0] : "";
    const char *slash = arg0;
    for (const char *p = arg0; *p; p++) { if (*p == '/' || *p == '\\') slash = p + 1; }
    if (strstr(slash, "rustup")) {
        const char *m = getenv("SW_FAKE_RUSTUP_MODE");
        if (m && strcmp(m, "fail") == 0) { fprintf(stderr, "fake rustup failure\n"); return 3; }
        printf("x86_64-unknown-linux-gnu\nx86_64-pc-windows-msvc\n");
        return 0;
    }
    if (strstr(slash, "cargo")) {
        fprintf(stderr, "fake-cargo-args:");
        for (int i = 1; i < argc; i++) fprintf(stderr, " %s", argv[i]);
        fprintf(stderr, "\n");
        const char *m = getenv("SW_FAKE_CARGO_MODE");
        if (m && strcmp(m, "ok") == 0) return 0;
        fprintf(stderr, "fake cargo build failure detail\n");
        return 7;
    }
    if (strstr(slash, "signtool") || strstr(slash, "codesign")) {
        const char *m = getenv("SW_FAKE_SIGN_MODE");
        if (m && strcmp(m, "fail") == 0) { fprintf(stderr, "fake sign failure\n"); return 9; }
        return 0;
    }
    return 0;
}
"##;

static FAKE_TOOL_BIN: OnceLock<Option<PathBuf>> = OnceLock::new();

fn compile_fake_tool() -> std::io::Result<PathBuf> {
    let root = std::env::temp_dir().join(format!("sw-fake-tool-{}", std::process::id()));
    std::fs::create_dir_all(&root)?;
    let exe_name = if cfg!(windows) {
        "helper.exe"
    } else {
        "helper"
    };
    let out = root.join(exe_name);
    let src = root.join("helper.rs");
    std::fs::write(&src, FAKE_TOOL_RS)?;
    let rustc = std::env::var_os("RUSTC")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| OsString::from("rustc"));
    let compiled = std::process::Command::new(&rustc)
        .args(["-O", "-o"])
        .arg(&out)
        .arg(&src)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if compiled && out.is_file() {
        return Ok(out);
    }
    // Fallback: a C helper via cc/gcc (same argv0/env behaviour).
    let c_src = root.join("helper.c");
    std::fs::write(&c_src, FAKE_TOOL_C)?;
    for compiler in ["cc", "gcc"] {
        let ok = std::process::Command::new(compiler)
            .arg("-o")
            .arg(&out)
            .arg(&c_src)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok && out.is_file() {
            return Ok(out);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "no working fake-tool compiler (rustc/cc/gcc)",
    ))
}

fn fake_tool_binary() -> Option<PathBuf> {
    FAKE_TOOL_BIN
        .get_or_init(|| compile_fake_tool().ok())
        .clone()
}

/// Copies the fake tool binary into `root/fakebin` under each requested
/// tool name and prepends that directory to `PATH`. Caller holds
/// ENV_LOCK and must restore the returned old `PATH`.
fn install_fake_tools(root: &Path, names: &[&str]) -> Option<Option<OsString>> {
    let bin = fake_tool_binary()?;
    let dir = root.join("fakebin");
    std::fs::create_dir_all(&dir).ok()?;
    for name in names {
        let file_name = if cfg!(windows) && !name.ends_with(".exe") {
            format!("{name}.exe")
        } else {
            (*name).to_string()
        };
        let dest = dir.join(file_name);
        std::fs::copy(&bin, &dest).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
        }
    }
    let old_path = std::env::var_os("PATH");
    let mut new_path = dir.into_os_string();
    new_path.push(if cfg!(windows) { ";" } else { ":" });
    if let Some(old) = &old_path {
        new_path.push(old);
    }
    // SAFETY: caller holds ENV_LOCK for the whole test.
    unsafe {
        std::env::set_var("PATH", &new_path);
    }
    Some(old_path)
}

/// A fake `libsilverwave_plugin.rlib` placed where
/// `find_plugin_artifact` looks first for `WINDOWS_TRIPLE` builds.
/// Removed on cleanup (only when this test created it).
struct FakeArtifact {
    file: PathBuf,
    created_file: bool,
    created_dirs: Vec<PathBuf>,
}

impl FakeArtifact {
    fn cleanup(self) {
        if self.created_file {
            let _ = std::fs::remove_file(&self.file);
        }
        for dir in self.created_dirs.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

fn install_fake_artifact() -> FakeArtifact {
    let ws = workspace_root();
    let triple_dir = ws.join("target").join(WINDOWS_TRIPLE);
    let profile = triple_dir.join("debug");
    let mut created_dirs = Vec::new();
    for dir in [&triple_dir, &profile] {
        if !dir.exists() {
            created_dirs.push(dir.clone());
        }
    }
    std::fs::create_dir_all(&profile).unwrap();
    let file = profile.join("libsilverwave_plugin.rlib");
    let created_file = !file.is_file();
    if created_file {
        std::fs::write(&file, b"fake plugin artifact\n").unwrap();
    }
    FakeArtifact {
        file,
        created_file,
        created_dirs,
    }
}

fn bundler_args(format: &str, out_dir: PathBuf, triple: &str, release: bool) -> PluginBundlerArgs {
    PluginBundlerArgs {
        format: format.to_string(),
        target_triple: triple.to_string(),
        release,
        out_dir,
        install_user: false,
        sign_identity: None,
        validate: false,
    }
}

fn clap_binary_dest(out_dir: &Path) -> PathBuf {
    out_dir
        .join("SilverWave.clap")
        .join("Contents/x86_64-win/SilverWave.clap")
}

// ---------------------------------------------------------------------------
// bundler.rs: installed_target_available false arm (276), cross-target
// --target forwarding (249-252), cargo build failure (287-291)
// ---------------------------------------------------------------------------

#[test]
fn installed_target_available_false_without_working_rustup() {
    let _guard = lock_env();
    let root = fresh_root("rustup-fail");
    // Failing rustup (non-zero exit): the `_ => false` arm.
    let Some(old_path) = install_fake_tools(&root, &["rustup"]) else {
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let old_mode = set_env("SW_FAKE_RUSTUP_MODE", "fail");
    assert!(!installed_target_available(WINDOWS_TRIPLE));
    restore_env("SW_FAKE_RUSTUP_MODE", old_mode);
    // Missing rustup (spawn failure): the same `_ => false` arm.
    let empty_bin = root.join("empty-bin");
    std::fs::create_dir_all(&empty_bin).unwrap();
    // SAFETY: caller holds ENV_LOCK for the whole test.
    unsafe {
        std::env::set_var("PATH", &empty_bin);
    }
    assert!(!installed_target_available(WINDOWS_TRIPLE));
    restore_env("PATH", old_path);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_cross_target_forwards_target_flag_and_reports_cargo_failure() {
    let _guard = lock_env();
    let root = fresh_root("cargo-fail");
    let Some(old_path) = install_fake_tools(&root, &["cargo", "rustup"]) else {
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let old_skip = set_env(SKIP_ENV, "0");
    let old_mode = set_env("SW_FAKE_CARGO_MODE", "fail");
    let args = bundler_args("vst3", root.join("out"), WINDOWS_TRIPLE, false);
    let report = execute_plugin_bundler(&args);
    restore_env("SW_FAKE_CARGO_MODE", old_mode);
    restore_env(SKIP_ENV, old_skip);
    restore_env("PATH", old_path);
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::DataError,
        "{report:?}"
    );
    assert!(
        report
            .stderr_text
            .contains("cargo build -p silverwave-plugin failed"),
        "{report:?}"
    );
    assert!(
        report
            .stderr_text
            .contains("fake cargo build failure detail"),
        "{report:?}"
    );
    // The cross target was forwarded because the fake rustup reported
    // it installed (bundler.rs:249-252).
    assert!(
        report
            .stderr_text
            .contains(&format!("--target {WINDOWS_TRIPLE}")),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// bundler.rs: artifact missing after a successful build (664-666, 669-670)
// and null binary in manifest/stdout (800, 828)
// ---------------------------------------------------------------------------

#[test]
fn bundler_missing_artifact_after_successful_fake_build_is_data_error() {
    let _guard = lock_env();
    if find_plugin_artifact(&workspace_root(), WINDOWS_TRIPLE, true).is_some() {
        // A real release artifact exists on this machine; the missing
        // branch cannot be forced without deleting it.
        return;
    }
    let root = fresh_root("noartifact");
    let Some(old_path) = install_fake_tools(&root, &["cargo", "rustup"]) else {
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let old_skip = set_env(SKIP_ENV, "0");
    let old_mode = set_env("SW_FAKE_CARGO_MODE", "ok");
    let args = bundler_args("vst3", root.join("out"), WINDOWS_TRIPLE, true);
    let report = execute_plugin_bundler(&args);
    restore_env("SW_FAKE_CARGO_MODE", old_mode);
    restore_env(SKIP_ENV, old_skip);
    restore_env("PATH", old_path);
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

#[test]
fn bundler_skipped_build_without_release_artifact_reports_null_binary() {
    let _guard = lock_env();
    if find_plugin_artifact(&workspace_root(), WINDOWS_TRIPLE, true).is_some() {
        return;
    }
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("nullbinary");
    let out_dir = root.join("out");
    let args = bundler_args("vst3", out_dir.clone(), WINDOWS_TRIPLE, true);
    let report = execute_plugin_bundler(&args);
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(report.stdout_text.contains("\"binary\":null"), "{report:?}");
    let manifest = std::fs::read_to_string(out_dir.join("bundle-manifest.json")).unwrap();
    assert!(manifest.contains("\"binary\":null"), "{manifest}");
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// bundler.rs: copy stage with a fake artifact — skipped build
// (706-712 parent failure, 715-722 copy failure, 726 success exit) and
// non-skipped build (678-684 parent failure, 687-694 copy failure)
// ---------------------------------------------------------------------------

#[test]
fn bundler_skipped_build_copies_fake_artifact() {
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("skipcopyok");
    let artifact = install_fake_artifact();
    let out_dir = root.join("out");
    let args = bundler_args("clap", out_dir.clone(), WINDOWS_TRIPLE, false);
    let report = execute_plugin_bundler(&args);
    let dest = clap_binary_dest(&out_dir);
    let copied = std::fs::read(&dest).unwrap_or_default();
    artifact.cleanup();
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert_eq!(copied, b"fake plugin artifact\n");
    assert!(
        !report.stdout_text.contains("\"binary\":null"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundler_skipped_build_copy_failures_are_io_errors() {
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    // Dest path pre-created as a directory: fs::copy onto it fails.
    let root = fresh_root("skipcopydir");
    let artifact = install_fake_artifact();
    let out_dir = root.join("out");
    std::fs::create_dir_all(clap_binary_dest(&out_dir)).unwrap();
    let args = bundler_args("clap", out_dir, WINDOWS_TRIPLE, false);
    let report = execute_plugin_bundler(&args);
    artifact.cleanup();
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to copy plugin binary"),
        "{report:?}"
    );
    // Dest parent blocked by a regular file: mkdir of the parent fails.
    let root2 = fresh_root("skipcopypar");
    let artifact2 = install_fake_artifact();
    let out_dir2 = root2.join("out");
    let blocker = out_dir2.join("SilverWave.clap/Contents/x86_64-win");
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, b"file").unwrap();
    let args2 = bundler_args("clap", out_dir2, WINDOWS_TRIPLE, false);
    let report2 = execute_plugin_bundler(&args2);
    artifact2.cleanup();
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(
        report2.exit_code,
        SilverWaveExitCode::IoError,
        "{report2:?}"
    );
    assert!(
        report2
            .stderr_text
            .contains("Failed to create plugin bundle directory"),
        "{report2:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

#[test]
fn bundler_nonskip_copy_failures_are_io_errors_with_fake_build() {
    let _guard = lock_env();
    let root = fresh_root("nonskipcopy");
    let Some(old_path) = install_fake_tools(&root, &["cargo", "rustup"]) else {
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let old_skip = set_env(SKIP_ENV, "0");
    let old_mode = set_env("SW_FAKE_CARGO_MODE", "ok");
    // Dest path pre-created as a directory: copy after build fails.
    let artifact = install_fake_artifact();
    let out_dir = root.join("out");
    std::fs::create_dir_all(clap_binary_dest(&out_dir)).unwrap();
    let args = bundler_args("clap", out_dir, WINDOWS_TRIPLE, false);
    let report = execute_plugin_bundler(&args);
    artifact.cleanup();
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to copy plugin binary"),
        "{report:?}"
    );
    // Dest parent blocked by a regular file: mkdir of the parent fails.
    let root2 = fresh_root("nonskippar");
    let artifact2 = install_fake_artifact();
    let out_dir2 = root2.join("out");
    let blocker = out_dir2.join("SilverWave.clap/Contents/x86_64-win");
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, b"file").unwrap();
    let args2 = bundler_args("clap", out_dir2, WINDOWS_TRIPLE, false);
    let report2 = execute_plugin_bundler(&args2);
    artifact2.cleanup();
    restore_env("SW_FAKE_CARGO_MODE", old_mode);
    restore_env(SKIP_ENV, old_skip);
    restore_env("PATH", old_path);
    assert_eq!(
        report2.exit_code,
        SilverWaveExitCode::IoError,
        "{report2:?}"
    );
    assert!(
        report2
            .stderr_text
            .contains("Failed to create plugin bundle directory"),
        "{report2:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

// ---------------------------------------------------------------------------
// bundler.rs: install failures (769-776), HOME fallback (439 on Linux),
// signing success (732 on Windows/macOS only)
// ---------------------------------------------------------------------------

#[test]
fn bundler_install_user_failure_when_parent_blocked_by_file() {
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("installblocked");
    let fake_home = root.join("home");
    std::fs::create_dir_all(&fake_home).unwrap();

    #[cfg(target_os = "windows")]
    let (env_key, blocker) = ("LOCALAPPDATA", fake_home.join("VST3"));
    #[cfg(target_os = "macos")]
    let (env_key, blocker) = (
        "HOME",
        fake_home
            .join("Library")
            .join("Audio")
            .join("Plug-Ins")
            .join("VST3"),
    );
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let (env_key, blocker) = ("HOME", fake_home.join(".vst3"));

    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, b"file").unwrap();
    let old_home = set_env(env_key, fake_home.to_string_lossy().as_ref());
    let mut args = bundler_args("vst3", root.join("out"), WINDOWS_TRIPLE, false);
    args.install_user = true;
    let report = execute_plugin_bundler(&args);
    restore_env(env_key, old_home);
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to install plugin bundle"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
#[test]
fn bundler_install_user_without_home_uses_root_fallback() {
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let old_home = clear_env("HOME");
    let root = fresh_root("installnohome");
    let pre_existing = Path::new("/.vst3").exists();
    let mut args = bundler_args("vst3", root.join("out"), WINDOWS_TRIPLE, false);
    args.install_user = true;
    let report = execute_plugin_bundler(&args);
    restore_env("HOME", old_home);
    restore_env(SKIP_ENV, old_skip);
    if !pre_existing && Path::new("/.vst3").is_dir() {
        let _ = std::fs::remove_dir_all("/.vst3");
    }
    let _ = std::fs::remove_dir_all(&root);
    // The HOME-less fallback names `/.vst3/...` whichever way the
    // install ends (permission-denied for unprivileged users, or a
    // successful copy when running as root).
    match report.exit_code {
        SilverWaveExitCode::Success => {
            assert!(report.stdout_text.contains("/.vst3/"), "{report:?}");
        }
        SilverWaveExitCode::IoError => {
            assert!(report.stderr_text.contains("/.vst3"), "{report:?}");
        }
        other => panic!("unexpected install report: {other:?} {report:?}"),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[test]
fn bundler_signing_success_with_fake_tool_reports_signed() {
    let _guard = lock_env();
    let old_skip = set_env(SKIP_ENV, "1");
    let root = fresh_root("signok");
    let artifact = install_fake_artifact();
    let tool_name = if cfg!(target_os = "windows") {
        "signtool"
    } else {
        "codesign"
    };
    let Some(old_path) = install_fake_tools(&root, &[tool_name]) else {
        artifact.cleanup();
        restore_env(SKIP_ENV, old_skip);
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let old_mode = set_env("SW_FAKE_SIGN_MODE", "ok");
    let mut args = bundler_args("vst3", root.join("out"), WINDOWS_TRIPLE, false);
    args.sign_identity = Some("DEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEF".to_string());
    let report = execute_plugin_bundler(&args);
    artifact.cleanup();
    restore_env("SW_FAKE_SIGN_MODE", old_mode);
    restore_env("PATH", old_path);
    restore_env(SKIP_ENV, old_skip);
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(
        report.stdout_text.contains("\"signed\":true"),
        "fake tool exited 0, so signed=true is the real tool outcome: {report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// cli.rs: sampler symlink-skip arms (1373, 1382, 1434, 1698, 1814) — unix
// symlinks (Windows junction equivalents live in parity_gate_cli_suite)
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn make_symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(unix)]
#[test]
fn collect_sampler_wav_files_skips_symlinks() {
    let root = fresh_root("wavlink");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    write_wav16(&bank.join("a.wav"), &[1, 2, 3]);
    let sub = bank.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    write_wav16(&sub.join("c.wav"), &[7]);
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    write_wav16(&outside.join("b.wav"), &[4, 5, 6]);
    make_symlink(&bank.join("a.wav"), &bank.join("link.wav"));
    make_symlink(&outside, &bank.join("linkdir"));

    let mut out: Vec<PathBuf> = Vec::new();
    collect_sampler_wav_files(&bank, &mut out).unwrap();
    let names: Vec<String> = out
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    assert_eq!(names, ["a.wav", "c.wav"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn collect_sampler_tree_and_count_skip_symlinks() {
    let root = fresh_root("treelink");
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::write(bank.join("alpha.txt"), b"alpha").unwrap();
    let sub = bank.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("beta.txt"), b"beta").unwrap();
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("gamma.txt"), b"gamma!").unwrap();
    make_symlink(&bank.join("alpha.txt"), &bank.join("link.txt"));
    make_symlink(&outside, &bank.join("linkdir"));

    let mut entries = Vec::new();
    collect_sampler_tree(&bank, &bank, &mut entries, false).unwrap();
    let mut rels: Vec<String> = entries.iter().map(|e| e.rel_path.clone()).collect();
    rels.sort();
    assert_eq!(rels, ["alpha.txt", "sub/beta.txt"]);

    let (files, bytes) = count_sampler_tree(&bank).unwrap();
    assert_eq!((files, bytes), (2, 9));
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn sampler_import_copy_skips_symlink_children() {
    let root = fresh_root("importlink");
    let incoming = root.join("incoming");
    std::fs::create_dir_all(&incoming).unwrap();
    std::fs::write(incoming.join("real.wav"), b"real-bytes").unwrap();
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("other.wav"), b"other").unwrap();
    make_symlink(&incoming.join("real.wav"), &incoming.join("link.wav"));
    make_symlink(&outside, &incoming.join("linkdir"));

    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let global = global_with_sample_dir(sample_dir.clone());
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: incoming.to_string_lossy().to_string(),
            bank_name: Some("bankx".to_string()),
            convert_flac: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    assert!(report.stdout_text.contains("\"files\":1"), "{report:?}");
    let dest = sample_dir.join("bankx");
    assert!(dest.join("real.wav").is_file(), "{report:?}");
    assert!(!dest.join("link.wav").exists(), "{report:?}");
    assert!(!dest.join("linkdir").exists(), "{report:?}");
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// cli.rs: sampler read/stat error arms via mode-0000 entries (1323-1328,
// 1665, 1746) — unix permission semantics; skipped when running privileged
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn collect_sampler_tree_unreadable_file_is_io_error() {
    let root = fresh_root("readerr");
    let dir = root.join("samples");
    std::fs::create_dir_all(&dir).unwrap();
    let secret = dir.join("secret.wav");
    std::fs::write(&secret, b"secret").unwrap();
    set_mode(&secret, 0o000);
    if std::fs::read(&secret).is_ok() {
        // Privileged process ignores mode bits; nothing to prove here.
        set_mode(&secret, 0o644);
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    let mut entries = Vec::new();
    let err = collect_sampler_tree(&dir, &dir, &mut entries, false).unwrap_err();
    set_mode(&secret, 0o644);
    assert_eq!(err.0, SilverWaveExitCode::IoError, "{err:?}");
    assert!(err.1.contains("Failed to read sample file"), "{err:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn sampler_verify_unreadable_file_is_io_error() {
    let root = fresh_root("verifyerr");
    let samples = root.join("samples");
    std::fs::create_dir_all(&samples).unwrap();
    let file = samples.join("a.wav");
    std::fs::write(&file, b"indexed-bytes").unwrap();
    let manifest = root.join("samples.lock.json");
    let global = GlobalOptions::default();
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: samples.clone(),
            output: manifest.clone(),
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success, "{report:?}");
    set_mode(&file, 0o000);
    if std::fs::read(&file).is_ok() {
        set_mode(&file, 0o644);
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest,
            strict_licenses: false,
        }),
    );
    set_mode(&file, 0o644);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report.stderr_text.contains("Failed to read sample file"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn sampler_list_unreadable_dir_is_io_error() {
    let root = fresh_root("listerr");
    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    std::fs::write(sample_dir.join("kick.wav"), b"x").unwrap();
    set_mode(&sample_dir, 0o000);
    if std::fs::read_dir(&sample_dir).is_ok() {
        set_mode(&sample_dir, 0o755);
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    let global = global_with_sample_dir(sample_dir.clone());
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: false,
        }),
    );
    set_mode(&sample_dir, 0o755);
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to read sample directory"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// cli.rs: import bank resolution with a `..`-terminated source (2302-2307)
// ---------------------------------------------------------------------------

#[test]
fn sampler_import_dotdot_source_without_bank_name_is_usage_error() {
    let root = fresh_root("importdotdot");
    let incoming = root.join("incoming");
    std::fs::create_dir_all(incoming.join("sub")).unwrap();
    // A source path ending in `..` has no file name, so no bank name
    // can be resolved when none was requested.
    let source = incoming.join("sub").join("..");
    let sample_dir = root.join("library");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let global = global_with_sample_dir(sample_dir);
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source.to_string_lossy().to_string(),
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(
        report.exit_code,
        SilverWaveExitCode::UsageError,
        "{report:?}"
    );
    assert!(
        report.stderr_text.contains("could not resolve a bank name"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// cli.rs: converted-wav removal failure (2378-2385) — a read/execute-only
// destination directory still lets the conversion overwrite the existing
// FLAC file, but unlinking the WAV needs directory write permission
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn sampler_import_convert_remove_failure_is_io_error() {
    let root = fresh_root("convertremove");
    let sample_dir = root.join("library");
    let dest = sample_dir.join("bankx");
    std::fs::create_dir_all(&dest).unwrap();
    // Pre-created outputs: overwriting existing writable files needs no
    // directory write permission, unlinking does.
    std::fs::write(dest.join("tone.wav"), b"placeholder").unwrap();
    std::fs::write(dest.join("tone.flac"), b"placeholder").unwrap();
    set_mode(&dest.join("tone.wav"), 0o666);
    set_mode(&dest.join("tone.flac"), 0o666);
    let incoming = root.join("incoming");
    let source_file = incoming.join("tone.wav");
    write_wav16(&source_file, &[0, 1000, -1000]);
    set_mode(&dest, 0o555);

    let global = global_with_sample_dir(sample_dir);
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: source_file.to_string_lossy().to_string(),
            bank_name: Some("bankx".to_string()),
            convert_flac: true,
        }),
    );
    set_mode(&dest, 0o755);
    if report.exit_code == SilverWaveExitCode::Success {
        // Privileged process can unlink in a read-only directory.
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    assert_eq!(report.exit_code, SilverWaveExitCode::IoError, "{report:?}");
    assert!(
        report
            .stderr_text
            .contains("Failed to remove converted wav"),
        "{report:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// sampler_net.rs: HTTP request write failure. `send_http_request` owns the
// `write_all` error mapping, so a writer that always fails covers the arm
// deterministically (no dependence on OS socket-buffer timing).
// ---------------------------------------------------------------------------

struct AlwaysFailingWriter;

impl std::io::Write for AlwaysFailingWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "peer reset",
        ))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn send_http_request_write_failure_surfaces_network_error() {
    let mut writer = AlwaysFailingWriter;
    let err = silverwave_cli::sampler_net::send_http_request(
        &mut writer,
        "GET / HTTP/1.1\r\nHost: example\r\n\r\n",
    )
    .unwrap_err();
    match err {
        FetchError::Network(message) => {
            assert!(message.contains("failed to send HTTP request"), "{message}");
            assert!(message.contains("peer reset"), "{message}");
        }
        other => panic!("unexpected fetch error kind: {other:?}"),
    }
}
