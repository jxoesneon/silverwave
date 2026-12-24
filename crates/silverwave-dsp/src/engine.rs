//! Lock-Free SPSC Ring Buffers (`RT-03`), Pre-Allocated 256-Voice Pool (`VoicePool`),
//! 3-Tier Deterministic Voice Stealing (`LIFE-02`), Anti-Click `cut` Choke Groups (`LIFE-01`),
//! Sample-Accurate Sub-Block Onset Scheduling (`RT-04`), and Zero-Allocation `SilverWaveAudioEngine` (`RT-01`, `RT-05`).

use crate::events::{
    LOOKAHEAD_CAPACITY, MAX_ORBITS, MAX_VOICES, RingModParams, SUB_BLOCK_FRAMES, TriggerEvent,
    VoiceKind, Waveform, sanitize_f32_finite,
};
use crate::filters::{AdsrEnvelope, FilterPassMode, MultiModeFilter, VowelFormantFilter};
use crate::fx::{
    AllpassPhaser, BitCrusherAndCoarse, ChorusEffect, OctaveUpEffect, OrderedVoiceFxExecutor,
    RingModulator, TransientShaper, TremoloModulator, VoiceCompressor, equal_power_pan,
    process_shape_and_distort,
};
use crate::modulation::{
    ContinuousModulationEngine, ControlBusId, ControlSubBlockFrame, CrossfaderSceneBank,
    ModulatableParam, ModulationBusTable, ModulationRate, PatternModulationEvaluator,
    lfo_shape_value, lfo_shape_value_skewed,
};
use crate::orbit::{OrbitBus, OutputRoutingMode};
use crate::samples::{
    AssetMessage, GranularSamplerVoice, SampleBuffer, SampleVoicePlayer, SharedAsset,
    WavetableBuffer,
};
use crate::synths::{
    AdditiveOscillator, FmMatrixSynthesizer, InlineDspPipeVoice, KarplusStrongPluck,
    NoiseGenerator, PolyBlepOscillator, SupersawGenerator, WavetableOscillator, ZzfxSynthesizer,
};
use crate::telemetry::OrbitRmsReport;
use silverwave_core::{EngineCompatibilityProfile, Pattern, Rational64};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Error returned when pushing to a full lock-free SPSC ring buffer (`RT-03`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError<T> {
    Full(T),
}

struct RingInner<T> {
    slots: Vec<Mutex<Option<T>>>,
    capacity: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

/// Wait-free SPSC Producer (`rtrb::Producer<T>` contract — `Section 2.1`, `RT-03`).
pub struct SpscProducer<T> {
    inner: Arc<RingInner<T>>,
}

/// Wait-free SPSC Consumer (`rtrb::Consumer<T>` contract — `Section 2.1`, `RT-03`).
pub struct SpscConsumer<T> {
    inner: Arc<RingInner<T>>,
}

/// Creates a bounded SPSC ring buffer pair `(SpscProducer<T>, SpscConsumer<T>)` with `capacity` (`RT-03`).
pub fn spsc_ring_buffer<T>(capacity: usize) -> (SpscProducer<T>, SpscConsumer<T>) {
    let cap = capacity.max(1) + 1;
    let mut slots = Vec::with_capacity(cap);
    for _ in 0..cap {
        slots.push(Mutex::new(None));
    }
    let inner = Arc::new(RingInner {
        slots,
        capacity: cap,
        head: AtomicUsize::new(0),
        tail: AtomicUsize::new(0),
    });
    (
        SpscProducer {
            inner: Arc::clone(&inner),
        },
        SpscConsumer { inner },
    )
}

impl<T> SpscProducer<T> {
    /// Pushes `item` without blocking or allocating; returns `Err(PushError::Full(item))` when saturated (`RT-03`).
    pub fn push(&mut self, item: T) -> Result<(), PushError<T>> {
        let tail = self.inner.tail.load(Ordering::Relaxed);
        let head = self.inner.head.load(Ordering::Acquire);
        let next_tail = (tail + 1) % self.inner.capacity;
        // A full ring skips the lock attempt entirely; lock contention yields
        // the same `None` guard, so both failure causes share one exit edge.
        let guard = if next_tail != head {
            self.inner.slots[tail].try_lock().ok()
        } else {
            None
        };
        if let Some(mut guard) = guard {
            *guard = Some(item);
            self.inner.tail.store(next_tail, Ordering::Release);
            Ok(())
        } else {
            Err(PushError::Full(item))
        }
    }
}

impl<T> SpscConsumer<T> {
    /// Pops the next item without blocking or allocating (`RT-03`).
    pub fn pop(&mut self) -> Option<T> {
        let head = self.inner.head.load(Ordering::Relaxed);
        let tail = self.inner.tail.load(Ordering::Acquire);
        // An empty ring skips the lock attempt entirely; lock contention
        // yields the same `None` guard, so both exits share one edge.
        let guard = if head != tail {
            self.inner.slots[head].try_lock().ok()
        } else {
            None
        };
        if let Some(mut guard) = guard {
            let item = guard.take();
            let next_head = (head + 1) % self.inner.capacity;
            self.inner.head.store(next_head, Ordering::Release);
            item
        } else {
            None
        }
    }
}

/// Cross-thread SPSC channel bundle for `AudioEngine` (`Section 2.3`).
pub struct EngineChannels {
    pub event_rx: SpscConsumer<TriggerEvent>,
    pub asset_rx: SpscConsumer<AssetMessage>,
    pub rms_tx: SpscProducer<OrbitRmsReport>,
}

/// Configuration for `SilverWaveAudioEngine` (`Section 2.3`).
#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    pub sample_rate: u32,
    pub max_block_frames: usize,
    pub max_voices: usize,
    pub num_orbits: usize,
    pub routing_mode: OutputRoutingMode,
    pub profile: EngineCompatibilityProfile,
    pub session_seed: u64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            max_block_frames: 512,
            max_voices: MAX_VOICES,
            num_orbits: MAX_ORBITS,
            routing_mode: OutputRoutingMode::StereoMixdown,
            profile: EngineCompatibilityProfile::SuperDoughC4,
            session_seed: 0x517E_57A7_E001,
        }
    }
}

/// Core real-time audio engine trait (`Section 2.3`).
pub trait AudioEngine {
    fn new(config: EngineConfig, channels: EngineChannels) -> Self;
    fn process_block(&mut self, output: &mut [f32], num_channels: usize);
}

/// Lifecycle state of an individual voice slot in `VoicePool` (`Section 3.3` & `3.4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoiceState {
    #[default]
    Idle,
    Active,
    Release,
    CutFadeOut,
}

/// 64-frame crossfade buffer preventing clicks when an active voice is stolen (`Section 3.4`, `LIFE-02`).
#[derive(Clone, Copy, Debug)]
pub struct StealFadeBuffer {
    pub left: [f32; 64],
    pub right: [f32; 64],
    pub active_frames: u8,
    pub read_pos: u8,
}

impl Default for StealFadeBuffer {
    fn default() -> Self {
        Self {
            left: [0.0; 64],
            right: [0.0; 64],
            active_frames: 0,
            read_pos: 0,
        }
    }
}

/// Pre-allocated voice slot inside `VoicePool` (`Section 3.4`).
#[derive(Clone, Debug)]
pub struct VoiceSlot {
    pub state: VoiceState,
    pub event: TriggerEvent,
    pub onset_frame_in_block: usize,
    pub current_env_level: f32,
    pub cut_fade_remaining: u16,
    pub cut_fade_total: u16,
    pub amp_env: AdsrEnvelope,
    pub pitch_env: AdsrEnvelope,
    pub lpf_env: AdsrEnvelope,
    pub hpf_env: AdsrEnvelope,
    pub bpf_env: AdsrEnvelope,
    pub osc: PolyBlepOscillator,
    pub supersaw: SupersawGenerator,
    pub noise: NoiseGenerator,
    pub additive: AdditiveOscillator,
    pub fm: FmMatrixSynthesizer,
    pub zzfx: ZzfxSynthesizer,
    pub karplus: KarplusStrongPluck,
    pub pipe_voice: InlineDspPipeVoice,
    pub sample_player: Option<SampleVoicePlayer>,
    pub granular: Option<GranularSamplerVoice>,
    pub lpf_filter: MultiModeFilter,
    pub hpf_filter: MultiModeFilter,
    pub bpf_filter: MultiModeFilter,
    pub vowel_filter: VowelFormantFilter,
    pub crusher: BitCrusherAndCoarse,
    pub ring_mod: RingModulator,
    pub tremolo: TremoloModulator,
    pub compressor: VoiceCompressor,
    pub phaser: AllpassPhaser,
    pub ordered_fx: OrderedVoiceFxExecutor,
    /// Voice-local k-rate modulation bus (`PP-01`/`PP-02`): the `TriggerEvent`
    /// LFO lanes (`mod_gain_*`, `mod_lpf_*`, `mod_pan_*`) are evaluated into
    /// start/end ramps on this table every 64-sample sub-block and interpolated
    /// per sample. Seeded with neutral values at voice activation.
    pub mod_bus: ModulationBusTable,
    /// Voice-local bus receiving `VoiceLocal` evaluator lanes addressed at this
    /// slot index (`ControlBusId::VoiceLocal.stream_id ==` slot index).
    pub eval_bus: ModulationBusTable,
    /// Per-target LFO phases `[gain, lpf, pan, hpf, bpf]`, advanced at
    /// sub-block rate.
    pub mod_phases: [f32; 5],
    /// Built-in/loaded-table wavetable oscillator (`wt`/`warp` controls;
    /// reset at activation with the `wtphaserand` initial phase).
    pub wavetable: WavetableOscillator,
    /// Position/warp ADSR states (`wtenv`/`warpenv` amounts), advanced once
    /// per sample like the filter envelopes.
    pub wt_env_state: AdsrEnvelope,
    pub warp_env_state: AdsrEnvelope,
    /// Wavetable position/warp LFO phases (advanced per sample).
    pub wt_lfo_phase: f32,
    pub warp_lfo_phase: f32,
    /// Voice-local chorus / octave-up / transient-shaper states (reset at
    /// activation; bypassed at their neutral defaults).
    pub chorus_fx: ChorusEffect,
    pub octave_up: OctaveUpEffect,
    pub transient: TransientShaper,
    /// Phase of the sine core used by the `WavetablePosition` /
    /// `OscillatorMetaZ3` waveform morph. Advanced per sample only while
    /// one of those lanes is active; reset at voice activation.
    pub morph_phase: f32,
}

impl Default for VoiceSlot {
    fn default() -> Self {
        Self {
            state: VoiceState::Idle,
            event: TriggerEvent::default(),
            onset_frame_in_block: 0,
            current_env_level: 0.0,
            cut_fade_remaining: 0,
            cut_fade_total: 120,
            amp_env: AdsrEnvelope::default(),
            pitch_env: AdsrEnvelope::default(),
            lpf_env: AdsrEnvelope::default(),
            hpf_env: AdsrEnvelope::default(),
            bpf_env: AdsrEnvelope::default(),
            osc: PolyBlepOscillator::new(0.0),
            supersaw: SupersawGenerator::default(),
            noise: NoiseGenerator::default(),
            additive: AdditiveOscillator::default(),
            fm: FmMatrixSynthesizer::default(),
            zzfx: ZzfxSynthesizer::default(),
            karplus: KarplusStrongPluck::new(),
            pipe_voice: InlineDspPipeVoice::default(),
            sample_player: None,
            granular: None,
            lpf_filter: MultiModeFilter::new(),
            hpf_filter: MultiModeFilter::new(),
            bpf_filter: MultiModeFilter::new(),
            vowel_filter: VowelFormantFilter::new(),
            crusher: BitCrusherAndCoarse::default(),
            ring_mod: RingModulator::default(),
            tremolo: TremoloModulator::default(),
            compressor: VoiceCompressor::default(),
            phaser: AllpassPhaser::default(),
            ordered_fx: OrderedVoiceFxExecutor::new(),
            mod_bus: ModulationBusTable::new(),
            eval_bus: ModulationBusTable::new(),
            mod_phases: [0.0; 5],
            morph_phase: 0.0,
            wavetable: WavetableOscillator::default(),
            wt_env_state: AdsrEnvelope::default(),
            warp_env_state: AdsrEnvelope::default(),
            wt_lfo_phase: 0.0,
            warp_lfo_phase: 0.0,
            chorus_fx: ChorusEffect::default(),
            octave_up: OctaveUpEffect::default(),
            transient: TransientShaper::default(),
        }
    }
}

/// The unmodulated (event-authored) value of `param` for `ev`.
///
/// Every one of the 39 `ModulatableParam` lanes resolves against this base:
/// an evaluator/crossfader/local-LFO value replaces it when that source is
/// active for the parameter, and is ignored (bit-identically) otherwise.
/// `Gain` is the exception in the render loop, where every active source
/// multiplies against the neutral `1.0` returned here.
fn event_default(param: ModulatableParam, ev: &TriggerEvent) -> f32 {
    match param {
        ModulatableParam::Gain => 1.0,
        ModulatableParam::Pan => ev.pan,
        ModulatableParam::NoteSemitones => 0.0,
        ModulatableParam::SpeedRatio => 1.0,
        ModulatableParam::PitchShiftSemitones => 0.0,
        ModulatableParam::DetuneCents => 0.0,
        ModulatableParam::LpfCutoffHz => ev.lpf,
        ModulatableParam::LpfResonanceQ => ev.lpq,
        ModulatableParam::HpfCutoffHz => ev.hpf,
        ModulatableParam::HpfResonanceQ => ev.hpq,
        ModulatableParam::BpfCutoffHz => ev.bpf,
        ModulatableParam::BpfResonanceQ => ev.bpq,
        ModulatableParam::VowelFormantMorph => 0.0,
        ModulatableParam::CrushBits => ev.crush,
        ModulatableParam::CoarseDownsample => ev.coarse as f32,
        ModulatableParam::ShapeDrive => ev.shape,
        ModulatableParam::DistortDrive => ev.distort,
        ModulatableParam::RingModFreqHz => ev.ring_mod.ring_freq_hz,
        ModulatableParam::RingModDepth => ev.ring_mod.ring_wet,
        ModulatableParam::FmIndex => ev.fm_index,
        ModulatableParam::FmRatio => ev.fmh,
        ModulatableParam::WavetablePosition => 0.0,
        ModulatableParam::UnisonSpread => ev.spread,
        ModulatableParam::DelaySend => ev.delay,
        ModulatableParam::DelayTimeSec => ev.delay_time,
        ModulatableParam::DelayFeedback => ev.delay_feedback,
        ModulatableParam::ReverbRoomSend => ev.room,
        ModulatableParam::ReverbSize => ev.size,
        ModulatableParam::ReverbDamping => 0.35,
        ModulatableParam::PhaserRateHz => ev.phaser,
        ModulatableParam::PhaserDepth => ev.phaser_depth,
        ModulatableParam::LeslieSpeed => ev.lrate,
        ModulatableParam::GrainDensityHz => 0.0,
        ModulatableParam::GrainDurationSec => 0.0,
        ModulatableParam::GrainPositionNormalized => 0.0,
        ModulatableParam::OscillatorMetaZ1 => 0.0,
        ModulatableParam::OscillatorMetaZ2 => 0.0,
        ModulatableParam::OscillatorMetaZ3 => 0.0,
        ModulatableParam::OscillatorMetaZ4 => 0.0,
    }
}

/// Resolved LFO shape for a filter lane: the per-filter override
/// (`lpshape`/`hpshape`/`bpshape`) when explicitly decoded, otherwise the
/// shared `mod_shape` (historical behaviour).
#[inline]
fn filter_lane_shape(
    shape: crate::events::LfoShape,
    shape_set: bool,
    shared: crate::events::LfoShape,
) -> crate::events::LfoShape {
    if shape_set { shape } else { shared }
}

/// Filter-LFO cutoff at `phase` (superdough `createFilter`): bipolar value
/// `shape(skewed) + dc` (defaults `dc = -0.5`, `skew = 0.5` reproduce the
/// historical `shape - 0.5`); a non-zero `depth_hz` (`*depthfrequency`)
/// swings absolute Hz and takes precedence over the octave `depth`
/// (`*depth`), clamped to `[20.0, 20_000.0]` as the legacy LP lane was.
#[allow(clippy::too_many_arguments)]
fn filter_lane_hz(
    base_hz: f32,
    depth_oct: f32,
    depth_hz: f32,
    shape: crate::events::LfoShape,
    skew: f32,
    dc: f32,
    phase: f32,
) -> f32 {
    let v = lfo_shape_value_skewed(shape, phase, skew) + sanitize_f32_finite(dc);
    if sanitize_f32_finite(depth_hz) != 0.0 {
        (base_hz + sanitize_f32_finite(depth_hz) * v).clamp(20.0, 20_000.0)
    } else {
        let oct = sanitize_f32_finite(depth_oct).clamp(-6.0, 6.0);
        (base_hz * 2.0f32.powf(oct * v)).clamp(20.0, 20_000.0)
    }
}

/// Current orbit-level value of an orbit-stage parameter (the fallback a
/// crossfader scene interpolates against when only one scene locks it),
/// indexed by position in the per-block orbit-parameter list:
/// `0=DelaySend, 1=DelayTimeSec, 2=DelayFeedback, 3=ReverbRoomSend,
/// 4=ReverbSize, 5=ReverbDamping, 6=LeslieSpeed` (the wildcard arm is the
/// Leslie entry, at the end of that list).
fn orbit_default(pi: usize, orb: &OrbitBus) -> f32 {
    match pi {
        0 => orb.delay_send,
        1 => orb.delay_time,
        2 => orb.delay_feedback,
        3 => orb.room_send,
        4 => orb.room_size,
        5 => orb.reverb_damping,
        _ => orb.leslie_rate,
    }
}

/// Resolves one parameter per sample with the canonical precedence
/// event default -> shared orbit bus -> voice-local LFO bus -> crossfader
/// scene -> voice-local evaluator bus. Inactive sources are passed as
/// `None`, in which case their table entry is never consulted, so the
/// unmodulated path returns `default` untouched. (`Gain` does not use this
/// helper: every active gain source multiplies instead of replacing.)
#[allow(clippy::too_many_arguments)]
fn resolve_eff(
    param: ModulatableParam,
    default: f32,
    shared: Option<&ModulationBusTable>,
    local: Option<&ModulationBusTable>,
    crossfader: Option<f32>,
    slot: Option<&ModulationBusTable>,
    sub_off: usize,
    eval_len: usize,
    chunk_off: usize,
    chunk_len: usize,
) -> f32 {
    let mut eff = default;
    if let Some(table) = shared {
        eff = table.value_at(param, sub_off, eval_len);
    }
    if let Some(table) = local {
        eff = table.value_at(param, chunk_off, chunk_len);
    }
    if let Some(value) = crossfader {
        eff = value;
    }
    if let Some(table) = slot {
        eff = table.value_at(param, sub_off, eval_len);
    }
    eff
}

/// Picks `table` only when the corresponding lane flag is active.
#[inline]
fn pick_table(table: Option<&ModulationBusTable>, active: bool) -> Option<&ModulationBusTable> {
    if active { table } else { None }
}

/// Interpolated evaluator value of `param` at absolute `global_frame`, from
/// the frame covering that sample, addressed either to a shared orbit bus
/// (`shared_bus`) or to a voice-local slot (`slot_bus`). This is how
/// activation-time parameters read the bus value at the onset frame.
fn evaluator_value_at(
    frames: &[ControlSubBlockFrame],
    count: usize,
    global_frame: u64,
    param: ModulatableParam,
    shared_bus: Option<u16>,
    slot_bus: Option<u16>,
) -> Option<f32> {
    for fr in frames.iter().take(count) {
        let end = fr.start_sample_frame + fr.sub_block_len as u64;
        if global_frame >= fr.start_sample_frame && global_frame < end {
            let hit = match fr.bus_id {
                ControlBusId::NamedSharedBus {
                    bus_index,
                    param: p,
                } => p == param && shared_bus == Some(bus_index),
                ControlBusId::VoiceLocal {
                    stream_id,
                    param: p,
                } => p == param && slot_bus == Some(stream_id),
            };
            if hit {
                let off = (global_frame - fr.start_sample_frame) as usize;
                return Some(fr.sample_at(off));
            }
        }
    }
    None
}

/// Effective value of `param` at voice activation (the onset frame), or
/// `None` when no modulation source is active for it. Precedence mirrors
/// the per-sample path: shared bus -> local LFO (at the event's initial
/// phase) -> crossfader scene -> voice-local evaluator bus.
#[allow(clippy::too_many_arguments)]
fn activation_value(
    frames: &[ControlSubBlockFrame],
    count: usize,
    param: ModulatableParam,
    default: f32,
    orb_idx: u16,
    slot_idx: usize,
    ev: &TriggerEvent,
    crossfader: &CrossfaderSceneBank,
    global_frame: u64,
) -> Option<f32> {
    let mut result = evaluator_value_at(frames, count, global_frame, param, Some(orb_idx), None);
    let phase0 = sanitize_f32_finite(ev.mod_phase).fract();
    let local = match param {
        ModulatableParam::Gain if ev.mod_gain_rate > 0.0 && ev.mod_gain_depth != 0.0 => {
            let depth = sanitize_f32_finite(ev.mod_gain_depth).clamp(0.0, 1.0);
            Some(1.0 - depth * (1.0 - lfo_shape_value(ev.mod_shape, phase0)))
        }
        ModulatableParam::Pan if ev.mod_pan_rate > 0.0 && ev.mod_pan_depth != 0.0 => {
            let depth = sanitize_f32_finite(ev.mod_pan_depth).clamp(0.0, 1.0);
            Some((ev.pan + depth * (lfo_shape_value(ev.mod_shape, phase0) - 0.5)).clamp(0.0, 1.0))
        }
        ModulatableParam::LpfCutoffHz
            if ev.mod_lpf_rate > 0.0
                && (ev.mod_lpf_depth != 0.0 || ev.mod_lpf_depth_freq != 0.0) =>
        {
            Some(filter_lane_hz(
                ev.lpf,
                ev.mod_lpf_depth,
                ev.mod_lpf_depth_freq,
                filter_lane_shape(ev.mod_lpf_shape, ev.mod_lpf_shape_set, ev.mod_shape),
                ev.mod_lpf_skew,
                ev.mod_lpf_dc,
                phase0,
            ))
        }
        ModulatableParam::HpfCutoffHz
            if ev.mod_hpf_rate > 0.0
                && (ev.mod_hpf_depth != 0.0 || ev.mod_hpf_depth_freq != 0.0) =>
        {
            Some(filter_lane_hz(
                ev.hpf.max(20.0),
                ev.mod_hpf_depth,
                ev.mod_hpf_depth_freq,
                filter_lane_shape(ev.mod_hpf_shape, ev.mod_hpf_shape_set, ev.mod_shape),
                ev.mod_hpf_skew,
                ev.mod_hpf_dc,
                phase0,
            ))
        }
        ModulatableParam::BpfCutoffHz
            if ev.mod_bp_rate > 0.0 && (ev.mod_bp_depth != 0.0 || ev.mod_bp_depth_freq != 0.0) =>
        {
            Some(filter_lane_hz(
                ev.bpf.max(20.0),
                ev.mod_bp_depth,
                ev.mod_bp_depth_freq,
                filter_lane_shape(ev.mod_bp_shape, ev.mod_bp_shape_set, ev.mod_shape),
                ev.mod_bp_skew,
                ev.mod_bp_dc,
                phase0,
            ))
        }
        _ => None,
    };
    if let Some(value) = local {
        result = Some(value);
    }
    if crossfader.has_scene_param(param) {
        result = Some(crossfader.interpolate_param(param, default));
    }
    if let Some(value) = evaluator_value_at(
        frames,
        count,
        global_frame,
        param,
        None,
        Some(slot_idx as u16),
    ) {
        result = Some(value);
    }
    result
}

/// Writes an evaluator frame's `[start, end]` ramp directly into `table`
/// (bypassing dirty-bit bookkeeping, which the render loop does not consult).
#[inline]
fn mod_apply_frame(
    table: &mut ModulationBusTable,
    param: ModulatableParam,
    fr: ControlSubBlockFrame,
) {
    let idx = param.index();
    table.start_values[idx] = fr.start_value;
    table.end_values[idx] = fr.end_value;
}

/// Real-Time Zero-Allocation Audio Engine (`SilverWaveAudioEngine` — `03-SPEC` Section 2 & 3).
pub struct SilverWaveAudioEngine {
    pub config: EngineConfig,
    pub channels: EngineChannels,
    pub current_sample_frame: u64,
    pub voices: Vec<VoiceSlot>,
    pub steal_fade: StealFadeBuffer,
    pub orbits: Vec<OrbitBus>,
    pub lookahead: Vec<Option<TriggerEvent>>,
    pub samples: Vec<Option<SharedAsset<SampleBuffer>>>,
    pub wavetables: Vec<Option<SharedAsset<WavetableBuffer>>>,
    pub steal_count: u64,
    /// Continuous modulation evaluator (`PP-01`/`PP-02`). Lanes registered here
    /// are evaluated into `mod_frames_scratch` at control rate (one frame per
    /// lane per 64-sample sub-block) at the top of every `process_block` and
    /// applied to voice parameters during rendering. With no lanes registered
    /// the engine skips evaluation entirely.
    ///
    /// Bus addressing: `NamedSharedBus { bus_index }` targets orbit
    /// `bus_index`; `VoiceLocal { stream_id, .. }` targets voice slot
    /// `stream_id`. All 39 `ModulatableParam` lanes are routed to a voice
    /// or orbit stage (see `event_default` for each parameter's
    /// unmodulated base and the render loop / `activate_voice` for its
    /// stage): `Gain` multiplies, most others replace their event value
    /// absolutely, pitch-family lanes add semitones/cents, and sample /
    /// grain / orbit-send lanes are sampled at voice activation (onset
    /// frame) and, for orbit sends, refreshed per block.
    pub modulation: PatternModulationEvaluator,
    /// Octatrack-style Scene A/B crossfader macros (`CK-03`). A locked
    /// scene value for any parameter overrides the shared-bus and local
    /// LFO values for that parameter (voice-local evaluator lanes still
    /// win, and `Gain` scenes multiply like every other gain source).
    pub crossfader: CrossfaderSceneBank,
    /// Per-orbit modulation buses receiving `NamedSharedBus` evaluator frames.
    pub orbit_mod_buses: Vec<ModulationBusTable>,
    /// Pre-allocated evaluator output scratch (bounded at construction; the
    /// evaluator writes at most this many frames per block).
    mod_frames_scratch: Vec<ControlSubBlockFrame>,
    /// Number of valid frames in `mod_frames_scratch` for the current block.
    mod_frame_count: usize,
    /// Contiguous `(sub_block_start_frame, begin, end)` ranges into
    /// `mod_frames_scratch`, one per evaluator sub-block in the current block.
    mod_sub_ranges: Vec<(u64, usize, usize)>,
    /// Per-orbit shared-lane activity for this block, indexed by
    /// `ModulatableParam::index`.
    mod_shared_active: [[bool; ModulatableParam::COUNT]; MAX_ORBITS],
    /// Per-voice-slot voice-local-lane activity, indexed by
    /// `ModulatableParam::index`.
    mod_slot_active: Vec<[bool; ModulatableParam::COUNT]>,
}

impl SilverWaveAudioEngine {
    /// Returns the number of currently active (non-Idle) voices.
    pub fn active_voice_count(&self) -> usize {
        self.voices
            .iter()
            .filter(|v| v.state != VoiceState::Idle)
            .count()
    }

    /// Registers a continuous modulation lane on the engine evaluator
    /// (`PP-01`/`PP-02`); it takes effect from the next `process_block`.
    pub fn register_modulation_lane(
        &mut self,
        bus_id: ControlBusId,
        rate: ModulationRate,
        signal: Pattern<f64>,
    ) {
        self.modulation.register_lane(bus_id, rate, signal);
    }

    /// Mutable access to the engine modulation evaluator.
    pub fn modulation_evaluator_mut(&mut self) -> &mut PatternModulationEvaluator {
        &mut self.modulation
    }

    /// Evaluates registered modulation lanes for `[block_start, block_end)`
    /// into the pre-allocated scratch at control rate, then refreshes the
    /// per-orbit / per-slot activity flags and sub-block ranges used by the
    /// voice render loop. Cycle time derives from the sample frame at a fixed
    /// `0.5` cycles-per-second (matching `TriggerEvent::default_synth`'s
    /// `cps`), i.e. `cycle = frame / (2 * sample_rate)`. The scratch itself
    /// never allocates; only the evaluator's underlying `Pattern::query`
    /// may allocate its (bounded, per-lane-per-sub-block) hap vectors.
    fn refresh_modulation_frames(&mut self, block_start: u64, block_end: u64, frames: usize) {
        self.mod_frame_count = 0;
        self.mod_shared_active = [[false; ModulatableParam::COUNT]; MAX_ORBITS];
        for flags in self.mod_slot_active.iter_mut() {
            *flags = [false; ModulatableParam::COUNT];
        }
        self.mod_sub_ranges.clear();
        if self.modulation.is_empty() || frames == 0 {
            return;
        }
        let frames_per_cycle = (2u64 * u64::from(self.config.sample_rate.max(1))).max(1) as i64;
        let to_cycle =
            |frame: u64| Rational64::new_const(frame.min(i64::MAX as u64) as i64, frames_per_cycle);
        let n = self.modulation.evaluate_modulation_sub_blocks(
            to_cycle(block_start),
            to_cycle(block_end),
            block_start,
            frames,
            &mut self.mod_frames_scratch,
        );
        self.mod_frame_count = n;

        let mut range_begin: Option<usize> = None;
        let mut range_start = 0u64;
        for i in 0..n {
            let fr = self.mod_frames_scratch[i];
            match fr.bus_id {
                ControlBusId::VoiceLocal { stream_id, param } => {
                    if (stream_id as usize) < self.mod_slot_active.len() {
                        self.mod_slot_active[stream_id as usize][param.index()] = true;
                    }
                }
                ControlBusId::NamedSharedBus { bus_index, param } => {
                    if (bus_index as usize) < MAX_ORBITS {
                        self.mod_shared_active[bus_index as usize][param.index()] = true;
                    }
                }
            }
            match range_begin {
                None => {
                    range_begin = Some(i);
                    range_start = fr.start_sample_frame;
                }
                Some(begin) if fr.start_sample_frame != range_start => {
                    self.mod_sub_ranges.push((range_start, begin, i));
                    range_begin = Some(i);
                    range_start = fr.start_sample_frame;
                }
                _ => {}
            }
        }
        if let Some(begin) = range_begin {
            self.mod_sub_ranges.push((range_start, begin, n));
        }
    }

    /// Deterministically selects a voice slot or steals a victim in 3-tier priority order (`Section 3.4`, `LIFE-02`):
    /// Tier 1: `CutFadeOut` or `Release` with lowest current envelope amplitude.
    /// Tier 2: Oldest active voice sharing the incoming `cut_group` or `orbit`.
    /// Tier 3: Global quietest / oldest active voice.
    pub fn allocate_or_steal(&mut self, incoming: &TriggerEvent) -> usize {
        if let Some(idle_idx) = self.voices.iter().position(|v| v.state == VoiceState::Idle) {
            return idle_idx;
        }
        self.steal_count += 1;

        let mut tier1: Option<(usize, f32)> = None;
        for (i, v) in self.voices.iter().enumerate() {
            if matches!(v.state, VoiceState::CutFadeOut | VoiceState::Release) {
                match tier1 {
                    None => tier1 = Some((i, v.current_env_level)),
                    Some((_, best_lvl)) if v.current_env_level < best_lvl => {
                        tier1 = Some((i, v.current_env_level));
                    }
                    _ => {}
                }
            }
        }
        if let Some((victim, _)) = tier1 {
            self.capture_steal_crossfade(victim);
            return victim;
        }

        let mut tier2: Option<(usize, u64)> = None;
        for (i, v) in self.voices.iter().enumerate() {
            let same_cut = incoming.cut_group != 0 && v.event.cut_group == incoming.cut_group;
            let same_orbit = v.event.orbit == incoming.orbit;
            if same_cut || same_orbit {
                match tier2 {
                    None => tier2 = Some((i, v.event.trigger_sample)),
                    Some((_, best_ts)) if v.event.trigger_sample < best_ts => {
                        tier2 = Some((i, v.event.trigger_sample));
                    }
                    _ => {}
                }
            }
        }
        if let Some((victim, _)) = tier2 {
            self.capture_steal_crossfade(victim);
            return victim;
        }

        let mut victim = 0usize;
        for (i, a) in self.voices.iter().enumerate().skip(1) {
            let b = &self.voices[victim];
            if a.current_env_level < b.current_env_level
                || ((a.current_env_level - b.current_env_level).abs() <= 1.0e-6
                    && a.event.trigger_sample < b.event.trigger_sample)
            {
                victim = i;
            }
        }
        self.capture_steal_crossfade(victim);
        victim
    }

    fn capture_steal_crossfade(&mut self, victim_idx: usize) {
        let lvl = self.voices[victim_idx].current_env_level * self.voices[victim_idx].event.gain;
        let (pl, pr) = equal_power_pan(lvl, self.voices[victim_idx].event.pan);
        for f in 0..64 {
            let fade = 1.0 - (f as f32) / 64.0;
            self.steal_fade.left[f] = pl * fade;
            self.steal_fade.right[f] = pr * fade;
        }
        self.steal_fade.active_frames = 64;
        self.steal_fade.read_pos = 0;
    }

    fn activate_voice(&mut self, event: TriggerEvent, onset_offset: usize) {
        let sr = self.config.sample_rate as f32;
        let d_count = (event.duck_count as usize).min(event.duck_targets.len());
        for &target in event.duck_targets.iter().take(d_count) {
            let target_orb = target as usize;
            if target_orb < self.orbits.len() {
                self.orbits[target_orb].duck_envelope.trigger_duck_onset(
                    event.duck_depth,
                    event.duck_attack,
                    event.duck_onset,
                    sr,
                );
            }
        }

        if event.cut_group != 0 {
            let fade_frames = ((0.0025 * sr).round() as u16).clamp(32, 240);
            for v in &mut self.voices {
                if v.state != VoiceState::Idle && v.event.cut_group == event.cut_group {
                    let same_orbit_or_global = event.cut_group < 0 || v.event.orbit == event.orbit;
                    if same_orbit_or_global {
                        if v.event.trigger_sample == event.trigger_sample
                            && (v.event.stream_priority, v.event.hap_ordinal)
                                > (event.stream_priority, event.hap_ordinal)
                        {
                            return;
                        }
                        v.state = VoiceState::CutFadeOut;
                        v.cut_fade_total = fade_frames;
                        v.cut_fade_remaining = fade_frames;
                    }
                }
            }
        }

        let slot_idx = self.allocate_or_steal(&event);
        let dur_frames = ((event.duration_samples as f32) * event.clip.max(0.01)).round() as u64;
        let is_wt = event.voice_kind == VoiceKind::Wavetable;
        let sid = event.sample_handle.0 as usize;
        let orb_idx = (event.orbit as usize).min(self.orbits.len() - 1);

        // Activation-time modulation values: every parameter is resolved
        // from the evaluated buses at the onset frame (`event.trigger_sample`)
        // with the canonical precedence, before any one-shot stage (sample
        // player, granular voice, ZZFX/Karplus excitation, orbit sends) is
        // built from the event. `None` entries mean "no source active for
        // this parameter", so the event value is used untouched.
        let mut act = [None; ModulatableParam::COUNT];
        for (idx, slot) in act.iter_mut().enumerate() {
            if let Some(param) = ModulatableParam::from_index(idx) {
                *slot = activation_value(
                    &self.mod_frames_scratch,
                    self.mod_frame_count,
                    param,
                    event_default(param, &event),
                    orb_idx as u16,
                    slot_idx,
                    &event,
                    &self.crossfader,
                    event.trigger_sample,
                );
            }
        }
        let act_of = |param: ModulatableParam| act[param.index()];
        // Combined pitch offset (semitones) at onset, for the one-shot
        // stages whose generators do not read the per-sample `inst_freq`
        // (sample playback rate, ZZFX base frequency, Karplus length).
        let pitch_semi_act = act_of(ModulatableParam::NoteSemitones).unwrap_or(0.0)
            + act_of(ModulatableParam::PitchShiftSemitones).unwrap_or(0.0)
            + act_of(ModulatableParam::DetuneCents).unwrap_or(0.0) / 100.0
            + act_of(ModulatableParam::OscillatorMetaZ1).unwrap_or(0.0) / 100.0;
        let pitch_mult_act =
            2.0f32.powf(sanitize_f32_finite(pitch_semi_act).clamp(-48.0, 48.0) / 12.0);

        // Orbit sends take their activation values from the buses; the
        // per-block orbit refresh in `process_block` then keeps following
        // shared / crossfader / voice-local lanes while the voice sounds.
        self.orbits[orb_idx].delay_send = act_of(ModulatableParam::DelaySend)
            .map(|v| sanitize_f32_finite(v).clamp(0.0, 2.0))
            .unwrap_or(event.delay);
        self.orbits[orb_idx].delay_time = act_of(ModulatableParam::DelayTimeSec)
            .map(|v| sanitize_f32_finite(v).clamp(0.001, 4.0))
            .unwrap_or(event.delay_time);
        self.orbits[orb_idx].delay_feedback = act_of(ModulatableParam::DelayFeedback)
            .map(|v| sanitize_f32_finite(v).clamp(0.0, 0.98))
            .unwrap_or(event.delay_feedback);
        self.orbits[orb_idx].delay_lock = event.delay_lock;
        self.orbits[orb_idx].cps = event.cps;
        self.orbits[orb_idx].room_send = act_of(ModulatableParam::ReverbRoomSend)
            .map(|v| sanitize_f32_finite(v).clamp(0.0, 2.0))
            .unwrap_or(event.room);
        self.orbits[orb_idx].room_size = act_of(ModulatableParam::ReverbSize)
            .map(|v| sanitize_f32_finite(v).clamp(0.0, 1.0))
            .unwrap_or(event.size);
        if let Some(v) = act_of(ModulatableParam::ReverbDamping) {
            self.orbits[orb_idx].reverb_damping = sanitize_f32_finite(v).clamp(0.05, 0.95);
        }
        self.orbits[orb_idx].dry_level = event.dry;
        self.orbits[orb_idx].leslie_wet = event.leslie;
        self.orbits[orb_idx].leslie_rate = act_of(ModulatableParam::LeslieSpeed)
            .map(|v| sanitize_f32_finite(v).max(0.0))
            .unwrap_or(event.lrate);
        self.orbits[orb_idx].leslie_size = event.lsize;

        // Stored event copy: only the one-shot pitch consumers are folded
        // in here. ZZFX and Karplus-Strong read their base frequency from
        // this copy (ZZFX on its first sample, Karplus at excitation);
        // every per-sample pitch consumer resolves its lane live instead,
        // so folding the pitch multiplier into `freq_hz` would double it.
        let mut stored_event = event;
        match event.voice_kind {
            VoiceKind::Zzfx => stored_event.zzfx.freq *= pitch_mult_act,
            VoiceKind::KarplusStrong => stored_event.karplus.freq_hz *= pitch_mult_act,
            _ => {}
        }

        let sample_player = if matches!(event.voice_kind, VoiceKind::Sample | VoiceKind::Wavetable)
        {
            if let Some(Some(buf)) = self.samples.get(sid) {
                let mut player_event = stored_event;
                if let Some(v) = act_of(ModulatableParam::SpeedRatio) {
                    player_event.speed *= sanitize_f32_finite(v).clamp(-8.0, 8.0);
                }
                player_event.speed *= pitch_mult_act;
                let mut player = SampleVoicePlayer::from_trigger(
                    &player_event,
                    buf.frame_count(),
                    buf.sample_rate,
                    sr,
                    is_wt,
                );
                if let Some(v) = act_of(ModulatableParam::WavetablePosition) {
                    let pos = sanitize_f32_finite(v).clamp(0.0, 1.0);
                    player.playhead_frame =
                        player.start_frame + pos * (player.end_frame - player.start_frame);
                }
                if event.freeze {
                    // SuperDirt `freeze`: loop-hold the played region for the
                    // whole voice (sustain the last buffer region).
                    player.loop_enabled = true;
                }
                Some(player)
            } else {
                None
            }
        } else {
            None
        };

        let granular =
            if event.voice_kind == VoiceKind::Granular || event.chop > 0 || event.striate > 0 {
                let mut grains = event.chop.max(event.striate).max(8);
                if let Some(v) = act_of(ModulatableParam::GrainDensityHz) {
                    let dur_sec = (dur_frames as f32) / sr.max(1.0);
                    let want = (sanitize_f32_finite(v).max(0.0) * dur_sec).round();
                    grains = want.clamp(1.0, 1024.0) as u16;
                }
                let mut gran = GranularSamplerVoice::new(grains, dur_frames.max(64));
                if let Some(v) = act_of(ModulatableParam::GrainDurationSec) {
                    gran.total_duration_frames =
                        (sanitize_f32_finite(v).max(0.0) * sr).round().max(1.0) as u64;
                }
                if let Some(v) = act_of(ModulatableParam::GrainPositionNormalized) {
                    let pos = sanitize_f32_finite(v).clamp(0.0, 1.0);
                    let start = (pos * (gran.total_duration_frames as f32)) as u64;
                    gran.current_frame = start.min(gran.total_duration_frames.saturating_sub(1));
                }
                Some(gran)
            } else {
                None
            };

        let slot = &mut self.voices[slot_idx];
        slot.state = VoiceState::Active;
        slot.event = stored_event;
        slot.morph_phase = 0.0;
        slot.onset_frame_in_block = onset_offset;
        slot.current_env_level = 1.0;
        slot.cut_fade_remaining = 0;
        slot.amp_env = AdsrEnvelope::new(
            event.attack,
            event.decay,
            event.sustain,
            event.release,
            dur_frames.max(1),
        );
        slot.pitch_env = AdsrEnvelope::new(
            event.pattack,
            event.pdecay,
            event.psustain,
            event.prelease,
            dur_frames.max(1),
        );
        slot.lpf_env = AdsrEnvelope::new(
            event.lpa,
            event.lpd,
            event.lps,
            event.lpr,
            dur_frames.max(1),
        );
        slot.hpf_env = AdsrEnvelope::new(
            event.hpa,
            event.hpd,
            event.hps,
            event.hpr,
            dur_frames.max(1),
        );
        slot.bpf_env = AdsrEnvelope::new(
            event.bpa,
            event.bpd,
            event.bps,
            event.bpr,
            dur_frames.max(1),
        );
        slot.osc = PolyBlepOscillator::new(0.0);
        slot.supersaw = SupersawGenerator::new(self.config.session_seed ^ (slot_idx as u64));
        slot.noise = NoiseGenerator::new(self.config.session_seed.wrapping_add(slot_idx as u64));
        slot.additive = AdditiveOscillator::default();
        slot.fm = FmMatrixSynthesizer {
            note_off_frames: dur_frames.max(1),
            ..FmMatrixSynthesizer::default()
        };
        // Wavetable oscillator: deterministic `wtphaserand` initial phase
        // (splitmix64 of the voice identity; `0.0` amount = phase 0).
        let wt_phase0 = {
            let rand_amt = sanitize_f32_finite(event.wavetable_phase_rand).clamp(0.0, 1.0);
            if rand_amt <= 0.0 {
                0.0
            } else {
                let mut z = event
                    .trigger_sample
                    .wrapping_add((event.hap_ordinal as u64) << 32)
                    .wrapping_add(self.config.session_seed);
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                z ^= z >> 31;
                (((z >> 40) as f32) / ((1u64 << 24) as f32)) * rand_amt
            }
        };
        slot.wavetable = WavetableOscillator::new(wt_phase0);
        slot.wt_env_state = AdsrEnvelope::new(
            event.wt_attack,
            event.wt_decay,
            event.wt_sustain,
            event.wt_release,
            dur_frames.max(1),
        );
        slot.warp_env_state = AdsrEnvelope::new(
            event.warp_attack,
            event.warp_decay,
            event.warp_sustain,
            event.warp_release,
            dur_frames.max(1),
        );
        slot.wt_lfo_phase = 0.0;
        slot.warp_lfo_phase = 0.0;
        slot.chorus_fx = ChorusEffect::default();
        slot.octave_up = OctaveUpEffect::default();
        slot.transient = TransientShaper::default();
        slot.zzfx = ZzfxSynthesizer::default();
        slot.karplus = KarplusStrongPluck::new();
        slot.pipe_voice = InlineDspPipeVoice::new(
            event.waveform,
            event.lpf.min(12_000.0),
            event.lpq,
            1.0 + event.distort,
        );
        slot.sample_player = sample_player;
        slot.granular = granular;
        slot.lpf_filter = MultiModeFilter::new();
        slot.hpf_filter = MultiModeFilter::new();
        slot.bpf_filter = MultiModeFilter::new();
        slot.vowel_filter = VowelFormantFilter::new();
        slot.crusher = BitCrusherAndCoarse::default();
        slot.ring_mod = RingModulator::default();
        slot.tremolo = TremoloModulator::default();
        slot.compressor = VoiceCompressor::default();
        slot.phaser = AllpassPhaser::default();
        slot.ordered_fx = OrderedVoiceFxExecutor::new();
        slot.mod_bus
            .reset_neutral(1.0, event.pan, event.lpf, event.hpf);
        slot.eval_bus
            .reset_neutral(1.0, event.pan, event.lpf, event.hpf);
        let mod_phase0 = sanitize_f32_finite(event.mod_phase).fract();
        slot.mod_phases = [mod_phase0, mod_phase0, mod_phase0, mod_phase0, mod_phase0];
    }

    fn ingest_assets_and_events(&mut self, block_start: u64, block_end: u64) {
        while let Some(msg) = self.channels.asset_rx.pop() {
            match msg {
                AssetMessage::SampleLoaded { id, buffer } => {
                    let idx = id.0 as usize;
                    if idx < self.samples.len() {
                        self.samples[idx] = Some(buffer);
                    }
                }
                AssetMessage::WavetableLoaded { id, buffer } => {
                    let idx = id.0 as usize;
                    if idx < self.wavetables.len() {
                        self.wavetables[idx] = Some(buffer);
                    }
                }
                AssetMessage::ImpulseResponseLoaded { orbit, .. } => {
                    let orb = orbit as usize;
                    if orb < self.orbits.len() {
                        self.orbits[orb].reverb.swap_impulse_response(
                            Some(orbit as u32),
                            self.config.sample_rate as f32,
                        );
                    }
                }
                AssetMessage::EvictSample { id } => {
                    let idx = id.0 as usize;
                    if idx < self.samples.len() {
                        self.samples[idx] = None;
                    }
                }
            }
        }

        let mut lookahead = core::mem::take(&mut self.lookahead);
        for slot in lookahead.iter_mut() {
            if let Some(ev) = *slot {
                if ev.trigger_sample < block_end {
                    *slot = None;
                    let offset = ev.trigger_sample.saturating_sub(block_start) as usize;
                    self.activate_voice(ev, offset);
                }
            }
        }
        self.lookahead = lookahead;

        while let Some(ev) = self.channels.event_rx.pop() {
            if ev.trigger_sample < block_end {
                let offset = ev.trigger_sample.saturating_sub(block_start) as usize;
                self.activate_voice(ev, offset);
            } else if let Some(slot) = self.lookahead.iter_mut().find(|s| s.is_none()) {
                *slot = Some(ev);
            }
        }
    }
}

impl AudioEngine for SilverWaveAudioEngine {
    fn new(config: EngineConfig, channels: EngineChannels) -> Self {
        let max_v = config.max_voices.max(1);
        let max_o = config.num_orbits.max(1);
        let max_f = config.max_block_frames.max(64);

        let mut voices = Vec::with_capacity(max_v);
        for _ in 0..max_v {
            voices.push(VoiceSlot::default());
        }
        let mut orbits = Vec::with_capacity(max_o);
        for i in 0..max_o {
            orbits.push(OrbitBus::new(i as u8, max_f, config.session_seed));
        }
        let mut lookahead = Vec::with_capacity(LOOKAHEAD_CAPACITY);
        for _ in 0..LOOKAHEAD_CAPACITY {
            lookahead.push(None);
        }
        let mut samples = Vec::with_capacity(1024);
        let mut wavetables = Vec::with_capacity(256);
        for _ in 0..1024 {
            samples.push(None);
        }
        for _ in 0..256 {
            wavetables.push(None);
        }

        let mut orbit_mod_buses = Vec::with_capacity(max_o);
        for _ in 0..max_o {
            let mut table = ModulationBusTable::new();
            table.reset_neutral(1.0, 0.5, 20_000.0, 0.0);
            orbit_mod_buses.push(table);
        }

        Self {
            config,
            channels,
            current_sample_frame: 0,
            voices,
            steal_fade: StealFadeBuffer::default(),
            orbits,
            lookahead,
            samples,
            wavetables,
            steal_count: 0,
            modulation: PatternModulationEvaluator::new(),
            crossfader: CrossfaderSceneBank::new(),
            orbit_mod_buses,
            mod_frames_scratch: vec![ControlSubBlockFrame::default(); 4096],
            mod_frame_count: 0,
            mod_sub_ranges: Vec::with_capacity(max_f / SUB_BLOCK_FRAMES + 2),
            mod_shared_active: [[false; ModulatableParam::COUNT]; MAX_ORBITS],
            mod_slot_active: vec![[false; ModulatableParam::COUNT]; max_v],
        }
    }

    fn process_block(&mut self, output: &mut [f32], num_channels: usize) {
        let ch = num_channels.max(1);
        let frames = (output.len() / ch).min(self.config.max_block_frames);
        output.fill(0.0);
        if frames == 0 {
            return;
        }

        let block_start = self.current_sample_frame;
        let block_end = block_start + (frames as u64);
        // Evaluate modulation frames BEFORE ingesting events so that
        // activation-time parameters can read the evaluated bus value at
        // the onset frame inside `activate_voice`.
        self.refresh_modulation_frames(block_start, block_end, frames);
        self.ingest_assets_and_events(block_start, block_end);

        for orb in &mut self.orbits {
            orb.synth_bus.clear(frames);
            orb.dry_bus.clear(frames);
            orb.global_effect_bus.clear(frames);
        }

        let sr = self.config.sample_rate as f32;
        let num_orbits = self.orbits.len();

        for (slot_idx, voice) in self.voices.iter_mut().enumerate() {
            if voice.state == VoiceState::Idle {
                continue;
            }
            let onset = voice.onset_frame_in_block.min(frames);
            voice.onset_frame_in_block = 0;
            let ev = voice.event;
            let orb_idx = (ev.orbit as usize).min(num_orbits - 1);
            let multi_orbit_comp = 1.0 / (ev.orbit_send_count.max(1) as f32).sqrt();

            // --- Continuous modulation sources for this voice (`PP-01`/`PP-02`).
            // Local lanes come from the event's `mod_*` LFO fields; evaluator
            // lanes come from `refresh_modulation_frames` activity flags.
            let local_gain_on = ev.mod_gain_rate > 0.0 && ev.mod_gain_depth != 0.0;
            let local_lpf_on =
                ev.mod_lpf_rate > 0.0 && (ev.mod_lpf_depth != 0.0 || ev.mod_lpf_depth_freq != 0.0);
            let local_pan_on = ev.mod_pan_rate > 0.0 && ev.mod_pan_depth != 0.0;
            let local_hpf_on =
                ev.mod_hpf_rate > 0.0 && (ev.mod_hpf_depth != 0.0 || ev.mod_hpf_depth_freq != 0.0);
            let local_bp_on =
                ev.mod_bp_rate > 0.0 && (ev.mod_bp_depth != 0.0 || ev.mod_bp_depth_freq != 0.0);
            let bus_gain_eff = sanitize_f32_finite(ev.bus_gain).max(0.0);
            let slot_flags = self.mod_slot_active[slot_idx];
            let shared_flags = self.mod_shared_active[orb_idx.min(MAX_ORBITS - 1)];
            // Crossfader scene values for every parameter (interpolated
            // once per voice per block; `None` unless a scene locks it).
            let mut xf_values = [None; ModulatableParam::COUNT];
            for (idx, slot) in xf_values.iter_mut().enumerate() {
                let param = ModulatableParam::from_index(idx).unwrap_or(ModulatableParam::Gain);
                let value = self
                    .crossfader
                    .interpolate_param(param, event_default(param, &ev));
                if self.crossfader.has_scene_param(param) {
                    *slot = Some(value);
                }
            }
            let mut chunk_start = onset;
            let mut chunk_len = 1usize;
            let mut eval_len = SUB_BLOCK_FRAMES;

            for f in onset..frames {
                // At each 64-sample sub-block boundary (and at a mid-block
                // onset), evaluate this sub-block's modulation ramps:
                // local LFO endpoints into `voice.mod_bus`, and evaluator
                // frames for this sub-block into the orbit / voice-local
                // evaluator buses. Per-sample interpolation then happens via
                // `ModulationBusTable::value_at` below.
                if f == onset || f % SUB_BLOCK_FRAMES == 0 {
                    chunk_start = f;
                    let next_boundary = (f / SUB_BLOCK_FRAMES + 1) * SUB_BLOCK_FRAMES;
                    chunk_len = next_boundary.min(frames) - f;
                    eval_len = SUB_BLOCK_FRAMES
                        .min(frames - (f / SUB_BLOCK_FRAMES) * SUB_BLOCK_FRAMES)
                        .max(1);
                    if local_gain_on {
                        let depth = sanitize_f32_finite(ev.mod_gain_depth).clamp(0.0, 1.0);
                        let p0 = voice.mod_phases[0];
                        let p1 = p0 + sanitize_f32_finite(ev.mod_gain_rate) * chunk_len as f32 / sr;
                        let idx = ModulatableParam::Gain.index();
                        voice.mod_bus.start_values[idx] =
                            1.0 - depth * (1.0 - lfo_shape_value(ev.mod_shape, p0));
                        voice.mod_bus.end_values[idx] =
                            1.0 - depth * (1.0 - lfo_shape_value(ev.mod_shape, p1));
                        voice.mod_phases[0] = p1.fract();
                    }
                    if local_lpf_on {
                        let p0 = voice.mod_phases[1];
                        let p1 = p0 + sanitize_f32_finite(ev.mod_lpf_rate) * chunk_len as f32 / sr;
                        let idx = ModulatableParam::LpfCutoffHz.index();
                        let shape =
                            filter_lane_shape(ev.mod_lpf_shape, ev.mod_lpf_shape_set, ev.mod_shape);
                        let to_hz = |phase: f32| {
                            filter_lane_hz(
                                ev.lpf,
                                ev.mod_lpf_depth,
                                ev.mod_lpf_depth_freq,
                                shape,
                                ev.mod_lpf_skew,
                                ev.mod_lpf_dc,
                                phase,
                            )
                        };
                        voice.mod_bus.start_values[idx] = to_hz(p0);
                        voice.mod_bus.end_values[idx] = to_hz(p1);
                        voice.mod_phases[1] = p1.fract();
                    }
                    if local_hpf_on {
                        let p0 = voice.mod_phases[3];
                        let p1 = p0 + sanitize_f32_finite(ev.mod_hpf_rate) * chunk_len as f32 / sr;
                        let idx = ModulatableParam::HpfCutoffHz.index();
                        let shape =
                            filter_lane_shape(ev.mod_hpf_shape, ev.mod_hpf_shape_set, ev.mod_shape);
                        let to_hz = |phase: f32| {
                            filter_lane_hz(
                                ev.hpf.max(20.0),
                                ev.mod_hpf_depth,
                                ev.mod_hpf_depth_freq,
                                shape,
                                ev.mod_hpf_skew,
                                ev.mod_hpf_dc,
                                phase,
                            )
                        };
                        voice.mod_bus.start_values[idx] = to_hz(p0);
                        voice.mod_bus.end_values[idx] = to_hz(p1);
                        voice.mod_phases[3] = p1.fract();
                    }
                    if local_bp_on {
                        let p0 = voice.mod_phases[4];
                        let p1 = p0 + sanitize_f32_finite(ev.mod_bp_rate) * chunk_len as f32 / sr;
                        let idx = ModulatableParam::BpfCutoffHz.index();
                        let shape =
                            filter_lane_shape(ev.mod_bp_shape, ev.mod_bp_shape_set, ev.mod_shape);
                        let to_hz = |phase: f32| {
                            filter_lane_hz(
                                ev.bpf.max(20.0),
                                ev.mod_bp_depth,
                                ev.mod_bp_depth_freq,
                                shape,
                                ev.mod_bp_skew,
                                ev.mod_bp_dc,
                                phase,
                            )
                        };
                        voice.mod_bus.start_values[idx] = to_hz(p0);
                        voice.mod_bus.end_values[idx] = to_hz(p1);
                        voice.mod_phases[4] = p1.fract();
                    }
                    if local_pan_on {
                        let depth = sanitize_f32_finite(ev.mod_pan_depth).clamp(0.0, 1.0);
                        let p0 = voice.mod_phases[2];
                        let p1 = p0 + sanitize_f32_finite(ev.mod_pan_rate) * chunk_len as f32 / sr;
                        let idx = ModulatableParam::Pan.index();
                        voice.mod_bus.start_values[idx] = (ev.pan
                            + depth * (lfo_shape_value(ev.mod_shape, p0) - 0.5))
                            .clamp(0.0, 1.0);
                        voice.mod_bus.end_values[idx] = (ev.pan
                            + depth * (lfo_shape_value(ev.mod_shape, p1) - 0.5))
                            .clamp(0.0, 1.0);
                        voice.mod_phases[2] = p1.fract();
                    }
                    // Evaluator frames for this sub-block (contiguous range).
                    let sub_frame_start =
                        block_start + ((f / SUB_BLOCK_FRAMES) as u64) * (SUB_BLOCK_FRAMES as u64);
                    let mut range: Option<(usize, usize)> = None;
                    for &(rs, begin, end) in self.mod_sub_ranges.iter() {
                        if rs == sub_frame_start {
                            range = Some((begin, end));
                            break;
                        }
                    }
                    if let Some((begin, end)) = range {
                        for i in begin..end {
                            let fr = self.mod_frames_scratch[i];
                            match fr.bus_id {
                                ControlBusId::NamedSharedBus { bus_index, param }
                                    if bus_index as usize == orb_idx
                                        && (bus_index as usize) < self.orbit_mod_buses.len() =>
                                {
                                    let table = &mut self.orbit_mod_buses[bus_index as usize];
                                    mod_apply_frame(table, param, fr);
                                }
                                ControlBusId::VoiceLocal { stream_id, param }
                                    if stream_id as usize == slot_idx =>
                                {
                                    mod_apply_frame(&mut voice.eval_bus, param, fr);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let (amp_val, env_done) = voice.amp_env.next_value(sr);
                voice.current_env_level = amp_val;
                if env_done {
                    voice.state = VoiceState::Idle;
                    break;
                }

                let mut cut_scale = 1.0f32;
                if voice.state == VoiceState::CutFadeOut {
                    if voice.cut_fade_remaining == 0 {
                        voice.state = VoiceState::Idle;
                        break;
                    }
                    cut_scale =
                        (voice.cut_fade_remaining as f32) / (voice.cut_fade_total.max(1) as f32);
                    voice.cut_fade_remaining -= 1;
                }

                let (penv_val, _) = voice.pitch_env.next_value(sr);
                let t_sec = (voice.amp_env.current_frame as f32) / sr;
                let vib_semi = if ev.vib > 0.0 && ev.vibmod != 0.0 {
                    ev.vibmod * (core::f32::consts::TAU * ev.vib * t_sec).sin()
                } else {
                    0.0
                };

                // Effective modulated parameters for this sample, resolved
                // once before generation so pitch/FM/unison stages below
                // and the serial FX stages after it all see the same
                // values. Precedence (most specific last): event default
                // -> shared orbit bus -> voice-local LFO bus -> crossfader
                // scene -> voice-local evaluator bus. `Gain` is the
                // exception: every active source multiplies. Inactive
                // sources are never consulted, so an unmodulated voice is
                // bit-identical to the legacy path.
                let chunk_off = f - chunk_start;
                let sub_off = f % SUB_BLOCK_FRAMES;
                let mut gain_mult = 1.0f32;
                if local_gain_on {
                    gain_mult *=
                        voice
                            .mod_bus
                            .value_at(ModulatableParam::Gain, chunk_off, chunk_len);
                }
                if shared_flags[ModulatableParam::Gain.index()]
                    && orb_idx < self.orbit_mod_buses.len()
                {
                    gain_mult *= self.orbit_mod_buses[orb_idx].value_at(
                        ModulatableParam::Gain,
                        sub_off,
                        eval_len,
                    );
                }
                if slot_flags[ModulatableParam::Gain.index()] {
                    gain_mult *= voice
                        .eval_bus
                        .value_at(ModulatableParam::Gain, sub_off, eval_len);
                }
                if let Some(xg) = xf_values[ModulatableParam::Gain.index()] {
                    gain_mult *= xg;
                }
                gain_mult = sanitize_f32_finite(gain_mult).max(0.0);

                let shared_tbl = self.orbit_mod_buses.get(orb_idx);
                let resolve = |param: ModulatableParam, default: f32, local_on: bool| -> f32 {
                    resolve_eff(
                        param,
                        default,
                        pick_table(shared_tbl, shared_flags[param.index()]),
                        if local_on { Some(&voice.mod_bus) } else { None },
                        xf_values[param.index()],
                        pick_table(Some(&voice.eval_bus), slot_flags[param.index()]),
                        sub_off,
                        eval_len,
                        chunk_off,
                        chunk_len,
                    )
                };
                let is_active = |param: ModulatableParam, local_on: bool| -> bool {
                    shared_flags[param.index()]
                        || local_on
                        || xf_values[param.index()].is_some()
                        || slot_flags[param.index()]
                };

                let pan_on = is_active(ModulatableParam::Pan, local_pan_on);
                let pan_raw = resolve(ModulatableParam::Pan, ev.pan, local_pan_on);
                let pan_eff = if pan_on {
                    sanitize_f32_finite(pan_raw).clamp(0.0, 1.0)
                } else {
                    pan_raw
                };

                let note_on = is_active(ModulatableParam::NoteSemitones, false);
                let note_raw = resolve(ModulatableParam::NoteSemitones, 0.0, false);
                let note_semi = if note_on {
                    sanitize_f32_finite(note_raw)
                } else {
                    note_raw
                };
                let pshift_on = is_active(ModulatableParam::PitchShiftSemitones, false);
                let pshift_raw = resolve(ModulatableParam::PitchShiftSemitones, 0.0, false);
                let pshift_semi = if pshift_on {
                    sanitize_f32_finite(pshift_raw)
                } else {
                    pshift_raw
                };
                let detune_on = is_active(ModulatableParam::DetuneCents, false);
                let detune_raw = resolve(ModulatableParam::DetuneCents, 0.0, false);
                let detune_cents = if detune_on {
                    sanitize_f32_finite(detune_raw)
                } else {
                    detune_raw
                };
                let z1_on = is_active(ModulatableParam::OscillatorMetaZ1, false);
                let z1_raw = resolve(ModulatableParam::OscillatorMetaZ1, 0.0, false);
                let z1_cents = if z1_on {
                    sanitize_f32_finite(z1_raw)
                } else {
                    z1_raw
                };
                let z2_on = is_active(ModulatableParam::OscillatorMetaZ2, false);
                let z2_raw = resolve(ModulatableParam::OscillatorMetaZ2, 0.0, false);
                let z2_depth = if z2_on {
                    sanitize_f32_finite(z2_raw).clamp(-12.0, 12.0)
                } else {
                    z2_raw
                };
                let z2_rate = if ev.vib > 0.0 { ev.vib } else { 5.0 };
                let z2_semi = if z2_on {
                    z2_depth * (core::f32::consts::TAU * z2_rate * t_sec).sin()
                } else {
                    0.0
                };
                let total_semi = ev.penv * penv_val
                    + vib_semi
                    + note_semi
                    + pshift_semi
                    + detune_cents / 100.0
                    + z1_cents / 100.0
                    + z2_semi;
                let inst_freq = if total_semi == 0.0 {
                    ev.freq_hz
                } else {
                    ev.freq_hz * 2.0f32.powf(total_semi / 12.0)
                };

                let fm_on = is_active(ModulatableParam::FmIndex, false);
                let fm_raw = resolve(ModulatableParam::FmIndex, ev.fm_index, false);
                let fm_index_eff = if fm_on {
                    sanitize_f32_finite(fm_raw).max(0.0)
                } else {
                    fm_raw
                };
                let fmr_on = is_active(ModulatableParam::FmRatio, false);
                let fmr_raw = resolve(ModulatableParam::FmRatio, ev.fmh, false);
                let fm_ratio_eff = if fmr_on {
                    sanitize_f32_finite(fmr_raw).clamp(0.01, 100.0)
                } else {
                    fmr_raw
                };
                let spread_on = is_active(ModulatableParam::UnisonSpread, false);
                let spread_raw = resolve(ModulatableParam::UnisonSpread, ev.spread, false);
                let spread_eff = if spread_on {
                    sanitize_f32_finite(spread_raw).clamp(0.0, 1.0)
                } else {
                    spread_raw
                };

                let lpf_on = is_active(ModulatableParam::LpfCutoffHz, local_lpf_on);
                let lpf_raw = resolve(ModulatableParam::LpfCutoffHz, ev.lpf, local_lpf_on);
                let lpf_base = if lpf_on {
                    sanitize_f32_finite(lpf_raw).clamp(20.0, 20_000.0)
                } else {
                    lpf_raw
                };
                let lpq_on = is_active(ModulatableParam::LpfResonanceQ, false);
                let lpq_raw = resolve(ModulatableParam::LpfResonanceQ, ev.lpq, false);
                let lpq_eff = if lpq_on {
                    sanitize_f32_finite(lpq_raw).clamp(0.5, 20.0)
                } else {
                    lpq_raw
                };
                let lpf_mod_active = lpf_on || lpq_on;
                let hpf_on = is_active(ModulatableParam::HpfCutoffHz, local_hpf_on);
                let hpf_raw = resolve(ModulatableParam::HpfCutoffHz, ev.hpf, local_hpf_on);
                let hpf_base = if hpf_on {
                    sanitize_f32_finite(hpf_raw).clamp(0.0, 20_000.0)
                } else {
                    hpf_raw
                };
                let hpq_on = is_active(ModulatableParam::HpfResonanceQ, false);
                let hpq_raw = resolve(ModulatableParam::HpfResonanceQ, ev.hpq, false);
                let hpq_eff = if hpq_on {
                    sanitize_f32_finite(hpq_raw).clamp(0.5, 20.0)
                } else {
                    hpq_raw
                };
                let hpf_mod_active = hpf_on || hpq_on;
                let bpf_on = is_active(ModulatableParam::BpfCutoffHz, local_bp_on);
                let bpf_raw = resolve(ModulatableParam::BpfCutoffHz, ev.bpf, local_bp_on);
                let bpf_base = if bpf_on {
                    sanitize_f32_finite(bpf_raw).clamp(0.0, 20_000.0)
                } else {
                    bpf_raw
                };
                let bpq_on = is_active(ModulatableParam::BpfResonanceQ, false);
                let bpq_raw = resolve(ModulatableParam::BpfResonanceQ, ev.bpq, false);
                let bpq_eff = if bpq_on {
                    sanitize_f32_finite(bpq_raw).clamp(0.5, 20.0)
                } else {
                    bpq_raw
                };
                let bpf_mod_active = bpf_on || bpq_on;
                let vowel_on = is_active(ModulatableParam::VowelFormantMorph, false);
                let vowel_raw = resolve(ModulatableParam::VowelFormantMorph, 0.0, false);
                let vowel_eff = if vowel_on {
                    sanitize_f32_finite(vowel_raw).clamp(0.0, 4.0)
                } else {
                    vowel_raw
                };
                let crush_on = is_active(ModulatableParam::CrushBits, false);
                let crush_raw = resolve(ModulatableParam::CrushBits, ev.crush, false);
                let crush_eff = if crush_on {
                    sanitize_f32_finite(crush_raw).clamp(0.0, 16.0)
                } else {
                    crush_raw
                };
                let coarse_on = is_active(ModulatableParam::CoarseDownsample, false);
                let coarse_raw =
                    resolve(ModulatableParam::CoarseDownsample, ev.coarse as f32, false);
                let coarse_eff = if coarse_on {
                    sanitize_f32_finite(coarse_raw).round().clamp(1.0, 1024.0) as u32
                } else {
                    ev.coarse
                };
                let shape_on = is_active(ModulatableParam::ShapeDrive, false);
                let shape_raw = resolve(ModulatableParam::ShapeDrive, ev.shape, false);
                let shape_base = if shape_on {
                    sanitize_f32_finite(shape_raw).clamp(0.0, 0.999)
                } else {
                    shape_raw
                };
                let z4_on = is_active(ModulatableParam::OscillatorMetaZ4, false);
                let z4_raw = resolve(ModulatableParam::OscillatorMetaZ4, 0.0, false);
                let shape_eff = if z4_on {
                    sanitize_f32_finite(z4_raw).clamp(0.0, 0.999)
                } else {
                    shape_base
                };
                let distort_on = is_active(ModulatableParam::DistortDrive, false);
                let distort_raw = resolve(ModulatableParam::DistortDrive, ev.distort, false);
                let distort_eff = if distort_on {
                    sanitize_f32_finite(distort_raw).max(0.0)
                } else {
                    distort_raw
                };
                let ringf_on = is_active(ModulatableParam::RingModFreqHz, false);
                let ringf_raw = resolve(
                    ModulatableParam::RingModFreqHz,
                    ev.ring_mod.ring_freq_hz,
                    false,
                );
                let ring_freq_eff = if ringf_on {
                    sanitize_f32_finite(ringf_raw).clamp(0.0, 20_000.0)
                } else {
                    ringf_raw
                };
                let ringd_on = is_active(ModulatableParam::RingModDepth, false);
                let ringd_raw =
                    resolve(ModulatableParam::RingModDepth, ev.ring_mod.ring_wet, false);
                let ring_depth_eff = if ringd_on {
                    sanitize_f32_finite(ringd_raw).clamp(0.0, 1.0)
                } else {
                    ringd_raw
                };
                let phaser_rate_on = is_active(ModulatableParam::PhaserRateHz, false);
                let phaser_rate_raw = resolve(ModulatableParam::PhaserRateHz, ev.phaser, false);
                let phaser_rate_eff = if phaser_rate_on {
                    sanitize_f32_finite(phaser_rate_raw).max(0.0)
                } else {
                    phaser_rate_raw
                };
                let phaser_depth_on = is_active(ModulatableParam::PhaserDepth, false);
                let phaser_depth_raw =
                    resolve(ModulatableParam::PhaserDepth, ev.phaser_depth, false);
                let phaser_depth_eff = if phaser_depth_on {
                    sanitize_f32_finite(phaser_depth_raw).clamp(0.0, 1.0)
                } else {
                    phaser_depth_raw
                };
                let wt_on = is_active(ModulatableParam::WavetablePosition, false);
                let wt_raw = resolve(ModulatableParam::WavetablePosition, 0.0, false);
                let wt_pos = if wt_on {
                    sanitize_f32_finite(wt_raw).clamp(0.0, 1.0)
                } else {
                    wt_raw
                };
                let z3_on = is_active(ModulatableParam::OscillatorMetaZ3, false);
                let z3_raw = resolve(ModulatableParam::OscillatorMetaZ3, 0.0, false);
                let z3_pos = if z3_on {
                    sanitize_f32_finite(z3_raw).clamp(0.0, 1.0)
                } else {
                    z3_raw
                };

                // Wavetable position/warp effective values: the modulation
                // lane (`WavetablePosition`) replaces the static `wt` base;
                // the position/warp ADSR amounts (`wtenv`/`warpenv`) and the
                // wt/warp LFOs add on top. All contributions are zero at
                // their defaults, so an unmodulated voice is untouched.
                let (wt_env_val, _) = voice.wt_env_state.next_value(sr);
                let (warp_env_val, _) = voice.warp_env_state.next_value(sr);
                let wt_lfo_contrib = if ev.wt_rate > 0.0 && ev.wt_depth != 0.0 {
                    let v = lfo_shape_value_skewed(ev.wt_shape, voice.wt_lfo_phase, ev.wt_skew)
                        + sanitize_f32_finite(ev.wt_dc);
                    voice.wt_lfo_phase =
                        (voice.wt_lfo_phase + sanitize_f32_finite(ev.wt_rate) / sr).fract();
                    sanitize_f32_finite(ev.wt_depth) * v
                } else {
                    0.0
                };
                let warp_lfo_contrib = if ev.warp_rate > 0.0 && ev.warp_depth != 0.0 {
                    let v =
                        lfo_shape_value_skewed(ev.warp_shape, voice.warp_lfo_phase, ev.warp_skew)
                            + sanitize_f32_finite(ev.warp_dc);
                    voice.warp_lfo_phase =
                        (voice.warp_lfo_phase + sanitize_f32_finite(ev.warp_rate) / sr).fract();
                    sanitize_f32_finite(ev.warp_depth) * v
                } else {
                    0.0
                };
                let wt_base = if wt_on { wt_pos } else { ev.wavetable_position };
                let wt_eff = (wt_base
                    + sanitize_f32_finite(ev.wavetable_pos_env) * wt_env_val
                    + wt_lfo_contrib)
                    .clamp(0.0, 1.0);
                let warp_eff = (ev.wavetable_warp
                    + sanitize_f32_finite(ev.wavetable_warp_env) * warp_env_val
                    + warp_lfo_contrib)
                    .clamp(0.0, 1.0);
                // NOTE: a `WavetablePosition` lane at its neutral `0.0` must
                // stay bit-identical to the plain oscillator (existing
                // modulation invariant), so the built-in wavetable voice is
                // engaged only by an actually non-default effective
                // position/warp or an active env/LFO/mode — not by the mere
                // presence of the lane or a static `0.0`.
                let wavetable_active = wt_eff != 0.0
                    || warp_eff != 0.0
                    || ev.wavetable_warp_mode != crate::events::WarpMode::None
                    || ev.wavetable_pos_env != 0.0
                    || ev.wt_depth != 0.0
                    || ev.wavetable_warp_env != 0.0
                    || ev.warp_depth != 0.0;
                let mut used_wt_osc = false;

                let (mut sig_l, mut sig_r) = match ev.voice_kind {
                    VoiceKind::Synth => {
                        if ev.partial_count > 0 {
                            let s = voice.additive.next_sample(
                                inst_freq,
                                sr,
                                ev.partial_count,
                                &ev.partials,
                                &ev.phases,
                            );
                            (s, s)
                        } else if fm_index_eff > 0.0
                            || ev.fm_ops.iter().any(|o| o.level > 0.0)
                            || ev.fm_carrier.iter().any(|&v| v != 0.0)
                        {
                            // `fmenv` amount (default 1.0) + per-operator
                            // ADSR/carrier sends are evaluated inside the
                            // FM synth (previously a hardcoded `1.0`).
                            let s = voice.fm.next_sample_ex(
                                inst_freq,
                                sr,
                                fm_index_eff,
                                fm_ratio_eff,
                                ev.fmenv,
                                &ev.fm_ops,
                                &ev.fm_matrix,
                                &ev.fm_carrier,
                            );
                            (s, s)
                        } else if wavetable_active {
                            used_wt_osc = true;
                            let s = voice.wavetable.next_sample(
                                inst_freq,
                                sr,
                                wt_eff,
                                warp_eff,
                                ev.wavetable_warp_mode,
                            );
                            (s, s)
                        } else if ev.waveform == Waveform::Supersaw || ev.unison > 1 {
                            voice.supersaw.next_stereo(
                                inst_freq,
                                ev.unison.max(2),
                                ev.detune,
                                spread_eff,
                                sr,
                            )
                        } else if matches!(
                            ev.waveform,
                            Waveform::WhiteNoise
                                | Waveform::PinkNoise
                                | Waveform::BrownNoise
                                | Waveform::Crackle
                        ) {
                            let s = voice.noise.next_sample(ev.waveform);
                            (s, s)
                        } else {
                            let s = voice.osc.next_sample(ev.waveform, inst_freq, sr);
                            (s, s)
                        }
                    }
                    VoiceKind::Noise => {
                        let s = voice.noise.next_sample(ev.waveform);
                        (s, s)
                    }
                    VoiceKind::Zzfx => {
                        let s = voice.zzfx.next_sample(&ev.zzfx, sr);
                        (s, s)
                    }
                    VoiceKind::KarplusStrong => {
                        let s = voice.karplus.next_sample(&ev.karplus, sr);
                        (s, s)
                    }
                    VoiceKind::InlinePipe => {
                        let s = voice.pipe_voice.next_sample(inst_freq, sr);
                        (s, s)
                    }
                    VoiceKind::Granular => {
                        let sid = ev.sample_handle.0 as usize;
                        let s = if let (Some(gran), Some(Some(buf))) =
                            (voice.granular.as_mut(), self.samples.get(sid))
                        {
                            gran.next_sample(buf)
                        } else {
                            0.0
                        };
                        (s, s)
                    }
                    VoiceKind::Wavetable => {
                        // A loaded wavetable buffer (single cycle) is scanned
                        // by the wavetable oscillator at the effective
                        // position/warp; otherwise fall back to the looped
                        // sample player built from `samples[]` (historical).
                        let sid = ev.sample_handle.0 as usize;
                        used_wt_osc = true;
                        let s = if let Some(Some(buf)) = self.wavetables.get(sid) {
                            voice.wavetable.next_from_buffer(
                                &buf.table,
                                inst_freq,
                                sr,
                                wt_eff,
                                warp_eff,
                                ev.wavetable_warp_mode,
                            )
                        } else if let (Some(player), Some(Some(buf))) =
                            (voice.sample_player.as_mut(), self.samples.get(sid))
                        {
                            let val = player.next_sample(buf);
                            if player.finished {
                                voice.state = VoiceState::Idle;
                            }
                            val
                        } else {
                            0.0
                        };
                        (s, s)
                    }
                    VoiceKind::Sample | VoiceKind::SoundFont => {
                        let sid = ev.sample_handle.0 as usize;
                        let s = if let (Some(player), Some(Some(buf))) =
                            (voice.sample_player.as_mut(), self.samples.get(sid))
                        {
                            let val = player.next_sample(buf);
                            if player.finished {
                                voice.state = VoiceState::Idle;
                            }
                            val
                        } else {
                            0.0
                        };
                        (s, s)
                    }
                };

                let env_gain = ev.gain * amp_val * cut_scale * multi_orbit_comp * gain_mult;
                let mut mono = 0.5 * (sig_l + sig_r) * env_gain;

                // WavetablePosition / OscillatorMetaZ3 waveform morph: blend
                // toward a sine core at the instantaneous pitch. Sample,
                // wavetable and granular voices instead take their position
                // at activation (playhead / grain frame), so they are exempt.
                if (wt_on || z3_on)
                    && !used_wt_osc
                    && !matches!(
                        ev.voice_kind,
                        VoiceKind::Sample
                            | VoiceKind::Wavetable
                            | VoiceKind::SoundFont
                            | VoiceKind::Granular
                    )
                {
                    let sine_core = (voice.morph_phase * core::f32::consts::TAU).sin() * env_gain;
                    voice.morph_phase =
                        (voice.morph_phase + (inst_freq.abs() / sr).fract()).fract();
                    if wt_on {
                        mono = mono * (1.0 - wt_pos) + sine_core * wt_pos;
                    }
                    if z3_on {
                        mono = mono * (1.0 - z3_pos) + sine_core * z3_pos;
                    }
                }

                // `fanchor` shifts the envelope exponent range: at `0.0`
                // (default) the peak is `env` octaves above base and the
                // floor is the base (historical); at `0.5` the range is
                // symmetric around the base.
                let anchor = sanitize_f32_finite(ev.fanchor).clamp(0.0, 1.0);
                let (lpf_e, _) = voice.lpf_env.next_value(sr);
                if lpf_base < 19_900.0 || ev.lpenv != 0.0 || lpf_mod_active {
                    let fc = lpf_base * 2.0f32.powf(ev.lpenv * (lpf_e - anchor));
                    mono = voice.lpf_filter.process_sample(
                        mono,
                        fc,
                        lpq_eff,
                        sr,
                        ev.ftype,
                        FilterPassMode::LowPass,
                    );
                }
                let (hpf_e, _) = voice.hpf_env.next_value(sr);
                if hpf_base > 10.0 || ev.hpenv != 0.0 || hpf_mod_active {
                    let fc = hpf_base.max(20.0) * 2.0f32.powf(ev.hpenv * (hpf_e - anchor));
                    mono = voice.hpf_filter.process_sample(
                        mono,
                        fc,
                        hpq_eff,
                        sr,
                        ev.ftype,
                        FilterPassMode::HighPass,
                    );
                }
                let (bpf_e, _) = voice.bpf_env.next_value(sr);
                if bpf_base > 10.0 || ev.bpenv != 0.0 || bpf_mod_active {
                    let fc = bpf_base.max(20.0) * 2.0f32.powf(ev.bpenv * (bpf_e - anchor));
                    mono = voice.bpf_filter.process_sample(
                        mono,
                        fc,
                        bpq_eff,
                        sr,
                        ev.ftype,
                        FilterPassMode::BandPass,
                    );
                }
                if vowel_on {
                    mono = voice.vowel_filter.process_morph(mono, vowel_eff, sr);
                } else if ev.vowel != crate::events::VowelFormant::None {
                    mono = voice.vowel_filter.process_vowel(mono, ev.vowel, sr);
                }
                if ev.ordered_fx.stage_count > 0 {
                    mono = voice.ordered_fx.process(mono, &ev.ordered_fx, sr);
                }
                mono = voice.crusher.process(mono, coarse_eff, crush_eff);
                mono = process_shape_and_distort(mono, shape_eff, distort_eff, ev.distort_type);
                if distort_eff > 0.0 {
                    // `distortvol` postgain (default 1.0 = neutral).
                    mono *= sanitize_f32_finite(ev.distort_vol);
                }
                mono = voice.ring_mod.process(
                    mono,
                    &RingModParams {
                        ring_wet: ring_depth_eff,
                        ring_freq_hz: ring_freq_eff,
                        ring_slide_hz: ev.ring_mod.ring_slide_hz,
                    },
                    sr,
                );
                mono = voice.tremolo.process_skewed(
                    mono,
                    ev.tremolo_rate,
                    ev.tremolo_depth,
                    ev.tremolo_shape,
                    ev.tremolo_phase,
                    ev.tremolo_skew,
                    sr,
                );
                mono =
                    voice
                        .chorus_fx
                        .process(mono, ev.chorus, ev.chorus_rate, ev.chorus_depth, sr);
                mono = voice.octave_up.process(mono, ev.octer);
                mono = voice
                    .transient
                    .process(mono, ev.transient_attack, ev.transient_sustain, sr);
                mono = voice.compressor.process(mono, &ev.compressor, sr);

                if ev.waveform == Waveform::Supersaw && ev.unison > 1 {
                    sig_l *= env_gain;
                    sig_r *= env_gain;
                } else {
                    let (pl, pr) = equal_power_pan(mono, pan_eff);
                    sig_l = pl;
                    sig_r = pr;
                }

                let (ph_l, ph_r) = voice.phaser.process_stereo(
                    sig_l,
                    sig_r,
                    phaser_rate_eff,
                    phaser_depth_eff,
                    ev.phaser_sweep,
                    ev.phaser_center,
                    sr,
                );
                self.orbits[orb_idx].synth_bus.left[f] += ph_l * ev.postgain * bus_gain_eff;
                self.orbits[orb_idx].synth_bus.right[f] += ph_r * ev.postgain * bus_gain_eff;
            }
        }

        if self.steal_fade.active_frames > 0 {
            for f in 0..frames {
                if self.steal_fade.read_pos < self.steal_fade.active_frames {
                    let rp = self.steal_fade.read_pos as usize;
                    self.orbits[0].synth_bus.left[f] += self.steal_fade.left[rp];
                    self.orbits[0].synth_bus.right[f] += self.steal_fade.right[rp];
                    self.steal_fade.read_pos += 1;
                } else {
                    self.steal_fade.active_frames = 0;
                    break;
                }
            }
        }

        // Orbit-stage modulation (`DelaySend`/`DelayTimeSec`/
        // `DelayFeedback`/`ReverbRoomSend`/`ReverbSize`/`ReverbDamping`/
        // `LeslieSpeed`): the orbit block processor consumes these as
        // scalars, so they are refreshed once per block from the bus
        // value at the block-start frame (shared -> crossfader ->
        // voice-local slot lane of a sounding voice on that orbit),
        // complementing the activation-time values set in `activate_voice`.
        const ORBIT_PARAMS: [ModulatableParam; 7] = [
            ModulatableParam::DelaySend,
            ModulatableParam::DelayTimeSec,
            ModulatableParam::DelayFeedback,
            ModulatableParam::ReverbRoomSend,
            ModulatableParam::ReverbSize,
            ModulatableParam::ReverbDamping,
            ModulatableParam::LeslieSpeed,
        ];
        let mut orbit_mods = [[None; 7]; MAX_ORBITS];
        for (o_idx, mods) in orbit_mods
            .iter_mut()
            .enumerate()
            .take(num_orbits.min(MAX_ORBITS))
        {
            for (pi, param) in ORBIT_PARAMS.iter().enumerate() {
                let mut result = evaluator_value_at(
                    &self.mod_frames_scratch,
                    self.mod_frame_count,
                    block_start,
                    *param,
                    Some(o_idx as u16),
                    None,
                );
                let xf_value = self
                    .crossfader
                    .interpolate_param(*param, orbit_default(pi, &self.orbits[o_idx]));
                if self.crossfader.has_scene_param(*param) {
                    result = Some(xf_value);
                }
                for (slot_idx, voice) in self.voices.iter().enumerate() {
                    let voice_orbit = (voice.event.orbit as usize).min(num_orbits - 1);
                    if voice.state != VoiceState::Idle && voice_orbit == o_idx {
                        if let Some(v) = evaluator_value_at(
                            &self.mod_frames_scratch,
                            self.mod_frame_count,
                            block_start,
                            *param,
                            None,
                            Some(slot_idx as u16),
                        ) {
                            result = Some(v);
                        }
                    }
                }
                mods[pi] = result;
            }
        }

        for (o_idx, orb) in self.orbits.iter_mut().take(MAX_ORBITS).enumerate() {
            if let Some(v) = orbit_mods[o_idx][0] {
                orb.delay_send = sanitize_f32_finite(v).clamp(0.0, 2.0);
            }
            if let Some(v) = orbit_mods[o_idx][1] {
                orb.delay_time = sanitize_f32_finite(v).clamp(0.001, 4.0);
            }
            if let Some(v) = orbit_mods[o_idx][2] {
                orb.delay_feedback = sanitize_f32_finite(v).clamp(0.0, 0.98);
            }
            if let Some(v) = orbit_mods[o_idx][3] {
                orb.room_send = sanitize_f32_finite(v).clamp(0.0, 2.0);
            }
            if let Some(v) = orbit_mods[o_idx][4] {
                orb.room_size = sanitize_f32_finite(v).clamp(0.0, 1.0);
            }
            if let Some(v) = orbit_mods[o_idx][5] {
                orb.reverb_damping = sanitize_f32_finite(v).clamp(0.05, 0.95);
            }
            if let Some(v) = orbit_mods[o_idx][6] {
                orb.leslie_rate = sanitize_f32_finite(v).max(0.0);
            }
        }

        for (o_idx, orb) in self.orbits.iter_mut().enumerate() {
            orb.process_orbit_block(frames, sr);
            let (rms, pl, pr) = orb.monitor.take_rms_and_peak();
            if rms > 0.0 || pl > 0.0 || pr > 0.0 {
                let _ = self.channels.rms_tx.push(OrbitRmsReport {
                    orbit: o_idx as u8,
                    rms,
                    peak_left: pl,
                    peak_right: pr,
                });
            }

            match self.config.routing_mode {
                OutputRoutingMode::StereoMixdown => {
                    for f in 0..frames {
                        let base = f * ch;
                        output[base] = sanitize_f32_finite(output[base] + orb.synth_bus.left[f]);
                        if ch > 1 {
                            output[base + 1] =
                                sanitize_f32_finite(output[base + 1] + orb.synth_bus.right[f]);
                        }
                    }
                }
                OutputRoutingMode::MultichannelOrbits => {
                    let ch_l = 2 * o_idx;
                    let ch_r = ch_l + 1;
                    if ch_r < ch {
                        for f in 0..frames {
                            let base = f * ch;
                            output[base + ch_l] = sanitize_f32_finite(orb.synth_bus.left[f]);
                            output[base + ch_r] = sanitize_f32_finite(orb.synth_bus.right[f]);
                        }
                    }
                }
            }
        }

        self.current_sample_frame = block_end;
    }
}
