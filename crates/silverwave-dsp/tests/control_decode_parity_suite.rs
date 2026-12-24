//! Control-surface parity: every Strudel/Tidal/spec alias spelling decodes
//! onto the same `TriggerEvent` DSP parameter as its canonical name.

#![forbid(unsafe_code)]

use silverwave_core::{ControlMap, Value};
use silverwave_dsp::{
    FilterTopology, LfoShape, TriggerEvent, VowelFormant, Waveform, apply_control_map,
    apply_control_value, canonical_control_key, is_known_control_key,
    trigger_event_from_control_map,
};

fn one(key: &str, v: f64) -> TriggerEvent {
    let mut m = ControlMap::new();
    m.insert(key.to_string(), Value::Float(v));
    trigger_event_from_control_map(TriggerEvent::default(), &m)
}

#[test]
fn canonical_table_filter_delay_room() {
    for alias in ["lpf", "cutoff", "ctf", "lp"] {
        assert_eq!(
            canonical_control_key(alias).as_deref(),
            Some("lpf"),
            "{alias}"
        );
    }
    for alias in ["lpq", "resonance"] {
        assert_eq!(
            canonical_control_key(alias).as_deref(),
            Some("lpq"),
            "{alias}"
        );
    }
    for alias in ["hpf", "hcutoff", "hp"] {
        assert_eq!(
            canonical_control_key(alias).as_deref(),
            Some("hpf"),
            "{alias}"
        );
    }
    assert_eq!(canonical_control_key("hresonance").as_deref(), Some("hpq"));
    for alias in ["bpf", "bandf", "bp"] {
        assert_eq!(
            canonical_control_key(alias).as_deref(),
            Some("bpf"),
            "{alias}"
        );
    }
    assert_eq!(canonical_control_key("bandq").as_deref(), Some("bpq"));
    for alias in ["delaytime", "delayt", "dt", "delay_time"] {
        assert_eq!(
            canonical_control_key(alias).as_deref(),
            Some("delay_time"),
            "{alias}"
        );
    }
    for alias in ["delayfeedback", "delayfb", "dfb"] {
        assert_eq!(
            canonical_control_key(alias).as_deref(),
            Some("delay_feedback"),
            "{alias}"
        );
    }
    for alias in ["roomsize", "size", "sz", "rsize"] {
        assert_eq!(
            canonical_control_key(alias).as_deref(),
            Some("size"),
            "{alias}"
        );
    }
    assert_eq!(canonical_control_key("att").as_deref(), Some("attack"));
    assert_eq!(canonical_control_key("o").as_deref(), Some("orbit"));
    assert_eq!(canonical_control_key("dist").as_deref(), Some("distort"));
    assert_eq!(canonical_control_key("legato").as_deref(), Some("clip"));
    assert!(is_known_control_key("cutoff"));
    assert!(!is_known_control_key("definitelynotacontrol"));
    assert_eq!(canonical_control_key("definitelynotacontrol"), None);
}

#[test]
fn aliases_drive_same_fields_as_canonical() {
    // (alias, read field via closure comparing two events is done per-case)
    for alias in ["cutoff", "ctf", "lp"] {
        assert_eq!(one(alias, 1234.0).lpf, one("lpf", 1234.0).lpf, "{alias}");
    }
    assert_eq!(one("resonance", 2.5).lpq, one("lpq", 2.5).lpq);
    assert_eq!(one("hcutoff", 300.0).hpf, one("hpf", 300.0).hpf);
    assert_eq!(one("hp", 300.0).hpf, one("hpf", 300.0).hpf);
    assert_eq!(one("hresonance", 1.5).hpq, one("hpq", 1.5).hpq);
    assert_eq!(one("bandf", 900.0).bpf, one("bpf", 900.0).bpf);
    assert_eq!(one("bandq", 3.0).bpq, one("bpq", 3.0).bpq);
    assert_eq!(one("bp", 900.0).bpf, one("bpf", 900.0).bpf);
    assert_eq!(
        one("delaytime", 0.4).delay_time,
        one("delay_time", 0.4).delay_time
    );
    assert_eq!(one("dt", 0.4).delay_time, one("delaytime", 0.4).delay_time);
    assert_eq!(
        one("delayfb", 0.6).delay_feedback,
        one("delayfeedback", 0.6).delay_feedback
    );
    assert_eq!(
        one("dfb", 0.6).delay_feedback,
        one("delayfeedback", 0.6).delay_feedback
    );
    assert_eq!(one("roomsize", 0.7).size, one("size", 0.7).size);
    assert_eq!(one("sz", 0.7).size, one("size", 0.7).size);
    assert_eq!(one("rsize", 0.7).size, one("size", 0.7).size);
    assert_eq!(one("att", 0.1).attack, one("attack", 0.1).attack);
    assert_eq!(one("dec", 0.1).decay, one("decay", 0.1).decay);
    assert_eq!(one("sus", 0.5).sustain, one("sustain", 0.5).sustain);
    assert_eq!(one("rel", 0.2).release, one("release", 0.2).release);
    assert_eq!(one("legato", 2.0).clip, one("clip", 2.0).clip);
    assert_eq!(one("det", 3.0).detune, one("detune", 3.0).detune);
    assert_eq!(one("v", 5.0).vib, one("vib", 5.0).vib);
    assert_eq!(one("vibrato", 5.0).vib, one("vib", 5.0).vib);
    assert_eq!(one("vmod", 2.0).vibmod, one("vibmod", 2.0).vibmod);
    assert_eq!(one("dist", 0.8).distort, one("distort", 0.8).distort);
    assert_eq!(
        one("trem", 4.0).tremolo_rate,
        one("tremolo", 4.0).tremolo_rate
    );
    assert_eq!(
        one("tremdepth", 0.5).tremolo_depth,
        one("tremolodepth", 0.5).tremolo_depth
    );
    assert_eq!(one("ph", 2.0).phaser, one("phaserrate", 2.0).phaser);
    assert_eq!(
        one("phs", 500.0).phaser_sweep,
        one("phasersweep", 500.0).phaser_sweep
    );
    assert_eq!(
        one("phc", 800.0).phaser_center,
        one("phasercenter", 800.0).phaser_center
    );
    assert_eq!(
        one("phd", 0.4).phaser_depth,
        one("phaserdepth", 0.4).phaser_depth
    );
    assert_eq!(one("lpa", 0.01).lpa, one("lpattack", 0.01).lpa);
    assert_eq!(one("lpe", 1.0).lpenv, one("lpenv", 1.0).lpenv);
    assert_eq!(one("hpa", 0.01).hpa, one("hpattack", 0.01).hpa);
    assert_eq!(one("bpd", 0.05).bpd, one("bpdecay", 0.05).bpd);
    assert_eq!(one("patt", 0.02).pattack, one("pattack", 0.02).pattack);
    assert_eq!(one("o", 3.0).orbit, one("orbit", 3.0).orbit);
    assert_eq!(one("freq", 220.0).freq_hz, one("freq_hz", 220.0).freq_hz);
    assert_eq!(one("delaySend", 0.9).delay, one("delay", 0.9).delay);
    assert_eq!(one("post", 1.5).postgain, one("postgain", 1.5).postgain);
    assert_eq!(one("ring", 0.5).ring_mod.ring_wet, 0.5);
    assert_eq!(one("ringf", 440.0).ring_mod.ring_freq_hz, 440.0);
    assert_eq!(one("duckdepth", 0.7).duck_depth, 0.7);
    assert_eq!(
        one("datt", 0.05).duck_attack,
        one("duckattack", 0.05).duck_attack
    );
    assert_eq!(one("duck", 1.0).duck_targets[0], 1);
    assert_eq!(one("duck", 1.0).duck_count, 1);
}

#[test]
fn chain_of_long_names_decodes() {
    // `.cutoff(x).resonance(y).bandf(z).delaytime(t).room(r).size(s)`
    let mut m = ControlMap::new();
    m.insert("cutoff".into(), Value::Float(1500.0));
    m.insert("resonance".into(), Value::Float(2.0));
    m.insert("bandf".into(), Value::Float(800.0));
    m.insert("bandq".into(), Value::Float(1.2));
    m.insert("delaytime".into(), Value::Float(0.375));
    m.insert("delayfeedback".into(), Value::Float(0.5));
    m.insert("room".into(), Value::Float(0.9));
    m.insert("size".into(), Value::Float(0.65));
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.lpf, 1500.0);
    assert_eq!(ev.lpq, 2.0);
    assert_eq!(ev.bpf, 800.0);
    assert_eq!(ev.bpq, 1.2);
    assert_eq!(ev.delay_time, 0.375);
    assert_eq!(ev.delay_feedback, 0.5);
    assert_eq!(ev.room, 0.9);
    assert_eq!(ev.size, 0.65);
}

#[test]
fn sync_keys_convert_and_direct_keys_win() {
    let mut m = ControlMap::new();
    m.insert("cps".into(), Value::Float(2.0));
    m.insert("delaysync".into(), Value::Float(0.5));
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.delay_time, 0.25); // cycles / cps

    // Direct delaytime present in same map suppresses the synced form.
    m.insert("delaytime".into(), Value::Float(0.3));
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.delay_time, 0.3);

    let mut m2 = ControlMap::new();
    m2.insert("cps".into(), Value::Float(0.5));
    m2.insert("tremolosync".into(), Value::Float(8.0));
    let ev2 = trigger_event_from_control_map(TriggerEvent::default(), &m2);
    assert_eq!(ev2.tremolo_rate, 4.0); // cycles * cps

    let mut m3 = ControlMap::new();
    m3.insert("cps".into(), Value::Float(2.0));
    m3.insert("lpsync".into(), Value::Float(3.0));
    let ev3 = trigger_event_from_control_map(TriggerEvent::default(), &m3);
    assert_eq!(ev3.mod_lpf_rate, 6.0);
}

#[test]
fn multi_value_arrays_expand_positionally() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "cutoff",
        &Value::List(vec![
            Value::Float(1000.0),
            Value::Float(2.5),
            Value::Float(0.75)
        ])
    ));
    assert_eq!(ev.lpf, 1000.0);
    assert_eq!(ev.lpq, 2.5);
    assert_eq!(ev.lpenv, 0.75);

    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "room",
        &Value::List(vec![Value::Float(0.8), Value::Float(0.3)])
    ));
    assert_eq!(ev.room, 0.8);
    assert_eq!(ev.size, 0.3);

    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "delay",
        &Value::List(vec![
            Value::Float(0.5),
            Value::Float(0.25),
            Value::Float(0.4)
        ])
    ));
    assert_eq!(ev.delay, 0.5);
    assert_eq!(ev.delay_time, 0.25);
    assert_eq!(ev.delay_feedback, 0.4);
}

#[test]
fn fm_multi_controls_map_to_slots() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "fm", &Value::Float(4.0)));
    assert_eq!(ev.fm_index, 4.0);
    assert!(apply_control_value(&mut ev, "fmi", &Value::Float(2.0)));
    assert_eq!(ev.fm_index, 2.0);
    assert!(apply_control_value(&mut ev, "fm1", &Value::Float(3.0)));
    assert_eq!(ev.fm_index, 3.0);

    assert!(apply_control_value(&mut ev, "fm3", &Value::Float(6.0)));
    assert_eq!(ev.fm_ops[2].level, 6.0);
    assert!(apply_control_value(&mut ev, "fmi8", &Value::Float(1.0)));
    assert_eq!(ev.fm_ops[7].level, 1.0);

    assert!(apply_control_value(&mut ev, "fmh", &Value::Float(1.5)));
    assert_eq!(ev.fmh, 1.5);
    assert!(apply_control_value(&mut ev, "fmh2", &Value::Float(10.0)));
    assert_eq!(ev.fm_ops[1].ratio, 10.0);

    assert!(apply_control_value(&mut ev, "fm13", &Value::Float(5.0)));
    assert_eq!(ev.fm_matrix[0][2], 5.0);
    assert!(apply_control_value(&mut ev, "fmi32", &Value::Float(2.0)));
    assert_eq!(ev.fm_matrix[2][1], 2.0);
    assert!(apply_control_value(&mut ev, "fm10", &Value::Float(7.0)));
    assert_eq!(ev.fm_index, 7.0);

    assert!(apply_control_value(&mut ev, "fmatt", &Value::Float(0.01)));
    assert_eq!(ev.fmattack, 0.01);
    assert!(apply_control_value(&mut ev, "fmdecay", &Value::Float(0.2)));
    assert_eq!(ev.fmdecay, 0.2);
    assert!(apply_control_value(&mut ev, "fmsus", &Value::Float(0.25)));
    assert_eq!(ev.fmsustain, 0.25);
    assert!(apply_control_value(&mut ev, "fmrel", &Value::Float(0.1)));
    assert_eq!(ev.fmrelease, 0.1);
    assert!(apply_control_value(&mut ev, "fmenv", &Value::Float(0.5)));
    assert_eq!(ev.fmenv, 0.5);

    let mut ev2 = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev2,
        "fmwave2",
        &Value::String("square".into())
    ));
    assert_eq!(ev2.fm_ops[1].waveform, Waveform::Square);

    // Per-operator ADSR for ops 2..=8 lands on `fm_ops[3]` (op 4), leaving
    // the legacy global `fmattack` untouched.
    let mut ev3 = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev3,
        "fmattack4",
        &Value::Float(0.1)
    ));
    assert!(is_known_control_key("fmattack4"));
    assert_eq!(ev3.fm_ops[3].attack, 0.1);
    assert_eq!(ev3.fmattack, TriggerEvent::default().fmattack);
}

#[test]
fn string_valued_controls() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "vowel",
        &Value::String("aa".into())
    ));
    assert_eq!(ev.vowel, VowelFormant::Aa);
    assert!(apply_control_value(
        &mut ev,
        "vowel",
        &Value::String("ø".into())
    ));
    assert_eq!(ev.vowel, VowelFormant::Oe);
    assert!(!apply_control_value(
        &mut ev,
        "vowel",
        &Value::String("zzz".into())
    ));

    assert!(apply_control_value(
        &mut ev,
        "ftype",
        &Value::String("24db".into())
    ));
    assert_eq!(ev.ftype, FilterTopology::Svf24dB);
    assert!(apply_control_value(
        &mut ev,
        "ftype",
        &Value::String("ladder".into())
    ));
    assert_eq!(ev.ftype, FilterTopology::MoogLadder);

    assert!(apply_control_value(
        &mut ev,
        "tremoloshape",
        &Value::String("triangle".into())
    ));
    assert_eq!(ev.tremolo_shape, LfoShape::Tri);
}

#[test]
fn compressor_and_zzfx_bulk_and_individual() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "compressor",
        &Value::String("-20:20:10:0.002:0.02".into())
    ));
    assert!(ev.compressor.enabled);
    assert_eq!(ev.compressor.threshold_db, -20.0);
    assert_eq!(ev.compressor.ratio, 20.0);
    assert_eq!(ev.compressor.knee_db, 10.0);
    assert_eq!(ev.compressor.attack_s, 0.002);
    assert_eq!(ev.compressor.release_s, 0.02);

    let mut ev2 = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev2,
        "compressorRatio",
        &Value::Float(8.0)
    ));
    assert_eq!(ev2.compressor.ratio, 8.0);

    let mut ev3 = TriggerEvent::default();
    assert!(apply_control_value(&mut ev3, "zrand", &Value::Float(0.5)));
    assert_eq!(ev3.zzfx.zrand, 0.5);
    assert!(ev3.zzfx.enabled);

    let mut ev4 = TriggerEvent::default();
    let bulk: Vec<Value> = [0.25, 0.1, 220.0, 0.01]
        .into_iter()
        .map(Value::Float)
        .collect();
    assert!(apply_control_value(&mut ev4, "zzfx", &Value::List(bulk)));
    assert_eq!(ev4.zzfx.gain, 0.25);
    assert_eq!(ev4.zzfx.zrand, 0.1);
    assert_eq!(ev4.zzfx.freq, 220.0);
    assert_eq!(ev4.zzfx.attack, 0.01);
}

#[test]
fn velocity_folds_into_gain_and_unknown_keys_skip() {
    let mut m = ControlMap::new();
    m.insert("gain".into(), Value::Float(0.8));
    m.insert("vel".into(), Value::Float(0.5));
    m.insert("notarealcontrol".into(), Value::Float(1.0));
    let mut ev = TriggerEvent::default();
    let applied = apply_control_map(&mut ev, &m);
    assert_eq!(applied, 2); // gain + velocity fold; unknown key skipped
    assert!((ev.gain - 0.4).abs() < 1e-6);

    let mut ev2 = TriggerEvent::default();
    assert!(!apply_control_value(
        &mut ev2,
        "velocity",
        &Value::Float(0.5)
    ));
}

#[test]
fn int_fields_clamp() {
    assert_eq!(one("orbit", 99.0).orbit, 15);
    assert_eq!(one("n", 7.0).n, 7);
    assert_eq!(one("unison", 99.0).unison, 16);
    assert_eq!(one("cut", 2.0).cut_group, 2);
    assert_eq!(one("coarse", 4.0).coarse, 4);
}
