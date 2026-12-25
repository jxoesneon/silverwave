//! DSP engine remainders: wavetable/warp controls, per-operator FM ADSR +
//! carrier sends, voice-local chorus, HP/BP filter-LFO lanes, tremolo skew,
//! duck onset, distort vol/type, busgain/channels, amp alias, and the
//! SuperDirt primitives that have engine equivalents (`freeze`, `octer`,
//! `transient`). Each group asserts both the decode mapping and that the
//! rendered output is non-silent and actually changes.

#![forbid(unsafe_code)]

use silverwave_core::{ControlMap, Value};
use silverwave_dsp::{
    AssetMessage, AudioEngine, ChorusEffect, DeferredCollector, DistortionMode, DuckSidechainState,
    EngineChannels, EngineConfig, FmEnvCurve, FmMatrixSynthesizer, FmOpParams, LfoShape,
    OctaveUpEffect, SampleBuffer, SampleId, SharedAsset, SilverWaveAudioEngine, SpscProducer,
    TransientShaper, TriggerEvent, VoiceKind, WarpMode, Waveform, WavetableBuffer,
    apply_control_value, canonical_control_key, fm_op_env_value, lfo_shape_value_skewed,
    spsc_ring_buffer, trigger_event_from_control_map,
};

const SR: f32 = 48_000.0;

fn f(x: f64) -> Value {
    Value::Float(x)
}
fn s(x: &str) -> Value {
    Value::String(x.to_string())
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
    let mut ev = TriggerEvent::default_synth(Waveform::Sine, 220.0);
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
        let mut blk = [0.0f32; 512 * 2];
        engine.process_block(&mut blk, 2);
        out.extend_from_slice(&blk);
    }
    out
}

fn render(ev: TriggerEvent, blocks: usize) -> Vec<f32> {
    let (mut e, mut tx, _atx) = make_engine();
    render_blocks(&mut e, &mut tx, ev, blocks)
}

fn energy(buf: &[f32]) -> f32 {
    buf.iter().map(|x| x * x).sum()
}

// ---------------------------------------------------------------------------
// Defaults preserve the historical sound
// ---------------------------------------------------------------------------

#[test]
fn new_fields_have_neutral_defaults() {
    let ev = TriggerEvent::default();
    assert_eq!(ev.wavetable_position, 0.0);
    assert_eq!(ev.wavetable_warp, 0.0);
    assert_eq!(ev.wavetable_warp_mode, WarpMode::None);
    assert_eq!(ev.wt_depth, 0.0);
    assert_eq!(ev.warp_depth, 0.0);
    assert_eq!(ev.fm_carrier, [0.0; 8]);
    assert_eq!(ev.fm_env_curve, FmEnvCurve::Linear);
    assert_eq!(ev.chorus, 0.0);
    assert_eq!(ev.tremolo_skew, 0.5);
    assert_eq!(ev.duck_onset, 0.0);
    assert_eq!(ev.distort_vol, 1.0);
    assert_eq!(ev.distort_type, DistortionMode::SoftClipTanh);
    assert_eq!(ev.bus_gain, 1.0);
    assert_eq!(ev.channels, [1, 2]);
    assert_eq!(ev.fanchor, 0.0);
    assert!(!ev.freeze);
    assert_eq!(ev.octer, 0.0);
    assert_eq!(ev.transient_attack, 0.0);
    assert_eq!(ev.mod_hpf_rate, 0.0);
    assert_eq!(ev.mod_bp_depth, 0.0);
    assert_eq!(ev.mod_lpf_dc, -0.5);
    assert_eq!(ev.mod_lpf_skew, 0.5);
    // Per-operator FM defaults are the neutral constant-1.0 envelope.
    let op = FmOpParams::default();
    assert_eq!(op.attack, 0.0);
    assert_eq!(op.decay, 0.0);
    assert_eq!(op.sustain, 1.0);
    assert_eq!(op.env_amount, 1.0);
    assert_eq!(fm_op_env_value(&op, 0.0, f32::INFINITY), 1.0);
    assert_eq!(fm_op_env_value(&op, 1.0, f32::INFINITY), 1.0);
}

// ---------------------------------------------------------------------------
// 1. Wavetable / warp
// ---------------------------------------------------------------------------

#[test]
fn wavetable_warp_decode() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "wt", &f(0.25)));
    assert_eq!(ev.wavetable_position, 0.25);
    // Upstream alias lands on the same field.
    assert!(apply_control_value(&mut ev, "wavetablePosition", &f(0.5)));
    assert_eq!(ev.wavetable_position, 0.5);
    assert!(apply_control_value(&mut ev, "wtenv", &f(0.4)));
    assert_eq!(ev.wavetable_pos_env, 0.4);
    assert!(apply_control_value(&mut ev, "wtattack", &f(0.1)));
    assert_eq!(ev.wt_attack, 0.1);
    assert!(apply_control_value(&mut ev, "wtdec", &f(0.2)));
    assert_eq!(ev.wt_decay, 0.2);
    assert!(apply_control_value(&mut ev, "wtsus", &f(0.3)));
    assert_eq!(ev.wt_sustain, 0.3);
    assert!(apply_control_value(&mut ev, "wtrel", &f(0.05)));
    assert_eq!(ev.wt_release, 0.05);
    assert!(apply_control_value(&mut ev, "wtrate", &f(2.0)));
    assert_eq!(ev.wt_rate, 2.0);
    assert!(apply_control_value(&mut ev, "wtdepth", &f(0.6)));
    assert_eq!(ev.wt_depth, 0.6);
    assert!(apply_control_value(&mut ev, "wtshape", &s("square")));
    assert_eq!(ev.wt_shape, LfoShape::Square);
    assert!(apply_control_value(&mut ev, "wtdc", &f(0.1)));
    assert_eq!(ev.wt_dc, 0.1);
    assert!(apply_control_value(&mut ev, "wtskew", &f(0.25)));
    assert_eq!(ev.wt_skew, 0.25);
    assert!(apply_control_value(&mut ev, "wtphaserand", &f(0.7)));
    assert_eq!(ev.wavetable_phase_rand, 0.7);

    assert!(apply_control_value(&mut ev, "warp", &f(0.8)));
    assert_eq!(ev.wavetable_warp, 0.8);
    assert!(apply_control_value(&mut ev, "warpenv", &f(0.3)));
    assert_eq!(ev.wavetable_warp_env, 0.3);
    assert!(apply_control_value(&mut ev, "warpatt", &f(0.01)));
    assert_eq!(ev.warp_attack, 0.01);
    assert!(apply_control_value(&mut ev, "warpmode", &s("spin")));
    assert_eq!(ev.wavetable_warp_mode, WarpMode::Spin);
    assert!(apply_control_value(&mut ev, "warpmode", &f(8.0)));
    assert_eq!(ev.wavetable_warp_mode, WarpMode::Fold);
    assert!(!apply_control_value(&mut ev, "warpmode", &s("bogusmode")));

    // Cycle-synced warp rate converts via cps, suppressed by direct rate.
    let mut m = ControlMap::new();
    m.insert("cps".to_string(), f(2.0));
    m.insert("warpsync".to_string(), f(3.0));
    let ev2 = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev2.warp_rate, 6.0);
    let mut m2 = ControlMap::new();
    m2.insert("cps".to_string(), f(2.0));
    m2.insert("warpsync".to_string(), f(3.0));
    m2.insert("warprate".to_string(), f(9.0));
    let ev3 = trigger_event_from_control_map(TriggerEvent::default(), &m2);
    assert_eq!(ev3.warp_rate, 9.0);
    let mut m3 = ControlMap::new();
    m3.insert("cps".to_string(), f(0.5));
    m3.insert("wtsync".to_string(), f(4.0));
    let ev4 = trigger_event_from_control_map(TriggerEvent::default(), &m3);
    assert_eq!(ev4.wt_rate, 2.0);
}

#[test]
fn wavetable_position_and_warp_change_rendered_output() {
    let mut base = base_event();
    base.waveform = Waveform::Sawtooth;
    let plain = render(base, 16);
    assert!(energy(&plain) > 0.0, "plain render must be audible");

    let mut at_start = base;
    at_start.wavetable_position = 0.0;
    at_start.wavetable_warp_mode = WarpMode::None;
    // Position 0 with no warp still routes through the built-in wavetable
    // oscillator only when a wt control is non-default; here position is
    // driven via the field so compare 0 vs 1 directly.
    let mut at_end = base;
    at_end.wavetable_position = 1.0;
    let r_start = render(at_start, 16);
    let r_end = render(at_end, 16);
    assert!(energy(&r_start) > 0.0 && energy(&r_end) > 0.0);
    assert_ne!(r_start, r_end, "wavetable position must change the timbre");

    let mut warped = base;
    warped.wavetable_position = 0.5;
    warped.wavetable_warp = 0.8;
    warped.wavetable_warp_mode = WarpMode::Spin;
    let r_warp = render(warped, 16);
    assert!(energy(&r_warp) > 0.0);
    assert_ne!(r_warp, r_end);
    assert_ne!(r_warp, plain);
}

#[test]
fn loaded_wavetable_buffer_is_scanned() {
    let table: Vec<f32> = (0..256)
        .map(|i| ((i as f32) * core::f32::consts::TAU / 256.0).sin())
        .collect();
    let mk = |pos: f32| {
        let (mut e, mut tx, mut atx) = make_engine();
        let shared: SharedAsset<WavetableBuffer> =
            DeferredCollector::<WavetableBuffer>::new(4).share(WavetableBuffer::new(table.clone()));
        assert!(
            atx.push(AssetMessage::WavetableLoaded {
                id: SampleId(3),
                buffer: shared,
            })
            .is_ok()
        );
        let mut ev = base_event();
        ev.voice_kind = VoiceKind::Wavetable;
        ev.sample_handle = SampleId(3);
        ev.wavetable_position = pos;
        render_blocks(&mut e, &mut tx, ev, 16)
    };
    let r0 = mk(0.0);
    let r1 = mk(1.0);
    assert!(
        energy(&r0) > 0.0 && energy(&r1) > 0.0,
        "wavetable buffer must sound"
    );
    assert_ne!(r0, r1, "position morphs table toward sine");
}

// ---------------------------------------------------------------------------
// 2. Per-operator FM ADSR / env curve / carrier sends
// ---------------------------------------------------------------------------

#[test]
fn fm_env_value_shapes() {
    let op = FmOpParams {
        attack: 0.1,
        decay: 0.1,
        sustain: 0.25,
        ..FmOpParams::default()
    };
    assert_eq!(fm_op_env_value(&op, 0.0, f32::INFINITY), 0.0);
    assert!((fm_op_env_value(&op, 0.05, f32::INFINITY) - 0.5).abs() < 1e-6);
    assert_eq!(fm_op_env_value(&op, 0.1, f32::INFINITY), 1.0);
    assert!((fm_op_env_value(&op, 0.15, f32::INFINITY) - 0.625).abs() < 1e-6);
    assert_eq!(fm_op_env_value(&op, 0.2, f32::INFINITY), 0.25);
    // Release after note-off at 0.2 s, release 0.05 (default op).
    let op2 = FmOpParams {
        release: 0.05,
        ..op
    };
    assert!((fm_op_env_value(&op2, 0.225, 0.2) - 0.125).abs() < 1e-6);
    assert_eq!(fm_op_env_value(&op2, 0.3, 0.2), 0.0);
    // Exp curve is convex: midpoint below linear midpoint.
    let mut op_exp = op;
    op_exp.env_curve = FmEnvCurve::Exp;
    let mid_exp = fm_op_env_value(&op_exp, 0.05, f32::INFINITY);
    assert!(
        mid_exp > 0.0 && mid_exp < 0.1,
        "exp attack midpoint {mid_exp}"
    );
}

#[test]
fn fm_per_operator_decode_and_carrier() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "fmattack2", &f(0.11)));
    assert!(apply_control_value(&mut ev, "fmdecay2", &f(0.22)));
    assert!(apply_control_value(&mut ev, "fmsustain2", &f(0.33)));
    assert!(apply_control_value(&mut ev, "fmrelease2", &f(0.44)));
    assert_eq!(ev.fm_ops[1].attack, 0.11);
    assert_eq!(ev.fm_ops[1].decay, 0.22);
    assert_eq!(ev.fm_ops[1].sustain, 0.33);
    assert_eq!(ev.fm_ops[1].release, 0.44);
    // Numeric fmenv2 is the amount; string fmenv2 is the curve.
    assert!(apply_control_value(&mut ev, "fmenv2", &f(0.5)));
    assert_eq!(ev.fm_ops[1].env_amount, 0.5);
    assert!(apply_control_value(&mut ev, "fmenv2", &s("exp")));
    assert_eq!(ev.fm_ops[1].env_curve, FmEnvCurve::Exp);
    assert!(apply_control_value(&mut ev, "fme", &s("lin")));
    assert_eq!(ev.fm_env_curve, FmEnvCurve::Linear);
    // Global fmenv numeric still lands on the legacy field (and mirrors op1).
    assert!(apply_control_value(&mut ev, "fmenv", &f(0.75)));
    assert_eq!(ev.fmenv, 0.75);
    assert_eq!(ev.fm_ops[0].env_amount, 0.75);
    // Carrier sends fm{i}0 for i>1; fm10 keeps its historical fm_index meaning.
    assert!(apply_control_value(&mut ev, "fm20", &f(1.5)));
    assert_eq!(ev.fm_carrier[1], 1.5);
    assert!(apply_control_value(&mut ev, "fmi80", &f(2.5)));
    assert_eq!(ev.fm_carrier[7], 2.5);
    assert!(apply_control_value(&mut ev, "fm10", &f(3.0)));
    assert_eq!(ev.fm_index, 3.0);
    assert_eq!(
        canonical_control_key("fm20").as_deref(),
        Some("fm_carrier[1]")
    );
}

#[test]
fn fm_operator_env_and_carrier_change_rendered_output() {
    let fm_event = |attack2: f32, carrier: bool| {
        let mut ev = base_event();
        ev.fm_ops[0] = FmOpParams {
            ratio: 1.0,
            level: 1.0,
            ..FmOpParams::default()
        };
        ev.fm_ops[1] = FmOpParams {
            ratio: 2.0,
            level: 0.0,
            attack: attack2,
            ..FmOpParams::default()
        };
        ev.fm_matrix[1][0] = 3.0;
        if carrier {
            ev.fm_carrier[1] = 2.0;
        }
        ev
    };
    let plain = render(fm_event(0.0, false), 24);
    let attacked = render(fm_event(0.5, false), 24);
    assert!(energy(&plain) > 0.0 && energy(&attacked) > 0.0);
    assert_ne!(plain, attacked, "fmattack2 must audibly ramp the modulator");
    let with_carrier = render(fm_event(0.0, true), 24);
    assert!(energy(&with_carrier) > 0.0);
    assert_ne!(plain, with_carrier, "fm20 carrier send must change output");

    // Direct synth: fm_env_val scales the 2-op beta (was hardcoded 1.0).
    let mut a = FmMatrixSynthesizer::default();
    let mut b = FmMatrixSynthesizer::default();
    let ops = [FmOpParams::default(); 8];
    let matrix = [[0.0; 8]; 8];
    let mut diff = 0.0f32;
    let mut ea = 0.0f32;
    for _ in 0..256 {
        let x = a.next_sample(220.0, SR, 5.0, 2.0, 1.0, &ops, &matrix);
        let y = b.next_sample(220.0, SR, 5.0, 2.0, 0.0, &ops, &matrix);
        ea += x * x;
        diff += (x - y).abs();
    }
    assert!(ea > 0.0 && diff > 0.0);
}

// ---------------------------------------------------------------------------
// 3. Chorus
// ---------------------------------------------------------------------------

#[test]
fn chorus_decode_unit_and_render() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "chorus", &f(0.5)));
    assert_eq!(ev.chorus, 0.5);
    assert_eq!(canonical_control_key("chorus").as_deref(), Some("chorus"));

    let mut ch = ChorusEffect::default();
    assert_eq!(ch.process(0.7, 0.0, 0.7, 0.0025, SR), 0.7, "mix 0 bypasses");
    let mut wet_energy = 0.0f32;
    for i in 0..4096 {
        let x = ((i as f32) * 0.01).sin();
        let y = ch.process(x, 0.8, 0.7, 0.0025, SR);
        assert!(y.is_finite());
        wet_energy += y * y;
    }
    assert!(wet_energy > 0.0);

    let plain = render(base_event(), 24);
    let mut ch_ev = base_event();
    ch_ev.waveform = Waveform::Sawtooth;
    ch_ev.chorus = 0.8;
    let chorused = render(ch_ev, 24);
    let mut dry_saw = base_event();
    dry_saw.waveform = Waveform::Sawtooth;
    let dry = render(dry_saw, 24);
    assert!(energy(&chorused) > 0.0);
    assert_ne!(dry, chorused, "chorus modulated delay must change output");
    let _ = plain;
}

// ---------------------------------------------------------------------------
// 4. Filter LFO lanes + misc control keys
// ---------------------------------------------------------------------------

#[test]
fn filter_lane_and_misc_decode() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "hprate", &f(3.0)));
    assert_eq!(ev.mod_hpf_rate, 3.0);
    assert!(apply_control_value(&mut ev, "hpdepth", &f(2.0)));
    assert_eq!(ev.mod_hpf_depth, 2.0);
    assert!(apply_control_value(&mut ev, "hpshape", &s("tri")));
    assert_eq!(ev.mod_hpf_shape, LfoShape::Tri);
    assert!(ev.mod_hpf_shape_set);
    assert!(apply_control_value(&mut ev, "hpdc", &f(0.0)));
    assert_eq!(ev.mod_hpf_dc, 0.0);
    assert!(apply_control_value(&mut ev, "hpskew", &f(0.75)));
    assert_eq!(ev.mod_hpf_skew, 0.75);
    assert!(apply_control_value(&mut ev, "bprate", &f(4.0)));
    assert_eq!(ev.mod_bp_rate, 4.0);
    assert!(apply_control_value(&mut ev, "bpdepthfreq", &f(500.0)));
    assert_eq!(ev.mod_bp_depth_freq, 500.0);
    assert!(apply_control_value(&mut ev, "bpshape", &f(2.0)));
    assert_eq!(ev.mod_bp_shape, LfoShape::Saw);
    assert!(apply_control_value(&mut ev, "lpshape", &s("square")));
    assert_eq!(ev.mod_lpf_shape, LfoShape::Square);
    assert!(ev.mod_lpf_shape_set);
    assert!(apply_control_value(&mut ev, "lpdc", &f(-0.25)));
    assert_eq!(ev.mod_lpf_dc, -0.25);
    assert!(apply_control_value(&mut ev, "lpskew", &f(0.2)));
    assert_eq!(ev.mod_lpf_skew, 0.2);
    assert!(apply_control_value(&mut ev, "lpdepthfrequency", &f(800.0)));
    assert_eq!(ev.mod_lpf_depth_freq, 800.0);

    // Sync keys convert via cps and lose to the direct rate key.
    let mut m = ControlMap::new();
    m.insert("cps".to_string(), f(0.5));
    m.insert("hpsync".to_string(), f(8.0));
    let ev2 = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev2.mod_hpf_rate, 4.0);
    let mut m2 = ControlMap::new();
    m2.insert("cps".to_string(), f(0.5));
    m2.insert("bpsync".to_string(), f(8.0));
    m2.insert("bprate".to_string(), f(1.0));
    let ev3 = trigger_event_from_control_map(TriggerEvent::default(), &m2);
    assert_eq!(ev3.mod_bp_rate, 1.0);

    assert!(apply_control_value(&mut ev, "tremoloskew", &f(0.9)));
    assert_eq!(ev.tremolo_skew, 0.9);
    assert!(apply_control_value(&mut ev, "duckonset", &f(0.003)));
    assert_eq!(ev.duck_onset, 0.003);
    assert!(apply_control_value(&mut ev, "duckons", &f(0.004)));
    assert_eq!(ev.duck_onset, 0.004);
    assert!(apply_control_value(&mut ev, "distortvol", &f(0.8)));
    assert_eq!(ev.distort_vol, 0.8);
    assert!(apply_control_value(&mut ev, "distorttype", &s("fold")));
    assert_eq!(ev.distort_type, DistortionMode::WavefoldSaturate);
    assert!(apply_control_value(&mut ev, "disttype", &f(3.0)));
    assert_eq!(ev.distort_type, DistortionMode::AsymmetricTube);
    assert!(apply_control_value(&mut ev, "fanchor", &f(0.5)));
    assert_eq!(ev.fanchor, 0.5);
    assert!(apply_control_value(&mut ev, "busgain", &f(1.5)));
    assert_eq!(ev.bus_gain, 1.5);
    assert!(apply_control_value(&mut ev, "bgain", &f(0.5)));
    assert_eq!(ev.bus_gain, 0.5);
    assert!(apply_control_value(&mut ev, "amp", &f(0.33)));
    assert_eq!(ev.gain, 0.33, "SuperDirt amp aliases gain");
    // `i` is a tonal degree / IR index upstream, not a sample index: no alias.
    assert_eq!(canonical_control_key("i"), None);
    assert!(apply_control_value(
        &mut ev,
        "channels",
        &Value::List(vec![f(3.0), f(4.0)])
    ));
    assert_eq!(ev.channels, [3, 4]);
    assert!(apply_control_value(&mut ev, "ch", &s("5:6")));
    assert_eq!(ev.channels, [5, 6]);
}

#[test]
fn hp_filter_lane_changes_rendered_output() {
    let mk = |modulated: bool| {
        let mut ev = TriggerEvent::default_synth(Waveform::Sawtooth, 1100.0);
        ev.attack = 0.001;
        ev.decay = 0.01;
        ev.sustain = 1.0;
        ev.duration_samples = 192_000;
        ev.hpf = 1000.0;
        if modulated {
            ev.mod_hpf_rate = 3.0;
            ev.mod_hpf_depth = 4.0;
        }
        render(ev, 32)
    };
    let (plain, modulated) = (mk(false), mk(true));
    assert!(energy(&plain) > 0.0 && energy(&modulated) > 0.0);
    assert_ne!(plain, modulated, "HPF LFO lane must change output");
}

#[test]
fn skewed_lfo_shape_semantics() {
    // Neutral skew reproduces the legacy shapes.
    for shape in [
        LfoShape::Tri,
        LfoShape::Square,
        LfoShape::Sine,
        LfoShape::Saw,
    ] {
        for p in [0.0, 0.25, 0.5, 0.75, 0.9] {
            assert_eq!(
                lfo_shape_value_skewed(shape, p, 0.5),
                silverwave_dsp::lfo_shape_value(shape, p),
                "{shape:?}@{p}"
            );
        }
    }
    // Tri peak moves to the skew; square duty follows skew.
    assert_eq!(lfo_shape_value_skewed(LfoShape::Tri, 0.25, 0.25), 1.0);
    assert_eq!(lfo_shape_value_skewed(LfoShape::Square, 0.8, 0.25), 0.0);
    assert_eq!(lfo_shape_value_skewed(LfoShape::Square, 0.1, 0.25), 1.0);
    // Non-finite skew falls back to the neutral 0.5 skew for every shape.
    for skew in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for shape in [
            LfoShape::Tri,
            LfoShape::Square,
            LfoShape::Sine,
            LfoShape::Saw,
        ] {
            for p in [0.0, 0.25, 0.5, 0.75, 0.9] {
                assert_eq!(
                    lfo_shape_value_skewed(shape, p, skew),
                    lfo_shape_value_skewed(shape, p, 0.5),
                    "{shape:?}@{p} skew={skew}"
                );
            }
        }
    }
}

#[test]
fn duck_onset_delays_the_duck() {
    let mut d = DuckSidechainState::default();
    d.trigger_duck_onset(0.8, 0.1, 0.01, SR); // 480 frames
    for _ in 0..479 {
        assert_eq!(d.next_gain(), 1.0);
    }
    let g = d.next_gain();
    assert!(g < 1.0, "duck must fire after the onset delay, got {g}");
    assert!((g - 0.2).abs() < 1e-6);
    // Zero onset is the historical immediate duck.
    let mut d2 = DuckSidechainState::default();
    d2.trigger_duck_onset(0.8, 0.1, 0.0, SR);
    assert!((d2.next_gain() - 0.2).abs() < 1e-6);

    // A shallow delayed duck maturing while a deeper duck is still
    // recovering must not raise the gain to its (higher) target: the
    // maturity step only ever lowers the gain, then recovery resumes
    // at the shallow duck's precomputed step.
    let mut d3 = DuckSidechainState::default();
    d3.trigger_duck_onset(0.8, 0.1, 0.0, SR);
    for _ in 0..480 {
        d3.next_gain();
    }
    // Gain recovered 480 steps of (1 - 0.2) / 4800 from the 0.2 floor.
    d3.trigger_duck_onset(0.1, 0.1, 0.01, SR); // matures after 480 frames
    for _ in 0..479 {
        d3.next_gain();
    }
    let matured = d3.next_gain();
    assert!(
        (matured - 0.28).abs() < 1e-4,
        "shallow duck must not jump gain to 0.9, got {matured}"
    );
    // Recovery continues at the pending step (0.1 / 4800 per sample).
    let held = d3.next_gain();
    let stepped = d3.next_gain();
    assert!((held - matured).abs() < 1e-7, "{held} vs {matured}");
    assert!(
        (stepped - held - 0.1 / 4800.0).abs() < 1e-6,
        "stepped={stepped} held={held}"
    );
}

// ---------------------------------------------------------------------------
// 5. SuperDirt primitives: freeze / octer / transient
// ---------------------------------------------------------------------------

#[test]
fn superdirt_decode_keys() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "freeze", &f(1.0)));
    assert!(ev.freeze);
    assert!(apply_control_value(&mut ev, "octer", &f(0.6)));
    assert_eq!(ev.octer, 0.6);
    assert!(apply_control_value(&mut ev, "transient", &f(0.7)));
    assert_eq!(ev.transient_attack, 0.7);
    assert!(apply_control_value(&mut ev, "transsustain", &f(-0.4)));
    assert_eq!(ev.transient_sustain, -0.4);
    // Documented non-primitives stay unknown (no fake slots).
    for key in ["fshift", "squiz", "octersub", "octersubsub"] {
        assert_eq!(
            canonical_control_key(key),
            None,
            "{key} must stay unslotted"
        );
    }
}

fn render_sample_voice(freeze: bool) -> Vec<f32> {
    let (mut e, mut tx, mut atx) = make_engine();
    let frames: Vec<f32> = (0..4800)
        .map(|i| ((i as f32) * core::f32::consts::TAU * 220.0 / SR).sin())
        .collect();
    assert!(
        atx.push(AssetMessage::SampleLoaded {
            id: SampleId(5),
            buffer: DeferredCollector::<SampleBuffer>::new(4)
                .share(SampleBuffer::from_mono(frames, 48_000)),
        })
        .is_ok()
    );
    let mut ev = base_event();
    ev.voice_kind = VoiceKind::Sample;
    ev.sample_handle = SampleId(5);
    ev.freeze = freeze;
    render_blocks(&mut e, &mut tx, ev, 20)
}

#[test]
fn freeze_loop_holds_sample_voice() {
    let plain = render_sample_voice(false);
    let frozen = render_sample_voice(true);
    assert!(energy(&plain) > 0.0);
    // Buffer is 4800 frames; the last rendered frames are past its end.
    let tail = |buf: &[f32]| energy(&buf[buf.len() - 1024..]);
    assert_eq!(
        tail(&plain),
        0.0,
        "unfrozen sample voice ends with the buffer"
    );
    assert!(tail(&frozen) > 0.0, "freeze loop-holds the region");
    assert!(energy(&frozen) > energy(&plain));
}

#[test]
fn octer_and_transient_change_rendered_output() {
    // Unit-level: octave-up rectifies; transient shaper bypasses at zero.
    let mut oc = OctaveUpEffect::default();
    assert_eq!(oc.process(0.5, 0.0), 0.5);
    assert!(oc.process(-0.9, 1.0).abs() > 0.5);
    let mut tr = TransientShaper::default();
    assert_eq!(tr.process(0.5, 0.0, 0.0, SR), 0.5);
    // Non-finite samples sanitize to silence rather than leaking NaN/Inf
    // into the output (fresh shaper per sample: envelopes are poisoned).
    for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut tr = TransientShaper::default();
        assert_eq!(tr.process(x, 1.0, -1.0, SR), 0.0, "x={x}");
    }

    let mut saw = base_event();
    saw.waveform = Waveform::Sawtooth;
    let dry = render(saw, 16);

    let mut oct = saw;
    oct.octer = 1.0;
    let r_oct = render(oct, 16);
    assert!(energy(&r_oct) > 0.0);
    assert_ne!(dry, r_oct, "octer must change the signal");

    let mut tr_ev = saw;
    tr_ev.transient_attack = 1.0;
    let r_tr = render(tr_ev, 16);
    assert!(energy(&r_tr) > 0.0);
    assert_ne!(dry, r_tr, "transient shaper must change the signal");
}
