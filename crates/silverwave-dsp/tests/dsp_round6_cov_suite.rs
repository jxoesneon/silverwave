//! Round-6 coverage closeout for `silverwave-dsp`: the remaining unexecuted
//! `apply_control_value` scalar arms, the invalid-value arms of the op-1 FM
//! ADSR mirrors and indexed FM amount/ratio/matrix keys, the map-level
//! `hpsync`/`wtsync` suppression guards, and the band-pass LFO lane driven
//! only by its absolute-Hz depth (`bpdepthfrequency` with `bpdepth == 0`).

#![forbid(unsafe_code)]

use silverwave_core::{ControlMap, Value};
use silverwave_dsp::{
    AssetMessage, AudioEngine, EngineChannels, EngineConfig, LfoShape, SilverWaveAudioEngine,
    SpscProducer, TriggerEvent, Waveform, apply_control_map, apply_control_value,
    canonical_control_key, spsc_ring_buffer,
};

fn f(x: f64) -> Value {
    Value::Float(x)
}

fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

fn map_of(pairs: &[(&str, Value)]) -> ControlMap {
    let mut m = ControlMap::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v.clone());
    }
    m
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

fn render(ev: TriggerEvent, blocks: usize) -> Vec<f32> {
    let (mut engine, mut tx, _asset_tx) = make_engine();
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

fn energy(samples: &[f32]) -> f32 {
    samples.iter().map(|x| x * x).sum()
}

/// Every scalar `set_f32` arm of `apply_control_value` that no other suite
/// decodes end-to-end (only their canonical spellings were checked before).
#[test]
fn remaining_scalar_control_arms_decode_valid_and_reject_invalid() {
    type Getter = fn(&TriggerEvent) -> f32;
    let cases: [(&str, Getter); 20] = [
        ("hps", |e| e.hps),
        ("hpsustain", |e| e.hps),
        ("hpr", |e| e.hpr),
        ("hprelease", |e| e.hpr),
        ("speed", |e| e.speed),
        ("begin", |e| e.begin),
        ("end", |e| e.end),
        ("penv", |e| e.penv),
        ("pcurve", |e| e.pcurve),
        ("panchor", |e| e.panchor),
        ("spread", |e| e.spread),
        ("dry", |e| e.dry),
        ("leslie", |e| e.leslie),
        ("lrate", |e| e.lrate),
        ("lsize", |e| e.lsize),
        ("crush", |e| e.crush),
        ("stretch", |e| e.stretch),
        ("ringdf", |e| e.ring_mod.ring_slide_hz),
        ("fit", |e| e.fit),
        ("scrub", |e| e.scrub),
    ];
    for (i, (key, get)) in cases.into_iter().enumerate() {
        assert!(canonical_control_key(key).is_some(), "{key} must be known");

        let numeric = 0.125 + i as f32;
        let mut ev = TriggerEvent::default();
        assert!(
            apply_control_value(&mut ev, key, &f(numeric as f64)),
            "{key}"
        );
        assert_eq!(get(&ev), numeric, "{key}: float value");

        // Numeric strings take the same arm through `num`'s string fallback.
        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(&mut ev, key, &s(" 3.5 ")), "{key}");
        assert_eq!(get(&ev), 3.5, "{key}: numeric string value");

        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(&mut ev, key, &Value::Int(7)), "{key}");
        assert_eq!(get(&ev), 7.0, "{key}: int value");

        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("not-a-number"));
        assert_rejected_without_mutation(key, &f(f64::NAN));
        assert_rejected_without_mutation(key, &f(f64::INFINITY));
    }
}

/// Op-1 FM ADSR keys mirror onto `fm_ops[0]` only when the value decodes;
/// an invalid value takes the `ok == false` arm and leaves both untouched.
#[test]
fn op1_fm_adsr_and_env_mirrors_reject_invalid_values() {
    for key in [
        "fmattack",
        "fmatt",
        "fmdecay",
        "fmdec",
        "fmsustain",
        "fmsus",
        "fmrelease",
        "fmrel",
        "fmenv",
        "fme",
    ] {
        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("bogus"));
    }

    // Valid values still mirror (the `ok == true` arm) for contrast.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "fmattack", &f(0.2)));
    assert!(apply_control_value(&mut ev, "fmdecay", &f(0.3)));
    assert!(apply_control_value(&mut ev, "fmsustain", &f(0.4)));
    assert!(apply_control_value(&mut ev, "fmrelease", &f(0.5)));
    assert!(apply_control_value(&mut ev, "fmenv", &f(0.6)));
    assert_eq!((ev.fmattack, ev.fm_ops[0].attack), (0.2, 0.2));
    assert_eq!((ev.fmdecay, ev.fm_ops[0].decay), (0.3, 0.3));
    assert_eq!((ev.fmsustain, ev.fm_ops[0].sustain), (0.4, 0.4));
    assert_eq!((ev.fmrelease, ev.fm_ops[0].release), (0.5, 0.5));
    assert_eq!((ev.fmenv, ev.fm_ops[0].env_amount), (0.6, 0.6));

    // A rejected value after a valid one keeps the earlier decode intact.
    let before = ev;
    assert!(!apply_control_value(&mut ev, "fmsustain", &Value::Null));
    assert!(!apply_control_value(
        &mut ev,
        "fmenv",
        &s("neither-curve-nor-number")
    ));
    assert_eq!(ev, before);
}

/// Indexed FM amount (`fm2..8`/`fmi2..8`), ratio (`fmh2..8`) and matrix
/// (`fmij`/`fmiij`) keys hit their `let ... else { return false }` arms.
#[test]
fn indexed_fm_amount_ratio_and_matrix_reject_invalid_values() {
    for key in [
        "fm2", "fmi3", "fm8", "fmh2", "fmh8", "fm12", "fmi23", "fm88", "fm11",
    ] {
        assert!(canonical_control_key(key).is_some(), "{key} must parse");
        assert_rejected_without_mutation(key, &Value::Null);
        assert_rejected_without_mutation(key, &s("bogus"));
        assert_rejected_without_mutation(key, &f(f64::NAN));
    }

    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "fm2", &f(0.7)));
    assert_eq!(ev.fm_ops[1].level, 0.7);
    assert!(apply_control_value(&mut ev, "fmh3", &f(2.5)));
    assert_eq!(ev.fm_ops[2].ratio, 2.5);
    assert!(apply_control_value(&mut ev, "fmi23", &s("1.25")));
    assert_eq!(ev.fm_matrix[1][2], 1.25);
}

/// `hpsync`/`wtsync` are dropped from a map that also carries the direct
/// rate (`hprate`/`wtrate`), mirroring superdough's `direct ?? sync` rule.
#[test]
fn map_suppresses_hp_and_wt_sync_when_direct_rate_present() {
    let m = map_of(&[
        ("cps", f(2.0)),
        ("hprate", f(3.0)),
        ("hpsync", f(4.0)),
        ("wtrate", f(5.0)),
        ("wtsync", f(6.0)),
    ]);
    let mut ev = TriggerEvent::default();
    // cps + hprate + wtrate; both sync keys are suppressed.
    assert_eq!(apply_control_map(&mut ev, &m), 3);
    assert_eq!(ev.cps, 2.0);
    assert_eq!(ev.mod_hpf_rate, 3.0);
    assert_eq!(ev.wt_rate, 5.0);

    // The canonical long spellings also count as the direct rate.
    let m = map_of(&[
        ("cps", f(2.0)),
        ("mod_hpf_rate", f(1.5)),
        ("hpsync", f(4.0)),
        ("wtsync", f(6.0)),
    ]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 3);
    assert_eq!(ev.mod_hpf_rate, 1.5);
    // Without `wtrate` in the map, `wtsync` converts against cps.
    assert_eq!(ev.wt_rate, 12.0);

    // Without any direct rates both sync keys convert (`cycles * cps`).
    let m = map_of(&[("cps", f(2.0)), ("hpsync", f(4.0)), ("wtsync", f(6.0))]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 3);
    assert_eq!(ev.mod_hpf_rate, 8.0);
    assert_eq!(ev.wt_rate, 12.0);
}

/// The band-pass LFO lane activates from `bpdepthfrequency` alone: with
/// `mod_bp_depth == 0.0` both the activation-time guard and the per-block
/// `local_bp_on` flag must evaluate the depth-frequency operand.
#[test]
fn engine_bp_lane_activates_from_absolute_hz_depth_only() {
    let mut plain = base_event();
    plain.bpf = 900.0;
    plain.bpq = 1.2;
    let plain_out = render(plain, 12);

    let mut hz_only = plain;
    hz_only.mod_bp_rate = 6.0;
    hz_only.mod_bp_depth = 0.0;
    hz_only.mod_bp_depth_freq = 450.0;
    hz_only.mod_bp_dc = 0.0;
    hz_only.mod_bp_shape = LfoShape::Sine;
    hz_only.mod_bp_shape_set = true;
    let hz_out = render(hz_only, 12);
    assert!(energy(&hz_out) > 0.0, "BP Hz-only lane was silent");
    assert!(hz_out.iter().all(|x| x.is_finite()));
    assert_ne!(
        hz_out, plain_out,
        "bpdepthfrequency alone must modulate the BP cutoff"
    );

    // Both depths zero: the guard falls through and the lane stays inert.
    let mut inert = hz_only;
    inert.mod_bp_depth_freq = 0.0;
    assert_eq!(
        render(inert, 12),
        plain_out,
        "zero-depth BP lane must be inert"
    );

    // The same lane decoded from control keys renders identically.
    let mut decoded = plain;
    assert!(apply_control_value(&mut decoded, "bprate", &f(6.0)));
    assert!(apply_control_value(&mut decoded, "bpdepth", &f(0.0)));
    assert!(apply_control_value(&mut decoded, "bpdepthfreq", &f(450.0)));
    assert!(apply_control_value(&mut decoded, "bpdc", &f(0.0)));
    assert!(apply_control_value(&mut decoded, "bpshape", &s("sine")));
    assert_eq!(render(decoded, 12), hz_out);
}
