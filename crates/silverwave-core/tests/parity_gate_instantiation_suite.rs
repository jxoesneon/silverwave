//! Round-3 per-instantiation gate suite for `algebra.rs`, `pattern.rs`,
//! `span.rs`, `tonal.rs`, and `extensions.rs`.
//!
//! The round-3 lcov reports these files with every physical line hit
//! somewhere (DA misses = 0) but a handful of gate-counted misses
//! (algebra 5,onal/span/pattern/extensions 1 each): generic segments
//! executed under some type parameters but never under others. The
//! earlier `parity_instantiation_suite` exercised String/Value/f64/
//! bool/Rational/i32/u32/i64; this suite adds the type parameters the
//! rest of the workspace actually instantiates but that suite did
//! not: `char`, `usize`, `u64`, `Vec<Value>`, and `ControlMap`
//! (the `ControlPattern` element type), plus the specific branch
//! arms the snapshot's per-function regions show as partial:
//! sweep-line equal-begin tiebreaks, disjoint-whole resolvers in the
//! lifts/unwrap/trig joins, zero-duration squeeze joins,
//! `split_queries` global-span fallback, `with_query_span` empty
//! span, duplicate `with_loc`, empty `Vec` into-pattern, `groove`
//! weight filtering, every `TrigCondition` variant, `arp_with` under
//! fn-pointer mode functions, and the TonalExt invalid-symbol arms.

use std::sync::Arc as StdArc;

type NoteModeFn = fn(&[Value]) -> Vec<Value>;

use silverwave_core::{
    BoxedFn, Context, ControlMap, Hap, IntoPattern, Pattern, PatternApplicative, PatternFunctor,
    PatternMonad, PatternTrigJoin, QueryContext, Rational, SourceLocation, State, Time, TimeSpan,
    TonalExt, TrigCondition, Value, app_whole, arp_with, arrange, asap, fastcat, from_list,
    global_controller, lift_a2_both, lift_a2_left, lift_a2_right, once, pure, qtrigger, reset_join,
    restart_join, seq_p, silence, sweep_line_join,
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

fn whole_span() -> TimeSpan {
    sp(Time::zero(), Time::one())
}

// ---------------------------------------------------------------------------
// algebra.rs — new type parameters + resolver/join branch arms
// ---------------------------------------------------------------------------

fn exercise_algebra_new_types<T>(a: T, b: T)
where
    T: Clone + PartialEq + std::fmt::Debug + Send + Sync + 'static,
{
    // fmap under the new T (to usize and back-ish via String debug).
    let mapped = pure(a.clone()).fmap(|_| 42usize);
    assert_eq!(mapped.first_cycle()[0].value, 42usize);
    let mapped = pure(b.clone()).fmap(|v| format!("{v:?}"));
    assert_eq!(mapped.first_cycle().len(), 1);

    // Lifts over pure patterns.
    let pa = pure(a.clone());
    let pb = pure(b.clone());
    assert_eq!(lift_a2_both(&pa, &pb, |_, _| 7i64).first_cycle().len(), 1);
    assert_eq!(lift_a2_left(&pa, &pb, |_, _| 9i64).first_cycle().len(), 1);
    assert_eq!(lift_a2_right(&pa, &pb, |_, _| 11i64).first_cycle().len(), 1);

    // Disjoint wholes, overlapping parts: every lift drops the pair
    // (the `(Some, Some) => intersection None` resolver arms).
    let a_left = a.clone();
    let left: Pattern<T> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            whole_span(),
            a_left.clone(),
            Context::empty(),
        )]
    });
    let b_right = b.clone();
    let right: Pattern<T> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            whole_span(),
            b_right.clone(),
            Context::empty(),
        )]
    });
    assert!(
        lift_a2_both(&left, &right, |_, _| 1i64)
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

    // Monad joins over a nested pattern-of-patterns.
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
    assert!(!reset_join(&nested).first_cycle().is_empty());
    assert!(!restart_join(&nested).first_cycle().is_empty());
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

    // Trig join with disjoint wholes: the `(Some, Some)` intersection
    // arm yields a `None` whole but still emits the hap. The inner
    // pattern's hap lives in [1/2, 1) while the outer whole is
    // [0, 1/2), so the wholes touch but do not intersect.
    let inner_val = a.clone();
    let inner_pat: Pattern<T> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            sp(t(1, 2), Time::one()),
            inner_val.clone(),
            Context::empty(),
        )]
    });
    let trig_nested: Pattern<Pattern<T>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            whole_span(),
            inner_pat.clone(),
            Context::empty(),
        )]
    });
    let joined = <Pattern<T> as PatternTrigJoin<T>>::trig_join(&trig_nested).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].whole, None);
    let joined_zero =
        <Pattern<T> as PatternTrigJoin<T>>::trig_zero_join(&trig_nested).first_cycle();
    assert_eq!(joined_zero.len(), 1);
    assert_eq!(joined_zero[0].whole, None);

    // Squeeze join: zero-duration whole is skipped, and a zero-width
    // part maps to an invalid inner query span (also skipped).
    let a_zero = a.clone();
    let zero_whole: Pattern<Pattern<T>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            TimeSpan {
                begin: Time::zero(),
                end: Time::zero(),
            },
            whole_span(),
            pure(a_zero.clone()),
            Context::empty(),
        )]
    });
    assert!(
        <Pattern<T> as PatternMonad<T>>::squeeze_join(&zero_whole)
            .first_cycle()
            .is_empty()
    );
    let zero_part: Pattern<Pattern<T>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            whole_span(),
            TimeSpan {
                begin: Time::zero(),
                end: Time::zero(),
            },
            pure(b.clone()),
            Context::empty(),
        )]
    });
    assert!(
        <Pattern<T> as PatternMonad<T>>::squeeze_join(&zero_part)
            .first_cycle()
            .is_empty()
    );

    // Applicative over BoxedFn with the new T on both sides.
    let funcs: Pattern<BoxedFn<T, usize>> = pure(StdArc::new(|v: &T| {
        let _ = v;
        3usize
    }));
    let vals: Pattern<T> = pure(a);
    assert_eq!(funcs.app_both(&vals).first_cycle()[0].value, 3usize);
    assert_eq!(funcs.app_left(&vals).first_cycle().len(), 1);
    assert_eq!(funcs.app_right(&vals).first_cycle().len(), 1);
    let out = app_whole(|x, _| x, &funcs, &vals).first_cycle();
    assert_eq!(out[0].value, 3usize);
}

#[test]
fn algebra_char_usize_u64_types() {
    exercise_algebra_new_types('a', 'b');
    exercise_algebra_new_types(1usize, 2usize);
    exercise_algebra_new_types(3u64, 4u64);
}

#[test]
fn algebra_controlmap_and_vec_value_types() {
    let mut m1 = ControlMap::new();
    m1.insert("s".to_string(), Value::String("bd".to_string()));
    let mut m2 = ControlMap::new();
    m2.insert("s".to_string(), Value::String("sd".to_string()));
    exercise_algebra_new_types(m1, m2);
    exercise_algebra_new_types(vec![Value::Int(1)], vec![Value::Bool(true)]);
}

#[test]
fn sweep_line_join_equal_begin_tiebreak_and_pruning() {
    // Both sides unsorted with equal begins: the sort tiebreaks on end.
    let left = vec![
        Hap::discrete(
            whole_span(),
            sp(Time::zero(), Time::one()),
            "wide".to_string(),
            Context::empty(),
        ),
        Hap::discrete(
            whole_span(),
            sp(Time::zero(), t(1, 2)),
            "narrow".to_string(),
            Context::empty(),
        ),
        Hap::discrete(
            whole_span(),
            sp(t(1, 2), Time::one()),
            "late".to_string(),
            Context::empty(),
        ),
    ];
    let right = vec![
        Hap::discrete(
            whole_span(),
            sp(Time::zero(), t(1, 4)),
            1i64,
            Context::empty(),
        ),
        Hap::discrete(
            whole_span(),
            sp(Time::zero(), t(3, 4)),
            2i64,
            Context::empty(),
        ),
    ];
    let out = sweep_line_join(
        left,
        right,
        |a: &String, b: &i64| format!("{a}:{b}"),
        |wa, _| (true, wa),
    );
    // narrow overlaps both rights; wide overlaps both rights; late
    // overlaps only the [0,3/4) right over [1/2,3/4).
    let vals: Vec<&str> = out.iter().map(|h| h.value.as_str()).collect();
    assert_eq!(vals, ["narrow:1", "narrow:2", "wide:1", "wide:2", "late:2"]);

    // Multiple left haps after all right haps ended: r_start pruning
    // walks past every right hap and emits nothing further.
    let left = vec![
        Hap::discrete(
            whole_span(),
            sp(Time::zero(), t(1, 4)),
            'a',
            Context::empty(),
        ),
        Hap::discrete(whole_span(), sp(t(1, 2), t(3, 4)), 'b', Context::empty()),
        Hap::discrete(
            whole_span(),
            sp(t(3, 4), Time::one()),
            'c',
            Context::empty(),
        ),
    ];
    let right = vec![Hap::discrete(
        whole_span(),
        sp(Time::zero(), t(3, 4)),
        9u64,
        Context::empty(),
    )];
    let out = sweep_line_join(
        left,
        right,
        |a: &char, b: &u64| (*a, *b),
        |_, _| (true, None),
    );
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].value, ('a', 9u64));
    assert_eq!(out[1].value, ('b', 9u64));
}

// ---------------------------------------------------------------------------
// pattern.rs — split_queries fallback, empty-span guards, loc dedup
// ---------------------------------------------------------------------------

#[test]
fn pattern_split_queries_global_fallback_and_guards() {
    // Local span covers 3 cycles, global span only 1: indices past
    // the global cycles fall back to the last global sub-span.
    let pat = pure('x').split_queries();
    let mut ctx = QueryContext::new(whole_span());
    ctx.local_span = sp(Time::zero(), ti(3));
    let haps = pat.query_with_context(&ctx);
    assert_eq!(haps.len(), 3);
    assert!(haps.iter().all(|h| h.value == 'x'));

    let pat = pure(7usize).split_queries();
    let mut ctx = QueryContext::new(whole_span());
    ctx.local_span = sp(Time::zero(), ti(2));
    assert_eq!(pat.query_with_context(&ctx).len(), 2);

    // query_arc with an invalid (empty/inverted) span is empty.
    assert!(pure('x').query_arc(t(1, 2), t(1, 2)).is_empty());
    assert!(pure('x').query_arc(t(1, 2), t(1, 4)).is_empty());
    assert!(pure(3u64).query_arc(Time::one(), Time::zero()).is_empty());

    // with_query_span collapsing to an empty span queries nothing.
    let collapsed = pure('x').with_query_span(|s| TimeSpan {
        begin: s.end,
        end: s.end,
    });
    assert!(collapsed.first_cycle().is_empty());
    let collapsed = pure(9usize).with_query_span(|_| TimeSpan {
        begin: Time::one(),
        end: Time::zero(),
    });
    assert!(collapsed.first_cycle().is_empty());

    // with_loc twice with the same location does not duplicate it.
    let loc = SourceLocation { start: 2, end: 5 };
    let tagged = pure('x').with_loc(loc).with_loc(loc);
    let haps = tagged.first_cycle();
    assert_eq!(haps[0].context.locations.len(), 1);

    // local_time + global_controller under the new types.
    let local = pure('y').local_time();
    assert_eq!(local.first_cycle()[0].value, 'y');
    let ctrl: Pattern<usize> = global_controller(|_| 11usize);
    assert_eq!(ctrl.first_cycle()[0].value, 11usize);
    let ctrl: Pattern<char> = global_controller(|_| 'z');
    assert_eq!(ctrl.first_cycle()[0].value, 'z');
}

#[test]
fn pattern_into_pattern_empty_vec_and_filter_helpers_new_types() {
    let p: Pattern<String> = IntoPattern::into_pattern(Vec::<String>::new());
    assert!(p.first_cycle().is_empty());
    let p: Pattern<Value> = IntoPattern::into_pattern(Vec::<Value>::new());
    assert!(p.first_cycle().is_empty());
    let p: Pattern<char> = IntoPattern::into_pattern(vec!['a', 'b']);
    assert_eq!(p.first_cycle().len(), 2);

    // filter_values / tag / set_context / strip_context on char+usize.
    let pat = from_list(vec!['a', 'b', 'c']).filter_values(|c| *c != 'b');
    let vals: Vec<char> = pat.first_cycle().iter().map(|h| h.value).collect();
    assert_eq!(vals, ['a', 'c']);
    let tagged = pat.tag("gate");
    assert!(tagged.first_cycle()[0].context.tags.contains("gate"));
    let stripped = tagged.strip_context();
    assert!(stripped.first_cycle()[0].context.tags.is_empty());

    let pat = from_list(vec![1usize, 2, 3]).filter_values(|n| *n > 1);
    let vals: Vec<usize> = pat.first_cycle().iter().map(|h| h.value).collect();
    assert_eq!(vals, [2, 3]);
}

// ---------------------------------------------------------------------------
// span.rs — Hap helpers under the new types
// ---------------------------------------------------------------------------

#[test]
fn hap_helpers_char_usize_u64_and_cross_pairs() {
    // char discrete/continuous + with_value/with_span.
    let h = Hap::discrete(
        whole_span(),
        sp(Time::zero(), t(1, 2)),
        'a',
        Context::empty(),
    );
    assert!(h.has_onset());
    assert_eq!(h.clone().with_value(|c| c as u32).value, 97u32);
    let cont = Hap::continuous(sp(Time::zero(), t(1, 2)), 'b', Context::empty());
    assert!(!cont.has_onset());
    assert_eq!(cont.whole_or_part(), sp(Time::zero(), t(1, 2)));

    // usize with_span through a FnMut counter (whole + part = 2 calls).
    let h = Hap::discrete(whole_span(), whole_span(), 5usize, Context::empty());
    let mut calls = 0usize;
    let moved = h.with_span(|s| {
        calls += 1;
        s.shift(ti(1))
    });
    assert_eq!(calls, 2);
    assert_eq!(moved.whole, Some(sp(Time::one(), ti(2))));

    // Cross-type combine: char x usize -> String.
    let a = Hap::discrete(whole_span(), whole_span(), 'x', Context::empty());
    let b = Hap::discrete(whole_span(), whole_span(), 4u64, Context::empty());
    let out = a.combine_with(&b, |c: &char, n: &u64| format!("{c}{n}"), |w1, _| w1);
    assert_eq!(out.expect("overlap").value, "x4");

    // ControlMap-valued haps combine by merging-insert closure.
    let mut m1 = ControlMap::new();
    m1.insert("s".to_string(), Value::String("bd".to_string()));
    let a = Hap::discrete(whole_span(), whole_span(), m1, Context::empty());
    let b = Hap::discrete(
        whole_span(),
        whole_span(),
        vec![Value::Int(2)],
        Context::empty(),
    );
    let out = a.combine_with(
        &b,
        |m: &ControlMap, v: &Vec<Value>| {
            let mut merged = m.clone();
            merged.insert("n".to_string(), v[0].clone());
            merged
        },
        |_, w2| w2,
    );
    let out = out.expect("overlap");
    assert_eq!(out.value.get("n"), Some(&Value::Int(2)));
    assert_eq!(out.value.get("s"), Some(&Value::String("bd".to_string())));

    // TimeSpan constructor arms under fresh call sites.
    assert_eq!(TimeSpan::new(t(1, 2), t(1, 2)), None);
    assert_eq!(
        TimeSpan::new_clamped(t(3, 4), t(1, 4)),
        sp(t(1, 4), t(3, 4))
    );
    let eq = TimeSpan::new_clamped(t(1, 2), t(1, 2));
    assert_eq!(eq.duration(), t(1, 1_000_000));
    let swapped = sp(t(1, 4), t(3, 4)).scale(ti(-1));
    assert_eq!(swapped, sp(t(-3, 4), t(-1, 4)));
}

// ---------------------------------------------------------------------------
// extensions.rs — groove/trig_cond/seq_p/qtrigger/once/asap/arrange
// ---------------------------------------------------------------------------

#[test]
fn extensions_groove_new_types_and_weight_filtering() {
    let pat = pure('a');
    assert_eq!(pat.groove(&[]).first_cycle().len(), 1);
    assert_eq!(pat.groove(&[0, 0]).first_cycle().len(), 1);
    assert_eq!(pat.groove(&[3, 1]).first_cycle().len(), 1);
    assert_eq!(pat.groove(&[0, 3, 0, 1]).first_cycle().len(), 1);
    assert_eq!(pat.groove(&[5]).first_cycle().len(), 1);

    let pat = pure(9usize);
    assert_eq!(pat.groove(&[7, 5]).first_cycle().len(), 1);
    assert_eq!(pat.groove(&[]).first_cycle()[0].value, 9usize);

    let pat = pure(Value::Int(3));
    assert_eq!(pat.groove(&[2, 3]).first_cycle().len(), 1);

    // Multi-hap groove warp preserves hap count over two cycles.
    let pat = from_list(vec!['a', 'b', 'c', 'd']);
    let warped = pat.groove(&[3, 1]);
    assert_eq!(warped.query_arc(Time::zero(), ti(2)).len(), 8);
}

#[test]
fn extensions_trig_cond_all_variants_new_types() {
    // Ratio: fires on cycle 0 of every 2 (activation 0).
    let pat = pure('a').trig_cond(TrigCondition::Ratio { a: 1, b: 2 }, 0);
    assert_eq!(pat.query_arc(Time::zero(), ti(2)).len(), 1);
    let pat = pure(4usize).trig_cond(TrigCondition::Ratio { a: 2, b: 2 }, 0);
    assert_eq!(pat.query_arc(Time::zero(), ti(2)).len(), 1);
    // Ratio with b == 0 never fires.
    let pat = pure('a').trig_cond(TrigCondition::Ratio { a: 1, b: 0 }, 0);
    assert!(pat.query_arc(Time::zero(), ti(2)).is_empty());

    // FirstCycle true fires only on the activation cycle; false after.
    let pat = pure(Value::Int(1)).trig_cond(TrigCondition::FirstCycle { expected: true }, 1);
    assert_eq!(pat.query_arc(Time::zero(), ti(3)).len(), 1);
    let pat = pure(1.5f64).trig_cond(TrigCondition::FirstCycle { expected: false }, 0);
    assert_eq!(pat.query_arc(Time::zero(), ti(3)).len(), 2);

    // FillLatch reads the query-context fill flag.
    let pat = pure('f').trig_cond(TrigCondition::FillLatch { active: true }, 0);
    let mut ctx = QueryContext::new(whole_span());
    ctx.fill_active = true;
    assert_eq!(pat.query_with_context(&ctx).len(), 1);
    let mut ctx = QueryContext::new(whole_span());
    ctx.fill_active = false;
    assert!(pat.query_with_context(&ctx).is_empty());

    // Previous-conditional variants start from a false ledger entry.
    let pat = pure('p').trig_cond(
        TrigCondition::PreviousConditionalOnSameStream { expected: false },
        0,
    );
    assert_eq!(pat.query_arc(Time::zero(), ti(2)).len(), 2);
    let pat = pure('p').trig_cond(
        TrigCondition::PreviousConditionalOnSameStream { expected: true },
        0,
    );
    assert!(pat.query_arc(Time::zero(), ti(2)).is_empty());
    let pat = pure('n').trig_cond(
        TrigCondition::PreviousConditionalOnNeighborStream { expected: false },
        0,
    );
    assert_eq!(pat.query_arc(Time::zero(), ti(2)).len(), 2);
    let pat = pure('n').trig_cond(
        TrigCondition::PreviousConditionalOnNeighborStream { expected: true },
        0,
    );
    assert!(pat.query_arc(Time::zero(), ti(2)).is_empty());
}

#[test]
fn extensions_seq_qtrigger_once_asap_arrange_new_types() {
    // seq_p: a valid block plays; an inverted window is skipped; a
    // block outside the queried span contributes nothing.
    let pat = seq_p(vec![
        (ti(2), ti(3), pure('a')),
        (ti(3), ti(2), pure('b')),
        (ti(1), ti(2), pure('c')),
    ]);
    let vals: Vec<char> = pat
        .query_arc(Time::zero(), ti(4))
        .iter()
        .map(|h| h.value)
        .collect();
    assert!(vals.contains(&'c'), "{vals:?}");
    assert!(!vals.contains(&'b'), "{vals:?}");
    assert!(vals.contains(&'a'), "{vals:?}");

    // qtrigger before activation is silent; from activation it plays.
    let pat = qtrigger(&pure('a'), ti(2));
    assert!(pat.query_arc(Time::zero(), ti(2)).is_empty());
    let vals: Vec<char> = pat
        .query_arc(Time::zero(), ti(3))
        .iter()
        .map(|h| h.value)
        .collect();
    assert!(vals.contains(&'a'), "{vals:?}");

    // once at an exact cycle boundary vs mid-cycle.
    let pat = once(&pure('a'), Time::zero());
    assert_eq!(pat.query_arc(Time::zero(), Time::one()).len(), 1);
    let pat = once(&pure('b'), t(1, 2));
    assert!(pat.query_arc(Time::zero(), Time::one()).is_empty());
    assert!(!pat.query_arc(Time::zero(), ti(2)).is_empty());

    // asap from a fractional now.
    let pat = asap(&pure('c'), t(1, 2));
    assert!(!pat.query_arc(Time::zero(), ti(2)).is_empty());

    // arrange skips non-positive sections; all-zero is silence.
    let pat = arrange(vec![
        (Time::zero(), pure('a')),
        (ti(-1), pure('b')),
        (Time::one(), pure('c')),
    ]);
    let vals: Vec<char> = pat.first_cycle().iter().map(|h| h.value).collect();
    assert_eq!(vals, ['c']);
    let pat = arrange(vec![(Time::zero(), pure('a')), (ti(-2), pure('b'))]);
    assert!(pat.first_cycle().is_empty());
    let pat = arrange(vec![(Time::one(), pure(5usize))]);
    assert_eq!(pat.first_cycle()[0].value, 5usize);
}

// ---------------------------------------------------------------------------
// tonal.rs — arp_with under fn-pointer / capturing modes; TonalExt edges
// ---------------------------------------------------------------------------

fn reverse_notes(notes: &[Value]) -> Vec<Value> {
    notes.iter().rev().cloned().collect()
}

fn midi_values(pat: &Pattern<Value>) -> Vec<f64> {
    pat.first_cycle()
        .iter()
        .map(|h| h.value.as_f64().unwrap_or(f64::NAN))
        .collect()
}

#[test]
fn tonal_arp_with_fn_pointer_and_capturing_modes() {
    let chords = pure(Value::List(vec![
        Value::Note(silverwave_core::NoteValue::Midi(60.0)),
        Value::Note(silverwave_core::NoteValue::Midi(64.0)),
        Value::Note(silverwave_core::NoteValue::Midi(67.0)),
    ]));

    // Fn-pointer mode instantiation (distinct from closure modes).
    let modes: Pattern<NoteModeFn> = pure(reverse_notes);
    let arped = arp_with(&chords, &modes);
    assert_eq!(midi_values(&arped), [67.0, 64.0, 60.0]);

    // Capturing closure mode: rotate left by the captured amount.
    let shift = 1usize;
    let modes = pure(move |notes: &[Value]| {
        if notes.is_empty() {
            Vec::new()
        } else {
            let k = shift % notes.len();
            notes[k..]
                .iter()
                .chain(notes[..k].iter())
                .cloned()
                .collect()
        }
    });
    let arped = arp_with(&chords, &modes);
    assert_eq!(midi_values(&arped), [64.0, 67.0, 60.0]);

    // Non-List chord value passes through under the fn-pointer mode.
    let scalar = pure(Value::Int(7));
    let passed = arp_with(&scalar, &pure(reverse_notes));
    assert_eq!(passed.first_cycle()[0].value, Value::Int(7));

    // Silent mode pattern arpeggiates nothing.
    let silent_modes: Pattern<NoteModeFn> = silence();
    assert!(arp_with(&chords, &silent_modes).first_cycle().is_empty());
}

#[test]
fn tonal_ext_invalid_symbol_arms() {
    // voicing on an unparseable symbol returns the value unchanged.
    let pat = pure(Value::String("notachord!!".to_string()));
    assert_eq!(
        pat.voicing().first_cycle()[0].value,
        Value::String("notachord!!".to_string())
    );
    // voicing on a non-string value is a passthrough too.
    let pat = pure(Value::Int(9));
    assert_eq!(pat.voicing().first_cycle()[0].value, Value::Int(9));

    // chord with an unparseable symbol yields Null.
    let pat = pure(Value::String("@@bad".to_string()));
    let chorded = pat.chord(&pure("@@bad".to_string()));
    assert_eq!(chorded.first_cycle()[0].value, Value::Null);

    // root_notes: invalid symbol passthrough; list takes the first.
    let pat = pure(Value::String("notachord!!".to_string()));
    assert_eq!(
        pat.root_notes(4).first_cycle()[0].value,
        Value::String("notachord!!".to_string())
    );
    let pat = pure(Value::List(vec![Value::Int(11), Value::Int(12)]));
    assert_eq!(pat.root_notes(4).first_cycle()[0].value, Value::Int(11));
    let pat = pure(Value::List(vec![]));
    assert_eq!(pat.root_notes(4).first_cycle()[0].value, Value::Null);

    // dict: invalid tagged symbol yields the tagged string itself.
    let pat = pure(Value::String("!!bad".to_string()));
    let dictated = pat.dict(&pure("nodict".to_string()));
    assert_eq!(
        dictated.first_cycle()[0].value,
        Value::String("!!bad@nodict".to_string())
    );

    // anchor on a non-list value returns it unchanged.
    let pat = pure(Value::Int(3));
    assert_eq!(
        pat.anchor(&pure("c4".to_string())).first_cycle()[0].value,
        Value::Int(3)
    );

    // transpose/scale on non-numeric values fall back to 60.0 base.
    let pat = pure(Value::Null);
    let transposed = pat.transpose(&pure(2.0f64));
    assert_eq!(
        transposed.first_cycle()[0].value,
        Value::Note(silverwave_core::NoteValue::Midi(62.0))
    );
    let _ = Rational::new_const(1, 2);
    let _state = State::new(whole_span());
}
