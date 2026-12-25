//! Coverage close-out for reachable core branches reported by the CI
//! coverage gate: `defragment_haps` whole-dropping merge, `when_key` and
//! `ply_for_each`/`step_bind` non-intersecting part guards, `randrun` on a
//! partial cycle, `stack_by` named arms, `morph_rhythm` outside-arc queries,
//! `arp`/`arp_indices` index misses, `arp_mode_order` single-note invert,
//! and the `no_std` float helper edge cases.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    Context, ControlMap, Hap, Pattern, Time, TimeSpan, Value, arp, arp_indices, arp_mode_order,
    ceil_f64, exp2_f64, fastcat, floor_f64, fract_f64, morph_rhythm, pow_f64, pure, randrun,
    rem_euclid_f64, round_away_f64, sqrt_f64, stack_by, stack_center, stack_repeat, stack_right,
    trunc_f64,
};

fn t(n: i64, d: i64) -> Time {
    Time::new_const(n, d)
}

fn span(begin: Time, end: Time) -> TimeSpan {
    TimeSpan { begin, end }
}

fn q<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<Hap<T>> {
    pat.query_arc(begin, end)
}

fn vals<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    q(pat, begin, end).into_iter().map(|h| h.value).collect()
}

#[test]
fn value_float_helpers_cover_edge_branches() {
    // exp2_f64 saturation guards.
    assert_eq!(exp2_f64(1024.0), f64::INFINITY);
    assert_eq!(exp2_f64(-1076.0), 0.0);

    // floor/ceil/trunc/fract/rem_euclid/round pass non-finite and huge
    // magnitudes through unchanged.
    assert!(floor_f64(f64::NAN).is_nan());
    assert_eq!(floor_f64(f64::INFINITY), f64::INFINITY);
    assert_eq!(floor_f64(1.0e300), 1.0e300);
    assert_eq!(ceil_f64(-1.0e300), -1.0e300);
    assert_eq!(trunc_f64(f64::NEG_INFINITY), f64::NEG_INFINITY);
    assert!(fract_f64(f64::NAN).is_nan());
    assert_eq!(rem_euclid_f64(-1.0, 3.0), 2.0);
    assert_eq!(round_away_f64(-1.5), -2.0);
    assert_eq!(round_away_f64(2.5), 3.0);

    // sqrt_f64: negative/NaN -> NaN, zero/inf pass through, perfect squares exact.
    assert!(sqrt_f64(-1.0).is_nan());
    assert!(sqrt_f64(f64::NAN).is_nan());
    assert_eq!(sqrt_f64(0.0), 0.0);
    assert_eq!(sqrt_f64(f64::INFINITY), f64::INFINITY);
    assert_eq!(sqrt_f64(4.0), 2.0);

    // pow_f64: early returns, zero base, and negative-base sign rules.
    assert_eq!(pow_f64(2.0, 0.0), 1.0);
    assert_eq!(pow_f64(1.0, f64::NAN), 1.0);
    assert_eq!(pow_f64(0.0, 2.0), 0.0);
    assert_eq!(pow_f64(0.0, -1.0), f64::INFINITY);
    assert!(pow_f64(-2.0, 2.5).is_nan());
    assert_eq!(pow_f64(-2.0, 3.0), -8.0);
    assert_eq!(pow_f64(-2.0, -3.0), -0.125);
    assert_eq!(pow_f64(-2.0, 2.0), 4.0);
    assert_eq!(pow_f64(-2.0, -2.0), 0.25);
    assert_eq!(pow_f64(3.0, 3.0), 27.0);
}

#[test]
fn defragment_drops_whole_when_merged_wholes_differ() {
    // Two touching equal-value haps with distinct `whole` spans merge into
    // one hap whose `whole` is cleared (`combinators.rs` merge arm).
    let first = Hap::discrete(
        span(Time::zero(), t(3, 4)),
        span(Time::zero(), t(1, 2)),
        7i64,
        Context::empty(),
    );
    let second = Hap::discrete(
        span(t(1, 4), Time::one()),
        span(t(1, 2), Time::one()),
        7i64,
        Context::empty(),
    );
    let pat = Pattern::new(move |_state| vec![first.clone(), second.clone()]);
    let merged = q(&pat.defragment_haps(), Time::zero(), Time::one());
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].value, 7);
    assert_eq!(merged[0].part.begin, Time::zero());
    assert_eq!(merged[0].part.end, Time::one());
    assert_eq!(merged[0].whole, None);
}

#[test]
fn when_key_skips_transformed_haps_outside_the_base_part() {
    let mut keyed = ControlMap::new();
    keyed.insert("note".to_string(), Value::String("c".to_string()));
    let base = Pattern::new(move |_state| {
        vec![Hap::discrete(
            span(Time::zero(), Time::one()),
            span(Time::zero(), Time::one()),
            keyed.clone(),
            Context::empty(),
        )]
    });
    let outside = Pattern::new(move |_state| {
        let mut m = ControlMap::new();
        m.insert("x".to_string(), Value::Int(1));
        vec![Hap::continuous(
            span(Time::from_integer(2), Time::from_integer(3)),
            m,
            Context::empty(),
        )]
    });
    let gated = base.when_key("note", move |_| outside.clone());
    assert!(q(&gated, Time::zero(), Time::one()).is_empty());
}

#[test]
fn ply_for_each_and_step_bind_drop_non_intersecting_parts() {
    // `whole` drives the repetition grid while `part` sits outside it, so
    // every proposed sub-span misses the hap part.
    let stray = Pattern::new(move |_state| {
        vec![Hap::discrete(
            span(Time::zero(), Time::one()),
            span(Time::from_integer(2), Time::from_integer(3)),
            5i64,
            Context::empty(),
        )]
    });
    assert!(
        q(
            &stray.ply_for_each(Time::from_integer(2), |v, k| v + k as i64),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(q(&stray.step_bind(|_| pure(9i64)), Time::zero(), Time::one()).is_empty());
}

#[test]
fn randrun_on_a_partial_cycle_skips_steps_outside_the_subspan() {
    let partial = randrun(4).query_arc(t(3, 5), Time::one());
    assert!(!partial.is_empty());
    assert!(
        partial
            .iter()
            .all(|h| h.part.begin >= t(3, 5) && h.part.end <= Time::one())
    );
}

#[test]
fn stack_by_covers_named_alignment_arms() {
    let make = || {
        vec![
            fastcat(vec![pure(1i64), pure(2), pure(3), pure(4)]),
            pure(9i64),
        ]
    };
    for (name, expected) in [
        ("right", stack_right(make())),
        ("centre", stack_center(make())),
        ("center", stack_center(make())),
        ("repeat", stack_repeat(make())),
    ] {
        assert_eq!(
            q(&stack_by(name, make()), Time::zero(), Time::one()),
            q(&expected, Time::zero(), Time::one()),
            "{name}"
        );
    }
}

#[test]
fn morph_rhythm_outside_arc_positions_emit_nothing() {
    let rhythm = morph_rhythm(
        &[true, false, false, false],
        &[true, false, false, false],
        0.0,
    );
    assert!(q(&rhythm, t(3, 5), Time::one()).is_empty());
    assert_eq!(vals(&rhythm, Time::zero(), Time::one()), vec![true]);
}

#[test]
fn arp_squeeze_and_indices_skip_non_intersecting_inner_haps() {
    // A chord hap whose `part` is narrower than its `whole` cycle leaves
    // whole-cycle arpeggio subdivisions outside the sounding part.
    let chord = Pattern::new(move |_state| {
        vec![Hap::discrete(
            span(Time::zero(), Time::one()),
            span(t(3, 10), t(3, 5)),
            Value::List(vec![
                Value::Int(1),
                Value::Int(2),
                Value::Int(3),
                Value::Int(4),
            ]),
            Context::empty(),
        )]
    });
    let notes = vals(
        &arp(&chord, &pure("up".to_string())),
        Time::zero(),
        Time::one(),
    );
    assert_eq!(notes, vec![Value::Int(2), Value::Int(3)]);

    // An index hap outside the chord part is dropped by `arp_indices`.
    let chord2 = Pattern::new(move |_state| {
        vec![Hap::continuous(
            span(t(3, 10), t(3, 5)),
            Value::List(vec![Value::Int(10), Value::Int(20)]),
            Context::empty(),
        )]
    });
    let stray_index = Pattern::new(move |_state| {
        vec![Hap::continuous(
            span(t(7, 10), t(4, 5)),
            0i64,
            Context::empty(),
        )]
    });
    assert!(
        q(
            &arp_indices(&chord2, &stray_index),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
}

#[test]
fn arp_mode_order_single_note_invert_uses_identity_order() {
    assert_eq!(arp_mode_order("invert", 1, Time::zero(), 0), vec![0]);
    assert_eq!(arp_mode_order("updown", 1, Time::zero(), 0), vec![0]);
    assert_eq!(arp_mode_order("downup", 1, Time::zero(), 0), vec![0]);
}
