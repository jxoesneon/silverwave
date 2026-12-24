//! Coverage suite for `InProcessBackend`, the backend token/voice
//! mapping, the `DesktopBackend` default extras, and the app/lib
//! runner-bootstrap helpers.

#![forbid(unsafe_code)]

use std::process::{Command, ExitCode};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use martensite::core::{TokenKey, WidgetArena, WidgetId as MartensiteWidgetId};
use martensite::runner::LaunchError;
use silverwave_desktop::app::{
    backend_from_connect_result, build_root, default_backend, exit_code_for_launch_result,
    launch_exit_code, make_theme_drain, normalize_scale, runner_config, theme_for_dark,
};
use silverwave_desktop::backend::{
    BackendEvent, BackendKind, DesktopBackend, InProcessBackend, midi_to_freq,
    snapshots_to_trigger_events, token_to_voice,
};
use silverwave_desktop::version;
use silverwave_dsp::{VoiceKind, Waveform};
use silverwave_gui::{ByteSpan, InlineVizAnchor, MiniHapSnapshot, ReplEngine, ReplError};
use silverwave_viz::{AudioExportFormat, VizKind};
use winit::error::{EventLoopError, NotSupportedError, OsError, RequestError};

// ---------------------------------------------------------------------------
// lib / app helpers
// ---------------------------------------------------------------------------

#[test]
fn version_matches_cargo_pkg_version() {
    assert_eq!(version(), env!("CARGO_PKG_VERSION"));
    assert!(!version().is_empty());
}

fn os_error() -> OsError {
    OsError::new(7, "test.rs", std::io::Error::other("below"))
}

#[test]
fn launch_exit_code_is_69_for_every_variant() {
    let variants = [
        LaunchError::EventLoop(EventLoopError::RecreationAttempt),
        LaunchError::EventLoop(EventLoopError::ExitFailure(7)),
        LaunchError::EventLoop(EventLoopError::NotSupported(NotSupportedError::new("x"))),
        LaunchError::EventLoop(EventLoopError::Os(os_error())),
        LaunchError::Window(RequestError::Ignored),
        LaunchError::Window(RequestError::NotSupported(NotSupportedError::new("y"))),
        LaunchError::Window(RequestError::Os(os_error())),
        LaunchError::GpuInit("no adapter".to_string()),
        LaunchError::SurfaceConfig("bad surface".to_string()),
    ];
    for err in &variants {
        assert_eq!(launch_exit_code(err), ExitCode::from(69), "{err:?}");
    }
    assert_eq!(
        exit_code_for_launch_result(Err(LaunchError::GpuInit("no adapter".to_string()))),
        ExitCode::from(69)
    );
    assert_eq!(
        exit_code_for_launch_result(Err(LaunchError::EventLoop(
            EventLoopError::RecreationAttempt
        ))),
        ExitCode::from(69)
    );
    assert_eq!(exit_code_for_launch_result(Ok(())), ExitCode::SUCCESS);
}

#[test]
fn normalize_scale_fallbacks() {
    assert_eq!(normalize_scale(1.0), 1.0);
    assert_eq!(normalize_scale(2.5), 2.5);
    assert_eq!(normalize_scale(0.0), 1.0);
    assert_eq!(normalize_scale(-3.0), 1.0);
    assert_eq!(normalize_scale(f32::NAN), 1.0);
    assert!(normalize_scale(f32::INFINITY).is_infinite());
}

#[test]
fn theme_for_dark_dark_and_light_differ() {
    let mut arena = WidgetArena::new();
    arena.set_theme(theme_for_dark(true));
    let dark_text = arena.theme().color(TokenKey::TextColor);
    arena.set_theme(theme_for_dark(false));
    let light_text = arena.theme().color(TokenKey::TextColor);
    assert!(dark_text.is_some() && light_text.is_some());
    assert_ne!(dark_text, light_text, "dark/light themes must differ");
}

#[test]
fn theme_drain_applies_only_on_change() {
    let root = MartensiteWidgetId::new(0, 1).expect("valid widget id");
    let flag = Arc::new(AtomicBool::new(true));
    let mut drain = make_theme_drain(Arc::clone(&flag));
    let mut arena = WidgetArena::new();
    arena.set_theme(theme_for_dark(true));
    // Flag matches the captured steady state (dark): no-op.
    drain(&mut arena, root);
    let dark_text = arena.theme().color(TokenKey::TextColor);
    // Toggle to light: drain applies the light theme.
    flag.store(false, Ordering::Relaxed);
    drain(&mut arena, root);
    let light_text = arena.theme().color(TokenKey::TextColor);
    assert_ne!(dark_text, light_text);
    // Unchanged flag: no-op (theme stays light even if arena was reset).
    arena.set_theme(theme_for_dark(true));
    drain(&mut arena, root);
    assert_eq!(
        arena.theme().color(TokenKey::TextColor),
        dark_text,
        "unchanged flag must not re-apply a theme"
    );
    // Toggle back to dark: drain applies dark.
    flag.store(true, Ordering::Relaxed);
    drain(&mut arena, root);
    assert_eq!(arena.theme().color(TokenKey::TextColor), dark_text);
}

#[test]
fn runner_config_is_silverwave_1280x800_min_640x400() {
    let cfg = runner_config(Box::new(|_arena, _root| {}));
    assert_eq!(cfg.title, "SilverWave");
    assert_eq!(cfg.size.width, 1280.0);
    assert_eq!(cfg.size.height, 800.0);
    let min = cfg.min_size.expect("min size set");
    assert_eq!(min.width, 640.0);
    assert_eq!(min.height, 400.0);
    assert_eq!(cfg.drains.len(), 1);
}

#[test]
fn build_root_inserts_shell_with_normalized_scale() {
    for scale in [0.0, -1.0, 1.0, 2.5] {
        let mut arena = WidgetArena::new();
        let root = build_root(
            &mut arena,
            scale,
            Box::new(InProcessBackend::new()),
            Arc::new(AtomicBool::new(true)),
        );
        assert!(
            arena.get_hot_mut(root).is_some(),
            "root must exist for scale {scale}"
        );
    }
}

#[test]
fn default_backend_evaluates_regardless_of_kind() {
    let mut backend = default_backend();
    assert!(matches!(
        backend.kind(),
        BackendKind::InProcess | BackendKind::Daemon
    ));
    let out = backend.evaluate("s(\"bd\")", None).expect("eval");
    assert_eq!(out.eval_generation, 1);
    assert!(backend.is_playing());
}

#[test]
fn binary_spawn_smoke_guarded() {
    // Guarded smoke, opt-in via SILVERWAVE_BINARY_SMOKE=1: spawning a
    // windowed binary from inside the parallel test harness can block
    // for a minute on loader/GPU contention, so default runs skip it.
    // When enabled: spawn the real binary with the CPU path requested,
    // give it a moment to come up (or fail fast headless), then kill it.
    // Spawn failure (no binary in this harness) skips rather than fails.
    if std::env::var_os("SILVERWAVE_BINARY_SMOKE").is_none() {
        return;
    }
    let exe = env!("CARGO_BIN_EXE_silverwave-desktop");
    let mut child = match Command::new(exe)
        .env("MARTENSITE_CPU", "1")
        .env_remove("LLVM_PROFILE_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return,
    };
    std::thread::sleep(Duration::from_millis(500));
    // Bounded reap: kill, then poll try_wait against a wall-clock
    // deadline instead of a bare wait() so a wedged child can never
    // hang the suite; after the deadline the handle is simply dropped.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        let _ = child.kill();
        std::thread::sleep(Duration::from_millis(25));
    }
}

// ---------------------------------------------------------------------------
// InProcessBackend (moved in-src tests, expanded)
// ---------------------------------------------------------------------------

fn snap(value: &str, start_cycle: f64, end_cycle: f64) -> MiniHapSnapshot {
    MiniHapSnapshot {
        value: value.to_string(),
        start_cycle,
        end_cycle,
        literal_span: ByteSpan::new(0, 1),
        source_span: ByteSpan::new(0, 1),
    }
}

#[test]
fn evaluate_and_halt_round_trip() {
    let mut b = InProcessBackend::new();
    let out = b.evaluate("d1 $ s(\"bd sd\")", None).expect("eval");
    assert_eq!(out.eval_generation, 1);
    assert!(b.is_playing());
    assert_eq!(b.kind(), BackendKind::InProcess);
    match b.poll() {
        BackendEvent::ResourcesChanged => {}
        other => panic!("expected ResourcesChanged, got {other:?}"),
    }
    b.halt();
    assert!(!b.is_playing());
}

#[test]
fn evaluate_block_span() {
    let mut b = InProcessBackend::new();
    let code = "s(\"bd\")";
    let out = b
        .evaluate(code, Some(ByteSpan::new(0, code.len())))
        .expect("block eval");
    assert_eq!(out.eval_generation, 1);
    // A second block evaluation bumps the generation again.
    let out = b
        .evaluate(code, Some(ByteSpan::new(0, code.len())))
        .expect("second block eval");
    assert_eq!(out.eval_generation, 2);
}

#[test]
fn failed_eval_preserves_playing() {
    let mut b = InProcessBackend::new();
    b.evaluate("s(\"bd\")", None).expect("ok");
    let _ = b.poll();
    let err = b.evaluate("s(\"bd\"", None);
    assert!(err.is_err());
    assert!(b.is_playing(), "hot-swap invariant UI-03");
}

#[test]
fn slider_drag_no_generation_bump() {
    let mut b = InProcessBackend::new();
    let out = b
        .evaluate("s(\"bd\").gain(slider(0.5, 0, 1, 0.25))", None)
        .expect("eval");
    assert_eq!(out.widgets.len(), 1);
    let id = out.widgets[0].id;
    let patch = b.drag_slider(id, 0.75).expect("patch");
    assert_eq!(patch.clamped_value, 0.75);
    assert_eq!(b.engine().unwrap().state.eval_generation, 1);
    assert!(b.engine().unwrap().state.source.contains("0.75"));
    // Unknown id drags to None without a generation bump.
    assert!(b.drag_slider(999_999, 0.1).is_none());
}

#[test]
fn clock_advances_only_while_playing() {
    let mut b = InProcessBackend::new();
    b.advance_clock(2.0);
    assert_eq!(b.cycle(), 0.0);
    b.evaluate("s(\"bd\")", None).expect("eval");
    b.advance_clock(2.0); // cps 0.5 -> +1.0 cycle
    assert!((b.cycle() - 1.0).abs() < 1e-9);
    b.set_cps(1.0);
    b.advance_clock(0.5);
    assert!((b.cycle() - 1.5).abs() < 1e-9);
}

#[test]
fn advance_clock_guards_invalid_dt_and_stopped() {
    let mut b = InProcessBackend::new();
    b.advance_clock(1.0);
    assert_eq!(b.cycle(), 0.0, "stopped clock must not move");
    b.evaluate("s(\"bd\")", None).expect("eval");
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        b.advance_clock(bad);
        assert_eq!(b.cycle(), 0.0, "dt {bad} must be rejected");
    }
    b.halt();
    b.advance_clock(10.0);
    assert_eq!(b.cycle(), 0.0, "halted clock must not move");
}

#[test]
fn cps_rejects_invalid() {
    let mut b = InProcessBackend::new();
    for bad in [-1.0, 0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        b.set_cps(bad);
        assert_eq!(b.cps(), 0.5, "cps {bad} must be rejected");
    }
    b.set_cps(2.0);
    assert_eq!(b.cps(), 2.0);
    b.set_cps(0.25);
    assert_eq!(b.cps(), 0.25);
}

#[test]
fn toggle_mute_preserves_cycle_and_playing() {
    let mut b = InProcessBackend::new();
    b.evaluate("s(\"bd\")", None).expect("eval");
    b.advance_clock(2.0);
    let cycle = b.cycle();
    assert!(!b.engine().unwrap().state.muted);
    b.toggle_mute();
    assert!(b.engine().unwrap().state.muted);
    assert_eq!(b.cycle(), cycle);
    assert!(b.is_playing());
    b.toggle_mute();
    assert!(!b.engine().unwrap().state.muted);
}

#[test]
fn poll_sequence_resources_once_then_meter() {
    let mut b = InProcessBackend::new();
    assert_eq!(b.poll(), BackendEvent::Meter(0.0, 0.0));
    assert_eq!(b.poll(), BackendEvent::Meter(0.0, 0.0));
    b.evaluate("s(\"bd\")", None).expect("eval");
    assert_eq!(b.poll(), BackendEvent::ResourcesChanged);
    assert_eq!(b.poll(), BackendEvent::Meter(0.0, 0.0));
    assert_eq!(b.poll(), BackendEvent::Meter(0.0, 0.0));
    // A failed evaluation does not dirty resources.
    assert!(b.evaluate("s(\"bd\"", None).is_err());
    assert_eq!(b.poll(), BackendEvent::Meter(0.0, 0.0));
    // Halt does not dirty resources either.
    b.halt();
    assert_eq!(b.poll(), BackendEvent::Meter(0.0, 0.0));
}

#[test]
fn new_default_and_with_engine_construction() {
    let mut by_default = InProcessBackend::default();
    assert_eq!(by_default.kind(), BackendKind::InProcess);
    assert_eq!(by_default.cps(), 0.5);
    assert_eq!(by_default.cycle(), 0.0);
    assert!(!by_default.is_playing());
    let out = by_default.evaluate("s(\"bd\")", None).expect("eval");
    assert_eq!(out.eval_generation, 1);

    let mut engine = ReplEngine::new();
    engine.set_cps(1.5);
    let wrapped = InProcessBackend::with_engine(engine);
    assert_eq!(wrapped.cps(), 1.5);
    assert_eq!(wrapped.engine().unwrap().state.cps, 1.5);
    assert_eq!(wrapped.engine().unwrap().state.eval_generation, 0);
}

#[test]
fn engine_and_engine_mut_accessors() {
    let mut b = InProcessBackend::new();
    assert!(b.engine().is_some());
    b.evaluate("s(\"bd\")", None).expect("eval");
    assert!(b.engine().unwrap().state.source.contains("bd"));
    b.engine_mut().unwrap().set_cps(1.75);
    assert_eq!(b.cps(), 1.75);
    b.engine_mut().unwrap().halt();
    assert!(!b.is_playing());
}

#[test]
fn export_all_formats_and_invalid_cycles() {
    let mut b = InProcessBackend::new();
    b.evaluate("s(\"bd\")", None).expect("eval");
    for format in [
        AudioExportFormat::WavPcm16,
        AudioExportFormat::WavPcm24,
        AudioExportFormat::WavFloat32,
        AudioExportFormat::Flac16,
        AudioExportFormat::Flac24,
    ] {
        let bytes = b
            .export_audio_bytes(format, 1.0)
            .unwrap_or_else(|e| panic!("export {format:?}: {e:?}"));
        assert!(!bytes.is_empty(), "{format:?}");
        match format {
            AudioExportFormat::Flac16 | AudioExportFormat::Flac24 => {
                assert!(bytes.starts_with(b"fLaC"), "{format:?} magic");
            }
            _ => assert!(bytes.starts_with(b"RIFF"), "{format:?} magic"),
        }
    }
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let err = b
            .export_audio_bytes(AudioExportFormat::WavPcm16, bad)
            .unwrap_err();
        match err {
            ReplError::ExportError { message } => {
                assert!(message.contains("invalid export"), "{message}");
            }
            other => panic!("expected ExportError for cycles {bad}, got {other:?}"),
        }
    }
    // Tiny but positive cycles still export.
    assert!(
        !b.export_audio_bytes(AudioExportFormat::WavPcm16, 0.001)
            .expect("tiny export")
            .is_empty()
    );
}

#[test]
fn export_bytes_non_empty() {
    let mut b = InProcessBackend::new();
    b.evaluate("s(\"bd\")", None).expect("eval");
    let bytes = b
        .export_audio_bytes(AudioExportFormat::WavPcm16, 1.0)
        .expect("export");
    assert!(!bytes.is_empty());
}

#[test]
fn viz_haps_empty_and_nonempty_arc_and_anchor() {
    let mut b = InProcessBackend::new();
    assert!(b.viz_haps_in_arc(0.0, 4.0).is_empty());
    let synthetic = InlineVizAnchor {
        id: 77,
        kind: VizKind::Pianoroll,
        anchor_line: 0,
        call_span: ByteSpan::new(0, 10),
    };
    assert!(b.viz_haps_for_anchor(&synthetic, 0.0, 4.0).is_empty());

    let out = b
        .evaluate("note(\"c4 e4\")._pianoroll()", None)
        .expect("eval");
    assert_eq!(out.inline_viz_anchors.len(), 1);
    let anchor = out.inline_viz_anchors[0].clone();
    assert!(b.viz_haps_in_arc(0.0, 2.0).len() >= 2);
    assert!(!b.viz_haps_for_anchor(&anchor, 0.0, 2.0).is_empty());
    assert!(b.viz_haps_in_arc(2.0, 0.0).is_empty());
    assert!(b.viz_haps_in_arc(f64::NAN, 2.0).is_empty());
    assert!(b.viz_haps_in_arc(0.0, 0.0).is_empty());
    assert!(b.viz_haps_for_anchor(&anchor, 2.0, 0.0).is_empty());
    assert!(b.viz_haps_for_anchor(&synthetic, 0.0, 2.0).is_empty());
}

#[test]
fn audio_tap_fresh_and_audio_active_fresh() {
    let b = InProcessBackend::new();
    assert!(!b.audio_active());
    match b.audio_tap() {
        Some(tap) => {
            // Feature `audio`: the idle tap is shared across calls.
            let again = b.audio_tap().expect("tap again");
            assert!(Arc::ptr_eq(&tap, &again));
            let guard = tap.lock().unwrap();
            assert_eq!(guard.sample_rate, 48_000);
        }
        None => {
            // Feature off: no tap, and audio_active stays false above.
        }
    }
}

#[cfg(feature = "audio")]
#[test]
fn push_audio_events_empty_no_spawn_then_nonempty_spawns() {
    use silverwave_dsp::TriggerEvent;
    let mut b = InProcessBackend::new();
    b.push_audio_events(&[]);
    assert!(!b.audio_active(), "empty push must not spawn audio");
    // The idle tap is still served before any spawn.
    assert!(b.audio_tap().is_some());
    let ev = TriggerEvent::default_synth(Waveform::Sawtooth, 440.0);
    b.push_audio_events(&[ev]);
    assert!(b.audio_tap().is_some());
    // Poll after a spawn drains meters instead of resources.
    match b.poll() {
        BackendEvent::Meter(..) | BackendEvent::ResourcesChanged => {}
        other => panic!("unexpected poll after push: {other:?}"),
    }
    // A second push reuses the same audio thread without panicking.
    b.push_audio_events(&[ev, ev]);
}

// ---------------------------------------------------------------------------
// DesktopBackend default extras via a minimal implementor
// ---------------------------------------------------------------------------

struct MinimalBackend;

impl DesktopBackend for MinimalBackend {
    fn evaluate(
        &mut self,
        _code: &str,
        _span: Option<ByteSpan>,
    ) -> Result<silverwave_gui::EvalOutcome, ReplError> {
        Err(ReplError::ParseError {
            message: "minimal".to_string(),
            span: None,
        })
    }
    fn halt(&mut self) {}
    fn set_cps(&mut self, _cps: f64) {}
    fn drag_slider(
        &mut self,
        _id: silverwave_gui::WidgetId,
        _v: f64,
    ) -> Option<silverwave_gui::SliderPatch> {
        None
    }
    fn poll(&mut self) -> BackendEvent {
        BackendEvent::Meter(0.0, 0.0)
    }
    fn cycle(&self) -> f64 {
        3.0
    }
    fn cps(&self) -> f64 {
        1.25
    }
    fn is_playing(&self) -> bool {
        true
    }
    fn kind(&self) -> BackendKind {
        BackendKind::Daemon
    }
}

#[test]
fn default_trait_extras_are_safe_noops() {
    let mut b = MinimalBackend;
    b.advance_clock(10.0);
    b.toggle_mute();
    assert!(b.engine().is_none());
    assert!(b.engine_mut().is_none());
    match b.export_audio_bytes(AudioExportFormat::WavPcm16, 1.0) {
        Err(ReplError::ExportError { message }) => {
            assert!(message.contains("export not supported"), "{message}");
        }
        other => panic!("expected default export error, got {other:?}"),
    }
    assert!(b.viz_haps_in_arc(0.0, 4.0).is_empty());
    let anchor = InlineVizAnchor {
        id: 1,
        kind: VizKind::Scope,
        anchor_line: 0,
        call_span: ByteSpan::new(0, 0),
    };
    assert!(b.viz_haps_for_anchor(&anchor, 0.0, 4.0).is_empty());
    assert!(b.audio_tap().is_none());
    match b.evaluate("x", None) {
        Err(ReplError::ParseError { message, span }) => {
            assert_eq!(message, "minimal");
            assert_eq!(span, None);
        }
        other => panic!("expected ParseError, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// token_to_voice / midi_to_freq / snapshots_to_trigger_events
// ---------------------------------------------------------------------------

#[test]
fn token_voice_mapping_is_deterministic() {
    let (f1, _, _) = token_to_voice("c4");
    let (f2, _, _) = token_to_voice("60");
    assert!((f1 - f2).abs() < 0.01, "{f1} vs {f2}");
    assert!((f1 - 261.63).abs() < 0.1);
    let (bd, _, kind) = token_to_voice("bd");
    assert_eq!(bd, 55.0);
    assert_eq!(kind, VoiceKind::Sample);
    let (unk, _, _) = token_to_voice("zzzz");
    assert_eq!(unk, 220.0);
}

#[test]
fn token_to_voice_drum_table_each_entry() {
    let cases: &[(&str, f32, Waveform, VoiceKind)] = &[
        ("bd", 55.0, Waveform::Sine, VoiceKind::Sample),
        ("kick", 55.0, Waveform::Sine, VoiceKind::Sample),
        ("sd", 190.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("sn", 190.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("rim", 190.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("hh", 6000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("ch", 6000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("oh", 6000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("h", 6000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("cp", 1200.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("clap", 1200.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("lt", 90.0, Waveform::Sine, VoiceKind::Sample),
        ("mt", 120.0, Waveform::Sine, VoiceKind::Sample),
        ("ht", 160.0, Waveform::Sine, VoiceKind::Sample),
        // ("cb" is note-parsed as C-flat below and never reaches the
        // drum table; see token_to_voice_numeric_note_and_parse_failures.)
        ("rd", 4000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("cr", 5000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("crash", 5000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        ("perc", 1000.0, Waveform::Triangle, VoiceKind::Sample),
        ("noise", 1000.0, Waveform::WhiteNoise, VoiceKind::Synth),
        ("zzzz", 220.0, Waveform::Sawtooth, VoiceKind::Synth),
        ("", 220.0, Waveform::Sawtooth, VoiceKind::Synth),
        ("BD", 55.0, Waveform::Sine, VoiceKind::Sample),
        ("bd:2", 55.0, Waveform::Sine, VoiceKind::Sample),
        ("bd@2", 55.0, Waveform::Sine, VoiceKind::Sample),
        ("kick:1", 55.0, Waveform::Sine, VoiceKind::Sample),
        ("sd*2", 190.0, Waveform::WhiteNoise, VoiceKind::Sample),
    ];
    for &(tok, freq, wave, kind) in cases {
        assert_eq!(token_to_voice(tok), (freq, wave, kind), "token {tok:?}");
    }
}

#[test]
fn token_to_voice_numeric_note_and_parse_failures() {
    let saw_synth = (Waveform::Sawtooth, VoiceKind::Synth);
    for (tok, midi) in [
        ("69", 69.0f32),
        ("60", 60.0),
        ("69:2", 69.0),
        ("69@2", 69.0),
        ("69.5", 69.5),
        ("-12", -12.0),
        ("0", 0.0),
    ] {
        let (f, w, k) = token_to_voice(tok);
        assert!((f - midi_to_freq(midi)).abs() < 0.01, "{tok}: {f}");
        assert_eq!((w, k), saw_synth, "{tok}");
    }
    assert!((token_to_voice("69").0 - 440.0).abs() < 0.01);
    for (tok, expect) in [
        ("c4", 261.63f32),
        ("C4", 261.63),
        ("eb3", 155.56),
        ("f#5", 739.99),
        ("cs4", 277.18),
        ("cn4", 261.63),
        ("cn", 130.81),
        ("c4@2", 261.63),
        ("c4:9", 261.63),
    ] {
        let (f, w, k) = token_to_voice(tok);
        assert!((f - expect).abs() < 0.6, "{tok}: {f} vs {expect}");
        assert_eq!((w, k), saw_synth, "{tok}");
    }
    // `cb` is claimed by the note parser (C-flat, octave 3) before the
    // drum table is consulted, so it never sounds as the cowbell sample.
    let (cb_freq, cb_wave, cb_kind) = token_to_voice("cb");
    assert!((cb_freq - 123.47).abs() < 0.6, "cb: {cb_freq}");
    assert_eq!((cb_wave, cb_kind), saw_synth);
    // Parseable-but-non-finite numbers and unparseable atoms fall back.
    for tok in ["inf", "-inf", "NaN", "1e999", "z4", "c", "c4x", "4bd"] {
        assert_eq!(
            token_to_voice(tok),
            (220.0, Waveform::Sawtooth, VoiceKind::Synth),
            "token {tok:?} must fall back to A3"
        );
    }
}

#[test]
fn midi_to_freq_known_values() {
    assert!((midi_to_freq(69.0) - 440.0).abs() < 0.01);
    assert!((midi_to_freq(57.0) - 220.0).abs() < 0.01);
    assert!((midi_to_freq(81.0) - 880.0).abs() < 0.01);
    assert!((midi_to_freq(60.0) - 261.63).abs() < 0.1);
    assert!((midi_to_freq(0.0) - 8.18).abs() < 0.1);
}

#[test]
fn snapshot_conversion_schedules_samples() {
    let snaps = vec![MiniHapSnapshot {
        value: "c4".to_string(),
        start_cycle: 1.0,
        end_cycle: 1.5,
        literal_span: ByteSpan::new(0, 1),
        source_span: ByteSpan::new(0, 1),
    }];
    let evs = snapshots_to_trigger_events(&snaps, 0.5, 48_000);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].trigger_sample, 96_000); // 1 cycle @0.5cps = 2s
    assert_eq!(evs[0].duration_samples, 48_000);
    assert!((evs[0].freq_hz - 261.63).abs() < 0.1);
}

#[test]
fn snapshots_to_trigger_events_all_branches() {
    assert!(snapshots_to_trigger_events(&[], 0.5, 48_000).is_empty());
    // Invalid cps falls back to 0.5.
    for cps in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let evs = snapshots_to_trigger_events(&[snap("c4", 1.0, 1.5)], cps, 48_000);
        assert_eq!(evs[0].trigger_sample, 96_000, "cps {cps}");
        assert_eq!(evs[0].cps, 0.5);
    }
    // Valid cps.
    let evs = snapshots_to_trigger_events(&[snap("c4", 1.0, 1.5)], 2.0, 48_000);
    assert_eq!(evs[0].trigger_sample, 24_000);
    assert_eq!(evs[0].duration_samples, 12_000);
    assert_eq!(evs[0].cps, 2.0);
    // sr 0 clamps to 1.
    let evs = snapshots_to_trigger_events(&[snap("c4", 1.0, 2.0)], 1.0, 0);
    assert_eq!(evs[0].trigger_sample, 1);
    assert_eq!(evs[0].duration_samples, 1);
    // Start at/below zero and non-finite starts all land on sample 0.
    for start in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let evs = snapshots_to_trigger_events(&[snap("c4", start, start + 1.0)], 0.5, 48_000);
        assert_eq!(evs[0].trigger_sample, 0, "start {start}");
    }
    // Degenerate and invalid ends collapse to a one-sample duration.
    for end in [1.0, 0.5, f64::NAN] {
        let evs = snapshots_to_trigger_events(&[snap("c4", 1.0, end)], 0.5, 48_000);
        assert_eq!(evs[0].duration_samples, 1, "end {end}");
    }
    // Infinite and very long durations saturate/convert exactly.
    let evs = snapshots_to_trigger_events(&[snap("c4", 0.0, f64::INFINITY)], 0.5, 48_000);
    assert_eq!(evs[0].duration_samples, u64::MAX);
    let evs = snapshots_to_trigger_events(&[snap("c4", 0.0, 10_000.0)], 0.5, 48_000);
    assert_eq!(evs[0].duration_samples, 960_000_000);
    // Voice kind/waveform come from the token table.
    let evs = snapshots_to_trigger_events(
        &[
            snap("bd", 0.0, 1.0),
            snap("noise", 0.0, 1.0),
            snap("zzzz", 0.0, 1.0),
        ],
        0.5,
        48_000,
    );
    assert_eq!(evs.len(), 3);
    assert_eq!(
        (evs[0].freq_hz, evs[0].waveform, evs[0].voice_kind),
        (55.0, Waveform::Sine, VoiceKind::Sample)
    );
    assert_eq!(evs[1].voice_kind, VoiceKind::Synth);
    assert_eq!(evs[1].waveform, Waveform::WhiteNoise);
    assert_eq!(evs[2].voice_kind, VoiceKind::Synth);
    assert_eq!(evs[2].freq_hz, 220.0);
}

#[test]
fn snapshots_with_controls_decode_chain_controls() {
    use silverwave_desktop::backend::snapshots_with_controls_to_trigger_events;
    use silverwave_gui::MiniHapSnapshotWithControls;

    let mut controls = silverwave_core::ControlMap::new();
    controls.insert("lpf".to_string(), silverwave_core::Value::Float(900.0));
    controls.insert("gain".to_string(), silverwave_core::Value::Float(0.25));
    let wrapped = vec![MiniHapSnapshotWithControls {
        snapshot: snap("bd", 0.0, 1.0),
        controls,
    }];
    let evs = snapshots_with_controls_to_trigger_events(&wrapped, 0.5, 48_000);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].lpf, 900.0);
    assert_eq!(evs[0].gain, 0.25);
    assert_eq!(evs[0].cps, 0.5);

    // Alias keys decode onto the canonical fields too (`cutoff` -> lpf).
    let mut aliased = silverwave_core::ControlMap::new();
    aliased.insert("cutoff".to_string(), silverwave_core::Value::Float(1200.0));
    let wrapped = vec![MiniHapSnapshotWithControls {
        snapshot: snap("bd", 0.0, 1.0),
        controls: aliased,
    }];
    let evs = snapshots_with_controls_to_trigger_events(&wrapped, 0.5, 48_000);
    assert_eq!(evs[0].lpf, 1200.0);

    // Empty controls behave exactly like the plain snapshot path.
    let plain = snapshots_to_trigger_events(&[snap("bd", 0.0, 1.0)], 0.5, 48_000);
    let wrapped_empty = vec![MiniHapSnapshotWithControls {
        snapshot: snap("bd", 0.0, 1.0),
        controls: silverwave_core::ControlMap::new(),
    }];
    let with_empty = snapshots_with_controls_to_trigger_events(&wrapped_empty, 0.5, 48_000);
    assert_eq!(with_empty[0].lpf, plain[0].lpf);
    assert_eq!(with_empty[0].gain, plain[0].gain);
}

// ---------------------------------------------------------------------------
// Iteration-2 reachability helpers
// ---------------------------------------------------------------------------

#[test]
fn backend_from_connect_result_both_arms() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mini daemon");
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let mut writer = stream.try_clone().expect("writer");
        let mut reader = BufReader::new(stream);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let reply = if line.starts_with("STATUS") {
                "{\"status\":\"running\",\"cps\":0.6}"
            } else if line.starts_with("SET_CPS") {
                "{\"cps\":0.6}"
            } else {
                "{\"panicked\":true}"
            };
            if writeln!(writer, "{reply}").is_err() {
                break;
            }
            let _ = writer.flush();
        }
    });
    let daemon = silverwave_desktop::DaemonBackend::connect(addr, PathBuf::from("unused.pid"))
        .expect("connect mini daemon");
    let daemon_backend = backend_from_connect_result(Some(daemon));
    assert_eq!(daemon_backend.kind(), BackendKind::Daemon);
    assert_eq!(daemon_backend.cps(), 0.6);

    let mut local = backend_from_connect_result(None);
    assert_eq!(local.kind(), BackendKind::InProcess);
    local.evaluate("s(\"bd\")", None).expect("local eval");
    assert!(local.is_playing());
}

#[cfg(feature = "audio")]
#[test]
fn audio_thread_spawn_zero_rate_err_branch_and_fallback() {
    use silverwave_desktop::backend::AudioThread;
    use silverwave_dsp::TriggerEvent;
    // Rate 0: LiveAudio::new fails at once, so the owner thread takes
    // its inert error branch and spawn falls back to a default tap.
    let thread = AudioThread::spawn(0);
    assert_eq!(thread.poll_meters(), (0.0, 0.0));
    let tap = thread.tap();
    {
        let guard = tap.lock().unwrap();
        assert_eq!(
            guard.time_samples.len(),
            512,
            "fallback tap is the default tap"
        );
    }
    let ev = TriggerEvent::default_synth(Waveform::Sawtooth, 440.0);
    thread.push(&[ev]);
    thread.push(&[]);
    assert_eq!(thread.poll_meters(), (0.0, 0.0));
    drop(thread); // Shutdown breaks the error loop and joins.

    // A real rate exercises the live branch (or the same inert branch
    // on a device-less host) without panicking either way.
    let live = AudioThread::spawn(48_000);
    let (rms, peak) = live.poll_meters();
    assert!(rms.is_finite() && peak.is_finite());
    live.push(&[ev]);
    drop(live);
}
