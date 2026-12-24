//! Edge-branch suite for previously uncovered branches in `silverwave-core`.
//!
//! Each test targets a specific guard/fallthrough branch (empty inputs, zero
//! denominators, disjoint wholes, invalid ranges, extreme exponents, alias
//! arms) through the public API, complementing `coverage_suite.rs` shapes
//! with boundary inputs those tests did not exercise.

use silverwave_core::{
    BoxedFn, Context, ControlPattern, CycleStateCheckpointer, EngineCompatibilityProfile,
    GlideCurve, Hap, IntoPattern, LruCycleStateCheckpointer, NoteValue, Pattern,
    PatternApplicative, PatternMonad, PatternTrigJoin, Rational, SamplePatternOps, SignalRange,
    SourceLocation, State, StatefulPattern, Time, TimeSpan, TrigCondition, TrigConditionLedger,
    Value, arp_with, bjorklund, choose, choose_cycles, cos_f64, exp2_f64, fastcat, irand,
    lsystem_expand, markov_pattern, once, polymeter, pure, qtrigger, run, s, scale_intervals, scan,
    silence, sin_f64, slowcat, slowcat_prime, stack, sweep_line_join, timecat, wchoose,
};
use std::collections::BTreeSet;
use std::sync::Arc as StdArc;

fn t(n: i64, d: i64) -> Time {
    Time::new_const(n, d)
}

fn ti(n: i64) -> Time {
    Time::from_integer(n)
}

fn sp(b: Time, e: Time) -> TimeSpan {
    TimeSpan::new_clamped(b, e)
}

fn dhap(w: TimeSpan, p: TimeSpan, v: i64) -> Hap<i64> {
    Hap::discrete(w, p, v, Context::empty())
}

fn vals(pat: &Pattern<i64>) -> Vec<i64> {
    pat.first_cycle().iter().map(|h| h.value).collect()
}

fn s_vals(pat: &ControlPattern) -> Vec<String> {
    pat.first_cycle()
        .iter()
        .map(|h| match h.value.get("s") {
            Some(Value::String(v)) => v.clone(),
            other => panic!("expected s string, got {other:?}"),
        })
        .collect()
}

fn is_empty<T: 'static>(pat: &Pattern<T>) -> bool {
    pat.first_cycle().is_empty()
}

// ---------------------------------------------------------------------------
// rational.rs:151 — ceil_i64 `r == 0` branch (segment missed by both core suites)
// ---------------------------------------------------------------------------

#[test]
fn rational_ceil_integer_branch() {
    // Integer rationals take the `r == 0` arm and stay put.
    assert_eq!(Rational::from_integer(3).ceil_i64(), 3);
    assert_eq!(Rational::from_integer(3).ceil(), Rational::from_integer(3));
    assert_eq!(Rational::new_const(6, 2).ceil_i64(), 3);
    assert_eq!(Rational::zero().ceil_i64(), 0);
    assert_eq!(Rational::from_integer(-2).ceil_i64(), -2);
    // Non-integer values still round away from the retained branch.
    assert_eq!(Rational::new_const(7, 3).ceil_i64(), 3);
    assert_eq!(Rational::new_const(-7, 3).ceil_i64(), -2);
    assert_eq!(Rational::new_const(1, 3).ceil(), Rational::one());
}

// ---------------------------------------------------------------------------
// algebra.rs — applicative trait methods, trig-join continuous fallback,
// squeeze_join degenerate outer haps, unwrap disjoint-wholes drop
// ---------------------------------------------------------------------------

#[test]
fn algebra_applicative_trait_methods_apply_functions() {
    let fns: Pattern<BoxedFn<i64, i64>> = pure(StdArc::new(|x: &i64| *x + 1) as BoxedFn<i64, i64>);
    let values = pure(41i64);
    assert_eq!(vals(&fns.app_both(&values)), [42]);
    assert_eq!(vals(&fns.app_left(&values)), [42]);
    assert_eq!(vals(&fns.app_right(&values)), [42]);
}

#[test]
fn algebra_trig_joins_continuous_fallback_keeps_inner_whole() {
    // reset()/restart() with a continuous (whole == None) trigger pattern hit
    // the `_ => inner_hap.whole` fallback arms in trig_zero_join/trig_join.
    let base = pure(7i64);
    let on = pure(true);
    let off = pure(false);
    assert_eq!(vals(&base.reset(&on)), [7]);
    assert_eq!(vals(&base.restart(&on)), [7]);
    assert!(is_empty(&base.reset(&off)));
    assert!(is_empty(&base.restart(&off)));
}

#[test]
fn algebra_squeeze_join_degenerate_outer_haps_are_skipped() {
    // Zero-duration whole (351: `continue`) and zero-width part producing an
    // invalid relative span (357: `continue`) both yield no events.
    let zero_dur_outer: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap {
            whole: Some(TimeSpan {
                begin: Time::zero(),
                end: Time::zero(),
            }),
            part: sp(Time::zero(), Time::one()),
            value: pure(5),
            context: Context::empty(),
        }]
    });
    assert!(is_empty(
        &<Pattern<i64> as PatternMonad<i64>>::squeeze_join(&zero_dur_outer)
    ));

    let zero_width_part_outer: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap {
            whole: Some(sp(Time::zero(), Time::one())),
            part: TimeSpan {
                begin: Time::one(),
                end: Time::one(),
            },
            value: pure(5),
            context: Context::empty(),
        }]
    });
    assert!(is_empty(
        &<Pattern<i64> as PatternMonad<i64>>::squeeze_join(&zero_width_part_outer)
    ));

    // Positive control: a well-formed outer hap squeezes the inner cycle in.
    let good_outer: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap {
            whole: Some(sp(Time::zero(), Time::one())),
            part: sp(Time::zero(), Time::one()),
            value: pure(5),
            context: Context::empty(),
        }]
    });
    assert_eq!(
        vals(&<Pattern<i64> as PatternMonad<i64>>::squeeze_join(
            &good_outer
        )),
        [5]
    );
}

#[test]
fn algebra_unwrap_drops_disjoint_wholes_and_keeps_continuous() {
    // Both wholes present but disjoint -> `continue` (279), event dropped.
    let inner_disjoint: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(t(3, 4), Time::one()),
            sp(Time::zero(), Time::one()),
            9,
        )]
    });
    let outer: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap {
            whole: Some(sp(Time::zero(), t(1, 2))),
            part: sp(Time::zero(), Time::one()),
            value: inner_disjoint.clone(),
            context: Context::empty(),
        }]
    });
    assert!(is_empty(&<Pattern<i64> as PatternMonad<i64>>::unwrap(
        &outer
    )));

    // Overlapping wholes -> kept with the intersected whole.
    let inner_ok: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(Time::zero(), t(1, 4)),
            sp(Time::zero(), Time::one()),
            9,
        )]
    });
    let outer_ok: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap {
            whole: Some(sp(Time::zero(), t(1, 2))),
            part: sp(Time::zero(), Time::one()),
            value: inner_ok.clone(),
            context: Context::empty(),
        }]
    });
    let joined = <Pattern<i64> as PatternMonad<i64>>::unwrap(&outer_ok).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].value, 9);
    assert_eq!(joined[0].whole, Some(sp(Time::zero(), t(1, 4))));

    // Continuous outer (whole == None) -> `_ => None` fallback (283), kept.
    let inner_continuous: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(Time::zero(), Time::one()),
            sp(Time::zero(), Time::one()),
            3,
        )]
    });
    let continuous_outer: Pattern<Pattern<i64>> = Pattern::new(move |st| {
        vec![Hap::continuous(
            st.span,
            inner_continuous.clone(),
            Context::empty(),
        )]
    });
    let joined = <Pattern<i64> as PatternMonad<i64>>::unwrap(&continuous_outer).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].whole, None);
    assert_eq!(joined[0].value, 3);
}

#[test]
fn algebra_sweep_line_join_empty_inputs() {
    let haps = pure(1i64).first_cycle();
    let empty: Vec<Hap<i64>> = Vec::new();
    assert!(
        sweep_line_join(
            empty.clone(),
            haps.clone(),
            |a: &i64, b: &i64| a + b,
            |wa, _| { (true, wa) }
        )
        .is_empty()
    );
    assert!(sweep_line_join(empty, haps, |a: &i64, b: &i64| a + b, |wa, _| (true, wa)).is_empty());
}

// ---------------------------------------------------------------------------
// combinators.rs — empty/zero/invalid guard branches
// ---------------------------------------------------------------------------

#[test]
fn combinators_empty_collection_guards_are_silence() {
    assert!(is_empty(&stack::<i64>(Vec::new())));
    assert!(is_empty(&slowcat::<i64>(Vec::new())));
    assert!(is_empty(&slowcat_prime::<i64>(Vec::new())));
    assert!(is_empty(&fastcat::<i64>(Vec::new())));
    assert!(is_empty(&timecat::<i64>(Vec::new())));
    // timecat filters non-positive weights; all-zero weights -> silence.
    assert!(is_empty(&timecat(vec![(Time::zero(), pure(1i64))])));
    assert!(is_empty(&timecat(vec![
        (Time::zero(), pure(1i64)),
        (t(-1, 2), pure(2i64)),
    ])));
}

#[test]
fn combinators_zero_and_negative_factor_guards() {
    assert!(is_empty(&run(0)));
    assert!(is_empty(&run(-3)));
    assert!(is_empty(&scan(0)));
    assert!(is_empty(&scan(-1)));
    let p = pure(1i64);
    assert!(is_empty(&p.fast(Time::zero())));
    assert!(is_empty(&p.slow(Time::zero())));
    assert!(is_empty(&p.iter(0)));
    assert!(is_empty(&p.iter(-2)));
    assert!(is_empty(&p.iter_back(0)));
    assert!(is_empty(&p.iter_back(-1)));
    assert!(is_empty(&p.segment(Time::zero())));
    assert!(is_empty(&p.segment(ti(-1))));
    assert!(is_empty(&p.linger(Time::zero())));
    assert!(is_empty(&p.ribbon(Time::zero(), Time::zero())));
    assert!(is_empty(&p.ply(Time::zero())));
    assert!(is_empty(&p.ply(t(-1, 2))));
}

#[test]
fn combinators_fast_negative_factor_reverses() {
    // fast(-2) == rev().fast(2): with a subdivided pattern the reversal is
    // observable in the emitted value order.
    let base = run(4);
    let neg = base.fast(ti(-2));
    let pos = base.rev().fast(ti(2));
    assert_eq!(vals(&neg), vals(&pos));
    assert!(!vals(&neg).is_empty());
}

#[test]
fn combinators_invalid_range_guards() {
    let p = pure(3i64);
    assert!(is_empty(&p.compress(t(-1, 2), Time::one())));
    assert!(is_empty(&p.compress(t(1, 2), t(1, 2))));
    assert!(is_empty(&p.compress(Time::zero(), t(3, 2))));
    assert!(is_empty(&p.zoom(t(-1, 2), Time::one())));
    assert!(is_empty(&p.zoom(Time::zero(), t(3, 2))));
    assert!(is_empty(&p.inside(Time::zero(), |q| q.clone())));
    assert!(is_empty(&p.outside(Time::zero(), |q| q.clone())));
    // within() with an invalid window returns the pattern unchanged.
    assert_eq!(vals(&p.within(t(1, 2), t(1, 2), |q| q.fast(ti(9)))), [3]);
    assert_eq!(
        vals(&p.within(t(-1, 2), Time::one(), |q| q.fast(ti(9)))),
        [3]
    );
}

#[test]
fn combinators_clone_guard_branches_return_self_unchanged() {
    let p = run(3);
    let base = vals(&p);
    assert_eq!(vals(&p.swing_by(t(1, 4), Time::zero())), base);
    assert_eq!(vals(&p.every_offset(0, 0, |q| q.fast(ti(9)))), base);
    assert_eq!(vals(&p.every_offset(-2, 1, |q| q.fast(ti(9)))), base);
    assert_eq!(
        vals(&p.each(Vec::<fn(&Pattern<i64>) -> Pattern<i64>>::new())),
        base
    );
    assert_eq!(vals(&p.whenmod(0, 2, |q| q.fast(ti(9)))), base);
    assert_eq!(vals(&p.whenmod(-1, 2, |q| q.fast(ti(9)))), base);
    assert_eq!(vals(&p.chunk(0, |q| q.fast(ti(9)))), base);
    assert_eq!(vals(&p.chunk_back(-3, |q| q.fast(ti(9)))), base);
}

#[test]
fn combinators_segment_partial_window_skips_out_of_span_steps() {
    // segment() lines 290-291: steps whose window does not intersect the
    // queried sub-span are skipped (`continue`).
    let pat = pure(9i64).segment(ti(3));
    let state = State::new(sp(Time::zero(), t(1, 2)));
    let haps = pat.query(&state);
    assert_eq!(haps.len(), 2);
    assert!(haps.iter().all(|h| h.value == 9));
}

#[test]
fn combinators_ribbon_negative_query_time_wraps() {
    // ribbon() line 486 (`rel + cycles`): a negative query origin makes the
    // cycle-relative offset wrap by one ribbon length.
    let pat = pure(5i64).ribbon(t(1, 2), Time::one());
    let haps = pat.query_arc(t(-1, 2), Time::one());
    assert!(!haps.is_empty());
    assert!(haps.iter().all(|h| h.value == 5));
}

#[test]
fn combinators_control_echo_guards_and_undegrade() {
    let bd = s("bd");
    assert!(bd.stut(0, 0.5, Time::one()).first_cycle().is_empty());
    assert!(
        bd.echo_with(0, Time::one(), |p| p.clone())
            .first_cycle()
            .is_empty()
    );

    // undegrade() is exactly undegrade_by(0.5).
    let a = s("bd sd").undegrade().first_cycle();
    let b = s("bd sd").undegrade_by(0.5).first_cycle();
    let a_s: Vec<String> = a
        .iter()
        .map(|h| match h.value.get("s") {
            Some(Value::String(v)) => v.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    let b_s: Vec<String> = b
        .iter()
        .map(|h| match h.value.get("s") {
            Some(Value::String(v)) => v.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(a_s, b_s);
}

#[test]
fn combinators_slowcat_empty_via_public_api() {
    // slowcat's empty guard (52) reached through the public free function with
    // a typed empty vec.
    let none: Vec<Pattern<String>> = Vec::new();
    assert!(slowcat(none).first_cycle().is_empty());
}

// ---------------------------------------------------------------------------
// extensions.rs — guard branches
// ---------------------------------------------------------------------------

#[test]
fn extensions_trig_condition_ratio_zero_denominator_is_false() {
    let mut ledger = TrigConditionLedger::default();
    let cond = TrigCondition::Ratio { a: 1, b: 0 };
    assert!(!cond.evaluate(0, &mut ledger));
    assert!(!cond.evaluate(3, &mut ledger));
}

#[test]
fn extensions_plock_table_groove_invalid_inputs_clone_self() {
    let base = s("bd sd");
    let patch = s("hh");
    let base_s = s_vals(&base);

    // plock: zero total steps / out-of-range step index -> unchanged clone.
    assert_eq!(s_vals(&base.plock(0, 0, &patch)), base_s);
    assert_eq!(s_vals(&base.plock(2, 2, &patch)), base_s);

    // table: non-positive tick rate -> unchanged clone.
    assert_eq!(s_vals(&base.table(Time::zero(), &patch)), base_s);
    assert_eq!(s_vals(&base.table(t(-1, 2), &patch)), base_s);

    // groove: empty / all-zero weights -> unchanged clone.
    assert_eq!(s_vals(&base.groove(&[])), base_s);
    assert_eq!(s_vals(&base.groove(&[0, 0, 0])), base_s);
}

#[test]
fn extensions_once_boundary_and_qtrigger_before_activation() {
    // once() line 244: `now` exactly on a cycle boundary starts at `now`.
    let at_boundary = once(&pure(7i64), Time::one());
    let at_vals: Vec<i64> = at_boundary
        .query_arc(ti(1), ti(2))
        .iter()
        .map(|h| h.value)
        .collect();
    assert_eq!(at_vals, [7]);
    // Mid-cycle `now` quantizes to the next boundary (else arm).
    let mid = once(&pure(7i64), t(1, 2));
    let mid_vals: Vec<i64> = mid
        .query_arc(ti(1), ti(2))
        .iter()
        .map(|h| h.value)
        .collect();
    assert_eq!(mid_vals, [7]);

    // qtrigger() line 261: query span entirely before activation -> empty.
    let trig = qtrigger(&pure(1i64), Time::from_integer(5));
    assert!(trig.first_cycle().is_empty());
    let after = qtrigger(&pure(1i64), Time::zero());
    assert_eq!(vals(&after), [1]);
}

#[test]
fn extensions_fade_guards() {
    let pat = s("bd sd");
    // fade_in: non-positive cycles -> unchanged clone (271);
    // events before start_cycle are skipped (279).
    assert_eq!(
        s_vals(&pat.fade_in(Time::zero(), Time::zero())),
        s_vals(&pat)
    );
    assert!(pat.fade_in(ti(1), Time::one()).first_cycle().is_empty());
    assert!(
        !pat.fade_in(ti(1), Time::one())
            .query_arc(ti(1), ti(2))
            .is_empty()
    );
    // fade_out: non-positive cycles -> silence (295).
    assert!(
        pat.fade_out(Time::zero(), Time::zero())
            .first_cycle()
            .is_empty()
    );
    assert!(
        pat.fade_out(Time::zero(), t(-1, 2))
            .first_cycle()
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// pattern.rs — IntoPattern impl arms (232-317)
// ---------------------------------------------------------------------------

#[test]
fn pattern_into_pattern_impl_arms() {
    // Pattern<T> identity.
    let p_owned: Pattern<i64> = pure(4).into_pattern();
    assert_eq!(vals(&p_owned), [4]);
    // &Pattern<T> clone.
    let p_ref: Pattern<i64> = (&pure(5i64)).into_pattern();
    assert_eq!(vals(&p_ref), [5]);
    // usize / isize / bool scalar impls.
    let p_usize: Pattern<usize> = 3usize.into_pattern();
    assert_eq!(p_usize.first_cycle()[0].value, 3);
    let p_isize: Pattern<isize> = (-2isize).into_pattern();
    assert_eq!(p_isize.first_cycle()[0].value, -2);
    let p_bool: Pattern<bool> = true.into_pattern();
    assert!(p_bool.first_cycle()[0].value);
    // String from an owned String (302-304).
    let p_string: Pattern<String> = String::from("bd").into_pattern();
    assert_eq!(p_string.first_cycle()[0].value, "bd");
    // Vec<T> empty -> silence (317); non-empty -> fastcat of pures.
    let p_empty: Pattern<i64> = Vec::<i64>::new().into_pattern();
    assert!(p_empty.first_cycle().is_empty());
    let p_vec: Pattern<i64> = vec![1i64, 2].into_pattern();
    assert_eq!(vals(&p_vec), [1, 2]);
}

// ---------------------------------------------------------------------------
// signals.rs — guard + rounding branches
// ---------------------------------------------------------------------------

#[test]
fn signals_guards_and_rounding_branches() {
    assert!(is_empty(&irand(0)));
    assert!(is_empty(&irand(-3)));
    assert!(is_empty(&choose::<i64>(Vec::new())));
    assert!(is_empty(&choose_cycles::<i64>(Vec::new())));
    // wchoose filters non-positive weights; none left -> silence (193).
    assert!(is_empty(&wchoose(vec![(0.0, "a"), (-1.0, "b")])));
    // Single active item reaches the tail pick (210) without scanning.
    assert_eq!(wchoose(vec![(1.0, 9i64)]).first_cycle()[0].value, 9);
    assert_eq!(
        wchoose(vec![(0.0, 1i64), (2.0, 7i64)]).first_cycle()[0].value,
        7
    );

    // quantize: non-positive steps -> clone unchanged (244).
    let sig = pure(0.37f64);
    assert_eq!(sig.quantize(0.0).first_cycle()[0].value, 0.37);
    assert_eq!(sig.quantize(-4.0).first_cycle()[0].value, 0.37);
    // quantize: negative scaled value rounds via the (251) arm.
    let neg = pure(-0.3f64).quantize(4.0);
    assert_eq!(neg.first_cycle()[0].value, -0.25);
    // smooth: non-positive window -> clone unchanged (259).
    assert_eq!(sig.smooth(Time::zero()).first_cycle().len(), 1);
    assert_eq!(sig.smooth(t(-1, 2)).first_cycle()[0].value, 0.37);
}

#[test]
fn signals_sin_negative_range_and_ln_guards() {
    // sin_f64 line 97: r in (-TAU, -PI) wraps by +TAU.
    let expected = (-4.0f64).sin();
    assert!((sin_f64(-4.0) - expected).abs() < 1e-9);
    assert!((cos_f64(-4.0) - (-4.0f64).cos()).abs() < 1e-9);
    // ln_f64 guard (277): non-positive inputs saturate to -1e9.
    assert_eq!(silverwave_core::ln_f64(0.0), -1e9);
    assert_eq!(silverwave_core::ln_f64(-2.5), -1e9);
    assert!((silverwave_core::ln_f64(core::f64::consts::E) - 1.0).abs() < 1e-9);
}

// ---------------------------------------------------------------------------
// span.rs:271 — Hap::combine_with disjoint parts
// ---------------------------------------------------------------------------

#[test]
fn span_combine_with_disjoint_parts_is_none_and_overlap_merges() {
    let left = Hap::discrete(
        sp(Time::zero(), Time::one()),
        sp(Time::zero(), t(1, 2)),
        2i64,
        Context {
            locations: vec![SourceLocation { start: 0, end: 2 }],
            tags: BTreeSet::from(["a".to_string()]),
        },
    );
    let disjoint = Hap::discrete(
        sp(Time::zero(), Time::one()),
        sp(t(3, 4), Time::one()),
        3i64,
        Context::empty(),
    );
    // Disjoint parts -> None via the `?` at span.rs:271.
    assert!(
        left.combine_with(&disjoint, |a, b| a + b, |wa, _| wa)
            .is_none()
    );

    let overlap = Hap::discrete(
        sp(t(1, 2), Time::one()),
        sp(t(1, 4), t(3, 4)),
        4i64,
        Context {
            locations: vec![SourceLocation { start: 5, end: 6 }],
            tags: BTreeSet::from(["b".to_string()]),
        },
    );
    let combined = left
        .combine_with(
            &overlap,
            |a, b| a + b,
            |wa, wb| wa.and_then(|w| wb.and_then(|o| w.intersection(o))),
        )
        .expect("overlapping parts combine");
    assert_eq!(combined.value, 6);
    assert_eq!(combined.part, sp(t(1, 4), t(1, 2)));
    assert_eq!(combined.whole, Some(sp(t(1, 2), Time::one())));
    assert_eq!(combined.context.locations.len(), 2);
    assert!(combined.context.tags.contains("a"));
    assert!(combined.context.tags.contains("b"));
}

// ---------------------------------------------------------------------------
// stateful.rs — LRU eviction, reset() surface, markov guards, lsystem, glide
// ---------------------------------------------------------------------------

#[test]
fn stateful_lru_eviction_over_checkpoint_cap() {
    // state_at_cycle beyond MAX_STATE_CHECKPOINTS_PER_STREAM exercises the
    // oldest-entry eviction (59-61) while still producing the exact fold.
    let cp = LruCycleStateCheckpointer::new(0i64, 0);
    let step = |_c: i64, &s: &i64| s + 1;
    assert_eq!(cp.state_at_cycle(300, &step), 300);
    assert_eq!(cp.state_at_cycle(257, &step), 257);
}

#[test]
fn stateful_reset_surface_keeps_pattern_queryable() {
    // StatefulPattern::reset (120-122) delegates to the checkpointer's
    // reset_state, which the LRU checkpointer currently treats as a no-op
    // (stateful.rs:69). Pin the observable contract: reset is callable and
    // the pattern keeps emitting deterministically.
    let sp = StatefulPattern::new(
        0i64,
        |_cyc: i64, &st: &i64| st + 1,
        |_cyc: i64, &st: &i64, sub: TimeSpan| vec![Hap::discrete(sub, sub, st, Context::empty())],
    );
    let pat = sp.as_pattern().clone();
    assert_eq!(pat.query_arc(ti(2), ti(3))[0].value, 2);
    sp.reset(100, 2);
    // No-op reset in the LRU checkpointer: emission remains the plain fold.
    assert_eq!(pat.query_arc(ti(2), ti(3))[0].value, 2);
    assert_eq!(sp.as_pattern().query_arc(ti(3), ti(4))[0].value, 3);
}

#[test]
fn stateful_markov_missing_and_zero_rows_fall_back_to_zero() {
    // Initial state outside the matrix (190: missing row -> 0). The chain
    // falls back to state 0 on the first transition and stays there.
    let missing = markov_pattern(5, 2, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    let haps = missing.query_arc(ti(2), ti(3));
    assert!(!haps.is_empty());
    assert!(haps.iter().all(|h| h.value == 0));

    // All-zero row (194: total <= 0 -> 0).
    let zero_row = markov_pattern(0, 2, vec![vec![0.0, 0.0], vec![1.0, 0.0]]);
    let haps = zero_row.query_arc(ti(2), ti(3));
    assert!(!haps.is_empty());
    assert!(haps.iter().all(|h| h.value == 0));
}

#[test]
fn stateful_lsystem_passthrough_and_glide_curve_names() {
    // Characters without a rule pass through unchanged (257).
    assert_eq!(lsystem_expand("ab", &[('a', "aa")], 1), "aab");
    assert_eq!(lsystem_expand("xy", &[('a', "aa")], 2), "xy");
    assert_eq!(lsystem_expand("a", &[('a', "ab")], 2), "abb");

    let pat = s("bd");
    for (curve, name) in [
        (GlideCurve::Linear, "linear"),
        (GlideCurve::Exponential, "exponential"),
        (GlideCurve::EqualPowerScurve, "scurve"),
    ] {
        let haps = pat.glide(Time::one(), curve).first_cycle();
        assert_eq!(
            haps[0].value.get("glide_curve"),
            Some(&Value::String(name.to_string()))
        );
    }
}

// ---------------------------------------------------------------------------
// stepwise.rs — euclid edges, step-family guards, slice-family zero guards
// ---------------------------------------------------------------------------

#[test]
fn stepwise_bjorklund_edge_counts() {
    assert!(bjorklund(3, 0, 0).is_empty());
    assert!(bjorklund(3, -2, 0).is_empty());
    assert_eq!(bjorklund(0, 8, 0), vec![false; 8]);
    assert_eq!(bjorklund(8, 8, 0), vec![true; 8]);
    assert_eq!(bjorklund(0, 0, 0), Vec::<bool>::new());
}

#[test]
fn stepwise_euclid_and_step_family_guards() {
    let pat = pure(1i64);
    assert!(is_empty(&pat.euclid_rot(2, 0, 0)));
    // Reference semantics: negative steps delegate to euclidLegato
    // (`euclid(2, -1)` == `euclidLegato(2, 1)`), not silence.
    assert_eq!(
        vals(&pat.euclid_rot(2, -1, 0)),
        vals(&pat.euclid_legato_rot(2, 1, 0))
    );
    assert!(!vals(&pat.euclid_rot(2, -1, 0)).is_empty());
    assert!(is_empty(&pat.euclid_inv(2, 0)));
    assert!(is_empty(&pat.euclid_full(2, 0, &pat)));
    assert!(is_empty(&pat.step(Time::zero())));
    assert!(is_empty(&pat.step(t(-1, 2))));
    assert!(is_empty(&pat.pace(Time::zero())));
    assert!(is_empty(&pat.take_steps(0)));
    assert_eq!(vals(&pat.drop_steps(0)), vals(&pat));
    assert_eq!(vals(&pat.rot(0)), vals(&pat));
    // rot() on an empty (silent) cycle hits the len==0 `continue` (174).
    let silent_rot: Pattern<i64> = silence();
    assert!(is_empty(&silent_rot.rot(1)));
    // polymeter with no patterns -> silence (209).
    assert!(is_empty(&polymeter::<i64>(Vec::new(), None)));
}

#[test]
fn stepwise_slice_family_zero_guards_are_silence() {
    let pat = s("bd sd");
    let idx = pure(0i64);
    assert!(pat.striate(0).first_cycle().is_empty());
    assert!(pat.chop(0).first_cycle().is_empty());
    assert!(pat.slice(0, &idx).first_cycle().is_empty());
    assert!(pat.splice(0, &idx).first_cycle().is_empty());
    assert!(pat.randslice(0).first_cycle().is_empty());
    assert!(pat.scramble(0).first_cycle().is_empty());
    assert!(pat.shuffle(0).first_cycle().is_empty());
}

#[test]
fn stepwise_scramble_shuffle_partial_window_stays_in_span() {
    // scramble/shuffle `continue` arms (361/405): destination windows outside
    // the queried sub-span produce no events beyond the span end.
    let pat = s("bd");
    let half = State::new(sp(Time::zero(), t(1, 2)));
    for hap in pat.scramble(2).query(&half) {
        assert!(hap.part.begin < t(1, 2));
    }
    for hap in pat.shuffle(2).query(&half) {
        assert!(hap.part.begin < t(1, 2));
    }
}

// ---------------------------------------------------------------------------
// tonal.rs:360 — arp_with non-List fallback; scale table arms
// ---------------------------------------------------------------------------

#[test]
fn tonal_arp_with_non_list_value_passes_through() {
    // arp_with line 360: a non-List chord value is passed through unchanged
    // (pure clone) instead of being arpeggiated.
    type ModeFn = fn(&[Value]) -> Vec<Value>;
    let chords: Pattern<Value> = pure(Value::Int(3));
    let modes: Pattern<ModeFn> = pure(|notes: &[Value]| notes.to_vec());
    let out = arp_with(&chords, &modes);
    assert_eq!(out.first_cycle()[0].value, Value::Int(3));
}

#[test]
fn tonal_scale_table_named_and_fallback_arms() {
    assert_eq!(scale_intervals("iwato"), &[0, 1, 5, 6, 10]);
    assert_eq!(scale_intervals("kumoi"), &[0, 2, 3, 7, 9]);
    assert_eq!(scale_intervals("pelog"), &[0, 1, 3, 7, 8]);
    assert_eq!(scale_intervals("prometheus"), &[0, 2, 4, 6, 9, 10]);
    assert_eq!(scale_intervals("enigmatic"), &[0, 1, 4, 6, 8, 10, 11]);
    assert_eq!(scale_intervals("spanish"), &[0, 1, 4, 5, 7, 8, 10]);
    assert_eq!(
        scale_intervals("phrygian:dominant"),
        &[0, 1, 4, 5, 7, 8, 10]
    );
    assert_eq!(
        scale_intervals("chromatic"),
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]
    );
    // Unknown scale falls back to the major scale (40).
    assert_eq!(scale_intervals("no-such-scale"), &[0, 2, 4, 5, 7, 9, 11]);
    // Trimming / case folding still resolves.
    assert_eq!(scale_intervals("  IWATO "), &[0, 1, 5, 6, 10]);
}

// ---------------------------------------------------------------------------
// value.rs — pitch parsing arms, to_freq None path, exp2 extremes,
// profile aliases, arithmetic fallthroughs
// ---------------------------------------------------------------------------

#[test]
fn value_pitch_name_arms_and_profiles() {
    let c4 = EngineCompatibilityProfile::SuperDoughC4;
    let c5 = EngineCompatibilityProfile::SuperDirtC5;
    // Default octave 4 when no octave digits follow (57).
    assert_eq!(NoteValue::Name("c".to_string()).to_midi(c4), Some(60.0));
    assert_eq!(NoteValue::Name("eb".to_string()).to_midi(c4), Some(63.0));
    // Flat accidental (48-51).
    assert_eq!(NoteValue::Name("bb4".to_string()).to_midi(c4), Some(70.0));
    // Midi variant passes through under either profile (67).
    assert_eq!(NoteValue::Midi(69.5).to_midi(c5), Some(69.5));
    // SuperDirt C5 profile: C4 = midi 48 (72).
    assert_eq!(NoteValue::Name("c4".to_string()).to_midi(c5), Some(48.0));
    // Invalid pitch letter -> None (39).
    assert_eq!(NoteValue::Name("h4".to_string()).to_midi(c4), None);
    assert_eq!(NoteValue::Name("zz".to_string()).to_midi(c4), None);
}

#[test]
fn value_to_freq_hz_invalid_note_is_none() {
    // value.rs:81 — the `?` early return when to_midi fails.
    let c4 = EngineCompatibilityProfile::SuperDoughC4;
    assert_eq!(NoteValue::Name("h4".to_string()).to_freq_hz(c4), None);
    let a4 = NoteValue::Name("a4".to_string())
        .to_freq_hz(c4)
        .expect("A4 converts");
    assert!((a4 - 440.0).abs() < 1e-6);
}

#[test]
fn value_exp2_extreme_exponents() {
    assert_eq!(exp2_f64(0.0), 1.0);
    assert!((exp2_f64(1.0) - 2.0).abs() < 1e-12);
    assert!((exp2_f64(-1.0) - 0.5).abs() < 1e-12);
    // Negative-k reciprocal path (111-112).
    assert!((exp2_f64(-10.0) - 1.0 / 1024.0).abs() < 1e-15);
    // Large positive k via from_bits path (109).
    let big = exp2_f64(100.0);
    assert!(big.is_finite() && (big / (1u128 << 100) as f64 - 1.0).abs() < 1e-12);
    assert!((exp2_f64(62.0) / (1u64 << 62) as f64 - 1.0).abs() < 1e-12);
    // Very negative k via the max(1) bits path (114).
    let tiny = exp2_f64(-100.0);
    assert!(tiny > 0.0 && (tiny / (1.0 / (1u128 << 100) as f64) - 1.0).abs() < 1e-9);
}

#[test]
fn value_profile_from_name_all_aliases() {
    let c4 = EngineCompatibilityProfile::SuperDoughC4;
    let c5 = EngineCompatibilityProfile::SuperDirtC5;
    for alias in ["strudel", "superdough", "c4", " STRUDEL "] {
        assert_eq!(
            EngineCompatibilityProfile::from_name(alias),
            Some(c4),
            "{alias}"
        );
    }
    // value.rs:136 arm — every SuperDirt alias resolves.
    for alias in ["superdirt", "tidal", "tidalcycles", "c5", "SuperDirt"] {
        assert_eq!(
            EngineCompatibilityProfile::from_name(alias),
            Some(c5),
            "{alias}"
        );
    }
    assert_eq!(
        EngineCompatibilityProfile::from_name("unknown-engine"),
        None
    );
}

#[test]
fn value_arithmetic_fallthroughs_and_coercions() {
    // Rational division by zero -> Float(0.0) (283-284); float division by
    // ~0 -> Float(0.0) (291-292).
    let r = |n: i64, d: i64| Value::Rational(Rational::new_const(n, d));
    assert_eq!(r(3, 4).div_numeric(&r(0, 1)), Value::Float(0.0));
    assert_eq!(r(3, 4).div_numeric(&r(1, 2)), r(3, 2));
    assert_eq!(
        Value::Float(1.5).div_numeric(&Value::Float(0.0)),
        Value::Float(0.0)
    );
    assert_eq!(
        Value::Float(1.5).div_numeric(&Value::Float(0.5)),
        Value::Float(3.0)
    );
    // Mismatched-type fallthroughs: add -> other (250), sub/mul/div -> self.
    assert_eq!(
        Value::String("x".to_string()).add_numeric(&Value::Int(2)),
        Value::Int(2)
    );
    assert_eq!(
        Value::String("x".to_string()).sub_numeric(&Value::Int(2)),
        Value::String("x".to_string())
    );
    assert_eq!(
        Value::String("x".to_string()).mul_numeric(&Value::Int(2)),
        Value::String("x".to_string())
    );
    assert_eq!(
        Value::String("x".to_string()).div_numeric(&Value::Int(2)),
        Value::String("x".to_string())
    );

    // Coercion arms.
    assert_eq!(Value::Int(3).as_f64(), Some(3.0));
    assert_eq!(r(1, 2).as_f64(), Some(0.5));
    assert_eq!(Value::Bool(true).as_f64(), Some(1.0));
    assert_eq!(Value::Bool(false).as_f64(), Some(0.0));
    assert_eq!(Value::Note(NoteValue::Midi(60.0)).as_f64(), Some(60.0));
    assert_eq!(
        Value::Note(NoteValue::Name("c4".to_string())).as_f64(),
        Some(60.0)
    );
    assert_eq!(Value::String("nope".to_string()).as_f64(), None);

    assert_eq!(Value::Float(3.9).as_i64(), Some(3));
    assert_eq!(r(7, 2).as_i64(), Some(3));
    assert_eq!(Value::Bool(true).as_i64(), Some(1));
    assert_eq!(Value::Bool(false).as_i64(), Some(0));
    assert_eq!(Value::String("nope".to_string()).as_i64(), None);

    assert_eq!(Value::Int(2).as_rational(), Some(Rational::from_integer(2)));
    assert_eq!(
        Value::Float(0.25).as_rational(),
        Some(Rational::new_const(1, 4))
    );
    assert_eq!(Value::String("nope".to_string()).as_rational(), None);

    assert_eq!(Value::Int(0).as_bool(), Some(false));
    assert_eq!(Value::Int(5).as_bool(), Some(true));
    assert_eq!(Value::Float(0.0).as_bool(), Some(false));
    assert_eq!(r(0, 1).as_bool(), Some(false));
    assert_eq!(r(1, 2).as_bool(), Some(true));
    assert_eq!(Value::String("nope".to_string()).as_bool(), None);
}
