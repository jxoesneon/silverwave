#![forbid(unsafe_code)]

use silverwave_mcp::*;
use std::collections::BTreeMap;

fn assert_invalid_params<T: std::fmt::Debug>(result: Result<T, McpProtocolError>) {
    let err = result.unwrap_err();
    assert_eq!(err.code, ERR_INVALID_PARAMS, "{err:?}");
    assert!(
        err.message.contains("finite") || err.message.contains("empty"),
        "{err:?}"
    );
}

fn orbit_request() -> ConfigureOrbitRequest {
    ConfigureOrbitRequest {
        orbit_index: 0,
        gain_db: None,
        pan: None,
        muted: None,
        reverb_room: None,
        reverb_size: None,
        reverb_ir_sample: None,
        delay_send: None,
        delay_time_sec: None,
        delay_feedback: None,
        duck_target_orbit: None,
        duck_attack_sec: None,
        duck_depth: None,
        output_channel_pair: None,
    }
}

#[test]
fn finite_validation_covers_every_clock_slider_orbit_and_crossfader_field() {
    let mut srv = SilverWaveMcpServer::default();
    let cps_before = srv.cps;
    let beats_before = srv.beats_per_cycle;

    // set_bpm: ramp_cycles is the one optional field the earlier finite
    // suite did not exercise.
    assert_invalid_params(srv.set_bpm(SetBpmRequest {
        bpm: 120.0,
        beats_per_cycle: None,
        ramp_cycles: Some(f64::NAN),
    }));

    // nudge_clock: slew_duration_ms (required f64 field).
    assert_invalid_params(srv.nudge_clock(NudgeClockRequest {
        phase_delta_cycles: None,
        offset_ms: None,
        slew_duration_ms: f64::INFINITY,
    }));
    assert_invalid_params(srv.nudge_clock(NudgeClockRequest {
        phase_delta_cycles: None,
        offset_ms: None,
        slew_duration_ms: f64::NAN,
    }));

    // update_slider: slew_ms alongside the already-covered value field.
    assert_invalid_params(srv.update_slider(UpdateSliderRequest {
        widget_id: "slider:0".to_string(),
        value: 0.5,
        patch_source_in_place: false,
        slew_ms: f64::INFINITY,
        expected_revision: None,
    }));

    // set_crossfader_scene: slew_ms alongside xfader_position.
    assert_invalid_params(srv.set_crossfader_scene(SetCrossfaderSceneRequest {
        scene_a_id: None,
        scene_b_id: None,
        xfader_position: 0.5,
        slew_ms: f64::NAN,
    }));

    // configure_orbit: every remaining optional float field.
    let mut req = orbit_request();
    req.reverb_room = Some(f64::INFINITY);
    assert_invalid_params(srv.configure_orbit(req));
    let mut req = orbit_request();
    req.reverb_size = Some(f64::NAN);
    assert_invalid_params(srv.configure_orbit(req));
    let mut req = orbit_request();
    req.delay_send = Some(f64::INFINITY);
    assert_invalid_params(srv.configure_orbit(req));
    let mut req = orbit_request();
    req.delay_time_sec = Some(f64::NAN);
    assert_invalid_params(srv.configure_orbit(req));
    let mut req = orbit_request();
    req.delay_feedback = Some(f64::INFINITY);
    assert_invalid_params(srv.configure_orbit(req));
    let mut req = orbit_request();
    req.duck_attack_sec = Some(f64::NAN);
    assert_invalid_params(srv.configure_orbit(req));
    let mut req = orbit_request();
    req.duck_depth = Some(f64::INFINITY);
    assert_invalid_params(srv.configure_orbit(req));

    // Rejections happen before any mutation.
    assert!((srv.cps - cps_before).abs() < f64::EPSILON);
    assert!((srv.beats_per_cycle - beats_before).abs() < f64::EPSILON);
    assert_eq!(srv.orbits[0].gain_db, 0.0);
}

#[test]
fn finite_values_still_clamp_after_rejections() {
    let mut srv = SilverWaveMcpServer::default();
    let nudged = srv
        .nudge_clock(NudgeClockRequest {
            phase_delta_cycles: Some(0.5),
            offset_ms: Some(f64::INFINITY),
            slew_duration_ms: 1.0,
        })
        .unwrap_err();
    assert_eq!(nudged.code, ERR_INVALID_PARAMS);
    let ok = srv
        .nudge_clock(NudgeClockRequest {
            phase_delta_cycles: Some(-10.0),
            offset_ms: None,
            slew_duration_ms: 0.0,
        })
        .unwrap();
    assert!((ok.cycle_f64 - 0.0).abs() < f64::EPSILON);
}

#[test]
fn encode_share_url_rejects_empty_base_url_directly_and_via_dispatch() {
    let srv = SilverWaveMcpServer::default();
    let err = srv
        .encode_share_url(EncodeShareUrlRequest {
            code: Some("bd".to_string()),
            base_url: String::new(),
            include_session_metadata: false,
        })
        .unwrap_err();
    assert_eq!(err.code, ERR_INVALID_PARAMS);
    assert!(err.message.contains("base_url"), "{err:?}");

    let err = srv
        .encode_share_url(EncodeShareUrlRequest {
            code: None,
            base_url: "  ".to_string(),
            include_session_metadata: false,
        })
        .unwrap_err();
    assert_eq!(err.code, ERR_INVALID_PARAMS);

    let mut srv = SilverWaveMcpServer::default();
    let response = srv
        .handle_jsonrpc_payload(
            "empty-base-client",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"encode_share_url\",\"arguments\":{\"code\":\"bd\",\"base_url\":\"\"}}}",
        )
        .unwrap();
    assert!(response.contains("-32602"), "{response}");
    assert!(response.contains("base_url"), "{response}");
}

#[test]
fn prompts_get_dispatch_renders_default_style_for_every_prompt() {
    let mut srv = SilverWaveMcpServer::default();
    for name in [
        "live_code_session",
        "compose_pattern",
        "transition_arrangement",
        "sound_design_synth",
        "diagnose_audio_setup",
    ] {
        let response = srv
            .handle_jsonrpc_payload(
                "prompt-client",
                &format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"prompts/get\",\"params\":{{\"name\":\"{name}\"}}}}"
                ),
            )
            .unwrap();
        assert!(response.contains("\"messages\""), "{name}: {response}");
        assert!(response.contains("style=algorave"), "{name}: {response}");
        assert!(response.contains(name), "{name}: {response}");
    }

    // The typed surface still records the style argument.
    let mut args = BTreeMap::new();
    args.insert("style".to_string(), "ambient".to_string());
    let payload = srv
        .get_prompt(SilverWavePromptId::DiagnoseAudioSetup, args)
        .unwrap();
    assert!(payload.system_instructions.contains("style=ambient"));
}

#[test]
fn telemetry_dispatch_unknown_orbit_and_fft_clamp_variants() {
    let mut srv = SilverWaveMcpServer::default();

    // Unknown orbit index through dispatch: empty orbits, Ok envelope.
    let unknown = srv
        .handle_jsonrpc_payload(
            "tele-client",
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"get_orbit_telemetry\",\"arguments\":{\"orbit\":99}}}",
        )
        .unwrap();
    assert!(unknown.contains("total_active_voices"), "{unknown}");
    assert!(unknown.contains("total_active_voices\\\":0"), "{unknown}");
    assert!(unknown.contains("orbits\\\":0"), "{unknown}");

    // FFT bins below/above the clamp range through dispatch.
    for bins in [0_u64, 1, 2048, 99999] {
        let response = srv
            .handle_jsonrpc_payload(
                "tele-client",
                &format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{{\"name\":\"read_audio_telemetry\",\"arguments\":{{\"fft_bins\":{bins}}}}}}}"
                ),
            )
            .unwrap();
        assert!(response.contains("integrated_lufs"), "{response}");
    }

    // validate_syntax through dispatch with no code argument falls back to
    // the current buffer (which contains a slider call).
    let validated = srv
        .handle_jsonrpc_payload(
            "tele-client",
            "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"validate_syntax\",\"arguments\":{}}}",
        )
        .unwrap();
    assert!(validated.contains("valid"), "{validated}");
}
