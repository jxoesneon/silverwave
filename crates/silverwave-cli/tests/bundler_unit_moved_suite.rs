//! Former `bundler.rs` `#[cfg(test)]` unit tests, moved to an integration
//! suite. The helpers they exercise are exposed as `#[doc(hidden)] pub`
//! items in `silverwave_cli::bundler`.

#[cfg(any(target_os = "windows", target_os = "macos"))]
use silverwave_cli::bundler::sign_tool_failure_message;
#[cfg(target_os = "windows")]
use silverwave_cli::bundler::windows_user_plugin_parent;
use silverwave_cli::bundler::{
    binary_rel_path, binary_rel_path_with_host, cargo_build_failure_message, copy_tree_recursive,
    find_in_profile_dir, find_plugin_artifact, host_os, is_full_triple, json_escape,
    json_string_list, normalize_host_os, sign_binaries, tail_str, validate_bundle, workspace_root,
};
use silverwave_cli::packaging::MultiArchPluginBundleLayout;
use std::path::PathBuf;

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "silverwave-bundler-unit-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn validate_bundle_rejects_corrupt_moduleinfo() {
    let root = temp_root("validate-corrupt");
    let layout = MultiArchPluginBundleLayout::build_vst3_bundle_layout(&root, "0.0.0-test");
    let moduleinfo = layout
        .bundle_root
        .join("Contents/Resources/moduleinfo.json");
    std::fs::create_dir_all(moduleinfo.parent().unwrap()).unwrap();
    // Corrupt: no expected UID.
    std::fs::write(&moduleinfo, "{\"name\":\"SilverWave\"}").unwrap();
    let err = validate_bundle(&layout, true, None, false).unwrap_err();
    assert!(err.contains("UID"), "{err}");
    // Corrupt: not even a JSON object.
    std::fs::write(&moduleinfo, "garbage").unwrap();
    let err = validate_bundle(&layout, true, None, false).unwrap_err();
    assert!(err.contains("JSON object"), "{err}");
    // Good moduleinfo passes when no binary is required.
    std::fs::write(&moduleinfo, &layout.moduleinfo_json).unwrap();
    validate_bundle(&layout, true, None, false).unwrap();
    // Missing binary fails when one is required.
    let dest = layout
        .bundle_root
        .join("Contents/x86_64-win/SilverWave.vst3");
    let err = validate_bundle(&layout, true, Some(&dest), true).unwrap_err();
    assert!(err.contains("plugin binary"), "{err}");
    // Empty binary also fails.
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, []).unwrap();
    let err = validate_bundle(&layout, true, Some(&dest), true).unwrap_err();
    assert!(err.contains("empty"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn json_escape_and_string_list() {
    assert_eq!(json_escape("plain"), "plain");
    assert_eq!(
        json_escape("a\"b\\c\nd\te\u{1}f"),
        "a\\\"b\\\\c\\nd\\te\\u0001f"
    );
    assert_eq!(json_string_list(&[]), "");
    assert_eq!(
        json_string_list(&["a".to_string(), "b\"c".to_string()]),
        "\"a\",\"b\\\"c\""
    );
}

#[test]
fn tail_str_trims_and_truncates() {
    assert_eq!(tail_str("  abc  ", 10), "abc");
    assert_eq!(tail_str("abcdef", 3), "def");
    assert_eq!(tail_str("abc", 3), "abc");
    assert_eq!(tail_str("   ", 5), "");
    assert_eq!(tail_str("héllo", 2), "lo");
}

#[test]
fn host_os_normalization() {
    assert_eq!(normalize_host_os("windows"), "windows");
    assert_eq!(normalize_host_os("macos"), "darwin");
    assert_eq!(normalize_host_os("linux"), "linux");
    assert_eq!(normalize_host_os("freebsd"), "freebsd");
    assert_eq!(host_os(), normalize_host_os(std::env::consts::OS));
}

#[test]
fn binary_rel_path_matrix() {
    let p = |vst3: bool, triple: &str, host: &str| binary_rel_path_with_host(vst3, triple, host);
    assert_eq!(
        p(true, "x86_64-pc-windows-msvc", "windows"),
        "Contents/x86_64-win/SilverWave.vst3"
    );
    assert_eq!(
        p(false, "x86_64-pc-windows-msvc", "windows"),
        "Contents/x86_64-win/SilverWave.clap"
    );
    assert_eq!(
        p(true, "aarch64-pc-windows-msvc", "windows"),
        "Contents/arm64-win/SilverWave.vst3"
    );
    assert_eq!(
        p(true, "  X86_64-PC-Windows-MSVC  ", "windows"),
        "Contents/x86_64-win/SilverWave.vst3"
    );
    assert_eq!(
        p(true, "aarch64-apple-darwin", "darwin"),
        "Contents/MacOS/SilverWave"
    );
    assert_eq!(
        p(false, "x86_64-apple-macos", "darwin"),
        "Contents/MacOS/SilverWave"
    );
    assert_eq!(
        p(true, "x86_64-unknown-linux-gnu", "linux"),
        "Contents/x86_64-linux/SilverWave.so"
    );
    assert_eq!(
        p(false, "x86_64-unknown-linux-gnu", "linux"),
        "Contents/x86_64-linux/SilverWave.clap"
    );
    assert_eq!(
        p(true, "aarch64-unknown-linux-gnu", "linux"),
        "Contents/aarch64-linux/SilverWave.so"
    );
    // Unknown OS component falls back to the host layout.
    assert_eq!(
        p(true, "x86_64-unknown-solaris", "windows"),
        "Contents/x86_64-win/SilverWave.vst3"
    );
    assert_eq!(
        p(false, "aarch64-unknown-solaris", "windows"),
        "Contents/arm64-win/SilverWave.clap"
    );
    assert_eq!(
        p(true, "x86_64-unknown-solaris", "linux"),
        "Contents/x86_64-linux/SilverWave.so"
    );
    assert_eq!(
        p(true, "x86_64-unknown-solaris", "darwin"),
        "Contents/MacOS/SilverWave"
    );
    // Shorthand triples use the host arch/OS.
    let arch = std::env::consts::ARCH;
    let arm = arch.contains("aarch64") || arch.contains("arm64");
    let expected = format!(
        "Contents/{}-win/SilverWave.vst3",
        if arm { "arm64" } else { "x86_64" }
    );
    assert_eq!(p(true, "", "windows"), expected);
    assert_eq!(p(true, "x86_64", "darwin"), "Contents/MacOS/SilverWave");
    // The public wrapper resolves the real host.
    assert!(binary_rel_path(true, "x86_64-pc-windows-msvc").ends_with("SilverWave.vst3"));
}

#[test]
fn is_full_triple_cases() {
    assert!(!is_full_triple(""));
    assert!(!is_full_triple("x86_64"));
    assert!(!is_full_triple("a-b"));
    assert!(!is_full_triple("a--c"));
    assert!(is_full_triple("a-b-c"));
    assert!(is_full_triple("  x86_64-pc-windows-msvc "));
}

#[test]
fn find_in_profile_dir_preference() {
    let root = temp_root("find-profile");
    let profile = root.join("debug");
    let deps = profile.join("deps");
    std::fs::create_dir_all(&deps).unwrap();
    assert_eq!(find_in_profile_dir(&profile), None);
    // Non-matching artifacts are ignored.
    std::fs::write(deps.join("other_plugin.rlib"), "x").unwrap();
    std::fs::write(deps.join("libsilverwave_other.so"), "x").unwrap();
    assert_eq!(find_in_profile_dir(&profile), None);
    // rlib in deps.
    let rlib = deps.join("libsilverwave_plugin-abc.rlib");
    std::fs::write(&rlib, "x").unwrap();
    assert_eq!(find_in_profile_dir(&profile), Some(rlib.clone()));
    // Static archive beats the rlib.
    let liba = deps.join("libsilverwave_plugin-abc.a");
    std::fs::write(&liba, "x").unwrap();
    assert_eq!(find_in_profile_dir(&profile), Some(liba));
    // Shared library beats the archive (name/extension case-insensitive).
    let shared = deps.join("libSilverWave_Plugin-x.DLL");
    std::fs::write(&shared, "x").unwrap();
    assert_eq!(find_in_profile_dir(&profile), Some(shared));
    // Exact-name rlib in the profile root beats deps rlib scan, but a
    // shared library anywhere still wins.
    let exact = profile.join("libsilverwave_plugin.rlib");
    std::fs::write(&exact, "x").unwrap();
    std::fs::remove_file(deps.join("libSilverWave_Plugin-x.DLL")).unwrap();
    std::fs::remove_file(deps.join("libsilverwave_plugin-abc.a")).unwrap();
    assert_eq!(find_in_profile_dir(&profile), Some(exact));
    // A directory with a matching name is not an artifact.
    let root2 = temp_root("find-profile-dir");
    std::fs::create_dir_all(root2.join("deps/libsilverwave_plugin-x.so")).unwrap();
    assert_eq!(find_in_profile_dir(&root2), None);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

#[test]
fn find_plugin_artifact_search_order() {
    let ws = temp_root("find-artifact");
    assert_eq!(find_plugin_artifact(&ws, "x86_64", false), None);
    assert_eq!(
        find_plugin_artifact(&ws, "x86_64-pc-windows-msvc", true),
        None
    );
    // Host profile (shorthand triple).
    let deps = ws.join("target/debug/deps");
    std::fs::create_dir_all(&deps).unwrap();
    let host_artifact = deps.join("libsilverwave_plugin-h.rlib");
    std::fs::write(&host_artifact, "x").unwrap();
    assert_eq!(
        find_plugin_artifact(&ws, "x86_64", false),
        Some(host_artifact.clone())
    );
    // Full triple is searched before the host profile.
    let triple_deps = ws.join("target/x86_64-pc-windows-msvc/debug/deps");
    std::fs::create_dir_all(&triple_deps).unwrap();
    let triple_artifact = triple_deps.join("libsilverwave_plugin-t.rlib");
    std::fs::write(&triple_artifact, "x").unwrap();
    assert_eq!(
        find_plugin_artifact(&ws, "x86_64-pc-windows-msvc", false),
        Some(triple_artifact)
    );
    // Falls back to the host profile when the triple dir has nothing.
    assert_eq!(
        find_plugin_artifact(&ws, "aarch64-unknown-linux-gnu", false),
        Some(host_artifact)
    );
    // Release profile is independent of debug.
    assert_eq!(find_plugin_artifact(&ws, "x86_64", true), None);
    let rel_deps = ws.join("target/release/deps");
    std::fs::create_dir_all(&rel_deps).unwrap();
    let rel_artifact = rel_deps.join("libsilverwave_plugin-r.a");
    std::fs::write(&rel_artifact, "x").unwrap();
    assert_eq!(
        find_plugin_artifact(&ws, "x86_64", true),
        Some(rel_artifact)
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn workspace_root_points_at_workspace() {
    let root = workspace_root();
    assert!(root.join("Cargo.toml").is_file(), "{}", root.display());
}

#[test]
fn validate_bundle_missing_and_clap_cases() {
    let root = temp_root("validate-more");
    // Missing bundle root.
    let vst3 = MultiArchPluginBundleLayout::build_vst3_bundle_layout(&root, "0.0.0-test");
    let err = validate_bundle(&vst3, true, None, false).unwrap_err();
    assert!(err.contains("bundle missing"), "{err}");
    // Bundle present but moduleinfo unreadable (absent).
    std::fs::create_dir_all(&vst3.bundle_root).unwrap();
    let err = validate_bundle(&vst3, true, None, false).unwrap_err();
    assert!(err.contains("moduleinfo.json unreadable"), "{err}");
    // CLAP: Info.plist absent, then wrong, then right.
    let clap = MultiArchPluginBundleLayout::build_clap_bundle_layout(&root, "0.0.0-test");
    std::fs::create_dir_all(&clap.bundle_root).unwrap();
    let err = validate_bundle(&clap, false, None, false).unwrap_err();
    assert!(err.contains("Info.plist unreadable"), "{err}");
    let plist = clap.bundle_root.join("Contents/Info.plist");
    std::fs::create_dir_all(plist.parent().unwrap()).unwrap();
    std::fs::write(&plist, "<plist>OtherPlugin</plist>").unwrap();
    let err = validate_bundle(&clap, false, None, false).unwrap_err();
    assert!(err.contains("does not name SilverWave"), "{err}");
    std::fs::write(&plist, "<plist>SilverWave</plist>").unwrap();
    validate_bundle(&clap, false, None, false).unwrap();
    // Requiring a binary without a known destination is an error.
    let err = validate_bundle(&clap, false, None, true).unwrap_err();
    assert!(err.contains("unknown"), "{err}");
    // Non-empty binary satisfies the requirement.
    let dest = clap.bundle_root.join("Contents/x86_64-win/SilverWave.clap");
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, b"bin").unwrap();
    validate_bundle(&clap, false, Some(&dest), true).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copy_tree_recursive_cases() {
    let root = temp_root("copy-tree");
    let src = root.join("src");
    std::fs::create_dir_all(src.join("sub/deep")).unwrap();
    std::fs::write(src.join("a.txt"), "A").unwrap();
    std::fs::write(src.join("sub/b.txt"), "B").unwrap();
    std::fs::write(src.join("sub/deep/c.txt"), "C").unwrap();
    let dst = root.join("dst");
    copy_tree_recursive(&src, &dst).unwrap();
    assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "A");
    assert_eq!(
        std::fs::read_to_string(dst.join("sub/deep/c.txt")).unwrap(),
        "C"
    );
    // Destination is an existing file: directory creation fails.
    let file_dst = root.join("file-dst");
    std::fs::write(&file_dst, "x").unwrap();
    let err = copy_tree_recursive(&src, &file_dst).unwrap_err();
    assert!(err.contains("failed to create directory"), "{err}");
    // Source missing: destination is created, then reading fails.
    let err = copy_tree_recursive(&root.join("nope"), &root.join("dst2")).unwrap_err();
    assert!(err.contains("failed to read directory"), "{err}");
    // Destination child is a directory where a file belongs: copy fails.
    let blocked = root.join("blocked");
    std::fs::create_dir_all(blocked.join("a.txt")).unwrap();
    let err = copy_tree_recursive(&src, &blocked).unwrap_err();
    assert!(err.contains("failed to copy"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cargo_build_failure_message_cases() {
    let msg = cargo_build_failure_message("exit code: 1", b"boom\n", b"ignored");
    assert!(
        msg.contains("cargo build -p silverwave-plugin failed"),
        "{msg}"
    );
    assert!(msg.contains("boom"), "{msg}");
    assert!(!msg.contains("ignored"), "{msg}");
    // Empty/whitespace stderr falls back to stdout.
    let msg = cargo_build_failure_message("exit code: 2", b"  \n", b"from stdout");
    assert!(msg.contains("from stdout"), "{msg}");
    let msg = cargo_build_failure_message("exit code: 3", b"", b"");
    assert!(msg.ends_with(": "), "{msg:?}");
    // Long output is tail-truncated to 1000 chars.
    let long = "y".repeat(1500) + "TAIL";
    let msg = cargo_build_failure_message("exit code: 1", long.as_bytes(), b"");
    assert!(msg.contains("TAIL"), "{msg}");
    assert!(msg.chars().count() <= 1000 + 80, "{msg}");
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[test]
fn sign_tool_failure_message_cases() {
    let bin = std::path::Path::new("some/plugin.bin");
    let msg = sign_tool_failure_message("signtool", bin, "exit code: 1", b"bad cert\n", b"out");
    assert!(msg.contains("signtool failed for"), "{msg}");
    assert!(msg.contains("bad cert"), "{msg}");
    assert!(msg.contains("out"), "{msg}");
    let msg = sign_tool_failure_message("codesign", bin, "exit code: 9", b"", b"");
    assert!(msg.starts_with("codesign failed for"), "{msg}");
}

// The empty-list error is an error on every platform (never a fake
// success); the exact wording is platform-specific, asserted by the
// two cfg-separated tests below. Non-empty tool-present arms on
// Windows are covered by the fake-signtool integration tests.
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[test]
fn sign_binaries_empty_names_missing_binary() {
    let err = sign_binaries(&[], "IDENTITY").unwrap_err();
    assert!(err.contains("no plugin binary"), "{err}");
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
#[test]
fn sign_binaries_unsupported_platform_never_succeeds() {
    let err = sign_binaries(&[], "IDENTITY").unwrap_err();
    assert!(err.contains("not supported"), "{err}");
    let err = sign_binaries(&[PathBuf::from("x.bin")], "IDENTITY").unwrap_err();
    assert!(err.contains("not supported"), "{err}");
}

#[cfg(target_os = "windows")]
#[test]
fn windows_user_plugin_parent_fallbacks() {
    use std::path::PathBuf as PB;
    let local = PB::from(r"C:\Local");
    let profile = PB::from(r"C:\Users\me");
    assert_eq!(
        windows_user_plugin_parent(Some(local.clone()), Some(profile.clone()), true),
        local.join("VST3")
    );
    assert_eq!(
        windows_user_plugin_parent(None, Some(profile.clone()), false),
        profile.join("AppData").join("Local").join("CLAP")
    );
    assert_eq!(
        windows_user_plugin_parent(None, None, true),
        PB::from(r"C:\Users\Public\AppData\Local").join("VST3")
    );
    assert_eq!(
        windows_user_plugin_parent(None, None, false),
        PB::from(r"C:\Users\Public\AppData\Local").join("CLAP")
    );
}
// Fake-signtool PATH tests live in tests/round_bundler_suite.rs:
// this module is under #![forbid(unsafe_code)], and edition 2024
// env mutation needs unsafe. The integration suite compiles a
// gcc-built signtool.exe double and drives the same arms through
// execute_plugin_bundler.

#[test]
fn copy_tree_recursive_subdir_failure_propagates() {
    let root = temp_root("copy-tree-subdir-fail");
    let src = root.join("src");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("sub/b.txt"), "B").unwrap();
    // Destination subdir pre-created as a regular file: the recursive
    // copy cannot create it and the error propagates to the parent call.
    let dst = root.join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(dst.join("sub"), "blocker").unwrap();
    let err = copy_tree_recursive(&src, &dst).unwrap_err();
    assert!(err.contains("failed to create"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}
