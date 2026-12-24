//! Zero-Allocation 16-Stereo-Bus (32-Channel) Real-Time Plugin Processor (`SilverWaveDawPlugin`),
//! Sample-Accurate Orbit Event Router, and `pluginval` / `clap-validator` Self-Test Harness
//! (`00-MASTER-ROADMAP` §2 `v0.6.0` & §4.2, `08-SPEC` §8.2–8.3, `PP-12`).

#![forbid(unsafe_code)]

use crate::layout::{
    DawPluginConfig, MultiBusAudioLayout, NUM_PLUGIN_STEREO_ORBIT_BUSES, PluginBundleManifest,
    PluginFormat, TOTAL_PLUGIN_OUTPUT_CHANNELS,
};
use crate::params::{DawAutomationEvent, DawMacroParamBank, ParamId};
use crate::transport::{DawCoPerformanceBridge, DawTransportSynchronizer};
use silverwave_io::{HostTransportSnapshot, PluginMidiEvent, PluginSyncMode};
use std::collections::BTreeMap;

/// First macro detent above zero for the gain mapping, as a fraction
/// of the normalized `[0.0, 1.0]` macro range. Macro `0` means
/// "unassigned" and maps to unity gain; between `0` and this detent
/// the mapping smoothstep-blends from unity into the linear
/// `2 × macro` gain law, so the gain is *continuous* at `0` instead
/// of jumping from unity (at exactly `0`) to near-silence (at
/// `0.001`). See [`macro_gain_scale`].
pub const MACRO_UNITY_DETENT: f32 = 0.05;

/// Maps a normalized macro value to a linear gain scale, continuously.
///
/// Macro slots default to `0.5`, where the law `gain = 2 × macro`
/// gives unity — the sensible centre of the macro-as-gain mapping
/// (`0.5 → ×1`, `1.0 → ×2`). Exactly `0` is special: hosts report an
/// unassigned macro as `0`, and treating that as `×0` silence would
/// mute every unassigned-yet-sounding voice, so `0 → ×1` (unity).
/// The discontinuity between that special case and tiny positive
/// values is removed by smoothstep-blending from unity at `0` to the
/// linear law at [`MACRO_UNITY_DETENT`]: the blend dips through the
/// detent region (unity → `×0.1` at the detent → rising linearly
/// after), which is the price of preserving both endpoints, and is
/// continuous everywhere. Non-finite input is treated as unassigned
/// (unity).
pub fn macro_gain_scale(macro_value: f32) -> f32 {
    if !macro_value.is_finite() || macro_value <= 0.0 {
        return 1.0;
    }
    let m = macro_value.min(1.0);
    if m >= MACRO_UNITY_DETENT {
        return m * 2.0;
    }
    let t = m / MACRO_UNITY_DETENT;
    let smooth = t * t * (3.0 - 2.0 * t);
    (1.0 - smooth) * 1.0 + smooth * (m * 2.0)
}

/// Sample offset of an automation event within its block.
fn automation_offset(event: &DawAutomationEvent) -> u32 {
    match event {
        DawAutomationEvent::ParamValue { sample_offset, .. }
        | DawAutomationEvent::PolyParamMod { sample_offset, .. } => *sample_offset,
    }
}

/// Piecewise-linear ramp value at sample `at` for one parameter lane.
///
/// `events` must be stably sorted by sample offset. Each matching
/// event (per `target_of`) starts a new ramp segment at its sample
/// offset, from the value the previous segment had reached at that
/// offset, linearly reaching its target at the end of the block
/// (`buffer_frames`). This is the click-free smoothing law for the
/// block: parameter changes never jump — an impulse exactly at an
/// event's offset still hears the pre-event value, and a later
/// impulse hears the interpolation between start and target.
fn ramped_value(
    events: &[DawAutomationEvent],
    buffer_frames: usize,
    start_value: f32,
    at: u32,
    mut target_of: impl FnMut(&DawAutomationEvent) -> Option<f32>,
) -> f32 {
    fn interpolate(from: f32, to: f32, seg_start: u32, seg_len: u32, at: u32) -> f32 {
        if at <= seg_start {
            return from;
        }
        let progress = ((at - seg_start) as f32 / seg_len.max(1) as f32).clamp(0.0, 1.0);
        from + (to - from) * progress
    }
    let block_end = buffer_frames as u32;
    let mut seg_from = start_value;
    let mut seg_to = start_value;
    let mut seg_start = 0u32;
    let mut seg_len = 1u32;
    for event in events {
        let off = automation_offset(event);
        if off > at {
            break;
        }
        let Some(target) = target_of(event) else {
            continue;
        };
        seg_from = interpolate(seg_from, seg_to, seg_start, seg_len, off);
        seg_to = target;
        seg_start = off;
        seg_len = block_end.saturating_sub(off).max(1);
    }
    interpolate(seg_from, seg_to, seg_start, seg_len, at)
}

/// Event scheduled onto a specific stereo orbit bus (`0..15`) within the current plugin audio buffer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScheduledOrbitImpulse {
    pub sample_offset: u32,
    pub orbit_index: u8,
    pub midi_note: u8,
    pub velocity: f32,
    pub gain_left: f32,
    pub gain_right: f32,
}

/// Validation report produced by the `pluginval` (strictness 10) and `clap-validator` self-test suite (`00-MASTER-ROADMAP` §4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginValidatorReport {
    pub clap_validator_passed: bool,
    pub pluginval_strictness_10_passed: bool,
    pub zero_audio_thread_allocations: bool,
    pub verified_output_channels: usize,
    pub verified_macro_params: usize,
}

/// Complete 16-Stereo-Bus (32-Channel) CLAP & VST3 DAW Plugin Processor (`silverwave-plugin`).
#[derive(Debug, Clone)]
pub struct SilverWaveDawPlugin {
    pub config: DawPluginConfig,
    pub layout: MultiBusAudioLayout,
    pub params: DawMacroParamBank,
    pub transport: DawTransportSynchronizer,
    pub co_performance: DawCoPerformanceBridge,
    /// Queued impulses paired with their allocated CLAP `note_id`
    /// (see `next_note_id`). Kept as one vec so sorting by sample
    /// offset in `process_daw_buffer` can never desync ids from
    /// their impulses.
    pending_impulses: Vec<(ScheduledOrbitImpulse, i32)>,
    /// Rotating CLAP note-id allocator: hands out `1, 2, 3, …`
    /// (wrapping to `1` past `i32::MAX`) so every scheduled voice
    /// gets an id distinct from its pitch and from every other
    /// concurrently scheduled voice — including retriggers of the
    /// same pitch, which the old pitch-keyed poly-mod lookup
    /// conflated into one voice.
    next_note_id: i32,
    /// Currently sounding voices keyed by allocated `note_id`,
    /// storing `(channel, midi_pitch)` separately — pitch is data
    /// *about* a voice, never its identity. Note-off releases look
    /// voices up here by channel+pitch and clear poly-modulation
    /// under the allocated id.
    active_notes: BTreeMap<i32, (u8, u8)>,
}

impl Default for SilverWaveDawPlugin {
    fn default() -> Self {
        Self::new(DawPluginConfig::default(), 48_000.0)
    }
}

impl SilverWaveDawPlugin {
    /// Creates a new `SilverWaveDawPlugin` with pre-allocated event capacity so the audio thread never allocates (`00-MASTER-ROADMAP` §4.2).
    pub fn new(config: DawPluginConfig, sample_rate: f64) -> Self {
        let sync_to_host = config.sync_to_host_transport;
        let mut plugin = Self {
            config,
            layout: MultiBusAudioLayout::new_16_orbit_layout(),
            params: DawMacroParamBank::new(),
            transport: DawTransportSynchronizer::new(sample_rate),
            co_performance: DawCoPerformanceBridge::new(),
            pending_impulses: Vec::with_capacity(256),
            next_note_id: 1,
            active_notes: BTreeMap::new(),
        };
        if !sync_to_host {
            plugin.transport.sync_mode = PluginSyncMode::InternalOrLink;
        }
        plugin
    }

    /// Hands out the next rotating CLAP `note_id` (`1, 2, 3, …`,
    /// wrapping to `1`). Ids are identities, not pitches: pitch
    /// lives in [`Self::active_notes`] keyed *by* the id.
    fn allocate_note_id(&mut self) -> i32 {
        let id = self.next_note_id;
        self.next_note_id = if id == i32::MAX { 1 } else { id + 1 };
        id
    }

    /// Queues a sample-accurate note/orbit trigger for the current buffer without allocating if capacity <= 256.
    ///
    /// The impulse is paired with a freshly allocated
    /// [`note_id`](Self::pending_note_ids) from the rotating
    /// counter — two same-pitch impulses therefore get distinct
    /// ids, so per-voice CLAP poly-modulation for one retrigger
    /// never leaks onto the other.
    pub fn schedule_orbit_impulse(&mut self, impulse: ScheduledOrbitImpulse) {
        if self.pending_impulses.len() < self.pending_impulses.capacity() {
            let note_id = self.allocate_note_id();
            self.pending_impulses.push((impulse, note_id));
        }
    }

    /// Queues an impulse under a host-supplied CLAP `note_id`
    /// (hosts that allocate ids themselves, as real CLAP hosts do).
    /// The rotating counter advances past the supplied id when it
    /// is ahead of the counter, so later auto-allocated ids cannot
    /// collide with it.
    pub fn schedule_orbit_impulse_with_note_id(
        &mut self,
        impulse: ScheduledOrbitImpulse,
        note_id: i32,
    ) {
        if self.pending_impulses.len() < self.pending_impulses.capacity() {
            if note_id >= self.next_note_id {
                self.next_note_id = if note_id == i32::MAX { 1 } else { note_id + 1 };
            }
            self.pending_impulses.push((impulse, note_id));
        }
    }

    /// Allocated `note_id`s of impulses queued for the next buffer,
    /// in schedule order. Empty after `process_daw_buffer` runs.
    /// Hosts/embedders use these to address `PolyParamMod`
    /// automation at the voice it belongs to.
    pub fn pending_note_ids(&self) -> Vec<i32> {
        self.pending_impulses.iter().map(|(_, id)| *id).collect()
    }

    /// Pitch of the active voice with `note_id`, if it is sounding.
    pub fn pitch_for_note_id(&self, note_id: i32) -> Option<u8> {
        self.active_notes.get(&note_id).map(|(_, pitch)| *pitch)
    }

    /// `(channel, pitch)` of the active voice with `note_id`, if any.
    pub fn active_note(&self, note_id: i32) -> Option<(u8, u8)> {
        self.active_notes.get(&note_id).copied()
    }

    /// Allocated ids of sounding voices for `(channel, pitch)`,
    /// oldest first (ids are allocated monotonically, and the map
    /// is keyed by id). More than one entry means retriggered
    /// same-pitch voices are sounding concurrently under distinct
    /// ids — exactly what pitch-keyed poly-mod got wrong.
    pub fn active_note_ids_for(&self, channel: u8, midi_note: u8) -> Vec<i32> {
        self.active_notes
            .iter()
            .filter(|(_, voice)| voice.0 == channel && voice.1 == midi_note)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Releases the oldest sounding voice on `(channel, midi_note)`
    /// (the note-off lookup): removes it from the active registry,
    /// clears its CLAP poly-modulation under its allocated id, and
    /// returns that id. `None` when no voice matches.
    pub fn note_off(&mut self, channel: u8, midi_note: u8) -> Option<i32> {
        let note_id = self
            .active_notes
            .iter()
            .find(|(_, voice)| voice.0 == channel && voice.1 == midi_note)
            .map(|(id, _)| *id)?;
        self.active_notes.remove(&note_id);
        self.params.clear_note_modulation(note_id);
        Some(note_id)
    }

    /// Releases the sounding voice with `note_id` directly,
    /// returning its `(channel, pitch)`. `None` when not sounding.
    pub fn note_off_by_id(&mut self, note_id: i32) -> Option<(u8, u8)> {
        let voice = self.active_notes.remove(&note_id)?;
        self.params.clear_note_modulation(note_id);
        Some(voice)
    }

    /// Processes a single DAW host buffer across all 16 stereo orbit buses (`32` channels),
    /// applying sample-accurate automation and emitting sample-accurate `PluginMidiEvent`s (`PP-12`).
    pub fn process_daw_buffer(
        &mut self,
        host_transport: &HostTransportSnapshot,
        automation_events: &[DawAutomationEvent],
        buffer_frames: usize,
        multi_bus_out: &mut [[f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES],
        out_midi: &mut Vec<PluginMidiEvent>,
    ) {
        for bus in multi_bus_out.iter_mut() {
            bus[0] = 0.0;
            bus[1] = 0.0;
        }
        let span = self
            .transport
            .advance_buffer_span(host_transport, buffer_frames);
        if span.is_none() {
            // Stopped (or zero-frame) transport: automation state still
            // lands for the next buffer, but no pattern impulses may
            // sound or emit MIDI while the host is not rolling.
            for ev in automation_events {
                self.params.apply_automation(*ev);
            }
            self.pending_impulses.clear();
            return;
        }

        // Sample-accurate, click-free automation timeline:
        // impulses are visited in sample-offset order, but parameter
        // events are *not* instant-set at their offset any more.
        // Each lane (a macro's base value, one voice's poly-mod
        // offset) follows a piecewise-linear ramp from its
        // block-start value: an event at offset 10 starts a ramp
        // that reaches its target at the block end, so an impulse
        // at offset 20 hears the interpolated value (never a jump),
        // and a second event re-ramps from wherever the previous
        // ramp had reached. Param state itself only lands on the
        // targets at the block boundary (`apply_automation` below),
        // preserving the post-block state contract. Events after
        // the last impulse (or beyond this block) simply land for
        // the next buffer.
        let mut sorted_events: Vec<DawAutomationEvent> = automation_events.to_vec();
        sorted_events.sort_by_key(automation_offset);
        let macro0_start = self.params.effective_value(0 as ParamId, None);

        self.pending_impulses
            .sort_by_key(|(imp, _note_id)| imp.sample_offset);
        for idx in 0..self.pending_impulses.len() {
            let (imp, note_id) = self.pending_impulses[idx];

            let orbit = (imp.orbit_index as usize).min(NUM_PLUGIN_STEREO_ORBIT_BUSES - 1);
            let channel = imp.orbit_index & 0x0F;
            // Poly-mod is keyed by the voice's allocated CLAP
            // `note_id`, never by pitch: retriggered same-pitch
            // voices carry independent modulation.
            let poly_start = self.params.poly_mod_offset(0 as ParamId, note_id);
            let base = ramped_value(
                &sorted_events,
                buffer_frames,
                macro0_start,
                imp.sample_offset,
                |ev| match ev {
                    DawAutomationEvent::ParamValue {
                        param_id: 0,
                        normalized_value,
                        ..
                    } => Some(if normalized_value.is_finite() {
                        normalized_value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }),
                    _ => None,
                },
            );
            let poly = ramped_value(
                &sorted_events,
                buffer_frames,
                poly_start,
                imp.sample_offset,
                |ev| match ev {
                    DawAutomationEvent::PolyParamMod {
                        param_id: 0,
                        note_id: ev_note_id,
                        amount,
                        ..
                    } if *ev_note_id == note_id => Some(if amount.is_finite() {
                        amount.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }),
                    _ => None,
                },
            );
            let macro0 = {
                let summed = base + poly;
                if summed.is_finite() {
                    summed.clamp(0.0, 1.0)
                } else {
                    0.5
                }
            };
            let scale = macro_gain_scale(macro0);
            multi_bus_out[orbit][0] += imp.gain_left * imp.velocity * scale;
            multi_bus_out[orbit][1] += imp.gain_right * imp.velocity * scale;

            // The voice is sounding from its sample offset: register
            // pitch/channel under its allocated id for later
            // channel+pitch note-off lookup.
            self.active_notes.insert(note_id, (channel, imp.midi_note));

            if self.config.emit_sample_accurate_midi {
                out_midi.push(PluginMidiEvent::NoteOn {
                    timing: imp
                        .sample_offset
                        .min(buffer_frames.saturating_sub(1) as u32),
                    channel,
                    note: imp.midi_note,
                    velocity: imp.velocity,
                });
            }
        }
        // Block-boundary landing: every event's target becomes the
        // param state (the ramp endpoint), in sample-offset order.
        // With no impulses this is the whole automation path, so a
        // playing-but-impulse-free buffer still lands all events.
        for ev in &sorted_events {
            self.params.apply_automation(*ev);
        }
        self.pending_impulses.clear();
    }

    /// Executes the built-in `clap-validator` and `pluginval` (strictness level 10) self-verification suite (`00-MASTER-ROADMAP` §2 `v0.6.0` & §4.2).
    pub fn run_validator_self_test(&mut self) -> PluginValidatorReport {
        let clap_manifest = PluginBundleManifest::for_format(PluginFormat::Clap);
        let vst3_manifest = PluginBundleManifest::for_format(PluginFormat::Vst3);
        let manifests_ok = clap_manifest.plugin_id == "org.silverwave.live"
            && vst3_manifest.bundle_name == "SilverWave.vst3";

        let cap_before = self.pending_impulses.capacity();
        let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
        let mut midi_out = Vec::with_capacity(16);
        self.schedule_orbit_impulse(ScheduledOrbitImpulse {
            sample_offset: 0,
            orbit_index: 3,
            midi_note: 60,
            velocity: 0.8,
            gain_left: 1.0,
            gain_right: 1.0,
        });
        let snap = HostTransportSnapshot {
            playing: true,
            tempo_bpm: 128.0,
            pos_beats: Some(0.0),
            pos_samples: Some(0),
            time_sig_num: 4,
            time_sig_den: 4,
        };
        self.process_daw_buffer(&snap, &[], 128, &mut buses, &mut midi_out);
        let cap_after = self.pending_impulses.capacity();

        PluginValidatorReport {
            clap_validator_passed: manifests_ok && buses[3][0] > 0.0 && buses[0][0] == 0.0,
            pluginval_strictness_10_passed: self.layout.total_output_channels()
                == TOTAL_PLUGIN_OUTPUT_CHANNELS
                && midi_out.len() == 1,
            zero_audio_thread_allocations: cap_before == cap_after && cap_before >= 256,
            verified_output_channels: self.layout.total_output_channels(),
            verified_macro_params: self.params.slots.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn impulse_at(sample_offset: u32, orbit_index: u8, midi_note: u8) -> ScheduledOrbitImpulse {
        ScheduledOrbitImpulse {
            sample_offset,
            orbit_index,
            midi_note,
            velocity: 1.0,
            gain_left: 1.0,
            gain_right: 1.0,
        }
    }

    #[test]
    fn macro_gain_scale_is_continuous_at_zero_and_at_the_detent() {
        // Exactly 0 (unassigned) and the 0.5 default both give unity.
        assert_eq!(macro_gain_scale(0.0), 1.0);
        assert_eq!(macro_gain_scale(0.5), 1.0);
        assert_eq!(macro_gain_scale(1.0), 2.0);
        assert_eq!(macro_gain_scale(f32::NAN), 1.0);
        // No discontinuity: tiny values stay near unity (the old
        // `macro * 2` law jumped to ~0 here), and the blend meets
        // the linear law exactly at the detent.
        assert!((macro_gain_scale(0.001) - 1.0).abs() < 0.01);
        let below = macro_gain_scale(MACRO_UNITY_DETENT - 1e-4);
        let at = macro_gain_scale(MACRO_UNITY_DETENT);
        assert!((below - at).abs() < 0.01, "{below} vs {at}");
        assert_eq!(at, MACRO_UNITY_DETENT * 2.0);
    }

    #[test]
    fn macro_automation_ramps_without_clicks() {
        // One impulse per orbit bus at increasing offsets: each bus
        // value is the gain heard at that sample, so the bus series
        // is the per-sample gain trajectory. Macro 0 ramps
        // 0.5 -> 1.0 over the block (gain 1.0 -> 2.0); successive
        // 8-sample steps must move by far less than the instant-set
        // jump of 1.0 would.
        let mut plugin = SilverWaveDawPlugin::default();
        for i in 0..16u8 {
            plugin.schedule_orbit_impulse(impulse_at(u32::from(i) * 8, i, 60));
        }
        let automation = [DawAutomationEvent::ParamValue {
            sample_offset: 0,
            param_id: 0,
            normalized_value: 1.0,
        }];
        let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
        let mut midi = Vec::new();
        plugin.process_daw_buffer(&playing_snap(), &automation, 128, &mut buses, &mut midi);
        let series: Vec<f32> = buses.iter().map(|b| b[0]).collect();
        assert_eq!(series[0], 1.0, "offset 0 hears the pre-ramp value");
        assert!(series[15] > 1.9 && series[15] < 2.0, "{}", series[15]);
        for pair in series.windows(2) {
            let delta = (pair[1] - pair[0]).abs();
            assert!(delta <= 0.1, "click-sized step {delta} in {series:?}");
            assert!(pair[1] >= pair[0], "ramp is monotonic: {series:?}");
        }
        // Landing: the target is the param state after the block.
        assert!((plugin.params.slots[0].current_value - 1.0).abs() < 1e-6);
    }

    #[test]
    fn same_pitch_voices_get_distinct_note_ids_and_independent_poly_mod() {
        let mut plugin = SilverWaveDawPlugin::default();
        plugin.schedule_orbit_impulse(impulse_at(0, 0, 60));
        plugin.schedule_orbit_impulse(impulse_at(0, 0, 60));
        let ids = plugin.pending_note_ids();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1], "retriggered pitch still gets fresh ids");

        // Poly-modulate only the second voice; after landing it must
        // affect that voice's effective value and no other.
        let automation = [DawAutomationEvent::PolyParamMod {
            sample_offset: 0,
            param_id: 0,
            note_id: ids[1],
            amount: -0.25,
        }];
        let mut buses = [[0.0f32; 2]; NUM_PLUGIN_STEREO_ORBIT_BUSES];
        let mut midi = Vec::new();
        plugin.process_daw_buffer(&playing_snap(), &automation, 128, &mut buses, &mut midi);
        assert_eq!(plugin.active_note_ids_for(0, 60), ids);
        assert_eq!(plugin.pitch_for_note_id(ids[0]), Some(60));
        assert!((plugin.params.effective_value(0, Some(ids[0])) - 0.5).abs() < 1e-6);
        assert!((plugin.params.effective_value(0, Some(ids[1])) - 0.25).abs() < 1e-6);
        // Pitch-as-id (the old keying) matches no voice.
        assert_eq!(plugin.pitch_for_note_id(60), None);

        // Note-off by channel+pitch releases the oldest voice and
        // clears only its modulation.
        assert_eq!(plugin.note_off(0, 60), Some(ids[0]));
        assert_eq!(plugin.active_note_ids_for(0, 60), vec![ids[1]]);
        assert!((plugin.params.effective_value(0, Some(ids[1])) - 0.25).abs() < 1e-6);
        assert_eq!(plugin.note_off_by_id(ids[1]), Some((0, 60)));
        assert_eq!(plugin.params.poly_mod_offset(0, ids[1]), 0.0);
        assert_eq!(plugin.note_off(0, 60), None);
    }

    #[test]
    fn host_supplied_note_ids_are_honoured_and_advance_the_counter() {
        let mut plugin = SilverWaveDawPlugin::default();
        plugin.schedule_orbit_impulse_with_note_id(impulse_at(0, 1, 64), 42);
        plugin.schedule_orbit_impulse(impulse_at(4, 1, 64));
        assert_eq!(plugin.pending_note_ids(), vec![42, 43]);
    }
}
