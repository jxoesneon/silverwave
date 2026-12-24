//! Semantic plugin suite: tonal transposition by tonic, transport
//! loop-restart seeks, sample-accurate automation windows in the
//! processor, stopped-transport suppression, and config sync mapping.

#![forbid(unsafe_code)]

use silverwave_core::Rational64;
use silverwave_io::{HostTransportSnapshot, PluginMidiEvent, PluginSyncMode};
use silverwave_plugin::{
    DawAutomationEvent, DawPluginConfig, DawTransportSynchronizer, NUM_PLUGIN_STEREO_ORBIT_BUSES,
    ParamId, ScheduledOrbitImpulse, SilverWaveDawPlugin, TonalTheoryDescriptor,
};

fn snap(playing: bool, pos_beats: Option<f64>) -> HostTransportSnapshot {
    HostTransportSnapshot {
        playing,
        tempo_bpm: 120.0,
        pos_beats,
        pos_samples: Some(0),
        time_sig_num: 4,
        time_sig_den: 4,
    }
}

fn impulse(sample_offset: u32, orbit_index: u8) -> ScheduledOrbitImpulse {
    ScheduledOrbitImpulse {
        sample_offset,
        orbit_index,
        midi_note: 60,
        velocity: 1.0,
        gain_left: 1.0,
        gain_right: 1.0,
    }
}

#[test]
fn tonal_scales_transpose_and_spell_by_tonic() {
    let cases: [(&str, Vec<&str>); 7] = [
        ("G:major", vec!["G", "A", "B", "C", "D", "E", "F#"]),
        ("F:major", vec!["F", "G", "A", "Bb", "C", "D", "E"]),
        ("Bb:major", vec!["Bb", "C", "D", "Eb", "F", "G", "A"]),
        ("D:dorian", vec!["D", "E", "F", "G", "A", "B", "C"]),
        ("A:minor", vec!["A", "B", "C", "D", "E", "F", "G"]),
        ("E:phrygian", vec!["E", "F", "G", "A", "B", "C", "D"]),
        ("C:mixolydian", vec!["C", "D", "E", "F", "G", "A", "Bb"]),
    ];
    for (query, expected) in cases {
        let desc = TonalTheoryDescriptor::resolve_scale(query);
        assert_eq!(desc.pitch_classes, expected, "{query}");
    }
    let locrian = TonalTheoryDescriptor::resolve_scale("E:locrian");
    assert_eq!(
        locrian.intervals,
        vec!["1P", "2m", "3m", "4P", "5d", "6m", "7m"]
    );
}

#[test]
fn tonal_lydian_double_flat_and_triple_accidental_fallback_spellings() {
    // Lydian (the one mode the first suite missed) with its raised 4th.
    let lydian = TonalTheoryDescriptor::resolve_scale("C:lydian");
    assert_eq!(
        lydian.pitch_classes,
        vec!["C", "D", "E", "F#", "G", "A", "B"]
    );
    assert_eq!(
        lydian.intervals,
        vec!["1P", "2M", "3M", "4#", "5P", "6M", "7M"]
    );
    let g_lydian = TonalTheoryDescriptor::resolve_scale("G:lydian");
    assert_eq!(
        g_lydian.pitch_classes,
        vec!["G", "A", "B", "C#", "D", "E", "F#"]
    );

    // Double-flat tonic: every degree is spelled with `bb`.
    let cbb_major = TonalTheoryDescriptor::resolve_scale("Cbb:major");
    assert_eq!(
        cbb_major.pitch_classes,
        vec!["Cbb", "Dbb", "Ebb", "Fbb", "Gbb", "Abb", "Bbb"]
    );

    // Triple-accidental spellings fall back to the sharp pitch-class
    // name for that target pc instead of emitting `Ebbb` etc.
    // Cbb minor: degree 3 (E) needs -3 -> falls back to C# (pc 1);
    // degrees 6/7 likewise fall back to F# / G#.
    let cbb_minor = TonalTheoryDescriptor::resolve_scale("Cbb:minor");
    assert_eq!(
        cbb_minor.pitch_classes,
        vec!["Cbb", "Dbb", "C#", "Fbb", "Gbb", "F#", "G#"]
    );
    // C## lydian: degree 4 (F) needs +3 -> falls back to G# (pc 8).
    let csx_lydian = TonalTheoryDescriptor::resolve_scale("C##:lydian");
    assert_eq!(
        csx_lydian.pitch_classes,
        vec!["C##", "D##", "E##", "G#", "G##", "A##", "B##"]
    );
}

#[test]
fn tonal_malformed_tonics_fall_back_to_c_without_panicking() {
    // Empty tonic (`:major`), unknown letter (`H:`), empty query, and
    // junk after the letter (`CX:` breaks the accidental loop) all
    // resolve pitch classes as C major rather than panicking.
    let c_major: Vec<String> = ["C", "D", "E", "F", "G", "A", "B"]
        .iter()
        .map(ToString::to_string)
        .collect();
    for query in [":major", "H:major", "Z:minor", "CX:major", ""] {
        let desc = TonalTheoryDescriptor::resolve_scale(query);
        let expected = if query.contains("minor") {
            ["C", "D", "Eb", "F", "G", "Ab", "Bb"]
                .iter()
                .map(ToString::to_string)
                .collect()
        } else {
            c_major.clone()
        };
        assert_eq!(desc.pitch_classes, expected, "{query}");
    }
    // No colon at all defaults the scale name to major.
    let bare = TonalTheoryDescriptor::resolve_scale("G");
    assert_eq!(bare.scale_name, "major");
    assert_eq!(bare.pitch_classes[0], "G");
    // `#` then `B` accidentals cancel: C#B is pitch class C spelled
    // from the C letter, so the degree letters stay diatonic.
    let cancelled = TonalTheoryDescriptor::resolve_scale("C#B:major");
    assert_eq!(cancelled.pitch_classes, c_major);
}

#[test]
fn tonal_json_escapes_every_control_branch() {
    let desc = TonalTheoryDescriptor {
        tonic: "A\"B\\C\nD\rE\tF\u{1}G\u{7f}".to_string(),
        scale_name: "s\"\\\n".to_string(),
        intervals: vec!["1P\t".to_string()],
        pitch_classes: vec!["C\r".to_string(), "D\u{2}".to_string()],
    };
    let json = desc.to_json();
    assert!(json.contains("\\\""), "{json}");
    assert!(json.contains("\\\\"), "{json}");
    assert!(json.contains("\\n"), "{json}");
    assert!(json.contains("\\r"), "{json}");
    assert!(json.contains("\\t"), "{json}");
    assert!(json.contains("\\u0001"), "{json}");
    assert!(json.contains("\\u007f"), "{json}");
    assert!(json.contains("\\u0002"), "{json}");
    // No raw control characters survive into the JSON text.
    assert!(!json.chars().any(|c| c.is_control()), "{json:?}");
}

#[test]
fn tonal_json_escapes_special_characters() {
    let desc = TonalTheoryDescriptor::resolve_scale("C\":minor");
    let json = desc.to_json();
    assert!(json.contains("\\\""), "{json}");
    assert!(json.contains(r#""scale":"minor""#), "{json}");
}

#[test]
fn transport_seeks_back_on_loop_restart() {
    let mut sync = DawTransportSynchronizer::new(48_000.0);
    let first = sync
        .advance_buffer_span(&snap(true, Some(4.0)), 480)
        .unwrap();
    assert_eq!(first.begin, Rational64::from_integer(1));
    // Same host position re-reported: internal advance continues (no dup).
    let second = sync
        .advance_buffer_span(&snap(true, Some(4.0)), 480)
        .unwrap();
    assert!(second.begin > first.begin, "{first:?} {second:?}");
    // Loop restart: host jumps back to beat 0 — the span must follow.
    let restarted = sync
        .advance_buffer_span(&snap(true, Some(0.0)), 480)
        .unwrap();
    assert_eq!(restarted.begin, Rational64::from_integer(0));
}

#[test]
fn automation_applies_at_its_sample_offset_not_buffer_start() {
    let mut plugin = SilverWaveDawPlugin::default();
    // Default macro0 = 0.5 -> unity scale (0.5 * 2.0).
    plugin.schedule_orbit_impulse(impulse(0, 0));
    plugin.schedule_orbit_impulse(impulse(20, 0));
    let automation = [
        DawAutomationEvent::ParamValue {
            sample_offset: 10,
            param_id: 0 as ParamId,
            normalized_value: 0.25, // -> scale 0.5 from offset 10 on
        },
        DawAutomationEvent::ParamValue {
            sample_offset: 999,
            param_id: 5 as ParamId,
            normalized_value: 0.9, // after all impulses: state only
        },
    ];
    let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
    let mut midi: Vec<PluginMidiEvent> = Vec::new();
    plugin.process_daw_buffer(
        &snap(true, Some(0.0)),
        &automation,
        128,
        &mut buses,
        &mut midi,
    );
    // Impulse at 0 rendered at unity (before the offset-10 event).
    // From offset 10 the macro ramps linearly 0.5 -> 0.25 reaching
    // its target at the block end (128): at offset 20 the ramped
    // value is 0.5 - 0.25 * (10/118) = 0.4788, i.e. scale 0.9576.
    // (Instant-set at the offset would give 1.0 + 0.5 = 1.5;
    // apply-all-upfront would give 1.0 total.)
    let expected = 1.0 + 2.0 * (0.5 - 0.25 * (10.0 / 118.0));
    assert!(
        (buses[0][0] - expected).abs() < 1e-4,
        "expected ramped {expected}, got {}",
        buses[0][0]
    );
    assert_eq!(midi.len(), 2);
    // Tail automation landed on param state for the next buffer.
    assert!((plugin.params.slots[5].current_value - 0.9).abs() < 1e-6);
}

#[test]
fn stopped_transport_suppresses_impulses_but_keeps_automation() {
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(0, 2));
    let automation = [DawAutomationEvent::ParamValue {
        sample_offset: 0,
        param_id: 5 as ParamId,
        normalized_value: 0.7,
    }];
    let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
    let mut midi: Vec<PluginMidiEvent> = Vec::new();
    plugin.process_daw_buffer(
        &snap(false, Some(0.0)),
        &automation,
        128,
        &mut buses,
        &mut midi,
    );
    assert_eq!(buses[2][0], 0.0);
    assert!(midi.is_empty());
    assert!((plugin.params.slots[5].current_value - 0.7).abs() < 1e-6);
    // The dropped impulse does not leak into the next playing buffer.
    plugin.process_daw_buffer(&snap(true, Some(0.0)), &[], 128, &mut buses, &mut midi);
    assert_eq!(buses[2][0], 0.0);
    assert!(midi.is_empty());
}

#[test]
fn sync_config_maps_to_transport_sync_mode() {
    let off = SilverWaveDawPlugin::new(
        DawPluginConfig {
            sync_to_host_transport: false,
            ..DawPluginConfig::default()
        },
        48_000.0,
    );
    assert_eq!(off.transport.sync_mode, PluginSyncMode::InternalOrLink);
    let on = SilverWaveDawPlugin::default();
    assert_eq!(on.transport.sync_mode, PluginSyncMode::HostTransport);
}

#[test]
fn transport_seeks_forward_and_ignores_host_in_internal_mode() {
    let mut sync = DawTransportSynchronizer::new(48_000.0);
    sync.advance_buffer_span(&snap(true, Some(0.0)), 480)
        .unwrap();
    // Forward seek: host jumps to beat 40 (cycle 10) — snap forward.
    let seeked = sync
        .advance_buffer_span(&snap(true, Some(40.0)), 480)
        .unwrap();
    assert_eq!(seeked.begin, Rational64::from_integer(10));

    // Internal sync mode ignores a (wildly different) host position and
    // keeps advancing from its own cycle.
    let mut internal = DawTransportSynchronizer::new(48_000.0);
    internal.sync_mode = PluginSyncMode::InternalOrLink;
    let first = internal
        .advance_buffer_span(&snap(true, Some(400.0)), 480)
        .unwrap();
    assert_eq!(first.begin, Rational64::from_integer(0));
    let second = internal
        .advance_buffer_span(&snap(true, Some(400.0)), 480)
        .unwrap();
    assert!(second.begin > first.begin, "{first:?} {second:?}");

    // HostTransport with no reported position also advances internally.
    let mut no_pos = DawTransportSynchronizer::new(48_000.0);
    let a = no_pos.advance_buffer_span(&snap(true, None), 480).unwrap();
    let b = no_pos.advance_buffer_span(&snap(true, None), 480).unwrap();
    assert_eq!(a.begin, Rational64::from_integer(0));
    assert!(b.begin > a.begin);
}

#[test]
fn transport_stopped_and_zero_frame_buffers_yield_no_span() {
    let mut sync = DawTransportSynchronizer::new(48_000.0);
    assert!(
        sync.advance_buffer_span(&snap(false, Some(0.0)), 480)
            .is_none()
    );
    assert!(
        sync.advance_buffer_span(&snap(true, Some(0.0)), 0)
            .is_none()
    );
    assert_eq!(sync.current_cycle_f64, 0.0);
    // Tempo/time-signature still land on the synchronizer state.
    let three_four = HostTransportSnapshot {
        playing: true,
        tempo_bpm: 60.0,
        pos_beats: Some(0.0),
        pos_samples: Some(0),
        time_sig_num: 3,
        time_sig_den: 4,
    };
    let span = sync.advance_buffer_span(&three_four, 48_000).unwrap();
    assert_eq!(sync.beats_per_cycle, 3.0);
    assert_eq!(sync.tempo_bpm, 60.0);
    // 1 second at cps = (60/60)/3 = 1/3 cycle (f64-approximated rational).
    assert!((span.end.to_f64() - 1.0 / 3.0).abs() < 1e-6, "{span:?}");
}

#[test]
fn automation_lands_on_playing_buffer_with_no_impulses() {
    let mut plugin = SilverWaveDawPlugin::default();
    // No impulses queued at all: the `prev_offset.is_none()` tail path
    // must still land every automation event on param state.
    let automation = [
        DawAutomationEvent::ParamValue {
            sample_offset: 10,
            param_id: 5 as ParamId,
            normalized_value: 0.7,
        },
        DawAutomationEvent::PolyParamMod {
            sample_offset: 20,
            param_id: 0 as ParamId,
            note_id: 60,
            amount: -0.25,
        },
    ];
    let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
    let mut midi: Vec<PluginMidiEvent> = Vec::new();
    plugin.process_daw_buffer(
        &snap(true, Some(0.0)),
        &automation,
        128,
        &mut buses,
        &mut midi,
    );
    assert!(buses.iter().all(|b| *b == [0.0, 0.0]));
    assert!(midi.is_empty());
    assert!((plugin.params.slots[5].current_value - 0.7).abs() < 1e-6);
    // Poly modulation for note 60 landed too (0.5 base - 0.25 offset).
    assert!((plugin.params.effective_value(0 as ParamId, Some(60)) - 0.25).abs() < 1e-6);
}

#[test]
fn poly_automation_applies_at_its_offset_not_buffer_start() {
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(0, 1));
    plugin.schedule_orbit_impulse(impulse(20, 1));
    // Both impulses are pitch 60, but each voice owns a distinct
    // allocated CLAP note_id; the poly-mod targets the second
    // voice by that id, not by pitch.
    let ids = plugin.pending_note_ids();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    let automation = [DawAutomationEvent::PolyParamMod {
        sample_offset: 10,
        param_id: 0 as ParamId,
        note_id: ids[1],
        amount: -0.25, // ramps 0 -> -0.25 reaching it at the block end
    }];
    let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
    let mut midi: Vec<PluginMidiEvent> = Vec::new();
    plugin.process_daw_buffer(
        &snap(true, Some(0.0)),
        &automation,
        128,
        &mut buses,
        &mut midi,
    );
    // Offset-0 impulse at unity. The second voice's poly offset
    // ramps 0 -> -0.25 from offset 10 to the block end (128), so at
    // offset 20 it is -0.25 * (10/118): macro0 effective 0.4788,
    // scale 0.9576. The first voice is untouched by the second
    // voice's modulation (distinct note_ids, same pitch).
    let expected = 1.0 + 2.0 * (0.5 - 0.25 * (10.0 / 118.0));
    assert!(
        (buses[1][0] - expected).abs() < 1e-4,
        "expected ramped {expected}, got {}",
        buses[1][0]
    );
    assert_eq!(midi.len(), 2);
}

fn run_block(
    plugin: &mut SilverWaveDawPlugin,
    automation: &[DawAutomationEvent],
    frames: usize,
) -> (
    [[f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES],
    Vec<PluginMidiEvent>,
) {
    let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
    let mut midi: Vec<PluginMidiEvent> = Vec::new();
    plugin.process_daw_buffer(
        &snap(true, Some(0.0)),
        automation,
        frames,
        &mut buses,
        &mut midi,
    );
    (buses, midi)
}

#[test]
fn host_note_id_wraps_at_max_and_counter_advances_past_supplied() {
    let mut plugin = SilverWaveDawPlugin::default();
    // Host supplies i32::MAX: the rotating counter wraps to 1, so the
    // next auto-allocated voice does not collide with the host id.
    plugin.schedule_orbit_impulse_with_note_id(impulse(0, 0), i32::MAX);
    plugin.schedule_orbit_impulse(impulse(0, 0));
    assert_eq!(plugin.pending_note_ids(), vec![i32::MAX, 1]);

    // Host supplies an id ahead of the counter: the counter jumps
    // past it (10 -> next auto is 11, not a collision).
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse_with_note_id(impulse(0, 0), 10);
    plugin.schedule_orbit_impulse(impulse(0, 0));
    assert_eq!(plugin.pending_note_ids(), vec![10, 11]);

    // Host supplies an id behind the counter: counter untouched.
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(0, 0)); // allocates 1, counter -> 2
    plugin.schedule_orbit_impulse_with_note_id(impulse(0, 0), 1);
    plugin.schedule_orbit_impulse(impulse(0, 0)); // allocates 2
    assert_eq!(plugin.pending_note_ids(), vec![1, 1, 2]);
}

#[test]
fn active_note_lookup_and_unknown_note_offs() {
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(4, 3));
    let ids = plugin.pending_note_ids();
    let (buses, midi) = run_block(&mut plugin, &[], 128);
    assert_eq!(buses[3][0], 1.0);
    assert_eq!(midi.len(), 1);
    // active_note reports (channel, pitch) under the allocated id;
    // unknown ids/pitches are None, never a panic or a wrong voice.
    assert_eq!(plugin.active_note(ids[0]), Some((3, 60)));
    assert_eq!(plugin.active_note(999), None);
    assert_eq!(plugin.pitch_for_note_id(ids[0]), Some(60));
    assert_eq!(plugin.note_off(3, 61), None, "unknown pitch");
    assert_eq!(plugin.note_off_by_id(999), None);
    assert_eq!(plugin.note_off(3, 60), Some(ids[0]));
    assert_eq!(plugin.active_note(ids[0]), None);
    assert_eq!(plugin.note_off(3, 60), None, "already released");
}

#[test]
fn ramp_nonfinite_macro_target_falls_back_to_zero() {
    // A NaN macro automation value targets 0.0 on the ramp lane:
    // from the 0.5 start, offset 10 -> block end 128, the value at
    // sample 69 (half-way) is 0.25, i.e. gain scale 0.5.
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(69, 0));
    let automation = [DawAutomationEvent::ParamValue {
        sample_offset: 10,
        param_id: 0 as ParamId,
        normalized_value: f32::NAN,
    }];
    let (buses, _midi) = run_block(&mut plugin, &automation, 128);
    assert!(
        (buses[0][0] - 0.5).abs() < 1e-4,
        "NaN macro ramps to 0: half-way scale 0.5, got {}",
        buses[0][0]
    );
}

#[test]
fn ramp_nonfinite_poly_amount_ramps_back_to_zero() {
    // Preset poly offset 0.4 for the voice; a NaN poly event targets
    // 0.0, so half-way through the block the offset is 0.2 and the
    // macro effective is base 0.5 + 0.2 = 0.7 (scale 1.4).
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(69, 1));
    let ids = plugin.pending_note_ids();
    plugin
        .params
        .apply_automation(DawAutomationEvent::PolyParamMod {
            sample_offset: 0,
            param_id: 0 as ParamId,
            note_id: ids[0],
            amount: 0.4,
        });
    let automation = [DawAutomationEvent::PolyParamMod {
        sample_offset: 10,
        param_id: 0 as ParamId,
        note_id: ids[0],
        amount: f32::NAN,
    }];
    let (buses, _midi) = run_block(&mut plugin, &automation, 128);
    assert!(
        (buses[1][0] - 1.4).abs() < 1e-4,
        "NaN poly ramps 0.4 -> 0.0, half-way scale 1.4, got {}",
        buses[1][0]
    );
}

#[test]
fn ramp_nonfinite_summed_macro_falls_back_to_centre() {
    // A NaN block-start macro makes base+poly non-finite; the
    // processor falls back to the 0.5 centre (unity scale) instead
    // of propagating NaN into the audio bus.
    let mut plugin = SilverWaveDawPlugin::default();
    plugin
        .params
        .apply_automation(DawAutomationEvent::ParamValue {
            sample_offset: 0,
            param_id: 0 as ParamId,
            normalized_value: f32::NAN,
        });
    assert!(plugin.params.effective_value(0 as ParamId, None).is_nan());
    plugin.schedule_orbit_impulse(impulse(0, 0));
    let (buses, _midi) = run_block(&mut plugin, &[], 128);
    assert_eq!(buses[0][0], 1.0, "centre fallback gives unity scale");
    assert!(buses[0][0].is_finite());
}

#[test]
fn ramp_multiple_events_same_sample_and_beyond_block() {
    // Two macro events at the same offset: the second ramp starts
    // from wherever the first had reached at that offset (the start
    // value, progress 0), so at sample 69 the value is the midpoint
    // of 0.5 and the second target 0.75: 0.625 -> scale 1.25.
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(69, 0));
    let automation = [
        DawAutomationEvent::ParamValue {
            sample_offset: 10,
            param_id: 0 as ParamId,
            normalized_value: 0.25,
        },
        DawAutomationEvent::ParamValue {
            sample_offset: 10,
            param_id: 0 as ParamId,
            normalized_value: 0.75,
        },
    ];
    let (buses, _midi) = run_block(&mut plugin, &automation, 128);
    assert!(
        (buses[0][0] - 1.25).abs() < 1e-4,
        "second same-sample event wins the ramp: got {}",
        buses[0][0]
    );
    assert!((plugin.params.slots[0].current_value - 0.75).abs() < 1e-6);

    // An event beyond the block does not affect this block's ramp
    // but lands on param state for the next buffer.
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(0, 0));
    let automation = [DawAutomationEvent::ParamValue {
        sample_offset: 9999,
        param_id: 0 as ParamId,
        normalized_value: 0.25,
    }];
    let (buses, _midi) = run_block(&mut plugin, &automation, 128);
    assert_eq!(
        buses[0][0], 1.0,
        "beyond-block event must not ramp this block"
    );
    assert!((plugin.params.slots[0].current_value - 0.25).abs() < 1e-6);
}
