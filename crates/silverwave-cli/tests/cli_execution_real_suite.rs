#![forbid(unsafe_code)]

use silverwave_cli::*;
use std::path::PathBuf;

fn cli_binary() -> &'static str {
    env!("CARGO_BIN_EXE_silverwave-cli")
}

#[test]
fn binary_entrypoint_handles_help_version_output_and_errors() {
    for arg in ["help", "--help", "-h"] {
        let output = std::process::Command::new(cli_binary())
            .arg(arg)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("silverwave commands"));
    }
    for arg in ["version", "--version"] {
        let output = std::process::Command::new(cli_binary())
            .arg(arg)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(!String::from_utf8_lossy(&output.stdout).trim().is_empty());
    }

    let eval = std::process::Command::new(cli_binary())
        .args(["eval", "--expr", "bd sd"])
        .output()
        .unwrap();
    assert!(eval.status.success());
    assert!(String::from_utf8_lossy(&eval.stdout).contains("evaluated ok"));

    let bad_eval = std::process::Command::new(cli_binary())
        .args(["eval", "--expr", "[bd"])
        .output()
        .unwrap();
    assert!(!bad_eval.status.success());
    assert!(String::from_utf8_lossy(&bad_eval.stderr).contains("Eval error"));

    let unknown = std::process::Command::new(cli_binary())
        .arg("not-a-command")
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("Unknown subcommand"));
}

fn eval_args(expr: Option<String>) -> EvalArgs {
    EvalArgs {
        expr,
        file: None,
        cycles_start: 0.0,
        cycles_end: 1.0,
        cps: 0.5,
        format_json: false,
        send_daemon: false,
        slot: "d1".to_string(),
        hush: false,
    }
}

fn render_args(input: PathBuf, output: PathBuf) -> RenderArgs {
    RenderArgs {
        input,
        output,
        format: "wav16".to_string(),
        cycles: Some(0.0),
        duration_secs: None,
        tail_secs: 0.0,
        sample_rate: 48_000,
        bit_depth: 16,
        stem_split: false,
        seed: 0,
        normalize_lufs: None,
        video: false,
    }
}

#[test]
fn eval_mini_success_dsl_fallback_and_json_escaping() {
    let global = GlobalOptions::default();
    let mini = execute_cli_subcommand(
        &global,
        Subcommand::Eval(EvalArgs {
            expr: Some("bd sd hh".to_string()),
            ..eval_args(None)
        }),
    );
    assert_eq!(mini.exit_code, SilverWaveExitCode::Success);
    assert!(mini.stdout_text.contains("evaluated ok"));

    let json = execute_cli_subcommand(
        &global,
        Subcommand::Eval(EvalArgs {
            expr: Some("s(\"bd\\nsd\")".to_string()),
            format_json: true,
            ..eval_args(None)
        }),
    );
    assert_eq!(json.exit_code, SilverWaveExitCode::Success);
    assert!(json.stdout_text.contains("bd\\\\nsd"));

    let err = execute_cli_subcommand(
        &global,
        Subcommand::Eval(EvalArgs {
            expr: Some("]".to_string()),
            ..eval_args(None)
        }),
    );
    assert_eq!(err.exit_code, SilverWaveExitCode::EvalError);
    assert!(err.stderr_text.starts_with("Eval error:"));

    for expr in ["s(\"bd\"))", "s(\"bd\")}", "s(\"bd\") extra"] {
        let _ = execute_cli_subcommand(
            &global,
            Subcommand::Eval(EvalArgs {
                expr: Some(expr.to_string()),
                ..eval_args(None)
            }),
        );
    }
    let newline = execute_cli_subcommand(
        &global,
        Subcommand::Eval(EvalArgs {
            expr: Some("s(\"bd\nsd\")".to_string()),
            format_json: true,
            ..eval_args(None)
        }),
    );
    assert_eq!(newline.exit_code, SilverWaveExitCode::Success);
    assert!(newline.stdout_text.contains("\\n"));
}

#[test]
fn eval_reads_real_file_and_render_writes_real_wav() {
    let global = GlobalOptions::default();
    let dir = std::env::temp_dir().join("silverwave_real_exec_tests/nested");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.swave");
    std::fs::write(&input, "bd sd").unwrap();

    let eval = execute_cli_subcommand(
        &global,
        Subcommand::Eval(EvalArgs {
            file: Some(input.clone()),
            expr: Some("ignored when file is present".to_string()),
            ..eval_args(None)
        }),
    );
    assert_eq!(eval.exit_code, SilverWaveExitCode::Success);
    assert!(eval.stdout_text.contains("bd sd"));

    let output = dir.join("deeper/out32.wav");
    let rendered = execute_cli_subcommand(
        &global,
        Subcommand::Render(RenderArgs {
            bit_depth: 32,
            cycles: None,
            ..render_args(input.clone(), output.clone())
        }),
    );
    assert_eq!(rendered.exit_code, SilverWaveExitCode::Success);
    let bytes = std::fs::read(&output).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert!(bytes.len() >= 44);
    // The render must contain synthesized audio, not a silent placeholder buffer.
    assert!(
        bytes[44..].iter().any(|&b| b != 0),
        "rendered WAV unexpectedly silent"
    );
    assert!(rendered.stdout_text.contains("\"frames\":96000"));
}

#[test]
fn crash_manifest_json_escapes_all_special_characters() {
    let manifest = CrashRecoveryManifest {
        schema_version: 1,
        timestamp_utc: "2026-01-01T00:00:00Z".to_string(),
        process_id: 42,
        version: "1.0.0".to_string(),
        target_triple: "x86_64-pc-windows-gnu".to_string(),
        panic_message: "quote \" slash \\ newline \n carriage \r tab \t control \u{1}".to_string(),
        panic_location: Some("src\\main.rs:10".to_string()),
        cycle_at_panic: 1.5,
        cps_at_panic: 0.5,
        unsaved_buffer_path: "C:\\tmp\\buffer.swave".to_string(),
        last_known_good_buffer_path: Some("C:\\tmp\\good.swave".to_string()),
        midi_ports_flushed: vec!["out\"0".to_string(), "out\\1".to_string()],
        recovery_action: RecoveryMode::ResumeLastGood,
    };
    let json = manifest.to_json();
    assert!(json.contains("\\\""));
    assert!(json.contains("\\\\"));
    assert!(json.contains("\\n"));
    assert!(json.contains("\\r"));
    assert!(json.contains("\\t"));
    assert!(json.contains("\\u0001"));
    assert!(json.contains("last_known_good_buffer_path"));
    assert!(json.contains("resume_last_good"));

    let standby = CrashRecoveryManifest {
        panic_location: None,
        last_known_good_buffer_path: None,
        recovery_action: RecoveryMode::MuteStandby,
        ..manifest
    };
    let standby_json = standby.to_json();
    assert!(standby_json.contains("mute_standby"));
    assert!(standby_json.contains("\"panic_location\":null"));
}

#[test]
fn render_dsl_wrapper_and_duration_only_paths() {
    let global = GlobalOptions::default();
    let dir = std::env::temp_dir().join("silverwave_render_dsl_tests");
    std::fs::create_dir_all(&dir).unwrap();

    // `s("...")` wrapper: direct mini parse fails, fallback renders the payload.
    let dsl_input = dir.join("dsl.swave");
    std::fs::write(&dsl_input, "s(\"bd sd\")").unwrap();
    let dsl_output = dir.join("dsl.wav");
    let dsl = execute_cli_subcommand(
        &global,
        Subcommand::Render(RenderArgs {
            sample_rate: 8_000,
            cycles: Some(0.5),
            ..render_args(dsl_input, dsl_output.clone())
        }),
    );
    assert_eq!(dsl.exit_code, SilverWaveExitCode::Success);
    let bytes = std::fs::read(&dsl_output).unwrap();
    assert!(bytes[44..].iter().any(|&b| b != 0));

    // Duration-only request (no cycles) converts seconds back to pattern cycles.
    let dur_input = dir.join("duration.swave");
    std::fs::write(&dur_input, "bd sd").unwrap();
    let dur_output = dir.join("duration.wav");
    let duration = execute_cli_subcommand(
        &global,
        Subcommand::Render(RenderArgs {
            sample_rate: 8_000,
            cycles: None,
            duration_secs: Some(0.02),
            ..render_args(dur_input, dur_output)
        }),
    );
    assert_eq!(duration.exit_code, SilverWaveExitCode::Success);
    assert!(duration.stdout_text.contains("\"frames\":160"));
}

#[test]
fn render_error_paths_are_real() {
    let global = GlobalOptions::default();
    let dir = std::env::temp_dir().join("silverwave_render_error_tests");
    std::fs::create_dir_all(&dir).unwrap();

    let missing = execute_cli_subcommand(
        &global,
        Subcommand::Render(render_args(
            dir.join("does-not-exist.swave"),
            dir.join("out.wav"),
        )),
    );
    assert_eq!(missing.exit_code, SilverWaveExitCode::NoInput);

    let bad_input = dir.join("bad.swave");
    std::fs::write(&bad_input, "[bd sd").unwrap();
    let invalid = execute_cli_subcommand(
        &global,
        Subcommand::Render(render_args(bad_input, dir.join("bad.wav"))),
    );
    assert_eq!(invalid.exit_code, SilverWaveExitCode::EvalError);

    let good_input = dir.join("good.swave");
    std::fs::write(&good_input, "bd sd").unwrap();
    let io_error = execute_cli_subcommand(
        &global,
        Subcommand::Render(render_args(good_input, dir.clone())),
    );
    assert_eq!(io_error.exit_code, SilverWaveExitCode::IoError);
    assert!(io_error.stderr_text.contains("Failed to write render"));
}
