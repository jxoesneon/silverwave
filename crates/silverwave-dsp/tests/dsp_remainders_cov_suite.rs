//! Focused coverage for the remaining DSP additions: every warp transform,
//! wavetable scanning/fallbacks, FM release edges, the new control decode
//! matrices, and activation/per-sample filter and wavetable engine lanes.

#![forbid(unsafe_code)]

use silverwave_core::Value;
use silverwave_dsp::{
    AssetMessage, AudioEngine, DeferredCollector, DistortionMode, EngineChannels, EngineConfig,
    FmEnvCurve, FmOpParams, LfoShape, SampleBuffer, SampleId, SharedAsset, SilverWaveAudioEngine,
    SpscProducer, TriggerEvent, VoiceKind, WarpMode, Waveform, WavetableBuffer,
    WavetableOscillator, apply_control_value, fm_op_env_value, sample_wavetable_table,
    spsc_ring_buffer, warp_phase,
};

const SR: f32 = 48_000.0;
const ALL_WARP_MODES: [(WarpMode, &str); 22] = [
    (WarpMode::None, "none"),
    (WarpMode::Asym, "asym"),
    (WarpMode::Mirror, "mirror"),
    (WarpMode::BendP, "bendp"),
    (WarpMode::BendM, "bendm"),
    (WarpMode::BendMp, "bendmp"),
    (WarpMode::Sync, "sync"),
    (WarpMode::Quant, "quant"),
    (WarpMode::Fold, "fold"),
    (WarpMode::Pwm, "pwm"),
    (WarpMode::Orbit, "orbit"),
    (WarpMode::Spin, "spin"),
    (WarpMode::Chaos, "chaos"),
    (WarpMode::Primes, "primes"),
    (WarpMode::Binary, "binary"),
    (WarpMode::Brownian, "brownian"),
    (WarpMode::Reciprocal, "reciprocal"),
    (WarpMode::Wormhole, "wormhole"),
    (WarpMode::Logistic, "logistic"),
    (WarpMode::Sigmoid, "sigmoid"),
    (WarpMode::Fractal, "fractal"),
    (WarpMode::Flip, "flip"),
];

fn f(x: f64) -> Value {
    Value::Float(x)
}

fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

fn assert_close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 1.0e-5,
        "actual {actual}, expected {expected}"
    );
}

fn assert_rejected_without_mutation(key: &str, value: &Value) {
    let mut ev = TriggerEvent::default();
    let before = ev;
    assert!(
        !apply_control_value(&mut ev, key, value),
        "{key}: {value:?}"
    );
    assert_eq!(ev, before, "{key}: rejected value mutated the event");
}

fn make_engine() -> (
    SilverWaveAudioEngine,
    SpscProducer<TriggerEvent>,
    SpscProducer<AssetMessage>,
) {
    let (event_tx, event_rx) = spsc_ring_buffer::<TriggerEvent>(1024);
    let (asset_tx, asset_rx) = spsc_ring_buffer::<AssetMessage>(64);
    let (rms_tx, rms_rx) = spsc_ring_buffer::<silverwave_dsp::OrbitRmsReport>(256);
    std::mem::forget(rms_rx);
    let engine = SilverWaveAudioEngine::new(
        EngineConfig {
            max_voices: 8,
            num_orbits: 4,
            ..EngineConfig::default()
        },
        EngineChannels {
            event_rx,
            asset_rx,
            rms_tx,
        },
    );
    (engine, event_tx, asset_tx)
}

fn base_event() -> TriggerEvent {
    let mut ev = TriggerEvent::default_synth(Waveform::Sawtooth, 220.0);
    ev.attack = 0.001;
    ev.decay = 0.01;
    ev.sustain = 1.0;
    ev.release = 0.05;
    ev.duration_samples = 96_000;
    ev
}

fn render_blocks(
    engine: &mut SilverWaveAudioEngine,
    tx: &mut SpscProducer<TriggerEvent>,
    ev: TriggerEvent,
    blocks: usize,
) -> Vec<f32> {
    let mut ev = ev;
    ev.trigger_sample = engine.current_sample_frame;
    tx.push(ev).unwrap();
    let mut out = Vec::with_capacity(blocks * 512 * 2);
    for _ in 0..blocks {
        let mut block = [0.0f32; 512 * 2];
        engine.process_block(&mut block, 2);
        out.extend_from_slice(&block);
    }
    out
}

fn render(ev: TriggerEvent, blocks: usize) -> Vec<f32> {
    let (mut engine, mut tx, _asset_tx) = make_engine();
    render_blocks(&mut engine, &mut tx, ev, blocks)
}

fn energy(samples: &[f32]) -> f32 {
    samples.iter().map(|x| x * x).sum()
}

#[test]
fn warp_mode_string_and_code_roundtrips_include_unknowns() {
    for (code, (mode, name)) in ALL_WARP_MODES.iter().enumerate() {
        assert_eq!(WarpMode::from_code(code as i64), Some(*mode), "code {code}");
        assert_eq!(WarpMode::from_str_alias(name), Some(*mode), "name {name}");
        let folded = format!("  {}  ", name.to_ascii_uppercase());
        assert_eq!(WarpMode::from_str_alias(&folded), Some(*mode), "{folded:?}");
    }
    for code in [-1, 22, 99, i64::MIN, i64::MAX] {
        assert_eq!(WarpMode::from_code(code), None, "unknown code {code}");
    }
    for name in ["", "unknown", "asymmetric", "21", " bend p "] {
        assert_eq!(WarpMode::from_str_alias(name), None, "unknown {name:?}");
    }
}

#[test]
fn warp_phase_exercises_every_transform_and_conditional_arm() {
    let p = 0.25;
    let a = 0.5;
    let split = 0.01 + 0.99 * a;
    let asym_lo = 0.5 * p / split;
    assert_close(warp_phase(p, a, WarpMode::Asym), asym_lo);
    let hi = 0.75;
    let asym_hi = 0.5 + 0.5 * (hi - split) / (1.0 - split);
    assert_close(warp_phase(hi, a, WarpMode::Asym), asym_hi);
    for mode in [
        WarpMode::Primes,
        WarpMode::Binary,
        WarpMode::Brownian,
        WarpMode::Fractal,
    ] {
        assert_close(warp_phase(hi, a, mode), asym_hi);
    }
    assert_eq!(warp_phase(hi, a, WarpMode::None), hi);
    assert_eq!(warp_phase(hi, a, WarpMode::Flip), hi);
    assert_close(
        warp_phase(hi, a, WarpMode::Mirror),
        1.0 - (2.0 * asym_hi - 1.0).abs(),
    );
    assert_close(warp_phase(p, a, WarpMode::BendP), p.powf(2.5));
    assert_close(warp_phase(p, a, WarpMode::BendM), p.powf(0.4));
    assert_close(warp_phase(p, 0.25, WarpMode::BendMp), p.powf(2.5));
    assert_close(warp_phase(p, 0.75, WarpMode::BendMp), p.powf(0.4));
    assert_close(
        warp_phase(p, a, WarpMode::Sync),
        (p * 16.0f32.powf(a * a)).fract(),
    );
    let quant_n = 2.0f32.powf(7.0).round();
    assert_close(
        warp_phase(0.3, a, WarpMode::Quant),
        (0.3 * quant_n).floor() / quant_n,
    );
    let fold_k = 1.0 + (7.0 * a).round().max(1.0);
    assert_close(
        warp_phase(0.3, a, WarpMode::Fold),
        ((fold_k * 0.3).fract() - 0.5).abs() * 2.0,
    );
    assert_close(warp_phase(0.25, a, WarpMode::Pwm), 0.25);
    assert_close(warp_phase(0.75, a, WarpMode::Pwm), 0.75);
    assert!(warp_phase(0.2, a, WarpMode::Orbit).is_finite());
    assert!(warp_phase(0.2, a, WarpMode::Spin).is_finite());
    assert!(warp_phase(0.2, a, WarpMode::Chaos).is_finite());
    let g = 2.0 + 4.0 * a;
    assert_close(
        warp_phase(p, a, WarpMode::Reciprocal),
        p * g / (p + (1.0 - p) * g),
    );
    // Wormhole's lower, center, and upper regions are separate arms.
    assert_close(warp_phase(0.1, 0.75, WarpMode::Wormhole), 0.25);
    assert_close(warp_phase(0.5, 0.75, WarpMode::Wormhole), 0.5);
    assert_close(warp_phase(0.9, 0.75, WarpMode::Wormhole), 0.75);
    let mut logistic = 0.2f32;
    for _ in 0..2 {
        logistic = 3.8 * logistic * (1.0 - logistic);
    }
    assert_close(warp_phase(0.2, a, WarpMode::Logistic), logistic);
    let sigmoid = warp_phase(0.2, a, WarpMode::Sigmoid);
    assert!((0.0..=1.0).contains(&sigmoid));
    assert_close(warp_phase(0.8, a, WarpMode::Sigmoid), 1.0 - sigmoid);
    // Public sanitization also covers the negative-phase normalization.
    assert_eq!(warp_phase(-0.25, 0.0, WarpMode::None), 0.75);
    assert_eq!(warp_phase(f32::NAN, f32::NAN, WarpMode::None), 0.0);
}

#[test]
fn fm_envelope_curve_variants_and_zero_length_note_off_release() {
    let linear = FmOpParams {
        attack: 0.1,
        decay: 0.1,
        sustain: 0.25,
        release: 0.1,
        env_curve: FmEnvCurve::Linear,
        ..FmOpParams::default()
    };
    assert_close(fm_op_env_value(&linear, 0.05, f32::INFINITY), 0.5);
    assert_close(fm_op_env_value(&linear, 0.15, f32::INFINITY), 0.625);
    assert_close(fm_op_env_value(&linear, 0.25, 0.2), 0.125);

    let exponential = FmOpParams {
        env_curve: FmEnvCurve::Exp,
        ..linear
    };
    let attack_mid = fm_op_env_value(&exponential, 0.05, f32::INFINITY);
    assert!(attack_mid > 0.0 && attack_mid < 0.5);
    let decay_mid = fm_op_env_value(&exponential, 0.15, f32::INFINITY);
    assert!(decay_mid > 0.625 && decay_mid <= 1.0);
    assert_close(fm_op_env_value(&exponential, 0.25, 0.2), 0.125);

    let no_release = FmOpParams {
        release: 0.0,
        ..exponential
    };
    assert_eq!(fm_op_env_value(&no_release, 0.2, 0.2), 0.0);
    assert_eq!(fm_op_env_value(&no_release, 1.0, 0.2), 0.0);
}

#[test]
fn wavetable_oscillator_scans_morphs_flips_and_renders_every_mode() {
    assert_eq!(sample_wavetable_table(&[], 0.25), 0.0);
    let table = [0.0, 1.0, 0.0, -1.0];
    assert_close(sample_wavetable_table(&table, 0.125), 0.5);
    assert_close(sample_wavetable_table(&table, -0.125), -0.5);

    for (mode, name) in ALL_WARP_MODES {
        let mut builtin = WavetableOscillator::new(0.125);
        let mut loaded = WavetableOscillator::new(0.125);
        let mut builtin_energy = 0.0;
        let mut loaded_energy = 0.0;
        for _ in 0..64 {
            let x = builtin.next_sample(220.0, SR, 0.35, 0.65, mode);
            let y = loaded.next_from_buffer(&table, 220.0, SR, 0.35, 0.65, mode);
            assert!(x.is_finite() && y.is_finite(), "mode {name}");
            builtin_energy += x * x;
            loaded_energy += y * y;
        }
        assert!(builtin_energy > 0.0, "built-in mode {name} was silent");
        assert!(loaded_energy > 0.0, "loaded-table mode {name} was silent");
    }

    // Harmonics at/above Nyquist are skipped rather than folded back.
    let mut ultrasonic = WavetableOscillator::default();
    assert_eq!(
        ultrasonic.next_sample(SR, SR, 1.0, 0.0, WarpMode::None),
        0.0
    );

    // Flip is a caller-side sign inversion below the warp threshold.
    let phase = 0.125;
    let plain = WavetableOscillator::new(phase).next_sample(0.0, SR, 0.0, 1.0, WarpMode::None);
    let flipped = WavetableOscillator::new(phase).next_sample(0.0, SR, 0.0, 1.0, WarpMode::Flip);
    assert_close(flipped, -plain);
    let plain_table =
        WavetableOscillator::new(phase).next_from_buffer(&table, 0.0, SR, 0.0, 1.0, WarpMode::None);
    let flipped_table =
        WavetableOscillator::new(phase).next_from_buffer(&table, 0.0, SR, 0.0, 1.0, WarpMode::Flip);
    assert_close(flipped_table, -plain_table);

    // Position morphs a loaded cycle toward its sine core.
    let raw =
        WavetableOscillator::new(phase).next_from_buffer(&table, 0.0, SR, 0.0, 0.0, WarpMode::None);
    let morphed =
        WavetableOscillator::new(phase).next_from_buffer(&table, 0.0, SR, 1.0, 0.0, WarpMode::None);
    assert_close(raw, sample_wavetable_table(&table, phase));
    assert_close(morphed, (phase * core::f32::consts::TAU).sin());
}

#[test]
fn lfo_shape_and_distortion_decode_value_matrices() {
    let shapes = [
        LfoShape::Sine,
        LfoShape::Tri,
        LfoShape::Saw,
        LfoShape::Square,
    ];
    for (code, shape) in shapes.into_iter().enumerate() {
        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(
            &mut ev,
            "lpshape",
            &Value::Int(code as i64)
        ));
        assert_eq!(ev.mod_lpf_shape, shape);
        assert!(ev.mod_lpf_shape_set);
    }
    for key in ["lpshape", "hpshape", "bpshape", "wtshape", "warpshape"] {
        assert_rejected_without_mutation(key, &f(4.0));
        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("not-a-shape"));
    }

    let distortion_codes = [
        DistortionMode::SoftClipTanh,
        DistortionMode::HardClip,
        DistortionMode::WavefoldSaturate,
        DistortionMode::AsymmetricTube,
    ];
    for (code, mode) in distortion_codes.into_iter().enumerate() {
        for value in [
            Value::Int(code as i64),
            f(code as f64),
            s(&code.to_string()),
        ] {
            let mut ev = TriggerEvent::default();
            assert!(apply_control_value(&mut ev, "distorttype", &value));
            assert_eq!(ev.distort_type, mode, "{value:?}");
        }
    }
    for (name, mode) in [
        ("scurve", DistortionMode::SoftClipTanh),
        ("soft", DistortionMode::SoftClipTanh),
        ("chebyshev", DistortionMode::SoftClipTanh),
        ("cubic", DistortionMode::SoftClipTanh),
        ("hard", DistortionMode::HardClip),
        ("fold", DistortionMode::WavefoldSaturate),
        ("sinefold", DistortionMode::WavefoldSaturate),
        ("diode", DistortionMode::AsymmetricTube),
        ("asym", DistortionMode::AsymmetricTube),
    ] {
        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(&mut ev, "distorttype", &s(name)));
        assert_eq!(ev.distort_type, mode);
    }
    for value in [s("unknown"), f(-1.0), f(4.0), Value::Null] {
        assert_rejected_without_mutation("distorttype", &value);
    }
}

#[test]
fn filter_lane_decode_covers_shapes_sync_and_invalid_values() {
    let mut ev = TriggerEvent {
        cps: 2.0,
        ..TriggerEvent::default()
    };
    assert!(apply_control_value(&mut ev, "hprate", &f(3.0)));
    assert_eq!(ev.mod_hpf_rate, 3.0);
    assert!(apply_control_value(&mut ev, "hpdepth", &f(1.5)));
    assert_eq!(ev.mod_hpf_depth, 1.5);
    assert!(apply_control_value(&mut ev, "hpdepthfrequency", &f(700.0)));
    assert_eq!(ev.mod_hpf_depth_freq, 700.0);
    assert!(apply_control_value(&mut ev, "hpshape", &s("triangle")));
    assert_eq!(ev.mod_hpf_shape, LfoShape::Tri);
    assert!(ev.mod_hpf_shape_set);
    assert!(apply_control_value(&mut ev, "hpdc", &f(0.1)));
    assert_eq!(ev.mod_hpf_dc, 0.1);
    assert!(apply_control_value(&mut ev, "hpskew", &f(0.2)));
    assert_eq!(ev.mod_hpf_skew, 0.2);
    assert!(apply_control_value(&mut ev, "hpsync", &f(4.0)));
    assert_eq!(ev.mod_hpf_rate, 8.0);

    assert!(apply_control_value(&mut ev, "bprate", &f(5.0)));
    assert_eq!(ev.mod_bp_rate, 5.0);
    assert!(apply_control_value(&mut ev, "bpdepth", &f(2.5)));
    assert_eq!(ev.mod_bp_depth, 2.5);
    assert!(apply_control_value(&mut ev, "bpdepthfrequency", &f(900.0)));
    assert_eq!(ev.mod_bp_depth_freq, 900.0);
    assert!(apply_control_value(&mut ev, "bpshape", &Value::Int(2)));
    assert_eq!(ev.mod_bp_shape, LfoShape::Saw);
    assert!(ev.mod_bp_shape_set);
    assert!(apply_control_value(&mut ev, "bpdc", &f(-0.1)));
    assert_eq!(ev.mod_bp_dc, -0.1);
    assert!(apply_control_value(&mut ev, "bpskew", &f(0.8)));
    assert_eq!(ev.mod_bp_skew, 0.8);
    assert!(apply_control_value(&mut ev, "bpsync", &f(3.0)));
    assert_eq!(ev.mod_bp_rate, 6.0);

    for key in [
        "hprate",
        "hpdepth",
        "hpdepthfreq",
        "hpdc",
        "hpskew",
        "hpsync",
        "bprate",
        "bpdepth",
        "bpdepthfreq",
        "bpdc",
        "bpskew",
        "bpsync",
    ] {
        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("bogus"));
    }
}

#[test]
fn wavetable_and_warp_decode_full_valid_and_invalid_matrix() {
    let mut ev = TriggerEvent {
        cps: 2.0,
        ..TriggerEvent::default()
    };
    let scalar_cases = [
        ("wt", 0.11),
        ("wtenv", 0.12),
        ("wtattack", 0.13),
        ("wtdecay", 0.14),
        ("wtsustain", 0.15),
        ("wtrelease", 0.16),
        ("wtrate", 0.17),
        ("wtdepth", 0.18),
        ("wtdc", 0.19),
        ("wtskew", 0.20),
        ("wtphaserand", 0.21),
        ("warp", 0.22),
        ("warpenv", 0.23),
        ("warpattack", 0.24),
        ("warpdecay", 0.25),
        ("warpsustain", 0.26),
        ("warprelease", 0.27),
        ("warprate", 0.28),
        ("warpdepth", 0.29),
        ("warpdc", 0.30),
        ("warpskew", 0.31),
    ];
    for (key, value) in scalar_cases {
        assert!(apply_control_value(&mut ev, key, &f(value)), "{key}");
    }
    assert_eq!(ev.wavetable_position, 0.11);
    assert_eq!(ev.wavetable_pos_env, 0.12);
    assert_eq!(ev.wt_attack, 0.13);
    assert_eq!(ev.wt_decay, 0.14);
    assert_eq!(ev.wt_sustain, 0.15);
    assert_eq!(ev.wt_release, 0.16);
    assert_eq!(ev.wt_rate, 0.17);
    assert_eq!(ev.wt_depth, 0.18);
    assert_eq!(ev.wt_dc, 0.19);
    assert_eq!(ev.wt_skew, 0.20);
    assert_eq!(ev.wavetable_phase_rand, 0.21);
    assert_eq!(ev.wavetable_warp, 0.22);
    assert_eq!(ev.wavetable_warp_env, 0.23);
    assert_eq!(ev.warp_attack, 0.24);
    assert_eq!(ev.warp_decay, 0.25);
    assert_eq!(ev.warp_sustain, 0.26);
    assert_eq!(ev.warp_release, 0.27);
    assert_eq!(ev.warp_rate, 0.28);
    assert_eq!(ev.warp_depth, 0.29);
    assert_eq!(ev.warp_dc, 0.30);
    assert_eq!(ev.warp_skew, 0.31);

    assert!(apply_control_value(&mut ev, "wtshape", &s("square")));
    assert_eq!(ev.wt_shape, LfoShape::Square);
    assert!(apply_control_value(&mut ev, "warpshape", &Value::Int(1)));
    assert_eq!(ev.warp_shape, LfoShape::Tri);
    assert!(apply_control_value(&mut ev, "wtsync", &f(3.0)));
    assert_eq!(ev.wt_rate, 6.0);
    assert!(apply_control_value(&mut ev, "warpsync", &f(4.0)));
    assert_eq!(ev.warp_rate, 8.0);
    assert!(apply_control_value(&mut ev, "warpmode", &s("wormhole")));
    assert_eq!(ev.wavetable_warp_mode, WarpMode::Wormhole);
    assert!(apply_control_value(&mut ev, "warpmode", &Value::Int(19)));
    assert_eq!(ev.wavetable_warp_mode, WarpMode::Sigmoid);

    for (key, _) in scalar_cases {
        assert_rejected_without_mutation(key, &Value::Null);
    }
    for key in ["wtsync", "warpsync"] {
        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("bogus"));
    }
    for value in [Value::Null, s("invalid"), f(-1.0), f(22.0)] {
        assert_rejected_without_mutation("warpmode", &value);
    }
}

#[test]
fn chorus_superdirt_and_channels_decode_valid_and_invalid_values() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "chorus", &f(0.6)));
    assert_eq!(ev.chorus, 0.6);
    assert!(apply_control_value(&mut ev, "freeze", &f(1.0)));
    assert!(ev.freeze);
    assert!(apply_control_value(&mut ev, "freeze", &Value::Int(0)));
    assert!(!ev.freeze);
    assert!(apply_control_value(&mut ev, "octer", &f(0.7)));
    assert_eq!(ev.octer, 0.7);
    assert!(apply_control_value(&mut ev, "transient", &f(0.8)));
    assert_eq!(ev.transient_attack, 0.8);
    assert!(apply_control_value(&mut ev, "transsustain", &f(-0.4)));
    assert_eq!(ev.transient_sustain, -0.4);
    for key in ["chorus", "freeze", "octer", "transient", "transsustain"] {
        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("bogus"));
    }

    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "channels",
        &Value::List(vec![Value::Int(3), Value::Int(4)])
    ));
    assert_eq!(ev.channels, [3, 4]);
    assert!(apply_control_value(&mut ev, "channels", &s("5:6")));
    assert_eq!(ev.channels, [5, 6]);
    for value in [
        Value::List(vec![]),
        Value::List(vec![Value::Int(1)]),
        Value::List(vec![Value::Int(1), s("bad")]),
        s("7"),
        s("bad:value"),
        Value::Null,
    ] {
        assert_rejected_without_mutation("channels", &value);
    }
}

#[test]
fn fm_curve_and_indexed_operator_decode_reject_invalid_values() {
    for (key, curve) in [
        ("fmenv", FmEnvCurve::Exp),
        ("fmenv", FmEnvCurve::Linear),
        ("fmenv2", FmEnvCurve::Exp),
        ("fmenv2", FmEnvCurve::Linear),
    ] {
        let name = match (key, curve) {
            (_, FmEnvCurve::Exp) => "exponential",
            (_, FmEnvCurve::Linear) => "linear",
        };
        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(&mut ev, key, &s(name)));
        if key == "fmenv" {
            assert_eq!(ev.fm_env_curve, curve);
            assert_eq!(ev.fm_ops[0].env_curve, curve);
        } else {
            assert_eq!(ev.fm_ops[1].env_curve, curve);
        }
    }
    for key in [
        "fmattack2",
        "fmdecay2",
        "fmsustain2",
        "fmrelease2",
        "fmenv2",
        "fm20",
    ] {
        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("bogus"));
    }
}

#[test]
fn engine_filter_lanes_cover_activation_and_absolute_hz_modulation() {
    let plain = render(base_event(), 12);

    let mut lp = base_event();
    lp.lpf = 1_200.0;
    lp.mod_lpf_rate = 4.0;
    lp.mod_lpf_depth_freq = 800.0;
    lp.mod_lpf_dc = 0.0;
    lp.mod_lpf_shape = LfoShape::Saw;
    lp.mod_lpf_shape_set = true;
    let lp_out = render(lp, 12);

    let mut hp = base_event();
    hp.hpf = 500.0;
    hp.mod_hpf_rate = 5.0;
    hp.mod_hpf_depth_freq = 350.0;
    hp.mod_hpf_dc = 0.0;
    hp.mod_hpf_shape = LfoShape::Tri;
    hp.mod_hpf_shape_set = true;
    let hp_out = render(hp, 12);

    let mut bp = base_event();
    bp.bpf = 900.0;
    bp.bpq = 1.2;
    bp.mod_bp_rate = 6.0;
    bp.mod_bp_depth = 2.0;
    bp.mod_bp_depth_freq = 450.0;
    bp.mod_bp_dc = 0.0;
    bp.mod_bp_shape = LfoShape::Square;
    bp.mod_bp_shape_set = true;
    bp.mod_bp_skew = 0.75;
    let bp_out = render(bp, 12);

    for (name, output) in [("LP", lp_out), ("HP", hp_out), ("BP", bp_out)] {
        assert!(energy(&output) > 0.0, "{name} lane was silent");
        assert!(
            output.iter().all(|x| x.is_finite()),
            "{name} lane was not finite"
        );
        assert_ne!(output, plain, "{name} modulation did not affect rendering");
    }
}

#[test]
fn engine_wavetable_phase_reset_and_position_warp_lfos_render() {
    let mut modulated = base_event();
    modulated.wavetable_position = 0.2;
    modulated.wavetable_pos_env = 0.15;
    modulated.wavetable_phase_rand = 1.0;
    modulated.wt_rate = 80.0;
    modulated.wt_depth = 0.4;
    modulated.wt_shape = LfoShape::Tri;
    modulated.wt_dc = 0.05;
    modulated.wt_skew = 0.25;
    modulated.wavetable_warp = 0.2;
    modulated.wavetable_warp_env = 0.1;
    modulated.wavetable_warp_mode = WarpMode::Mirror;
    modulated.warp_rate = 70.0;
    modulated.warp_depth = 0.3;
    modulated.warp_shape = LfoShape::Saw;
    modulated.warp_dc = 0.1;
    modulated.warp_skew = 0.75;

    let randomized = render(modulated, 16);
    assert!(energy(&randomized) > 0.0);
    assert!(randomized.iter().all(|x| x.is_finite()));
    assert_eq!(
        randomized,
        render(modulated, 16),
        "phase reset must be deterministic"
    );

    let mut fixed = modulated;
    fixed.wavetable_phase_rand = 0.0;
    let fixed_out = render(fixed, 16);
    assert!(energy(&fixed_out) > 0.0);
    assert_ne!(
        randomized, fixed_out,
        "wtphaserand did not alter the initial phase"
    );

    let mut no_lfos = fixed;
    no_lfos.wt_depth = 0.0;
    no_lfos.warp_depth = 0.0;
    assert_ne!(
        fixed_out,
        render(no_lfos, 16),
        "wt/warp LFOs were inaudible"
    );
}

#[test]
fn engine_routes_every_warp_mode_through_the_synth_renderer() {
    for (mode, name) in ALL_WARP_MODES {
        let mut ev = base_event();
        ev.wavetable_position = 0.25;
        ev.wavetable_warp = 0.65;
        ev.wavetable_warp_mode = mode;
        let output = render(ev, 3);
        assert!(energy(&output) > 0.0, "engine mode {name} was silent");
        assert!(
            output.iter().all(|x| x.is_finite()),
            "engine mode {name} generated a non-finite sample"
        );
    }
}

#[test]
fn engine_wavetable_loaded_table_sample_fallback_and_missing_asset() {
    let table: Vec<f32> = (0..128)
        .map(|i| (i as f32 * core::f32::consts::TAU / 128.0).sin())
        .collect();
    let render_loaded = |position: f32| {
        let (mut engine, mut tx, mut asset_tx) = make_engine();
        let shared: SharedAsset<WavetableBuffer> =
            DeferredCollector::<WavetableBuffer>::new(4).share(WavetableBuffer::new(table.clone()));
        assert!(
            asset_tx
                .push(AssetMessage::WavetableLoaded {
                    id: SampleId(7),
                    buffer: shared,
                })
                .is_ok()
        );
        let mut ev = base_event();
        ev.voice_kind = VoiceKind::Wavetable;
        ev.sample_handle = SampleId(7);
        ev.wavetable_position = position;
        render_blocks(&mut engine, &mut tx, ev, 4)
    };
    let raw = render_loaded(0.0);
    let morphed = render_loaded(1.0);
    assert!(energy(&raw) > 0.0 && energy(&morphed) > 0.0);
    assert_ne!(raw, morphed, "loaded-table position morph was inert");

    let (mut engine, mut tx, mut asset_tx) = make_engine();
    assert!(
        asset_tx
            .push(AssetMessage::SampleLoaded {
                id: SampleId(8),
                buffer: DeferredCollector::<SampleBuffer>::new(4)
                    .share(SampleBuffer::from_mono(vec![0.5; 64], SR as u32,)),
            })
            .is_ok()
    );
    let mut fallback = base_event();
    fallback.voice_kind = VoiceKind::Wavetable;
    fallback.sample_handle = SampleId(8);
    let output = render_blocks(&mut engine, &mut tx, fallback, 2);
    assert!(
        energy(&output[..128]) > 0.0,
        "sample fallback did not start"
    );
    assert!(
        energy(&output[512..]) > 0.0,
        "wavetable fallback must loop its sample"
    );
    // engine.rs:1864 (`finished` in the wavetable sample fallback) is not
    // publicly reachable: SampleVoicePlayer::from_trigger enables looping for
    // every VoiceKind::Wavetable loop mode, so `finished` cannot become true.

    let mut missing = base_event();
    missing.voice_kind = VoiceKind::Wavetable;
    missing.sample_handle = SampleId(99);
    assert_eq!(
        energy(&render(missing, 2)),
        0.0,
        "missing assets must stay silent"
    );
}
