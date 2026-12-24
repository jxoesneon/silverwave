#![forbid(unsafe_code)]

use silverwave_cli::*;
use std::path::PathBuf;

fn parse(args: &[&str]) -> CliParseResult {
    parse_cli_args(args.iter().map(|s| (*s).to_string()).collect()).unwrap()
}

fn subcommand(args: &[&str]) -> Subcommand {
    match parse(args) {
        CliParseResult::Run(_, sub) => *sub,
        other => panic!("expected runnable subcommand, got {other:?}"),
    }
}

#[test]
fn default_and_global_options_are_parsed() {
    let (global, sub) = match parse(&[
        "--config",
        "cfg.toml",
        "--log-level",
        "debug",
        "--log-format",
        "json",
        "--color",
        "never",
        "--runtime-dir",
        "rt",
        "--sample-dir",
        "samples",
        "--no-recovery-hook",
    ]) {
        CliParseResult::Run(g, s) => (g, s),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(global.config, Some(PathBuf::from("cfg.toml")));
    assert_eq!(global.log_level, LogLevel::Debug);
    assert_eq!(global.log_format, LogFormat::Json);
    assert_eq!(global.color, ColorChoice::Never);
    assert_eq!(global.runtime_dir, PathBuf::from("rt"));
    assert_eq!(global.sample_dir, PathBuf::from("samples"));
    assert!(global.no_recovery_hook);
    assert!(matches!(*sub, Subcommand::Repl(_)));

    let defaults = GlobalOptions::default();
    let (g, _) = match parse(&[
        "--log-level",
        "info",
        "--log-format",
        "pretty",
        "--color",
        "auto",
        "--config",
    ]) {
        CliParseResult::Run(g, s) => (g, s),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(g.log_level, LogLevel::Info);
    assert_eq!(g.log_format, LogFormat::Pretty);
    assert_eq!(g.color, ColorChoice::Auto);
    assert_eq!(g.config, None);
    assert_eq!(g.runtime_dir, defaults.runtime_dir);

    for (level, expected) in [
        ("trace", LogLevel::Trace),
        ("warn", LogLevel::Warn),
        ("error", LogLevel::Error),
    ] {
        let (g, _) = match parse(&["--log-level", level]) {
            CliParseResult::Run(g, s) => (g, s),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(g.log_level, expected);
    }
    let (g, _) = match parse(&["--log-format", "compact", "--color", "always"]) {
        CliParseResult::Run(g, s) => (g, s),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(g.log_format, LogFormat::Compact);
    assert_eq!(g.color, ColorChoice::Always);
}

#[test]
fn repl_options_and_recovery_modes() {
    let Subcommand::Repl(args) = subcommand(&[
        "repl",
        "--file",
        "set.swave",
        "--sample-rate",
        "44100",
        "--buffer-size",
        "256",
        "--cps",
        "0.75",
        "--headless-repl",
        "--recovery-mode",
        "mute_standby",
    ]) else {
        panic!("expected repl")
    };
    assert_eq!(args.file, Some(PathBuf::from("set.swave")));
    assert_eq!(args.sample_rate, 44_100);
    assert_eq!(args.buffer_size, 256);
    assert_eq!(args.cps, 0.75);
    assert!(args.headless_repl);
    assert_eq!(args.recovery_mode, RecoveryMode::MuteStandby);

    let Subcommand::Repl(defaults) = subcommand(&[
        "repl",
        "--sample-rate",
        "not-a-number",
        "--recovery-mode",
        "resume_last_good",
    ]) else {
        panic!("expected repl")
    };
    assert_eq!(defaults.sample_rate, 48_000);
    assert_eq!(defaults.buffer_size, 128);
    assert_eq!(defaults.recovery_mode, RecoveryMode::ResumeLastGood);
}

#[test]
fn eval_forms_and_flags() {
    let Subcommand::Eval(args) = subcommand(&[
        "eval",
        "--file",
        "score.swave",
        "--cycles-start",
        "2",
        "--cycles-end",
        "8",
        "--cps",
        "1.25",
        "--json",
        "--send-daemon",
        "--slot",
        "d4",
        "--hush",
    ]) else {
        panic!("expected eval")
    };
    assert_eq!(args.expr, None);
    assert_eq!(args.file, Some(PathBuf::from("score.swave")));
    assert_eq!(args.cycles_start, 2.0);
    assert_eq!(args.cycles_end, 8.0);
    assert_eq!(args.cps, 1.25);
    assert!(args.format_json && args.send_daemon && args.hush);
    assert_eq!(args.slot, "d4");

    let Subcommand::Eval(expr) = subcommand(&["eval", "--expr", "bd sd"]) else {
        panic!("expected eval")
    };
    assert_eq!(expr.expr.as_deref(), Some("bd sd"));
    let Subcommand::Eval(positional) = subcommand(&["eval", "bd*2"]) else {
        panic!("expected eval")
    };
    assert_eq!(positional.expr.as_deref(), Some("bd*2"));
    assert!(!positional.format_json);
}

#[test]
fn render_all_options_and_aliases() {
    let Subcommand::Render(args) = subcommand(&[
        "render",
        "--input",
        "in.swave",
        "--output",
        "out.wav",
        "--format",
        "wav24",
        "--cycles",
        "4",
        "--duration-secs",
        "2.5",
        "--tail-secs",
        "1.5",
        "--sample-rate",
        "96000",
        "--bit-depth",
        "32",
        "--stem-split",
        "--seed",
        "99",
        "--normalize-lufs",
        "-16",
        "--video",
    ]) else {
        panic!("expected render")
    };
    assert_eq!(args.input, PathBuf::from("in.swave"));
    assert_eq!(args.output, PathBuf::from("out.wav"));
    assert_eq!(args.format, "wav24");
    assert_eq!(args.cycles, Some(4.0));
    assert_eq!(args.duration_secs, Some(2.5));
    assert_eq!(args.tail_secs, 1.5);
    assert_eq!(args.sample_rate, 96_000);
    assert_eq!(args.bit_depth, 32);
    assert!(args.stem_split && args.video);
    assert_eq!(args.seed, 99);
    assert_eq!(args.normalize_lufs, Some(-16.0));

    let Subcommand::Render(alias) = subcommand(&["render", "--file", "a", "--out", "b"]) else {
        panic!("expected render")
    };
    assert_eq!(alias.input, PathBuf::from("a"));
    assert_eq!(alias.output, PathBuf::from("b"));
    let Subcommand::Render(defaults) = subcommand(&["render"]) else {
        panic!("expected render")
    };
    assert_eq!(defaults.input, PathBuf::from("input.sw"));
    assert_eq!(defaults.output, PathBuf::from("silverwave-render.wav"));
    assert_eq!(defaults.bit_depth, 16);
}

#[test]
fn doctor_completions_mcp_and_help() {
    let Subcommand::Doctor(args) = subcommand(&[
        "doctor",
        "--json",
        "--strict",
        "--checks",
        "audio, rt-limits,,",
        "--audio-probe-ms",
        "25",
    ]) else {
        panic!("expected doctor")
    };
    assert!(args.json && args.strict);
    assert_eq!(args.checks, vec!["audio", "rt-limits"]);
    assert_eq!(args.audio_probe_ms, 25);

    for (name, shell) in [
        ("bash", CompletionShell::Bash),
        ("zsh", CompletionShell::Zsh),
        ("fish", CompletionShell::Fish),
        ("powershell", CompletionShell::PowerShell),
        ("elvish", CompletionShell::Elvish),
        ("nushell", CompletionShell::Nushell),
    ] {
        let Subcommand::Completions(args) = subcommand(&["completions", name]) else {
            panic!("expected completions")
        };
        assert_eq!(args.shell, shell);
    }
    let Subcommand::Completions(dynamic) =
        subcommand(&["completions", "other", "--dynamic-samples"])
    else {
        panic!("expected completions")
    };
    assert_eq!(dynamic.shell, CompletionShell::Bash);
    assert!(dynamic.dynamic_samples);

    let Subcommand::Mcp(mcp) = subcommand(&[
        "mcp",
        "--allow-external-network",
        "--bind",
        "127.0.0.1:9000",
    ]) else {
        panic!("expected mcp")
    };
    assert!(mcp.allow_external_network);
    assert_eq!(mcp.bind.port(), 9000);
    let Subcommand::Mcp(default_bind) = subcommand(&["mcp", "--bind", "invalid"]) else {
        panic!("expected mcp")
    };
    assert_eq!(
        default_bind.bind,
        silverwave_mcp::McpCliArgs::default().bind
    );

    assert_eq!(parse(&["help"]), CliParseResult::Help);
    assert_eq!(parse(&["--help"]), CliParseResult::Help);
    assert_eq!(parse(&["-h"]), CliParseResult::Help);
    assert_eq!(parse(&["version"]), CliParseResult::Version);
    assert_eq!(parse(&["--version"]), CliParseResult::Version);
    assert!(parse_cli_args(vec!["wat".to_string()]).is_err());
}

#[test]
fn lsp_daemon_osc_and_plugin_options() {
    let Subcommand::Lsp(args) = subcommand(&[
        "lsp",
        "--no-stdio",
        "--socket-port",
        "7000",
        "--pipe",
        "pipe-name",
        "--daemon-socket",
        "daemon.sock",
        "--client-process-id",
        "42",
    ]) else {
        panic!("expected lsp")
    };
    assert!(!args.stdio);
    assert_eq!(args.socket_port, Some(7000));
    assert_eq!(args.pipe, Some(PathBuf::from("pipe-name")));
    assert_eq!(args.daemon_socket, Some(PathBuf::from("daemon.sock")));
    assert_eq!(args.client_process_id, Some(42));

    let Subcommand::Daemon(args) = subcommand(&[
        "daemon",
        "--socket",
        "custom.sock",
        "--listen-tcp",
        "127.0.0.1:8000",
        "--pid-file",
        "custom.pid",
        "--foreground",
        "--realtime-priority",
        "80",
        "--lock-memory",
        "--watchdog-timeout-ms",
        "2500",
        "--stop",
        "--status",
    ]) else {
        panic!("expected daemon")
    };
    assert_eq!(args.socket, PathBuf::from("custom.sock"));
    assert_eq!(args.listen_tcp.unwrap().port(), 8000);
    assert_eq!(args.pid_file, PathBuf::from("custom.pid"));
    assert!(args.foreground && args.lock_memory && args.stop && args.status);
    assert_eq!(args.realtime_priority, 80);
    assert_eq!(args.watchdog_timeout_ms, 2500);

    let Subcommand::OscBridge(args) = subcommand(&[
        "osc",
        "--listen",
        "127.0.0.1:6000",
        "--target",
        "127.0.0.1:6001,not-an-addr,127.0.0.1:6002",
        "--dialect",
        "tidal",
        "--latency-secs",
        "0.02",
        "--clock-broadcast-hz",
        "24",
    ]) else {
        panic!("expected osc")
    };
    assert_eq!(args.listen.port(), 6000);
    assert_eq!(args.targets.len(), 2);
    assert_eq!(args.dialect, "tidal");
    assert_eq!(args.latency_secs, 0.02);
    assert_eq!(args.clock_broadcast_hz, 24);
    let Subcommand::OscBridge(defaults) = subcommand(&["osc"]) else {
        panic!("expected osc")
    };
    assert_eq!(defaults.listen.port(), 57121);
    assert_eq!(defaults.targets.len(), 1);

    let Subcommand::PluginBundler(args) = subcommand(&[
        "plugin-bundler",
        "--format",
        "clap",
        "--target-triple",
        "x86_64-custom",
        "--release",
        "--out-dir",
        "bundle",
        "--install-user",
        "--sign-identity",
        "Developer ID",
        "--validate",
    ]) else {
        panic!("expected plugin bundler")
    };
    assert_eq!(args.format, "clap");
    assert_eq!(args.target_triple, "x86_64-custom");
    assert!(args.release && args.install_user && args.validate);
    assert_eq!(args.out_dir, PathBuf::from("bundle"));
    assert_eq!(args.sign_identity.as_deref(), Some("Developer ID"));
}

#[test]
fn defaults_for_daemon_bundler_completions_and_sampler_actions() {
    let Subcommand::Daemon(daemon) = subcommand(&["daemon"]) else {
        panic!("expected daemon")
    };
    assert_eq!(daemon.socket, PathBuf::from("/tmp/silverwave.sock"));
    assert_eq!(daemon.pid_file, PathBuf::from("/tmp/silverwave.pid"));

    let Subcommand::PluginBundler(bundler) = subcommand(&["plugin-bundler"]) else {
        panic!("expected bundler")
    };
    assert_eq!(bundler.format, "vst3");
    assert_eq!(bundler.out_dir, PathBuf::from("dist"));
    assert_eq!(bundler.target_triple, std::env::consts::ARCH);

    let Subcommand::Completions(completions) = subcommand(&["completions"]) else {
        panic!("expected completions")
    };
    assert_eq!(completions.shell, CompletionShell::Bash);

    let Subcommand::Sampler(SamplerSubcommand::Verify {
        manifest,
        strict_licenses,
    }) = subcommand(&["sampler", "verify"])
    else {
        panic!("expected verify")
    };
    assert_eq!(manifest, PathBuf::from("samples.lock.json"));
    assert!(!strict_licenses);

    let Subcommand::Sampler(SamplerSubcommand::Index { dir, output }) =
        subcommand(&["sampler", "index"])
    else {
        panic!("expected index")
    };
    assert_eq!(dir, PathBuf::from("."));
    assert_eq!(output, PathBuf::from("samples.lock.json"));
}

#[test]
fn sampler_nested_subcommands() {
    let Subcommand::Sampler(SamplerSubcommand::List {
        filter,
        format_json,
    }) = subcommand(&["sampler", "list", "--filter", "dirt", "--json"])
    else {
        panic!("expected sampler list")
    };
    assert_eq!(filter.as_deref(), Some("dirt"));
    assert!(format_json);

    let Subcommand::Sampler(SamplerSubcommand::Verify {
        manifest,
        strict_licenses,
    }) = subcommand(&[
        "sampler",
        "verify",
        "--manifest",
        "lock.json",
        "--strict-licenses",
    ])
    else {
        panic!("expected sampler verify")
    };
    assert_eq!(manifest, PathBuf::from("lock.json"));
    assert!(strict_licenses);

    let Subcommand::Sampler(SamplerSubcommand::Index { dir, output }) = subcommand(&[
        "sampler",
        "index",
        "--dir",
        "samples",
        "--output",
        "index.json",
    ]) else {
        panic!("expected sampler index")
    };
    assert_eq!(dir, PathBuf::from("samples"));
    assert_eq!(output, PathBuf::from("index.json"));

    let Subcommand::Sampler(SamplerSubcommand::Pack { dir, output }) =
        subcommand(&["sampler", "pack"])
    else {
        panic!("expected sampler pack")
    };
    assert_eq!(dir, PathBuf::from("."));
    assert_eq!(output, PathBuf::from("samples.pack"));

    let Subcommand::Sampler(SamplerSubcommand::Import {
        source,
        bank_name,
        convert_flac,
    }) = subcommand(&[
        "sampler",
        "import",
        "--source",
        "https://example.invalid/samples.zip",
        "--bank-name",
        "dirt",
        "--convert-flac",
    ])
    else {
        panic!("expected sampler import")
    };
    assert!(source.starts_with("https://"));
    assert_eq!(bank_name.as_deref(), Some("dirt"));
    assert!(convert_flac);

    let Subcommand::Sampler(SamplerSubcommand::List {
        filter,
        format_json,
    }) = subcommand(&["sampler", "unknown-action"])
    else {
        panic!("expected fallback list")
    };
    assert_eq!(filter, None);
    assert!(!format_json);

    let Subcommand::Sampler(SamplerSubcommand::List { .. }) = subcommand(&["sampler"]) else {
        panic!("expected default sampler list")
    };
}
