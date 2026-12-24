//! Round-2 compiler-branch suite for `silverwave-mini`.
//!
//! Covers `compile_tpat` arms that are awkward or impossible to reach
//! through mini-notation source text (silent polymeter step overrides,
//! silent enum bounds, empty seq/choose/stack nodes, non-atom repeat
//! counts, out-of-range degrade probabilities, and wrong-arity mondo
//! calls) by constructing `TPat` ASTs directly through the public API.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use silverwave_core::{
    ControlMap, NoteValue, Rational, State, Time, TimeSpan, TrigCondition, Value,
};
use silverwave_mini::{MiniTarget, SourceOrigin, TPat, compile_tpat};

fn atom_str(v: &str) -> TPat<String> {
    TPat::Atom {
        value: v.to_string(),
        span: 0..0,
    }
}

fn state_with(name: &str, v: Value) -> State {
    let mut controls = ControlMap::new();
    controls.insert(name.to_string(), v);
    State::new(TimeSpan::cycle_of(Time::zero())).with_controls(controls)
}

fn str_vals(pat: &silverwave_core::Pattern<String>) -> Vec<String> {
    pat.first_cycle().iter().map(|h| h.value.clone()).collect()
}

#[test]
fn compiler_polymeter_silent_steps_override_falls_back_to_intrinsic() {
    // Steps pattern that emits nothing: step_override stays None and
    // polymeter falls back to the first layer's intrinsic step count
    // (compiler.rs:209-216, the `.map` on an empty first cycle).
    let ast = TPat::<String>::Polymeter {
        layers: vec![atom_str("bd"), atom_str("sd")],
        steps: Some(Box::new(TPat::<Rational>::Silence { span: 0..0 })),
        span: 0..0,
    };
    let pat = compile_tpat(&ast, &SourceOrigin::root());
    assert_eq!(str_vals(&pat), vec!["bd".to_string(), "sd".to_string()]);
}

#[test]
fn compiler_enum_silent_bounds_compile_to_silence() {
    // Missing start bound (compiler.rs:288-290 else arm).
    let no_start = TPat::<i64>::EnumFromTo {
        start: Box::new(TPat::Silence { span: 0..0 }),
        step: None,
        end: Box::new(TPat::Atom {
            value: 3,
            span: 0..0,
        }),
        span: 0..0,
    };
    assert!(
        compile_tpat(&no_start, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );

    // Missing end bound takes the same arm.
    let no_end = TPat::<i64>::EnumFromTo {
        start: Box::new(TPat::Atom {
            value: 1,
            span: 0..0,
        }),
        step: None,
        end: Box::new(TPat::Silence { span: 0..0 }),
        span: 0..0,
    };
    assert!(
        compile_tpat(&no_end, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );
}

#[test]
fn compiler_seq_empty_and_nonatom_repeat_count() {
    // Empty sequence compiles to silence (336-338).
    let empty_seq = TPat::<String>::Seq {
        items: Vec::new(),
        span: 0..0,
    };
    assert!(
        compile_tpat(&empty_seq, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );

    // A repeat whose count is not a constant atom compiles through the
    // patterned ply path (369), which yields nothing for a silent count;
    // the following step still sounds in the second half.
    let ast = TPat::<String>::Seq {
        items: vec![
            TPat::Repeat {
                count: Box::new(TPat::<usize>::Silence { span: 0..0 }),
                inner: Box::new(atom_str("bd")),
                span: 0..0,
            },
            atom_str("sd"),
        ],
        span: 0..0,
    };
    let pat = compile_tpat(&ast, &SourceOrigin::root());
    let haps = pat.first_cycle();
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, "sd");
    assert_eq!(haps[0].part.begin, Rational::new_const(1, 2));
}

#[test]
fn compiler_degrade_probability_clamps_to_endpoints() {
    // prob > 1 clamps to 1.0: `time_to_rand_seeded < 1.0` always, so the
    // `>= clamped` filter (264-268) keeps nothing.
    let dropped = TPat::<String>::DegradeBy {
        prob: Box::new(TPat::Atom {
            value: 2.0f64,
            span: 0..0,
        }),
        seed_salt: 0,
        inner: Box::new(atom_str("bd")),
        span: 0..0,
    };
    assert!(
        compile_tpat(&dropped, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );

    // prob < 0 clamps to 0.0: every event passes the filter.
    let kept = TPat::<String>::DegradeBy {
        prob: Box::new(TPat::Atom {
            value: -1.0f64,
            span: 0..0,
        }),
        seed_salt: 0,
        inner: Box::new(atom_str("bd")),
        span: 0..0,
    };
    assert_eq!(
        str_vals(&compile_tpat(&kept, &SourceOrigin::root())),
        vec!["bd".to_string()]
    );
}

#[test]
fn compiler_empty_choose_stack_and_slowcat_are_silence() {
    let choose_empty = TPat::<String>::Choose {
        options: Vec::new(),
        span: 0..0,
    };
    assert!(
        compile_tpat(&choose_empty, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );

    let stack_empty = TPat::<String>::Stack {
        layers: Vec::new(),
        span: 0..0,
    };
    assert!(
        compile_tpat(&stack_empty, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );

    let slowcat_empty = TPat::<String>::Slowcat {
        items: Vec::new(),
        span: 0..0,
    };
    assert!(
        compile_tpat(&slowcat_empty, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );
}

#[test]
fn compiler_mondo_wrong_arity_falls_into_default_arm() {
    // `(fast bd)` has too few args for the fast arm (394) and lands in the
    // default fastcat-of-args arm (423-425).
    let fast_one = TPat::<String>::MondoCall {
        func: "fast".to_string(),
        args: vec![atom_str("bd")],
        span: 0..0,
    };
    assert_eq!(
        str_vals(&compile_tpat(&fast_one, &SourceOrigin::root())),
        vec!["bd".to_string()]
    );

    // `(slow)` with no args hits the default arm's silence (421-422).
    let slow_none = TPat::<String>::MondoCall {
        func: "slow".to_string(),
        args: Vec::new(),
        span: 0..0,
    };
    assert!(
        compile_tpat(&slow_none, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );

    // `(cat)` with no args routes to slowcat's empty guard.
    let cat_none = TPat::<String>::MondoCall {
        func: "cat".to_string(),
        args: Vec::new(),
        span: 0..0,
    };
    assert!(
        compile_tpat(&cat_none, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );
}

#[test]
fn compiler_var_local_time_and_value_sample_index_direct() {
    // local_time var (180 true arm) resolves through the local-time
    // transform and still emits the control value.
    let ast = TPat::<String>::Var {
        name: "x".to_string(),
        local_time: true,
        span: 0..0,
    };
    let pat = compile_tpat(&ast, &SourceOrigin::root());
    let haps = pat.query(&state_with("x", Value::String("bd".to_string())));
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, "bd");

    // Value sample-index on a non-string value returns it unchanged
    // (compiler.rs:130-134 other arm) via a directly built AST.
    let ast = TPat::<Value>::SampleIndex {
        target: Box::new(TPat::Atom {
            value: Value::Int(3),
            span: 0..0,
        }),
        index: Box::new(TPat::Atom {
            value: 2usize,
            span: 0..0,
        }),
        span: 0..0,
    };
    let pat = compile_tpat(&ast, &SourceOrigin::root());
    assert_eq!(pat.first_cycle()[0].value, Value::Int(3));
}

fn atom_isize(v: isize) -> TPat<isize> {
    TPat::Atom {
        value: v,
        span: 0..0,
    }
}

#[test]
fn compiler_euclid_offset_none_and_some_direct() {
    // No offset: rotation defaults to 0 (302-305 unwrap_or_else arm) and
    // euclid_rot(3, 8, 0) strikes 3 times in the cycle.
    let plain = TPat::<String>::Euclid {
        pulses: Box::new(atom_isize(3)),
        steps: Box::new(atom_isize(8)),
        offset: None,
        inner: Box::new(atom_str("bd")),
        span: 0..0,
    };
    let pat = compile_tpat(&plain, &SourceOrigin::root());
    assert_eq!(pat.first_cycle().len(), 3);

    // Explicit offset 2 rotates the struck steps: still 3 hits, but the
    // first onset lands on a later step than in the unrotated pattern.
    let rotated = TPat::<String>::Euclid {
        pulses: Box::new(atom_isize(3)),
        steps: Box::new(atom_isize(8)),
        offset: Some(Box::new(atom_isize(2))),
        inner: Box::new(atom_str("bd")),
        span: 0..0,
    };
    let pat = compile_tpat(&rotated, &SourceOrigin::root());
    let haps = pat.first_cycle();
    assert_eq!(haps.len(), 3);
    let plain_first = compile_tpat(&plain, &SourceOrigin::root()).first_cycle()[0]
        .part
        .begin;
    assert_ne!(haps[0].part.begin, plain_first);
}

#[test]
fn compiler_trigcond_and_elongate_top_level_direct() {
    // @1:2 fires only on even cycles relative to activation 0 (242-247).
    let trig = TPat::<String>::TrigCond {
        cond: TrigCondition::Ratio { a: 1, b: 2 },
        inner: Box::new(atom_str("bd")),
        span: 0..0,
    };
    let pat = compile_tpat(&trig, &SourceOrigin::root());
    assert_eq!(str_vals(&pat), vec!["bd".to_string()]);
    assert!(pat.query_arc(Time::one(), Time::from_integer(2)).is_empty());

    // Top-level elongate only attaches the location; the weight is
    // consumed by sequence folding, which is absent here (238-241).
    let elong = TPat::<String>::Elongate {
        weight: Rational::from_integer(2),
        inner: Box::new(atom_str("bd")),
        span: 0..0,
    };
    let pat = compile_tpat(&elong, &SourceOrigin::root());
    assert_eq!(str_vals(&pat), vec!["bd".to_string()]);
}

#[test]
fn mini_target_impls_cover_every_type_and_method() {
    // The `MiniTarget` trait is public API: every target type's
    // state-var lookup, sample-index application, and chord-symbol
    // lowering is exercised directly (some arms are unreachable
    // through mini-notation source for a given target type).
    let str_state = |v: Value| state_with("x", v);

    // String: every scalar control stringifies; composite/bool do not.
    assert_eq!(
        String::from_state_var("x", &str_state(Value::String("bd".into()))).as_deref(),
        Some("bd")
    );
    assert_eq!(
        String::from_state_var("x", &str_state(Value::Int(3))).as_deref(),
        Some("3")
    );
    assert!(String::from_state_var("x", &str_state(Value::Float(1.5))).is_some());
    assert!(
        String::from_state_var("x", &str_state(Value::Rational(Rational::new_const(1, 2))))
            .is_some()
    );
    assert_eq!(
        String::from_state_var("x", &str_state(Value::Bool(true))),
        None
    );
    assert_eq!(
        String::from_state_var("x", &str_state(Value::Note(NoteValue::Midi(60.0)))),
        None
    );
    assert_eq!(
        String::from_state_var("missing", &str_state(Value::Int(1))),
        None
    );
    assert_eq!(String::apply_sample_index(&"bd".to_string(), 2), "bd:2");
    assert_eq!(
        String::from_chord_symbol("anything").as_deref(),
        Some("anything")
    );

    // i64 / isize: integer state vars, additive sample index, chord roots.
    assert_eq!(i64::from_state_var("x", &str_state(Value::Int(7))), Some(7));
    assert_eq!(
        i64::from_state_var("x", &str_state(Value::String("bd".into()))),
        None
    );
    assert_eq!(i64::apply_sample_index(&5, 2), 7);
    assert_eq!(i64::from_chord_symbol("C"), Some(60));
    assert_eq!(i64::from_chord_symbol("Hxyz"), None);

    assert_eq!(
        isize::from_state_var("x", &str_state(Value::Int(7))),
        Some(7)
    );
    assert_eq!(isize::apply_sample_index(&5, 2), 7);
    assert_eq!(isize::from_chord_symbol("C"), Some(60));
    assert_eq!(isize::from_chord_symbol("Hxyz"), None);

    // usize: negative state vars clamp to 0; the sample index IS the value.
    assert_eq!(
        usize::from_state_var("x", &str_state(Value::Int(-3))),
        Some(0)
    );
    assert_eq!(usize::apply_sample_index(&99, 2), 2);
    assert_eq!(usize::from_chord_symbol("C"), Some(60));
    assert_eq!(usize::from_chord_symbol("Hxyz"), None);

    // f64: float state vars and additive index.
    assert_eq!(
        f64::from_state_var("x", &str_state(Value::Float(1.5))),
        Some(1.5)
    );
    assert_eq!(f64::apply_sample_index(&1.5, 2), 3.5);
    assert_eq!(f64::from_chord_symbol("C"), Some(60.0));
    assert_eq!(f64::from_chord_symbol("Hxyz"), None);

    // Rational: rational state vars and additive index.
    assert_eq!(
        Rational::from_state_var("x", &str_state(Value::Rational(Rational::new_const(1, 2)))),
        Some(Rational::new_const(1, 2))
    );
    assert_eq!(
        Rational::apply_sample_index(&Rational::new_const(1, 2), 2),
        Rational::new_const(5, 2)
    );
    assert_eq!(
        Rational::from_chord_symbol("C"),
        Some(Rational::from_integer(60))
    );
    assert_eq!(Rational::from_chord_symbol("Hxyz"), None);

    // Value: pass-through state vars, string-only sample indexing,
    // chord symbols expand to a list of note values.
    assert_eq!(
        Value::from_state_var("x", &str_state(Value::Int(3))),
        Some(Value::Int(3))
    );
    assert_eq!(
        Value::String("bd".into()).apply_sample_index(2),
        Value::String("bd:2".into())
    );
    assert_eq!(Value::Int(3).apply_sample_index(2), Value::Int(3));
    match Value::from_chord_symbol("C") {
        Some(Value::List(notes)) => {
            assert_eq!(
                notes,
                vec![
                    Value::Note(NoteValue::Midi(60.0)),
                    Value::Note(NoteValue::Midi(64.0)),
                    Value::Note(NoteValue::Midi(67.0)),
                ]
            );
        }
        other => panic!("expected chord note list, got {other:?}"),
    }
    assert_eq!(Value::from_chord_symbol("Hxyz"), None);
}
