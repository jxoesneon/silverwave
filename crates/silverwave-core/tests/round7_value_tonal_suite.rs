//! Round-7 close-out for the remaining `value.rs` and `tonal.rs` DA gaps.
//! All behavioral probes use the public core API.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    ControlMap, NoteValue, Rational, Time, TonalExt, Value, arp_indices, arp_mode_order,
    average_values, base64_to_unicode, clamp_f64, code2hash, control_value_to_midi,
    get_accidentals_offset, get_freq, get_frequency, get_frequency_control,
    get_playable_note_value, get_playable_note_value_control, get_sound_index, hash2code, is_note,
    is_note_with_octave, is_note_with_octave_str, lcm_i64, midi_to_freq, midi_to_note, midi2note,
    parse_numeral_str, parse_numeral_value, parse_scale_descriptor, pure, scale_intervals,
    sol2note, split_at_value, tokenize_note, unicode_to_base64, value_to_midi,
};

fn rational(num: i64, den: i64) -> Value {
    Value::Rational(Rational::new(num, den).expect("nonzero denominator"))
}

fn string(text: &str) -> Value {
    Value::String(text.to_string())
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

fn control(entries: &[(&str, Value)]) -> ControlMap {
    entries
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

#[test]
fn value_mod_handles_integral_rational_float_and_non_numeric_paths() {
    assert_eq!(Value::Int(7).mod_numeric(&Value::Int(0)), Value::Float(0.0));
    assert_eq!(rational(-1, 2).mod_numeric(&rational(1, 3)), rational(1, 6));
    assert_eq!(
        rational(1, 2).mod_numeric(&rational(0, 1)),
        Value::Float(0.0)
    );
    assert_eq!(
        Value::Float(-1.0).mod_numeric(&Value::Int(3)),
        Value::Float(2.0)
    );
    assert_eq!(
        Value::Float(5.0).mod_numeric(&Value::Float(f64::INFINITY)),
        Value::Float(0.0)
    );
    assert_eq!(
        Value::Bool(true).mod_numeric(&Value::Int(0)),
        Value::Float(0.0)
    );
    assert_eq!(string("x").mod_numeric(&Value::Int(2)), string("x"));
}

#[test]
fn value_pow_handles_overflow_negative_exponents_and_fallbacks() {
    // checked_pow overflows, so this takes the floating-point fallback.
    assert_eq!(
        Value::Int(2).pow_numeric(&Value::Int(63)),
        Value::Float(2.0f64.powf(63.0))
    );
    assert_eq!(
        Value::Int(2).pow_numeric(&Value::Int(-1)),
        Value::Float(0.5)
    );
    assert_eq!(
        Value::Float(2.5).pow_numeric(&Value::Bool(true)),
        Value::Float(2.5)
    );
    assert_eq!(Value::Null.pow_numeric(&Value::Int(2)), Value::Null);
    assert_eq!(string("x").pow_numeric(&Value::Int(2)), string("x"));

    // value.rs:347 is unreachable: this arm is entered only for two Ints,
    // and Value::as_f64 is necessarily Some for both operands.
}

#[test]
fn value_numeric_methods_cover_saturation_nan_zero_division_and_fallbacks() {
    assert_eq!(
        Value::Int(i64::MAX).add_numeric(&Value::Int(1)),
        Value::Int(i64::MAX)
    );
    assert_eq!(
        Value::Int(i64::MIN).sub_numeric(&Value::Int(1)),
        Value::Int(i64::MIN)
    );
    assert_eq!(
        Value::Int(i64::MAX).mul_numeric(&Value::Int(2)),
        Value::Int(i64::MAX)
    );
    assert_eq!(
        Value::Bool(true).add_numeric(&Value::Int(2)),
        Value::Float(3.0)
    );
    assert_eq!(rational(1, 2).add_numeric(&rational(1, 3)), rational(5, 6));
    assert_eq!(rational(1, 2).sub_numeric(&rational(1, 3)), rational(1, 6));
    assert_eq!(rational(1, 2).mul_numeric(&rational(1, 3)), rational(1, 6));

    assert_eq!(
        Value::Float(7.0).div_numeric(&Value::Bool(false)),
        Value::Float(0.0)
    );
    assert_eq!(
        Value::Bool(true).div_numeric(&Value::Int(2)),
        Value::Float(0.5)
    );
    assert_eq!(rational(3, 4).div_numeric(&rational(1, 2)), rational(3, 2));
    assert_eq!(
        rational(3, 4).div_numeric(&rational(0, 1)),
        Value::Float(0.0)
    );

    assert_eq!(
        Value::Int(2).pow_numeric(&Value::Int(5_000_000_000)),
        Value::Float(f64::INFINITY)
    );
    let nan_mod = Value::Float(f64::NAN).mod_numeric(&Value::Int(3));
    assert!(
        matches!(nan_mod, Value::Float(f) if f.is_nan()),
        "NaN modulo propagates NaN for a finite nonzero divisor: {nan_mod:?}"
    );

    assert_eq!(string("x").add_numeric(&Value::Int(2)), Value::Int(2));
    assert_eq!(string("x").sub_numeric(&Value::Bool(true)), string("x"));
    assert_eq!(Value::Null.mul_numeric(&Value::Float(2.0)), Value::Null);
    assert_eq!(string("x").div_numeric(&Value::Bool(true)), string("x"));

    assert_eq!(
        Value::Int(50).clamp_numeric(&Value::Int(0), &Value::Int(10)),
        Value::Int(10)
    );
    assert_eq!(
        Value::Int(50).clamp_numeric(&Value::Int(10), &Value::Int(0)),
        Value::Int(10),
        "inverted integral bounds clamp to min and preserve Int"
    );
}

#[test]
fn value_bitwise_ops_cover_numeric_coercions_and_pass_throughs() {
    assert_eq!(
        Value::Bool(true).band_numeric(&Value::Float(3.9)),
        Value::Int(1)
    );
    assert_eq!(string("x").band_numeric(&Value::Int(1)), string("x"));

    assert_eq!(Value::Int(4).bor_numeric(&Value::Bool(true)), Value::Int(5));
    assert_eq!(Value::Null.bor_numeric(&Value::Bool(true)), Value::Null);

    assert_eq!(
        Value::Float(7.9).bxor_numeric(&Value::Int(3)),
        Value::Int(4)
    );
    assert_eq!(string("x").bxor_numeric(&Value::Int(3)), string("x"));

    // Shift counts wrap modulo 64, and float counts truncate through as_i64.
    assert_eq!(
        Value::Bool(true).blshift_numeric(&Value::Int(65)),
        Value::Int(2)
    );
    assert_eq!(
        Value::Int(-8).brshift_numeric(&Value::Float(1.9)),
        Value::Int(-4)
    );
    assert_eq!(Value::Null.blshift_numeric(&Value::Int(1)), Value::Null);
    assert_eq!(string("x").brshift_numeric(&Value::Int(1)), string("x"));
}

#[test]
fn value_clamp_and_note_predicates_cover_mixed_types() {
    assert_eq!(
        Value::Int(5).clamp_numeric(&Value::Float(0.0), &Value::Int(10)),
        Value::Float(5.0)
    );
    assert_eq!(
        Value::Bool(true).clamp_numeric(&Value::Int(0), &Value::Int(2)),
        Value::Float(1.0)
    );
    assert_eq!(
        string("x").clamp_numeric(&Value::Int(0), &Value::Int(1)),
        string("x")
    );

    let named = Value::Note(NoteValue::Name("eb4".to_string()));
    assert!(named.is_note());
    assert!(named.is_note_with_octave());
    assert!(string("c#").is_note());
    assert!(!string("c#").is_note_with_octave());
    assert!(!Value::Int(60).is_note());
    assert!(!Value::Null.is_note_with_octave());
    assert!(!Value::Note(NoteValue::Midi(60.0)).is_note());
}

#[test]
fn scalar_value_helpers_cover_remaining_edges() {
    assert_eq!(clamp_f64(4.0, 10.0, 0.0), 10.0);
    assert_eq!(lcm_i64(i64::MAX, 2), i64::MAX);

    assert_eq!(
        average_values(&[Value::Int(2), Value::Float(4.0), string("x")]),
        3.0
    );
    assert_eq!(average_values(&[string("x"), Value::Null]), 0.0);
    assert_eq!(average_values(&[]), 0.0);

    assert!(!is_note_with_octave_str("h4"));
    assert!(is_note_with_octave_str("c#4"));
    assert_eq!(
        split_at_value(1, &Value::Int(9)),
        (Value::Null, Value::Int(9))
    );
}

#[test]
fn base64_and_hash_codecs_cover_padding_and_decode_failures() {
    for text in ["", "f", "fo", "foo", "héllo wörld", "music 🎵"] {
        let encoded = unicode_to_base64(text);
        assert_eq!(
            base64_to_unicode(&encoded),
            Some(text.to_string()),
            "{text}"
        );
        assert_eq!(
            hash2code(&code2hash(text)),
            Some(text.to_string()),
            "{text}"
        );
    }
    assert_eq!(unicode_to_base64("f"), "Zg==");
    assert_eq!(unicode_to_base64("fo"), "Zm8=");
    assert_eq!(base64_to_unicode(" Zm\n8= "), Some("fo".to_string()));

    assert_eq!(base64_to_unicode("AA=A"), None);
    assert_eq!(base64_to_unicode("A==="), None);
    assert_eq!(base64_to_unicode("A"), None);
    assert_eq!(base64_to_unicode("abcde"), None);
    assert_eq!(base64_to_unicode("!!!"), None);
    assert_eq!(base64_to_unicode("/w=="), None, "invalid UTF-8 is rejected");
    assert_eq!(hash2code("%"), None);
    assert_eq!(hash2code("%A"), None);
    assert_eq!(hash2code("%GG"), None);
}

#[test]
fn base64_missing_padding_lowercase_hex_and_parse_numeral_edges() {
    assert_eq!(base64_to_unicode("Zg"), Some("f".to_string()));
    assert_eq!(base64_to_unicode("Zm8"), Some("fo".to_string()));
    assert_eq!(base64_to_unicode("Zm9v"), Some("foo".to_string()));
    assert_eq!(hash2code("Zg%3d%3d"), Some("f".to_string()));
    assert_eq!(hash2code("Zm8%3D"), Some("fo".to_string()));

    assert_eq!(parse_numeral_str(" 3.5 "), Some(3.5));
    assert_eq!(parse_numeral_str("inf"), Some(f64::INFINITY));
    assert_eq!(parse_numeral_str("-INF"), Some(f64::NEG_INFINITY));
    assert_eq!(parse_numeral_str("NaN"), None);
    assert_eq!(parse_numeral_str("c4"), Some(60.0));
    assert_eq!(parse_numeral_str("h4"), None);

    assert_eq!(parse_numeral_value(&Value::Float(2.5)), Some(2.5));
    assert_eq!(
        parse_numeral_value(&Value::Note(NoteValue::Midi(61.5))),
        Some(61.5)
    );
    assert_eq!(
        parse_numeral_value(&Value::Note(NoteValue::Name("a4".to_string()))),
        Some(69.0)
    );
    assert_eq!(parse_numeral_value(&string("62.5")), Some(62.5));
    assert_eq!(parse_numeral_value(&string("not-a-number")), None);
    assert_eq!(parse_numeral_value(&Value::List(vec![Value::Int(1)])), None);
}

#[test]
fn tonal_tokenization_and_value_to_midi_cover_remaining_value_forms() {
    assert_eq!(
        tokenize_note(" F#3 "),
        ("F".to_string(), "#".to_string(), Some(3))
    );
    for invalid in ["", "h4", "c4x", "4c"] {
        assert_eq!(
            tokenize_note(invalid),
            (String::new(), String::new(), None),
            "{invalid}"
        );
    }
    // tonal.rs:686 is unreachable: is_note_str has already guaranteed a
    // leading ASCII note letter before chars.next() is called.
    assert_eq!(get_accidentals_offset("#?b!"), 0);

    assert_eq!(value_to_midi(&rational(3, 2)), Some(1.5));
    assert_eq!(value_to_midi(&Value::Bool(true)), Some(1.0));
    assert_eq!(value_to_midi(&Value::Bool(false)), Some(0.0));
    assert_eq!(
        value_to_midi(&Value::Note(NoteValue::Midi(60.5))),
        Some(60.5)
    );
    assert_eq!(
        value_to_midi(&Value::Note(NoteValue::Name("c4".to_string()))),
        Some(60.0)
    );
    assert_eq!(
        value_to_midi(&Value::Note(NoteValue::Name("h4".to_string()))),
        None
    );
    assert_eq!(value_to_midi(&string("c4")), Some(60.0));
    assert_eq!(value_to_midi(&string("61.5")), Some(61.5));
    assert_eq!(value_to_midi(&string("not-a-note")), None);
    assert_eq!(value_to_midi(&Value::Int(60)), Some(60.0));
    assert_eq!(value_to_midi(&Value::Float(60.5)), Some(60.5));
    assert_eq!(value_to_midi(&Value::List(vec![Value::Int(60)])), None);
    assert_eq!(value_to_midi(&Value::Null), None);
}

#[test]
fn tonal_name_sound_index_and_solmization_wrappers_cover_edges() {
    assert_eq!(
        tokenize_note("eb"),
        ("e".to_string(), "b".to_string(), None)
    );
    assert_eq!(
        tokenize_note("Cbs-2"),
        ("C".to_string(), "bs".to_string(), Some(-2))
    );
    assert_eq!(
        tokenize_note("CBS4"),
        ("C".to_string(), "BS".to_string(), Some(4))
    );
    assert!(is_note("C#-1"));
    assert!(is_note_with_octave("c#4"));
    assert!(is_note_with_octave("c"));
    assert!(!is_note("c4x"));
    assert!(!is_note_with_octave("h4"));

    assert_eq!(midi_to_note(60.6), "c#4");
    assert_eq!(midi_to_note(-1.0), "b-2");
    assert_eq!(midi2note(60.5), "Db4");
    assert_eq!(midi2note(-2.0), "Bb-2");

    assert_eq!(sol2note(60, " solfeggio "), "Do4");
    assert_eq!(sol2note(60, "indian"), "Pa4");
    assert_eq!(sol2note(61, "german"), "Db4");
    assert_eq!(sol2note(60, "byzantine"), "Ni4");
    assert_eq!(sol2note(60, "japanese"), "Ho4");
    assert_eq!(sol2note(-1, "letters"), "B-2");
    assert_eq!(sol2note(-1, "unknown"), "B-2");

    assert_eq!(get_sound_index(f64::NAN, 4), 0);
    assert_eq!(get_sound_index(1.5, 4), 2);
    assert_eq!(get_sound_index(-1.0, 4), 3);
    assert_eq!(get_sound_index(5.0, 0), 0);
    assert_eq!(get_sound_index(5.0, -2), 0);
}

#[test]
fn control_value_to_midi_obeys_priority_and_skips_unplayable_entries() {
    let freq_first = control(&[("freq", Value::Float(440.0)), ("note", Value::Int(60))]);
    assert_close(control_value_to_midi(&freq_first).unwrap(), 69.0);

    let invalid_freq = control(&[("freq", Value::Float(0.0)), ("note", Value::Int(60))]);
    assert_eq!(control_value_to_midi(&invalid_freq), None);

    let via_n = control(&[
        ("note", Value::Null),
        ("n", string("a4")),
        ("value", Value::Int(0)),
    ]);
    assert_close(control_value_to_midi(&via_n).unwrap(), 69.0);

    let via_value = control(&[
        ("note", string("h4")),
        ("n", Value::Null),
        ("value", Value::Float(61.5)),
    ]);
    assert_close(control_value_to_midi(&via_value).unwrap(), 61.5);

    let none = control(&[
        ("note", string("h4")),
        ("n", Value::Null),
        ("value", Value::Null),
    ]);
    assert_eq!(control_value_to_midi(&none), None);
    assert_eq!(control_value_to_midi(&ControlMap::new()), None);
}

#[test]
fn frequency_helpers_cover_lists_and_control_fallbacks() {
    let list = Value::List(vec![Value::Int(69), Value::Int(60)]);
    assert_close(get_frequency(&list).unwrap(), 440.0);
    assert_close(get_freq(&list).unwrap(), 440.0);
    assert_eq!(get_frequency(&Value::List(vec![])), None);

    assert_close(get_frequency(&string("a4")).unwrap(), 440.0);
    assert_close(get_frequency(&Value::Int(69)).unwrap(), 440.0);
    assert_eq!(get_frequency(&string("not-a-note")), None);

    let explicit = control(&[("freq", Value::Float(123.25)), ("note", Value::Int(60))]);
    assert_eq!(get_frequency_control(&explicit), Some(123.25));
    let derived = control(&[("note", string("a4"))]);
    assert_close(get_frequency_control(&derived).unwrap(), 440.0);
    let non_numeric_freq = control(&[("freq", string("bad")), ("note", Value::Int(69))]);
    assert_close(get_frequency_control(&non_numeric_freq).unwrap(), 440.0);
    assert_eq!(get_frequency_control(&ControlMap::new()), None);
}

#[test]
fn playable_note_helpers_cover_notes_lists_and_control_priority() {
    let note = Value::Note(NoteValue::Name("c4".to_string()));
    assert_eq!(get_playable_note_value(&note), Some(note));
    let list = Value::List(vec![string("c4"), Value::Int(69)]);
    assert_eq!(get_playable_note_value(&list), Some(string("c4")));
    assert_eq!(get_playable_note_value(&Value::List(vec![])), None);

    let via_note = control(&[("note", string("c4")), ("n", Value::Int(69))]);
    assert_eq!(
        get_playable_note_value_control(&via_note),
        Some(string("c4"))
    );

    let via_n = control(&[("note", Value::Null), ("n", Value::Int(69))]);
    let playable = get_playable_note_value_control(&via_n).unwrap();
    assert_close(playable.as_f64().unwrap(), 440.0);

    let via_value = control(&[
        ("note", string("not-a-note")),
        ("n", Value::Null),
        ("value", string("a4")),
    ]);
    assert_eq!(
        get_playable_note_value_control(&via_value),
        Some(string("a4"))
    );
    assert_eq!(get_playable_note_value_control(&ControlMap::new()), None);
}

#[test]
fn tonal_scale_descriptor_and_chord_fallbacks_cover_invalid_symbols() {
    let (root, intervals) = parse_scale_descriptor("h:minor");
    assert_eq!(root, 60, "invalid roots fall back to C4");
    assert_eq!(intervals, scale_intervals("minor"));
    let (root, intervals) = parse_scale_descriptor("C#4:major");
    assert_eq!(root, 61);
    assert_eq!(intervals, scale_intervals("major"));
    let (root, intervals) = parse_scale_descriptor(" dorian ");
    assert_eq!(root, 60, "mode-only descriptors use the C4 default root");
    assert_eq!(intervals, scale_intervals("dorian"));

    let invalid = pure(Value::String("z9".to_string()));
    assert_eq!(
        invalid.voicing().first_cycle()[0].value,
        Value::String("z9".to_string()),
        "invalid chord symbols pass through voicing unchanged"
    );
    assert_eq!(
        invalid.root_notes(4).first_cycle()[0].value,
        Value::String("z9".to_string()),
        "invalid chord symbols pass through root_notes unchanged"
    );

    let valid_root = pure(Value::String("G7".to_string())).root_notes(3);
    assert_eq!(
        valid_root.first_cycle()[0].value,
        Value::Note(NoteValue::Midi(55.0))
    );
    let empty_list = pure(Value::List(Vec::new())).root_notes(4);
    assert_eq!(empty_list.first_cycle()[0].value, Value::Null);
    let scalar = pure(Value::Int(9)).root_notes(4);
    assert_eq!(scalar.first_cycle()[0].value, Value::Int(9));
}

#[test]
fn arp_single_note_modes_and_index_passthrough_cover_boundaries() {
    for mode in ["updown", "downup", "firstlast"] {
        assert_eq!(arp_mode_order(mode, 1, Time::zero(), 0), vec![0], "{mode}");
    }

    let empty = pure(Value::List(Vec::new()));
    assert!(arp_indices(&empty, &pure(0i64)).first_cycle().is_empty());
    let scalar = pure(string("bd"));
    let haps = arp_indices(&scalar, &pure(0i64)).first_cycle();
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, string("bd"));

    // tonal.rs:998 is unreachable through arp: lift_a2_both only forwards
    // nonempty part intersections. If both wholes are present their nonempty
    // intersection is required; if either whole is absent the combined whole
    // is None, so squeeze_ordered uses the nonempty part instead. Thus its
    // `dur <= 0` defensive guard cannot be reached through the public wrapper.
    let _ = midi_to_freq(60.0);
}
