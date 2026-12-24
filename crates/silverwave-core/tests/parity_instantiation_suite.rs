//! Per-instantiation parity suite for `stepwise.rs`, `algebra.rs`, and `span.rs`.
//!
//! The baseline lcov reports these files at 100% DA coverage, but the
//! llvm-cov JSON summary (which counts regions/lines per generic
//! instantiation) shows a handful of missed expanded lines: stepwise.rs
//! 350 lines / 6 missed, algebra.rs 415 / 5 missed, span.rs 155 / 1 missed.
//! Those misses are generic segments that are executed under some type
//! parameters (mostly `i64`) but never under others. This suite exercises
//! every public generic path in the three files under the type parameters
//! that were missing or thin in the existing suites: `String`, `Value`,
//! `f64`, `bool`, `Rational`, `i32`, `u32`, plus nested
//! `Pattern<Pattern<_>>`, `Pattern<Vec<_>>`, and `ControlMap` instantiations.

use std::collections::BTreeSet;
use std::sync::Arc as StdArc;

use silverwave_core::{
    BoxedFn, Context, ControlMap, ControlPattern, Event, Hap, Pattern, PatternApplicative,
    PatternFunctor, PatternMonad, PatternTrigJoin, Rational, SamplePatternOps, SourceLocation,
    Time, TimeSpan, Value, app_whole, bjorklund, fastcat, from_list, lift_a2_both, lift_a2_left,
    lift_a2_right, polymeter, polyrhythm, pure, reset_join, restart_join, run, s, silence, stepcat,
    sweep_line_join,
};

fn t(n: i64, d: i64) -> Time {
    Time::new_const(n, d)
}

fn ti(n: i64) -> Time {
    Time::from_integer(n)
}

fn sp(begin: Time, end: Time) -> TimeSpan {
    TimeSpan::new_clamped(begin, end)
}

fn ctx_with(start: usize, tag: &str) -> Context {
    Context {
        locations: vec![SourceLocation {
            start,
            end: start + 3,
        }],
        tags: BTreeSet::from([tag.to_string()]),
    }
}

fn whole_span() -> TimeSpan {
    sp(Time::zero(), Time::one())
}

// ---------------------------------------------------------------------------
// stepwise.rs — Pattern<T> euclid/step/expand/pace/take/drop/rot family
// ---------------------------------------------------------------------------

/// Exercises the whole `Pattern<T>` stepwise surface under one concrete `T`.
/// Length-only assertions keep this usable for non-`PartialEq` types such as
/// `Pattern<i64>` itself.
fn exercise_stepwise<T>(a: T, b: T, c: T, d: T)
where
    T: Clone + Send + Sync + 'static,
{
    let single = pure(a.clone());

    // Euclid family.
    assert_eq!(single.euclid(3, 8).first_cycle().len(), 3);
    assert_eq!(single.euclid_rot(3, 8, 2).first_cycle().len(), 3);
    assert_eq!(single.euclid_rot(3, 8, -3).first_cycle().len(), 3);
    assert_eq!(single.euclid_rot(3, 8, 0).first_cycle().len(), 3);
    assert_eq!(single.euclid_inv(3, 8).first_cycle().len(), 5);
    assert_eq!(
        single
            .euclid_full(3, 8, &pure(b.clone()))
            .first_cycle()
            .len(),
        8
    );
    assert_eq!(single.euclid(8, 8).first_cycle().len(), 8);
    assert_eq!(single.euclid(0, 8).first_cycle().len(), 0);
    assert!(single.euclid(3, 0).first_cycle().is_empty());
    // Reference: negative steps delegate to euclidLegato (non-silent).
    assert_eq!(
        single
            .euclid_rot(3, -1, 0)
            .query_arc(Time::zero(), Time::one())
            .len(),
        single
            .euclid_legato_rot(3, 1, 0)
            .query_arc(Time::zero(), Time::one())
            .len()
    );
    assert!(!single.euclid_legato_rot(3, 1, 0).first_cycle().is_empty());
    assert!(single.euclid_inv(3, 0).first_cycle().is_empty());
    assert!(
        single
            .euclid_full(3, 0, &pure(b.clone()))
            .first_cycle()
            .is_empty()
    );

    // Intrinsic steps / step / expand / pace.
    assert!(single.intrinsic_steps() >= 1);
    let sil: Pattern<T> = silence();
    assert_eq!(sil.intrinsic_steps(), 1);
    assert_eq!(single.step(ti(4)).first_cycle().len(), 4);
    assert!(single.step(Time::zero()).first_cycle().is_empty());
    assert!(single.step(t(-1, 2)).first_cycle().is_empty());
    assert_eq!(single.expand(ti(2)).first_cycle().len(), 1);
    assert_eq!(single.expand(t(1, 2)).first_cycle().len(), 2);
    assert_eq!(single.pace(ti(3)).first_cycle().len(), 3);
    assert!(single.pace(Time::zero()).first_cycle().is_empty());

    // take_steps / drop_steps / rot on a four-step base.
    let base = from_list(vec![a.clone(), b.clone(), c.clone(), d.clone()]);
    assert_eq!(base.first_cycle().len(), 4);
    assert_eq!(base.intrinsic_steps(), 4);
    assert_eq!(base.take_steps(2).first_cycle().len(), 2);
    assert_eq!(base.take_steps(-1).first_cycle().len(), 1);
    assert_eq!(base.take_steps(0).first_cycle().len(), 0);
    assert_eq!(base.take_steps(99).first_cycle().len(), 4);
    assert_eq!(base.drop_steps(1).first_cycle().len(), 3);
    assert_eq!(base.drop_steps(-2).first_cycle().len(), 2);
    assert_eq!(base.drop_steps(0).first_cycle().len(), 4);
    assert_eq!(base.drop_steps(99).first_cycle().len(), 0);
    assert_eq!(base.rot(1).first_cycle().len(), 4);
    assert_eq!(base.rot(-1).first_cycle().len(), 4);
    assert_eq!(base.rot(0).first_cycle().len(), 4);
    assert_eq!(base.rot(9).first_cycle().len(), 4);
    // Partial sub-cycle query: rot's intersection-miss arm.
    assert_eq!(base.rot(1).query_arc(t(1, 2), t(3, 4)).len(), 1);
    // Multi-cycle query exercises split_cycles inside the closures.
    assert_eq!(base.take_steps(2).query_arc(Time::zero(), ti(2)).len(), 4);
    assert_eq!(base.rot(2).query_arc(Time::zero(), ti(3)).len(), 12);

    // Silence branches inside every closure.
    assert!(sil.rot(1).first_cycle().is_empty());
    assert!(sil.rot(-2).first_cycle().is_empty());
    assert!(sil.take_steps(2).first_cycle().is_empty());
    assert!(sil.take_steps(-2).first_cycle().is_empty());
    assert!(sil.drop_steps(1).first_cycle().is_empty());
    assert!(sil.drop_steps(-1).first_cycle().is_empty());
    assert!(sil.euclid(3, 8).first_cycle().is_empty());
    assert!(sil.euclid_inv(3, 8).first_cycle().is_empty());
    assert!(sil.step(ti(2)).first_cycle().is_empty());
    assert!(sil.expand(ti(2)).first_cycle().is_empty());

    // Free functions.
    assert!(
        !stepcat(vec![pure(a.clone()), pure(b.clone())])
            .first_cycle()
            .is_empty()
    );
    assert_eq!(
        stepcat(vec![pure(a.clone()), from_list(vec![b.clone(), c.clone()])])
            .first_cycle()
            .len(),
        3
    );
    assert!(stepcat::<T>(vec![]).first_cycle().is_empty());
    assert!(
        !polymeter(vec![base.clone(), pure(a.clone())], None)
            .first_cycle()
            .is_empty()
    );
    assert!(
        !polymeter(vec![base.clone(), pure(b.clone())], Some(3))
            .first_cycle()
            .is_empty()
    );
    assert!(polymeter::<T>(vec![], None).first_cycle().is_empty());
    assert!(polymeter::<T>(vec![], Some(2)).first_cycle().is_empty());
    assert_eq!(
        polyrhythm(vec![pure(a.clone()), pure(b.clone())])
            .first_cycle()
            .len(),
        2
    );
    assert!(polyrhythm::<T>(vec![]).first_cycle().is_empty());
}

#[test]
fn stepwise_family_string_value_f64_bool() {
    exercise_stepwise(
        "aa".to_string(),
        "bb".to_string(),
        "cc".to_string(),
        "dd".to_string(),
    );
    exercise_stepwise(
        Value::Int(1),
        Value::Float(2.5),
        Value::String("three".to_string()),
        Value::Bool(true),
    );
    exercise_stepwise(1.5f64, 2.5f64, 3.5f64, 4.5f64);
    exercise_stepwise(true, false, true, false);
}

#[test]
fn stepwise_family_rational_i32_u32_i64() {
    exercise_stepwise(
        Rational::new_const(1, 4),
        Rational::new_const(1, 2),
        Rational::new_const(3, 4),
        Rational::one(),
    );
    exercise_stepwise(1i32, 2i32, 3i32, 4i32);
    exercise_stepwise(1u32, 2u32, 3u32, 4u32);
    exercise_stepwise(1i64, 2i64, 3i64, 4i64);
}

#[test]
fn stepwise_family_nested_pattern_and_vec_values() {
    // T = Pattern<i64>: stepwise methods over a pattern-of-patterns.
    exercise_stepwise(pure(1i64), pure(2i64), pure(3i64), pure(4i64));
    // T = Vec<i64> / Vec<String>.
    exercise_stepwise(vec![1i64], vec![2i64], vec![3i64], vec![4i64]);
    exercise_stepwise(
        vec!["a".to_string()],
        vec!["b".to_string()],
        vec!["c".to_string()],
        vec!["d".to_string()],
    );
}

#[test]
fn stepwise_value_contents_string_and_bool() {
    let base = from_list(vec![
        "a".to_string(),
        "b".to_string(),
        "c".to_string(),
        "d".to_string(),
    ]);
    let mut rotated: Vec<String> = base
        .rot(1)
        .first_cycle()
        .into_iter()
        .map(|h| h.value)
        .collect();
    rotated.sort();
    assert_eq!(rotated, vec!["a", "b", "c", "d"]);
    let took: Vec<String> = base
        .take_steps(2)
        .first_cycle()
        .into_iter()
        .map(|h| h.value)
        .collect();
    assert_eq!(took, vec!["a".to_string(), "b".to_string()]);
    let dropped: Vec<String> = base
        .drop_steps(-1)
        .first_cycle()
        .into_iter()
        .map(|h| h.value)
        .collect();
    assert_eq!(
        dropped,
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );

    let flags = from_list(vec![true, false, true, false]);
    let hits: Vec<bool> = flags
        .euclid(2, 4)
        .first_cycle()
        .into_iter()
        .map(|h| h.value)
        .collect();
    assert!(!hits.is_empty());
    let full: Vec<bool> = flags
        .euclid_full(2, 4, &pure(false))
        .first_cycle()
        .into_iter()
        .map(|h| h.value)
        .collect();
    assert!(!full.is_empty());
}

#[test]
fn bjorklund_direct_edges() {
    assert!(bjorklund(3, 0, 0).is_empty());
    assert!(bjorklund(3, -4, 0).is_empty());
    assert_eq!(bjorklund(0, 4, 0), vec![false; 4]);
    assert_eq!(bjorklund(-2, 4, 0), vec![false; 4]);
    assert_eq!(bjorklund(4, 4, 0), vec![true; 4]);
    assert_eq!(bjorklund(9, 4, 0), vec![true; 4]);
    assert_eq!(bjorklund(3, 8, 0).iter().filter(|b| **b).count(), 3);
    assert_eq!(bjorklund(3, 8, 3), bjorklund(3, 8, -5));
    assert_eq!(bjorklund(3, 8, 8), bjorklund(3, 8, 0));
    assert_eq!(bjorklund(1, 1, 7), vec![true]);
}

#[test]
fn sample_pattern_ops_instantiations() {
    let ctrl = s("bd sd hh cy");
    assert!(!ctrl.striate(4).first_cycle().is_empty());
    assert!(!ctrl.chop(2).first_cycle().is_empty());
    assert!(!ctrl.slice(4, &run(2)).first_cycle().is_empty());
    assert!(!ctrl.splice(4, &run(2)).first_cycle().is_empty());
    assert!(!ctrl.randslice(4).first_cycle().is_empty());
    assert!(!ctrl.scramble(4).first_cycle().is_empty());
    assert!(!ctrl.shuffle(4).first_cycle().is_empty());
    assert!(!ctrl.scramble(1).first_cycle().is_empty());
    assert!(!ctrl.shuffle(1).first_cycle().is_empty());
    assert!(!ctrl.chop(1).first_cycle().is_empty());
    assert!(!ctrl.striate(1).first_cycle().is_empty());

    // Negative / out-of-range slice indices go through rem_euclid.
    let neg_idx = from_list(vec![-1i64, 7i64, 2i64]);
    assert!(!ctrl.slice(4, &neg_idx).first_cycle().is_empty());
    assert!(!ctrl.splice(4, &neg_idx).first_cycle().is_empty());
    assert!(!ctrl.slice(1, &neg_idx).first_cycle().is_empty());

    // Zero guards.
    assert!(ctrl.striate(0).first_cycle().is_empty());
    assert!(ctrl.chop(0).first_cycle().is_empty());
    assert!(ctrl.slice(0, &neg_idx).first_cycle().is_empty());
    assert!(ctrl.splice(0, &neg_idx).first_cycle().is_empty());
    assert!(ctrl.randslice(0).first_cycle().is_empty());
    assert!(ctrl.scramble(0).first_cycle().is_empty());
    assert!(ctrl.shuffle(0).first_cycle().is_empty());

    // Window-miss arms (lines 359-362 / 404-406 in stepwise.rs).
    assert!(!ctrl.scramble(4).query_arc(t(3, 5), t(4, 5)).is_empty());
    assert!(!ctrl.shuffle(4).query_arc(t(3, 5), t(4, 5)).is_empty());
    assert!(ctrl.scramble(4).query_arc(t(1, 10), t(2, 10)).len() <= 4);
    assert!(ctrl.shuffle(4).query_arc(t(1, 10), t(2, 10)).len() <= 4);

    // Slice controls carry begin/end; splice also stamps speed.
    let sliced = ctrl.slice(4, &pure(1i64)).first_cycle();
    assert!(sliced.iter().all(|h| h.value.contains_key("begin")));
    let spliced = ctrl.splice(4, &pure(1i64)).first_cycle();
    assert!(spliced.iter().all(|h| h.value.contains_key("speed")));
    let chopped = ctrl.chop(4).first_cycle();
    assert!(chopped.iter().all(|h| h.value.contains_key("end")));

    // A hand-built ControlPattern (not from `s`) through every op.
    let mut m = ControlMap::new();
    m.insert("sample".to_string(), Value::String("bd".to_string()));
    let manual: ControlPattern = pure(m);
    assert!(!manual.striate(3).first_cycle().is_empty());
    assert!(!manual.chop(3).first_cycle().is_empty());
    assert!(!manual.slice(3, &pure(0i64)).first_cycle().is_empty());
    assert!(!manual.splice(3, &pure(2i64)).first_cycle().is_empty());
    assert!(!manual.randslice(3).first_cycle().is_empty());
    assert!(!manual.scramble(3).first_cycle().is_empty());
    assert!(!manual.shuffle(3).first_cycle().is_empty());
}

// ---------------------------------------------------------------------------
// algebra.rs — sweep_line_join / lifts / applicative / monad / trig joins
// ---------------------------------------------------------------------------

#[test]
fn sweep_line_join_direct_type_combos() {
    // String x i64, whole-intersection resolver.
    let left = vec![Hap::discrete(
        whole_span(),
        sp(t(0, 1), t(1, 2)),
        "a".to_string(),
        ctx_with(0, "l"),
    )];
    let right = vec![Hap::discrete(
        whole_span(),
        sp(t(1, 4), t(3, 4)),
        7i64,
        ctx_with(1, "r"),
    )];
    let out = sweep_line_join(
        left,
        right,
        |a: &String, b: &i64| format!("{a}:{b}"),
        |wa, wb| match (wa, wb) {
            (Some(x), Some(y)) => match x.intersection(y) {
                Some(w) => (true, Some(w)),
                None => (false, None),
            },
            _ => (true, None),
        },
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].value, "a:7");
    assert_eq!(out[0].part, sp(t(1, 4), t(1, 2)));
    assert!(out[0].context.tags.contains("l") && out[0].context.tags.contains("r"));

    // f64 x bool, always-valid resolver returning no whole.
    let left = vec![Hap::continuous(
        sp(Time::zero(), t(1, 2)),
        1.5f64,
        Context::empty(),
    )];
    let right = vec![Hap::continuous(
        sp(t(1, 4), Time::one()),
        true,
        Context::empty(),
    )];
    let out = sweep_line_join(
        left,
        right,
        |a: &f64, b: &bool| a + if *b { 1.0 } else { 0.0 },
        |_, _| (true, None),
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].value, 2.5);
    assert_eq!(out[0].whole, None);

    // Value x Rational.
    let left = vec![Hap::discrete(
        whole_span(),
        whole_span(),
        Value::Int(3),
        Context::empty(),
    )];
    let right = vec![Hap::discrete(
        whole_span(),
        whole_span(),
        Rational::new_const(1, 2),
        Context::empty(),
    )];
    let out = sweep_line_join(
        left,
        right,
        |a: &Value, b: &Rational| Value::Float(a.as_f64().unwrap() + b.to_f64()),
        |wa, _| (true, wa),
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].value, Value::Float(3.5));

    // i32 x u32, resolver that rejects every pair.
    let left = vec![Hap::discrete(
        whole_span(),
        whole_span(),
        2i32,
        Context::empty(),
    )];
    let right = vec![Hap::discrete(
        whole_span(),
        whole_span(),
        3u32,
        Context::empty(),
    )];
    let out = sweep_line_join(
        left,
        right,
        |a: &i32, b: &u32| *a as i64 + *b as i64,
        |_, _| (false, None),
    );
    assert!(out.is_empty());

    // Empty inputs (early return) for two more combos.
    let empty_l: Vec<Hap<String>> = vec![];
    let some_r = vec![Hap::discrete(
        whole_span(),
        whole_span(),
        true,
        Context::empty(),
    )];
    assert!(
        sweep_line_join(
            empty_l,
            some_r,
            |a: &String, b: &bool| format!("{a}{b}"),
            |_, _| (true, None)
        )
        .is_empty()
    );
    let some_l = vec![Hap::discrete(
        whole_span(),
        whole_span(),
        9u32,
        Context::empty(),
    )];
    let empty_r: Vec<Hap<f64>> = vec![];
    assert!(
        sweep_line_join(
            some_l,
            empty_r,
            |a: &u32, b: &f64| (*a as f64) * b,
            |_, _| (true, None)
        )
        .is_empty()
    );

    // Out-of-order inputs exercise both sort closures and r_start pruning.
    let left = vec![
        Hap::discrete(
            whole_span(),
            sp(t(1, 2), Time::one()),
            "late".to_string(),
            Context::empty(),
        ),
        Hap::discrete(
            whole_span(),
            sp(Time::zero(), t(1, 2)),
            "early".to_string(),
            Context::empty(),
        ),
    ];
    let right = vec![
        Hap::discrete(
            whole_span(),
            sp(t(3, 4), Time::one()),
            1i64,
            Context::empty(),
        ),
        Hap::discrete(
            whole_span(),
            sp(Time::zero(), t(1, 4)),
            2i64,
            Context::empty(),
        ),
    ];
    let out = sweep_line_join(
        left,
        right,
        |a: &String, _b: &i64| a.clone(),
        |wa, _| (true, wa),
    );
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].value, "early");
    assert_eq!(out[1].value, "late");
}

fn exercise_lifts<A, B>(pa: Pattern<A>, pb: Pattern<B>)
where
    A: Clone + Send + Sync + 'static,
    B: Clone + Send + Sync + 'static,
{
    let both = lift_a2_both(&pa, &pb, |_, _| 7i64);
    let haps = both.first_cycle();
    assert!(!haps.is_empty() && haps.iter().all(|h| h.value == 7));
    let left = lift_a2_left(&pa, &pb, |_, _| 9i64);
    let haps = left.first_cycle();
    assert!(!haps.is_empty() && haps.iter().all(|h| h.value == 9));
    let right = lift_a2_right(&pa, &pb, |_, _| 11i64);
    let haps = right.first_cycle();
    assert!(!haps.is_empty() && haps.iter().all(|h| h.value == 11));
}

#[test]
fn lift_a2_type_combos() {
    exercise_lifts(
        fastcat(vec![pure("a".to_string()), pure("b".to_string())]),
        fastcat(vec![pure(1i64), pure(2i64)]),
    );
    exercise_lifts(pure(1.5f64), pure(true));
    exercise_lifts(pure(Value::Bool(false)), pure(Rational::new_const(3, 4)));
    exercise_lifts(pure(3i32), pure(4u32));
    exercise_lifts(pure(false), pure(2.5f64));
    exercise_lifts(pure(Rational::new_const(1, 3)), pure("z".to_string()));
    exercise_lifts(pure("q".to_string()), pure(false));
}

#[test]
fn lift_a2_disjoint_wholes_and_continuous() {
    // Parts overlap over the whole cycle, wholes are disjoint: every lift drops.
    let left: Pattern<String> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            whole_span(),
            "a".to_string(),
            Context::empty(),
        )]
    });
    let right: Pattern<i64> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            whole_span(),
            5i64,
            Context::empty(),
        )]
    });
    assert!(
        lift_a2_both(&left, &right, |a: &String, b: &i64| format!("{a}{b}"))
            .first_cycle()
            .is_empty()
    );
    assert!(
        lift_a2_left(&left, &right, |_, _| 1i64)
            .first_cycle()
            .is_empty()
    );
    assert!(
        lift_a2_right(&left, &right, |_, _| 1i64)
            .first_cycle()
            .is_empty()
    );

    // Same shapes with f64 x bool.
    let left_f: Pattern<f64> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 3)),
            whole_span(),
            1.0f64,
            Context::empty(),
        )]
    });
    let right_b: Pattern<bool> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(2, 3), Time::one()),
            whole_span(),
            true,
            Context::empty(),
        )]
    });
    assert!(
        lift_a2_both(&left_f, &right_b, |a: &f64, b: &bool| a + if *b {
            1.0
        } else {
            0.0
        })
        .first_cycle()
        .is_empty()
    );
    assert!(
        lift_a2_left(&left_f, &right_b, |_, _| 0i64)
            .first_cycle()
            .is_empty()
    );
    assert!(
        lift_a2_right(&left_f, &right_b, |_, _| 0i64)
            .first_cycle()
            .is_empty()
    );

    // Continuous (None wholes) fall back to valid with the lift's own whole rule.
    let left_c: Pattern<String> = Pattern::new(|_| {
        vec![Hap::continuous(
            whole_span(),
            "x".to_string(),
            Context::empty(),
        )]
    });
    let right_c: Pattern<i64> =
        Pattern::new(|_| vec![Hap::continuous(whole_span(), 4i64, Context::empty())]);
    assert_eq!(
        lift_a2_both(&left_c, &right_c, |_, _| 3i64)
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        lift_a2_left(&left_c, &right_c, |_, _| 3i64)
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        lift_a2_right(&left_c, &right_c, |_, _| 3i64)
            .first_cycle()
            .len(),
        1
    );
}

fn exercise_app<A, B>(func: BoxedFn<A, B>, value: A)
where
    A: Clone + Send + Sync + 'static,
    B: Clone + Send + Sync + PartialEq + 'static,
{
    let funcs: Pattern<BoxedFn<A, B>> = pure(func);
    let values: Pattern<A> = pure(value);
    assert_eq!(funcs.app_both(&values).first_cycle().len(), 1);
    assert_eq!(funcs.app_left(&values).first_cycle().len(), 1);
    assert_eq!(funcs.app_right(&values).first_cycle().len(), 1);
}

#[test]
fn applicative_app_type_combos() {
    let f1: BoxedFn<i64, String> = StdArc::new(|x: &i64| x.to_string());
    exercise_app(f1, 42i64);
    let f2: BoxedFn<String, f64> = StdArc::new(|s: &String| s.len() as f64);
    exercise_app(f2, "abcd".to_string());
    let f3: BoxedFn<f64, bool> = StdArc::new(|x: &f64| *x > 0.0);
    exercise_app(f3, -1.5f64);
    let f4: BoxedFn<bool, Value> = StdArc::new(|b: &bool| Value::Bool(*b));
    exercise_app(f4, true);
    let f5: BoxedFn<Rational, i32> = StdArc::new(|r: &Rational| r.numer() as i32);
    exercise_app(f5, Rational::new_const(7, 2));
    let f6: BoxedFn<u32, String> = StdArc::new(|x: &u32| format!("n{x}"));
    exercise_app(f6, 9u32);
    let f7: BoxedFn<i32, f64> = StdArc::new(|x: &i32| *x as f64);
    exercise_app(f7, 3i32);
    // Multi-hap function and value patterns.
    let f8: BoxedFn<i64, i64> = StdArc::new(|x: &i64| x + 1);
    let f9: BoxedFn<i64, i64> = StdArc::new(|x: &i64| x + 2);
    let funcs: Pattern<BoxedFn<i64, i64>> = fastcat(vec![pure(f8), pure(f9)]);
    let values = fastcat(vec![pure(10i64), pure(20i64)]);
    assert_eq!(funcs.app_both(&values).first_cycle().len(), 2);
    assert!(!funcs.app_left(&values).first_cycle().is_empty());
    assert!(!funcs.app_right(&values).first_cycle().is_empty());
}

#[test]
fn fmap_type_combos() {
    let p = pure("hello".to_string());
    assert_eq!(p.fmap(|s: &String| s.len()).first_cycle()[0].value, 5);
    let p = pure(2.5f64);
    assert_eq!(
        p.fmap(|x: &f64| x.to_string()).first_cycle()[0].value,
        "2.5"
    );
    let p = pure(Value::Int(8));
    assert_eq!(
        p.fmap(|v: &Value| v.as_i64().unwrap_or(-1)).first_cycle()[0].value,
        8
    );
    let p = pure(true);
    assert_eq!(
        p.fmap(|b: &bool| if *b { "y" } else { "n" }).first_cycle()[0].value,
        "y"
    );
    let p = pure(Rational::new_const(1, 2));
    assert!((p.fmap(|r: &Rational| r.to_f64()).first_cycle()[0].value - 0.5).abs() < 1e-12);
    let p = pure(3i32);
    assert_eq!(p.fmap(|x: &i32| *x as u32).first_cycle()[0].value, 3u32);
    let p = pure(4u32);
    assert_eq!(p.fmap(|x: &u32| *x as i64).first_cycle()[0].value, 4i64);
    // Pattern-of-patterns through fmap (nested instantiation).
    let p = pure(pure(1i64));
    assert_eq!(
        p.fmap(|inner: &Pattern<i64>| inner.first_cycle().len())
            .first_cycle()[0]
            .value,
        1
    );
    // Silence through fmap stays silent.
    let p: Pattern<String> = silence();
    assert!(p.fmap(|s: &String| s.len()).first_cycle().is_empty());
    let p: Pattern<f64> = silence();
    assert!(p.fmap(|x: &f64| x.to_string()).first_cycle().is_empty());
}

/// Exercises monad joins and trig joins under one concrete value type `T`.
fn exercise_monad_trig<T>(a: T, b: T)
where
    T: Clone + Send + Sync + 'static,
{
    let nested: Pattern<Pattern<T>> = fastcat(vec![pure(pure(a.clone())), pure(pure(b.clone()))]);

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

    // bind via trait, plus the bind_whole family.
    assert_eq!(
        pure(a.clone())
            .bind(|x| pure(x.clone()))
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        pure(a.clone())
            .bind_whole(|_, inner| inner, |x| pure(x.clone()))
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        pure(a.clone())
            .inner_bind(|x| pure(x.clone()))
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        pure(a.clone())
            .outer_bind(|x| pure(x.clone()))
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        pure(a.clone())
            .squeeze_bind(|x| pure(x.clone()))
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        fastcat(vec![pure(a.clone()), pure(b.clone())])
            .bind(|x| pure(x.clone()))
            .first_cycle()
            .len(),
        2
    );

    // Trig joins (associated functions and free wrappers).
    assert!(
        !<Pattern<T> as PatternTrigJoin<T>>::trig_join(&nested)
            .first_cycle()
            .is_empty()
    );
    assert!(
        !<Pattern<T> as PatternTrigJoin<T>>::trig_zero_join(&nested)
            .first_cycle()
            .is_empty()
    );
    assert!(!reset_join(&nested).first_cycle().is_empty());
    assert!(!restart_join(&nested).first_cycle().is_empty());

    // Instance reset / restart with true and false triggers.
    let base = pure(a.clone());
    assert!(!base.reset(&pure(true)).first_cycle().is_empty());
    assert!(base.reset(&pure(false)).first_cycle().is_empty());
    assert!(!base.restart(&pure(true)).first_cycle().is_empty());
    assert!(base.restart(&pure(false)).first_cycle().is_empty());
    let mixed_trigger = fastcat(vec![pure(true), pure(false)]);
    assert!(!base.reset(&mixed_trigger).first_cycle().is_empty());
    assert!(!base.restart(&mixed_trigger).first_cycle().is_empty());
    // Silence base through trig joins stays silent.
    let sil_nested: Pattern<Pattern<T>> = pure(silence());
    assert!(
        <Pattern<T> as PatternTrigJoin<T>>::trig_join(&sil_nested)
            .first_cycle()
            .is_empty()
    );
    assert!(reset_join(&sil_nested).first_cycle().is_empty());
}

#[test]
fn monad_and_trig_joins_type_matrix() {
    exercise_monad_trig("a".to_string(), "b".to_string());
    exercise_monad_trig(1.5f64, 2.5f64);
    exercise_monad_trig(Value::Int(1), Value::Bool(true));
    exercise_monad_trig(true, false);
    exercise_monad_trig(Rational::new_const(1, 4), Rational::new_const(3, 4));
    exercise_monad_trig(1i32, 2i32);
    exercise_monad_trig(1u32, 2u32);
    exercise_monad_trig(1i64, 2i64);
}

#[test]
fn monad_disjoint_wholes_drop_in_unwrap() {
    // Outer whole [0,1/2) vs inner whole [1/2,1): parts overlap, wholes do not.
    let inner: Pattern<String> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            whole_span(),
            "in".to_string(),
            Context::empty(),
        )]
    });
    let nested: Pattern<Pattern<String>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            whole_span(),
            inner.clone(),
            Context::empty(),
        )]
    });
    assert!(
        <Pattern<String> as PatternMonad<String>>::unwrap(&nested)
            .first_cycle()
            .is_empty()
    );
    assert_eq!(
        <Pattern<String> as PatternMonad<String>>::inner_join(&nested)
            .first_cycle()
            .len(),
        1
    );
    assert_eq!(
        <Pattern<String> as PatternMonad<String>>::outer_join(&nested)
            .first_cycle()
            .len(),
        1
    );

    // Same shape under f64 via bind_whole choosing the inner whole.
    let inner_f: Pattern<f64> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            whole_span(),
            3.25f64,
            Context::empty(),
        )]
    });
    let nested_f: Pattern<Pattern<f64>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            whole_span(),
            inner_f.clone(),
            Context::empty(),
        )]
    });
    assert!(
        <Pattern<f64> as PatternMonad<f64>>::unwrap(&nested_f)
            .first_cycle()
            .is_empty()
    );
    let outer_f: Pattern<f64> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            whole_span(),
            0.0f64,
            Context::empty(),
        )]
    });
    let bound = outer_f.bind_whole(
        |_, inner_whole| inner_whole,
        |_| {
            Pattern::new(|_| {
                vec![Hap::discrete(
                    sp(t(1, 2), Time::one()),
                    whole_span(),
                    1.0f64,
                    Context::empty(),
                )]
            })
        },
    );
    assert_eq!(bound.first_cycle().len(), 1);
    assert_eq!(bound.first_cycle()[0].value, 1.0);
}

#[test]
fn trig_joins_continuous_and_discrete_outers() {
    // Continuous outer hap (whole = None): trig joins fall back to inner whole.
    let nested: Pattern<Pattern<String>> = Pattern::new(|_| {
        vec![Hap::continuous(
            whole_span(),
            pure("x".to_string()),
            Context::empty(),
        )]
    });
    assert!(
        !<Pattern<String> as PatternTrigJoin<String>>::trig_join(&nested)
            .first_cycle()
            .is_empty()
    );
    assert!(
        !<Pattern<String> as PatternTrigJoin<String>>::trig_zero_join(&nested)
            .first_cycle()
            .is_empty()
    );

    // Discrete outer hap whose whole starts mid-cycle (offset via cycle_pos).
    let nested_f: Pattern<Pattern<f64>> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            sp(t(1, 2), Time::one()),
            pure(9.5f64),
            Context::empty(),
        )]
    });
    assert!(
        !<Pattern<f64> as PatternTrigJoin<f64>>::trig_join(&nested_f)
            .first_cycle()
            .is_empty()
    );
    assert!(
        !<Pattern<f64> as PatternTrigJoin<f64>>::trig_zero_join(&nested_f)
            .first_cycle()
            .is_empty()
    );
    assert!(
        !restart_join(&nested_f)
            .query_arc(t(1, 2), Time::one())
            .is_empty()
    );
}

#[test]
fn app_whole_type_combos() {
    // String output, whole taken from the function pattern.
    let funcs: Pattern<BoxedFn<i64, String>> = pure(StdArc::new(|x: &i64| format!("v{x}")));
    let vals = pure(5i64);
    let out = app_whole(|a, _b| a, &funcs, &vals).first_cycle();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].value, "v5");

    // f64 -> bool, whole from the value pattern.
    let funcs: Pattern<BoxedFn<f64, bool>> = pure(StdArc::new(|x: &f64| *x > 2.0));
    let vals = pure(1.5f64);
    let out = app_whole(|_a, b| b, &funcs, &vals).first_cycle();
    assert_eq!(out.len(), 1);
    assert!(!out[0].value);

    // bool -> f64, no whole chosen.
    let funcs: Pattern<BoxedFn<bool, f64>> =
        pure(StdArc::new(|b: &bool| if *b { 1.0 } else { 0.0 }));
    let vals = pure(true);
    let out = app_whole(|_, _| None, &funcs, &vals).first_cycle();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].value, 1.0);
    assert_eq!(out[0].whole, None);

    // Value -> String with the intersecting-whole chooser.
    let funcs: Pattern<BoxedFn<Value, String>> = pure(StdArc::new(|v: &Value| format!("{v:?}")));
    let vals = pure(Value::Int(2));
    let out = app_whole(
        |a, b| match (a, b) {
            (Some(x), Some(y)) => x.intersection(y),
            _ => None,
        },
        &funcs,
        &vals,
    )
    .first_cycle();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].whole, Some(whole_span()));

    // Rational -> Rational and i32 -> u32.
    let funcs: Pattern<BoxedFn<Rational, Rational>> =
        pure(StdArc::new(|r: &Rational| *r * Rational::from_integer(2)));
    let vals = pure(Rational::new_const(1, 4));
    assert_eq!(
        app_whole(|a, _b| a, &funcs, &vals).first_cycle()[0].value,
        Rational::new_const(1, 2)
    );
    let funcs: Pattern<BoxedFn<i32, u32>> = pure(StdArc::new(|x: &i32| *x as u32));
    let vals = pure(-3i32);
    assert_eq!(
        app_whole(|_, b| b, &funcs, &vals).first_cycle()[0].value,
        u32::MAX - 2
    );

    // Disjoint parts: nothing is emitted.
    let fid: BoxedFn<i64, i64> = StdArc::new(|x: &i64| *x);
    let funcs2: Pattern<BoxedFn<i64, i64>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            sp(Time::zero(), t(1, 2)),
            fid.clone(),
            Context::empty(),
        )]
    });
    let vals2: Pattern<i64> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            sp(t(1, 2), Time::one()),
            1i64,
            Context::empty(),
        )]
    });
    assert!(
        app_whole(|a, _b| a, &funcs2, &vals2)
            .first_cycle()
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// span.rs — TimeSpan / Context / Hap<T> helpers
// ---------------------------------------------------------------------------

#[test]
fn timespan_helper_matrix() {
    // new / new_clamped branches.
    assert_eq!(
        TimeSpan::new(t(0, 1), t(1, 2)),
        Some(sp(Time::zero(), t(1, 2)))
    );
    assert_eq!(TimeSpan::new(t(1, 2), t(1, 2)), None);
    assert_eq!(TimeSpan::new(t(3, 4), t(1, 4)), None);
    assert_eq!(
        TimeSpan::new_clamped(t(3, 4), t(1, 4)),
        sp(t(1, 4), t(3, 4))
    );
    let eq = TimeSpan::new_clamped(t(1, 2), t(1, 2));
    assert_eq!(eq.begin, t(1, 2));
    assert_eq!(eq.duration(), t(1, 1_000_000));
    assert_eq!(
        TimeSpan::new_clamped(t(1, 4), t(3, 4)),
        sp(t(1, 4), t(3, 4))
    );

    // cycle_of / duration / midpoint.
    assert_eq!(TimeSpan::cycle_of(t(5, 4)), sp(Time::one(), ti(2)));
    assert_eq!(TimeSpan::cycle_of(t(-1, 4)), sp(ti(-1), Time::zero()));
    assert_eq!(TimeSpan::cycle_of(Time::zero()), whole_span());
    let s = sp(t(1, 4), t(3, 4));
    assert_eq!(s.duration(), t(1, 2));
    assert_eq!(s.midpoint(), t(1, 2));

    // intersection / sect.
    assert_eq!(
        s.intersection(sp(t(1, 2), Time::one())),
        Some(sp(t(1, 2), t(3, 4)))
    );
    assert_eq!(s.intersection(sp(Time::one(), ti(2))), None);
    assert_eq!(s.intersection(sp(t(3, 4), Time::one())), None);
    assert_eq!(s.sect(sp(t(1, 2), Time::one())), Some(sp(t(1, 2), t(3, 4))));
    assert_eq!(s.sect(sp(Time::one(), ti(2))), None);

    // split_cycles.
    assert_eq!(
        sp(Time::zero(), Time::one()).split_cycles(),
        vec![whole_span()]
    );
    assert_eq!(sp(t(1, 2), t(5, 2)).split_cycles().len(), 3);
    assert_eq!(
        sp(t(1, 2), t(3, 2)).split_cycles(),
        vec![sp(t(1, 2), Time::one()), sp(Time::one(), t(3, 2))]
    );
    assert!(
        TimeSpan {
            begin: t(1, 2),
            end: t(1, 2)
        }
        .split_cycles()
        .is_empty()
    );

    // contains_time: begin inclusive, end exclusive.
    assert!(s.contains_time(t(1, 4)));
    assert!(s.contains_time(t(1, 2)));
    assert!(!s.contains_time(t(3, 4)));
    assert!(!s.contains_time(Time::zero()));
    assert!(!s.contains_time(Time::one()));

    // shift / scale (including the swap arms).
    assert_eq!(s.shift(ti(2)), sp(t(9, 4), t(11, 4)));
    assert_eq!(s.shift(ti(-1)), sp(t(-3, 4), t(-1, 4)));
    assert_eq!(s.shift(Time::zero()), s);
    assert_eq!(s.scale(ti(2)), sp(t(1, 2), t(3, 2)));
    assert_eq!(s.scale(ti(-1)), sp(t(-3, 4), t(-1, 4)));
    assert_eq!(
        s.scale(Time::zero()),
        TimeSpan {
            begin: Time::zero(),
            end: Time::zero()
        }
    );

    // with_time: identity, decreasing (swap), capturing, fn pointer, FnMut counter.
    assert_eq!(s.with_time(|x| x), s);
    assert_eq!(s.with_time(|x| Time::one() - x), s);
    let off = ti(3);
    assert_eq!(s.with_time(|x| x + off), s.shift(off));
    fn double(x: Time) -> Time {
        x * ti(2)
    }
    assert_eq!(s.with_time(double), s.scale(ti(2)));
    let mut calls = 0usize;
    let shifted = s.with_time(|x| {
        calls += 1;
        x + ti(1)
    });
    assert_eq!(calls, 2);
    assert_eq!(shifted, s.shift(ti(1)));
    // Constant mapping collapses to a zero-width span at the constant.
    assert_eq!(
        s.with_time(|_| t(7, 8)),
        TimeSpan {
            begin: t(7, 8),
            end: t(7, 8)
        }
    );
}

/// Exercises `Hap<T>` helpers under one concrete value type.
fn exercise_hap<T>(v: T, v2: T)
where
    T: Clone + 'static,
{
    let whole = sp(Time::zero(), t(1, 2));
    let part_in = sp(Time::zero(), t(1, 4));
    let part_late = sp(t(1, 4), t(1, 2));
    let ctx_a = ctx_with(0, "a");
    let ctx_b = {
        let mut c = ctx_with(0, "b");
        c.locations.push(SourceLocation { start: 9, end: 12 });
        c
    };

    let discrete = Hap::discrete(whole, part_in, v.clone(), ctx_a.clone());
    assert_eq!(discrete.whole, Some(whole));
    assert_eq!(discrete.whole_or_part(), whole);
    assert!(discrete.has_onset());

    let late = Hap::discrete(whole, part_late, v.clone(), ctx_a.clone());
    assert!(!late.has_onset());
    assert_eq!(late.whole_or_part(), whole);

    let cont = Hap::<T>::continuous(part_in, v.clone(), ctx_a.clone());
    assert_eq!(cont.whole, None);
    assert_eq!(cont.whole_or_part(), part_in);
    assert!(!cont.has_onset());

    // with_value (identity mapping, U = T) and with_span (shift).
    let mapped = discrete.clone().with_value(|x| x.clone());
    assert_eq!(mapped.part, part_in);
    assert_eq!(mapped.whole, Some(whole));
    let shifted = cont.clone().with_span(|s| s.shift(ti(1)));
    assert_eq!(shifted.part.begin, part_in.begin + ti(1));
    assert_eq!(shifted.whole, None);
    let unshifted = discrete.clone().with_span(|s| s);
    assert_eq!(unshifted.whole.or(unshifted.whole), Some(whole));

    // combine_with: overlapping parts, intersecting wholes.
    let other = Hap::discrete(
        sp(t(1, 4), t(3, 4)),
        sp(t(1, 8), t(3, 8)),
        v2.clone(),
        ctx_b.clone(),
    );
    let combined = discrete.combine_with(
        &other,
        |a, _b| a.clone(),
        |a, b| match (a, b) {
            (Some(x), Some(y)) => x.intersection(y),
            _ => None,
        },
    );
    let combined = combined.expect("parts overlap");
    assert_eq!(combined.part, sp(t(1, 8), t(1, 4)));
    assert_eq!(combined.whole, Some(sp(t(1, 4), t(1, 2))));
    assert!(combined.context.tags.contains("a") && combined.context.tags.contains("b"));
    assert_eq!(combined.context.locations.len(), 2); // shared location deduplicated

    // combine_with: left-whole and no-whole resolvers.
    let left_whole = discrete.combine_with(&other, |_, b| b.clone(), |a, _b| a);
    assert_eq!(left_whole.expect("overlap").whole, Some(whole));
    let no_whole = cont.combine_with(&other, |a, _b| a.clone(), |_, _| None);
    assert_eq!(no_whole.expect("overlap").whole, None);

    // combine_with: disjoint parts short-circuit to None.
    let disjoint = Hap::discrete(sp(ti(2), ti(3)), sp(ti(2), ti(3)), v2, Context::empty());
    assert!(
        discrete
            .combine_with(&disjoint, |a, _b| a.clone(), |a, b| a.or(b))
            .is_none()
    );
    let _ = mapped;
}

#[test]
fn hap_helpers_type_matrix() {
    exercise_hap("one".to_string(), "two".to_string());
    exercise_hap(Value::Int(1), Value::Float(2.5));
    exercise_hap(1.25f64, 2.5f64);
    exercise_hap(true, false);
    exercise_hap(7i64, 8i64);
    exercise_hap(7i32, 8i32);
    exercise_hap(7u32, 8u32);
    exercise_hap(Rational::new_const(1, 2), Rational::new_const(3, 4));
    exercise_hap(ControlMap::new(), ControlMap::new());
    exercise_hap(vec![1i64, 2], vec![3i64]);
    exercise_hap(
        vec!["x".to_string()],
        vec!["y".to_string(), "z".to_string()],
    );
    // Nested pattern values (the Hap<Pattern<..>> instantiations in the baseline).
    exercise_hap(pure(1i64), pure(2i64));
    exercise_hap(pure(Value::Bool(true)), pure(Value::Int(9)));
    exercise_hap(pure("n".to_string()), pure("m".to_string()));
    exercise_hap(pure(pure(3i64)), pure(pure(4i64)));
}

#[test]
fn hap_with_value_cross_type_and_event_alias() {
    let h = Hap::discrete(
        whole_span(),
        whole_span(),
        "abcd".to_string(),
        Context::empty(),
    );
    assert_eq!(h.with_value(|s| s.len()).value, 4);
    let h = Hap::discrete(whole_span(), whole_span(), 3i64, Context::empty());
    assert_eq!(h.with_value(|x| x as f64).value, 3.0);
    let h = Hap::discrete(whole_span(), whole_span(), 1.5f64, Context::empty());
    assert_eq!(h.with_value(|x| x.to_string()).value, "1.5");
    let h = Hap::continuous(whole_span(), pure(1i64), Context::empty());
    assert_eq!(h.with_value(|p| p.first_cycle().len()).value, 1);
    let h = Hap::continuous(whole_span(), vec![1i64, 2, 3], Context::empty());
    assert_eq!(h.with_value(|v| v.len()).value, 3);
    let h = Hap::continuous(
        whole_span(),
        Value::String("deep".to_string()),
        Context::empty(),
    );
    assert_eq!(h.with_value(|v| v.as_str().unwrap_or("").len()).value, 4);
    let h = Hap::continuous(whole_span(), Rational::new_const(3, 4), Context::empty());
    assert_eq!(h.with_value(|r| r.numer()).value, 3);

    // with_span through a FnMut counter (distinct closure instantiation).
    let h = Hap::discrete(whole_span(), whole_span(), 1i64, Context::empty());
    let mut calls = 0usize;
    let moved = h.with_span(|s| {
        calls += 1;
        s.shift(ti(1))
    });
    assert_eq!(calls, 2); // whole + part
    assert_eq!(moved.whole, Some(sp(Time::one(), ti(2))));

    // Event<T> alias is the same type.
    let e: Event<String> = Hap::discrete(
        whole_span(),
        whole_span(),
        "evt".to_string(),
        Context::empty(),
    );
    assert!(e.has_onset());
    assert_eq!(e.value, "evt");
}

#[test]
fn hap_combine_with_cross_type_pairs() {
    let whole = whole_span();
    let overlapping = sp(t(1, 4), t(3, 4));

    let a = Hap::discrete(whole, overlapping, "L".to_string(), ctx_with(0, "l"));
    let b = Hap::discrete(whole, overlapping, 6i64, ctx_with(5, "r"));
    let out = a.combine_with(
        &b,
        |x: &String, y: &i64| format!("{x}{y}"),
        |w1, w2| w1.or(w2),
    );
    assert_eq!(out.expect("overlap").value, "L6");

    let a = Hap::discrete(whole, overlapping, 0.5f64, Context::empty());
    let b = Hap::discrete(whole, overlapping, true, Context::empty());
    let out = a.combine_with(
        &b,
        |x: &f64, y: &bool| x + if *y { 2.0 } else { 0.0 },
        |w1, _| w1,
    );
    assert_eq!(out.expect("overlap").value, 2.5);

    let a = Hap::discrete(whole, overlapping, Value::Float(1.0), Context::empty());
    let b = Hap::discrete(
        whole,
        overlapping,
        Rational::new_const(1, 2),
        Context::empty(),
    );
    let out = a.combine_with(
        &b,
        |x: &Value, y: &Rational| Value::Float(x.as_f64().unwrap() + y.to_f64()),
        |_, w2| w2,
    );
    assert_eq!(out.expect("overlap").value, Value::Float(1.5));

    let a = Hap::discrete(whole, overlapping, pure(1i64), Context::empty());
    let b = Hap::discrete(whole, overlapping, 4i64, Context::empty());
    let out = a.combine_with(
        &b,
        |p: &Pattern<i64>, y: &i64| p.first_cycle().len() + *y as usize,
        |w1, _| w1,
    );
    assert_eq!(out.expect("overlap").value, 5usize);

    let a = Hap::discrete(whole, overlapping, 10i32, Context::empty());
    let b = Hap::discrete(whole, overlapping, 5u32, Context::empty());
    let out = a.combine_with(&b, |x: &i32, y: &u32| *x as i64 - *y as i64, |w1, _| w1);
    assert_eq!(out.expect("overlap").value, 5i64);

    let a = Hap::discrete(whole, overlapping, true, Context::empty());
    let b = Hap::discrete(whole, overlapping, false, Context::empty());
    let out = a.combine_with(&b, |x: &bool, y: &bool| *x && *y, |_, _| None);
    let out = out.expect("overlap");
    assert!(!out.value);
    assert_eq!(out.whole, None);

    let a = Hap::continuous(overlapping, vec![1i64], Context::empty());
    let b = Hap::continuous(overlapping, "s".to_string(), Context::empty());
    let out = a.combine_with(
        &b,
        |v: &Vec<i64>, s: &String| v.len() + s.len(),
        |_, _| None,
    );
    assert_eq!(out.expect("overlap").value, 2usize);
}

#[test]
fn context_combine_matrix() {
    let empty = Context::empty();
    assert_eq!(empty, Context::default());
    assert!(empty.locations.is_empty() && empty.tags.is_empty());

    let a = ctx_with(0, "alpha");
    let mut b = ctx_with(0, "beta");
    b.locations.push(SourceLocation { start: 7, end: 9 });
    b.tags.insert("alpha".to_string());

    let both = a.combine(&b);
    assert_eq!(both.locations.len(), 2);
    assert_eq!(both.tags.len(), 2);
    assert!(both.tags.contains("alpha") && both.tags.contains("beta"));

    // Combining with empty on either side is the identity on content.
    assert_eq!(a.combine(&Context::empty()), a);
    assert_eq!(Context::empty().combine(&a), a);
    // Self-combine deduplicates everything.
    assert_eq!(a.combine(&a), a);

    // SourceLocation field access / ordering helpers used by span consumers.
    let loc = SourceLocation { start: 2, end: 8 };
    assert_eq!((loc.start, loc.end), (2, 8));
    assert!(SourceLocation { start: 0, end: 1 } < loc);
}
