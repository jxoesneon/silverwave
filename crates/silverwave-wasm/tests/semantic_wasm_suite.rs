//! Semantic frame/export suite: `tick_frame` must carry real rendered
//! commands and a true active-hap count (not empty placeholders or the
//! highlight count), halted engines must freeze their cycle, and unknown
//! export formats must error instead of silently returning WAV.

#![forbid(unsafe_code)]

use silverwave_gui::ReplError;
use silverwave_viz::DrawCmd;
use silverwave_wasm::SilverwaveWasmHandle;

#[test]
fn tick_frame_renders_real_inline_and_global_frames() {
    let mut handle = SilverwaveWasmHandle::new();
    // Before any evaluation there is nothing to render or count.
    let frame = handle.tick_frame(0.0);
    assert!(frame.global_viz.is_empty());
    assert!(frame.inline_viz.is_empty());
    assert_eq!(frame.hydra_uniforms.expect("hydra").active_hap_count, 0);

    handle
        .evaluate(r#"note("c4 e4 g4")._pianoroll()"#, None)
        .unwrap();
    let frame = handle.tick_frame(1000.0); // cycle 0.5 at cps 0.5; e4 active
    assert_eq!(frame.inline_viz.len(), 1);
    assert!(
        frame.inline_viz[0]
            .commands
            .iter()
            .any(|c| matches!(c, DrawCmd::FillRect { w, .. } if *w > 0.0)),
        "inline pianoroll commands: {:?}",
        frame.inline_viz[0].commands
    );
    assert!(
        frame
            .global_viz
            .iter()
            .any(|c| matches!(c, DrawCmd::FillRect { .. })),
        "global viz: {:?}",
        frame.global_viz
    );
    let hydra = frame.hydra_uniforms.expect("hydra");
    assert_eq!(hydra.active_hap_count, 1); // e4 only, not highlights.len()
    assert!((hydra.time_sec - 1.0).abs() < 1e-6);
    assert!((hydra.cycle - 0.5).abs() < 1e-6);
    assert!((hydra.cps - 0.5).abs() < 1e-6);
}

#[test]
fn halted_engine_freezes_cycle_across_ticks() {
    let mut handle = SilverwaveWasmHandle::new();
    handle.evaluate(r#"note("c4 e4")"#, None).unwrap();
    handle.tick_frame(1000.0);
    assert!((handle.engine.state.cycle - 0.5).abs() < 1e-9);
    handle.halt();
    let frame = handle.tick_frame(3000.0);
    assert!((handle.engine.state.cycle - 0.5).abs() < 1e-9);
    assert!((frame.hydra_uniforms.expect("hydra").cycle - 0.5).abs() < 1e-6);
}

#[test]
fn scope_anchor_has_no_tap_so_renders_no_fake_waveform() {
    let mut handle = SilverwaveWasmHandle::new();
    handle.evaluate(r#"s("bd sd")._scope()"#, None).unwrap();
    let frame = handle.tick_frame(500.0);
    assert_eq!(frame.inline_viz.len(), 1);
    assert!(frame.inline_viz[0].commands.is_empty());
}

#[test]
fn export_audio_rejects_unknown_formats_explicitly() {
    let mut handle = SilverwaveWasmHandle::new();
    let err = handle.export_audio("mp3", 1.0).unwrap_err();
    assert!(
        matches!(err, ReplError::ExportError { ref message } if message.contains("unsupported export format `mp3`")),
        "{err:?}"
    );
    let wav = handle.export_audio(" WAVE ", 1.0).unwrap();
    assert!(wav.starts_with(b"RIFF"));
    let flac = handle.export_audio("FlAc", 1.0).unwrap();
    assert!(flac.starts_with(b"fLaC"));
}

#[test]
fn tick_frame_nonfinite_and_negative_timestamps_freeze_at_zero() {
    let mut handle = SilverwaveWasmHandle::new();
    handle.evaluate(r#"note("c4 e4")"#, None).unwrap();
    // NaN / infinite clock readings take the explicit 0.0 branch: the
    // cycle does not jump to a fabricated position.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let frame = handle.tick_frame(bad);
        let hydra = frame.hydra_uniforms.expect("hydra");
        assert_eq!(hydra.time_sec, 0.0, "{bad}");
        assert_eq!(hydra.cycle, 0.0, "{bad}");
        assert_eq!(handle.engine.state.cycle, 0.0, "{bad}");
    }
    // Negative finite timestamps clamp to zero as well.
    let frame = handle.tick_frame(-500.0);
    assert_eq!(frame.hydra_uniforms.expect("hydra").time_sec, 0.0);
    // A later finite tick resumes from the frozen zero, not from NaN.
    let frame = handle.tick_frame(2000.0);
    assert!((frame.hydra_uniforms.expect("hydra").cycle - 1.0).abs() < 1e-6);
}

#[test]
fn tick_frame_export_and_slider_arms_follow_the_engine() {
    let mut handle = SilverwaveWasmHandle::new();
    handle
        .evaluate(r#"note("c4").gain(slider(0.5,0,1,0.1))"#, None)
        .unwrap();
    // `update_slider` patches the source in place without re-evaluation.
    let wid = handle.engine.widget_registry.all_widgets()[0].id;
    let patch = handle.update_slider(wid, 0.8).expect("known widget");
    assert_eq!(patch.clamped_value, 0.8);
    assert!(handle.engine.state.source.contains("0.8"));
    assert_eq!(handle.engine.state.eval_generation, 1);
    assert!(handle.update_slider(999, 0.1).is_none());
    handle.set_cps(0.0);
    assert_eq!(handle.engine.state.cps, 0.5);
    handle.set_cps(2.0);
    assert_eq!(handle.engine.state.cps, 2.0);
    // Invalid export cycles surface through the engine dispatch.
    let err = handle.export_audio("wav", 0.0).unwrap_err();
    assert!(matches!(err, ReplError::ExportError { .. }), "{err:?}");
    let err = handle.export_audio("flac", f64::NAN).unwrap_err();
    assert!(matches!(err, ReplError::ExportError { .. }), "{err:?}");
}

#[test]
fn evaluate_with_out_of_bounds_block_range_errors_and_saves_nothing() {
    let mut handle = SilverwaveWasmHandle::new();
    let err = handle.evaluate(r#"s("bd")"#, Some((0, 999))).unwrap_err();
    assert!(matches!(err, ReplError::ParseError { .. }), "{err:?}");
    assert_eq!(handle.offline_store.restore_last_sketch(), None);
}
