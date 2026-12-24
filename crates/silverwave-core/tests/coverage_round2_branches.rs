//! Round-2 edge-branch suite for `silverwave-core`.
//!
//! Targets specific guard, fallthrough, and intersection-miss arms that the
//! earlier suites did not exercise (disjoint-wholes drops in the applicative
//! lifts, continuous-whole fallbacks in the trig joins, window-miss arms in
//! `compress`/`within`/`rev`, negative-step arms in the stepwise family,
//! span swap/inversion arms, and the remaining signal/extension branches),
//! all through the public API.

use silverwave_core::extensions::transitions;
use silverwave_core::{
    Context, ControlPatternOps, CycleStateCheckpointer, Hap, IntoPattern,
    LruCycleStateCheckpointer, Pattern, PatternMonad, PatternTrigJoin, Rational, SamplePatternOps,
    ScalaTuning, SignalRange, SourceLocation, State, StereoJux, Time, TimeSpan, TrigCondition,
    TrigConditionLedger, Value, arp_with, arrange, asap, berlin, bjorklund, cat, choose_cycles,
    cos_f64, cosine, ctrl_param, exp2_f64, fastcat, from_list, gain, global_controller, irand,
    isaw, lift_a2_both, lift_a2_left, lift_a2_right, ln_f64, lsystem_expand, markov_pattern,
    perlin, polymeter, polyrhythm, pure, qtrigger, rand, run, s, saw, seq_p, sequence, silence,
    sin_f64, sine, square, stepcat, sweep_line_join, tie_contiguous, tri, wchoose,
};
use std::collections::BTreeSet;

type I64Transform = fn(&Pattern<i64>) -> Pattern<i64>;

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

fn is_empty<T: 'static>(pat: &Pattern<T>) -> bool {
    pat.first_cycle().is_empty()
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

// ---------------------------------------------------------------------------
// algebra.rs — sweep_line_join pruning arms, applicative lift resolvers,
// inner/squeeze/trig join intersection misses and whole fallbacks
// ---------------------------------------------------------------------------

#[test]
fn algebra_sweep_line_join_right_empty_break_and_nested_miss() {
    let one = dhap(
        sp(Time::zero(), Time::one()),
        sp(Time::zero(), Time::one()),
        1,
    );
    // Right side empty: the second disjunct of the early return (25-26).
    assert!(
        sweep_line_join(
            vec![one.clone()],
            Vec::<Hap<i64>>::new(),
            |a: &i64, b: &i64| a + b,
            |wa, _| { (true, wa) }
        )
        .is_empty()
    );
    // Right hap starts after the left hap ends: sweep breaks (53-55).
    let far = dhap(sp(ti(2), ti(3)), sp(ti(2), ti(3)), 10);
    assert!(
        sweep_line_join(
            vec![one.clone()],
            vec![far],
            |a: &i64, b: &i64| a + b,
            |wa, _| (true, wa)
        )
        .is_empty()
    );
    // Nested right spans sorted by begin: the short inner span [1,2) does not
    // intersect the left part [5,6) (56 miss arm); the wide span does.
    let left = dhap(sp(t(5, 1), t(6, 1)), sp(ti(5), ti(6)), 1);
    let wide = dhap(sp(Time::zero(), ti(10)), sp(Time::zero(), ti(10)), 10);
    let short = dhap(sp(Time::one(), ti(2)), sp(Time::one(), ti(2)), 100);
    let out = sweep_line_join(
        vec![left],
        vec![wide, short],
        |a: &i64, b: &i64| a + b,
        |wa, _| (true, wa),
    );
    assert_eq!(out.iter().map(|h| h.value).collect::<Vec<_>>(), vec![11]);
}

#[test]
fn algebra_lift_a2_both_disjoint_wholes_and_continuous_fallback() {
    // Both wholes present but disjoint while parts overlap: resolver drops
    // the pair (147-150 invalid arm).
    let pa: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(Time::zero(), t(1, 2)),
            sp(Time::zero(), Time::one()),
            1,
        )]
    });
    let pb: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(t(1, 2), Time::one()),
            sp(Time::zero(), Time::one()),
            2,
        )]
    });
    assert!(
        lift_a2_both(&pa, &pb, |a, b| a + b)
            .first_cycle()
            .is_empty()
    );

    // One side continuous (whole == None): resolver keeps the pair with a
    // None whole (151 fallback arm).
    let pc: Pattern<i64> = Pattern::new(|_| {
        vec![Hap::continuous(
            sp(Time::zero(), Time::one()),
            1,
            Context::empty(),
        )]
    });
    let joined = lift_a2_both(&pc, &pure(2i64), |a, b| a + b).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].value, 3);
    assert_eq!(joined[0].whole, None);
}

#[test]
fn algebra_lift_a2_left_right_disjoint_wholes_are_dropped() {
    // app_left structure: left whole [0,1/2), right whole [1/2,1) disjoint
    // despite overlapping parts -> valid == false (179 arm).
    let pa: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(Time::zero(), t(1, 2)),
            sp(Time::zero(), Time::one()),
            10,
        )]
    });
    let pb: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(t(1, 2), Time::one()),
            sp(Time::zero(), Time::one()),
            1,
        )]
    });
    assert!(
        lift_a2_left(&pa, &pb, |a, b| a + b)
            .first_cycle()
            .is_empty()
    );

    // Positive control: overlapping wholes keep exactly one merged hap.
    let pc: Pattern<i64> = pure(1i64);
    let kept = lift_a2_left(&pa, &pc, |a, b| a + b).first_cycle();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].value, 11);
    assert_eq!(kept[0].whole, Some(sp(Time::zero(), t(1, 2))));

    // app_right structure: mirrored disjoint-wholes drop (218 arm).
    assert!(
        lift_a2_right(&pb, &pa, |a, b| a + b)
            .first_cycle()
            .is_empty()
    );
    let kept_r = lift_a2_right(&pc, &pa, |a, b| a + b).first_cycle();
    assert_eq!(kept_r.len(), 1);
    assert_eq!(kept_r[0].whole, Some(sp(Time::zero(), t(1, 2))));
}

#[test]
fn algebra_inner_and_squeeze_join_intersection_misses() {
    // inner_join: inner hap part disjoint from the outer part is dropped
    // (305 miss arm).
    let inner_far: Pattern<i64> =
        Pattern::new(|_| vec![dhap(sp(t(3, 4), Time::one()), sp(t(3, 4), Time::one()), 9)]);
    let outer: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            sp(Time::zero(), t(1, 2)),
            inner_far.clone(),
            Context::empty(),
        )]
    });
    assert!(is_empty(&<Pattern<i64> as PatternMonad<i64>>::inner_join(
        &outer
    )));

    // squeeze_join: mapped inner part outside the outer part is dropped
    // (369 miss arm), while a contained inner hap squeezes through.
    let inner_wide: Pattern<i64> =
        Pattern::new(|_| vec![dhap(sp(t(3, 4), Time::one()), sp(t(3, 4), Time::one()), 4)]);
    let outer_sq: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), Time::one()),
            sp(Time::zero(), t(1, 2)),
            inner_wide.clone(),
            Context::empty(),
        )]
    });
    assert!(is_empty(
        &<Pattern<i64> as PatternMonad<i64>>::squeeze_join(&outer_sq)
    ));
}

#[test]
fn algebra_trig_joins_disjoint_wholes_and_continuous_outer_fallback() {
    // Disjoint wholes: intersection is None but the hap is still emitted
    // with whole == None (412 / 439 (Some,Some) arms).
    let inner_disjoint: Pattern<i64> = Pattern::new(|_| {
        vec![dhap(
            sp(t(3, 4), Time::one()),
            sp(Time::zero(), Time::one()),
            9,
        )]
    });
    let outer: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            sp(Time::zero(), Time::one()),
            inner_disjoint.clone(),
            Context::empty(),
        )]
    });
    let joined = <Pattern<i64> as PatternTrigJoin<i64>>::trig_join(&outer).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].value, 9);
    assert_eq!(joined[0].whole, None);

    // Continuous outer hap (whole == None): fallback keeps the inner whole
    // (413 / 440 `_` arms).
    let cont_outer: Pattern<Pattern<i64>> =
        Pattern::new(move |st| vec![Hap::continuous(st.span, pure(5i64), Context::empty())]);
    let joined = <Pattern<i64> as PatternTrigJoin<i64>>::trig_zero_join(&cont_outer).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].value, 5);
    assert_eq!(joined[0].whole, Some(sp(Time::zero(), Time::one())));

    // Inner hap part disjoint from the outer part: dropped (410 / 437 miss).
    let inner_far: Pattern<i64> =
        Pattern::new(|_| vec![dhap(sp(ti(5), ti(6)), sp(ti(5), ti(6)), 2)]);
    let outer_far: Pattern<Pattern<i64>> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), Time::one()),
            sp(Time::zero(), Time::one()),
            inner_far.clone(),
            Context::empty(),
        )]
    });
    assert!(is_empty(
        &<Pattern<i64> as PatternTrigJoin<i64>>::trig_join(&outer_far)
    ));
}

// ---------------------------------------------------------------------------
// combinators.rs — window-miss arms, patterned-factor endpoints, mirrors
// ---------------------------------------------------------------------------

#[test]
fn combinators_rev_mirror_miss_and_positive_reversal() {
    // rev() emits in mirrored query order: values ascend while their parts
    // descend through the cycle.
    let rev_haps = run(4).rev().first_cycle();
    assert_eq!(
        rev_haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    assert_eq!(
        rev_haps.iter().map(|h| h.part.begin).collect::<Vec<_>>(),
        vec![t(3, 4), t(1, 2), t(1, 4), Time::zero()]
    );
    // A base hap whose part lies entirely outside the cycle mirrors to a
    // part disjoint from the queried sub-span and is dropped (208 miss).
    let far: Pattern<i64> =
        Pattern::new(|_| vec![dhap(sp(Time::zero(), Time::one()), sp(ti(2), t(5, 2)), 7)]);
    assert!(far.rev().first_cycle().is_empty());
}

#[test]
fn combinators_compress_outside_window_continues() {
    // Query spans entirely outside the compression window hit the
    // `continue` at 323-325 on both sides of the window.
    let c = pure(7i64).compress(Time::zero(), t(1, 2));
    assert!(c.query_arc(t(3, 4), Time::one()).is_empty());
    let c2 = pure(7i64).compress(t(1, 2), Time::one());
    assert!(c2.query_arc(Time::zero(), t(1, 4)).is_empty());
    // Inside the window the value survives.
    assert_eq!(c.query_arc(Time::zero(), t(1, 2)).len(), 1);
}

#[test]
fn combinators_within_mid_window_only_region() {
    // Sub-span entirely inside the transformed window: pre and post arms
    // miss, only the transformed (fast x2) pattern emits (421-425).
    let w = run(2).within(t(1, 4), t(3, 4), |p| p.fast(ti(2)));
    let haps = w.query_arc(t(1, 2), t(5, 8));
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, 0);
    assert_eq!(haps[0].part.begin, t(1, 2));
}

#[test]
fn combinators_ply_zero_duration_whole_and_patterned_endpoints() {
    // Zero-duration whole: sub-chunks have empty spans (TimeSpan::new at
    // 701 returns None) and nothing is emitted.
    let zero_whole: Pattern<i64> = Pattern::new(|_| {
        vec![Hap {
            whole: Some(TimeSpan {
                begin: Time::zero(),
                end: Time::zero(),
            }),
            part: sp(Time::zero(), Time::one()),
            value: 3,
            context: Context::empty(),
        }]
    });
    assert!(zero_whole.ply(ti(2)).first_cycle().is_empty());

    // Patterned ply with a Pattern<Time> factor subdivides per hap.
    let pp = pure(9i64).ply_pat(pure(ti(3)));
    assert_eq!(pp.first_cycle().len(), 3);
    assert!(pp.first_cycle().iter().all(|h| h.value == 9));

    // Patterned fast with a Pattern<Time> factor.
    assert_eq!(pure(1i64).fast_pat(pure(ti(2))).first_cycle().len(), 2);
    // Patterned degrade endpoints are deterministic for every onset.
    let d0 = run(4).degrade_by_pat(pure(0.0f64));
    assert_eq!(vals(&d0), vec![0, 1, 2, 3]);
    assert!(run(4).degrade_by_pat(pure(1.0f64)).first_cycle().is_empty());
}

#[test]
fn combinators_sometimes_by_endpoints_are_deterministic() {
    // prob == 1: degrade keeps nothing (r < 1 always), undegrade keeps
    // everything, so only the transformed copy sounds.
    let p1 = run(2).sometimes_by(1.0, |p| p.fast(ti(2)));
    assert_eq!(vals(&p1), vec![0, 1, 0, 1]);
    // prob == 0: only the original copy sounds.
    let p0 = run(2).sometimes_by(0.0, |p| p.fast(ti(2)));
    assert_eq!(vals(&p0), vec![0, 1]);
    // Out-of-range probabilities clamp to those endpoints in degrade_by.
    assert_eq!(vals(&run(4).degrade_by(-1.0)), vec![0, 1, 2, 3]);
    assert!(run(4).degrade_by(2.0).first_cycle().is_empty());
    assert!(run(4).undegrade_by(-1.0).first_cycle().is_empty());
    assert_eq!(vals(&run(4).undegrade_by(2.0)), vec![0, 1, 2, 3]);
}

#[test]
fn combinators_swing_by_shifts_odd_steps_only() {
    // n = 4 steps, offset 1/2: odd steps shift by (1/4)(1/2)/2 = 1/16.
    let swung = run(4).swing_by(t(1, 2), ti(4));
    let haps = swung.first_cycle();
    assert_eq!(
        haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    assert_eq!(
        haps.iter().map(|h| h.part.begin).collect::<Vec<_>>(),
        vec![Time::zero(), t(5, 16), t(1, 2), t(13, 16)]
    );
}

#[test]
fn combinators_stut_gain_taps_and_echo_alias() {
    // Each tap attenuates the base gain by feedback^k; over two cycles all
    // three tap gains (1x, 0.5x, 0.25x of the absent-gain default 1.0) appear
    // and no other gain values are produced.
    let stuttered = s("bd").stut(3, 0.5, t(1, 2));
    let haps = stuttered.query_arc(Time::zero(), ti(2));
    assert!(!haps.is_empty());
    let gains: Vec<f64> = haps
        .iter()
        .map(|h| {
            h.value
                .get("gain")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN)
        })
        .collect();
    for want in [1.0f64, 0.5, 0.25] {
        assert!(
            gains.iter().any(|g| approx(*g, want)),
            "expected tap gain {want} in {gains:?}"
        );
    }
    assert!(
        gains
            .iter()
            .all(|g| [1.0, 0.5, 0.25].iter().any(|w| approx(*g, *w)))
    );
    // echo(times, time, feedback) is stut with swapped parameter order.
    let echoed = s("bd")
        .echo(2, t(1, 2), 0.5)
        .query_arc(Time::zero(), Time::one());
    let direct = s("bd")
        .stut(2, 0.5, t(1, 2))
        .query_arc(Time::zero(), Time::one());
    let norm = |hs: &[Hap<silverwave_core::ControlMap>]| {
        hs.iter()
            .map(|h| {
                (
                    h.part.begin,
                    h.value.get("gain").and_then(Value::as_f64).unwrap_or(1.0),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(norm(&echoed), norm(&direct));
}

#[test]
fn combinators_jux_by_clamps_amount_and_pans() {
    let clamp_hi = s("bd").jux_by(2.0, |p| p.clone()).first_cycle();
    assert_eq!(clamp_hi.len(), 2);
    let pans: Vec<f64> = clamp_hi
        .iter()
        .map(|h| {
            h.value
                .get("pan")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN)
        })
        .collect();
    assert!(approx(pans[0], 0.0) && approx(pans[1], 1.0), "{pans:?}");
    let clamp_lo = s("bd").jux_by(-1.0, |p| p.clone()).first_cycle();
    assert_eq!(clamp_lo.len(), 2);
    assert!(clamp_lo.iter().all(|h| {
        h.value
            .get("pan")
            .and_then(Value::as_f64)
            .is_some_and(|p| approx(p, 0.5))
    }));
}

#[test]
fn combinators_control_ops_disjoint_keys_and_collision_preference() {
    // Key present only in `other` is inserted verbatim (869 arm); the
    // left-only `s` key survives untouched.
    let merged = s("bd").add_ctrl(&gain(0.5)).first_cycle();
    assert_eq!(merged.len(), 1);
    assert_eq!(
        merged[0].value.get("s"),
        Some(&Value::String("bd".to_string()))
    );
    assert_eq!(merged[0].value.get("gain"), Some(&Value::Float(0.5)));

    // Collision preference: union_right takes other's value, union_left
    // keeps self's value.
    assert_eq!(
        s("bd").union_right(&s("sd")).first_cycle()[0]
            .value
            .get("s"),
        Some(&Value::String("sd".to_string()))
    );
    assert_eq!(
        s("bd").union_left(&s("sd")).first_cycle()[0].value.get("s"),
        Some(&Value::String("bd".to_string()))
    );

    // Arithmetic on a colliding key routes through merge_maps_arith.
    let subbed = ctrl_param("x", Value::Float(2.0))
        .sub_ctrl(&ctrl_param("x", Value::Float(0.5)))
        .first_cycle();
    assert_eq!(subbed[0].value.get("x"), Some(&Value::Float(1.5)));
}

#[test]
fn combinators_cat_sequence_from_list_and_overlay_ops() {
    assert_eq!(
        cat(vec![pure(1i64), pure(2)])
            .query_arc(Time::one(), ti(2))
            .iter()
            .map(|h| h.value)
            .collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(vals(&sequence(vec![pure(1i64), pure(2)])), vec![1, 2]);
    assert_eq!(vals(&from_list(vec![10i64, 20, 30])), vec![10, 20, 30]);
    assert!(from_list::<i64>(Vec::new()).first_cycle().is_empty());

    // linger(fraction > 1) clamps the zoom window to the full cycle.
    assert_eq!(vals(&run(2).linger(ti(2))), vec![0]);

    // off/superimpose/layer stack copies of the pattern.
    let off_haps = pure(5i64).off(t(1, 2), |p| p.fast(ti(2))).first_cycle();
    assert_eq!(off_haps.len(), 4);
    assert!(off_haps.iter().all(|h| h.value == 5));
    assert_eq!(pure(5i64).superimpose(|p| p.clone()).first_cycle().len(), 2);
    assert!(
        pure(5i64)
            .layer(Vec::<I64Transform>::new())
            .first_cycle()
            .is_empty()
    );
    let one_fn: Vec<I64Transform> = vec![|p| p.clone()];
    assert_eq!(pure(5i64).layer(one_fn).first_cycle().len(), 1);
}

// ---------------------------------------------------------------------------
// span.rs / pattern.rs — swap, inversion, dedup, and invalid-span arms
// ---------------------------------------------------------------------------

#[test]
fn span_new_clamped_inverted_and_equal_arms() {
    assert_eq!(sp(ti(1), Time::zero()), sp(Time::zero(), Time::one()));
    let eq = TimeSpan::new_clamped(t(1, 2), t(1, 2));
    assert_eq!(eq.begin, t(1, 2));
    assert_eq!(eq.end, t(1, 2) + t(1, 1_000_000));
    assert_eq!(TimeSpan::new(ti(1), ti(1)), None);
    assert_eq!(TimeSpan::new(ti(1), Time::zero()), None);
}

#[test]
fn span_split_cycles_empty_and_time_inversion_swaps() {
    let inverted = TimeSpan {
        begin: Time::one(),
        end: Time::zero(),
    };
    assert!(inverted.split_cycles().is_empty());
    let degenerate = TimeSpan {
        begin: t(1, 2),
        end: t(1, 2),
    };
    assert!(degenerate.split_cycles().is_empty());

    // Decreasing time maps swap begin/end (109-113).
    let flipped = sp(t(1, 4), t(3, 4)).with_time(|x| -x);
    assert_eq!(flipped.begin, t(-3, 4));
    assert_eq!(flipped.end, t(-1, 4));
    // Negative scale factors swap as well (130-134).
    let scaled = sp(t(1, 4), t(3, 4)).scale(t(-1, 1));
    assert_eq!(scaled.begin, t(-3, 4));
    assert_eq!(scaled.end, t(-1, 4));
    assert_eq!(sp(t(1, 4), t(3, 4)).scale(ti(2)), sp(t(1, 2), t(3, 2)));
}

#[test]
fn span_context_combine_dedups_and_has_onset_arms() {
    let loc = SourceLocation { start: 0, end: 2 };
    let a = Context {
        locations: vec![loc],
        tags: BTreeSet::from(["x".to_string()]),
    };
    let b = Context {
        locations: vec![loc, SourceLocation { start: 3, end: 4 }],
        tags: BTreeSet::from(["x".to_string(), "y".to_string()]),
    };
    let combined = a.combine(&b);
    assert_eq!(combined.locations.len(), 2);
    assert_eq!(combined.tags.len(), 2);

    // has_onset: whole begin outside the part -> false (226 miss arm);
    // continuous hap -> false (227); aligned discrete hap -> true.
    let late_part = dhap(sp(Time::zero(), Time::one()), sp(t(1, 2), Time::one()), 1);
    assert!(!late_part.has_onset());
    let cont = Hap::continuous(sp(Time::zero(), Time::one()), 1i64, Context::empty());
    assert!(!cont.has_onset());
    let aligned = dhap(
        sp(Time::zero(), Time::one()),
        sp(Time::zero(), Time::one()),
        1,
    );
    assert!(aligned.has_onset());
}

#[test]
fn pattern_query_arc_invalid_span_and_with_query_span_guard() {
    // query_arc with an empty/inverted span short-circuits (64-65).
    assert!(pure(1i64).query_arc(Time::one(), Time::one()).is_empty());
    assert!(pure(1i64).query_arc(ti(2), Time::zero()).is_empty());

    // with_query_span rejects a degenerate replacement span (119-121).
    let bad = pure(1i64).with_query_span(|_| TimeSpan {
        begin: Time::one(),
        end: Time::one(),
    });
    assert!(bad.first_cycle().is_empty());
    // A valid shifted span still queries the shifted cycle.
    let shifted = pure(1i64).with_query_span(|s| s.shift(Time::one()));
    assert_eq!(vals(&shifted), vec![1]);
}

#[test]
fn pattern_split_queries_global_span_fallbacks() {
    // Echoes the global span begin numerator so the test can observe which
    // global sub-span split_queries assigned to each local cycle.
    let echo_globals: Pattern<i64> = Pattern::new(|state: &State| {
        vec![Hap::discrete(
            state.span,
            state.span,
            state.query_context.global_span.begin.numer(),
            Context::empty(),
        )]
    });
    let split = echo_globals.split_queries();

    // Local span covers 3 cycles, global span only 1 (at cycle 5): cycles
    // past the first fall back to the last global sub-span (92 or_else arm).
    let mut state = State::new(sp(Time::zero(), ti(3)));
    state.query_context.global_span = sp(ti(5), ti(6));
    state.query_context.local_span = state.span;
    let got: Vec<i64> = split.query(&state).iter().map(|h| h.value).collect();
    assert_eq!(got, vec![5, 5, 5]);

    // Degenerate global span: no global sub-spans, global span untouched
    // (its begin numerator 0 is echoed for every local cycle).
    let mut state2 = State::new(sp(Time::zero(), ti(2)));
    state2.query_context.global_span = TimeSpan {
        begin: Time::zero(),
        end: Time::zero(),
    };
    let got2: Vec<i64> = split.query(&state2).iter().map(|h| h.value).collect();
    assert_eq!(got2, vec![0, 0]);
}

// ---------------------------------------------------------------------------
// signals.rs — range-reduction arms, ln/rangex arms, wave arms, smooth
// ---------------------------------------------------------------------------

#[test]
fn signals_sin_cos_all_range_reduction_arms() {
    for x in [4.0f64, 2.0, -2.0, 0.5, 100.0, -100.0, 7.0] {
        assert!(approx(sin_f64(x), x.sin()), "sin({x})");
        assert!(approx(cos_f64(x), x.cos()), "cos({x})");
    }
}

#[test]
fn signals_ln_rangex_and_range_arms() {
    for x in [0.25f64, 0.5, 2.0, 10.0, 1e6, 1e-6] {
        let got = ln_f64(x);
        let want = x.ln();
        assert!((got - want).abs() < 1e-9, "ln({x}): {got} vs {want}");
    }
    // rangex endpoint and midpoint values (positive range).
    assert!(approx(
        pure(0.0).rangex(100.0, 1000.0).first_cycle()[0].value,
        100.0
    ));
    assert!(approx(
        pure(1.0).rangex(100.0, 1000.0).first_cycle()[0].value,
        1000.0
    ));
    // Negative bounds route through the abs() arms (232-233).
    let neg_mid = pure(0.5).rangex(-100.0, -1000.0).first_cycle()[0].value;
    assert!(approx(neg_mid, 100.0 * 10f64.sqrt()), "{neg_mid}");
    // range with swapped bounds still interpolates linearly.
    assert!(approx(
        pure(0.25).range(10.0, 0.0).first_cycle()[0].value,
        7.5
    ));
}

#[test]
fn signals_wave_shapes_smooth_and_choice_determinism() {
    // tri: rising arm (p < 1/2) and falling arm (p >= 1/2).
    assert!(approx(
        tri().query_arc(Time::zero(), t(1, 8))[0].value,
        0.125
    ));
    assert!(approx(tri().query_arc(t(1, 2), t(5, 8))[0].value, 0.875));
    // square: high and low halves.
    assert_eq!(square().query_arc(Time::zero(), t(1, 4))[0].value, 1.0);
    assert_eq!(square().query_arc(t(3, 4), Time::one())[0].value, 0.0);
    // sine at phase 1/16 of a cycle.
    let s_val = sine().query_arc(Time::zero(), t(1, 8))[0].value;
    assert!((s_val - 0.691341704182207).abs() < 1e-6, "{s_val}");
    // Continuous generators stay in [0, 1] and are deterministic.
    for pat in [rand(), perlin(), berlin(), cosine(), saw(), isaw()] {
        let a = pat.query_arc(Time::zero(), t(1, 8));
        let b = pat.query_arc(Time::zero(), t(1, 8));
        assert_eq!(a.len(), 1);
        assert!((0.0..=1.0).contains(&a[0].value), "value {}", a[0].value);
        assert_eq!(a[0].value, b[0].value);
    }
    // Positive-window smoothing exercises the lift_a2_both composition and
    // stays finite and in range for a bounded signal.
    let smoothed = sine().smooth(t(1, 2)).query_arc(Time::zero(), Time::one());
    assert!(!smoothed.is_empty());
    assert!(
        smoothed
            .iter()
            .all(|h| h.value.is_finite() && (0.0..=1.0).contains(&h.value))
    );
    // choose_cycles picks deterministically per cycle from the item set.
    let chosen = choose_cycles(vec!["a".to_string(), "b".to_string()]);
    let picks = chosen.query_arc(Time::zero(), ti(4));
    assert_eq!(picks.len(), 4);
    assert!(picks.iter().all(|h| h.value == "a" || h.value == "b"));
    assert_eq!(
        picks.iter().map(|h| h.value.clone()).collect::<Vec<_>>(),
        chosen
            .query_arc(Time::zero(), ti(4))
            .iter()
            .map(|h| h.value.clone())
            .collect::<Vec<_>>()
    );
    // wchoose with several items only ever yields listed items, and a
    // single active item is always picked (tail arm, 210).
    let w = wchoose(vec![(1.0, 1i64), (2.0, 2), (1.0, 3)]);
    let w_haps = w.query_arc(Time::zero(), ti(8));
    assert!(w_haps.iter().all(|h| (1..=3).contains(&h.value)));
    assert_eq!(
        wchoose(vec![(0.0, 1i64), (3.0, 7)]).first_cycle()[0].value,
        7
    );
    // irand stays within bounds across cycles.
    assert!(
        irand(4)
            .query_arc(Time::zero(), ti(4))
            .iter()
            .all(|h| (0..4).contains(&h.value))
    );
}

// ---------------------------------------------------------------------------
// stepwise.rs — negative take/drop arms, positive step family, rotation
// ---------------------------------------------------------------------------

#[test]
fn stepwise_bjorklund_rotation_and_pulses_overflow() {
    assert_eq!(
        bjorklund(3, 8, 0),
        vec![true, false, false, true, false, false, true, false]
    );
    // Rotation wraps with rem_euclid, including negative rotations (34-37).
    assert_eq!(
        bjorklund(3, 8, 2),
        vec![false, true, false, false, true, false, true, false]
    );
    assert_eq!(
        bjorklund(3, 8, -1),
        vec![false, true, false, false, true, false, false, true]
    );
    // pulses >= steps fills every step (25-26), also beyond equality.
    assert_eq!(bjorklund(10, 8, 3), vec![true; 8]);
}

#[test]
fn stepwise_take_drop_negative_and_overflow_counts() {
    assert_eq!(vals(&run(4).take_steps(-1)), vec![3]);
    assert_eq!(vals(&run(4).take_steps(2)), vec![0, 1]);
    assert_eq!(vals(&run(4).take_steps(99)), vec![0, 1, 2, 3]);
    assert_eq!(vals(&run(4).drop_steps(-1)), vec![0, 1, 2]);
    assert_eq!(vals(&run(4).drop_steps(2)), vec![2, 3]);
    assert!(run(4).drop_steps(99).first_cycle().is_empty());
    assert!(run(4).drop_steps(-99).first_cycle().is_empty());
}

#[test]
fn stepwise_step_expand_pace_positive_paths() {
    // intrinsic_steps floors at 1 for a pattern with no onsets (92 max arm).
    let silent: Pattern<i64> = silence();
    assert_eq!(silent.intrinsic_steps(), 1);
    assert_eq!(run(4).intrinsic_steps(), 4);
    // Positive step/pace/expand rates (97-112).
    assert_eq!(pure(1i64).step(ti(2)).first_cycle().len(), 2);
    assert_eq!(pure(1i64).pace(ti(2)).first_cycle().len(), 2);
    assert_eq!(vals(&run(2).expand(ti(2))), vec![0]);
    assert!(pure(1i64).expand(Time::zero()).first_cycle().is_empty());
}

#[test]
fn stepwise_rot_negative_shift_and_partial_window() {
    assert_eq!(vals(&run(4).rot(-1)), vec![3, 0, 1, 2]);
    assert_eq!(vals(&run(4).rot(6)), vec![2, 3, 0, 1]);
    // Sub-span in the second half: haps from the first half intersect to
    // None and are skipped (180 miss arm).
    let haps = run(4).rot(1).query_arc(t(1, 2), Time::one());
    assert_eq!(haps.iter().map(|h| h.value).collect::<Vec<_>>(), vec![3, 0]);
    assert_eq!(
        haps.iter().map(|h| h.part.begin).collect::<Vec<_>>(),
        vec![t(1, 2), t(3, 4)]
    );
}

#[test]
fn stepwise_stepcat_polymeter_override_and_polyrhythm() {
    // stepcat weights by intrinsic steps: run(2) takes [0,1/3), run(4) the rest.
    let cat = stepcat(vec![run(2), run(4)]);
    let haps = cat.first_cycle();
    assert_eq!(haps[0].value, 0);
    assert_eq!(haps[1].value, 1);
    assert_eq!(haps[2].part.begin, t(1, 3));
    assert!(stepcat::<i64>(Vec::new()).first_cycle().is_empty());

    // Explicit step override (211 Some arm) vs intrinsic default (None arm).
    let with_override = polymeter(vec![run(2), run(2)], Some(4));
    assert_eq!(with_override.first_cycle().len(), 8);
    let intrinsic = polymeter(vec![run(2), run(2)], None);
    assert_eq!(intrinsic.first_cycle().len(), 4);

    assert_eq!(
        polyrhythm(vec![pure(1i64), pure(2)])
            .first_cycle()
            .iter()
            .map(|h| h.value)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(polyrhythm::<i64>(Vec::new()).first_cycle().is_empty());
}

// ---------------------------------------------------------------------------
// extensions.rs — groove warping, arrange/seq_p paths, fades, plock/table
// ---------------------------------------------------------------------------

#[test]
fn extensions_groove_positive_warping_filters_zero_weights() {
    // Weights [3,1]: the second of two equal steps lands at 3/4.
    let warped = run(2).groove(&[3, 1]);
    let haps = warped.first_cycle();
    assert_eq!(haps.iter().map(|h| h.value).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(
        haps.iter().map(|h| h.part.begin).collect::<Vec<_>>(),
        vec![Time::zero(), t(3, 4)]
    );
    // Zero weights are filtered before warping (162), giving identical timing.
    let filtered = run(2).groove(&[0, 3, 0, 1]);
    assert_eq!(
        filtered
            .first_cycle()
            .iter()
            .map(|h| h.part.begin)
            .collect::<Vec<_>>(),
        vec![Time::zero(), t(3, 4)]
    );
    // Single weight is the identity map.
    let identity = run(2).groove(&[5]);
    assert_eq!(
        identity
            .first_cycle()
            .iter()
            .map(|h| h.part.begin)
            .collect::<Vec<_>>(),
        vec![Time::zero(), t(1, 2)]
    );
}

#[test]
fn extensions_arrange_and_seq_p_skip_invalid_blocks() {
    // Zero-cycle sections are skipped (210); the rest lay out linearly.
    let arranged = arrange(vec![
        (Time::zero(), pure(1i64)),
        (Time::one(), pure(2)),
        (Time::one(), pure(3)),
    ]);
    assert_eq!(
        arranged
            .query_arc(Time::zero(), Time::one())
            .iter()
            .map(|h| h.value)
            .collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(
        arranged
            .query_arc(Time::one(), ti(2))
            .iter()
            .map(|h| h.value)
            .collect::<Vec<_>>(),
        vec![3]
    );
    assert!(
        arrange(vec![(Time::zero(), pure(1i64))])
            .first_cycle()
            .is_empty()
    );

    // Invalid (empty) and out-of-span blocks contribute nothing (225-226).
    let seq = seq_p(vec![
        (Time::one(), Time::one(), pure(1i64)),
        (Time::zero(), Time::one(), pure(2)),
        (ti(5), ti(6), pure(3)),
    ]);
    assert_eq!(vals(&seq), vec![2]);

    // asap starts at the fractional `now` (237-239); the single cycle is
    // reported as one hap per queried sub-cycle.
    let soon = asap(&pure(7i64), t(1, 2));
    assert!(soon.query_arc(Time::zero(), t(1, 2)).is_empty());
    assert_eq!(
        soon.query_arc(t(1, 2), t(3, 2))
            .iter()
            .map(|h| h.value)
            .collect::<Vec<_>>(),
        vec![7, 7]
    );
}

#[test]
fn extensions_fades_envelopes_and_gain_fallback() {
    // fade_out: t <= start keeps unity gain (306-307); mid-fade follows the
    // cosine envelope; missing gain defaults to 1.0 (312).
    let faded = silverwave_core::fastcat(vec![s("bd"), s("sd")]).fade_out(Time::zero(), ti(2));
    let haps = faded.query_arc(Time::zero(), Time::one());
    assert_eq!(haps.len(), 2);
    let g0 = haps[0]
        .value
        .get("gain")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    let g1 = haps[1]
        .value
        .get("gain")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    assert!(approx(g0, 1.0), "{g0}");
    assert!(
        (g1 - (std::f64::consts::FRAC_PI_2 / 4.0).cos()).abs() < 1e-9,
        "{g1}"
    );

    // fade_in: envelope starts at 0 and rises; an existing gain is scaled.
    let fined = gain(0.8).fade_in(Time::zero(), ti(2));
    let haps = fined.query_arc(Time::zero(), Time::one());
    assert_eq!(haps.len(), 1);
    let g = haps[0]
        .value
        .get("gain")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    assert!(g.abs() < 1e-9, "fade-in at u=0 must be silent, got {g}");

    // fade_out past the end cycle drops events (303-305).
    assert!(
        s("bd")
            .fade_out(Time::one(), Time::one())
            .query_arc(ti(3), ti(4))
            .is_empty()
    );
}

#[test]
fn extensions_qtrigger_degenerate_query_span() {
    // A degenerate query span (begin == end > activation) reaches the
    // TimeSpan::new rejection at 260-261 and yields nothing.
    let pat = qtrigger(&pure(1i64), Time::zero());
    let state = State::new(TimeSpan {
        begin: Time::one(),
        end: Time::one(),
    });
    assert!(pat.query(&state).is_empty());
    assert_eq!(vals(&pat), vec![1]);
}

#[test]
fn extensions_plock_positive_step_and_table_merge() {
    // Lock on step 1 of 2: only the second event gains the patch value.
    let locked = silverwave_core::fastcat(vec![s("bd"), s("sd")]).plock(1, 2, &gain(0.5));
    let haps = locked.first_cycle();
    assert_eq!(haps.len(), 2);
    assert_eq!(haps[0].value.get("gain"), None);
    assert_eq!(haps[1].value.get("gain"), Some(&Value::Float(0.5)));

    // table() merges the sub-pattern's controls into each base event; at
    // tick rate 2 the sub-pattern steps twice inside the single base hap.
    let tabled = s("bd").table(Time::from_integer(2), &gain(0.25));
    let haps = tabled.first_cycle();
    assert_eq!(haps.len(), 2);
    assert!(haps.iter().all(
        |h| h.value.get("s") == Some(&Value::String("bd".to_string()))
            && h.value.get("gain") == Some(&Value::Float(0.25))
    ));
    assert_eq!(
        haps.iter().map(|h| h.part.begin).collect::<Vec<_>>(),
        vec![Time::zero(), t(1, 2)]
    );
}

// ---------------------------------------------------------------------------
// tonal.rs — arp_with List arm; stateful.rs — origin folds, accum, ties
// ---------------------------------------------------------------------------

#[test]
fn tonal_arp_with_list_arm_arpeggiates_in_mode_order() {
    type ModeFn = fn(&[Value]) -> Vec<Value>;
    let chord = Value::List(vec![
        Value::Note(silverwave_core::NoteValue::Midi(60.0)),
        Value::Note(silverwave_core::NoteValue::Midi(64.0)),
        Value::Note(silverwave_core::NoteValue::Midi(67.0)),
    ]);
    let chords: Pattern<Value> = pure(chord);
    let modes: Pattern<ModeFn> = pure(|notes: &[Value]| notes.iter().rev().cloned().collect());
    let arped = arp_with(&chords, &modes).first_cycle();
    assert_eq!(
        arped.iter().map(|h| h.value.clone()).collect::<Vec<_>>(),
        vec![
            Value::Note(silverwave_core::NoteValue::Midi(67.0)),
            Value::Note(silverwave_core::NoteValue::Midi(64.0)),
            Value::Note(silverwave_core::NoteValue::Midi(60.0)),
        ]
    );
    // Empty chord list arpeggiates to silence.
    let empty_chords: Pattern<Value> = pure(Value::List(Vec::new()));
    assert!(arp_with(&empty_chords, &modes).first_cycle().is_empty());
}

#[test]
fn stateful_checkpointer_origin_folds_and_documented_reset() {
    // Cycles at or before the origin return the initial state (50-51).
    let cp = LruCycleStateCheckpointer::new(10i64, 5);
    let step = |_c: i64, &s: &i64| s + 1;
    assert_eq!(cp.state_at_cycle(5, &step), 10);
    assert_eq!(cp.state_at_cycle(3, &step), 10);
    assert_eq!(cp.state_at_cycle(7, &step), 12);

    // Negative origins fold upward from the origin cycle.
    let neg = LruCycleStateCheckpointer::new(0i64, -2);
    let step2 = |c: i64, &s: &i64| s + c + 3;
    assert_eq!(neg.state_at_cycle(1, &step2), 6);

    // Documented semantics: this checkpointer recomputes checkpoints
    // purely from (initial_state, origin_cycle) on every call and keeps no
    // persistent cache, so reset_state has nothing to invalidate and the
    // fold is unchanged by a reset request. Pinned here so any future
    // change to that contract is a deliberate, test-visible decision.
    cp.reset_state(99, 0);
    assert_eq!(cp.state_at_cycle(7, &step), 12);
    assert_eq!(cp.state_at_cycle(5, &step), 10);
}

#[test]
fn stateful_accum_skips_non_onset_haps() {
    // The second hap's whole begins before its part, so it has no onset and
    // must not advance the accumulator (158 skip arm in both closures).
    let base: Pattern<i64> = Pattern::new(|_| {
        vec![
            dhap(
                sp(Time::zero(), Time::one()),
                sp(Time::zero(), Time::one()),
                1,
            ),
            dhap(sp(Time::zero(), Time::one()), sp(t(1, 2), Time::one()), 10),
        ]
    });
    let acc = base.accum(0i64, |s: &i64, v: &i64| (s + v, s + v));
    assert_eq!(vals(&acc), vec![1]);
    // Normal folding across cycles still works for onset haps only.
    let acc2 = pure(2i64).accum(0i64, |s: &i64, v: &i64| (s + v, s + v));
    assert_eq!(
        acc2.query_arc(ti(2), ti(3))
            .iter()
            .map(|h| h.value)
            .collect::<Vec<_>>(),
        vec![6]
    );
}

#[test]
fn stateful_tie_gap_and_lsystem_edges() {
    // A `None` tie whose part does not start where the previous event ended
    // is dropped without extending it (284-285 guard miss).
    let opt_pat: Pattern<Option<i64>> = Pattern::new(|_| {
        vec![
            Hap::discrete(
                sp(Time::zero(), Time::one()),
                sp(Time::zero(), t(1, 2)),
                Some(1),
                Context::empty(),
            ),
            Hap::discrete(
                sp(Time::zero(), Time::one()),
                sp(t(1, 2), t(3, 4)),
                None,
                Context::empty(),
            ),
            Hap::discrete(
                sp(Time::zero(), Time::one()),
                sp(t(7, 8), Time::one()),
                None,
                Context::empty(),
            ),
            Hap::discrete(
                sp(Time::zero(), Time::one()),
                sp(t(3, 4), t(7, 8)),
                Some(2),
                Context::empty(),
            ),
        ]
    });
    let tied = tie_contiguous(&opt_pat).first_cycle();
    assert_eq!(tied.len(), 2);
    assert_eq!(tied[0].value, 1);
    assert_eq!(tied[0].part.end, t(3, 4));
    assert_eq!(tied[1].value, 2);

    // Zero generations returns the axiom untouched; unknown symbols pass
    // through every generation.
    assert_eq!(lsystem_expand("a", &[('a', "ab")], 0), "a");
    assert_eq!(markov_pattern(0, 1, vec![vec![1.0]]).first_cycle().len(), 1);
    assert_eq!(markov_pattern(0, 0, vec![vec![1.0]]).first_cycle().len(), 1);
}

// ---------------------------------------------------------------------------
// Round-2 batch 2 — remaining arms in algebra/pattern/stepwise/extensions/
// tonal/span/combinators not exercised by any earlier suite
// ---------------------------------------------------------------------------

#[test]
fn algebra_outer_join_bind_and_sweep_equal_begin_sort() {
    // outer_join: structure (whole and part) comes from the outer hap.
    let outer: Pattern<Pattern<i64>> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(Time::zero(), Time::one()),
            sp(Time::zero(), t(1, 2)),
            pure(7i64),
            Context::empty(),
        )]
    });
    let joined = <Pattern<i64> as PatternMonad<i64>>::outer_join(&outer).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].value, 7);
    assert_eq!(joined[0].whole, Some(sp(Time::zero(), Time::one())));
    assert_eq!(joined[0].part, sp(Time::zero(), t(1, 2)));

    // bind = fmap + unwrap.
    assert_eq!(vals(&pure(1i64).bind(|v| pure(v + 1))), vec![2]);
    assert_eq!(vals(&run(2).bind(|v| pure(v * 10))), vec![0, 10]);

    // Equal part begins sort by part end (the `.then` arms at 32/38):
    // the shorter left hap sweeps first.
    let left = vec![
        dhap(sp(Time::zero(), ti(2)), sp(Time::zero(), ti(2)), 1),
        dhap(
            sp(Time::zero(), Time::one()),
            sp(Time::zero(), Time::one()),
            2,
        ),
    ];
    let right = vec![dhap(
        sp(Time::zero(), Time::one()),
        sp(Time::zero(), Time::one()),
        10,
    )];
    let out = sweep_line_join(left, right, |a: &i64, b: &i64| a + b, |wa, _| (true, wa));
    assert_eq!(
        out.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![12, 11]
    );
}

#[test]
fn pattern_with_loc_dedup_tag_and_remaining_into_pattern_impls() {
    let loc_a = SourceLocation { start: 0, end: 2 };
    let loc_b = SourceLocation { start: 3, end: 4 };
    let located: Pattern<i64> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), Time::one()),
            sp(Time::zero(), Time::one()),
            1,
            Context {
                locations: vec![loc_a],
                tags: BTreeSet::new(),
            },
        )]
    });
    // with_loc does not duplicate an existing location (180-182 miss arm).
    let dup = located.clone().with_loc(loc_a).first_cycle();
    assert_eq!(dup[0].context.locations.len(), 1);
    let added = located.with_loc(loc_b).first_cycle();
    assert_eq!(added[0].context.locations.len(), 2);

    // tag() inserts into the tag set (deduplicated by BTreeSet).
    let tagged = pure(1i64).tag("lead").tag("lead").first_cycle();
    assert_eq!(tagged[0].context.tags.len(), 1);
    assert!(tagged[0].context.tags.contains("lead"));

    // Remaining IntoPattern impls: f64, Time from Time, Time from i64,
    // and Value scalars.
    let pf: Pattern<f64> = 0.5f64.into_pattern();
    assert_eq!(pf.first_cycle()[0].value, 0.5);
    let pt: Pattern<Time> = t(1, 2).into_pattern();
    assert_eq!(pt.first_cycle()[0].value, t(1, 2));
    let pti: Pattern<Time> = 3i64.into_pattern();
    assert_eq!(pti.first_cycle()[0].value, ti(3));
    let pv: Pattern<Value> = Value::Int(4).into_pattern();
    assert_eq!(pv.first_cycle()[0].value, Value::Int(4));
}

#[test]
fn pattern_global_controller_and_local_time_read_different_spans() {
    let gc: Pattern<Time> = global_controller(|mid: Time| mid);
    // Direct query: value comes from the global span midpoint (218-220).
    let mut state = State::new(sp(Time::zero(), Time::one()));
    state.query_context.global_span = sp(ti(4), ti(6));
    let haps = gc.query(&state);
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, ti(5));
    assert_eq!(haps[0].whole, None);

    // Under slow(2), cycle 1 reads the preserved global midpoint 3/2 by
    // default; local_time() (198-206) instead reads the warped local
    // span [1/2, 1), whose midpoint is 3/4.
    assert_eq!(
        gc.slow(ti(2)).query_arc(Time::one(), ti(2))[0].value,
        t(3, 2)
    );
    assert_eq!(
        gc.local_time().slow(ti(2)).query_arc(Time::one(), ti(2))[0].value,
        t(3, 4)
    );
}

#[test]
fn stepwise_slice_family_positive_values() {
    // striate(2): two slices with begin/end quarters inserted (248-253).
    let st = s("bd").striate(2).first_cycle();
    assert_eq!(st.len(), 2);
    assert_eq!(st[0].value.get("begin"), Some(&Value::Float(0.0)));
    assert_eq!(st[0].value.get("end"), Some(&Value::Float(0.5)));
    assert_eq!(st[1].value.get("begin"), Some(&Value::Float(0.5)));
    assert_eq!(st[1].value.get("end"), Some(&Value::Float(1.0)));

    // chop(2): granular sub-events with begin/end per chop (276-282).
    let ch = s("bd").chop(2).first_cycle();
    assert_eq!(ch.len(), 2);
    assert_eq!(ch[1].value.get("begin"), Some(&Value::Float(0.5)));
    assert_eq!(ch[1].value.get("end"), Some(&Value::Float(1.0)));

    // slice(4, idx): rem_euclid wraps negative indices (295-310).
    let idx2 = pure(2i64);
    let sliced = s("bd").slice(4, &idx2).first_cycle();
    assert_eq!(sliced[0].value.get("begin"), Some(&Value::Float(0.5)));
    let idx_neg = pure(-1i64);
    let sliced_neg = s("bd").slice(4, &idx_neg).first_cycle();
    assert_eq!(sliced_neg[0].value.get("begin"), Some(&Value::Float(0.75)));

    // splice scales speed by 1 / (n * duration) (324-326).
    let spliced = s("bd").splice(4, &pure(0i64)).first_cycle();
    let speed = spliced[0]
        .value
        .get("speed")
        .and_then(Value::as_f64)
        .unwrap();
    assert!(approx(speed, 0.25), "{speed}");

    // randslice picks exactly one of the four slice offsets (337-338).
    let rand_sliced = s("bd").randslice(4).first_cycle();
    assert_eq!(rand_sliced.len(), 1);
    let begin = rand_sliced[0]
        .value
        .get("begin")
        .and_then(Value::as_f64)
        .unwrap();
    assert!(
        [0.0, 0.25, 0.5, 0.75].iter().any(|w| approx(begin, *w)),
        "{begin}"
    );
    assert_eq!(
        rand_sliced[0].value.get("s"),
        Some(&Value::String("bd".to_string()))
    );
}

#[test]
fn stepwise_euclid_inv_full_positive_and_continuous_intrinsic_steps() {
    // euclid_inv plays only on rests of euclid(1,4) (68 miss arm inverted).
    let inv = pure(9i64).euclid_inv(1, 4);
    let haps = inv.first_cycle();
    assert_eq!(
        haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![9, 9, 9]
    );
    assert_eq!(
        haps.iter().map(|h| h.part.begin).collect::<Vec<_>>(),
        vec![t(1, 4), t(1, 2), t(3, 4)]
    );
    // euclid_full alternates self on hits and other on rests (81 arm).
    let full = pure(9i64).euclid_full(1, 4, &pure(5i64));
    assert_eq!(vals(&full), vec![9, 5, 5, 5]);
    // A continuous signal has no onsets, so intrinsic_steps floors at 1.
    assert_eq!(sine().intrinsic_steps(), 1);
}

#[test]
fn extensions_clutch_mid_transition_and_ratio_activation_offset() {
    // Mid-clutch (u = 1/2): degrade_by(u) and undegrade_by(u) are exact
    // complements at the shared onset hash, so exactly one stream sounds.
    let clutched = transitions::clutch_in(&s("bd"), &s("sd"), Time::zero(), ti(2));
    let mid = clutched.query_arc(Time::one(), ti(2));
    assert_eq!(mid.len(), 1);
    let s_val = mid[0].value.get("s");
    assert!(
        matches!(s_val, Some(Value::String(name)) if name == "bd" || name == "sd"),
        "{s_val:?}"
    );
    // Ratio trigs are relative to the activation cycle (53 rem_euclid):
    // @1:4 anchored at cycle 2 fires on cycles 2, 6, 10, ...
    let mut ledger = TrigConditionLedger {
        activation_cycle: 2,
        fill_latch: false,
        last_same_stream_cond: false,
        last_neighbor_stream_cond: false,
    };
    let cond = TrigCondition::Ratio { a: 1, b: 4 };
    assert!(cond.evaluate(2, &mut ledger));
    assert!(!cond.evaluate(3, &mut ledger));
    assert!(!cond.evaluate(5, &mut ledger));
    assert!(cond.evaluate(6, &mut ledger));
    assert!(cond.evaluate(-2, &mut ledger));
}

#[test]
fn extensions_seq_p_overlapping_blocks_both_emit() {
    let both = seq_p(vec![
        (Time::zero(), Time::one(), pure(1i64)),
        (Time::zero(), Time::one(), pure(2)),
    ]);
    assert_eq!(vals(&both), vec![1, 2]);
}

#[test]
fn tonal_scala_kbm_fallbacks_and_negative_degree_paths() {
    // Blank pitch lines are skipped (400-402); short kbm keeps defaults
    // (445 miss arm).
    let scl = "! comment\ndesc\n2\n\n100.0\n200.0\n";
    let tuning = ScalaTuning::from_scl_kbm(scl, Some("short\nkbm")).expect("parses");
    assert_eq!(tuning.pitches_cents, vec![100.0, 200.0]);
    assert_eq!(tuning.reference_midi, 69);
    assert_eq!(tuning.reference_freq_hz, 440.0);

    // Unparseable kbm reference values keep the defaults (446/454 arms).
    let kbm = "! hdr\nsize\nx\nx\nnotanint\nnotafloat\n";
    let tuning2 = ScalaTuning::from_scl_kbm(scl, Some(kbm)).expect("parses");
    assert_eq!(tuning2.reference_midi, 69);
    assert_eq!(tuning2.reference_freq_hz, 440.0);

    // Negative and fractional-negative degrees (498-500): with a 2-step
    // period of 200 cents/step, degree -0.5 sits a quarter period below
    // the reference, degree -1 a full step below, degree -2 a period down.
    let neg_half = tuning.degree_to_freq_hz(-0.5);
    let neg_one = tuning.degree_to_freq_hz(-1.0);
    assert!(neg_half > neg_one && neg_one > 0.0, "{neg_half} {neg_one}");
    let octave_down = tuning.degree_to_freq_hz(-2.0);
    assert!(
        (octave_down - 440.0 * exp2_f64(-200.0 / 1200.0)).abs() < 1e-6,
        "{octave_down}"
    );

    // Empty pitch table returns the reference frequency unchanged (491-492).
    let empty = ScalaTuning {
        description: "empty".to_string(),
        pitches_cents: Vec::new(),
        reference_midi: 69,
        reference_freq_hz: 220.0,
    };
    assert_eq!(empty.degree_to_freq_hz(3.0), 220.0);

    // edo(0, ..) floors the division count at 1 (476 max arm).
    let edo1 = ScalaTuning::edo(0, 2.0);
    assert_eq!(edo1.pitches_cents.len(), 1);
    assert!(approx(edo1.pitches_cents[0], 1200.0));
}

#[test]
fn span_sect_contains_boundaries_and_negative_cycle() {
    // sect alias agrees with intersection on hits and misses (80-82).
    assert_eq!(
        sp(Time::zero(), t(3, 4)).sect(sp(t(1, 2), Time::one())),
        Some(sp(t(1, 2), t(3, 4)))
    );
    assert_eq!(
        sp(Time::zero(), t(1, 4)).sect(sp(t(1, 2), Time::one())),
        None
    );
    // contains_time: begin inclusive, end exclusive (140).
    let span = sp(t(1, 4), t(3, 4));
    assert!(span.contains_time(t(1, 4)));
    assert!(!span.contains_time(t(3, 4)));
    assert!(!span.contains_time(Time::zero()));
    assert!(!span.contains_time(Time::one()));
    // cycle_of for a negative time is the cycle ending at 0 (89-91 loop).
    assert_eq!(TimeSpan::cycle_of(t(-1, 2)), sp(t(-1, 1), Time::zero()));
    // with_span on a continuous hap keeps whole == None (252 map miss).
    let cont = Hap::continuous(sp(Time::zero(), Time::one()), 3i64, Context::empty())
        .with_span(|s| s.shift(Time::one()));
    assert_eq!(cont.whole, None);
    assert_eq!(cont.part, sp(Time::one(), ti(2)));
}

#[test]
fn combinators_continuous_wholes_rev_compress_and_inside_outside() {
    // rev of a continuous hap: whole stays None through the mirror (203).
    let cont: Pattern<i64> = Pattern::new(|st| vec![Hap::continuous(st.span, 5, Context::empty())]);
    let revved = cont.rev().first_cycle();
    assert_eq!(revved.len(), 1);
    assert_eq!(revved[0].value, 5);
    assert_eq!(revved[0].whole, None);

    // compress of a continuous hap keeps whole == None (332 with_span map).
    let compressed = cont.compress(Time::zero(), t(1, 2)).first_cycle();
    assert_eq!(compressed.len(), 1);
    assert_eq!(compressed[0].whole, None);
    assert_eq!(compressed[0].part, sp(Time::zero(), t(1, 2)));

    // inside(2, rev) / outside(2, rev) positive paths (387/398 bodies):
    // the first cycle contains each of the four run values exactly once
    // (inside stretches one fast cycle over two; outside compresses two
    // slow cycles back into one).
    let mut inside_vals = run(4).inside(ti(2), |p| p.rev()).first_cycle();
    inside_vals.sort_by_key(|h| h.value);
    assert_eq!(
        inside_vals.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    let mut outside_vals = run(4).outside(ti(2), |p| p.rev()).first_cycle();
    outside_vals.sort_by_key(|h| h.value);
    assert_eq!(
        outside_vals.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );

    // when() with a never-true condition leaves every cycle untransformed
    // (546-547 base arm); iter_back(2) second cycle uses the late variant.
    let never_when = run(2).when(|_| false, |p| p.fast(ti(9)));
    assert_eq!(vals(&never_when), vec![0, 1]);
    let iter_back_vals: Vec<i64> = run(2)
        .iter_back(2)
        .query_arc(Time::one(), ti(2))
        .iter()
        .map(|h| h.value)
        .collect();
    assert_eq!(iter_back_vals.len(), 2);
    assert!(iter_back_vals.iter().all(|v| *v == 0 || *v == 1));
}

// ---------------------------------------------------------------------------
// Round-2 batch 3 — per-type instantiation arms identified from the
// instantiation expansion views (squeeze_join::<Value>, trig_zero_join::
// <ControlMap>, fast/slow/segment/compress/ribbon/ply guard returns for
// String/ControlMap/other element types, groove::<ControlMap>, and the
// per-type query_arc / with_query_span invalid-span returns)
// ---------------------------------------------------------------------------

#[test]
fn algebra_squeeze_join_value_typed_degenerate_outers() {
    // Zero-duration outer whole: skipped at 351 in the Value instantiation.
    let zero_outer: Pattern<Pattern<Value>> = Pattern::new(|_| {
        vec![Hap {
            whole: Some(TimeSpan {
                begin: Time::zero(),
                end: Time::zero(),
            }),
            part: sp(Time::zero(), Time::one()),
            value: pure(Value::Int(1)),
            context: Context::empty(),
        }]
    });
    assert!(is_empty(
        &<Pattern<Value> as PatternMonad<Value>>::squeeze_join(&zero_outer)
    ));

    // Part outside/against the whole: relative span is inverted, so
    // TimeSpan::new at 356-357 rejects it and the hap is skipped.
    let inverted_outer: Pattern<Pattern<Value>> = Pattern::new(|_| {
        vec![Hap {
            whole: Some(sp(Time::zero(), Time::one())),
            part: TimeSpan {
                begin: Time::one(),
                end: t(1, 2),
            },
            value: pure(Value::Int(2)),
            context: Context::empty(),
        }]
    });
    assert!(is_empty(
        &<Pattern<Value> as PatternMonad<Value>>::squeeze_join(&inverted_outer)
    ));

    // Positive control in the same Value instantiation.
    let good: Pattern<Pattern<Value>> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(Time::zero(), Time::one()),
            sp(Time::zero(), Time::one()),
            pure(Value::Int(3)),
            Context::empty(),
        )]
    });
    let joined = <Pattern<Value> as PatternMonad<Value>>::squeeze_join(&good).first_cycle();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].value, Value::Int(3));
}

#[test]
fn algebra_trig_zero_join_controlmap_continuous_outer_fallback() {
    // table() routes through trig_zero_join::<ControlMap>; a continuous
    // base hap (whole == None) takes the `_ => inner.whole` fallback at
    // algebra.rs:440 and still receives the merged sub-controls.
    let cont_base: Pattern<silverwave_core::ControlMap> = Pattern::new(|st| {
        vec![Hap::continuous(
            st.span,
            s("bd").first_cycle()[0].value.clone(),
            Context::empty(),
        )]
    });
    let tabled = cont_base.table(Time::from_integer(2), &gain(0.25));
    let haps = tabled.first_cycle();
    assert!(!haps.is_empty());
    assert!(
        haps.iter()
            .all(|h| h.value.get("gain") == Some(&Value::Float(0.25)))
    );
}

#[test]
fn algebra_arp_with_mode_instantiation_sweep_and_resolver_arms() {
    type ModeFn = fn(&[Value]) -> Vec<Value>;
    fn reversed(notes: &[Value]) -> Vec<Value> {
        notes.iter().rev().cloned().collect()
    }
    let chord_list = || {
        Value::List(vec![
            Value::Note(silverwave_core::NoteValue::Midi(60.0)),
            Value::Note(silverwave_core::NoteValue::Midi(64.0)),
            Value::Note(silverwave_core::NoteValue::Midi(67.0)),
        ])
    };
    let note_vals = |hs: &[Hap<Value>]| hs.iter().map(|h| h.value.clone()).collect::<Vec<_>>();
    let expected_reversed = vec![
        Value::Note(silverwave_core::NoteValue::Midi(67.0)),
        Value::Note(silverwave_core::NoteValue::Midi(64.0)),
        Value::Note(silverwave_core::NoteValue::Midi(60.0)),
    ];

    // Silence mode pattern: the sweep returns empty immediately (26).
    let chords: Pattern<Value> = pure(chord_list());
    let silent_modes: Pattern<ModeFn> = silence();
    assert!(arp_with(&chords, &silent_modes).first_cycle().is_empty());

    // Only a late mode hap overlaps the chord part: earlier mode haps are
    // pruned by the r_start advance (48-49) and the surviving pair is
    // consumed (66).
    let chord_late: Pattern<Value> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            sp(t(1, 2), Time::one()),
            chord_list(),
            Context::empty(),
        )]
    });
    let modes_two: Pattern<ModeFn> = Pattern::new(|_| {
        vec![
            Hap::discrete(
                sp(Time::zero(), t(1, 4)),
                sp(Time::zero(), t(1, 4)),
                reversed as ModeFn,
                Context::empty(),
            ),
            Hap::discrete(
                sp(t(3, 4), Time::one()),
                sp(t(3, 4), Time::one()),
                reversed as ModeFn,
                Context::empty(),
            ),
        ]
    });
    assert_eq!(
        note_vals(&arp_with(&chord_late, &modes_two).first_cycle()),
        expected_reversed
    );

    // All mode haps begin after the chord part ends: sweep breaks (54).
    let chord_early: Pattern<Value> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 4)),
            sp(Time::zero(), t(1, 4)),
            chord_list(),
            Context::empty(),
        )]
    });
    let modes_late: Pattern<ModeFn> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(3, 4), Time::one()),
            sp(t(3, 4), Time::one()),
            reversed as ModeFn,
            Context::empty(),
        )]
    });
    assert!(arp_with(&chord_early, &modes_late).first_cycle().is_empty());

    // Disjoint wholes with overlapping parts: the resolver drops the pair
    // (149 arm).
    let chord_disjoint: Pattern<Value> = Pattern::new(move |_| {
        vec![Hap::discrete(
            sp(Time::zero(), t(1, 2)),
            sp(Time::zero(), Time::one()),
            chord_list(),
            Context::empty(),
        )]
    });
    let modes_disjoint: Pattern<ModeFn> = Pattern::new(|_| {
        vec![Hap::discrete(
            sp(t(1, 2), Time::one()),
            sp(Time::zero(), Time::one()),
            reversed as ModeFn,
            Context::empty(),
        )]
    });
    assert!(
        arp_with(&chord_disjoint, &modes_disjoint)
            .first_cycle()
            .is_empty()
    );

    // Continuous mode hap (whole == None): the resolver fallback keeps the
    // pair with whole None (151 arm) and the arp still sounds.
    let modes_continuous: Pattern<ModeFn> = Pattern::new(|_| {
        vec![Hap::continuous(
            sp(Time::zero(), Time::one()),
            reversed as ModeFn,
            Context::empty(),
        )]
    });
    assert_eq!(
        note_vals(&arp_with(&chords, &modes_continuous).first_cycle()),
        expected_reversed
    );
}

#[test]
fn combinators_fast_slow_segment_guard_returns_per_type() {
    // fast(0) silence arm (158) and fast(negative) mirror arm (161) for
    // element types other than i64.
    assert!(
        pure("x".to_string())
            .fast(Time::zero())
            .first_cycle()
            .is_empty()
    );
    assert_eq!(pure("x".to_string()).fast(t(-2, 1)).first_cycle().len(), 2);
    assert!(pure(true).fast(Time::zero()).first_cycle().is_empty());
    assert_eq!(pure(true).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(pure(0.5f64).fast(Time::zero()).first_cycle().is_empty());
    assert_eq!(pure(0.5f64).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(pure(3usize).fast(Time::zero()).first_cycle().is_empty());
    assert_eq!(pure(3usize).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(pure(3isize).fast(Time::zero()).first_cycle().is_empty());
    assert_eq!(pure(3isize).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(
        pure(Value::Int(1))
            .fast(Time::zero())
            .first_cycle()
            .is_empty()
    );
    assert_eq!(pure(Value::Int(1)).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(
        pure(Rational::one())
            .fast(Time::zero())
            .first_cycle()
            .is_empty()
    );
    assert_eq!(pure(Rational::one()).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(pure(Some("x")).fast(Time::zero()).first_cycle().is_empty());
    assert_eq!(pure(Some("x")).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(pure(pure(1i64)).fast(Time::zero()).first_cycle().is_empty());
    assert_eq!(pure(pure(1i64)).fast(t(-1, 1)).first_cycle().len(), 1);
    assert!(s("bd").fast(Time::zero()).first_cycle().is_empty());
    assert_eq!(s("bd").fast(t(-1, 1)).first_cycle().len(), 1);

    // slow(0) silence arm (179) per type.
    assert!(
        pure("x".to_string())
            .slow(Time::zero())
            .first_cycle()
            .is_empty()
    );
    assert!(pure(0.5f64).slow(Time::zero()).first_cycle().is_empty());
    assert!(
        pure(Rational::one())
            .slow(Time::zero())
            .first_cycle()
            .is_empty()
    );
    assert!(s("bd").slow(Time::zero()).first_cycle().is_empty());

    // segment(0) silence arm (275) and the step-window miss (291 continue)
    // for String patterns.
    assert!(
        pure("x".to_string())
            .segment(Time::zero())
            .first_cycle()
            .is_empty()
    );
    let seg_state = State::new(sp(Time::zero(), t(1, 2)));
    let seg_haps = pure("x".to_string()).segment(ti(3)).query(&seg_state);
    assert_eq!(seg_haps.len(), 2);
    assert!(seg_haps.iter().all(|h| h.value == "x"));
}

#[test]
fn combinators_string_compress_ribbon_and_ply_guard_arms() {
    // compress invalid-window guard (310) and window-miss continue (324)
    // for String patterns.
    let p = pure("x".to_string());
    assert!(p.compress(t(-1, 2), Time::one()).first_cycle().is_empty());
    assert!(
        p.compress(Time::zero(), t(1, 2))
            .query_arc(t(3, 4), Time::one())
            .is_empty()
    );
    assert_eq!(
        p.compress(Time::zero(), t(1, 2))
            .query_arc(Time::zero(), t(1, 2))
            .len(),
        1
    );

    // ribbon non-positive cycles guard (477) and negative-origin wrap
    // (486) for String patterns.
    assert!(
        p.ribbon(Time::zero(), Time::zero())
            .first_cycle()
            .is_empty()
    );
    let ribbed = p
        .ribbon(t(1, 2), Time::one())
        .query_arc(t(-1, 2), Time::one());
    assert!(!ribbed.is_empty());
    assert!(ribbed.iter().all(|h| h.value == "x"));

    // ply(0) silence arm (690) for String and ControlMap patterns.
    assert!(p.ply(Time::zero()).first_cycle().is_empty());
    assert!(s("bd").ply(Time::zero()).first_cycle().is_empty());
}

#[test]
fn extensions_groove_on_control_pattern_positive_body() {
    // groove body (167-179) instantiated for ControlMap patterns: the
    // second step warps to 3/4 under weights [3, 1].
    let warped = fastcat(vec![s("bd"), s("sd")]).groove(&[3, 1]);
    let haps = warped.first_cycle();
    assert_eq!(haps.len(), 2);
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(haps[1].part.begin, t(3, 4));
    assert_eq!(
        haps[0].value.get("s"),
        Some(&Value::String("bd".to_string()))
    );
    assert_eq!(
        haps[1].value.get("s"),
        Some(&Value::String("sd".to_string()))
    );
}

#[test]
fn pattern_invalid_span_returns_per_element_type() {
    // query_arc invalid-span return (65) across element types.
    assert!(
        pure("x".to_string())
            .query_arc(Time::one(), Time::one())
            .is_empty()
    );
    assert!(s("bd").query_arc(Time::one(), Time::one()).is_empty());
    assert!(pure(0.5f64).query_arc(Time::one(), Time::one()).is_empty());
    assert!(pure(true).query_arc(Time::one(), Time::one()).is_empty());
    assert!(pure(3usize).query_arc(Time::one(), Time::one()).is_empty());
    assert!(pure(3isize).query_arc(Time::one(), Time::one()).is_empty());
    assert!(
        pure(Value::Int(1))
            .query_arc(Time::one(), Time::one())
            .is_empty()
    );
    assert!(
        pure(Rational::one())
            .query_arc(Time::one(), Time::one())
            .is_empty()
    );
    assert!(pure("x").query_arc(Time::one(), Time::one()).is_empty());

    // with_query_span degenerate-span return (120) across element types.
    let degenerate = |s: TimeSpan| TimeSpan {
        begin: s.begin,
        end: s.begin,
    };
    assert!(
        pure("x".to_string())
            .with_query_span(degenerate)
            .first_cycle()
            .is_empty()
    );
    assert!(s("bd").with_query_span(degenerate).first_cycle().is_empty());
    assert!(
        pure(0.5f64)
            .with_query_span(degenerate)
            .first_cycle()
            .is_empty()
    );
    assert!(
        pure(true)
            .with_query_span(degenerate)
            .first_cycle()
            .is_empty()
    );
    assert!(
        pure(Value::Int(1))
            .with_query_span(degenerate)
            .first_cycle()
            .is_empty()
    );
}

#[test]
fn stepwise_string_instantiation_guard_returns() {
    // euclid_rot empty-rhythm return (51) and step zero return (98) in
    // the String instantiation.
    let p = pure("x".to_string());
    assert!(p.euclid_rot(2, 0, 0).first_cycle().is_empty());
    assert!(p.euclid_inv(2, 0).first_cycle().is_empty());
    assert!(p.euclid_full(2, 0, &p).first_cycle().is_empty());
    assert!(p.step(Time::zero()).first_cycle().is_empty());
    assert_eq!(p.step(ti(2)).first_cycle().len(), 2);
}

#[test]
fn span_has_onset_arms_per_element_type() {
    // Some-arm (226): aligned discrete hap has an onset, late part does not.
    let f_aligned = Hap::discrete(
        sp(Time::zero(), Time::one()),
        sp(Time::zero(), Time::one()),
        0.5f64,
        Context::empty(),
    );
    assert!(f_aligned.has_onset());
    let f_late = Hap::discrete(
        sp(Time::zero(), Time::one()),
        sp(t(1, 2), Time::one()),
        0.5f64,
        Context::empty(),
    );
    assert!(!f_late.has_onset());
    // None-arm (227): continuous haps never have onsets.
    let s_cont = Hap::continuous(
        sp(Time::zero(), Time::one()),
        "x".to_string(),
        Context::empty(),
    );
    assert!(!s_cont.has_onset());
    let s_aligned = Hap::discrete(
        sp(Time::zero(), Time::one()),
        sp(Time::zero(), Time::one()),
        "x".to_string(),
        Context::empty(),
    );
    assert!(s_aligned.has_onset());
    let c_aligned = Hap::discrete(
        sp(Time::zero(), Time::one()),
        sp(Time::zero(), Time::one()),
        s("bd").first_cycle()[0].value.clone(),
        Context::empty(),
    );
    assert!(c_aligned.has_onset());
}
