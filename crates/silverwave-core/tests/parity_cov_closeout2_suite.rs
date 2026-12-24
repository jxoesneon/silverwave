//! Round-6 coverage close-out for core parity utilities.
//!
//! The tests use only public constructors and query APIs. Two defensive
//! stepwise arms are intentionally not fabricated: `shrinklist_n`'s empty
//! `ranges` fallback cannot follow its first iteration, and the two empty
//! Euclidean-rhythm guards are dominated by `pulses > 0 && steps > 0`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    BoxedFn, Context, ControlMap, Hap, NoteValue, Pattern, PatternApplicative, PatternMonad,
    Rational, SignalRange, State, Time, TimeSpan, Value, app_whole, eqt, fastcat, gt, gte,
    lift_a2_both, lift_a2_left, lift_a2_right, lt, lte, morph, net, partials, perx, pure,
    reset_join, restart_join, s, stack_center, stack_repeat, stack_right, sweep_line_join,
};

fn q<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<Hap<T>> {
    pat.query_arc(begin, end)
}

fn vals<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    q(pat, begin, end).into_iter().map(|h| h.value).collect()
}

fn one() -> Time {
    Time::one()
}

fn two() -> Time {
    Time::from_integer(2)
}

fn span(begin: Time, end: Time) -> TimeSpan {
    TimeSpan { begin, end }
}

fn zero_whole_pattern() -> Pattern<i64> {
    Pattern::new(|state| {
        vec![Hap::discrete(
            span(Time::zero(), Time::zero()),
            state.span,
            1,
            Context::empty(),
        )]
    })
}

#[test]
fn scalar_arithmetic_and_free_comparison_wrappers() {
    let p = fastcat(vec![pure(10.0f64), pure(4.0)]);
    assert_eq!(
        vals(&p.sub_scalar(1.5), Time::zero(), one()),
        vec![8.5, 2.5]
    );
    assert_eq!(
        vals(&p.div_scalar(2.0), Time::zero(), one()),
        vec![5.0, 2.0]
    );
    assert_eq!(
        vals(&p.mod_scalar(3.0), Time::zero(), one()),
        vec![1.0, 1.0]
    );
    assert_eq!(
        vals(&pure(7.0f64).mod_scalar(0.0), Time::zero(), one()),
        vec![0.0]
    );

    let a = fastcat(vec![pure(1.0f64), pure(5.0), pure(3.0)]);
    let b = fastcat(vec![pure(2.0f64), pure(5.0), pure(2.0)]);
    assert_eq!(
        vals(&lt(&a, &b), Time::zero(), one()),
        vec![true, false, false]
    );
    assert_eq!(
        vals(&gt(&a, &b), Time::zero(), one()),
        vec![false, false, true]
    );
    assert_eq!(
        vals(&lte(&a, &b), Time::zero(), one()),
        vec![true, true, false]
    );
    assert_eq!(
        vals(&gte(&a, &b), Time::zero(), one()),
        vec![false, true, true]
    );
    assert_eq!(
        vals(&eqt(&a, &b), Time::zero(), one()),
        vec![false, true, false]
    );
    assert_eq!(
        vals(&net(&a, &b), Time::zero(), one()),
        vec![true, false, true]
    );
}

#[test]
fn remaining_value_binary_methods_and_clamp() {
    assert_eq!(
        vals(
            &pure(Value::Int(10)).sub(&pure(Value::Int(3))),
            Time::zero(),
            one()
        ),
        vec![Value::Int(7)]
    );
    assert_eq!(
        vals(
            &pure(Value::Int(12)).div(&pure(Value::Int(4))),
            Time::zero(),
            one()
        ),
        vec![Value::Float(3.0)]
    );
    assert_eq!(
        vals(
            &pure(Value::Int(2)).pow(&pure(Value::Int(3))),
            Time::zero(),
            one()
        ),
        vec![Value::Int(8)]
    );
    assert_eq!(
        vals(
            &pure(Value::Int(12)).bor(&pure(Value::Int(10))),
            Time::zero(),
            one()
        ),
        vec![Value::Int(14)]
    );
    assert_eq!(
        vals(
            &pure(Value::Int(12)).bxor(&pure(Value::Int(10))),
            Time::zero(),
            one()
        ),
        vec![Value::Int(6)]
    );
    assert_eq!(
        vals(
            &pure(Value::Int(1)).blshift(&pure(Value::Int(3))),
            Time::zero(),
            one()
        ),
        vec![Value::Int(8)]
    );
    assert_eq!(
        vals(
            &pure(Value::Int(-8)).brshift(&pure(Value::Int(1))),
            Time::zero(),
            one()
        ),
        vec![Value::Int(-4)]
    );
    assert_eq!(
        vals(
            &pure(Value::Int(50)).clamp_value(Value::Int(0), Value::Int(10)),
            Time::zero(),
            one()
        ),
        vec![Value::Int(10)]
    );
    assert_eq!(
        vals(
            &pure(Value::Float(-2.0)).clamp_value(Value::Float(0.0), Value::Float(1.0)),
            Time::zero(),
            one()
        ),
        vec![Value::Float(0.0)]
    );
}

#[test]
fn empty_ratio_control_brak_and_zero_period_morph() {
    assert_eq!(
        vals(&pure(Vec::<f64>::new()).ratio(), Time::zero(), one()),
        vec![0.0]
    );

    let braked = s("bd").brak();
    let haps = q(&braked, Time::zero(), two());
    assert_eq!(haps.len(), 2);
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(haps[1].part.begin, Rational::new_const(5, 4));

    for period in [Time::zero(), -Time::one()] {
        let faded = morph(&pure("a"), &pure("b"), period);
        assert_eq!(vals(&faded, Time::zero(), one()), vec!["a"]);
    }
}

#[test]
fn ply_for_each_empty_and_zero_duration_guards() {
    let pat = fastcat(vec![pure(1i64), pure(2)]);
    for count in [Time::zero(), -Time::one()] {
        assert!(
            q(
                &pat.ply_for_each(count, |v, k| v + k as i64),
                Time::zero(),
                one()
            )
            .is_empty()
        );
    }

    // A zero-duration whole makes every proposed repetition span invalid.
    let zero = zero_whole_pattern().ply_for_each(two(), |v, k| v + k as i64);
    assert!(q(&zero, Time::zero(), one()).is_empty());
}

#[test]
fn repeat_cycles_nonpositive_and_step_bind_zero_duration() {
    let pat = pure(7i64);
    for count in [0, -2] {
        assert!(q(&pat.repeat_cycles(count), Time::zero(), two()).is_empty());
    }

    let bound = zero_whole_pattern().step_bind(|v| pure(*v));
    assert!(q(&bound, Time::zero(), one()).is_empty());
}

#[test]
fn shrinklist_stops_when_windows_leave_the_cycle() {
    let pat = fastcat(vec![pure(1i64), pure(2), pure(3), pure(4)]);
    let positive = pat.shrinklist_n(Time::from_integer(8), 4);
    assert_eq!(positive.len(), 1);
    assert_eq!(vals(&positive[0], Time::zero(), one()), vec![1, 2, 3, 4]);

    let negative = pat.shrinklist_n(-Time::from_integer(8), 4);
    assert_eq!(negative.len(), 1);
    assert_eq!(vals(&negative[0], Time::zero(), one()), vec![1, 2, 3, 4]);
}

#[test]
fn stack_alignment_empty_and_singleton_fast_paths() {
    let empty_right: Pattern<i64> = stack_right(vec![]);
    let empty_center: Pattern<i64> = stack_center(vec![]);
    let empty_repeat: Pattern<i64> = stack_repeat(vec![]);
    for empty in [empty_right, empty_center, empty_repeat] {
        assert!(q(&empty, Time::zero(), two()).is_empty());
    }

    for singleton in [
        stack_right(vec![pure(9i64)]),
        stack_center(vec![pure(9i64)]),
    ] {
        assert_eq!(
            q(&singleton, Time::zero(), one()),
            q(&pure(9), Time::zero(), one())
        );
    }
}

#[test]
fn perx_zero_duration_and_signal_range_methods() {
    let zero_state = State::new(span(Time::zero(), Time::zero()));
    let haps = perx().query(&zero_state);
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, 0.0);
    assert!(haps[0].whole.is_none());

    let ranged = vals(&pure(0.25f64).range(10.0, 20.0), Time::zero(), one());
    assert_eq!(ranged, vec![12.5]);
    let exponential = vals(&pure(0.5f64).rangex(1.0, 100.0), Time::zero(), one());
    assert_eq!(exponential.len(), 1);
    assert!((exponential[0] - 10.0).abs() < 1e-9, "{exponential:?}");
}

#[test]
fn signal_range_default_trait_methods_are_publicly_reachable() {
    let uni = fastcat(vec![pure(0.0f64), pure(0.5), pure(1.0)]);
    let to_bipolar = <Pattern<f64> as SignalRange>::to_bipolar(&uni);
    assert_eq!(vals(&to_bipolar, Time::zero(), one()), vec![-1.0, 0.0, 1.0]);

    let bi = fastcat(vec![pure(-1.0f64), pure(0.0), pure(1.0)]);
    let from_bipolar = <Pattern<f64> as SignalRange>::from_bipolar(&bi);
    assert_eq!(
        vals(&from_bipolar, Time::zero(), one()),
        vec![0.0, 0.5, 1.0]
    );
}

#[test]
fn list_valued_control_helpers_use_shared_list_renderer() {
    let pat = partials(vec![1.0, 0.5]);
    let haps = q(&pat, Time::zero(), one());
    assert_eq!(haps.len(), 1);
    assert_eq!(
        haps[0].value.get("partials"),
        Some(&Value::List(vec![Value::Float(1.0), Value::Float(0.5)]))
    );

    let method = pure(ControlMap::new()).partials(vec![0.25]);
    assert_eq!(
        q(&method, Time::zero(), one())[0].value.get("partials"),
        Some(&Value::List(vec![Value::Float(0.25)]))
    );

    let phased = pure(ControlMap::new()).phases(vec![0.25, 0.75]);
    assert_eq!(
        q(&phased, Time::zero(), one())[0].value.get("phases"),
        Some(&Value::List(vec![Value::Float(0.25), Value::Float(0.75)]))
    );
}

#[test]
fn stringify_every_value_variant_and_json_list_elements() {
    let values = fastcat(vec![
        pure(Value::String("plain".to_string())),
        pure(Value::Note(NoteValue::Name("c4".to_string()))),
        pure(Value::Note(NoteValue::Midi(61.0))),
        pure(Value::Int(-2)),
        pure(Value::Float(2.5)),
        pure(Value::Rational(Rational::new_const(1, 2))),
        pure(Value::Bool(true)),
        pure(Value::Null),
        pure(Value::List(vec![
            Value::String("a\"b".to_string()),
            Value::Note(NoteValue::Name("d4".to_string())),
            Value::Note(NoteValue::Midi(62.0)),
            Value::List(vec![
                Value::String("nested".to_string()),
                Value::Bool(false),
            ]),
        ])),
    ]);
    assert_eq!(
        vals(&values.stringify_values(), Time::zero(), one()),
        vec![
            "plain",
            "c4",
            "61",
            "-2",
            "2.5",
            "1/2",
            "true",
            "null",
            "[\"a\\\"b\",\"d4\",62,[\"nested\",false]]",
        ]
    );
}

fn exercise_algebra_variants<T>(a: T, b: T)
where
    T: Clone + Send + Sync + 'static,
{
    let pa = pure(a.clone());
    let pb = pure(b.clone());
    assert_eq!(lift_a2_both(&pa, &pb, |_, _| 1usize).first_cycle().len(), 1);
    assert_eq!(lift_a2_left(&pa, &pb, |_, _| 2usize).first_cycle().len(), 1);
    assert_eq!(
        lift_a2_right(&pa, &pb, |_, _| 3usize).first_cycle().len(),
        1
    );

    let nested: Pattern<Pattern<T>> = fastcat(vec![pure(pure(a)), pure(pure(b))]);
    assert_eq!(
        <Pattern<T> as PatternMonad<T>>::unwrap(&nested)
            .first_cycle()
            .len(),
        2
    );
    assert_eq!(
        <Pattern<T> as PatternMonad<T>>::inner_join(&nested)
            .first_cycle()
            .len(),
        2
    );
    assert_eq!(
        <Pattern<T> as PatternMonad<T>>::outer_join(&nested)
            .first_cycle()
            .len(),
        2
    );
    assert_eq!(
        <Pattern<T> as PatternMonad<T>>::squeeze_join(&nested)
            .first_cycle()
            .len(),
        2
    );
    assert_eq!(reset_join(&nested).first_cycle().len(), 2);
    assert_eq!(restart_join(&nested).first_cycle().len(), 2);
}

#[test]
fn algebra_instantiations_for_string_value_float_and_bool() {
    exercise_algebra_variants("a".to_string(), "b".to_string());
    exercise_algebra_variants(Value::Int(1), Value::Int(2));
    exercise_algebra_variants(1.5f64, 2.5f64);
    exercise_algebra_variants(false, true);

    let left = vec![
        Hap::discrete(
            span(Time::zero(), one()),
            span(Rational::new_const(1, 2), one()),
            "late".to_string(),
            Context::empty(),
        ),
        Hap::discrete(
            span(Time::zero(), one()),
            span(Time::zero(), Rational::new_const(1, 2)),
            "early".to_string(),
            Context::empty(),
        ),
    ];
    let right = vec![Hap::discrete(
        span(Time::zero(), one()),
        span(Rational::new_const(1, 4), Rational::new_const(3, 4)),
        Value::Int(7),
        Context::empty(),
    )];
    let joined = sweep_line_join(
        left,
        right,
        |s: &String, v: &Value| alloc::format!("{s}:{}", v.as_i64().unwrap_or(0)),
        |wa, wb| match (wa, wb) {
            (Some(a), Some(b)) => match a.intersection(b) {
                Some(w) => (true, Some(w)),
                None => (false, None),
            },
            _ => (true, None),
        },
    );
    assert_eq!(
        joined.iter().map(|h| h.value.as_str()).collect::<Vec<_>>(),
        vec!["early:7", "late:7"]
    );

    let numeric = sweep_line_join(
        vec![Hap::continuous(
            span(Time::zero(), one()),
            1.5f64,
            Context::empty(),
        )],
        vec![Hap::continuous(
            span(Time::zero(), one()),
            true,
            Context::empty(),
        )],
        |x: &f64, b: &bool| x + if *b { 0.5 } else { 0.0 },
        |_, _| (true, None),
    );
    assert_eq!(numeric.len(), 1);
    assert_eq!(numeric[0].value, 2.0);
    assert!(numeric[0].whole.is_none());
}

#[test]
fn applicative_variants_for_string_value_float_and_bool() {
    let string_funcs: Pattern<BoxedFn<String, Value>> =
        pure(Arc::new(|s: &String| Value::String(s.to_uppercase())));
    let strings = pure("bd".to_string());
    assert_eq!(
        string_funcs.app_both(&strings).first_cycle()[0].value,
        Value::String("BD".to_string())
    );
    assert_eq!(string_funcs.app_left(&strings).first_cycle().len(), 1);
    assert_eq!(string_funcs.app_right(&strings).first_cycle().len(), 1);
    assert_eq!(
        app_whole(|whole, _| whole, &string_funcs, &strings)
            .first_cycle()
            .len(),
        1
    );

    let float_funcs: Pattern<BoxedFn<f64, bool>> = pure(Arc::new(|x: &f64| *x > 0.0));
    let floats = pure(-1.0f64);
    assert!(!float_funcs.app_both(&floats).first_cycle()[0].value);
    assert_eq!(float_funcs.app_left(&floats).first_cycle().len(), 1);
    assert_eq!(float_funcs.app_right(&floats).first_cycle().len(), 1);
}
