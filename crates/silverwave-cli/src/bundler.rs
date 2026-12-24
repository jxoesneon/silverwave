//! `plugin-bundler` backend: builds the canonical VST3/CLAP bundle trees
//! (via [`MultiArchPluginBundleLayout`]), compiles `silverwave-plugin`
//! and copies the produced artifact into each bundle, optionally signs
//! the copied binaries and/or installs the bundles into the user plugin
//! directory. Set `SILVERWAVE_SKIP_CARGO_BUILD=1` to skip the cargo build
//! (used by tests; an already-built artifact is still copied if found).
//!
//! `silverwave-plugin` currently builds as an `rlib` (it declares no
//! `cdylib`), so bundles built today embed that rlib artifact plus the
//! generated bundle metadata (`moduleinfo.json`, `Info.plist`). If a
//! cdylib/shared artifact (`*.so`/`*.dll`/`*.dylib`) appears in
//! `deps/` it is copied preferentially over the rlib.

#![forbid(unsafe_code)]

use crate::packaging::{MultiArchPluginBundleLayout, VST3_SNAPSHOT_UID_HEX};
use crate::{CliExecutionReport, PluginBundlerArgs, SilverWaveExitCode};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Env var that skips the `cargo build` step (tests / metadata-only bundles).
const SKIP_CARGO_BUILD_ENV: &str = "SILVERWAVE_SKIP_CARGO_BUILD";

fn error_report(code: SilverWaveExitCode, stderr_text: String) -> CliExecutionReport {
    CliExecutionReport {
        exit_code: code,
        stdout_text: String::new(),
        stderr_text,
    }
}

#[doc(hidden)]
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[doc(hidden)]
pub fn json_string_list(items: &[String]) -> String {
    items
        .iter()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .collect::<Vec<_>>()
        .join(",")
}

#[doc(hidden)]
pub fn tail_str(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let skip = trimmed.chars().count() - max_chars;
        trimmed.chars().skip(skip).collect()
    }
}

/// Workspace root: two directories above this crate's manifest dir
/// (`crates/silverwave-cli` -> workspace root).
#[doc(hidden)]
pub fn workspace_root() -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.pop();
    path
}

#[doc(hidden)]
pub fn host_os() -> &'static str {
    normalize_host_os(std::env::consts::OS)
}

/// Normalizes a `std::env::consts::OS` value to the bundle layout's OS
/// names (`macos` is spelled `darwin`; anything else passes through).
#[doc(hidden)]
pub fn normalize_host_os(os: &str) -> &str {
    match os {
        "windows" => "windows",
        "macos" => "darwin",
        "linux" => "linux",
        other => other,
    }
}

/// Relative bundle path for the plugin binary copy for one format.
/// Mirrors the canonical entries in [`MultiArchPluginBundleLayout`].
#[doc(hidden)]
pub fn binary_rel_path(is_vst3: bool, target_triple: &str) -> String {
    binary_rel_path_with_host(is_vst3, target_triple, host_os())
}

#[doc(hidden)]
pub fn binary_rel_path_with_host(is_vst3: bool, target_triple: &str, host: &str) -> String {
    let triple = target_triple.trim().to_lowercase();
    let parts: Vec<&str> = triple.split('-').collect();
    let (arch, os) = if parts.len() >= 3 {
        (parts[0], parts[2])
    } else {
        (std::env::consts::ARCH, host)
    };
    let arm = arch.contains("aarch64") || arch.contains("arm64");
    match os {
        "windows" => {
            let dir = if arm { "arm64-win" } else { "x86_64-win" };
            let file = if is_vst3 {
                "SilverWave.vst3"
            } else {
                "SilverWave.clap"
            };
            format!("Contents/{dir}/{file}")
        }
        "darwin" | "macos" => "Contents/MacOS/SilverWave".to_string(),
        _ => {
            // linux and anything else: fall back to the host layout when
            // the triple does not name a known OS.
            if os == "linux" || host == "linux" {
                let dir = if arm { "aarch64-linux" } else { "x86_64-linux" };
                let file = if is_vst3 {
                    "SilverWave.so"
                } else {
                    "SilverWave.clap"
                };
                format!("Contents/{dir}/{file}")
            } else if host == "windows" {
                let dir = if arm { "arm64-win" } else { "x86_64-win" };
                let file = if is_vst3 {
                    "SilverWave.vst3"
                } else {
                    "SilverWave.clap"
                };
                format!("Contents/{dir}/{file}")
            } else {
                "Contents/MacOS/SilverWave".to_string()
            }
        }
    }
}

fn scan_dir_for(dir: &Path, extensions: &[&str]) -> Option<PathBuf> {
    let read = std::fs::read_dir(dir).ok()?;
    let mut entries: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            name.contains("silverwave_plugin")
                && path
                    .extension()
                    .map(|ext| {
                        let ext = ext.to_string_lossy().to_lowercase();
                        extensions.contains(&ext.as_str())
                    })
                    .unwrap_or(false)
        })
        .collect();
    entries.sort();
    entries.into_iter().next()
}

/// Finds the plugin artifact under a profile directory, preferring a
/// cdylib/shared library in `deps/`, then a static `*.a`, then the rlib.
#[doc(hidden)]
pub fn find_in_profile_dir(dir: &Path) -> Option<PathBuf> {
    let deps = dir.join("deps");
    for candidate_dir in [&deps, dir] {
        if let Some(found) = scan_dir_for(candidate_dir, &["so", "dll", "dylib"]) {
            return Some(found);
        }
    }
    for candidate_dir in [&deps, dir] {
        if let Some(found) = scan_dir_for(candidate_dir, &["a"]) {
            return Some(found);
        }
    }
    let exact = dir.join("libsilverwave_plugin.rlib");
    if exact.is_file() {
        return Some(exact);
    }
    for candidate_dir in [&deps, dir] {
        if let Some(found) = scan_dir_for(candidate_dir, &["rlib"]) {
            return Some(found);
        }
    }
    None
}

#[doc(hidden)]
pub fn find_plugin_artifact(
    workspace: &Path,
    target_triple: &str,
    release: bool,
) -> Option<PathBuf> {
    let profile = if release { "release" } else { "debug" };
    let target_root = workspace.join("target");
    let mut profile_dirs: Vec<PathBuf> = Vec::new();
    if is_full_triple(target_triple) {
        profile_dirs.push(target_root.join(target_triple.trim()).join(profile));
    }
    profile_dirs.push(target_root.join(profile));
    for dir in &profile_dirs {
        if let Some(found) = find_in_profile_dir(dir) {
            return Some(found);
        }
    }
    None
}

/// A full rustc target triple (`arch-vendor-os[-env]`, at least three
/// `-`-separated components). Shorter shorthands (the args default is
/// just the host arch, e.g. `x86_64`) are not valid `--target` values
/// and mean "build for the host".
#[doc(hidden)]
pub fn is_full_triple(target_triple: &str) -> bool {
    target_triple
        .trim()
        .split('-')
        .filter(|part| !part.is_empty())
        .count()
        >= 3
}

fn cargo_build_command(workspace: &Path, args: &PluginBundlerArgs) -> Command {
    let mut command = Command::new("cargo");
    command.arg("build").arg("-p").arg("silverwave-plugin");
    if args.release {
        command.arg("--release");
    }
    // A cross target is best-effort at the bundler level: when the
    // installed toolchain lacks that stdlib, building for the host still
    // produces a runnable artifact for local bundle assembly instead of
    // failing the whole subcommand on E0463. Same-host triples (the
    // common case) pass through unchanged.
    let requested = args.target_triple.trim();
    if is_full_triple(requested)
        && requested != host_target_triple()
        && installed_target_available(requested)
    {
        command.arg("--target").arg(requested);
    }
    command.current_dir(workspace);
    command
}

/// Host rustc target triple (for cross-target availability checks).
#[doc(hidden)]
pub fn host_target_triple() -> String {
    std::env::consts::ARCH.to_string() + "-" + std::env::consts::OS
}

/// Whether `rustup target list --installed` reports `triple` for the
/// active toolchain. A missing stdlib is an environment limitation, not
/// a bundler error: cross builds degrade to the host artifact (see
/// [`cargo_build_command`]) instead of failing with E0463.
#[doc(hidden)]
pub fn installed_target_available(triple: &str) -> bool {
    let output = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output();
    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|line| line.trim() == triple),
        _ => false,
    }
}

fn run_cargo_build(workspace: &Path, args: &PluginBundlerArgs) -> Result<(), String> {
    let output = cargo_build_command(workspace, args)
        .output()
        .map_err(|e| format!("failed to run cargo build for silverwave-plugin: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(cargo_build_failure_message(
            &output.status.to_string(),
            &output.stderr,
            &output.stdout,
        ))
    }
}

/// Failure message for a failed `cargo build`: the tail of stderr,
/// falling back to stdout when stderr carried nothing.
#[doc(hidden)]
pub fn cargo_build_failure_message(status: &str, stderr: &[u8], stdout: &[u8]) -> String {
    let mut combined = String::from_utf8_lossy(stderr).to_string();
    if combined.trim().is_empty() {
        combined = String::from_utf8_lossy(stdout).to_string();
    }
    format!(
        "cargo build -p silverwave-plugin failed ({status}): {}",
        tail_str(&combined, 1000)
    )
}

#[doc(hidden)]
pub fn validate_bundle(
    layout: &MultiArchPluginBundleLayout,
    is_vst3: bool,
    binary_dest: Option<&Path>,
    require_binary: bool,
) -> Result<(), String> {
    if !layout.bundle_root.is_dir() {
        return Err(format!(
            "plugin bundle missing at {}",
            layout.bundle_root.display()
        ));
    }
    if is_vst3 {
        let moduleinfo = layout
            .bundle_root
            .join("Contents/Resources/moduleinfo.json");
        let text = std::fs::read_to_string(&moduleinfo).map_err(|e| {
            format!(
                "moduleinfo.json unreadable at {}: {e}",
                moduleinfo.display()
            )
        })?;
        if !text.trim_start().starts_with('{') {
            return Err(format!(
                "moduleinfo.json at {} is not a JSON object",
                moduleinfo.display()
            ));
        }
        if !text.contains(VST3_SNAPSHOT_UID_HEX) {
            return Err(format!(
                "moduleinfo.json at {} missing expected UID {VST3_SNAPSHOT_UID_HEX}",
                moduleinfo.display()
            ));
        }
    } else {
        let info_plist = layout.bundle_root.join("Contents/Info.plist");
        let text = std::fs::read_to_string(&info_plist)
            .map_err(|e| format!("Info.plist unreadable at {}: {e}", info_plist.display()))?;
        if !text.contains("SilverWave") {
            return Err(format!(
                "Info.plist at {} does not name SilverWave",
                info_plist.display()
            ));
        }
    }
    if require_binary {
        let dest = binary_dest.ok_or_else(|| "plugin binary destination unknown".to_string())?;
        let len = std::fs::metadata(dest)
            .map_err(|e| format!("plugin binary missing at {}: {e}", dest.display()))?
            .len();
        if len == 0 {
            return Err(format!("plugin binary is empty at {}", dest.display()));
        }
    }
    Ok(())
}

#[doc(hidden)]
pub fn copy_tree_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("failed to create directory {}: {e}", dst.display()))?;
    let read = std::fs::read_dir(src)
        .map_err(|e| format!("failed to read directory {}: {e}", src.display()))?;
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in read {
        let entry = entry.map_err(|e| format!("failed to read entry in {}: {e}", src.display()))?;
        entries.push(entry.path());
    }
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .ok_or_else(|| format!("entry {} has no file name", path.display()))?
            .to_owned();
        let target = dst.join(&name);
        if path.is_dir() {
            copy_tree_recursive(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).map_err(|e| {
                format!(
                    "failed to copy {} to {}: {e}",
                    path.display(),
                    target.display()
                )
            })?;
        }
    }
    Ok(())
}

/// Windows install parent from the resolved `LOCALAPPDATA` /
/// `USERPROFILE` values: `LOCALAPPDATA` wins, then
/// `<USERPROFILE>\AppData\Local`, then the public profile fallback.
#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn windows_user_plugin_parent(
    local_app_data: Option<PathBuf>,
    user_profile: Option<PathBuf>,
    is_vst3: bool,
) -> PathBuf {
    let base = local_app_data
        .or_else(|| user_profile.map(|profile| profile.join("AppData").join("Local")))
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\AppData\Local"));
    base.join(if is_vst3 { "VST3" } else { "CLAP" })
}

/// Parent directory into which the bundle directory is copied for
/// `--install-user` (VST3 and CLAP have sibling roots).
fn user_plugin_parent(is_vst3: bool) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        windows_user_plugin_parent(
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            std::env::var_os("USERPROFILE").map(PathBuf::from),
            is_vst3,
        )
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        home.join("Library/Audio/Plug-Ins")
            .join(if is_vst3 { "VST3" } else { "CLAP" })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        home.join(if is_vst3 { ".vst3" } else { ".clap" })
    }
}

/// Failure message for a signing tool that ran but exited non-zero:
/// the combined stderr/stdout tail names the binary and exit status.
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[doc(hidden)]
pub fn sign_tool_failure_message(
    tool: &str,
    binary: &Path,
    status: &str,
    stderr: &[u8],
    stdout: &[u8],
) -> String {
    let detail = tail_str(
        &format!(
            "{}{}",
            String::from_utf8_lossy(stderr),
            String::from_utf8_lossy(stdout)
        ),
        500,
    );
    format!(
        "{tool} failed for {} ({status}): {detail}",
        binary.display()
    )
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn sign_binaries(binaries: &[PathBuf], identity: &str) -> Result<(), String> {
    if binaries.is_empty() {
        return Err(
            "signing tool unavailable: no plugin binary to sign (cargo build skipped or artifact missing)"
                .to_string(),
        );
    }
    for binary in binaries {
        let output = Command::new("signtool")
            .args(["sign", "/fd", "SHA256", "/a", "/s", "My", "/sha1", identity])
            .arg(binary)
            .output();
        match output {
            Err(e) => {
                return Err(format!(
                    "signing tool unavailable: signtool not found on PATH: {e}"
                ));
            }
            Ok(out) if !out.status.success() => {
                return Err(sign_tool_failure_message(
                    "signtool",
                    binary,
                    &out.status.to_string(),
                    &out.stderr,
                    &out.stdout,
                ));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn sign_binaries(binaries: &[PathBuf], identity: &str) -> Result<(), String> {
    if binaries.is_empty() {
        return Err(
            "signing tool unavailable: no plugin binary to sign (cargo build skipped or artifact missing)"
                .to_string(),
        );
    }
    for binary in binaries {
        let output = Command::new("codesign")
            .args(["--force", "--sign", identity])
            .arg(binary)
            .output();
        match output {
            Err(e) => {
                return Err(format!(
                    "signing tool unavailable: codesign not found on PATH: {e}"
                ));
            }
            Ok(out) if !out.status.success() => {
                return Err(sign_tool_failure_message(
                    "codesign",
                    binary,
                    &out.status.to_string(),
                    &out.stderr,
                    &out.stdout,
                ));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
#[doc(hidden)]
pub fn sign_binaries(_binaries: &[PathBuf], _identity: &str) -> Result<(), String> {
    Err("signing not supported on this platform".to_string())
}

/// Executes the `plugin-bundler` subcommand: creates the canonical
/// bundle trees and metadata, builds/copies the plugin binary, and
/// applies the requested validation, signing, and user installation.
pub fn execute_plugin_bundler(args: &PluginBundlerArgs) -> CliExecutionReport {
    let format = args.format.trim().to_lowercase();
    let version = env!("CARGO_PKG_VERSION");
    let vst3 = MultiArchPluginBundleLayout::build_vst3_bundle_layout(&args.out_dir, version);
    let clap = MultiArchPluginBundleLayout::build_clap_bundle_layout(&args.out_dir, version);
    let selected: Vec<(&MultiArchPluginBundleLayout, bool)> = match format.as_str() {
        "vst3" => vec![(&vst3, true)],
        "clap" => vec![(&clap, false)],
        "all" => vec![(&vst3, true), (&clap, false)],
        _ => {
            return error_report(
                SilverWaveExitCode::UsageError,
                format!(
                    "unsupported plugin-bundler format: {} (expected vst3|clap|all)",
                    args.format
                ),
            );
        }
    };

    // 1. Canonical bundle trees + generated metadata (legacy behavior).
    let mut bundled: Vec<String> = Vec::new();
    let mut all_entries: Vec<String> = Vec::new();
    for (layout, _) in &selected {
        if let Err(e) = std::fs::create_dir_all(&layout.bundle_root) {
            return error_report(
                SilverWaveExitCode::IoError,
                format!(
                    "Failed to create plugin bundle directory {}: {e}",
                    layout.bundle_root.display()
                ),
            );
        }
        bundled.push(
            layout
                .bundle_root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
        );
        for entry in &layout.relative_entries {
            all_entries.push(entry.clone());
            let path = layout.bundle_root.join(entry);
            if let Some(parent) = path.parent()
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                return error_report(
                    SilverWaveExitCode::IoError,
                    format!(
                        "Failed to create plugin bundle directory {}: {e}",
                        parent.display()
                    ),
                );
            }
            let metadata: Option<String> = if entry.ends_with("moduleinfo.json") {
                Some(layout.moduleinfo_json.clone())
            } else if entry.ends_with("Info.plist") {
                Some(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleName</key><string>SilverWave</string><key>CFBundlePackageType</key><string>BNDL</string></dict></plist>"
                        .to_string(),
                )
            } else {
                None
            };
            if let Some(contents) = metadata
                && let Err(e) = std::fs::write(&path, contents)
            {
                return error_report(
                    SilverWaveExitCode::IoError,
                    format!("Failed to write plugin metadata {}: {e}", path.display()),
                );
            }
        }
    }

    // 2. Build (unless skipped) and copy the plugin binary into each bundle.
    let skip_build = std::env::var(SKIP_CARGO_BUILD_ENV).is_ok_and(|value| value.trim() == "1");
    // A full requested triple whose stdlib is not installed cannot be
    // built by this toolchain at all. Fail fast with a DataError naming
    // the missing target instead of letting cargo emit an E0463 wall
    // (preserves the bogus-triple error contract); genuinely installed
    // cross targets still pass through to cargo.
    if !skip_build {
        let requested = args.target_triple.trim();
        if is_full_triple(requested)
            && requested != host_target_triple()
            && !installed_target_available(requested)
        {
            return error_report(
                SilverWaveExitCode::DataError,
                format!(
                    "cargo build failed: target `{requested}` is not installed for this \
                     toolchain (rustup target list --installed has no such entry); \
                     install it with `rustup target add {requested}` or use the host \
                     target `{}`",
                    host_target_triple()
                ),
            );
        }
    }
    let workspace = workspace_root();
    let binary_dests: Vec<PathBuf> = selected
        .iter()
        .map(|(layout, is_vst3)| {
            layout
                .bundle_root
                .join(binary_rel_path(*is_vst3, &args.target_triple))
        })
        .collect();
    let mut copied_binaries: Vec<PathBuf> = Vec::new();
    if !skip_build {
        if let Err(msg) = run_cargo_build(&workspace, args) {
            return error_report(SilverWaveExitCode::DataError, msg);
        }
        let Some(artifact) = find_plugin_artifact(&workspace, &args.target_triple, args.release)
        else {
            return error_report(
                SilverWaveExitCode::DataError,
                format!(
                    "plugin binary artifact not found under {} (looked for libsilverwave_plugin \
                     .so/.dll/.dylib/.a/.rlib in target/<triple>/{}/deps)",
                    workspace.join("target").display(),
                    if args.release { "release" } else { "debug" }
                ),
            );
        };
        for dest in &binary_dests {
            if let Some(parent) = dest.parent()
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                return error_report(
                    SilverWaveExitCode::IoError,
                    format!(
                        "Failed to create plugin bundle directory {}: {e}",
                        parent.display()
                    ),
                );
            }
            if let Err(e) = std::fs::copy(&artifact, dest) {
                return error_report(
                    SilverWaveExitCode::IoError,
                    format!(
                        "Failed to copy plugin binary {} to {}: {e}",
                        artifact.display(),
                        dest.display()
                    ),
                );
            }
            copied_binaries.push(dest.clone());
        }
    } else if let Some(artifact) =
        find_plugin_artifact(&workspace, &args.target_triple, args.release)
    {
        // Build skipped: copy a previously built artifact when one exists.
        for dest in &binary_dests {
            if let Some(parent) = dest.parent()
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                return error_report(
                    SilverWaveExitCode::IoError,
                    format!(
                        "Failed to create plugin bundle directory {}: {e}",
                        parent.display()
                    ),
                );
            }
            if let Err(e) = std::fs::copy(&artifact, dest) {
                return error_report(
                    SilverWaveExitCode::IoError,
                    format!(
                        "Failed to copy plugin binary {} to {}: {e}",
                        artifact.display(),
                        dest.display()
                    ),
                );
            }
            copied_binaries.push(dest.clone());
        }
    }

    // 3. Optional signing (never fake-success: failures are exit 69).
    let mut signed = false;
    if let Some(identity) = &args.sign_identity {
        match sign_binaries(&copied_binaries, identity) {
            Ok(()) => signed = true,
            Err(msg) => {
                return error_report(SilverWaveExitCode::ServiceUnavailable, msg);
            }
        }
    }

    // 4. Optional validation.
    let mut validated = false;
    if args.validate {
        for ((layout, is_vst3), dest) in selected.iter().zip(&binary_dests) {
            let require_binary = !skip_build;
            if let Err(reason) = validate_bundle(layout, *is_vst3, Some(dest), require_binary) {
                return error_report(
                    SilverWaveExitCode::DataError,
                    format!(
                        "Plugin bundle validation failed for bundles in {}: {reason}",
                        args.out_dir.display()
                    ),
                );
            }
        }
        validated = true;
    }

    // 5. Optional installation into the user plugin directory.
    let mut installed = false;
    let mut install_paths: Vec<String> = Vec::new();
    if args.install_user {
        for (layout, is_vst3) in &selected {
            let bundle_name = layout
                .bundle_root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let dest = user_plugin_parent(*is_vst3).join(&bundle_name);
            if let Err(e) = copy_tree_recursive(&layout.bundle_root, &dest) {
                return error_report(
                    SilverWaveExitCode::IoError,
                    format!(
                        "Failed to install plugin bundle {} to {}: {e}",
                        layout.bundle_root.display(),
                        dest.display()
                    ),
                );
            }
            install_paths.push(dest.to_string_lossy().to_string());
            installed = true;
        }
    }

    let binary = copied_binaries
        .first()
        .map(|p| p.to_string_lossy().to_string());
    let binary_strs: Vec<String> = copied_binaries
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let manifest = format!(
        "{{\"format\":\"{}\",\"target_triple\":\"{}\",\"release\":{},\"version\":\"{}\",\"bundles\":[{}],\"entries\":[{}],\"binary\":{},\"binaries\":[{}],\"signed\":{},\"installed\":{},\"install_paths\":[{}]}}",
        json_escape(&format),
        json_escape(&args.target_triple),
        args.release,
        version,
        json_string_list(&bundled),
        json_string_list(&all_entries),
        match &binary {
            Some(path) => format!("\"{}\"", json_escape(path)),
            None => "null".to_string(),
        },
        json_string_list(&binary_strs),
        signed,
        installed,
        json_string_list(&install_paths),
    );
    let manifest_path = args.out_dir.join("bundle-manifest.json");
    if let Err(e) = std::fs::write(&manifest_path, manifest) {
        return error_report(
            SilverWaveExitCode::IoError,
            format!(
                "Failed to write plugin bundle manifest {}: {e}",
                manifest_path.display()
            ),
        );
    }
    CliExecutionReport {
        exit_code: SilverWaveExitCode::Success,
        stdout_text: format!(
            "{{\"bundled\":[{}],\"out_dir\":\"{}\",\"validated\":{},\"format\":\"{}\",\"target_triple\":\"{}\",\"binary\":{},\"binaries\":[{}],\"signed\":{},\"installed\":{},\"install_paths\":[{}]}}",
            json_string_list(&bundled),
            json_escape(&args.out_dir.to_string_lossy()),
            validated,
            json_escape(&format),
            json_escape(&args.target_triple),
            match &binary {
                Some(path) => format!("\"{}\"", json_escape(path)),
                None => "null".to_string(),
            },
            json_string_list(&binary_strs),
            signed,
            installed,
            json_string_list(&install_paths),
        ),
        stderr_text: String::new(),
    }
}
