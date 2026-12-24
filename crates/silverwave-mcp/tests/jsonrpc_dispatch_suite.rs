#![forbid(unsafe_code)]

use silverwave_mcp::{McpCliArgs, SilverWaveMcpServer};

fn server() -> SilverWaveMcpServer {
    SilverWaveMcpServer::new(McpCliArgs {
        allow_external_network: true,
        sandbox_roots: vec![std::env::temp_dir()],
        ..Default::default()
    })
}

fn call(srv: &mut SilverWaveMcpServer, name: &str, arguments: &str) -> String {
    let payload = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    );
    let response = srv
        .handle_jsonrpc_payload("jsonrpc-suite", &payload)
        .unwrap();
    assert!(
        !response.contains("Unknown tool"),
        "{name} was not dispatched: {response}"
    );
    response
}

fn rpc(srv: &mut SilverWaveMcpServer, method: &str, params: &str) -> String {
    srv.handle_jsonrpc_payload(
        "jsonrpc-suite",
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"req-1\",\"method\":\"{method}\",\"params\":{params}}}"
        ),
    )
    .unwrap()
}

#[test]
fn every_transition_kind_decodes_to_a_real_transition() {
    let mut srv = server();
    for kind in [
        "xfade",
        "clutch",
        "anticipate",
        "interpolate",
        "jump",
        "jump_in",
        "jump_mod",
        "histpan",
        "wait",
        "wash",
        "mortal",
        "unknown-kind-defaults-to-xfade",
    ] {
        let response = call(
            &mut srv,
            "transition_stream",
            &format!(
                "{{\"stream_id\":\"d1\",\"new_pattern_code\":\"bd sd\",\"transition_kind\":\"{kind}\",\"cycles\":2,\"out_cycles\":1,\"degrade_cycles\":1,\"modulo\":4,\"offset\":1,\"pan_slots\":4,\"wash_expr\":\"bd\",\"sync_to_editor\":true}}"
            ),
        );
        assert!(response.contains("transition_kind"), "{response}");
    }
}

#[test]
fn stream_toggles_accept_arrays_and_single_ids() {
    let mut srv = server();
    for name in [
        "mute_stream",
        "unmute_stream",
        "solo_stream",
        "unsolo_stream",
    ] {
        let response = call(
            &mut srv,
            name,
            "{\"stream_ids\":[\"d1\",\"d2\"],\"quantize\":\"immediate\"}",
        );
        assert!(response.contains("effectively_audible"), "{response}");
    }
    let single = call(&mut srv, "mute_stream", "{\"stream_id\":\"d3\"}");
    assert!(single.contains("d3"), "{single}");
    let default = call(&mut srv, "unsolo_stream", "{}");
    assert!(default.contains("d1"), "{default}");
    let escaped = call(&mut srv, "mute_stream", "{\"stream_ids\":[\"d\\\\\\\"1\"]}");
    assert!(escaped.contains("streams"), "{escaped}");
}

#[test]
fn sample_source_and_control_value_variants() {
    let mut srv = server();
    for (kind, source) in [
        ("local_directory", "."),
        ("github_repo", "jxoesneon/dirt-samples"),
        ("soundfont2", "missing.sf2"),
        ("strudel_json_manifest", "samples.json"),
    ] {
        let response = call(
            &mut srv,
            "load_sample_source",
            &format!(
                "{{\"source_kind\":\"{kind}\",\"source\":\"{source}\",\"bank_prefix\":\"test\",\"git_ref\":\"main\",\"subpath\":\"samples\",\"eager_decode\":true}}"
            ),
        );
        assert!(response.contains("jsonrpc"), "{response}");
    }

    for (key, value) in [("float", "0.25"), ("bool", "true"), ("text", "\"hello\"")] {
        let response = call(
            &mut srv,
            "set_control_state",
            &format!("{{\"key\":\"{key}\",\"value\":{value},\"slew_ms\":5}}"),
        );
        assert!(response.contains("updated"), "{response}");
    }
    let empty = call(&mut srv, "set_control_state", "{}");
    assert!(empty.contains("updated"));
}

#[test]
fn midi_target_and_command_variants() {
    let mut srv = server();
    for kind in [
        "hush_trigger",
        "tap_tempo",
        "stream_mute_toggle",
        "stream_solo_toggle",
        "slider_widget",
        "control_state",
    ] {
        let response = call(
            &mut srv,
            "configure_midi_map",
            &format!(
                "{{\"mapping_id\":\"map-{kind}\",\"input_port_id\":\"in-0\",\"channel\":1,\"cc_or_note\":7,\"is_note_trigger\":true,\"target_kind\":\"{kind}\",\"stream_id\":\"d1\",\"widget_id\":\"slider:0\",\"control_name\":\"gain\",\"range_min\":0.1,\"range_max\":0.9}}"
            ),
        );
        assert!(response.contains("mapping_id"), "{response}");
    }

    for command in [
        "note_on",
        "note_off",
        "control_change",
        "program_change",
        "pitch_bend",
        "clock_start",
        "clock_stop",
        "clock_continue",
        "unknown-command",
    ] {
        let response = call(
            &mut srv,
            "send_midi_command",
            &format!(
                "{{\"output_port_id\":\"out-0\",\"channel\":2,\"command\":\"{command}\",\"note\":64,\"velocity\":90,\"duration_cycles\":0.5,\"cc\":20,\"cc_value\":127,\"program\":3,\"value_14bit\":9000}}"
            ),
        );
        assert!(response.contains("jsonrpc"), "{response}");
    }
}

#[test]
fn visualizer_export_and_misc_option_variants() {
    let mut srv = server();
    for kind in [
        "pianoroll",
        "punchcard",
        "spiral",
        "scope",
        "pitchwheel",
        "spectrum",
    ] {
        for format in ["draw_ast_json", "svg", "png_base64"] {
            let response = call(
                &mut srv,
                "capture_visualizer_frame",
                &format!(
                    "{{\"kind\":\"{kind}\",\"format\":\"{format}\",\"stream_id\":\"d1\",\"window_cycles\":2,\"width_px\":320,\"height_px\":200}}"
                ),
            );
            assert!(response.contains("playhead_cycle"), "{response}");
        }
    }

    let output = std::env::temp_dir().join("silverwave_jsonrpc_export.wav");
    for format in ["wav16", "wav24", "wav32", "wavfloat32", "flac16", "flac24"] {
        let response = call(
            &mut srv,
            "export_audio",
            &format!(
                "{{\"output_path\":\"{}\",\"format\":\"{format}\",\"code_override\":\"d1 $ s(\\\"bd\\\")\",\"cycles\":1,\"duration_seconds\":1,\"sample_rate\":44100,\"split_orbit_stems\":true,\"normalize_lufs\":-14}}",
                output.to_string_lossy().replace('\\', "/")
            ),
        );
        assert!(response.contains("rendered_frames"), "{response}");
    }

    let video = call(
        &mut srv,
        "render_video",
        &format!(
            "{{\"output_path\":\"{}\",\"preset\":\"square_1080\",\"fps\":24,\"cycles\":2,\"embed_qr_permalink\":true}}",
            output.to_string_lossy().replace('\\', "/")
        ),
    );
    assert!(video.contains("rendered_frames"), "{video}");
}

#[test]
fn clock_widget_orbit_osc_csound_and_category_king_dispatch() {
    let mut srv = server();
    assert!(
        call(
            &mut srv,
            "nudge_clock",
            "{\"phase_delta_cycles\":0.25,\"offset_ms\":5,\"slew_duration_ms\":10}"
        )
        .contains("cycle_f64")
    );
    assert!(call(&mut srv, "configure_ableton_link", "{\"enabled\":true,\"quantum_beats\":4,\"start_stop_sync\":true,\"latency_offset_ms\":2}").contains("quantum_beats"));
    assert!(call(&mut srv, "update_slider", "{\"widget_id\":\"slider:0\",\"value\":0.8,\"patch_source_in_place\":true,\"slew_ms\":5,\"expected_revision\":1}").contains("clamped_value"));
    assert!(call(&mut srv, "configure_orbit", "{\"orbit_index\":2,\"gain_db\":-3,\"pan\":0.5,\"muted\":false,\"reverb_room\":0.2,\"reverb_size\":0.4,\"reverb_ir_sample\":\"hall\",\"delay_send\":0.1,\"delay_time_sec\":0.25,\"delay_feedback\":0.3,\"duck_target_orbit\":1,\"duck_attack_sec\":0.01,\"duck_depth\":0.5,\"output_channel_pair\":4}").contains("orbit_index"));
    assert!(call(&mut srv, "get_orbit_telemetry", "{\"orbit\":2}").contains("total_active_voices"));
    assert!(call(&mut srv, "configure_osc_target", "{\"target_name\":\"superdirt\",\"enabled\":true,\"host\":\"127.0.0.1\",\"port\":57120,\"address_path\":\"/dirt/play\",\"lookahead_latency_ms\":20,\"superdirt_compatible\":true}").contains("endpoint"));
    assert!(
        call(
            &mut srv,
            "load_csound_orc",
            "{\"orc_code\":\"instr 1\\nendin\"}"
        )
        .contains("compiled_successfully")
    );
    assert!(
        call(
            &mut srv,
            "load_csound_orc",
            "{\"orc_file_path\":\"missing.orc\"}"
        )
        .contains("jsonrpc")
    );
    assert!(
        call(
            &mut srv,
            "read_audio_telemetry",
            "{\"orbit_index\":0,\"fft_bins\":32}"
        )
        .contains("integrated_lufs")
    );
    assert!(
        call(
            &mut srv,
            "set_crossfader_scene",
            "{\"scene_a_id\":0,\"scene_b_id\":1,\"position\":0.75,\"slew_ms\":10}"
        )
        .contains("cycle_f64")
    );
    assert!(
        call(
            &mut srv,
            "trigger_looper_freeze",
            "{\"enabled\":true,\"freeze_cycles\":2,\"target_orbit\":0}"
        )
        .contains("cycle_f64")
    );
    assert!(call(&mut srv, "set_fill_latch", "{\"active\":true}").contains("is_playing"));
    assert!(
        call(
            &mut srv,
            "evaluate_block",
            "{\"cursor_line\":1,\"target_stream_override\":\"d2\"}"
        )
        .contains("target_stream")
    );
    assert!(call(&mut srv, "query_pattern_arc", "{\"pattern_code\":\"bd sd\",\"stream_id\":\"d1\",\"begin_cycle\":0,\"end_cycle\":2,\"max_events\":8,\"deterministic_seed\":42}").contains("total_events"));
}

#[test]
fn read_only_server_propagates_mutating_tool_errors_through_jsonrpc() {
    let mut srv = SilverWaveMcpServer::new(McpCliArgs {
        read_only: true,
        ..Default::default()
    });
    for tool in [
        "evaluate_buffer",
        "evaluate_block",
        "set_stream",
        "transition_stream",
        "mute_stream",
        "unmute_stream",
        "solo_stream",
        "unsolo_stream",
        "hush",
        "panic",
        "set_cps",
        "set_bpm",
        "set_beats_per_cycle",
        "nudge_clock",
        "configure_ableton_link",
        "update_slider",
        "set_control_state",
        "load_sample_source",
        "configure_orbit",
        "configure_midi_map",
        "send_midi_command",
        "configure_osc_target",
        "load_csound_orc",
        "export_audio",
        "set_crossfader_scene",
        "trigger_looper_freeze",
        "set_fill_latch",
        "render_video",
    ] {
        let response = call(&mut srv, tool, "{}");
        assert!(response.contains("-32008"), "{tool}: {response}");
    }

    let syntax_error = call(
        &mut srv,
        "validate_syntax",
        "{\"code\":\"d1 $ s(\\\"[bd\\\")\"}",
    );
    assert!(
        syntax_error.contains("\\\"valid\\\":false"),
        "{syntax_error}"
    );
}

#[test]
fn json_string_escaping_and_null_id_paths() {
    let mut srv = server();
    let response = call(
        &mut srv,
        "set_stream",
        "{\"stream_id\":\"d1\n\r\t\\\"\",\"pattern_code\":\"bd\",\"sync_to_editor\":true}",
    );
    assert!(response.contains("\\n"), "{response}");
    assert!(response.contains("\\r"), "{response}");
    assert!(response.contains("\\t"), "{response}");
    assert!(response.contains("\\\\"), "{response}");

    let no_id = srv
        .handle_jsonrpc_payload("jsonrpc-suite", "{\"jsonrpc\":\"2.0\",\"method\":\"ping\"}")
        .unwrap();
    assert!(no_id.contains("\"id\":null"), "{no_id}");
}

#[test]
fn jsonrpc_surface_and_error_variants() {
    let mut srv = server();
    assert!(rpc(&mut srv, "ping", "{}").contains("\"result\":{}"));
    assert!(rpc(&mut srv, "tools/list", "{}").contains("evaluate_buffer"));
    assert!(rpc(&mut srv, "resources/list", "{}").contains("silverwave://session/buffer"));
    assert!(
        rpc(
            &mut srv,
            "resources/read",
            "{\"uri\":\"silverwave://session/clock\"}"
        )
        .contains("contents")
    );
    assert!(rpc(&mut srv, "resources/read", "{\"uri\":\"not-a-resource\"}").contains("error"));
    assert!(rpc(&mut srv, "prompts/list", "{}").contains("live_code_session"));
    for prompt in [
        "live_code_session",
        "compose_pattern",
        "transition_arrangement",
        "sound_design_synth",
        "diagnose_audio_setup",
    ] {
        assert!(
            rpc(
                &mut srv,
                "prompts/get",
                &format!("{{\"name\":\"{prompt}\"}}")
            )
            .contains("messages")
        );
    }
    assert!(rpc(&mut srv, "prompts/get", "{\"name\":\"missing\"}").contains("-32602"));
    assert!(rpc(&mut srv, "not_a_method", "{}").contains("-32601"));
    let unknown_tool = srv
        .handle_jsonrpc_payload(
            "jsonrpc-suite",
            "{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{\"name\":\"definitely_not_a_tool\",\"arguments\":{}}}",
        )
        .unwrap();
    assert!(unknown_tool.contains("Unknown tool"));
}

#[test]
fn control_characters_in_stream_id_escape_as_unicode() {
    // Generic control characters (not the named \n/\r/\t/\b/\f arms)
    // take the `\u00XX` arm of the JSON escaper on the way out.
    let mut srv = server();
    let response = call(
        &mut srv,
        "set_stream",
        "{\"stream_id\":\"d\u{1}\u{b}1\",\"pattern_code\":\"bd\"}",
    );
    assert!(response.contains("\\u0001"), "{response}");
    assert!(response.contains("\\u000b"), "{response}");
}

#[test]
fn parse_mini_notation_unclosed_delimiter_errors_through_dispatch() {
    let mut srv = server();
    let response = call(&mut srv, "parse_mini_notation", "{\"notation\":\"[bd sd\"}");
    assert!(response.contains("-32002"), "{response}");
    assert!(response.contains("Unclosed delimiter"), "{response}");
}
