//! Live desktop audio output (`LiveAudio`) and hap-snapshot -> trigger-event
//! conversion for the Martensite desktop GUI.
//!
//! `LiveAudio` owns a `cpal` output stream (behind the optional `audio`
//! feature, `dep:cpal`). The stream and the `SilverWaveAudioEngine` both
//! live on a dedicated audio-owner thread: cpal 0.15's `Stream` is `!Send`,
//! so it is created, played, and parked on the thread that made it, while
//! `LiveAudio` (which must stay `Send` for `DesktopBackend`) only holds the
//! thread's stop sender. The engine sits inside the audio callback closure
//! — a `Box` moved into the `FnMut + Send` callback — so the real-time
//! thread never locks a `Mutex` to reach the engine. The UI side pushes
//! [`TriggerEvent`]s through the engine's existing SPSC event ring
//! (`silverwave_dsp::spsc_ring_buffer`), reads peak/RMS meters from
//! `AtomicU32` bit-packed `f32`s updated per block, and shares a
//! [`RingBufferAudioTap`] the callback fills with a bounded, `try_lock`
//! guarded copy of each block (skipped when contended).
//!
//! With no audio device (headless CI) [`LiveAudio::new`] fails fast with a
//! non-empty `Err(String)`; callers should probe-and-skip. Without the
//! `audio` feature it always returns that same fast `Err`.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
};

use silverwave_core::{EngineCompatibilityProfile, NoteValue};
use silverwave_dsp::{SpscProducer, TriggerEvent, Waveform};
use silverwave_gui::MiniHapSnapshot;
use silverwave_viz::RingBufferAudioTap;

/// Live `cpal` output backed by a `SilverWaveAudioEngine` on the audio thread.
pub struct LiveAudio {
    sample_rate: u32,
    event_tx: Option<SpscProducer<TriggerEvent>>,
    peak_bits: Arc<AtomicU32>,
    rms_bits: Arc<AtomicU32>,
    cps_bits: Arc<AtomicU32>,
    active: Arc<AtomicBool>,
    pushed: AtomicUsize,
    tap: Arc<Mutex<RingBufferAudioTap>>,
    /// Keeps the audio-owner thread (and thus the `!Send` cpal stream)
    /// alive; dropping `LiveAudio` or calling [`Self::stop`] releases it.
    #[cfg(feature = "audio")]
    stream_owner: std::sync::mpsc::Sender<()>,
}

impl std::fmt::Debug for LiveAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveAudio")
            .field("sample_rate", &self.sample_rate)
            .field("active", &self.is_active())
            .field("pushed_count", &self.pushed_count())
            .field("cps", &self.cps())
            .finish()
    }
}

impl LiveAudio {
    /// Opens the default output device at (or as close as the device allows
    /// to) `sample_rate` and starts playback on a dedicated audio thread.
    ///
    /// The engine is configured at the *device's* actual sample rate, which
    /// is what [`Self::sample_rate`] then reports. Returns `Err` quickly —
    /// with a non-empty message — when no output device/stream is available
    /// or the `audio` feature is disabled.
    pub fn new(sample_rate: u32) -> Result<Self, String> {
        if sample_rate == 0 {
            return Err("LiveAudio: sample_rate must be positive".to_string());
        }
        #[cfg(not(feature = "audio"))]
        {
            Err("LiveAudio: audio support is not compiled in \
                 (enable the `audio` feature / dep:cpal)"
                .to_string())
        }
        #[cfg(feature = "audio")]
        {
            Self::build()
        }
    }

    /// Queues events for the engine's audio thread. Events are dropped
    /// (never replayed) when the SPSC ring is full. Each event's `cps` is
    /// stamped with the current [`Self::set_cps`] value so tempo changes
    /// apply to newly triggered voices.
    pub fn push_events(&mut self, events: &[TriggerEvent]) {
        self.pushed.fetch_add(events.len(), Ordering::Relaxed);
        let cps = self.cps() as f32;
        push_events_to(self.event_tx.as_mut(), events, cps);
    }

    /// Latest `(rms, peak)` meter pair from the most recent audio block.
    /// Order matches `BackendEvent::Meter(rms, peak)` in `backend.rs`.
    pub fn meters(&self) -> (f32, f32) {
        (
            f32::from_bits(self.rms_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.peak_bits.load(Ordering::Relaxed)),
        )
    }

    /// Shared scope/spectrum tap fed (best-effort, `try_lock`) per audio block.
    pub fn tap(&self) -> Arc<Mutex<RingBufferAudioTap>> {
        Arc::clone(&self.tap)
    }

    /// `true` while the output stream is running without a stream error.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// Sample rate of the opened stream (the device rate, not the request).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Number of events handed to [`Self::push_events`] so far (diagnostics).
    pub fn pushed_count(&self) -> usize {
        self.pushed.load(Ordering::Relaxed)
    }

    /// Current cycles-per-second stamped onto pushed events (default `0.5`).
    pub fn cps(&self) -> f64 {
        f64::from(f32::from_bits(self.cps_bits.load(Ordering::Relaxed)))
    }

    /// Sets the cycles-per-second stamped onto subsequently pushed events.
    /// Non-finite or non-positive values are ignored.
    pub fn set_cps(&mut self, cps: f64) {
        if cps.is_finite() && cps > 0.0 {
            self.cps_bits
                .store((cps as f32).to_bits(), Ordering::Relaxed);
        }
    }

    /// Stops playback and releases the audio-owner thread. Safe to call
    /// more than once; the handle stays queryable (meters/tap/counters)
    /// but no further audio is produced. Dropping `LiveAudio` stops too.
    pub fn stop(&mut self) {
        #[cfg(feature = "audio")]
        {
            let _ = self.stream_owner.send(());
        }
        self.active.store(false, Ordering::Relaxed);
    }

    #[cfg(feature = "audio")]
    fn build() -> Result<Self, String> {
        use std::sync::mpsc;
        use std::time::Duration;

        let peak_bits = Arc::new(AtomicU32::new(0));
        let rms_bits = Arc::new(AtomicU32::new(0));
        let cps_bits = Arc::new(AtomicU32::new(0.5f32.to_bits()));
        let active = Arc::new(AtomicBool::new(false));
        let tap = Arc::new(Mutex::new(RingBufferAudioTap::default()));

        let (ready_tx, ready_rx) =
            mpsc::channel::<Result<(u32, SpscProducer<TriggerEvent>), String>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread_peak = Arc::clone(&peak_bits);
        let thread_rms = Arc::clone(&rms_bits);
        let thread_active = Arc::clone(&active);
        let thread_tap = Arc::clone(&tap);
        std::thread::Builder::new()
            .name("silverwave-audio".to_string())
            .spawn(move || {
                // The cpal stream is created, played, and parked on this
                // thread; it is dropped when the closure returns (stop
                // sent or every sender dropped).
                run_audio_owner(ready_tx, stop_rx, move || {
                    Self::open_stream(thread_peak, thread_rms, thread_tap, thread_active)
                });
            })
            .map_err(|e| format!("LiveAudio: cannot spawn audio thread: {e}"))?;

        let (device_rate, event_tx) = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "LiveAudio: timed out opening output device".to_string())??;
        if let Ok(mut guard) = tap.lock() {
            guard.sample_rate = device_rate;
        }
        Ok(Self {
            sample_rate: device_rate,
            event_tx: Some(event_tx),
            peak_bits,
            rms_bits,
            cps_bits,
            active,
            pushed: AtomicUsize::new(0),
            tap,
            stream_owner: stop_tx,
        })
    }

    /// Runs on the audio-owner thread: opens the device, builds + plays the
    /// stream, and hands `(device_rate, event_tx, stream)` back — the
    /// caller keeps `stream` alive on this thread for the whole session.
    #[cfg(feature = "audio")]
    fn open_stream(
        peak_bits: Arc<AtomicU32>,
        rms_bits: Arc<AtomicU32>,
        tap: Arc<Mutex<RingBufferAudioTap>>,
        active: Arc<AtomicBool>,
    ) -> Result<(u32, SpscProducer<TriggerEvent>, cpal::Stream), String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use silverwave_dsp::{
            AssetMessage, AudioEngine as _, EngineChannels, EngineConfig, OrbitRmsReport,
            SilverWaveAudioEngine, spsc_ring_buffer,
        };

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "LiveAudio: no default output device".to_string())?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("LiveAudio: no default output config: {e}"))?;
        let config: cpal::StreamConfig = supported.config();
        let channels = config.channels.max(1) as usize;
        let device_rate = config.sample_rate.0.max(1);
        let format = supported.sample_format();

        let (event_tx, event_rx) = spsc_ring_buffer::<TriggerEvent>(2048);
        let (_asset_tx, asset_rx) = spsc_ring_buffer::<AssetMessage>(64);
        let (rms_tx, _rms_rx) = spsc_ring_buffer::<OrbitRmsReport>(256);
        // The engine is moved into the callback closure below; the callback
        // thread is then its sole owner (no RT-unsafe locking).
        let engine = Box::new(SilverWaveAudioEngine::new(
            EngineConfig {
                sample_rate: device_rate,
                // cpal blocks can exceed the engine's 512-frame default cap;
                // size for large device blocks so no tail is zeroed.
                max_block_frames: 8192,
                ..EngineConfig::default()
            },
            EngineChannels {
                event_rx,
                asset_rx,
                rms_tx,
            },
        ));

        let params = StreamParams {
            channels,
            device_rate,
            peak_bits: Arc::clone(&peak_bits),
            rms_bits: Arc::clone(&rms_bits),
            tap: Arc::clone(&tap),
            active: Arc::clone(&active),
        };
        let stream = build_stream_for_format(format, &device, &config, engine, params)?;

        stream
            .play()
            .map_err(|e| format!("LiveAudio: cannot start output stream: {e}"))?;
        active.store(true, Ordering::Relaxed);
        Ok((device_rate, event_tx, stream))
    }
}

/// Body of the audio-owner thread: runs `open` (which creates, plays,
/// and returns the `!Send` cpal stream), reports the outcome on
/// `ready_tx`, and on success parks on `stop_rx` so the stream stays
/// alive on this thread until the owner releases it. Split out of
/// [`LiveAudio::build`] so the open-failure arm is directly testable.
#[cfg(feature = "audio")]
#[doc(hidden)]
pub fn run_audio_owner<F>(
    ready_tx: std::sync::mpsc::Sender<Result<(u32, SpscProducer<TriggerEvent>), String>>,
    stop_rx: std::sync::mpsc::Receiver<()>,
    open: F,
) where
    F: FnOnce() -> Result<(u32, SpscProducer<TriggerEvent>, cpal::Stream), String>,
{
    match open() {
        Ok((device_rate, event_tx, _stream)) => {
            if ready_tx.send(Ok((device_rate, event_tx))).is_ok() {
                let _ = stop_rx.recv();
            }
        }
        Err(msg) => {
            let _ = ready_tx.send(Err(msg));
        }
    }
}

/// Pushes `events` (stamped with `cps`) into the engine ring, dropping
/// the tail when the ring is full. A `None` producer (no live stream)
/// drops every event. Split out of [`LiveAudio::push_events`] so the
/// no-producer and ring-full paths are directly testable.
#[doc(hidden)]
pub fn push_events_to(
    tx: Option<&mut SpscProducer<TriggerEvent>>,
    events: &[TriggerEvent],
    cps: f32,
) {
    let Some(tx) = tx else {
        return;
    };
    for event in events {
        let mut ev = *event;
        ev.cps = cps;
        if tx.push(ev).is_err() {
            // Ring full: drop the rest rather than block the UI thread.
            return;
        }
    }
}

/// Shared parameters for building a typed output stream.
#[cfg(feature = "audio")]
#[doc(hidden)]
pub struct StreamParams {
    /// Device channel count.
    pub channels: usize,
    /// Device sample rate in Hz.
    pub device_rate: u32,
    /// Shared peak meter bits.
    pub peak_bits: Arc<AtomicU32>,
    /// Shared RMS meter bits.
    pub rms_bits: Arc<AtomicU32>,
    /// Shared scope/spectrum tap.
    pub tap: Arc<Mutex<RingBufferAudioTap>>,
    /// Shared stream-active flag.
    pub active: Arc<AtomicBool>,
}

/// Builds the output stream for the device's default sample format.
/// The engine always renders `f32` scratch blocks; the typed stream
/// converts them to the device sample type (identity for `f32`).
#[cfg(feature = "audio")]
#[doc(hidden)]
pub fn build_stream_for_format(
    format: cpal::SampleFormat,
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    engine: Box<silverwave_dsp::SilverWaveAudioEngine>,
    params: StreamParams,
) -> Result<cpal::Stream, String> {
    match format {
        cpal::SampleFormat::F32 => build_typed_stream::<f32>(device, config, engine, params),
        cpal::SampleFormat::I16 => build_typed_stream::<i16>(device, config, engine, params),
        cpal::SampleFormat::U16 => build_typed_stream::<u16>(device, config, engine, params),
        other => Err(format!(
            "LiveAudio: unsupported default output sample format {other:?}"
        )),
    }
}

/// Builds one typed output stream: the callback renders into an `f32`
/// scratch block, updates the shared meters/tap, then converts each
/// sample to the device type `T`.
#[cfg(feature = "audio")]
fn build_typed_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut engine: Box<silverwave_dsp::SilverWaveAudioEngine>,
    params: StreamParams,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32> + Send + 'static,
{
    use cpal::traits::DeviceTrait;
    use silverwave_dsp::AudioEngine as _;

    let StreamParams {
        channels,
        device_rate,
        peak_bits,
        rms_bits,
        tap,
        active,
    } = params;
    let err_callback = move |_err: cpal::StreamError| deactivate_on_stream_error(&active);
    let mut scratch: Vec<f32> = Vec::new();
    let mut tap_pos = 0usize;
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                if scratch.len() < data.len() {
                    scratch.resize(data.len(), 0.0);
                }
                let block = &mut scratch[..data.len()];
                engine.process_block(block, channels);
                store_meters(&peak_bits, &rms_bits, block);
                push_tap(&tap, &mut tap_pos, block, device_rate);
                for (out, &s) in data.iter_mut().zip(block.iter()) {
                    *out = <T as cpal::FromSample<f32>>::from_sample_(s);
                }
            },
            err_callback,
            None,
        )
        .map_err(|e| format!("LiveAudio: cannot build output stream: {e}"))
}

/// Marks the stream inactive when cpal reports a stream error.
#[cfg(feature = "audio")]
#[doc(hidden)]
pub fn deactivate_on_stream_error(active: &AtomicBool) {
    active.store(false, Ordering::Relaxed);
}

/// Stores per-block `(peak, rms)` into the shared atomic meter pair.
#[cfg(feature = "audio")]
#[doc(hidden)]
pub fn store_meters(peak: &AtomicU32, rms: &AtomicU32, block: &[f32]) {
    if block.is_empty() {
        peak.store(0.0f32.to_bits(), Ordering::Relaxed);
        rms.store(0.0f32.to_bits(), Ordering::Relaxed);
        return;
    }
    let mut peak_v = 0.0f32;
    let mut sum_sq = 0.0f64;
    for &s in block {
        let a = s.abs();
        if a > peak_v {
            peak_v = a;
        }
        sum_sq += f64::from(s) * f64::from(s);
    }
    let rms_v = (sum_sq / block.len() as f64).sqrt() as f32;
    peak.store(peak_v.to_bits(), Ordering::Relaxed);
    rms.store(rms_v.to_bits(), Ordering::Relaxed);
}

/// Bounded, `try_lock`-guarded copy of one block into the shared tap ring.
/// Contended or empty taps simply skip the block (the RT thread never waits).
#[cfg(feature = "audio")]
#[doc(hidden)]
pub fn push_tap(
    tap: &Arc<Mutex<RingBufferAudioTap>>,
    pos: &mut usize,
    block: &[f32],
    sample_rate: u32,
) {
    let Ok(mut guard) = tap.try_lock() else {
        return;
    };
    guard.sample_rate = sample_rate;
    if guard.time_samples.is_empty() {
        return;
    }
    let len = guard.time_samples.len();
    for &s in block {
        guard.time_samples[*pos] = s;
        *pos += 1;
        if *pos >= len {
            *pos = 0;
        }
    }
}

/// Converts evaluated hap snapshots into playable synth trigger events.
///
/// Pitch resolution per snapshot token (first match wins):
/// 1. Sample-ish tokens (`bd`, `sd`, `hh`, `cp`) — placeholder drum timbre:
///    the synth is still a sawtooth (no sample bank is loaded here), but its
///    pitch is a deterministic, musically-quantized frequency derived from
///    an FNV-1a hash of the token (same token => same pitch, always).
/// 2. Numeric tokens — values `<= 127` are MIDI note numbers, larger values
///    are read as Hz directly (so both `69` and `440` yield A4).
/// 3. Note names via [`NoteValue`] (`a4` => 440 Hz, `c4` => middle C),
///    falling back to `silverwave_mini::parse_note_spec`.
/// 4. Any other atom — deterministic hash pitch as in (1), so unfamiliar
///    sample names still sound pitched instead of going silent.
///
/// Timing: `trigger_sample = sample_frame + round(start_cycle * sr / cps)`,
/// `duration_samples = round((end_cycle - start_cycle) * sr / cps)` (at
/// least one frame; a quarter cycle when the span is degenerate). Invalid
/// `cps` falls back to `0.5`. Snapshots with a non-finite start are skipped.
/// Gain is `0.2` with the `default_synth` ADSR envelope.
pub fn snapshot_to_trigger_events(
    snaps: &[MiniHapSnapshot],
    cps: f64,
    sample_rate: u32,
    sample_frame: u64,
) -> Vec<TriggerEvent> {
    let cps = if cps.is_finite() && cps > 0.0 {
        cps
    } else {
        0.5
    };
    let frames_per_cycle = f64::from(sample_rate.max(1)) / cps;
    let mut out = Vec::with_capacity(snaps.len());
    for (idx, snap) in snaps.iter().enumerate() {
        if !snap.start_cycle.is_finite() {
            continue;
        }
        let start_offset = (snap.start_cycle.max(0.0) * frames_per_cycle).round() as u64;
        let duration_cycles = if snap.end_cycle.is_finite() && snap.end_cycle > snap.start_cycle {
            snap.end_cycle - snap.start_cycle
        } else {
            0.25
        };
        let duration_samples = ((duration_cycles * frames_per_cycle).round() as u64).max(1);
        let freq_hz = token_to_freq_hz(&snap.value);
        let mut ev = TriggerEvent::default_synth(Waveform::Sawtooth, freq_hz as f32);
        ev.trigger_sample = sample_frame.saturating_add(start_offset);
        ev.duration_samples = duration_samples;
        ev.gain = 0.2;
        ev.cps = cps as f32;
        ev.hap_ordinal = u16::try_from(idx).unwrap_or(u16::MAX);
        out.push(ev);
    }
    out
}

/// Resolves one hap atom to a frequency in Hz; see
/// [`snapshot_to_trigger_events`] for the precedence rules.
fn token_to_freq_hz(token: &str) -> f64 {
    // Hap atoms are plain, but strip `:<sample-index>` (e.g. `bd:2`) and a
    // trailing modifier run (`@2`, `*3`, `!2`, ...) if one survived.
    let head = token.trim().split(':').next().unwrap_or("");
    let bare = head.split(['@', '*', '!', '?', '/']).next().unwrap_or(head);
    let lower = bare.to_ascii_lowercase();

    if matches!(lower.as_str(), "bd" | "sd" | "hh" | "cp") {
        return hash_pitch_hz(&lower);
    }
    if let Ok(n) = bare.parse::<f64>()
        && n.is_finite()
    {
        return if n <= 127.0 {
            midi_to_hz(n)
        } else {
            n.clamp(20.0, 20_000.0)
        };
    }
    if let Some(hz) =
        NoteValue::Name(bare.to_string()).to_freq_hz(EngineCompatibilityProfile::SuperDoughC4)
        && hz.is_finite()
        && hz > 0.0
    {
        return hz;
    }
    if let Some(spec) = silverwave_mini::parse_note_spec(bare) {
        let hz = midi_to_hz(spec.to_midi());
        if hz.is_finite() && hz > 0.0 {
            return hz;
        }
    }
    hash_pitch_hz(&lower)
}

/// MIDI note number -> frequency in Hz (A4 = MIDI 69 = 440 Hz).
fn midi_to_hz(midi: f64) -> f64 {
    440.0 * 2.0f64.powf((midi - 69.0) / 12.0)
}

/// Deterministic musically-quantized pitch for a token: FNV-1a hash of the
/// (lower-cased) token, mixed once, folded onto MIDI 36..=84 (C2..=C6).
fn hash_pitch_hz(token_lower: &str) -> f64 {
    let mut h: u32 = 0x811c_9dc5;
    for b in token_lower.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    midi_to_hz(36.0 + f64::from(h % 49))
}
