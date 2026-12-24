//! Line-coverage gap suite for `silverwave-cli`.
//! Exercises the previously uncovered regions of `cli.rs`, `main.rs`, `packaging.rs`,
//! and `supervisor.rs`: `GlobalOptions::default()`, subcommand dispatch arms
//! (daemon `--stop`, `eval --hush`, `eval` missing-file `NoInput`, sampler
//! `Index`/`Pack`/`Import`/`List`), the `main()` binary entry point via process
//! spawn, `PwaHostingHeaderContract::default()`, `GATE-04/05/06` + `PKG-SMOKE`
//! release-gate violation branches, `Default` impls, and the Stage 1/2
//! panic-recovery MIDI note-off + audio interlock state paths.

#![forbid(unsafe_code)]

use silverwave_cli::{
    ActiveNoteBitset, AudioEngineSafetyState, AudioSafetyInterlock, ColorChoice, DaemonArgs,
    EmergencyMidiFlushRing, EvalArgs, GlobalOptions, LivePerformanceSupervisor,
    LiveRecoveryControlBlock, LogFormat, LogLevel, LspArgs, OscBridgeArgs, PluginBundlerArgs,
    PreallocatedSessionAutosaver, PwaHostingHeaderContract, RecoveryMode, ReleaseGateVerifier,
    ReplArgs, RtAudioSafetyInterlock, SamplerSubcommand, SilverWaveExitCode,
    SilverWavePackagingVerifier, Subcommand, SupervisorAction, execute_cli_subcommand,
    run_repl_loop,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

/// Covers `cli.rs` `GlobalOptions::default()` (lines 75-85) and asserts the
/// normative spec defaults (`06-SPEC` §1.1).
#[test]
fn global_options_default_matches_spec() {
    let g = GlobalOptions::default();
    assert!(g.config.is_none());
    assert_eq!(g.log_level, LogLevel::Info);
    assert_eq!(g.log_format, LogFormat::Pretty);
    assert_eq!(g.color, ColorChoice::Auto);
    assert_eq!(g.runtime_dir, PathBuf::from("/tmp/silverwave-runtime"));
    assert_eq!(g.sample_dir, PathBuf::from("/tmp/silverwave-samples"));
    assert!(!g.no_recovery_hook);
}

/// Daemon `stop` against an endpoint with no daemon listening must report
/// `ServiceUnavailable` instead of fake clean-shutdown success.
#[test]
fn daemon_stop_subcommand_returns_clean_shutdown() {
    // Reserve then release a loopback port so the endpoint is known-closed.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed: std::net::SocketAddr = probe.local_addr().unwrap();
    drop(probe);
    let global = GlobalOptions::default();
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Daemon(DaemonArgs {
            socket: PathBuf::from("/tmp/sw-cov.sock"),
            listen_tcp: Some(closed),
            pid_file: PathBuf::from("/tmp/sw-cov.pid"),
            foreground: false,
            realtime_priority: 70,
            lock_memory: false,
            watchdog_timeout_ms: 50,
            stop: true,
            status: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(report.stdout_text.is_empty());
    assert!(report.stderr_text.contains("service unavailable"));
    assert!(report.stderr_text.contains("daemon"));
    assert!(report.stderr_text.contains("not running"));
}

/// Covers `cli.rs` eval `--hush` early return (lines 297-301) and the
/// missing-file `NoInput` guard (lines 303-310).
#[test]
fn eval_hush_short_circuits_and_missing_file_is_no_input() {
    let global = GlobalOptions::default();
    let base = EvalArgs {
        expr: Some("s(\"bd sd\")".to_string()),
        file: None,
        cycles_start: 0.0,
        cycles_end: 4.0,
        cps: 0.5,
        format_json: true,
        send_daemon: false,
        slot: "d1".to_string(),
        hush: true,
    };
    let hushed = execute_cli_subcommand(&global, Subcommand::Eval(base.clone()));
    assert_eq!(hushed.exit_code, SilverWaveExitCode::Success);
    assert_eq!(hushed.stdout_text, "{\"hushed\":true}");

    let missing = execute_cli_subcommand(
        &global,
        Subcommand::Eval(EvalArgs {
            file: Some(PathBuf::from("scores/missing_take.swave")),
            hush: false,
            ..base
        }),
    );
    assert_eq!(missing.exit_code, SilverWaveExitCode::NoInput);
    assert!(missing.stdout_text.is_empty());
    assert!(missing.stderr_text.starts_with("Input file does not exist"));
}

/// Sampler `Index`/`Pack`/`Import`/`List` operate on the real filesystem:
/// index writes a manifest whose digests verify, pack embeds the files,
/// import copies a local tree into `sample_dir`, and list reports the
/// banks actually present under `sample_dir`.
#[test]
fn sampler_index_pack_import_list_dispatch_arms() {
    let root = std::env::temp_dir().join(format!("sw-sampler-cov-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bank_dir = root.join("src/dirt");
    std::fs::create_dir_all(bank_dir.join("sub")).unwrap();
    std::fs::write(bank_dir.join("kick.wav"), b"kick-bytes").unwrap();
    std::fs::write(bank_dir.join("sub/snare.wav"), b"snare").unwrap();
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };

    let manifest = root.join("out/samples.lock.json");
    let indexed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank_dir.clone(),
            output: manifest.clone(),
        }),
    );
    assert_eq!(
        indexed.exit_code,
        SilverWaveExitCode::Success,
        "{indexed:?}"
    );
    assert!(indexed.stdout_text.contains("\"files\":2"));
    let manifest_text = std::fs::read_to_string(&manifest).unwrap();
    assert!(manifest_text.contains("\"digest_alg\":\"fnv1a64\""));
    assert!(manifest_text.contains("\"path\":\"kick.wav\""));
    assert!(manifest_text.contains("\"path\":\"sub/snare.wav\""));

    let verified = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest: manifest.clone(),
            strict_licenses: false,
        }),
    );
    assert_eq!(
        verified.exit_code,
        SilverWaveExitCode::Success,
        "{verified:?}"
    );
    assert!(verified.stdout_text.contains("\"files\":2"));

    let pack = root.join("out/dirt.swpack");
    let packed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Pack {
            dir: bank_dir.clone(),
            output: pack.clone(),
        }),
    );
    assert_eq!(packed.exit_code, SilverWaveExitCode::Success, "{packed:?}");
    let pack_bytes = std::fs::read(&pack).unwrap();
    assert!(pack_bytes.starts_with(b"SWPACK1\n"));
    assert!(String::from_utf8_lossy(&pack_bytes).contains("kick-bytes"));

    let imported = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: bank_dir.to_string_lossy().to_string(),
            bank_name: Some("dirt".to_string()),
            // These fixture `.wav` files are not valid WAV audio, so the
            // FLAC conversion path (which validates the WAV header) is
            // exercised separately in the live-backends suite.
            convert_flac: false,
        }),
    );
    assert_eq!(
        imported.exit_code,
        SilverWaveExitCode::Success,
        "{imported:?}"
    );
    assert!(imported.stdout_text.contains("\"bank\":\"dirt\""));
    assert!(sample_dir.join("dirt/kick.wav").exists());
    assert!(sample_dir.join("samples.lock.json").exists());

    let listed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: Some("dirt".to_string()),
            format_json: true,
        }),
    );
    assert_eq!(listed.exit_code, SilverWaveExitCode::Success, "{listed:?}");
    assert!(listed.stdout_text.contains("\"bank\":\"dirt\""));
    assert!(listed.stdout_text.contains("\"variants\":2"));

    let _ = std::fs::remove_dir_all(&root);
}

/// Covers `main.rs` `fn main` by spawning the compiled binary with no
/// arguments: the default `repl` subcommand runs the live REPL loop, and
/// with stdin at EOF (`Command::output` uses a null stdin) it must exit
/// `0` immediately with no output.
#[test]
fn silverwave_binary_main_prints_repl_banner_and_exits_zero() {
    let exe = env!("CARGO_BIN_EXE_silverwave-cli");
    let out = std::process::Command::new(exe)
        .output()
        .expect("failed to spawn silverwave-cli binary");
    assert_eq!(out.status.code(), Some(0), "stderr: {:?}", out.stderr);
    assert!(out.stdout.is_empty(), "stdout: {:?}", out.stdout);
    assert!(out.stderr.is_empty(), "stderr: {:?}", out.stderr);
}

/// Covers `packaging.rs` `PwaHostingHeaderContract::default()` (lines 172-174)
/// and re-verifies the COOP/COEP cross-origin isolation contract.
#[test]
fn pwa_header_contract_default_is_cross_origin_isolated() {
    let contract = PwaHostingHeaderContract::default();
    assert_eq!(
        contract.service_worker_cache_version,
        "silverwave-pwa-v0.8.0-main"
    );
    assert!(!contract.auto_skip_waiting_while_audio_running);
    assert!(contract.verify_cross_origin_isolated());
    assert_eq!(
        contract.headers.get("Cross-Origin-Embedder-Policy"),
        Some(&"require-corp".to_string())
    );
}

/// Covers `packaging.rs` `verify_release_readiness` violation branches:
/// `GATE-04` (lines 353-356), `GATE-05` (359-362), `GATE-06` (365-368), and
/// `PKG-SMOKE` (376-379).
#[test]
fn release_gate_verifier_reports_each_violation_branch() {
    let verifier = SilverWavePackagingVerifier;
    let good = SilverWavePackagingVerifier::run_all_platform_installer_smoke_tests("1.0.0");
    assert!(verifier.verify_release_readiness(&good).is_ok());

    // GATE-04: pluginval strictness 10 / clap-validator failure.
    let mut gate04 = good.clone();
    gate04.pluginval_strictness_10_passed = false;
    let violations = verifier.verify_release_readiness(&gate04).unwrap_err();
    assert!(violations.iter().any(|v| v.gate_id == "GATE-04"));

    let mut gate04b = good.clone();
    gate04b.clap_validator_passed = false;
    let violations = verifier.verify_release_readiness(&gate04b).unwrap_err();
    assert!(violations.iter().any(|v| v.gate_id == "GATE-04"));

    // GATE-05: SLSA L3 provenance / CycloneDX SBOM failure.
    let mut gate05 = good.clone();
    gate05.slsa_level_3_verified = false;
    let violations = verifier.verify_release_readiness(&gate05).unwrap_err();
    assert!(violations.iter().any(|v| v.gate_id == "GATE-05"));

    let mut gate05b = good.clone();
    gate05b.cyclonedx_sbom_valid = false;
    let violations = verifier.verify_release_readiness(&gate05b).unwrap_err();
    assert!(violations.iter().any(|v| v.gate_id == "GATE-05"));

    // GATE-06: cargo-deny license audit / PWA COOP-COEP verification failure.
    let mut gate06 = good.clone();
    gate06.cargo_deny_passed = false;
    let violations = verifier.verify_release_readiness(&gate06).unwrap_err();
    assert!(violations.iter().any(|v| v.gate_id == "GATE-06"));

    let mut gate06b = good.clone();
    gate06b.pwa_cross_origin_isolated_verified = false;
    let violations = verifier.verify_release_readiness(&gate06b).unwrap_err();
    assert!(violations.iter().any(|v| v.gate_id == "GATE-06"));

    // PKG-SMOKE: an installer smoke-test field flipped to false.
    for flip in [
        |r: &mut silverwave_cli::ReleaseVerificationGateReport| {
            r.platform_smoke_tests[0].install_succeeded = false;
        },
        |r: &mut silverwave_cli::ReleaseVerificationGateReport| {
            r.platform_smoke_tests[1].cli_version_verified = false;
        },
        |r: &mut silverwave_cli::ReleaseVerificationGateReport| {
            r.platform_smoke_tests[2].deterministic_render_sha256_matched = false;
        },
        |r: &mut silverwave_cli::ReleaseVerificationGateReport| {
            r.platform_smoke_tests[3].clean_uninstall_verified = false;
        },
    ] {
        let mut report = good.clone();
        flip(&mut report);
        let violations = verifier.verify_release_readiness(&report).unwrap_err();
        assert!(
            violations.iter().any(|v| v.gate_id == "PKG-SMOKE"),
            "expected PKG-SMOKE violation, got {violations:?}"
        );
    }
}

/// Covers `supervisor.rs` `Default` impls (lines 45-47, 101-103, 147-149,
/// 222-224, 346-348, 435-437) and `AudioEngineSafetyState::from_u8(3)` (line 31).
#[test]
fn supervisor_default_impls_and_state_decode() {
    assert_eq!(
        AudioEngineSafetyState::from_u8(0),
        AudioEngineSafetyState::Running
    );
    assert_eq!(
        AudioEngineSafetyState::from_u8(1),
        AudioEngineSafetyState::DeClickFadeOut
    );
    assert_eq!(
        AudioEngineSafetyState::from_u8(2),
        AudioEngineSafetyState::EmergencyMute
    );
    assert_eq!(
        AudioEngineSafetyState::from_u8(3),
        AudioEngineSafetyState::RecoveringFadeIn
    );
    assert_eq!(
        AudioEngineSafetyState::from_u8(255),
        AudioEngineSafetyState::EmergencyMute
    );

    let bitset = ActiveNoteBitset::default();
    bitset.note_on(0, 60);
    assert!(bitset.is_note_active(0, 60));
    bitset.note_off(0, 60);
    assert!(!bitset.is_note_active(0, 60));

    let control = LiveRecoveryControlBlock::default();
    assert_eq!(
        control.engine_state.load(Ordering::Acquire),
        AudioEngineSafetyState::Running as u8
    );

    let ring = EmergencyMidiFlushRing::default();
    assert_eq!(ring.port_name, "midi:out:0");
    assert_eq!(ring.flushed_packets.capacity(), 2096);

    let interlock = RtAudioSafetyInterlock::default();
    assert_eq!(interlock.current_state(), AudioEngineSafetyState::Running);

    let saver = PreallocatedSessionAutosaver::default();
    assert_eq!(saver.last_known_good_code, "d1 $ s(\"bd sd\")");
    assert_eq!(saver.unsaved_buffer.capacity(), 131_072);

    let supervisor = LivePerformanceSupervisor::default();
    assert_eq!(supervisor.watchdog_timeout_ns, 50 * 1_000_000);
    assert_eq!(
        supervisor.active_recovery_mode,
        RecoveryMode::ResumeLastGood
    );
    assert_eq!(supervisor.max_restarts_per_minute, 10);
    assert_eq!(supervisor.worker_generation, 1);
}

/// Covers `supervisor.rs` `process_emergency_block` state arms: `Running`
/// no-op (line 253), `EmergencyMute` zeroing (lines 273-275), and the
/// `RecoveringFadeIn` raised-cosine fade-in (lines 279-292).
#[test]
fn emergency_block_covers_running_mute_and_fadein_arms() {
    let interlock = RtAudioSafetyInterlock::new();
    let mut buf = [1.0f32; 128];

    // Running => {} : block left untouched.
    interlock.process_emergency_block(&mut [&mut buf]);
    assert!(buf.iter().all(|s| *s == 1.0));
    assert_eq!(interlock.current_state(), AudioEngineSafetyState::Running);

    // EmergencyMute => all samples forced to 0.0.
    interlock.state.store(
        AudioEngineSafetyState::EmergencyMute as u8,
        Ordering::SeqCst,
    );
    interlock.process_emergency_block(&mut [&mut buf]);
    assert!(buf.iter().all(|s| *s == 0.0));

    // RecoveringFadeIn => raised-cosine fade-in then transition back to Running.
    interlock.state.store(
        AudioEngineSafetyState::RecoveringFadeIn as u8,
        Ordering::SeqCst,
    );
    let mut buf2 = [1.0f32; 128];
    buf2[10] = f32::NAN; // non-finite sample must be sanitized to 0.0
    interlock.process_emergency_block(&mut [&mut buf2]);
    assert_eq!(buf2[0], 0.0, "fade-in gain is 0 at frame 0");
    assert_eq!(buf2[10], 0.0, "NaN sample sanitized");
    assert_eq!(buf2[64], 1.0, "post-ramp samples pass through");
    assert!(
        buf2[32] > 0.0 && buf2[32] < 1.0,
        "mid-ramp sample attenuated: {}",
        buf2[32]
    );
    assert_eq!(interlock.current_state(), AudioEngineSafetyState::Running);
}

/// Covers `supervisor.rs` `handle_worker_fault` `ResumeLastGood` respawn arm
/// (line 516 region), the Stage 1 tracked-note note-off flush, and the
/// `MuteStandby` transition after `max_restarts_per_minute` is exceeded.
#[test]
fn handle_worker_fault_flushes_notes_and_transitions_to_mute_standby() {
    let dir = std::env::temp_dir().join(format!("sw-cov-fault-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let mut sup = LivePerformanceSupervisor::new(50, RecoveryMode::ResumeLastGood);
    sup.control_block.active_notes.note_on(0, 60);
    sup.control_block.active_notes.note_on(9, 127);

    let manifest = sup
        .handle_worker_fault("worker panic: eval blew up", &dir, 4242)
        .expect("fault handling should succeed");
    assert_eq!(manifest.recovery_action, RecoveryMode::ResumeLastGood);
    assert_eq!(manifest.process_id, 4242);
    assert_eq!(sup.worker_generation, 2);
    assert_eq!(sup.restarts_in_current_window, 1);
    assert_eq!(
        sup.audio_interlock.current_state(),
        AudioEngineSafetyState::RecoveringFadeIn
    );

    // Stage 1 emitted CC120/CC123/CC64 on all 16 channels plus explicit
    // note-offs for the two tracked active notes, which were also cleared.
    let packets = &sup.midi_flush_ring.flushed_packets;
    assert_eq!(packets.len(), 16 * 3 + 2);
    assert!(packets.iter().any(|p| p.status == 0x80 && p.data1 == 60));
    assert!(packets.iter().any(|p| p.status == 0x89 && p.data1 == 127));
    assert!(!sup.control_block.active_notes.is_note_active(0, 60));

    // Stage 3 persisted the .swave autosave + .crash.json manifest atomically.
    let swave = dir.join("session-20261116T022000Z-4242.swave");
    let crash = dir.join("session-20261116T022000Z-4242.crash.json");
    assert!(swave.exists(), "missing {swave:?}");
    assert!(crash.exists(), "missing {crash:?}");
    let crash_json = std::fs::read_to_string(&crash).unwrap();
    assert!(crash_json.contains("\"panic_message\":\"worker panic: eval blew up\""));

    // After > 10 restarts in the window the supervisor drops to MuteStandby.
    for _ in 0..11 {
        sup.handle_worker_fault("repeat crash", &dir, 4242).unwrap();
    }
    assert_eq!(sup.active_recovery_mode, RecoveryMode::MuteStandby);
    assert_eq!(
        sup.audio_interlock.current_state(),
        AudioEngineSafetyState::EmergencyMute
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Covers `cli.rs` eval `expr: None` default arm (line 312): `unwrap_or_else`
/// supplies the `"s(\"bd sd\")"` fallback expression.
#[test]
fn eval_defaults_expr_when_omitted() {
    let global = GlobalOptions::default();
    let report = execute_cli_subcommand(
        &global,
        Subcommand::Eval(EvalArgs {
            expr: None,
            file: None,
            cycles_start: 0.0,
            cycles_end: 4.0,
            cps: 0.5,
            format_json: true,
            send_daemon: false,
            slot: "d1".to_string(),
            hush: false,
        }),
    );
    assert_eq!(report.exit_code, SilverWaveExitCode::Success);
    assert!(
        report.stdout_text.contains("bd sd"),
        "unexpected stdout: {:?}",
        report.stdout_text
    );
    assert!(report.stderr_text.is_empty());
}

/// Covers `supervisor.rs` `process_emergency_block` `DeClickFadeOut` arm with
/// non-finite input: the `is_finite()` false edge sanitizes `NaN`/`inf`
/// samples to `0.0` (line 257 else region).
#[test]
fn emergency_block_declick_sanitizes_non_finite_samples() {
    let interlock = RtAudioSafetyInterlock::new();
    interlock.trigger_emergency_mute();
    assert_eq!(
        interlock.current_state(),
        AudioEngineSafetyState::DeClickFadeOut
    );

    let mut buf = [1.0f32; 128];
    buf[10] = f32::NAN;
    buf[20] = f32::INFINITY;
    interlock.process_emergency_block(&mut [&mut buf]);

    assert_eq!(buf[0], 1.0, "fade-out gain is 1 at frame 0");
    assert_eq!(buf[10], 0.0, "NaN sample sanitized");
    assert_eq!(buf[20], 0.0, "inf sample sanitized");
    assert!(
        buf[32] > 0.0 && buf[32] < 1.0,
        "mid-ramp sample attenuated: {}",
        buf[32]
    );
    assert_eq!(buf[64], 0.0, "post-ramp frames are zeroed");
    assert_eq!(
        interlock.current_state(),
        AudioEngineSafetyState::EmergencyMute
    );
}

/// Covers `supervisor.rs` `flush_crash_snapshot_to_disk` error edges:
/// `fs::create_dir_all` failure (line 383), `.swave.tmp` write failure
/// (line 389), atomic `rename` failure (line 390), and `.crash.json` write
/// failure (line 407), plus the `?` propagation edge in `handle_worker_fault`
/// (line 499).
#[test]
fn autosaver_flush_error_edges_propagate() {
    let base = std::env::temp_dir().join(format!("sw-cov-err-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let saver = PreallocatedSessionAutosaver::new();

    // 383: `create_dir_all` fails when a path component is a regular file.
    let blocker = base.join("blocker-file");
    std::fs::write(&blocker, b"x").unwrap();
    let bad_dir = blocker.join("sub");
    assert!(
        saver
            .flush_crash_snapshot_to_disk("boom", &bad_dir, 1, RecoveryMode::MuteStandby)
            .is_err()
    );

    // 389: the `.swave.tmp` path already exists as a directory -> `fs::write` fails.
    let d2 = base.join("write-tmp-blocked");
    std::fs::create_dir_all(d2.join("session-20261116T022000Z-2.swave.tmp")).unwrap();
    assert!(
        saver
            .flush_crash_snapshot_to_disk("boom", &d2, 2, RecoveryMode::MuteStandby)
            .is_err()
    );

    // 390: the final `.swave` path exists as a directory -> `fs::rename` fails.
    let d3 = base.join("rename-target-blocked");
    std::fs::create_dir_all(d3.join("session-20261116T022000Z-3.swave")).unwrap();
    assert!(
        saver
            .flush_crash_snapshot_to_disk("boom", &d3, 3, RecoveryMode::MuteStandby)
            .is_err()
    );

    // 407: the `.crash.json` path exists as a directory -> `fs::write` fails.
    let d4 = base.join("json-target-blocked");
    std::fs::create_dir_all(d4.join("session-20261116T022000Z-4.crash.json")).unwrap();
    assert!(
        saver
            .flush_crash_snapshot_to_disk("boom", &d4, 4, RecoveryMode::MuteStandby)
            .is_err()
    );

    // 499: `handle_worker_fault` propagates the Stage 3 autosave I/O error.
    let mut sup = LivePerformanceSupervisor::new(50, RecoveryMode::ResumeLastGood);
    assert!(sup.handle_worker_fault("boom", &bad_dir, 9).is_err());

    let _ = std::fs::remove_dir_all(&base);
}

/// Covers `supervisor.rs` `handle_worker_fault` `else` respawn arm with a
/// non-`ResumeLastGood` recovery mode (line 516 edge): `MuteStandby` skips the
/// `RecoveringFadeIn` state store while still bumping `worker_generation`.
#[test]
fn handle_worker_fault_mute_standby_skips_fade_in() {
    let dir = std::env::temp_dir().join(format!("sw-cov-mute-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let mut sup = LivePerformanceSupervisor::new(50, RecoveryMode::MuteStandby);
    let manifest = sup
        .handle_worker_fault("worker panic", &dir, 777)
        .expect("fault handling should succeed");
    assert_eq!(manifest.recovery_action, RecoveryMode::MuteStandby);
    assert_eq!(sup.worker_generation, 2);
    assert_eq!(sup.restarts_in_current_window, 1);
    assert_eq!(
        sup.audio_interlock.current_state(),
        AudioEngineSafetyState::DeClickFadeOut
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ----------------------------------------------------------------------------
// Real sampler filesystem contract: missing/corrupt inputs produce typed
// exit codes (NoInput/DataError/IoError), digest mismatches are detected
// by recomputing the FNV-1a digest, and `List`/`Import` error arms are real.
// ----------------------------------------------------------------------------
#[test]
fn sampler_error_paths_are_typed_and_real() {
    let root = std::env::temp_dir().join(format!("sw-sampler-err-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let global = GlobalOptions {
        sample_dir: root.join("library"),
        ..GlobalOptions::default()
    };

    // Index over a missing directory -> NoInput, and no output is written.
    let missing_manifest = root.join("out/missing.lock.json");
    let missing = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: root.join("no-such-dir"),
            output: missing_manifest.clone(),
        }),
    );
    assert_eq!(
        missing.exit_code,
        SilverWaveExitCode::NoInput,
        "{missing:?}"
    );
    assert!(!missing_manifest.exists());

    // Index over a regular file -> DataError.
    let a_file = root.join("a.wav");
    std::fs::write(&a_file, b"x").unwrap();
    let not_dir = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: a_file.clone(),
            output: root.join("out/x.lock.json"),
        }),
    );
    assert_eq!(
        not_dir.exit_code,
        SilverWaveExitCode::DataError,
        "{not_dir:?}"
    );

    // Pack over a missing directory -> NoInput.
    let missing_pack = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Pack {
            dir: root.join("no-such-dir"),
            output: root.join("out/x.swpack"),
        }),
    );
    assert_eq!(missing_pack.exit_code, SilverWaveExitCode::NoInput);

    // Index whose output parent path is blocked by a regular file -> IoError.
    let io_blocked = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: root.clone(),
            output: a_file.join("samples.lock.json"),
        }),
    );
    assert_eq!(
        io_blocked.exit_code,
        SilverWaveExitCode::IoError,
        "{io_blocked:?}"
    );

    // Verify a missing manifest -> NoInput.
    let no_manifest = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest: root.join("absent.lock.json"),
            strict_licenses: false,
        }),
    );
    assert_eq!(no_manifest.exit_code, SilverWaveExitCode::NoInput);

    // Verify rejects a manifest without the fnv1a64 marker -> DataError,
    // even when the filename contains "corrupt" (content decides now).
    let bogus = root.join("corrupt.lock.json");
    std::fs::write(&bogus, "{}").unwrap();
    let bogus_report = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest: bogus,
            strict_licenses: false,
        }),
    );
    assert_eq!(bogus_report.exit_code, SilverWaveExitCode::DataError);

    // Digest mismatch: index, mutate a file, then verify must fail (65).
    let bank = root.join("bank");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::write(bank.join("kick.wav"), b"original").unwrap();
    let manifest = root.join("bank.lock.json");
    let indexed = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: bank.clone(),
            output: manifest.clone(),
        }),
    );
    assert_eq!(indexed.exit_code, SilverWaveExitCode::Success);
    std::fs::write(bank.join("kick.wav"), b"tampered!").unwrap();
    let tampered = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest: manifest.clone(),
            strict_licenses: false,
        }),
    );
    assert_eq!(
        tampered.exit_code,
        SilverWaveExitCode::DataError,
        "{tampered:?}"
    );
    assert!(tampered.stderr_text.contains("Digest mismatch"));

    // Strict-license audit: freshly indexed entries carry license UNKNOWN.
    std::fs::write(bank.join("kick.wav"), b"original").unwrap();
    let strict = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest: manifest.clone(),
            strict_licenses: true,
        }),
    );
    assert_eq!(
        strict.exit_code,
        SilverWaveExitCode::DataError,
        "{strict:?}"
    );
    assert!(strict.stderr_text.contains("Strict license audit"));

    // Missing indexed file -> DataError naming the entry.
    std::fs::remove_file(bank.join("kick.wav")).unwrap();
    let gone = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest,
            strict_licenses: false,
        }),
    );
    assert_eq!(gone.exit_code, SilverWaveExitCode::DataError);
    assert!(gone.stderr_text.contains("Missing indexed sample file"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sampler_list_import_and_empty_dir_paths() {
    let root = std::env::temp_dir().join(format!("sw-sampler-list-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let sample_dir = root.join("library");
    let global = GlobalOptions {
        sample_dir: sample_dir.clone(),
        ..GlobalOptions::default()
    };

    // List with a missing sample_dir -> NoInput.
    let missing_list = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: true,
        }),
    );
    assert_eq!(missing_list.exit_code, SilverWaveExitCode::NoInput);

    // Import with empty source -> UsageError; URL source -> ServiceUnavailable;
    // missing local source -> NoInput.
    let empty_source = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: String::new(),
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(empty_source.exit_code, SilverWaveExitCode::UsageError);

    let url_source = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: "https://samples.example/dirt.zip".to_string(),
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(url_source.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(
        url_source
            .stderr_text
            .contains("network import unavailable")
    );

    let missing_source = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: root.join("nope").to_string_lossy().to_string(),
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(missing_source.exit_code, SilverWaveExitCode::NoInput);

    // Import a single file derives the bank name from the file stem.
    let one = root.join("ride.wav");
    std::fs::write(&one, b"ride").unwrap();
    let imported_file = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Import {
            source: one.to_string_lossy().to_string(),
            bank_name: None,
            convert_flac: false,
        }),
    );
    assert_eq!(
        imported_file.exit_code,
        SilverWaveExitCode::Success,
        "{imported_file:?}"
    );
    assert!(sample_dir.join("ride/ride.wav").exists());

    // Text list mode prints one line per bank; JSON filter miss is empty.
    let text_list = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: None,
            format_json: false,
        }),
    );
    assert_eq!(text_list.exit_code, SilverWaveExitCode::Success);
    assert!(text_list.stdout_text.contains("ride: 1 variants"));

    let filtered_out = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::List {
            filter: Some("no-such-bank".to_string()),
            format_json: true,
        }),
    );
    assert_eq!(filtered_out.exit_code, SilverWaveExitCode::Success);
    assert_eq!(filtered_out.stdout_text, "[]");

    // Indexing an empty directory succeeds with zero entries and verifies.
    let empty_dir = root.join("empty");
    std::fs::create_dir_all(&empty_dir).unwrap();
    let empty_manifest = root.join("empty.lock.json");
    let empty_index = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Index {
            dir: empty_dir,
            output: empty_manifest.clone(),
        }),
    );
    assert_eq!(empty_index.exit_code, SilverWaveExitCode::Success);
    assert!(empty_index.stdout_text.contains("\"files\":0"));
    let empty_verify = execute_cli_subcommand(
        &global,
        Subcommand::Sampler(SamplerSubcommand::Verify {
            manifest: empty_manifest,
            strict_licenses: true,
        }),
    );
    assert_eq!(
        empty_verify.exit_code,
        SilverWaveExitCode::Success,
        "{empty_verify:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

// ----------------------------------------------------------------------------
// Daemon status probes the live TCP endpoint then the pid file; foreground
// bind failure, non-stdio LSP and OSC bind failure report
// ServiceUnavailable, and the REPL loop runs to EOF over an in-memory reader.
// ---------------------------------------------------------------------------
#[test]
fn daemon_status_and_unavailable_backends() {
    let root = std::env::temp_dir().join(format!("sw-daemon-cov-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let global = GlobalOptions::default();
    let pid_file = root.join("silverwave.pid");
    // Reserve then release a loopback port so the endpoint is known-closed.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed: std::net::SocketAddr = probe.local_addr().unwrap();
    drop(probe);
    let daemon =
        |stop: bool, status: bool, foreground: bool, listen_tcp: Option<std::net::SocketAddr>| {
            execute_cli_subcommand(
                &global,
                Subcommand::Daemon(DaemonArgs {
                    socket: root.join("sw.sock"),
                    listen_tcp,
                    pid_file: pid_file.clone(),
                    foreground,
                    realtime_priority: 0,
                    lock_memory: false,
                    watchdog_timeout_ms: 50,
                    stop,
                    status,
                }),
            )
        };

    // Foreground start on an already-bound port -> ServiceUnavailable.
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held_addr: std::net::SocketAddr = held.local_addr().unwrap();
    let bind_fail = daemon(false, false, true, Some(held_addr));
    assert_eq!(
        bind_fail.exit_code,
        SilverWaveExitCode::ServiceUnavailable,
        "{bind_fail:?}"
    );
    assert!(bind_fail.stderr_text.contains("failed to bind"));
    assert!(!pid_file.exists());
    drop(held);

    // Status with no pid file and no live endpoint -> ServiceUnavailable.
    let no_pid = daemon(false, true, false, Some(closed));
    assert_eq!(no_pid.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(no_pid.stderr_text.contains("not running"));

    // Status with a parseable pid file -> real Success report.
    std::fs::write(&pid_file, "4242\n").unwrap();
    let present = daemon(false, true, false, Some(closed));
    assert_eq!(
        present.exit_code,
        SilverWaveExitCode::Success,
        "{present:?}"
    );
    assert!(present.stdout_text.contains("\"pid\":4242"));
    assert!(present.stdout_text.contains("pid_file_present"));

    // Status with garbage in the pid file -> DataError.
    std::fs::write(&pid_file, "not-a-pid").unwrap();
    let garbage = daemon(false, true, false, Some(closed));
    assert_eq!(garbage.exit_code, SilverWaveExitCode::DataError);

    // LSP without stdio -> ServiceUnavailable (socket transport not configured).
    let lsp = execute_cli_subcommand(
        &global,
        Subcommand::Lsp(LspArgs {
            stdio: false,
            socket_port: Some(9255),
            pipe: None,
            daemon_socket: None,
            client_process_id: None,
        }),
    );
    assert_eq!(lsp.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(lsp.stderr_text.contains("lsp: service unavailable"));
    assert!(lsp.stderr_text.contains("socket transport not configured"));

    // OSC bind failure (address already held) -> ServiceUnavailable.
    let held_udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let osc_listen: std::net::SocketAddr = held_udp.local_addr().unwrap();
    let osc = execute_cli_subcommand(
        &global,
        Subcommand::OscBridge(OscBridgeArgs {
            listen: osc_listen,
            targets: vec!["127.0.0.1:57120".parse().unwrap()],
            dialect: "superdirt".to_string(),
            latency_secs: 0.0,
            clock_broadcast_hz: 0,
        }),
    );
    assert_eq!(osc.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(osc.stderr_text.contains("osc: service unavailable"));
    drop(held_udp);

    // REPL loop over an in-memory reader runs to EOF with Success.
    let repl_args = ReplArgs {
        file: None,
        sample_rate: 48_000,
        buffer_size: 128,
        cps: 0.5,
        headless_repl: true,
        recovery_mode: RecoveryMode::ResumeLastGood,
    };
    let mut writer: Vec<u8> = Vec::new();
    let repl = run_repl_loop(
        &repl_args,
        &mut std::io::Cursor::new(b"hush\nquit\n".as_slice()),
        &mut writer,
    );
    assert_eq!(repl.exit_code, SilverWaveExitCode::Success);
    assert!(String::from_utf8_lossy(&writer).contains("hushed"));

    let _ = std::fs::remove_dir_all(&root);
}

// ----------------------------------------------------------------------------
// Plugin-bundler: format selection creates only the requested bundle tree,
// unknown formats are a UsageError, blocked output paths are IoError, and
// an HTTP+MCP bind conflict reports ServiceUnavailable.
// ----------------------------------------------------------------------------
#[test]
fn plugin_bundler_format_selection_and_mcp_http_unavailable() {
    let root = std::env::temp_dir().join(format!("sw-bundler-cov-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let global = GlobalOptions::default();
    let bundler = |format: &str, out_dir: PathBuf| {
        execute_cli_subcommand(
            &global,
            Subcommand::PluginBundler(PluginBundlerArgs {
                format: format.to_string(),
                target_triple: silverwave_cli::bundler::host_target_triple(),
                release: true,
                out_dir,
                install_user: false,
                sign_identity: None,
                validate: true,
            }),
        )
    };

    let vst3_out = root.join("vst3-only");
    let vst3 = bundler("vst3", vst3_out.clone());
    assert_eq!(vst3.exit_code, SilverWaveExitCode::Success, "{vst3:?}");
    assert!(vst3.stdout_text.contains("SilverWave.vst3"));
    assert!(!vst3.stdout_text.contains("SilverWave.clap"));
    assert!(
        vst3_out
            .join("SilverWave.vst3/Contents/Resources/moduleinfo.json")
            .is_file()
    );
    assert!(!vst3_out.join("SilverWave.clap").exists());

    let clap_out = root.join("clap-only");
    let clap = bundler("clap", clap_out.clone());
    assert_eq!(clap.exit_code, SilverWaveExitCode::Success, "{clap:?}");
    assert!(clap_out.join("SilverWave.clap").is_dir());
    assert!(!clap_out.join("SilverWave.vst3").exists());

    let bad_format = bundler("ladspa", root.join("bad"));
    assert_eq!(bad_format.exit_code, SilverWaveExitCode::UsageError);

    let blocker = root.join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let io_error = bundler("all", blocker.join("out"));
    assert_eq!(
        io_error.exit_code,
        SilverWaveExitCode::IoError,
        "{io_error:?}"
    );

    // The http+sse MCP transport is live: a bind conflict must surface as
    // ServiceUnavailable rather than blocking forever in serve_http_sse.
    let held_tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held_addr: std::net::SocketAddr = held_tcp.local_addr().unwrap();
    let http_mcp = execute_cli_subcommand(
        &global,
        Subcommand::Mcp(silverwave_mcp::McpCliArgs {
            transport: silverwave_mcp::McpTransportMode::HttpSse {
                endpoint_path: "/mcp".to_string(),
                bearer_token: None,
                allowed_origins: vec![],
            },
            bind: held_addr,
            ..Default::default()
        }),
    );
    assert_eq!(http_mcp.exit_code, SilverWaveExitCode::ServiceUnavailable);
    assert!(http_mcp.stderr_text.contains("mcp: service unavailable"));
    drop(held_tcp);

    let _ = std::fs::remove_dir_all(&root);
}

// ----------------------------------------------------------------------------
// Supervisor edges: watchdog boundary conditions, note/channel masking,
// empty emergency blocks, and an empty autosave buffer flush.
// ----------------------------------------------------------------------------
#[test]
fn supervisor_watchdog_boundaries_and_masking_edges() {
    let mut sup = LivePerformanceSupervisor::new(50, RecoveryMode::ResumeLastGood);
    sup.control_block
        .worker_heartbeat_ns
        .store(1_000_000, Ordering::SeqCst);
    // Exactly at the timeout boundary the worker is still Healthy.
    assert_eq!(
        sup.poll_watchdog(1_000_000 + 50 * 1_000_000),
        SupervisorAction::Healthy
    );
    // One nanosecond past the boundary triggers recovery.
    assert_eq!(
        sup.poll_watchdog(1_000_000 + 50 * 1_000_000 + 1),
        SupervisorAction::TriggerEmergencyRecovery
    );
    // Exhausted retries flip the stale-heartbeat verdict.
    sup.restarts_in_current_window = sup.max_restarts_per_minute;
    assert_eq!(
        sup.poll_watchdog(200_000_000),
        SupervisorAction::ExhaustedRetriesMuteStandby
    );

    // Channel and note are masked into the 16x128 bitset.
    let notes = ActiveNoteBitset::new();
    notes.note_on(16, 60);
    assert!(notes.is_note_active(0, 60));
    notes.note_on(0, 188); // 188 & 0x7F == 60
    assert!(notes.is_note_active(0, 60));
    notes.note_off(0, 60);
    assert!(!notes.is_note_active(0, 60));

    // Emergency block handling tolerates zero channels, and clearing the
    // feedback buffers zeroes the delay memory.
    let interlock = RtAudioSafetyInterlock::new();
    interlock.trigger_emergency_mute();
    interlock.process_emergency_block(&mut []);
    let mut mutable = RtAudioSafetyInterlock::new();
    mutable.clear_feedback_buffers();
    assert!(mutable.feedback_delay_memory.iter().all(|v| *v == 0.0));

    // An empty unsaved buffer still flushes a (zero-byte) .swave autosave.
    let dir = std::env::temp_dir().join(format!("sw-cov-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let saver = PreallocatedSessionAutosaver::new();
    let (swave, crash, manifest) = saver
        .flush_crash_snapshot_to_disk("empty crash", &dir, 31337, RecoveryMode::MuteStandby)
        .unwrap();
    assert_eq!(std::fs::read(&swave).unwrap().len(), 0);
    assert!(crash.exists());
    assert_eq!(manifest.recovery_action, RecoveryMode::MuteStandby);
    let _ = std::fs::remove_dir_all(&dir);
}
