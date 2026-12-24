//! Coverage suite for `control_decode` branches not exercised by
//! `control_decode_parity_suite`: FM canonical names / invalid FM suffixes,
//! waveform + LFO-shape + filter-topology parsing, int clamping and `None`
//! rejection, sync/`lock`/`loop`, duck targets, zzfx individual + bulk shape
//! codes, compressor scalar/list forms, list fallbacks, and map-level
//! sync precedence / velocity folding.

#![forbid(unsafe_code)]

use silverwave_core::{ControlMap, Value};
use silverwave_dsp::{
    FilterTopology, LfoShape, LoopMode, TriggerEvent, VowelFormant, Waveform, ZzfxShape,
    apply_control_map, apply_control_value, canonical_control_key, is_known_control_key,
    trigger_event_from_control_map,
};

fn f(v: f64) -> Value {
    Value::Float(v)
}

fn s(v: &str) -> Value {
    Value::String(v.to_string())
}

fn list(items: Vec<Value>) -> Value {
    Value::List(items)
}

fn map_of(pairs: &[(&str, Value)]) -> ControlMap {
    let mut m = ControlMap::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v.clone());
    }
    m
}

// ---------------------------------------------------------------------------
// FM canonical names: every FmParsed variant (lines 205-220)
// ---------------------------------------------------------------------------

#[test]
fn fm_canonical_all_variants() {
    let cases: &[(&str, &str)] = &[
        ("fm", "fm_index"),
        ("fmi", "fm_index"),
        ("fm1", "fm_index"),
        ("fmi1", "fm_index"),
        ("fm10", "fm_index"),
        ("fmi10", "fm_index"),
        ("fm2", "fm_ops[1].level"),
        ("fm8", "fm_ops[7].level"),
        ("fmi3", "fm_ops[2].level"),
        ("fmh", "fmh"),
        ("fmh1", "fmh"),
        ("fmh2", "fm_ops[1].ratio"),
        ("fmh8", "fm_ops[7].ratio"),
        ("fmwave", "fm_ops[0].waveform"),
        ("fmwave1", "fm_ops[0].waveform"),
        ("fmwave2", "fm_ops[1].waveform"),
        ("fmwave8", "fm_ops[7].waveform"),
        ("fmattack", "fmattack"),
        ("fmatt", "fmattack"),
        ("fmattack1", "fmattack"),
        ("fmatt1", "fmattack"),
        ("fmattack2", "fmattack_ops[1]"),
        ("fmatt8", "fmattack_ops[7]"),
        ("fmdecay", "fmdecay"),
        ("fmdec", "fmdecay"),
        ("fmdecay1", "fmdecay"),
        ("fmdecay3", "fmdecay_ops[2]"),
        ("fmsustain", "fmsustain"),
        ("fmsus", "fmsustain"),
        ("fmsustain1", "fmsustain"),
        ("fmsustain4", "fmsustain_ops[3]"),
        ("fmrelease", "fmrelease"),
        ("fmrel", "fmrelease"),
        ("fmrelease1", "fmrelease"),
        ("fmrelease5", "fmrelease_ops[4]"),
        ("fmenv", "fmenv"),
        ("fme", "fmenv"),
        ("fmenv1", "fmenv"),
        ("fme1", "fmenv"),
        ("fmenv6", "fmenv_ops[5]"),
        ("fme8", "fmenv_ops[7]"),
        ("fm13", "fm_matrix[0][2]"),
        ("fmi32", "fm_matrix[2][1]"),
        ("fm88", "fm_matrix[7][7]"),
        ("fmi11", "fm_matrix[0][0]"),
        ("fm11", "fm_matrix[0][0]"),
    ];
    for (key, want) in cases {
        assert_eq!(
            canonical_control_key(key).as_deref(),
            Some(*want),
            "canonical({key})"
        );
        assert!(is_known_control_key(key), "known({key})");
    }
}

#[test]
fn fm_canonical_apply_slots_match_names() {
    // Indexed amount / ratio / wave slots actually written by apply.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "fm2", &f(3.5)));
    assert_eq!(ev.fm_ops[1].level, 3.5);
    assert!(apply_control_value(&mut ev, "fmi8", &f(1.25)));
    assert_eq!(ev.fm_ops[7].level, 1.25);
    assert!(apply_control_value(&mut ev, "fmh8", &f(7.5)));
    assert_eq!(ev.fm_ops[7].ratio, 7.5);
    assert!(apply_control_value(&mut ev, "fm11", &f(9.0)));
    assert_eq!(ev.fm_matrix[0][0], 9.0);
    assert!(apply_control_value(&mut ev, "fm88", &f(4.0)));
    assert_eq!(ev.fm_matrix[7][7], 4.0);
    // Global (op 1) ADSR aliases all land on the global fields.
    assert!(apply_control_value(&mut ev, "fmatt1", &f(0.125)));
    assert_eq!(ev.fmattack, 0.125);
    assert!(apply_control_value(&mut ev, "fmdec1", &f(0.25)));
    assert_eq!(ev.fmdecay, 0.25);
    assert!(apply_control_value(&mut ev, "fmsus1", &f(0.375)));
    assert_eq!(ev.fmsustain, 0.375);
    assert!(apply_control_value(&mut ev, "fmrel1", &f(0.5)));
    assert_eq!(ev.fmrelease, 0.5);
    assert!(apply_control_value(&mut ev, "fme1", &f(0.625)));
    assert_eq!(ev.fmenv, 0.625);
    // Per-operator ADSR/env (ops 2..=8) lands on the `FmOpParams` slots.
    let mut ev2 = TriggerEvent::default();
    assert!(apply_control_value(&mut ev2, "fmattack2", &f(0.11)));
    assert_eq!(ev2.fm_ops[1].attack, 0.11);
    assert!(apply_control_value(&mut ev2, "fmdecay3", &f(0.22)));
    assert_eq!(ev2.fm_ops[2].decay, 0.22);
    assert!(apply_control_value(&mut ev2, "fmsustain4", &f(0.33)));
    assert_eq!(ev2.fm_ops[3].sustain, 0.33);
    assert!(apply_control_value(&mut ev2, "fmrelease5", &f(0.44)));
    assert_eq!(ev2.fm_ops[4].release, 0.44);
    assert!(apply_control_value(&mut ev2, "fmenv6", &f(0.55)));
    assert_eq!(ev2.fm_ops[5].env_amount, 0.55);
}

// ---------------------------------------------------------------------------
// FM invalid suffixes / invalid matrix indices (lines 234-235, 251-252, 273)
// ---------------------------------------------------------------------------

#[test]
fn fm_invalid_suffixes_are_unknown_and_rejected() {
    // Single digit outside 1..=8, zero, multi-char and non-digit suffixes
    // fall through fm_op_suffix (None) and every prefix group.
    let cases = [
        "fm9",
        "fm0",
        "fmh9",
        "fmh0",
        "fmwave9",
        "fmwave0",
        "fmattack9",
        "fmdecay0",
        "fmsus9",
        "fmrel0",
        "fmenv9",
        "fme9",
        "fmattack99",
        "fmenvxx",
        "fmh2x",
        "fm1x",
        "fmwave10x",
    ];
    for key in cases {
        assert_eq!(canonical_control_key(key), None, "{key}");
        assert!(!is_known_control_key(key), "{key}");
        let mut ev = TriggerEvent::default();
        assert!(!apply_control_value(&mut ev, key, &f(1.0)), "{key}");
    }
    // Untouched slots after a rejected indexed key.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "fm9", &f(5.0)));
    assert_eq!(ev.fm_index, 0.0);
    assert!(!apply_control_value(&mut ev, "fmwave9", &s("square")));
    assert_eq!(ev.fm_ops[0].waveform, Waveform::Sine);
}

#[test]
fn fm_invalid_matrix_indices_are_rejected_early() {
    // Two-digit matrix form with either index outside 1..=8 (and not the
    // fm10/fmi10 carrier fallback) returns None from parse_fm_key directly.
    for key in [
        "fm00", "fm19", "fm09", "fm90", "fm99", "fmi00", "fmi19", "fmi90", "fmi09",
    ] {
        assert_eq!(canonical_control_key(key), None, "{key}");
        let mut ev = TriggerEvent::default();
        assert!(!apply_control_value(&mut ev, key, &f(5.0)), "{key}");
        assert_eq!(ev.fm_matrix, [[0.0; 8]; 8], "{key}");
    }
}

// ---------------------------------------------------------------------------
// Waveform parsing: strings (285-291) and numeric codes (631-641, 647)
// ---------------------------------------------------------------------------

#[test]
fn waveform_string_names_all() {
    let cases: &[(&str, Waveform)] = &[
        ("sine", Waveform::Sine),
        ("sawtooth", Waveform::Sawtooth),
        ("saw", Waveform::Sawtooth),
        ("square", Waveform::Square),
        ("triangle", Waveform::Triangle),
        ("tri", Waveform::Triangle),
        (" Triangle ", Waveform::Triangle),
        ("TRIANGLE", Waveform::Triangle),
        ("supersaw", Waveform::Supersaw),
        ("SUPERSAW", Waveform::Supersaw),
        ("whitenoise", Waveform::WhiteNoise),
        ("white", Waveform::WhiteNoise),
        ("noise", Waveform::WhiteNoise),
        ("WhiteNoise", Waveform::WhiteNoise),
        ("pinknoise", Waveform::PinkNoise),
        ("pink", Waveform::PinkNoise),
        ("brownnoise", Waveform::BrownNoise),
        ("brown", Waveform::BrownNoise),
        ("crackle", Waveform::Crackle),
    ];
    for (name, want) in cases {
        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(&mut ev, "fmwave3", &s(name)), "{name}");
        assert_eq!(ev.fm_ops[2].waveform, *want, "{name}");
    }
    // Unknown / empty strings: parse_waveform None -> int fallback None.
    for name in ["boguswave", "", "sawtoothh", "triangl"] {
        let mut ev = TriggerEvent::default();
        assert!(
            !apply_control_value(&mut ev, "fmwave2", &s(name)),
            "{name:?}"
        );
        assert_eq!(ev.fm_ops[1].waveform, Waveform::Sine, "{name:?}");
    }
}

#[test]
fn waveform_numeric_codes_all() {
    let want = [
        Waveform::Sine,
        Waveform::Sawtooth,
        Waveform::Square,
        Waveform::Triangle,
        Waveform::Supersaw,
        Waveform::WhiteNoise,
        Waveform::PinkNoise,
        Waveform::BrownNoise,
        Waveform::Crackle,
    ];
    for (code, wave) in want.iter().enumerate() {
        let mut ev = TriggerEvent::default();
        assert!(
            apply_control_value(&mut ev, "fmwave", &f(code as f64)),
            "{code}"
        );
        assert_eq!(ev.fm_ops[0].waveform, *wave, "{code}");
        let mut ev = TriggerEvent::default();
        assert!(
            apply_control_value(&mut ev, "fmwave4", &Value::Int(code as i64)),
            "int {code}"
        );
        assert_eq!(ev.fm_ops[3].waveform, *wave, "int {code}");
    }
    // Numeric strings go through the int fallback (parse_waveform fails first).
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "fmwave", &s("3")));
    assert_eq!(ev.fm_ops[0].waveform, Waveform::Triangle);
    assert!(apply_control_value(&mut ev, "fmwave", &s("8")));
    assert_eq!(ev.fm_ops[0].waveform, Waveform::Crackle);
    // Out-of-range codes and Null reject.
    for v in [f(9.0), f(-1.0), f(99.0), Value::Int(10), Value::Null] {
        let mut ev = TriggerEvent::default();
        ev.fm_ops[0].waveform = Waveform::Square;
        assert!(!apply_control_value(&mut ev, "fmwave", &v), "{v:?}");
        assert_eq!(ev.fm_ops[0].waveform, Waveform::Square, "{v:?}");
    }
}

// ---------------------------------------------------------------------------
// LFO shape parsing (299-301, 480-497) and filter topology (311, 313-317)
// ---------------------------------------------------------------------------

#[test]
fn lfo_shape_strings() {
    let cases: &[(&str, LfoShape)] = &[
        ("sine", LfoShape::Sine),
        ("tri", LfoShape::Tri),
        ("triangle", LfoShape::Tri),
        ("saw", LfoShape::Saw),
        ("sawtooth", LfoShape::Saw),
        (" SAWTOOTH ", LfoShape::Saw),
        ("square", LfoShape::Square),
    ];
    for (name, want) in cases {
        let mut ev = TriggerEvent::default();
        assert!(
            apply_control_value(&mut ev, "tremoloshape", &s(name)),
            "{name}"
        );
        assert_eq!(ev.tremolo_shape, *want, "{name}");
    }
    // Aliases reach the same field.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "tremshape", &s("square")));
    assert_eq!(ev.tremolo_shape, LfoShape::Square);
    assert!(apply_control_value(&mut ev, "tremolo_shape", &s("saw")));
    assert_eq!(ev.tremolo_shape, LfoShape::Saw);
    // Unknown string: parse_lfo_shape None, int fallback None -> reject.
    let mut ev = TriggerEvent {
        tremolo_shape: LfoShape::Tri,
        ..TriggerEvent::default()
    };
    assert!(!apply_control_value(&mut ev, "tremoloshape", &s("bogus")));
    assert_eq!(ev.tremolo_shape, LfoShape::Tri);
    assert!(!apply_control_value(&mut ev, "tremoloshape", &Value::Null));
    assert_eq!(ev.tremolo_shape, LfoShape::Tri);
}

#[test]
fn lfo_shape_numeric_codes() {
    let cases: &[(Value, LfoShape)] = &[
        (f(0.0), LfoShape::Sine),
        (f(1.0), LfoShape::Tri),
        (f(2.0), LfoShape::Saw),
        (f(3.0), LfoShape::Square),
        (Value::Int(2), LfoShape::Saw),
        (Value::Int(0), LfoShape::Sine),
        // Numeric string: as_str path fails shape parse, int fallback succeeds.
        (s("2"), LfoShape::Saw),
        (s("3"), LfoShape::Square),
    ];
    for (v, want) in cases {
        let mut ev = TriggerEvent {
            tremolo_shape: LfoShape::Sine,
            ..TriggerEvent::default()
        };
        assert!(apply_control_value(&mut ev, "tremoloshape", v), "{v:?}");
        assert_eq!(ev.tremolo_shape, *want, "{v:?}");
    }
    for v in [f(4.0), f(-1.0), f(99.0), Value::Int(-2)] {
        let mut ev = TriggerEvent {
            tremolo_shape: LfoShape::Square,
            ..TriggerEvent::default()
        };
        assert!(!apply_control_value(&mut ev, "tremoloshape", &v), "{v:?}");
        assert_eq!(ev.tremolo_shape, LfoShape::Square, "{v:?}");
    }
}

#[test]
fn filter_topology_strings() {
    let cases: &[(&str, FilterTopology)] = &[
        ("12db", FilterTopology::Svf12dB),
        ("12", FilterTopology::Svf12dB),
        ("24db", FilterTopology::Svf24dB),
        ("24", FilterTopology::Svf24dB),
        ("ladder", FilterTopology::MoogLadder),
        ("moog", FilterTopology::MoogLadder),
        (" LADDER ", FilterTopology::MoogLadder),
        ("24DB", FilterTopology::Svf24dB),
    ];
    for (name, want) in cases {
        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(&mut ev, "ftype", &s(name)), "{name}");
        assert_eq!(ev.ftype, *want, "{name}");
    }
    // Unknown strings reject (line 311). Note "1"/"2" as *strings* reject:
    // they hit the string arm, never the numeric arm.
    for name in ["bogus", "1", "2", "99db", "", "moogg"] {
        let mut ev = TriggerEvent {
            ftype: FilterTopology::MoogLadder,
            ..TriggerEvent::default()
        };
        assert!(!apply_control_value(&mut ev, "ftype", &s(name)), "{name:?}");
        assert_eq!(ev.ftype, FilterTopology::MoogLadder, "{name:?}");
    }
}

#[test]
fn filter_topology_numeric_codes() {
    let cases: &[(Value, FilterTopology)] = &[
        (f(1.0), FilterTopology::Svf24dB),
        (Value::Int(1), FilterTopology::Svf24dB),
        (f(2.0), FilterTopology::MoogLadder),
        (Value::Int(2), FilterTopology::MoogLadder),
        (f(0.0), FilterTopology::Svf12dB),
        (f(3.0), FilterTopology::Svf12dB),
        (f(99.0), FilterTopology::Svf12dB),
        (f(-5.0), FilterTopology::Svf12dB),
        // Truncation through `as i32`.
        (f(1.9), FilterTopology::Svf24dB),
        (f(2.9), FilterTopology::MoogLadder),
        // Bool coerces through num() (true -> 1.0, false -> 0.0).
        (Value::Bool(true), FilterTopology::Svf24dB),
        (Value::Bool(false), FilterTopology::Svf12dB),
    ];
    for (v, want) in cases {
        let mut ev = TriggerEvent::default();
        assert!(apply_control_value(&mut ev, "ftype", v), "{v:?}");
        assert_eq!(ev.ftype, *want, "{v:?}");
    }
    // Null: num() is None, the `?` in parse_filter_topology returns None.
    let mut ev = TriggerEvent {
        ftype: FilterTopology::MoogLadder,
        ..TriggerEvent::default()
    };
    assert!(!apply_control_value(&mut ev, "ftype", &Value::Null));
    assert_eq!(ev.ftype, FilterTopology::MoogLadder);
}

// ---------------------------------------------------------------------------
// vowel non-string (343) and generic None rejection (583/593/608 helpers)
// ---------------------------------------------------------------------------

#[test]
fn vowel_non_string_rejects() {
    for v in [f(1.0), Value::Int(2), Value::Bool(true), Value::Null] {
        let mut ev = TriggerEvent::default();
        assert!(!apply_control_value(&mut ev, "vowel", &v), "{v:?}");
        assert_eq!(ev.vowel, VowelFormant::None, "{v:?}");
    }
    // Bogus string preserves a previously set vowel.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "vowel", &s("aa")));
    assert_eq!(ev.vowel, VowelFormant::Aa);
    assert!(!apply_control_value(&mut ev, "vowel", &s("zzz")));
    assert_eq!(ev.vowel, VowelFormant::Aa);
    assert!(!apply_control_value(&mut ev, "vowel", &f(3.0)));
    assert_eq!(ev.vowel, VowelFormant::Aa);
}

#[test]
fn set_f32_comp_zzfx_none_rejects() {
    // set_f32 None arm (583): several plain f32 fields.
    for (key, before) in [("lpf", 20_000.0f32), ("pan", 0.5), ("gain", 0.8)] {
        let mut ev = TriggerEvent::default();
        assert!(!apply_control_value(&mut ev, key, &Value::Null), "{key}");
        assert!(!apply_control_value(&mut ev, key, &s("bogus")), "{key}");
        let after = match key {
            "lpf" => ev.lpf,
            "pan" => ev.pan,
            _ => ev.gain,
        };
        assert_eq!(after, before, "{key}");
    }
    // Numeric strings still parse through num().
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "lpf", &s("1234.5")));
    assert_eq!(ev.lpf, 1234.5);

    // set_comp None arm (593).
    let mut ev = TriggerEvent::default();
    for key in [
        "compressorRatio",
        "compressorKnee",
        "compressorAttack",
        "compressorRelease",
    ] {
        assert!(!apply_control_value(&mut ev, key, &Value::Null), "{key}");
        assert!(!apply_control_value(&mut ev, key, &s("bogus")), "{key}");
    }
    assert_eq!(ev.compressor.ratio, 4.0);
    assert_eq!(ev.compressor.knee_db, 6.0);
    assert_eq!(ev.compressor.attack_s, 0.005);
    assert_eq!(ev.compressor.release_s, 0.08);
    assert!(apply_control_value(&mut ev, "compressorRatio", &s("8")));
    assert_eq!(ev.compressor.ratio, 8.0);

    // set_zzfx None arm (608): neither value nor enabled changes.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "zrand", &Value::Null));
    assert!(!apply_control_value(&mut ev, "curve", &s("bogus")));
    assert!(!ev.zzfx.enabled);
    assert_eq!(ev.zzfx.zrand, 0.0);
    assert_eq!(ev.zzfx.curve, 1.0);
}

// ---------------------------------------------------------------------------
// Int / sync / lock / loop fields: success clamps + None arms
// (399, 416, 429, 432-436, 450, 460, 471, 509, 516, 519-527, 545, 550-554, 557-561)
// ---------------------------------------------------------------------------

#[test]
fn int_and_sync_fields_none_reject_and_preserve() {
    let mut ev = TriggerEvent {
        n: 7,
        unison: 5,
        delay_time: 0.33,
        delay_lock: true,
        coarse: 9,
        tremolo_rate: 3.0,
        orbit: 4,
        cut_group: 6,
        loop_mode: LoopMode::On,
        mod_lpf_rate: 2.0,
        chop: 11,
        striate: 12,
        ..TriggerEvent::default()
    };

    // Null rejects on every int/sync field below.
    for key in [
        "n",
        "unison",
        "delaysync",
        "lock",
        "duckorbit",
        "coarse",
        "tremolosync",
        "orbit",
        "cut",
        "loop",
        "lpsync",
        "chop",
        "striate",
    ] {
        assert!(
            !apply_control_value(&mut ev, key, &Value::Null),
            "{key} Null"
        );
    }
    // A bogus (non-numeric) string rejects identically.
    for key in [
        "n",
        "unison",
        "delaysync",
        "coarse",
        "tremolosync",
        "orbit",
        "cut",
        "loop",
        "lpsync",
        "chop",
        "striate",
    ] {
        assert!(
            !apply_control_value(&mut ev, key, &s("bogus")),
            "{key} bogus"
        );
    }
    assert_eq!(ev.n, 7);
    assert_eq!(ev.unison, 5);
    assert_eq!(ev.delay_time, 0.33);
    assert!(ev.delay_lock);
    assert_eq!(ev.duck_count, 0);
    assert_eq!(ev.coarse, 9);
    assert_eq!(ev.tremolo_rate, 3.0);
    assert_eq!(ev.orbit, 4);
    assert_eq!(ev.cut_group, 6);
    assert_eq!(ev.loop_mode, LoopMode::On);
    assert_eq!(ev.mod_lpf_rate, 2.0);
    assert_eq!(ev.chop, 11);
    assert_eq!(ev.striate, 12);
}

#[test]
fn chop_striate_clamp_to_u16() {
    let cases: &[(f64, u16)] = &[
        (5.0, 5),
        (0.0, 0),
        (-3.0, 0),
        (-100.0, 0),
        (65_535.0, 65_535),
        (65_536.0, 65_535),
        (1_000_000.0, 65_535),
        (12.9, 12),
    ];
    for (input, want) in cases {
        let mut ev = TriggerEvent::default();
        assert!(
            apply_control_value(&mut ev, "chop", &f(*input)),
            "chop {input}"
        );
        assert_eq!(ev.chop, *want, "chop {input}");
        let mut ev = TriggerEvent::default();
        assert!(
            apply_control_value(&mut ev, "striate", &f(*input)),
            "striate {input}"
        );
        assert_eq!(ev.striate, *want, "striate {input}");
    }
    assert!(apply_control_value(
        &mut TriggerEvent::default(),
        "chop",
        &f(1.0)
    ));
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "striate", &Value::Int(70_000)));
    assert_eq!(ev.striate, u16::MAX);
}

#[test]
fn lock_and_loop_truthiness() {
    // lock: Some(x) -> delay_lock = (x != 0.0)
    for (v, want) in [
        (f(1.0), true),
        (f(0.0), false),
        (f(-2.0), true),
        (f(0.5), true),
        (Value::Int(0), false),
        (s("1"), true),
        (s("0"), false),
    ] {
        let mut ev = TriggerEvent {
            delay_lock: !want,
            ..TriggerEvent::default()
        };
        assert!(apply_control_value(&mut ev, "lock", &v), "{v:?}");
        assert_eq!(ev.delay_lock, want, "{v:?}");
    }
    // loop: Some(x != 0) -> On, 0 -> Off
    for (v, want) in [
        (f(1.0), LoopMode::On),
        (f(0.0), LoopMode::Off),
        (f(-1.0), LoopMode::On),
        (f(0.25), LoopMode::On),
        (s("1"), LoopMode::On),
        (s("0"), LoopMode::Off),
        (Value::Bool(true), LoopMode::On),
        (Value::Bool(false), LoopMode::Off),
    ] {
        let mut ev = TriggerEvent {
            loop_mode: LoopMode::Off,
            ..TriggerEvent::default()
        };
        assert!(apply_control_value(&mut ev, "loop", &v), "{v:?}");
        assert_eq!(ev.loop_mode, want, "{v:?}");
    }
}

#[test]
fn int_clamps_n_unison_coarse_orbit_cut() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "n", &f(-5.0)));
    assert_eq!(ev.n, 0);
    assert!(apply_control_value(&mut ev, "unison", &f(0.0)));
    assert_eq!(ev.unison, 1);
    assert!(apply_control_value(&mut ev, "unison", &f(-9.0)));
    assert_eq!(ev.unison, 1);
    assert!(apply_control_value(&mut ev, "unison", &Value::Int(99)));
    assert_eq!(ev.unison, 16);
    assert!(apply_control_value(&mut ev, "coarse", &f(-4.0)));
    assert_eq!(ev.coarse, 0);
    assert!(apply_control_value(&mut ev, "orbit", &f(-1.0)));
    assert_eq!(ev.orbit, 0);
    assert!(apply_control_value(&mut ev, "cut", &f(-3.0)));
    assert_eq!(ev.cut_group, -3);
    assert!(apply_control_value(&mut ev, "scut", &f(2.0)));
    assert_eq!(ev.cut_group, 2);
    assert!(apply_control_value(&mut ev, "stackCut", &f(4.0)));
    assert_eq!(ev.cut_group, 4);
}

#[test]
fn sync_conversions_direct_apply_and_cps_fallback() {
    // ev.cps drives the conversion when positive.
    let mut ev = TriggerEvent {
        cps: 2.0,
        ..TriggerEvent::default()
    };
    assert!(apply_control_value(&mut ev, "delaysync", &f(1.0)));
    assert_eq!(ev.delay_time, 0.5);
    assert!(apply_control_value(&mut ev, "tremolosync", &f(3.0)));
    assert_eq!(ev.tremolo_rate, 6.0);
    assert!(apply_control_value(&mut ev, "lpsync", &f(3.0)));
    assert_eq!(ev.mod_lpf_rate, 6.0);
    // Aliases.
    assert!(apply_control_value(&mut ev, "ds", &f(1.0)));
    assert_eq!(ev.delay_time, 0.5);
    assert!(apply_control_value(&mut ev, "tremsync", &f(2.0)));
    assert_eq!(ev.tremolo_rate, 4.0);

    // cps <= 0 falls back to 0.5 in apply_control_value.
    let mut ev = TriggerEvent {
        cps: 0.0,
        ..TriggerEvent::default()
    };
    assert!(apply_control_value(&mut ev, "delaysync", &f(1.0)));
    assert_eq!(ev.delay_time, 2.0);
    assert!(apply_control_value(&mut ev, "tremolosync", &f(8.0)));
    assert_eq!(ev.tremolo_rate, 4.0);
    ev.cps = -1.0;
    assert!(apply_control_value(&mut ev, "lpsync", &f(4.0)));
    assert_eq!(ev.mod_lpf_rate, 2.0);
}

#[test]
fn duckorbit_scalar_capacity_and_clamp() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "duckorbit", &f(99.0)));
    assert_eq!(ev.duck_targets[0], 15);
    assert!(apply_control_value(&mut ev, "duck", &f(-3.0)));
    assert_eq!(ev.duck_targets[1], 0);
    assert_eq!(ev.duck_count, 2);

    // Fill to capacity one by one, then the next target rejects.
    let mut ev = TriggerEvent::default();
    for i in 0..8 {
        assert!(
            apply_control_value(&mut ev, "duckorbit", &Value::Int(i)),
            "fill {i}"
        );
    }
    assert_eq!(ev.duck_count, 8);
    assert_eq!(ev.duck_targets, [0, 1, 2, 3, 4, 5, 6, 7]);
    assert!(!apply_control_value(&mut ev, "duckorbit", &f(3.0)));
    assert_eq!(ev.duck_count, 8);
    assert_eq!(ev.duck_targets, [0, 1, 2, 3, 4, 5, 6, 7]);

    // Preset-full event: reject preserves everything.
    let mut ev = TriggerEvent {
        duck_count: 8,
        duck_targets: [10; 8],
        ..TriggerEvent::default()
    };
    assert!(!apply_control_value(&mut ev, "duckorbit", &f(1.0)));
    assert_eq!(ev.duck_targets, [10; 8]);
}

// ---------------------------------------------------------------------------
// zzfx individual keys (565-572)
// ---------------------------------------------------------------------------

#[test]
fn zzfx_individual_keys_all() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "curve", &f(0.11)));
    assert_eq!(ev.zzfx.curve, 0.11);
    assert!(ev.zzfx.enabled);
    assert!(apply_control_value(&mut ev, "deltaSlide", &f(0.22)));
    assert_eq!(ev.zzfx.delta_slide, 0.22);
    assert!(apply_control_value(&mut ev, "pitchJump", &f(0.33)));
    assert_eq!(ev.zzfx.pitch_jump, 0.33);
    assert!(apply_control_value(&mut ev, "pitchJumpTime", &f(0.44)));
    assert_eq!(ev.zzfx.pitch_jump_time, 0.44);
    assert!(apply_control_value(&mut ev, "znoise", &f(0.55)));
    assert_eq!(ev.zzfx.znoise, 0.55);
    assert!(apply_control_value(&mut ev, "zmod", &f(0.66)));
    assert_eq!(ev.zzfx.zmod, 0.66);
    assert!(apply_control_value(&mut ev, "zcrush", &f(0.77)));
    assert_eq!(ev.zzfx.zcrush, 0.77);
    assert!(apply_control_value(&mut ev, "zdelay", &f(0.88)));
    assert_eq!(ev.zzfx.zdelay, 0.88);
    assert!(apply_control_value(&mut ev, "zrand", &f(0.99)));
    assert_eq!(ev.zzfx.zrand, 0.99);
    assert!(ev.zzfx.enabled);

    // Canonical names for the same slots.
    assert_eq!(
        canonical_control_key("curve").as_deref(),
        Some("zzfx.curve")
    );
    assert_eq!(
        canonical_control_key("deltaSlide").as_deref(),
        Some("zzfx.delta_slide")
    );
    assert_eq!(
        canonical_control_key("pitchJump").as_deref(),
        Some("zzfx.pitch_jump")
    );
    assert_eq!(
        canonical_control_key("pitchJumpTime").as_deref(),
        Some("zzfx.pitch_jump_time")
    );
    assert_eq!(
        canonical_control_key("znoise").as_deref(),
        Some("zzfx.znoise")
    );
    assert_eq!(canonical_control_key("zmod").as_deref(), Some("zzfx.zmod"));
    assert_eq!(
        canonical_control_key("zcrush").as_deref(),
        Some("zzfx.zcrush")
    );
    assert_eq!(
        canonical_control_key("zdelay").as_deref(),
        Some("zzfx.zdelay")
    );
    assert_eq!(
        canonical_control_key("zrand").as_deref(),
        Some("zzfx.zrand")
    );
    assert_eq!(canonical_control_key("zzfx").as_deref(), Some("zzfx"));

    // Int and numeric-string values also enable zzfx.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "zcrush", &Value::Int(2)));
    assert_eq!(ev.zzfx.zcrush, 2.0);
    assert!(apply_control_value(&mut ev, "zdelay", &s("0.75")));
    assert_eq!(ev.zzfx.zdelay, 0.75);
}

// ---------------------------------------------------------------------------
// Compressor: scalar (748-754), partial strings, list expansion (690-701)
// ---------------------------------------------------------------------------

#[test]
fn compressor_scalar_numeric_and_null() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "compressor", &f(-12.5)));
    assert_eq!(ev.compressor.threshold_db, -12.5);
    assert!(ev.compressor.enabled);
    assert_eq!(ev.compressor.ratio, 4.0);

    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "compressor", &Value::Int(-9)));
    assert_eq!(ev.compressor.threshold_db, -9.0);
    assert!(ev.compressor.enabled);

    // Bool coerces through num().
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "compressor",
        &Value::Bool(true)
    ));
    assert_eq!(ev.compressor.threshold_db, 1.0);
    assert!(ev.compressor.enabled);

    // Null rejects, preserving threshold and enabled; also on disabled event.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "compressor", &Value::Null));
    assert_eq!(ev.compressor.threshold_db, -18.0);
    assert!(!ev.compressor.enabled);
    ev.compressor.enabled = true;
    ev.compressor.threshold_db = -6.0;
    assert!(!apply_control_value(&mut ev, "compressor", &Value::Null));
    assert_eq!(ev.compressor.threshold_db, -6.0);
    assert!(ev.compressor.enabled);
}

#[test]
fn compressor_string_partial_and_invalid() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "compressor",
        &s("-20:bad:10::0.02")
    ));
    assert_eq!(ev.compressor.threshold_db, -20.0);
    assert_eq!(ev.compressor.ratio, 4.0); // "bad" skipped
    assert_eq!(ev.compressor.knee_db, 10.0);
    assert_eq!(ev.compressor.attack_s, 0.005); // empty skipped
    assert_eq!(ev.compressor.release_s, 0.02);
    assert!(ev.compressor.enabled);

    // Whitespace-trimmed parts; single-component string sets threshold.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "compressor", &s(" -6.5 ")));
    assert_eq!(ev.compressor.threshold_db, -6.5);
    assert!(ev.compressor.enabled);

    // All-invalid strings reject without enabling.
    for txt in ["bogus", " : :bad", "", "NaN:inf"] {
        let mut ev = TriggerEvent::default();
        assert!(
            !apply_control_value(&mut ev, "compressor", &s(txt)),
            "{txt:?}"
        );
        assert!(!ev.compressor.enabled, "{txt:?}");
        assert_eq!(ev.compressor.threshold_db, -18.0, "{txt:?}");
    }
}

#[test]
fn compressor_list_expansion() {
    // Full positional list: compressor, Ratio, Knee, Attack, Release.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "compressor",
        &list(vec![f(-12.0), f(8.0), f(3.5), f(0.125), f(0.25)])
    ));
    assert_eq!(ev.compressor.threshold_db, -12.0);
    assert_eq!(ev.compressor.ratio, 8.0);
    assert_eq!(ev.compressor.knee_db, 3.5);
    assert_eq!(ev.compressor.attack_s, 0.125);
    assert_eq!(ev.compressor.release_s, 0.25);
    assert!(ev.compressor.enabled);

    // Partial list: trailing slots keep defaults.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "compressor",
        &list(vec![f(-10.0), f(2.0)])
    ));
    assert_eq!(ev.compressor.threshold_db, -10.0);
    assert_eq!(ev.compressor.ratio, 2.0);
    assert_eq!(ev.compressor.knee_db, 6.0);
    assert!(ev.compressor.enabled);

    // Empty list: nothing applied.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "compressor", &list(vec![])));
    assert!(!ev.compressor.enabled);
    assert_eq!(ev.compressor.threshold_db, -18.0);

    // Bogus first slot + valid later slots: `any` is true and the valid
    // slots are set, but enabled stays false (only the scalar `compressor`
    // slot sets `enabled`; set_comp does not). Current behaviour, pinned.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "compressor",
        &list(vec![Value::Null, f(8.0), s("bogus"), Value::Null, f(0.25)])
    ));
    assert_eq!(ev.compressor.threshold_db, -18.0);
    assert_eq!(ev.compressor.ratio, 8.0);
    assert_eq!(ev.compressor.knee_db, 6.0);
    assert_eq!(ev.compressor.release_s, 0.25);
    assert!(!ev.compressor.enabled);

    // All-bogus list rejects.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(
        &mut ev,
        "compressor",
        &list(vec![Value::Null, s("x")])
    ));

    // Numeric strings inside the list parse through num().
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "compressor",
        &list(vec![s("-7"), s("3")])
    ));
    assert_eq!(ev.compressor.threshold_db, -7.0);
    assert_eq!(ev.compressor.ratio, 3.0);
}

// ---------------------------------------------------------------------------
// Duckorbit list expansion (683-687)
// ---------------------------------------------------------------------------

#[test]
fn duckorbit_list_expansion() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "duckorbit",
        &list(vec![Value::Int(0), Value::Int(2), Value::Int(5)])
    ));
    assert_eq!(ev.duck_targets[..3], [0, 2, 5]);
    assert_eq!(ev.duck_count, 3);

    // Alias key + clamping through the scalar path.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "duck",
        &list(vec![f(99.0), f(-1.0), f(3.0)])
    ));
    assert_eq!(ev.duck_targets[..3], [15, 0, 3]);
    assert_eq!(ev.duck_count, 3);

    // Bogus members are skipped, valid members still append.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "duckorbit",
        &list(vec![f(1.0), Value::Null, s("bogus"), f(3.0)])
    ));
    assert_eq!(ev.duck_targets[..2], [1, 3]);
    assert_eq!(ev.duck_count, 2);

    // Empty and all-bogus lists reject.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "duckorbit", &list(vec![])));
    assert!(!apply_control_value(
        &mut ev,
        "duckorbit",
        &list(vec![Value::Null, s("x")])
    ));
    assert_eq!(ev.duck_count, 0);

    // Over-capacity list: first 8 append, the rest reject, overall true.
    let items: Vec<Value> = (0..10).map(Value::Int).collect();
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "duckorbit", &list(items)));
    assert_eq!(ev.duck_count, 8);
    assert_eq!(ev.duck_targets, [0, 1, 2, 3, 4, 5, 6, 7]);
}

// ---------------------------------------------------------------------------
// List fallback (704) and the remaining positional multi-controls
// ---------------------------------------------------------------------------

#[test]
fn list_fallback_rejects_non_multi_keys() {
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "gain", &list(vec![f(0.5)])));
    assert_eq!(ev.gain, 0.8);
    assert!(!apply_control_value(
        &mut ev,
        "pan",
        &list(vec![f(0.1), f(0.2)])
    ));
    assert_eq!(ev.pan, 0.5);
    assert!(!apply_control_value(
        &mut ev,
        "notarealcontrol",
        &list(vec![f(1.0)])
    ));
    // FM keys with a list also fall through to the default arm: lists are
    // handled before FM parsing, and fm canonical names have no multi arm.
    assert!(!apply_control_value(&mut ev, "fm3", &list(vec![f(5.0)])));
    assert_eq!(ev.fm_ops[2].level, 0.0);
    assert!(!apply_control_value(
        &mut ev,
        "velocity",
        &list(vec![f(0.5)])
    ));
    assert_eq!(ev.gain, 0.8);

    // Empty list for a genuine multi-control: no slots consumed.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "lpf", &list(vec![])));
    assert_eq!(ev.lpf, 20_000.0);
}

#[test]
fn other_list_multi_controls_expand() {
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "hpf",
        &list(vec![f(300.0), f(1.5), f(0.4)])
    ));
    assert_eq!(ev.hpf, 300.0);
    assert_eq!(ev.hpq, 1.5);
    assert_eq!(ev.hpenv, 0.4);

    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "bpf",
        &list(vec![f(900.0), f(2.0), f(0.3)])
    ));
    assert_eq!(ev.bpf, 900.0);
    assert_eq!(ev.bpq, 2.0);
    assert_eq!(ev.bpenv, 0.3);

    // tremolo positional form includes the no-slot `tremoloskew` member,
    // which rejects without failing the whole expansion.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "tremolo",
        &list(vec![f(4.0), f(0.5), f(999.0), f(0.25)])
    ));
    assert_eq!(ev.tremolo_rate, 4.0);
    assert_eq!(ev.tremolo_depth, 0.5);
    assert_eq!(ev.tremolo_phase, 0.25);

    // tremolosync positional form converts the first slot with ev.cps.
    let mut ev = TriggerEvent::default(); // cps 0.5
    assert!(apply_control_value(
        &mut ev,
        "tremolosync",
        &list(vec![f(8.0), f(0.5), f(0.0), f(0.1)])
    ));
    assert_eq!(ev.tremolo_rate, 4.0);
    assert_eq!(ev.tremolo_depth, 0.5);
    assert_eq!(ev.tremolo_phase, 0.1);

    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "v",
        &list(vec![f(5.0), f(2.0)])
    ));
    assert_eq!(ev.vib, 5.0);
    assert_eq!(ev.vibmod, 2.0);

    // shape/distort positional forms: trailing members are no-slot keys.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "shape",
        &list(vec![f(0.7), f(123.0)])
    ));
    assert_eq!(ev.shape, 0.7);
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "distort",
        &list(vec![f(0.8), f(99.0), f(1.0)])
    ));
    assert_eq!(ev.distort, 0.8);
}

// ---------------------------------------------------------------------------
// ZZFX bulk: shape codes (785-792), full list, non-list (764)
// ---------------------------------------------------------------------------

fn zzfx_list_with_shape(shape: Value) -> Value {
    list(vec![
        f(0.5),
        f(0.1),
        f(220.0),
        f(0.01),
        f(0.05),
        f(0.1),
        shape,
    ])
}

#[test]
fn zzfx_bulk_shape_codes() {
    let cases: &[(Value, ZzfxShape)] = &[
        (f(1.0), ZzfxShape::Triangle),
        (f(2.0), ZzfxShape::Sawtooth),
        (f(3.0), ZzfxShape::Tan),
        (f(4.0), ZzfxShape::Noise),
        (f(0.0), ZzfxShape::Sine),
        // Any other code (including 5, the enum's Square discriminant)
        // folds to Sine in the bulk mapping.
        (f(5.0), ZzfxShape::Sine),
        (f(99.0), ZzfxShape::Sine),
        (f(-2.0), ZzfxShape::Sine),
        // Truncation through `as i32`.
        (f(1.9), ZzfxShape::Triangle),
        (f(4.9), ZzfxShape::Noise),
        (Value::Int(3), ZzfxShape::Tan),
    ];
    for (shape, want) in cases {
        let mut ev = TriggerEvent::default();
        assert!(
            apply_control_value(&mut ev, "zzfx", &zzfx_list_with_shape(shape.clone())),
            "shape {shape:?}"
        );
        assert_eq!(ev.zzfx.shape, *want, "shape {shape:?}");
        assert!(ev.zzfx.enabled, "shape {shape:?}");
        assert_eq!(ev.zzfx.gain, 0.5, "shape {shape:?}");
        assert_eq!(ev.zzfx.freq, 220.0, "shape {shape:?}");
    }

    // Null shape slot: shape keeps its default, other slots still apply.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(
        &mut ev,
        "zzfx",
        &zzfx_list_with_shape(Value::Null)
    ));
    assert_eq!(ev.zzfx.shape, ZzfxShape::Sine);
    assert_eq!(ev.zzfx.gain, 0.5);
    assert!(ev.zzfx.enabled);
}

#[test]
fn zzfx_bulk_full_list_and_non_list() {
    let vals: Vec<Value> = [
        0.25, 0.11, 330.0, 0.02, 0.06, 0.12, 2.0, 1.5, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.1, 1.2,
        0.85, 0.03, 0.15,
    ]
    .into_iter()
    .map(Value::Float)
    .collect();
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "zzfx", &Value::List(vals)));
    assert!(ev.zzfx.enabled);
    assert_eq!(ev.zzfx.gain, 0.25);
    assert_eq!(ev.zzfx.zrand, 0.11);
    assert_eq!(ev.zzfx.freq, 330.0);
    assert_eq!(ev.zzfx.attack, 0.02);
    assert_eq!(ev.zzfx.sustain_time, 0.06);
    assert_eq!(ev.zzfx.release, 0.12);
    assert_eq!(ev.zzfx.shape, ZzfxShape::Sawtooth);
    assert_eq!(ev.zzfx.curve, 1.5);
    assert_eq!(ev.zzfx.slide, 0.3);
    assert_eq!(ev.zzfx.delta_slide, 0.4);
    assert_eq!(ev.zzfx.pitch_jump, 0.5);
    assert_eq!(ev.zzfx.pitch_jump_time, 0.6);
    assert_eq!(ev.zzfx.lfo, 0.7);
    assert_eq!(ev.zzfx.znoise, 0.8);
    assert_eq!(ev.zzfx.zmod, 0.9);
    assert_eq!(ev.zzfx.zcrush, 1.1);
    assert_eq!(ev.zzfx.zdelay, 1.2);
    assert_eq!(ev.zzfx.sustain_vol, 0.85);
    assert_eq!(ev.zzfx.decay, 0.03);
    assert_eq!(ev.zzfx.tremolo, 0.15);

    // Non-list bulk values reject (line 764) and change nothing.
    for v in [f(1.0), s("0.5,0.1"), Value::Null, Value::Bool(true)] {
        let mut ev = TriggerEvent::default();
        assert!(!apply_control_value(&mut ev, "zzfx", &v), "{v:?}");
        assert!(!ev.zzfx.enabled, "{v:?}");
        assert_eq!(ev.zzfx.gain, 1.0, "{v:?}");
        assert_eq!(ev.zzfx.shape, ZzfxShape::Sine, "{v:?}");
    }

    // Empty / all-Null lists reject without enabling.
    let mut ev = TriggerEvent::default();
    assert!(!apply_control_value(&mut ev, "zzfx", &list(vec![])));
    assert!(!ev.zzfx.enabled);
    let nulls = list(vec![Value::Null; 20]);
    assert!(!apply_control_value(&mut ev, "zzfx", &nulls));
    assert!(!ev.zzfx.enabled);
    assert_eq!(ev.zzfx.gain, 1.0);
}

// ---------------------------------------------------------------------------
// Map level: sync precedence, cps-first, velocity folding
// ---------------------------------------------------------------------------

#[test]
fn map_sync_precedence_and_aliases() {
    // No direct keys: every sync key converts against the map's cps.
    let m = map_of(&[
        ("cps", f(2.0)),
        ("delaysync", f(1.0)),
        ("tremolosync", f(2.0)),
        ("lpsync", f(3.0)),
    ]);
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.cps, 2.0);
    assert_eq!(ev.delay_time, 0.5);
    assert_eq!(ev.tremolo_rate, 4.0);
    assert_eq!(ev.mod_lpf_rate, 6.0);

    // Direct delay_time (via alias `dt`) suppresses delaysync.
    let m = map_of(&[("cps", f(2.0)), ("delaysync", f(1.0)), ("dt", f(0.3))]);
    let mut ev = TriggerEvent::default();
    let applied = apply_control_map(&mut ev, &m);
    assert_eq!(ev.delay_time, 0.3);
    assert_eq!(applied, 2); // cps + dt; sync skipped, not counted

    // Direct tremolo_rate (via alias `tremolo`) suppresses tremolosync.
    let m = map_of(&[
        ("cps", f(2.0)),
        ("tremolosync", f(2.0)),
        ("tremolo", f(7.0)),
    ]);
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.tremolo_rate, 7.0);

    // Direct mod_lpf_rate (via alias `lprate`) suppresses lpsync.
    let m = map_of(&[("cps", f(2.0)), ("lpsync", f(3.0)), ("lprate", f(9.0))]);
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.mod_lpf_rate, 9.0);

    // Sync aliases are suppressed by the canonical direct keys too.
    let m = map_of(&[("ds", f(1.0)), ("delaytime", f(0.3))]);
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.delay_time, 0.3);
    let m = map_of(&[("tremsync", f(2.0)), ("tremolo_rate", f(7.0))]);
    let ev = trigger_event_from_control_map(TriggerEvent::default(), &m);
    assert_eq!(ev.tremolo_rate, 7.0);

    // Without `cps` in the map, conversions read the base event's cps.
    let base = TriggerEvent {
        cps: 4.0,
        ..TriggerEvent::default()
    };
    let m = map_of(&[("delaysync", f(1.0)), ("tremolosync", f(2.0))]);
    let ev = trigger_event_from_control_map(base, &m);
    assert_eq!(ev.delay_time, 0.25);
    assert_eq!(ev.tremolo_rate, 8.0);
    assert_eq!(ev.cps, 4.0);

    // Sync keys with Null values apply nothing (and are not counted).
    let m = map_of(&[("delaysync", Value::Null), ("tremolosync", Value::Null)]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 0);
    assert_eq!(ev.delay_time, 0.25); // default preserved
    assert_eq!(ev.tremolo_rate, 0.0);
}

#[test]
fn map_velocity_folding_variants() {
    // Default gain 0.8 folded by velocity alone.
    let m = map_of(&[("velocity", f(0.5))]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 1);
    assert!((ev.gain - 0.4).abs() < 1e-6);

    // gain is applied first, then folded, regardless of key order (BTreeMap
    // iterates `gain` before `vel` anyway; the fold runs in its own pass).
    let m = map_of(&[("vel", f(0.5)), ("gain", f(2.0))]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 2);
    assert!((ev.gain - 1.0).abs() < 1e-6);

    // Numeric-string velocity folds; Null / bogus velocity is skipped.
    let m = map_of(&[("gain", f(2.0)), ("velocity", s("0.25"))]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 2);
    assert!((ev.gain - 0.5).abs() < 1e-6);

    let m = map_of(&[("gain", f(2.0)), ("velocity", Value::Null)]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 1);
    assert_eq!(ev.gain, 2.0);

    let m = map_of(&[("gain", f(2.0)), ("vel", s("nope"))]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 1);
    assert_eq!(ev.gain, 2.0);

    // Velocity 0 zeroes the gain; both spellings in one map fold twice.
    let m = map_of(&[("gain", f(2.0)), ("velocity", f(0.0))]);
    let mut ev = TriggerEvent::default();
    apply_control_map(&mut ev, &m);
    assert_eq!(ev.gain, 0.0);

    let m = map_of(&[("gain", f(1.0)), ("vel", f(0.5)), ("velocity", f(0.5))]);
    let mut ev = TriggerEvent::default();
    // gain + two folds (the fold pass iterates every velocity-spelled key).
    assert_eq!(apply_control_map(&mut ev, &m), 3);
    assert!((ev.gain - 0.25).abs() < 1e-6);

    // A list-valued velocity folds nothing (num of a list is None) and the
    // list fallback rejects it in the main pass as well.
    let m = map_of(&[("gain", f(2.0)), ("velocity", list(vec![f(0.5)]))]);
    let mut ev = TriggerEvent::default();
    assert_eq!(apply_control_map(&mut ev, &m), 1);
    assert_eq!(ev.gain, 2.0);
}

// ---------------------------------------------------------------------------
// Exhaustive non-FM alias table (canonical names)
// ---------------------------------------------------------------------------

#[test]
fn canonical_alias_table_exhaustive() {
    let cases: &[(&str, &str)] = &[
        ("lpenv", "lpenv"),
        ("lpe", "lpenv"),
        ("lpattack", "lpa"),
        ("lpa", "lpa"),
        ("lpdecay", "lpd"),
        ("lpd", "lpd"),
        ("lpsustain", "lps"),
        ("lps", "lps"),
        ("lprelease", "lpr"),
        ("lpr", "lpr"),
        ("hpenv", "hpenv"),
        ("hpe", "hpenv"),
        ("hpattack", "hpa"),
        ("hpa", "hpa"),
        ("hpdecay", "hpd"),
        ("hpd", "hpd"),
        ("hpsustain", "hps"),
        ("hps", "hps"),
        ("hprelease", "hpr"),
        ("hpr", "hpr"),
        ("bpenv", "bpenv"),
        ("bpe", "bpenv"),
        ("bpattack", "bpa"),
        ("bpa", "bpa"),
        ("bpdecay", "bpd"),
        ("bpd", "bpd"),
        ("bpsustain", "bps"),
        ("bps", "bps"),
        ("bprelease", "bpr"),
        ("bpr", "bpr"),
        ("gain", "gain"),
        ("postgain", "postgain"),
        ("post", "postgain"),
        ("velocity", "velocity"),
        ("vel", "velocity"),
        ("attack", "attack"),
        ("decay", "decay"),
        ("sustain", "sustain"),
        ("release", "release"),
        ("clip", "clip"),
        ("legato", "clip"),
        ("pan", "pan"),
        ("speed", "speed"),
        ("begin", "begin"),
        ("end", "end"),
        ("n", "n"),
        ("freq", "freq_hz"),
        ("freq_hz", "freq_hz"),
        ("penv", "penv"),
        ("pattack", "pattack"),
        ("patt", "pattack"),
        ("pdecay", "pdecay"),
        ("pdec", "pdecay"),
        ("psustain", "psustain"),
        ("psus", "psustain"),
        ("prelease", "prelease"),
        ("prel", "prelease"),
        ("pcurve", "pcurve"),
        ("panchor", "panchor"),
        ("vib", "vib"),
        ("vibrato", "vib"),
        ("v", "vib"),
        ("vibmod", "vibmod"),
        ("vmod", "vibmod"),
        ("unison", "unison"),
        ("detune", "detune"),
        ("det", "detune"),
        ("spread", "spread"),
        ("dry", "dry"),
        ("delay", "delay"),
        ("delaySend", "delay"),
        ("delayAmp", "delay"),
        ("delay_feedback", "delay_feedback"),
        ("delaysync", "delaysync"),
        ("delays", "delaysync"),
        ("ds", "delaysync"),
        ("lock", "lock"),
        ("room", "room"),
        ("leslie", "leslie"),
        ("lrate", "lrate"),
        ("lsize", "lsize"),
        ("duckorbit", "duckorbit"),
        ("duck", "duckorbit"),
        ("duckdepth", "duck_depth"),
        ("duck_depth", "duck_depth"),
        ("duckattack", "duck_attack"),
        ("duckatt", "duck_attack"),
        ("datt", "duck_attack"),
        ("duck_attack", "duck_attack"),
        ("crush", "crush"),
        ("coarse", "coarse"),
        ("shape", "shape"),
        ("stretch", "stretch"),
        ("tremolo", "tremolo_rate"),
        ("trem", "tremolo_rate"),
        ("tremolorate", "tremolo_rate"),
        ("tremolo_rate", "tremolo_rate"),
        ("tremolosync", "tremolosync"),
        ("tremsync", "tremolosync"),
        ("tremolodepth", "tremolo_depth"),
        ("tremdepth", "tremolo_depth"),
        ("tremolo_depth", "tremolo_depth"),
        ("tremolophase", "tremolo_phase"),
        ("tremphase", "tremolo_phase"),
        ("tremolo_phase", "tremolo_phase"),
        ("phaser", "phaser"),
        ("ph", "phaser"),
        ("phaserrate", "phaser"),
        ("phaserdepth", "phaser_depth"),
        ("phd", "phaser_depth"),
        ("phasdp", "phaser_depth"),
        ("phasersweep", "phaser_sweep"),
        ("phs", "phaser_sweep"),
        ("phasercenter", "phaser_center"),
        ("phc", "phaser_center"),
        ("vowel", "vowel"),
        ("ftype", "ftype"),
        ("orbit", "orbit"),
        ("o", "orbit"),
        ("cut", "cut_group"),
        ("scut", "cut_group"),
        ("stackCut", "cut_group"),
        ("cut_group", "cut_group"),
        ("loop", "loop"),
        ("loopBegin", "loop_begin"),
        ("loopb", "loop_begin"),
        ("loop_begin", "loop_begin"),
        ("loopEnd", "loop_end"),
        ("loope", "loop_end"),
        ("loop_end", "loop_end"),
        ("ring", "ring"),
        ("ringf", "ringf"),
        ("ringdf", "ringdf"),
        ("compressor", "compressor"),
        ("compressorRatio", "compressor_ratio"),
        ("compressorKnee", "compressor_knee"),
        ("compressorAttack", "compressor_attack"),
        ("compressorRelease", "compressor_release"),
        ("cps", "cps"),
        ("lprate", "mod_lpf_rate"),
        ("mod_lpf_rate", "mod_lpf_rate"),
        ("lpsync", "lpsync"),
        ("lpdepth", "mod_lpf_depth"),
        ("mod_lpf_depth", "mod_lpf_depth"),
        ("fit", "fit"),
        ("chop", "chop"),
        ("striate", "striate"),
        ("scrub", "scrub"),
    ];
    for (key, want) in cases {
        assert_eq!(
            canonical_control_key(key).as_deref(),
            Some(*want),
            "canonical({key})"
        );
        assert!(is_known_control_key(key), "known({key})");
    }
}

#[test]
fn alias_spellings_drive_fields() {
    // Spot-check spellings the parity suite does not drive through apply.
    let mut ev = TriggerEvent::default();
    assert!(apply_control_value(&mut ev, "lpe", &f(0.75)));
    assert_eq!(ev.lpenv, 0.75);
    assert!(apply_control_value(&mut ev, "lpdecay", &f(0.25)));
    assert_eq!(ev.lpd, 0.25);
    assert!(apply_control_value(&mut ev, "lpsustain", &f(0.5)));
    assert_eq!(ev.lps, 0.5);
    assert!(apply_control_value(&mut ev, "lprelease", &f(0.125)));
    assert_eq!(ev.lpr, 0.125);
    assert!(apply_control_value(&mut ev, "hpe", &f(0.75)));
    assert_eq!(ev.hpenv, 0.75);
    assert!(apply_control_value(&mut ev, "hpdecay", &f(0.25)));
    assert_eq!(ev.hpd, 0.25);
    assert!(apply_control_value(&mut ev, "bpe", &f(0.75)));
    assert_eq!(ev.bpenv, 0.75);
    assert!(apply_control_value(&mut ev, "bpattack", &f(0.25)));
    assert_eq!(ev.bpa, 0.25);
    assert!(apply_control_value(&mut ev, "bpsustain", &f(0.5)));
    assert_eq!(ev.bps, 0.5);
    assert!(apply_control_value(&mut ev, "bprelease", &f(0.125)));
    assert_eq!(ev.bpr, 0.125);
    assert!(apply_control_value(&mut ev, "pdec", &f(0.25)));
    assert_eq!(ev.pdecay, 0.25);
    assert!(apply_control_value(&mut ev, "psus", &f(0.5)));
    assert_eq!(ev.psustain, 0.5);
    assert!(apply_control_value(&mut ev, "prel", &f(0.125)));
    assert_eq!(ev.prelease, 0.125);
    assert!(apply_control_value(&mut ev, "delayAmp", &f(0.75)));
    assert_eq!(ev.delay, 0.75);
    assert!(apply_control_value(&mut ev, "duck_depth", &f(0.5)));
    assert_eq!(ev.duck_depth, 0.5);
    assert!(apply_control_value(&mut ev, "duck_attack", &f(0.25)));
    assert_eq!(ev.duck_attack, 0.25);
    assert!(apply_control_value(&mut ev, "tremolo_rate", &f(4.0)));
    assert_eq!(ev.tremolo_rate, 4.0);
    assert!(apply_control_value(&mut ev, "tremolo_phase", &f(0.5)));
    assert_eq!(ev.tremolo_phase, 0.5);
    assert!(apply_control_value(&mut ev, "phasdp", &f(0.5)));
    assert_eq!(ev.phaser_depth, 0.5);
    assert!(apply_control_value(&mut ev, "loopBegin", &f(0.25)));
    assert_eq!(ev.loop_begin, 0.25);
    assert!(apply_control_value(&mut ev, "loope", &f(0.75)));
    assert_eq!(ev.loop_end, 0.75);
    assert!(apply_control_value(&mut ev, "mod_lpf_rate", &f(3.0)));
    assert_eq!(ev.mod_lpf_rate, 3.0);
    assert!(apply_control_value(&mut ev, "lpdepth", &f(0.5)));
    assert_eq!(ev.mod_lpf_depth, 0.5);
    assert!(apply_control_value(&mut ev, "compressorKnee", &f(9.0)));
    assert_eq!(ev.compressor.knee_db, 9.0);
    assert!(apply_control_value(&mut ev, "compressorAttack", &f(0.125)));
    assert_eq!(ev.compressor.attack_s, 0.125);
    assert!(apply_control_value(&mut ev, "compressorRelease", &f(0.25)));
    assert_eq!(ev.compressor.release_s, 0.25);
}
