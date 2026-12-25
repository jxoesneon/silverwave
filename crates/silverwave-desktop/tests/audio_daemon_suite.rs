//! Tests for `silverwave-desktop` live audio conversion + `LiveAudio`
//! probe-and-skip contract, and for `DaemonBackend` against a fake daemon
//! thread implementing the CLI line protocol.

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use silverwave_desktop::audio::{LiveAudio, snapshot_to_trigger_events};
#[cfg(feature = "audio")]
use silverwave_desktop::audio::{push_tap, store_meters};
use silverwave_desktop::backend::{BackendEvent, BackendKind, DesktopBackend};
use silverwave_desktop::daemon_client::DaemonBackend;
use silverwave_dsp::{TriggerEvent, Waveform};
use silverwave_gui::{ByteSpan, InlineVizAnchor, MiniHapSnapshot, ReplError};
#[cfg(feature = "audio")]
use silverwave_viz::RingBufferAudioTap;
use silverwave_viz::{AudioExportFormat, VizKind};

fn snap(value: &str, start_cycle: f64, end_cycle: f64) -> MiniHapSnapshot {
    MiniHapSnapshot {
        value: value.to_string(),
        start_cycle,
        end_cycle,
        literal_span: ByteSpan::new(0, 0),
        source_span: ByteSpan::new(0, 0),
    }
}

// ---------------------------------------------------------------------------
// snapshot_to_trigger_events
// ---------------------------------------------------------------------------

#[test]
fn note_a4_maps_to_440hz_with_expected_timing() {
    let events = snapshot_to_trigger_events(&[snap("a4", 0.0, 1.0)], 0.5, 48_000, 0);
    assert_eq!(events.len(), 1);
    let ev = &events[0];
    assert!((ev.freq_hz - 440.0).abs() < 0.5, "freq {}", ev.freq_hz);
    assert_eq!(ev.trigger_sample, 0);
    // 1 cycle at 0.5 cps / 48 kHz = 96_000 frames.
    assert_eq!(ev.duration_samples, 96_000);
    assert_eq!(ev.gain, 0.2);
    assert_eq!(ev.waveform, Waveform::Sawtooth);
}

#[test]
fn numeric_midi_69_maps_to_440hz() {
    let events = snapshot_to_trigger_events(&[snap("69", 0.0, 0.5)], 0.5, 48_000, 0);
    assert_eq!(events.len(), 1);
    assert!(
        (events[0].freq_hz - 440.0).abs() < 0.5,
        "freq {}",
        events[0].freq_hz
    );
}

#[test]
fn timing_maths_offset_duration_and_frame_base() {
    // start 0.5 cycles @ 0.5 cps, 48 kHz => 48_000 frames after sample_frame.
    let events = snapshot_to_trigger_events(&[snap("c4", 0.5, 0.75)], 0.5, 48_000, 1_000);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].trigger_sample, 49_000);
    // 0.25 cycles => 24_000 frames.
    assert_eq!(events[0].duration_samples, 24_000);
    assert_eq!(events[0].cps, 0.5);
}

#[test]
fn drum_tokens_are_deterministic_and_distinct() {
    let one =
        |tok: &str| snapshot_to_trigger_events(&[snap(tok, 0.0, 1.0)], 0.5, 48_000, 0)[0].freq_hz;
    for tok in ["bd", "sd", "hh", "cp"] {
        assert_eq!(one(tok), one(tok), "{tok} must be deterministic");
        assert!(one(tok).is_finite() && one(tok) > 0.0);
    }
    assert_ne!(one("bd"), one("sd"));
    assert_ne!(one("bd"), one("hh"));
    assert_ne!(one("sd"), one("cp"));
    // Sample-index suffix does not change the base drum pitch.
    assert_eq!(one("bd:2"), one("bd"));
}

#[test]
fn unknown_atom_gets_deterministic_hash_pitch() {
    let a = snapshot_to_trigger_events(&[snap("zork", 0.0, 1.0)], 0.5, 48_000, 0);
    let b = snapshot_to_trigger_events(&[snap("zork", 0.0, 1.0)], 0.5, 48_000, 0);
    assert_eq!(a[0].freq_hz, b[0].freq_hz);
    assert!(a[0].freq_hz.is_finite() && a[0].freq_hz > 0.0);
}

#[test]
fn invalid_cps_falls_back_and_nonfinite_start_is_skipped() {
    let events = snapshot_to_trigger_events(&[snap("a4", 0.5, 1.0)], 0.0, 48_000, 0);
    assert_eq!(events[0].trigger_sample, 48_000); // cps fallback 0.5
    let nan_cps = snapshot_to_trigger_events(&[snap("a4", 0.5, 1.0)], f64::NAN, 48_000, 0);
    assert_eq!(nan_cps[0].trigger_sample, 48_000);

    let skipped = snapshot_to_trigger_events(&[snap("a4", f64::NAN, 1.0)], 0.5, 48_000, 0);
    assert!(skipped.is_empty());
    assert!(snapshot_to_trigger_events(&[], 0.5, 48_000, 0).is_empty());
}

#[test]
fn degenerate_span_gets_quarter_cycle_duration() {
    let events = snapshot_to_trigger_events(&[snap("a4", 1.0, 1.0)], 0.5, 48_000, 0);
    assert_eq!(events[0].duration_samples, 24_000);
}

// ---------------------------------------------------------------------------
// LiveAudio probe-and-skip
// ---------------------------------------------------------------------------

#[test]
fn backends_are_send() {
    // `DesktopBackend: Send` — cpal's `Stream` is `!Send`, so LiveAudio must
    // never hold it directly (regression guard for the owner-thread design).
    fn assert_send<T: Send>() {}
    assert_send::<LiveAudio>();
    assert_send::<DaemonBackend>();
}

/// Serializes the tests that open a real output device, and skips the
/// hardware paths under GitHub Actions: hosted runners expose no usable
/// audio endpoint, and WASAPI/CoreAudio stream creation against the
/// absent/virtual device can fault inside the host audio stack (observed
/// as `STATUS_ACCESS_VIOLATION` on `windows-latest`). The pure validation
/// arms (zero rate) run before this guard everywhere; device paths are
/// exercised on any machine with a real endpoint.
fn device_test_guard() -> Option<std::sync::MutexGuard<'static, ()>> {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        None
    } else {
        Some(guard)
    }
}

#[test]
fn live_audio_new_contract_ok_or_fast_err() {
    let err = LiveAudio::new(0).unwrap_err();
    assert!(!err.is_empty(), "zero-rate error must explain itself");
    let Some(_device_guard) = device_test_guard() else {
        return;
    };

    match LiveAudio::new(48_000) {
        Ok(mut audio) => {
            assert!(audio.is_active(), "opened stream must report active");
            assert!(audio.sample_rate() > 0);
            let mut ev = TriggerEvent::default_synth(Waveform::Sawtooth, 440.0);
            ev.trigger_sample = 0;
            audio.push_events(&[ev]);
            let (rms, peak) = audio.meters();
            assert!(peak.is_finite() && rms.is_finite());
            assert!((0.0..=1.0).contains(&peak) && (0.0..=1.0).contains(&rms));
            audio.set_cps(0.75);
            assert_eq!(audio.cps(), 0.75);
            audio.set_cps(f64::NAN);
            assert_eq!(audio.cps(), 0.75, "invalid cps must be ignored");
            let tap = audio.tap();
            let guard = tap.lock().unwrap();
            assert_eq!(guard.sample_rate, audio.sample_rate());
        }
        Err(msg) => {
            // Headless / no device (or feature off): fast, explained Err.
            assert!(
                !msg.is_empty(),
                "no-device error must explain itself: got empty"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Fake daemon + DaemonBackend
// ---------------------------------------------------------------------------

struct FakeDaemon {
    addr: SocketAddr,
    commands: Arc<Mutex<Vec<String>>>,
    server_stream: Arc<Mutex<Option<TcpStream>>>,
}

fn spawn_fake_daemon() -> FakeDaemon {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake daemon");
    let addr = listener.local_addr().expect("fake daemon addr");
    let commands: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let server_stream: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
    let log = Arc::clone(&commands);
    let slot = Arc::clone(&server_stream);
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        if let Ok(clone) = stream.try_clone() {
            *slot.lock().unwrap() = Some(clone);
        }
        let mut reader = BufReader::new(stream);
        let mut writer = reader.get_ref().try_clone().expect("writer clone");
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let trimmed = line.trim().to_string();
            if trimmed.is_empty() {
                continue;
            }
            log.lock().unwrap().push(trimmed.clone());
            let mut parts = trimmed.split_whitespace();
            let cmd = parts.next().unwrap_or("").to_ascii_uppercase();
            let arg = parts.next().unwrap_or("");
            let reply = match cmd.as_str() {
                "STATUS" => "{\"status\":\"running\",\"pid\":4242,\"socket\":\"/tmp/silverwave.sock\",\"listen_tcp\":\"127.0.0.1:8765\",\"cps\":0.75,\"watchdog_timeout_ms\":5000}".to_string(),
                "PING" => "{\"pong\":true,\"pid\":4242}".to_string(),
                "HUSH" => "{\"hushed\":true,\"silenced_streams\":[],\"effective_cycle\":0.0}".to_string(),
                "PANIC" => "{\"panicked\":true,\"killed_voices\":3,\"cleared_orbits\":1,\"midi_ports_flushed\":0,\"sample_frame\":1234}".to_string(),
                "SET_CPS" => format!("{{\"cps\":{arg}}}"),
                "STOP" => "{\"status\":\"stopping\",\"pid\":4242}".to_string(),
                other => format!("{{\"error\":\"unknown daemon command: {other}\"}}"),
            };
            if writeln!(writer, "{reply}").is_err() {
                break;
            }
            let _ = writer.flush();
            if cmd == "STOP" {
                break;
            }
        }
    });
    FakeDaemon {
        addr,
        commands,
        server_stream,
    }
}

impl FakeDaemon {
    fn logged(&self) -> Vec<String> {
        self.commands.lock().unwrap().clone()
    }
    fn count(&self, prefix: &str) -> usize {
        self.logged()
            .iter()
            .filter(|c| c.starts_with(prefix))
            .count()
    }
    fn kill_connection(&self) {
        if let Some(s) = self.server_stream.lock().unwrap().as_ref() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

#[test]
fn refused_connection_is_an_explained_err() {
    // Bind then drop to obtain a port nobody listens on.
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    let err = DaemonBackend::connect(addr, PathBuf::from("unused.pid")).unwrap_err();
    assert!(!err.is_empty());
    assert!(
        err.contains(&addr.to_string()),
        "err should name endpoint: {err}"
    );
}

#[test]
fn daemon_lifecycle_connect_evaluate_cps_halt_and_death() {
    let daemon = spawn_fake_daemon();
    let mut backend =
        DaemonBackend::connect(daemon.addr, PathBuf::from("unused.pid")).expect("connect");
    assert_eq!(backend.endpoint(), daemon.addr);
    assert_eq!(backend.kind(), BackendKind::Daemon);
    assert_eq!(backend.cps(), 0.75, "cps seeded from STATUS reply");
    assert!(backend.is_connected());
    assert!(backend.status().unwrap().contains("\"running\""));

    // Evaluate: local engine plays; unchanged cps sends no SET_CPS.
    let outcome = backend
        .evaluate("sound(\"bd sd hh cp\")", None)
        .expect("eval");
    assert_eq!(outcome.eval_generation, 1);
    assert!(backend.is_playing());
    assert_eq!(daemon.count("SET_CPS"), 0);

    // Span-block evaluation also works.
    let code = "sound(\"bd\")";
    backend
        .evaluate(code, Some(ByteSpan::new(0, code.len())))
        .expect("block eval");

    // Tempo change syncs exactly once; re-evaluate does not resend.
    backend.set_cps(1.25);
    assert_eq!(backend.cps(), 1.25);
    assert_eq!(daemon.count("SET_CPS"), 1);
    assert!(daemon.logged().iter().any(|c| c == "SET_CPS 1.25"));
    backend.evaluate("sound(\"bd\")", None).expect("eval2");
    assert_eq!(daemon.count("SET_CPS"), 1, "unchanged cps must not resend");

    // Unknown slider id: local None, no daemon traffic, no panic.
    assert!(backend.drag_slider(999, 0.5).is_none());

    // Halt -> PANIC on the wire + local stop.
    backend.halt();
    assert!(!backend.is_playing());
    assert_eq!(daemon.count("PANIC"), 1);

    // Parse error surfaces locally and preserves stopped state.
    assert!(backend.evaluate("sound(", None).is_err());
    assert!(!backend.is_playing());

    // Alive daemon: poll is a harmless zero meter.
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));

    // Daemon dies mid-session: Closed exactly once, then Meter(0,0).
    daemon.kill_connection();
    let mut saw_closed = false;
    for _ in 0..100 {
        if backend.poll() == BackendEvent::Closed {
            saw_closed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(saw_closed, "poll must report Closed after daemon death");
    assert!(!backend.is_connected());
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
}

#[test]
fn try_connect_default_never_panics() {
    // No daemon is expected on 8765 in CI; if one happens to answer, it
    // must at least be a well-formed Daemon backend.
    if let Some(backend) = DaemonBackend::try_connect_default() {
        assert_eq!(backend.kind(), BackendKind::Daemon);
        assert_eq!(backend.endpoint().port(), 8765);
    }
}

// ---------------------------------------------------------------------------
// snapshot_to_trigger_events: remaining branches
// ---------------------------------------------------------------------------

fn freq_of(token: &str) -> f32 {
    snapshot_to_trigger_events(&[snap(token, 0.0, 1.0)], 0.5, 48_000, 0)[0].freq_hz
}

fn assert_freq(token: &str, expected: f64) {
    let got = f64::from(freq_of(token));
    assert!(
        (got - expected).abs() < 0.6,
        "{token:?}: got {got}, want {expected}"
    );
}

#[test]
fn note_names_and_accidentals_map_to_pitch() {
    assert_freq("a4", 440.0);
    assert_freq("A4", 440.0);
    assert_freq("a3", 220.0);
    assert_freq("c4", 261.63);
    assert_freq("C4", 261.63);
    assert_freq("c5", 523.25);
    assert_freq("c3", 130.81);
    assert_freq("e4", 329.63);
    assert_freq("g4", 392.0);
    assert_freq("b4", 493.88);
    assert_freq("d4", 293.66);
    assert_freq("eb3", 155.56);
    assert_freq("f#5", 739.99);
    assert_freq("cs4", 277.18);
    // `cn4` is only reachable via the mini parser fallback (NoteValue
    // rejects the `n` accidental): natural C4.
    assert_freq("cn4", 261.63);
    // `cn` (implicit octave 3 in the mini parser) is C3.
    assert_freq("cn", 130.81);
}

#[test]
fn numeric_tokens_boundaries_and_clamps() {
    let midi = |n: f64| 440.0 * 2f64.powf((n - 69.0) / 12.0);
    assert_freq("0", midi(0.0));
    assert_freq("69", 440.0);
    assert_freq("127", midi(127.0));
    // >127 is read as Hz directly, clamped to [20, 20000].
    assert_freq("128", 128.0);
    assert_freq("127.5", 127.5);
    assert_freq("440", 440.0);
    assert_freq("20000", 20_000.0);
    assert_freq("20001", 20_000.0);
    assert_freq("1e9", 20_000.0);
    assert_freq("-5", midi(-5.0));
    assert_freq("69.5", midi(69.5));
    assert_freq(" 69 ", 440.0);
}

#[test]
fn drum_tokens_suffixes_modifiers_and_case() {
    for tok in ["bd", "sd", "hh", "cp"] {
        assert_eq!(freq_of(tok), freq_of(&tok.to_ascii_uppercase()));
    }
    assert_eq!(freq_of("bd:2"), freq_of("bd"));
    assert_eq!(freq_of("bd@2"), freq_of("bd"));
    assert_eq!(freq_of("bd*3"), freq_of("bd"));
    assert_eq!(freq_of("bd!2"), freq_of("bd"));
    assert_eq!(freq_of("hh:0/2"), freq_of("hh"));
    assert_eq!(freq_of("  cp  "), freq_of("cp"));
    assert_eq!(freq_of("SD:1@2"), freq_of("sd"));
}

#[test]
fn nonfinite_and_empty_tokens_get_deterministic_hash_pitch() {
    for tok in [
        "inf", "-inf", "NaN", "1e999", "", " ", ":", "@2", "*3", "/", "zzzz", "z4", "4bd", "c4x",
    ] {
        let a = freq_of(tok);
        assert_eq!(a, freq_of(tok), "{tok:?} must be deterministic");
        assert!(
            a.is_finite() && a > 0.0,
            "{tok:?} hash pitch must be usable"
        );
    }
}

#[test]
fn extreme_note_tokens_fall_back_to_hash_pitch() {
    // `cn999999`: mini parser succeeds but converts to a non-finite Hz,
    // so the hash fallback must win. `c-999999` underflows pitch to 0.
    for tok in ["cn999999", "c-999999", "c999999"] {
        // Extreme octaves may underflow to 0.0 (`c-999999`) or overflow
        // to inf (`c999999`) in the f32 cast; determinism is the contract.
        assert_eq!(freq_of(tok), freq_of(tok), "{tok} must be deterministic");
    }
    assert!(
        freq_of("cn999999") > 0.0,
        "mini-overflow must reach hash pitch"
    );
}

#[test]
fn cps_invalid_variants_fall_back_to_half() {
    for cps in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let evs = snapshot_to_trigger_events(&[snap("a4", 0.5, 1.0)], cps, 48_000, 0);
        assert_eq!(evs.len(), 1, "cps {cps}");
        assert_eq!(
            evs[0].trigger_sample, 48_000,
            "cps {cps} must fall back to 0.5"
        );
        assert_eq!(evs[0].cps, 0.5);
    }
    let evs = snapshot_to_trigger_events(&[snap("a4", 0.5, 1.0)], 2.0, 48_000, 0);
    assert_eq!(evs[0].trigger_sample, 12_000);
    assert_eq!(evs[0].cps, 2.0);
}

#[test]
fn sample_rate_zero_nonfinite_starts_and_negative_starts() {
    // sr 0 is clamped to 1 frame per the max(1) guard.
    let evs = snapshot_to_trigger_events(&[snap("a4", 1.0, 2.0)], 1.0, 0, 0);
    assert_eq!(evs[0].trigger_sample, 1);
    assert_eq!(evs[0].duration_samples, 1);
    // Non-finite starts are skipped, finite neighbours keep their ordinal.
    let mixed = [
        snap("a4", f64::NAN, 1.0),
        snap("c4", 0.0, 1.0),
        snap("e4", f64::INFINITY, 1.0),
        snap("g4", f64::NEG_INFINITY, 1.0),
    ];
    let evs = snapshot_to_trigger_events(&mixed, 0.5, 48_000, 0);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].hap_ordinal, 1);
    // Negative starts clamp to sample_frame.
    let evs = snapshot_to_trigger_events(&[snap("a4", -2.0, -1.0)], 0.5, 48_000, 7);
    assert_eq!(evs[0].trigger_sample, 7);
    assert_eq!(evs[0].duration_samples, 96_000);
}

#[test]
fn invalid_ends_get_quarter_cycle_and_long_durations_convert() {
    for end in [1.0, 0.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let evs = snapshot_to_trigger_events(&[snap("a4", 1.0, end)], 0.5, 48_000, 0);
        assert_eq!(
            evs[0].duration_samples, 24_000,
            "end {end} must use 0.25 cycles"
        );
    }
    let long = snapshot_to_trigger_events(&[snap("a4", 0.0, 1000.0)], 0.5, 48_000, 0);
    assert_eq!(long[0].duration_samples, 96_000_000);
    // sample_frame saturates instead of wrapping.
    let sat = snapshot_to_trigger_events(&[snap("a4", 1.0, 2.0)], 0.5, 48_000, u64::MAX - 10);
    assert_eq!(sat[0].trigger_sample, u64::MAX);
    // Rounding: 0.00001 cycles @0.5cps/48k = 0.96 frames rounds to 1.
    let tiny = snapshot_to_trigger_events(&[snap("a4", 0.00001, 1.0)], 0.5, 48_000, 0);
    assert_eq!(tiny[0].trigger_sample, 1);
}

#[test]
fn hap_ordinal_saturates_at_u16_max() {
    let snaps: Vec<MiniHapSnapshot> = (0..65_537).map(|_| snap("a4", 0.0, 1.0)).collect();
    let evs = snapshot_to_trigger_events(&snaps, 0.5, 48_000, 0);
    assert_eq!(evs.len(), 65_537);
    assert_eq!(evs[0].hap_ordinal, 0);
    assert_eq!(evs[65_535].hap_ordinal, u16::MAX);
    assert_eq!(evs[65_536].hap_ordinal, u16::MAX);
}

// ---------------------------------------------------------------------------
// LiveAudio: meters / tap / cps / push / stop (probe-and-skip on device)
// ---------------------------------------------------------------------------

#[test]
fn live_audio_zero_rate_and_huge_rate_contracts() {
    let err = LiveAudio::new(0).unwrap_err();
    assert!(err.contains("positive"), "zero-rate error: {err}");
    let Some(_device_guard) = device_test_guard() else {
        return;
    };
    match LiveAudio::new(u32::MAX) {
        Ok(audio) => assert!(audio.sample_rate() > 0),
        Err(msg) => assert!(!msg.is_empty()),
    }
    match LiveAudio::new(1) {
        Ok(audio) => assert!(audio.sample_rate() > 0),
        Err(msg) => assert!(!msg.is_empty()),
    }
}

#[test]
fn live_audio_methods_probe_and_skip() {
    let Some(_device_guard) = device_test_guard() else {
        return;
    };
    match LiveAudio::new(48_000) {
        Ok(mut audio) => {
            assert!(audio.is_active());
            assert_eq!(audio.pushed_count(), 0);
            assert_eq!(audio.cps(), 0.5, "default cps before any set_cps");
            audio.set_cps(0.75);
            assert_eq!(audio.cps(), 0.75);
            for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                audio.set_cps(bad);
                assert_eq!(audio.cps(), 0.75, "invalid cps {bad} must be ignored");
            }
            audio.push_events(&[]);
            assert_eq!(audio.pushed_count(), 0);
            let ev = TriggerEvent::default_synth(Waveform::Sawtooth, 440.0);
            audio.push_events(&[ev, ev, ev]);
            assert_eq!(audio.pushed_count(), 3);
            // Ring saturation: more events than the 2048 ring must drop the
            // tail without blocking or panicking.
            let many: Vec<TriggerEvent> = (0..5000).map(|_| ev).collect();
            audio.push_events(&many);
            assert_eq!(audio.pushed_count(), 5003);
            std::thread::sleep(Duration::from_millis(120));
            let (rms, peak) = audio.meters();
            assert!(rms.is_finite() && peak.is_finite() && rms >= 0.0 && peak >= 0.0);
            let tap = audio.tap();
            {
                let guard = tap.lock().unwrap();
                assert_eq!(guard.sample_rate, audio.sample_rate());
            }
            let debug = format!("{audio:?}");
            assert!(debug.contains("LiveAudio"), "{debug}");
            assert!(debug.contains("sample_rate"), "{debug}");
            assert!(debug.contains("pushed_count"), "{debug}");
            audio.stop();
            assert!(!audio.is_active(), "stop() must deactivate");
            audio.stop();
            assert!(!audio.is_active(), "stop() must be idempotent");
            // Handle stays queryable and countable after stop.
            let _ = audio.meters();
            let _ = audio.tap();
            audio.push_events(&[ev]);
            assert_eq!(audio.pushed_count(), 5004);
        }
        Err(msg) => {
            assert!(!msg.is_empty());
            assert!(msg.contains("LiveAudio"), "probe error must explain: {msg}");
        }
    }
}

#[cfg(feature = "audio")]
#[test]
fn store_meters_empty_and_signal_blocks() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let peak = AtomicU32::new(1.0f32.to_bits());
    let rms = AtomicU32::new(1.0f32.to_bits());
    store_meters(&peak, &rms, &[]);
    assert_eq!(f32::from_bits(peak.load(Ordering::Relaxed)), 0.0);
    assert_eq!(f32::from_bits(rms.load(Ordering::Relaxed)), 0.0);
    store_meters(&peak, &rms, &[0.5, -0.25, 0.0, -1.0]);
    assert_eq!(f32::from_bits(peak.load(Ordering::Relaxed)), 1.0);
    let rms_v = f32::from_bits(rms.load(Ordering::Relaxed));
    let expect = ((0.25f64 + 0.0625 + 1.0) / 4.0).sqrt() as f32;
    assert!((rms_v - expect).abs() < 1e-6, "{rms_v} vs {expect}");
    store_meters(&peak, &rms, &[0.0]);
    assert_eq!(f32::from_bits(peak.load(Ordering::Relaxed)), 0.0);
    assert_eq!(f32::from_bits(rms.load(Ordering::Relaxed)), 0.0);
}

#[cfg(feature = "audio")]
#[test]
fn push_tap_normal_wrap_empty_and_contended() {
    let tap = Arc::new(Mutex::new(RingBufferAudioTap::default()));
    let mut pos = 0usize;
    push_tap(&tap, &mut pos, &[1.0, 2.0, 3.0], 44_100);
    assert_eq!(pos, 3);
    {
        let guard = tap.lock().unwrap();
        assert_eq!(guard.sample_rate, 44_100);
        assert_eq!(&guard.time_samples[..3], &[1.0, 2.0, 3.0]);
    }
    // Wrap-around at the ring length.
    {
        let mut guard = tap.lock().unwrap();
        guard.time_samples = vec![0.0; 4];
    }
    let mut pos = 3usize;
    push_tap(&tap, &mut pos, &[9.0, 8.0], 48_000);
    assert_eq!(pos, 1);
    {
        let guard = tap.lock().unwrap();
        assert_eq!(guard.time_samples, vec![8.0, 0.0, 0.0, 9.0]);
    }
    // Empty tap ring: sample rate still recorded, position untouched.
    {
        let mut guard = tap.lock().unwrap();
        guard.time_samples.clear();
    }
    let mut pos = 5usize;
    push_tap(&tap, &mut pos, &[1.0], 22_050);
    assert_eq!(pos, 5);
    {
        let guard = tap.lock().unwrap();
        assert_eq!(guard.sample_rate, 22_050);
        assert!(guard.time_samples.is_empty());
    }
    // Contended tap: try_lock fails and the block is skipped.
    let guard = tap.lock().unwrap();
    let mut pos = 2usize;
    push_tap(&tap, &mut pos, &[1.0], 48_000);
    assert_eq!(pos, 2, "contended push_tap must not advance");
    drop(guard);
}

// ---------------------------------------------------------------------------
// DaemonBackend: scripted fake-daemon variants
// ---------------------------------------------------------------------------

fn scripted_read(reader: &mut BufReader<TcpStream>) -> Option<String> {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_string()),
    }
}

fn daemon_reply_for(line: &str, status_reply: &str) -> String {
    let mut parts = line.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    match cmd {
        "STATUS" => status_reply.to_string(),
        "SET_CPS" => format!("{{\"cps\":{}}}", parts.next().unwrap_or("0")),
        "PANIC" => "{\"panicked\":true}".to_string(),
        _ => "{\"ok\":true}".to_string(),
    }
}

/// Spawns a one-connection daemon answering STATUS with `status_reply`
/// and every other command with a minimal JSON reply.
fn spawn_status_daemon(status_reply: &str) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind status daemon");
    let addr = listener.local_addr().unwrap();
    let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log2 = Arc::clone(&log);
    let status = status_reply.to_string();
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let mut writer = stream.try_clone().expect("writer");
        let mut reader = BufReader::new(stream);
        while let Some(line) = scripted_read(&mut reader) {
            if line.is_empty() {
                continue;
            }
            log2.lock().unwrap().push(line.clone());
            let reply = daemon_reply_for(&line, &status);
            if writeln!(writer, "{reply}").is_err() {
                break;
            }
            let _ = writer.flush();
        }
    });
    (addr, log)
}

fn count_logged(log: &Arc<Mutex<Vec<String>>>, prefix: &str) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

/// Spawns a one-connection daemon running `handler` on the accepted
/// stream. The handler owns reading/writing; returning drops the socket.
fn spawn_scripted_daemon<F>(handler: F) -> SocketAddr
where
    F: FnOnce(TcpStream) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind scripted daemon");
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            handler(stream);
        }
    });
    addr
}

fn connect_ok(addr: SocketAddr) -> DaemonBackend {
    DaemonBackend::connect(addr, PathBuf::from("unused.pid")).expect("connect scripted daemon")
}

#[test]
fn connect_garbage_status_reply_is_err() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let _ = scripted_read(&mut reader);
        let _ = writeln!(writer, "hello not json");
        let _ = writer.flush();
        // Keep the socket open briefly so the client reads our line.
        std::thread::sleep(Duration::from_millis(200));
    });
    let err = DaemonBackend::connect(addr, PathBuf::from("unused.pid")).unwrap_err();
    assert!(err.contains("unexpected STATUS reply"), "{err}");
    assert!(err.contains("hello not json"), "{err}");
}

#[test]
fn connect_status_without_cps_keeps_engine_default() {
    let (addr, log) = spawn_status_daemon("{\"status\":\"running\",\"pid\":7}");
    let mut backend = connect_ok(addr);
    assert_eq!(backend.cps(), 0.5);
    backend.set_cps(0.5);
    assert_eq!(
        count_logged(&log, "SET_CPS"),
        0,
        "unchanged cps must not send"
    );
    backend.set_cps(1.0);
    assert_eq!(count_logged(&log, "SET_CPS"), 1);
    backend.evaluate("sound(\"bd\")", None).expect("eval");
    assert_eq!(count_logged(&log, "SET_CPS"), 1);
}

#[test]
fn connect_status_invalid_cps_variants_keep_default() {
    for reply in [
        "{\"cps\":0}",
        "{\"cps\":-2.5}",
        "{\"cps\":abc}",
        "{\"cps\":}",
        "{\"cps\":NaN}",
        "{\"cps\":1e999}",
        "{\"cps\" 2}",
        "{\"status\":\"running\"}",
    ] {
        let (addr, _log) = spawn_status_daemon(reply);
        let backend = connect_ok(addr);
        assert_eq!(backend.cps(), 0.5, "reply {reply} must not seed cps");
    }
}

#[test]
fn connect_status_cps_formats_seed_engine_and_last_cps() {
    for (reply, expect) in [
        ("{\"cps\":2.5}", 2.5),
        ("{\"cps\" : 1.25 , \"x\":1}", 1.25),
        ("{\"cps\":1.5e1}", 15.0),
        ("{\"cps\":+3}", 3.0),
    ] {
        let (addr, log) = spawn_status_daemon(reply);
        let mut backend = connect_ok(addr);
        assert_eq!(backend.cps(), expect, "reply {reply}");
        backend.set_cps(expect);
        assert_eq!(
            count_logged(&log, "SET_CPS"),
            0,
            "seeded cps {expect} must not resend for reply {reply}"
        );
    }
}

#[test]
fn connect_eof_without_status_reply_is_err() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut reader = BufReader::new(stream);
        let _ = scripted_read(&mut reader);
        // Drop without replying: client read hits EOF.
    });
    let err = DaemonBackend::connect(addr, PathBuf::from("unused.pid")).unwrap_err();
    assert!(err.contains("daemon closed"), "{err}");
}

#[test]
fn connect_oversized_status_reply_is_err() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let _ = scripted_read(&mut reader);
        let _ = writer.write_all(&vec![b'x'; 70_000]);
        let _ = writer.flush();
    });
    let err = DaemonBackend::connect(addr, PathBuf::from("unused.pid")).unwrap_err();
    assert!(err.contains("64 KiB"), "{err}");
}

#[test]
fn connect_slow_status_reply_times_out() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let _ = scripted_read(&mut reader);
        std::thread::sleep(Duration::from_secs(3));
        let _ = writeln!(writer, "{{\"status\":\"running\"}}");
        let _ = writer.flush();
    });
    let err = DaemonBackend::connect(addr, PathBuf::from("unused.pid")).unwrap_err();
    assert!(err.contains("timeout waiting"), "{err}");
}

#[test]
fn connect_invalid_endpoint_port_zero_is_err() {
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let err = DaemonBackend::connect(addr, PathBuf::from("unused.pid")).unwrap_err();
    assert!(!err.is_empty());
    assert!(err.contains(&addr.to_string()), "{err}");
}

#[test]
fn daemon_debug_accessors_and_pid_file() {
    let daemon = spawn_fake_daemon();
    let mut backend =
        DaemonBackend::connect(daemon.addr, PathBuf::from("my.pid")).expect("connect");
    assert_eq!(backend.pid_file(), Some(std::path::Path::new("my.pid")));
    assert!(backend.is_connected());
    let dbg = format!("{backend:?}");
    assert!(dbg.contains("DaemonBackend"), "{dbg}");
    assert!(dbg.contains(&daemon.addr.to_string()), "{dbg}");
    assert!(dbg.contains("connected: true"), "{dbg}");
    assert!(dbg.contains("my.pid"), "{dbg}");
    daemon.kill_connection();
    let mut saw_closed = false;
    for _ in 0..100 {
        if backend.poll() == BackendEvent::Closed {
            saw_closed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(saw_closed);
    let dbg = format!("{backend:?}");
    assert!(dbg.contains("connected: false"), "{dbg}");
    // status() on a closed backend is an explained error, never a panic.
    let err = backend.status().unwrap_err();
    assert!(err.contains("closed"), "{err}");
}

#[test]
fn halt_panic_failure_latches_closed_once() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        while let Some(line) = scripted_read(&mut reader) {
            if line.starts_with("STATUS") {
                let _ = writeln!(writer, "{{\"status\":\"running\",\"cps\":0.75}}");
                let _ = writer.flush();
            } else if line.starts_with("PANIC") {
                return; // drop socket without replying to PANIC
            }
        }
    });
    let mut backend = connect_ok(addr);
    backend.evaluate("sound(\"bd\")", None).expect("eval");
    assert!(backend.is_playing());
    backend.halt();
    assert!(
        !backend.is_playing(),
        "halt stops locally even when PANIC fails"
    );
    assert_eq!(backend.poll(), BackendEvent::Closed);
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
    assert!(!backend.is_connected());
    // Local tempo still updates; the failed sync keeps polling at Meter.
    backend.set_cps(2.0);
    assert_eq!(backend.cps(), 2.0);
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
    // Local evaluation still works after the connection is gone.
    backend.evaluate("sound(\"bd\")", None).expect("local eval");
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
}

#[test]
fn set_cps_failure_latches_closed_once() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        while let Some(line) = scripted_read(&mut reader) {
            if line.starts_with("STATUS") {
                let _ = writeln!(writer, "{{\"status\":\"running\",\"cps\":0.75}}");
                let _ = writer.flush();
            } else if line.starts_with("SET_CPS") {
                return; // drop socket without replying to SET_CPS
            }
        }
    });
    let mut backend = connect_ok(addr);
    backend.set_cps(1.5);
    assert_eq!(backend.cps(), 1.5);
    assert_eq!(backend.poll(), BackendEvent::Closed);
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
}

#[test]
fn evaluate_syncs_cps_changed_via_engine_mut() {
    let daemon = spawn_fake_daemon();
    let mut backend = connect_ok(daemon.addr);
    assert_eq!(backend.cps(), 0.75);
    backend.engine_mut().unwrap().set_cps(2.0);
    assert_eq!(daemon.count("SET_CPS"), 0, "engine_mut alone sends nothing");
    backend.evaluate("sound(\"bd\")", None).expect("eval");
    assert_eq!(daemon.count("SET_CPS"), 1, "evaluate must sync drifted cps");
    assert!(daemon.logged().iter().any(|c| c == "SET_CPS 2"));
    backend.evaluate("sound(\"bd\")", None).expect("eval2");
    assert_eq!(daemon.count("SET_CPS"), 1);
}

#[test]
fn set_cps_same_and_invalid_send_nothing() {
    let daemon = spawn_fake_daemon();
    let mut backend = connect_ok(daemon.addr);
    backend.set_cps(0.75);
    for bad in [
        0.75f64,
        -1.0,
        0.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        backend.set_cps(bad);
    }
    assert_eq!(backend.cps(), 0.75);
    assert_eq!(daemon.count("SET_CPS"), 0);
}

#[test]
fn poll_unexpected_line_reports_resources_changed() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        while let Some(line) = scripted_read(&mut reader) {
            let reply = daemon_reply_for(&line, "{\"status\":\"running\",\"cps\":0.75}");
            let _ = writeln!(writer, "{reply}");
            let _ = writer.flush();
            if line.starts_with("STATUS") {
                // Delay so the STATUS reply is consumed on its own; the
                // coalesced case is covered by poll's buffered-line check.
                std::thread::sleep(Duration::from_millis(300));
                let _ = writeln!(writer, "{{\"unsolicited\":1}}");
                let _ = writer.flush();
            }
        }
    });
    let mut backend = connect_ok(addr);
    let mut saw_resources = false;
    for _ in 0..200 {
        if backend.poll() == BackendEvent::ResourcesChanged {
            saw_resources = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        saw_resources,
        "unsolicited line must surface as ResourcesChanged"
    );
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
}

#[test]
fn poll_partial_line_then_completion() {
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        while let Some(line) = scripted_read(&mut reader) {
            if line.starts_with("STATUS") {
                let _ = writeln!(writer, "{{\"status\":\"running\",\"cps\":0.75}}");
                let _ = writer.flush();
                let _ = write!(writer, "{{\"part");
                let _ = writer.flush();
                std::thread::sleep(Duration::from_millis(2000));
                let _ = writeln!(writer, "ial\":2}}");
                let _ = writer.flush();
            }
        }
    });
    let mut backend = connect_ok(addr);
    let mut saw_meter = false;
    let mut saw_resources = false;
    for _ in 0..800 {
        match backend.poll() {
            BackendEvent::Meter(0.0, 0.0) => saw_meter = true,
            BackendEvent::ResourcesChanged => {
                saw_resources = true;
                break;
            }
            BackendEvent::Closed => panic!("unexpected Closed"),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(saw_meter, "partial line must poll as Meter first");
    assert!(
        saw_resources,
        "completed line must poll as ResourcesChanged"
    );
}

#[test]
fn daemon_trait_extras_local_engine() {
    let daemon = spawn_fake_daemon();
    let mut backend = connect_ok(daemon.addr);
    // Fresh: viz empty for arc and for a synthetic anchor.
    assert!(backend.viz_haps_in_arc(0.0, 4.0).is_empty());
    let synthetic = InlineVizAnchor {
        id: 999,
        kind: VizKind::Pianoroll,
        anchor_line: 0,
        call_span: ByteSpan::new(0, 10),
    };
    assert!(backend.viz_haps_for_anchor(&synthetic, 0.0, 4.0).is_empty());
    assert!(backend.audio_tap().is_none());
    assert!(backend.engine().is_some());
    // Slider drag is local-only and returns a patch.
    let out = backend
        .evaluate("s(\"bd\").gain(slider(0.5, 0, 1, 0.25))", None)
        .expect("slider eval");
    assert_eq!(out.widgets.len(), 1);
    let patch = backend.drag_slider(out.widgets[0].id, 0.75).expect("patch");
    assert_eq!(patch.clamped_value, 0.75);
    // Note pattern: viz haps in arc and for the pianoroll anchor.
    let out = backend
        .evaluate("note(\"c4 e4\")._pianoroll()", None)
        .expect("note eval");
    assert_eq!(out.inline_viz_anchors.len(), 1);
    let anchor = out.inline_viz_anchors[0].clone();
    assert!(!backend.viz_haps_in_arc(0.0, 2.0).is_empty());
    assert!(!backend.viz_haps_for_anchor(&anchor, 0.0, 2.0).is_empty());
    assert!(backend.viz_haps_in_arc(2.0, 0.0).is_empty());
    assert!(backend.viz_haps_in_arc(f64::NAN, 2.0).is_empty());
    assert!(backend.viz_haps_for_anchor(&anchor, 2.0, 0.0).is_empty());
    // Export through the local engine; invalid cycles error.
    let bytes = backend
        .export_audio_bytes(AudioExportFormat::WavPcm16, 1.0)
        .expect("export");
    assert!(bytes.starts_with(b"RIFF"));
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let err = backend
            .export_audio_bytes(AudioExportFormat::WavPcm16, bad)
            .unwrap_err();
        assert!(
            matches!(err, ReplError::ExportError { .. }),
            "cycles {bad}: {err:?}"
        );
    }
    // Clock guards while playing at seeded cps 0.75.
    let cycle0 = backend.cycle();
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        backend.advance_clock(bad);
        assert_eq!(backend.cycle(), cycle0, "dt {bad} must not advance");
    }
    backend.advance_clock(2.0);
    assert!((backend.cycle() - (cycle0 + 1.5)).abs() < 1e-9);
    // Mute toggles preserve cycle/playing.
    assert!(!backend.engine().unwrap().state.muted);
    backend.toggle_mute();
    assert!(backend.engine().unwrap().state.muted);
    assert!(backend.is_playing());
    backend.toggle_mute();
    assert!(!backend.engine().unwrap().state.muted);
    backend.halt();
    let halted_cycle = backend.cycle();
    backend.advance_clock(5.0);
    assert_eq!(backend.cycle(), halted_cycle);
}

#[test]
fn try_connect_default_none_when_port_free() {
    match TcpListener::bind("127.0.0.1:8765") {
        Ok(listener) => {
            drop(listener);
            assert!(DaemonBackend::try_connect_default().is_none());
        }
        Err(_) => {
            // Something is listening on 8765 here; the None case cannot
            // be exercised in this environment.
        }
    }
}

// ---------------------------------------------------------------------------
// Iteration-2 reachability: push helper, owner error arm, stream
// dispatcher arms, coalesced daemon reads, RST handling
// ---------------------------------------------------------------------------

#[test]
fn push_events_to_none_some_and_ring_full() {
    use silverwave_desktop::audio::push_events_to;
    let ev = TriggerEvent::default_synth(Waveform::Sawtooth, 440.0);
    // No producer: events are dropped, never a panic.
    push_events_to(None, &[ev], 1.0);
    push_events_to(None, &[], 1.0);

    let (mut tx, mut rx) = silverwave_dsp::spsc_ring_buffer::<TriggerEvent>(2);
    push_events_to(Some(&mut tx), &[], 1.5);
    assert!(rx.pop().is_none());
    push_events_to(Some(&mut tx), &[ev, ev], 1.5);
    let first = rx.pop().expect("first event");
    assert_eq!(first.cps, 1.5);
    let second = rx.pop().expect("second event");
    assert_eq!(second.cps, 1.5);
    assert!(rx.pop().is_none());
    // Ring holds two; the third push drops the tail via the full path.
    push_events_to(Some(&mut tx), &[ev, ev, ev], 0.75);
    assert_eq!(rx.pop().expect("queued 1").cps, 0.75);
    assert_eq!(rx.pop().expect("queued 2").cps, 0.75);
    assert!(rx.pop().is_none(), "third event must have been dropped");
}

#[cfg(feature = "audio")]
#[test]
fn deactivate_on_stream_error_clears_active() {
    use silverwave_desktop::audio::deactivate_on_stream_error;
    use std::sync::atomic::{AtomicBool, Ordering};
    let active = AtomicBool::new(true);
    deactivate_on_stream_error(&active);
    assert!(!active.load(Ordering::Relaxed));
}

#[cfg(feature = "audio")]
#[test]
fn run_audio_owner_reports_open_failure() {
    use silverwave_desktop::audio::run_audio_owner;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (_stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    run_audio_owner(ready_tx, stop_rx, || Err("no device here".to_string()));
    match ready_rx.recv() {
        Ok(Err(e)) => assert_eq!(e, "no device here"),
        Ok(Ok(_)) => panic!("expected the open failure to be reported"),
        Err(e) => panic!("ready channel closed early: {e}"),
    }
}

#[cfg(feature = "audio")]
#[test]
fn build_stream_for_format_i16_u16_and_unsupported_arms() {
    use cpal::traits::{DeviceTrait, HostTrait};
    use silverwave_desktop::audio::{StreamParams, build_stream_for_format};
    use silverwave_dsp::{
        AssetMessage, AudioEngine as _, EngineChannels, EngineConfig, OrbitRmsReport,
        SilverWaveAudioEngine, spsc_ring_buffer,
    };
    use std::sync::atomic::AtomicU32;

    let Some(_device_guard) = device_test_guard() else {
        return;
    };
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        return; // headless host: dispatcher arms need a real device
    };
    let Ok(supported) = device.default_output_config() else {
        return;
    };
    let device_rate = supported.config().sample_rate.0;
    let config = supported.config();

    let make_engine = || {
        let (_event_tx, event_rx) = spsc_ring_buffer::<TriggerEvent>(16);
        let (_asset_tx, asset_rx) = spsc_ring_buffer::<AssetMessage>(16);
        let (rms_tx, _rms_rx) = spsc_ring_buffer::<OrbitRmsReport>(16);
        Box::new(SilverWaveAudioEngine::new(
            EngineConfig {
                sample_rate: device_rate.max(1),
                ..EngineConfig::default()
            },
            EngineChannels {
                event_rx,
                asset_rx,
                rms_tx,
            },
        ))
    };
    let make_params = || StreamParams {
        channels: 2,
        device_rate: device_rate.max(1),
        peak_bits: Arc::new(AtomicU32::new(0)),
        rms_bits: Arc::new(AtomicU32::new(0)),
        tap: Arc::new(Mutex::new(RingBufferAudioTap::default())),
        active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };

    // The device config is in its native format, so building typed
    // streams for the other sample types either errors cleanly or
    // (host-dependent) succeeds unplayed; both outcomes exercise the
    // dispatcher arm and the typed builder.
    for fmt in [cpal::SampleFormat::I16, cpal::SampleFormat::U16] {
        match build_stream_for_format(fmt, &device, &config, make_engine(), make_params()) {
            Ok(stream) => {
                // Play briefly so the typed callback actually runs.
                use cpal::traits::StreamTrait;
                let _ = stream.play();
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => assert!(e.contains("cannot build"), "{fmt:?}: {e}"),
        }
    }
    match build_stream_for_format(
        cpal::SampleFormat::I8,
        &device,
        &config,
        make_engine(),
        make_params(),
    ) {
        Ok(_) => panic!("unsupported format I8 must error"),
        Err(err) => assert!(
            err.contains("unsupported default output sample format"),
            "{err}"
        ),
    }
}

fn spawn_coalesced_status_daemon() -> SocketAddr {
    spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        while let Some(line) = scripted_read(&mut reader) {
            if line.starts_with("STATUS") {
                // One write carrying both lines: the client reads them
                // in a single chunk and buffers the second line.
                writer
                    .write_all(b"{\"status\":\"running\",\"cps\":0.75}\n{\"extra\":1}\n")
                    .unwrap();
                writer.flush().unwrap();
            } else {
                let reply = daemon_reply_for(&line, "{\"status\":\"running\",\"cps\":0.75}");
                let _ = writeln!(writer, "{reply}");
                let _ = writer.flush();
            }
        }
    })
}

#[test]
fn status_consumes_coalesced_buffered_line() {
    let mut backend = connect_ok(spawn_coalesced_status_daemon());
    // The over-read second line is buffered; the next STATUS read
    // returns it from the buffer before touching the socket.
    assert_eq!(backend.status().unwrap(), "{\"extra\":1}");
    // The following STATUS goes to the wire and gets the real reply.
    assert!(backend.status().unwrap().contains("\"running\""));
}

#[test]
fn poll_reports_coalesced_buffered_line() {
    let mut backend = connect_ok(spawn_coalesced_status_daemon());
    assert_eq!(backend.poll(), BackendEvent::ResourcesChanged);
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
}

#[test]
fn connect_rst_without_reading_status_is_err() {
    // The daemon never reads the STATUS line and then drops the
    // socket: closing with unread receive data sends an RST.
    let addr = spawn_scripted_daemon(|stream| {
        std::thread::sleep(Duration::from_millis(300));
        drop(stream);
    });
    let err = DaemonBackend::connect(addr, PathBuf::from("unused.pid")).unwrap_err();
    // Depending on timing the failure surfaces as a write error, a
    // read error, or an EOF; every variant names the daemon problem.
    assert!(err.contains("daemon"), "{err}");
}

#[test]
fn write_after_rst_halt_then_poll_closed_once() {
    // STATUS is answered; the SET_CPS line is left unread in the
    // daemon's receive buffer and the socket then drops, sending an
    // RST. The client's next write (PANIC from halt) hits the reset
    // socket, and poll must still latch Closed exactly once.
    let addr = spawn_scripted_daemon(|stream| {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        // Answer STATUS, then drop the socket without reading the
        // client's next command: it stays unread in the receive
        // buffer, so the close sends an RST instead of a FIN.
        let _ = scripted_read(&mut reader);
        let _ = writeln!(writer, "{{\"status\":\"running\",\"cps\":0.75}}");
        let _ = writer.flush();
        std::thread::sleep(Duration::from_millis(300));
    });
    let mut backend = connect_ok(addr);
    backend.set_cps(1.5); // write lands, reply read hits the RST
    backend.halt(); // PANIC write hits the reset socket; must not panic
    assert!(!backend.is_playing());
    assert_eq!(backend.poll(), BackendEvent::Closed);
    assert_eq!(backend.poll(), BackendEvent::Meter(0.0, 0.0));
}
