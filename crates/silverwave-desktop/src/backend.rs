//! Backend abstraction (`10-SPEC-GUI-MARTENSITE` §6).
//!
//! `DesktopBackend` is the exact task contract. The defaulted extra methods
//! (`advance_clock`, `engine`, `export_audio_bytes`, `viz_haps_*`,
//! `audio_tap`, `toggle_mute`) are jagged flexibility forced by the real
//! `silverwave-gui` signatures: the shell must rebuild viz frames with a
//! sized viewport and export audio through the same `ReplEngine` that
//! evaluates, none of which the minimal contract can express. Slot 4's
//! `DaemonBackend` inherits the defaults and overrides what it needs.

#[cfg(feature = "audio")]
use crate::audio::LiveAudio;
use silverwave_dsp::{TriggerEvent, VoiceKind, Waveform};
use silverwave_gui::{
    ByteSpan, EvalOutcome, InlineVizAnchor, MiniHapSnapshot, MiniHapSnapshotWithControls,
    ReplEngine, ReplError, SliderPatch, WidgetId,
};
use silverwave_mini::parse_note_spec;
use silverwave_viz::{AudioExportFormat, RingBufferAudioTap, VizHap};
use std::sync::{Arc, Mutex};

/// Notification drained from the backend once per shell tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BackendEvent {
    /// Audio meters (RMS, peak); `(0, 0)` is the idle/no-audio tick.
    Meter(f32, f32),
    /// Engine resources (widgets, anchors, highlights) changed.
    ResourcesChanged,
    /// The backend connection closed (daemon loss).
    Closed,
}

/// Which backend is driving the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// In-process `ReplEngine` (default).
    InProcess,
    /// External `silverwave daemon`.
    Daemon,
}

/// Desktop backend contract (task-exact signatures).
pub trait DesktopBackend: Send {
    /// Evaluates `code` (whole buffer when `span` is `None`).
    fn evaluate(&mut self, code: &str, span: Option<ByteSpan>) -> Result<EvalOutcome, ReplError>;
    /// Halts playback (Ctrl+. / hush).
    fn halt(&mut self);
    /// Sets cycles-per-second; non-positive/non-finite values are rejected
    /// by the engine without state change.
    fn set_cps(&mut self, cps: f64);
    /// Zero-re-eval inline slider drag; returns the source patch.
    fn drag_slider(&mut self, id: WidgetId, v: f64) -> Option<SliderPatch>;
    /// Drains one backend notification without blocking.
    fn poll(&mut self) -> BackendEvent;
    /// Authoritative cycle clock.
    fn cycle(&self) -> f64;
    /// Current cycles-per-second.
    fn cps(&self) -> f64;
    /// Whether playback is running.
    fn is_playing(&self) -> bool;
    /// Backend kind for the status bar.
    fn kind(&self) -> BackendKind;

    /// Advances the desktop-owned cycle clock by `dt_secs` while playing
    /// (spec §5 step 4). Default: no-op (daemon/audio-clock backends).
    fn advance_clock(&mut self, _dt_secs: f64) {}
    /// Toggles mute preserving phase (Ctrl+Alt+Enter).
    fn toggle_mute(&mut self) {}
    /// The owned engine, when evaluation is local.
    fn engine(&self) -> Option<&ReplEngine> {
        None
    }
    /// Mutable engine access, when evaluation is local.
    fn engine_mut(&mut self) -> Option<&mut ReplEngine> {
        None
    }
    /// Deterministic export bytes (`EXP-01`).
    fn export_audio_bytes(
        &self,
        _format: AudioExportFormat,
        _cycles: f64,
    ) -> Result<Vec<u8>, ReplError> {
        Err(ReplError::ExportError {
            message: "export not supported by this backend".to_string(),
        })
    }
    /// Pitch haps in `[begin, end)` for the global viz frames.
    fn viz_haps_in_arc(&self, _begin: f64, _end: f64) -> Vec<VizHap> {
        Vec::new()
    }
    /// Pitch haps feeding one inline anchor.
    fn viz_haps_for_anchor(
        &self,
        _anchor: &InlineVizAnchor,
        _begin: f64,
        _end: f64,
    ) -> Vec<VizHap> {
        Vec::new()
    }
    /// Live audio tap for scope/spectrum, when audio is running.
    fn audio_tap(&self) -> Option<Arc<Mutex<RingBufferAudioTap>>> {
        None
    }
}

/// Dedicated audio thread owning Slot 4's `LiveAudio`.
///
/// `cpal::Stream` is `!Send` on Windows-GNU, so the stream must be
/// created, used, and dropped on one thread that never sends it across
/// a channel. The thread mirrors meters/activity into atomics and hands
/// back the shared tap `Arc` at spawn, keeping `InProcessBackend: Send`.
#[cfg(feature = "audio")]
#[doc(hidden)]
pub struct AudioThread {
    tx: std::sync::mpsc::Sender<AudioCmd>,
    tap: Arc<Mutex<RingBufferAudioTap>>,
    rms_bits: Arc<std::sync::atomic::AtomicU32>,
    peak_bits: Arc<std::sync::atomic::AtomicU32>,
    active: Arc<std::sync::atomic::AtomicBool>,
    #[allow(dead_code)]
    device_rate: Arc<std::sync::atomic::AtomicU32>,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(feature = "audio")]
enum AudioCmd {
    Push(Vec<TriggerEvent>),
    PollMeters,
    Shutdown,
}

#[cfg(feature = "audio")]
impl AudioThread {
    /// Spawns the audio-owner thread at the requested sample rate;
    /// a zero rate (or no output device) parks it in the inert
    /// error branch until shutdown.
    pub fn spawn(requested_rate: u32) -> Self {
        use std::sync::atomic::Ordering;
        let (tx, rx) = std::sync::mpsc::channel::<AudioCmd>();
        let (ready_tx, ready_rx) =
            std::sync::mpsc::channel::<Option<(Arc<Mutex<RingBufferAudioTap>>, u32)>>();
        let rms_bits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let peak_bits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let active = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let device_rate = Arc::new(std::sync::atomic::AtomicU32::new(requested_rate));
        let mirror = (
            Arc::clone(&rms_bits),
            Arc::clone(&peak_bits),
            Arc::clone(&active),
            Arc::clone(&device_rate),
        );
        let join = std::thread::spawn(move || {
            let (mb_rms, mb_peak, mb_active, mb_rate) = mirror;
            match LiveAudio::new(requested_rate) {
                Ok(mut audio) => {
                    let (rms, peak) = audio.meters();
                    mb_rms.store(rms.to_bits(), Ordering::Relaxed);
                    mb_peak.store(peak.to_bits(), Ordering::Relaxed);
                    mb_active.store(audio.is_active(), Ordering::Relaxed);
                    let rate = audio.sample_rate();
                    mb_rate.store(rate, Ordering::Relaxed);
                    let _ = ready_tx.send(Some((audio.tap(), rate)));
                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            AudioCmd::Push(events) => audio.push_events(&events),
                            AudioCmd::PollMeters => {}
                            AudioCmd::Shutdown => break,
                        }
                        let (rms, peak) = audio.meters();
                        mb_rms.store(rms.to_bits(), Ordering::Relaxed);
                        mb_peak.store(peak.to_bits(), Ordering::Relaxed);
                        mb_active.store(audio.is_active(), Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    let _ = ready_tx.send(None);
                    while let Ok(cmd) = rx.recv() {
                        if matches!(cmd, AudioCmd::Shutdown) {
                            break;
                        }
                    }
                }
            }
        });
        let (tap, rate) = ready_rx.recv().ok().flatten().unwrap_or_else(|| {
            (
                Arc::new(Mutex::new(RingBufferAudioTap::default())),
                requested_rate,
            )
        });
        let _ = rate;
        Self {
            tx,
            tap,
            rms_bits,
            peak_bits,
            active,
            device_rate,
            join: Some(join),
        }
    }

    /// Queues events for the audio-owner thread.
    pub fn push(&self, events: &[TriggerEvent]) {
        let _ = self.tx.send(AudioCmd::Push(events.to_vec()));
    }

    /// The shared tap handed out at spawn.
    pub fn tap(&self) -> Arc<Mutex<RingBufferAudioTap>> {
        Arc::clone(&self.tap)
    }

    /// Latest mirrored `(rms, peak)` meters; also pokes the owner
    /// thread to refresh them.
    pub fn poll_meters(&self) -> (f32, f32) {
        let _ = self.tx.send(AudioCmd::PollMeters);
        use std::sync::atomic::Ordering;
        (
            f32::from_bits(self.rms_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.peak_bits.load(Ordering::Relaxed)),
        )
    }
}

#[cfg(feature = "audio")]
impl Drop for AudioThread {
    fn drop(&mut self) {
        let _ = self.tx.send(AudioCmd::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// In-process backend: owns a `ReplEngine` plus, behind `feature = "audio"`,
/// a lazily spawned audio thread (Slot 4 `LiveAudio`) fed with trigger
/// events compiled from `MiniHapSnapshot`s on every successful evaluation.
pub struct InProcessBackend {
    engine: ReplEngine,
    #[cfg(feature = "audio")]
    audio: Option<AudioThread>,
    #[cfg(feature = "audio")]
    idle_tap: Arc<Mutex<RingBufferAudioTap>>,
    #[allow(dead_code)] // read only under feature = "audio"
    sample_rate: u32,
    resources_dirty: bool,
    meters: (f32, f32),
}

impl InProcessBackend {
    /// Creates a backend with a fresh engine (audio spawns lazily).
    pub fn new() -> Self {
        Self::with_engine(ReplEngine::new())
    }

    /// Creates a backend around an existing engine (tests, embedding).
    pub fn with_engine(engine: ReplEngine) -> Self {
        Self {
            engine,
            #[cfg(feature = "audio")]
            audio: None,
            #[cfg(feature = "audio")]
            idle_tap: Arc::new(Mutex::new(RingBufferAudioTap::default())),
            sample_rate: 48_000,
            resources_dirty: false,
            meters: (0.0, 0.0),
        }
    }

    /// Whether live audio was constructed (feature `audio` only).
    pub fn audio_active(&self) -> bool {
        #[cfg(feature = "audio")]
        {
            self.audio
                .as_ref()
                .is_some_and(|a| a.active.load(std::sync::atomic::Ordering::Relaxed))
        }
        #[cfg(not(feature = "audio"))]
        {
            false
        }
    }

    /// Pushes trigger events straight to live audio (feature `audio`).
    #[cfg(feature = "audio")]
    pub fn push_audio_events(&mut self, events: &[TriggerEvent]) {
        if events.is_empty() {
            return;
        }
        if self.audio.is_none() {
            self.audio = Some(AudioThread::spawn(self.sample_rate));
        }
        if let Some(audio) = &self.audio {
            audio.push(events);
        }
    }
}

impl Default for InProcessBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopBackend for InProcessBackend {
    fn evaluate(&mut self, code: &str, span: Option<ByteSpan>) -> Result<EvalOutcome, ReplError> {
        let out = match span {
            Some(s) => self.engine.evaluate_block(code, s),
            None => self.engine.evaluate_buffer(code),
        }?;
        self.resources_dirty = true;
        #[cfg(feature = "audio")]
        {
            let now = self.engine.state.cycle;
            let snaps = self
                .engine
                .query_compiled_minis_with_controls(now, now + 4.0);
            if !snaps.is_empty() {
                let events = snapshots_with_controls_to_trigger_events(
                    &snaps,
                    self.engine.state.cps,
                    self.sample_rate,
                );
                self.push_audio_events(&events);
            }
        }
        Ok(out)
    }

    fn halt(&mut self) {
        self.engine.halt();
    }

    fn set_cps(&mut self, cps: f64) {
        self.engine.set_cps(cps);
    }

    fn drag_slider(&mut self, id: WidgetId, v: f64) -> Option<SliderPatch> {
        self.engine.drag_slider(id, v)
    }

    fn poll(&mut self) -> BackendEvent {
        if self.resources_dirty {
            self.resources_dirty = false;
            return BackendEvent::ResourcesChanged;
        }
        #[cfg(feature = "audio")]
        if let Some(audio) = &self.audio {
            self.meters = audio.poll_meters();
        }
        BackendEvent::Meter(self.meters.0, self.meters.1)
    }

    fn cycle(&self) -> f64 {
        self.engine.state.cycle
    }

    fn cps(&self) -> f64 {
        self.engine.state.cps
    }

    fn is_playing(&self) -> bool {
        self.engine.state.playing
    }

    fn kind(&self) -> BackendKind {
        BackendKind::InProcess
    }

    fn advance_clock(&mut self, dt_secs: f64) {
        if self.engine.state.playing && dt_secs.is_finite() && dt_secs > 0.0 {
            self.engine.state.cycle += dt_secs * self.engine.state.cps;
        }
    }

    fn toggle_mute(&mut self) {
        self.engine.toggle_mute();
    }

    fn engine(&self) -> Option<&ReplEngine> {
        Some(&self.engine)
    }

    fn engine_mut(&mut self) -> Option<&mut ReplEngine> {
        Some(&mut self.engine)
    }

    fn export_audio_bytes(
        &self,
        format: AudioExportFormat,
        cycles: f64,
    ) -> Result<Vec<u8>, ReplError> {
        self.engine.export_audio_bytes(format, cycles)
    }

    fn viz_haps_in_arc(&self, begin: f64, end: f64) -> Vec<VizHap> {
        self.engine.viz_haps_in_arc(begin, end)
    }

    fn viz_haps_for_anchor(&self, anchor: &InlineVizAnchor, begin: f64, end: f64) -> Vec<VizHap> {
        self.engine.viz_haps_for_anchor(anchor, begin, end)
    }

    fn audio_tap(&self) -> Option<Arc<Mutex<RingBufferAudioTap>>> {
        #[cfg(feature = "audio")]
        {
            Some(match &self.audio {
                Some(a) => Arc::clone(&a.tap),
                None => Arc::clone(&self.idle_tap),
            })
        }
        #[cfg(not(feature = "audio"))]
        {
            None
        }
    }
}

/// Deterministic musical mapping from a mini hap token to `(freq_hz,
/// waveform, voice_kind)`. Note names go through
/// `silverwave_mini::parse_note_spec` (the same parser the viz path uses);
/// bare numbers are MIDI notes; drum names use a fixed table; anything else
/// falls back to A3 (220 Hz). Byte-stable by construction.
pub fn token_to_voice(token: &str) -> (f32, Waveform, VoiceKind) {
    let head = token.split(':').next().unwrap_or(token);
    let bare = head.split(['@', '*', '!', '?', '/']).next().unwrap_or(head);
    for cand in [head, bare] {
        if let Ok(n) = cand.parse::<f64>()
            && n.is_finite()
        {
            let f = midi_to_freq(n as f32);
            return (f, Waveform::Sawtooth, VoiceKind::Synth);
        }
        if let Some(spec) = parse_note_spec(cand) {
            let midi = (12 * (spec.octave + 1) + spec.pitch_class) as f32;
            return (midi_to_freq(midi), Waveform::Sawtooth, VoiceKind::Synth);
        }
    }
    let name = bare.to_ascii_lowercase();
    let (freq, wave, kind) = match name.as_str() {
        "bd" | "kick" => (55.0, Waveform::Sine, VoiceKind::Sample),
        "sd" | "sn" | "rim" => (190.0, Waveform::WhiteNoise, VoiceKind::Sample),
        "hh" | "ch" | "oh" | "h" => (6000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        "cp" | "clap" => (1200.0, Waveform::WhiteNoise, VoiceKind::Sample),
        "lt" => (90.0, Waveform::Sine, VoiceKind::Sample),
        "mt" => (120.0, Waveform::Sine, VoiceKind::Sample),
        "ht" => (160.0, Waveform::Sine, VoiceKind::Sample),
        "cb" => (800.0, Waveform::Square, VoiceKind::Sample),
        "rd" => (4000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        "cr" | "crash" => (5000.0, Waveform::WhiteNoise, VoiceKind::Sample),
        "perc" => (1000.0, Waveform::Triangle, VoiceKind::Sample),
        "noise" => (1000.0, Waveform::WhiteNoise, VoiceKind::Synth),
        _ => (220.0, Waveform::Sawtooth, VoiceKind::Synth),
    };
    (freq, wave, kind)
}

/// MIDI note number to Hz (A4 = 69 = 440 Hz).
pub fn midi_to_freq(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

/// Converts hap snapshots in `[cycle, cycle + span)` into scheduled
/// `TriggerEvent`s at `sample_rate` for the given `cps`. Snapshot cycles at
/// or before zero clamp to sample 0; durations are at least one sample.
pub fn snapshots_to_trigger_events(
    snapshots: &[MiniHapSnapshot],
    cps: f64,
    sample_rate: u32,
) -> Vec<TriggerEvent> {
    let wrapped: Vec<MiniHapSnapshotWithControls> = snapshots
        .iter()
        .cloned()
        .map(|snapshot| MiniHapSnapshotWithControls {
            snapshot,
            controls: silverwave_core::ControlMap::new(),
        })
        .collect();
    snapshots_with_controls_to_trigger_events(&wrapped, cps, sample_rate)
}

/// Like [`snapshots_to_trigger_events`], but additionally decodes each
/// snapshot's chain controls (`.lpf(900)`, `.gain(0.5)`, …) onto the
/// `TriggerEvent` via the DSP control-decode layer (alias-aware:
/// `cutoff`/`resonance`/… map to their canonical parameters). Scheduling
/// fields (`trigger_sample`, `duration_samples`, engine `cps`) are stamped
/// after decoding so chain controls cannot perturb timeline placement.
pub fn snapshots_with_controls_to_trigger_events(
    snapshots: &[MiniHapSnapshotWithControls],
    cps: f64,
    sample_rate: u32,
) -> Vec<TriggerEvent> {
    let cps = if cps.is_finite() && cps > 0.0 {
        cps
    } else {
        0.5
    };
    let sr = f64::from(sample_rate.max(1));
    snapshots
        .iter()
        .map(|s| {
            let (freq, wave, kind) = token_to_voice(&s.value);
            let mut ev = TriggerEvent::default_synth(wave, freq);
            ev.voice_kind = kind;
            if !s.controls.is_empty() {
                silverwave_dsp::apply_control_map(&mut ev, &s.controls);
            }
            ev.trigger_sample = cycle_to_sample(s.start_cycle, cps, sr);
            let dur_cycles = (s.end_cycle - s.start_cycle).max(0.0);
            ev.duration_samples = (((dur_cycles / cps) * sr) as u64).max(1);
            ev.cps = cps as f32;
            ev
        })
        .collect()
}

fn cycle_to_sample(cycle: f64, cps: f64, sr: f64) -> u64 {
    if !cycle.is_finite() || cycle <= 0.0 {
        return 0;
    }
    ((cycle / cps) * sr) as u64
}
