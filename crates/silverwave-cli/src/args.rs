//! Real command-line argument parsing for the `silverwave` binary.
//!
//! Parsing lives in the library (rather than `main.rs`) so every subcommand and
//! option is deterministic and integration-testable.

#![forbid(unsafe_code)]

use crate::cli::{
    ColorChoice, CompletionShell, CompletionsArgs, DaemonArgs, DoctorArgs, EvalArgs, GlobalOptions,
    LogFormat, LogLevel, LspArgs, OscBridgeArgs, PluginBundlerArgs, RecoveryMode, RenderArgs,
    ReplArgs, SamplerSubcommand, Subcommand,
};
use std::net::SocketAddr;
use std::path::PathBuf;

/// Help text printed by `silverwave help` / `--help`.
pub const CLI_HELP_TEXT: &str = "silverwave commands: repl eval render doctor completions mcp lsp daemon osc sampler plugin-bundler";

/// Result of parsing a command line (excluding the executable name).
#[derive(Debug, Clone, PartialEq)]
pub enum CliParseResult {
    /// Execute a parsed subcommand with its global options.
    Run(GlobalOptions, Box<Subcommand>),
    /// Print [`CLI_HELP_TEXT`].
    Help,
    /// Print the crate version.
    Version,
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    if let Some(i) = args.iter().position(|a| a == name) {
        args.remove(i);
        true
    } else {
        false
    }
}

fn take_value(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        args.remove(i);
        return None;
    }
    let v = args[i + 1].clone();
    args.drain(i..=i + 1);
    Some(v)
}

fn parse_global(args: &mut Vec<String>) -> GlobalOptions {
    let mut g = GlobalOptions::default();
    if let Some(v) = take_value(args, "--config") {
        g.config = Some(PathBuf::from(v));
    }
    if let Some(v) = take_value(args, "--log-level") {
        g.log_level = match v.as_str() {
            "trace" => LogLevel::Trace,
            "debug" => LogLevel::Debug,
            "warn" => LogLevel::Warn,
            "error" => LogLevel::Error,
            _ => LogLevel::Info,
        };
    }
    if let Some(v) = take_value(args, "--log-format") {
        g.log_format = match v.as_str() {
            "compact" => LogFormat::Compact,
            "json" => LogFormat::Json,
            _ => LogFormat::Pretty,
        };
    }
    if let Some(v) = take_value(args, "--color") {
        g.color = match v.as_str() {
            "always" => ColorChoice::Always,
            "never" => ColorChoice::Never,
            _ => ColorChoice::Auto,
        };
    }
    if let Some(v) = take_value(args, "--runtime-dir") {
        g.runtime_dir = PathBuf::from(v);
    }
    if let Some(v) = take_value(args, "--sample-dir") {
        g.sample_dir = PathBuf::from(v);
    }
    g.no_recovery_hook = take_flag(args, "--no-recovery-hook");
    g
}

fn parse_subcommand(args: &mut Vec<String>) -> Result<CliParseResult, String> {
    let cmd = args.first().cloned().unwrap_or_else(|| "repl".to_string());
    if !args.is_empty() {
        args.remove(0);
    }
    let sub = match cmd.as_str() {
        "repl" => Subcommand::Repl(ReplArgs {
            file: take_value(args, "--file").map(PathBuf::from),
            sample_rate: take_value(args, "--sample-rate")
                .and_then(|v| v.parse().ok())
                .unwrap_or(48_000),
            buffer_size: take_value(args, "--buffer-size")
                .and_then(|v| v.parse().ok())
                .unwrap_or(128),
            cps: take_value(args, "--cps")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.5),
            headless_repl: take_flag(args, "--headless-repl"),
            recovery_mode: match take_value(args, "--recovery-mode").as_deref() {
                Some("mute_standby") => RecoveryMode::MuteStandby,
                _ => RecoveryMode::ResumeLastGood,
            },
        }),
        "eval" => Subcommand::Eval(EvalArgs {
            expr: take_value(args, "--expr").or_else(|| {
                if !args.is_empty() && !args[0].starts_with('-') {
                    Some(args.remove(0))
                } else {
                    None
                }
            }),
            file: take_value(args, "--file").map(PathBuf::from),
            cycles_start: take_value(args, "--cycles-start")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0),
            cycles_end: take_value(args, "--cycles-end")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1.0),
            cps: take_value(args, "--cps")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.5),
            format_json: take_flag(args, "--json"),
            send_daemon: take_flag(args, "--send-daemon"),
            slot: take_value(args, "--slot").unwrap_or_else(|| "d1".to_string()),
            hush: take_flag(args, "--hush"),
        }),
        "render" => Subcommand::Render(RenderArgs {
            input: take_value(args, "--input")
                .or_else(|| take_value(args, "--file"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("input.sw")),
            output: take_value(args, "--output")
                .or_else(|| take_value(args, "--out"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("silverwave-render.wav")),
            format: take_value(args, "--format").unwrap_or_else(|| "wav16".to_string()),
            cycles: take_value(args, "--cycles").and_then(|v| v.parse().ok()),
            duration_secs: take_value(args, "--duration-secs").and_then(|v| v.parse().ok()),
            tail_secs: take_value(args, "--tail-secs")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0),
            sample_rate: take_value(args, "--sample-rate")
                .and_then(|v| v.parse().ok())
                .unwrap_or(48_000),
            bit_depth: take_value(args, "--bit-depth")
                .and_then(|v| v.parse().ok())
                .unwrap_or(16),
            stem_split: take_flag(args, "--stem-split"),
            seed: take_value(args, "--seed")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            normalize_lufs: take_value(args, "--normalize-lufs").and_then(|v| v.parse().ok()),
            video: take_flag(args, "--video"),
        }),
        "doctor" => Subcommand::Doctor(DoctorArgs {
            json: take_flag(args, "--json"),
            strict: take_flag(args, "--strict"),
            checks: take_value(args, "--checks")
                .map(|v| {
                    v.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            audio_probe_ms: take_value(args, "--audio-probe-ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        }),
        "completions" => {
            let shell = match args.first().map(|s| s.as_str()).unwrap_or("bash") {
                "zsh" => CompletionShell::Zsh,
                "fish" => CompletionShell::Fish,
                "powershell" => CompletionShell::PowerShell,
                "elvish" => CompletionShell::Elvish,
                "nushell" => CompletionShell::Nushell,
                _ => CompletionShell::Bash,
            };
            if !args.is_empty() {
                args.remove(0);
            }
            Subcommand::Completions(CompletionsArgs {
                shell,
                dynamic_samples: take_flag(args, "--dynamic-samples"),
            })
        }
        "mcp" => {
            let mut mcp = silverwave_mcp::McpCliArgs {
                allow_external_network: take_flag(args, "--allow-external-network"),
                ..Default::default()
            };
            if let Some(bind) = take_value(args, "--bind").and_then(|v| v.parse().ok()) {
                mcp.bind = bind;
            }
            Subcommand::Mcp(mcp)
        }
        "lsp" => Subcommand::Lsp(LspArgs {
            stdio: !take_flag(args, "--no-stdio"),
            socket_port: take_value(args, "--socket-port").and_then(|v| v.parse().ok()),
            pipe: take_value(args, "--pipe").map(PathBuf::from),
            daemon_socket: take_value(args, "--daemon-socket").map(PathBuf::from),
            client_process_id: take_value(args, "--client-process-id").and_then(|v| v.parse().ok()),
        }),
        "daemon" => Subcommand::Daemon(DaemonArgs {
            socket: take_value(args, "--socket")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp/silverwave.sock")),
            listen_tcp: take_value(args, "--listen-tcp").and_then(|v| v.parse().ok()),
            pid_file: take_value(args, "--pid-file")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp/silverwave.pid")),
            foreground: take_flag(args, "--foreground"),
            realtime_priority: take_value(args, "--realtime-priority")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            lock_memory: take_flag(args, "--lock-memory"),
            watchdog_timeout_ms: take_value(args, "--watchdog-timeout-ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(5000),
            stop: take_flag(args, "--stop"),
            status: take_flag(args, "--status"),
        }),
        "osc" => Subcommand::OscBridge(OscBridgeArgs {
            listen: take_value(args, "--listen")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| "127.0.0.1:57121".parse::<SocketAddr>().unwrap()),
            targets: take_value(args, "--target")
                .map(|v| v.split(',').filter_map(|s| s.trim().parse().ok()).collect())
                .unwrap_or_else(|| vec!["127.0.0.1:57120".parse().unwrap()]),
            dialect: take_value(args, "--dialect").unwrap_or_else(|| "superdirt".to_string()),
            latency_secs: take_value(args, "--latency-secs")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0),
            clock_broadcast_hz: take_value(args, "--clock-broadcast-hz")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        }),
        "plugin-bundler" => Subcommand::PluginBundler(PluginBundlerArgs {
            format: take_value(args, "--format").unwrap_or_else(|| "vst3".to_string()),
            target_triple: take_value(args, "--target-triple")
                .unwrap_or_else(|| std::env::consts::ARCH.to_string()),
            release: take_flag(args, "--release"),
            out_dir: take_value(args, "--out-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("dist")),
            install_user: take_flag(args, "--install-user"),
            sign_identity: take_value(args, "--sign-identity"),
            validate: take_flag(args, "--validate"),
        }),
        "sampler" | "samples" => {
            let sub = args.first().cloned().unwrap_or_else(|| "list".to_string());
            if !args.is_empty() {
                args.remove(0);
            }
            match sub.as_str() {
                "list" => Subcommand::Sampler(SamplerSubcommand::List {
                    filter: take_value(args, "--filter"),
                    format_json: take_flag(args, "--json"),
                }),
                "verify" => Subcommand::Sampler(SamplerSubcommand::Verify {
                    manifest: take_value(args, "--manifest")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("samples.lock.json")),
                    strict_licenses: take_flag(args, "--strict-licenses"),
                }),
                "index" => Subcommand::Sampler(SamplerSubcommand::Index {
                    dir: take_value(args, "--dir")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from(".")),
                    output: take_value(args, "--output")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("samples.lock.json")),
                }),
                "pack" => Subcommand::Sampler(SamplerSubcommand::Pack {
                    dir: take_value(args, "--dir")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from(".")),
                    output: take_value(args, "--output")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("samples.pack")),
                }),
                "import" => Subcommand::Sampler(SamplerSubcommand::Import {
                    source: take_value(args, "--source")
                        .or_else(|| {
                            if !args.is_empty() && !args[0].starts_with('-') {
                                Some(args.remove(0))
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default(),
                    bank_name: take_value(args, "--bank-name"),
                    convert_flac: take_flag(args, "--convert-flac"),
                }),
                _ => Subcommand::Sampler(SamplerSubcommand::List {
                    filter: None,
                    format_json: false,
                }),
            }
        }
        "help" | "--help" | "-h" => return Ok(CliParseResult::Help),
        "version" | "--version" => return Ok(CliParseResult::Version),
        other => return Err(format!("Unknown subcommand: {other}")),
    };
    Ok(CliParseResult::Run(GlobalOptions::default(), Box::new(sub)))
}

/// Parses CLI arguments (without the executable name) into a runnable subcommand.
pub fn parse_cli_args(mut args: Vec<String>) -> Result<CliParseResult, String> {
    let global = parse_global(&mut args);
    match parse_subcommand(&mut args)? {
        CliParseResult::Run(_, sub) => Ok(CliParseResult::Run(global, sub)),
        other => Ok(other),
    }
}
