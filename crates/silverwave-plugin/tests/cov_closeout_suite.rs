//! Coverage close-out suite for `silverwave-plugin` round-2 gap:
//! `crates/silverwave-plugin/src/processor.rs` DA line 218, the closing
//! brace of the capacity guard in
//! `schedule_orbit_impulse_with_note_id` (lines 208-219). The guard
//! body only runs when `pending_impulses.len() < capacity` (256);
//! filling the queue makes the next host-supplied scheduling call fall
//! through the guard without queueing — the crossing this suite drives
//! explicitly, alongside the `i32::MAX` note-id wrap on line 215 and
//! the behind-counter (`note_id < next_note_id`) case on line 214.

#![forbid(unsafe_code)]

use silverwave_io::{HostTransportSnapshot, PluginMidiEvent};
use silverwave_plugin::{
    NUM_PLUGIN_STEREO_ORBIT_BUSES, ScheduledOrbitImpulse, SilverWaveDawPlugin,
};

fn impulse(orbit_index: u8, midi_note: u8) -> ScheduledOrbitImpulse {
    ScheduledOrbitImpulse {
        sample_offset: 0,
        orbit_index,
        midi_note,
        velocity: 1.0,
        gain_left: 1.0,
        gain_right: 1.0,
    }
}

fn playing_snap() -> HostTransportSnapshot {
    HostTransportSnapshot {
        playing: true,
        tempo_bpm: 120.0,
        pos_beats: Some(0.0),
        pos_samples: Some(0),
        time_sig_num: 4,
        time_sig_den: 4,
    }
}

/// Covers `processor.rs:218` (capacity-full fall-through of
/// `schedule_orbit_impulse_with_note_id`) plus its `i32::MAX` wrap arm.
#[test]
fn host_supplied_impulse_capacity_full_and_max_note_id_wrap() {
    // i32::MAX host id wraps the auto counter back to 1 (line 215).
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse_with_note_id(impulse(0, 60), i32::MAX);
    plugin.schedule_orbit_impulse(impulse(0, 62));
    assert_eq!(
        plugin.pending_note_ids(),
        vec![i32::MAX, 1],
        "host id i32::MAX is honoured and the counter wraps to 1"
    );

    // A host id behind the counter leaves the counter alone (line 214
    // false side): auto ids continue where they were.
    let mut plugin = SilverWaveDawPlugin::default();
    plugin.schedule_orbit_impulse(impulse(1, 60)); // auto id 1, counter -> 2
    plugin.schedule_orbit_impulse_with_note_id(impulse(1, 64), 0);
    plugin.schedule_orbit_impulse(impulse(1, 65)); // auto id 2
    assert_eq!(plugin.pending_note_ids(), vec![1, 0, 2]);

    // Fill the 256-slot pending queue by host-supplied scheduling, then
    // one more host-supplied impulse falls through the capacity guard
    // (line 218) and is silently dropped without disturbing queued ids.
    let mut plugin = SilverWaveDawPlugin::default();
    for i in 0..256 {
        plugin.schedule_orbit_impulse_with_note_id(impulse(2, 36), 1000 + i);
    }
    assert_eq!(plugin.pending_note_ids().len(), 256);
    assert_eq!(plugin.pending_note_ids()[255], 1255);

    plugin.schedule_orbit_impulse_with_note_id(impulse(3, 99), 9999);
    plugin.schedule_orbit_impulse(impulse(3, 98));
    let ids = plugin.pending_note_ids();
    assert_eq!(ids.len(), 256, "over-capacity impulses are dropped");
    assert_eq!(ids[0], 1000);
    assert_eq!(ids[255], 1255);
    assert!(!ids.contains(&9999));

    // Draining the buffer frees the queue; later scheduling works again
    // and the counter still sits past the last honoured host id.
    let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
    let mut midi_out: Vec<PluginMidiEvent> = Vec::new();
    plugin.process_daw_buffer(&playing_snap(), &[], 128, &mut buses, &mut midi_out);
    assert_eq!(midi_out.len(), 256, "all 256 queued voices sound");
    assert!(plugin.pending_note_ids().is_empty());
    plugin.schedule_orbit_impulse(impulse(4, 70));
    assert_eq!(plugin.pending_note_ids(), vec![1256]);
}
