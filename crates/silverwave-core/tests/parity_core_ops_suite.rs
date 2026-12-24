//! Parity additions: Strudel/Tidal combinators added after the 1:1 audit
//! (bind-whole family, density, hap filters, defragment, rotation, join).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::sync::Arc as StdArc;
use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    Pattern, Rational, Time, Value, app_whole, fastcat, pure, reset_join, restart_join, silence,
    sine, stack,
};

fn q<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<silverwave_core::Hap<T>> {
    pat.query_arc(begin, end)
}

fn vals<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    q(pat, begin, end).into_iter().map(|h| h.value).collect()
}

#[test]
fn density_matches_fast() {
    let p = fastcat(vec![pure(1), pure(2)]);
    let a = vals(&p.density(Time::from_integer(2)), Time::zero(), Time::one());
    let b = vals(&p.fast(Time::from_integer(2)), Time::zero(), Time::one());
    assert_eq!(a, b);
    assert_eq!(a.len(), 4);
}

#[test]
fn with_haps_and_sort_and_filter_when() {
    let p = stack(vec![pure("b"), pure("a")]);
    let reversed = p.with_haps(|haps| haps.iter().rev().cloned().collect());
    let got = vals(&reversed, Time::zero(), Time::one());
    assert_eq!(got, vec!["a", "b"]);

    let sorted = p.sort_haps_by_part();
    let got = vals(&sorted, Time::zero(), Time::one());
    assert_eq!(got, vec!["b", "a"], "equal parts keep query order (stable)");

    let kept = p.filter_when(|h| h.value == "a");
    assert_eq!(vals(&kept, Time::zero(), Time::one()), vec!["a"]);
}

#[test]
fn defragment_merges_touching_equal_haps() {
    let p = fastcat(vec![pure(1), pure(1), pure(2)]);
    let haps = q(&p.defragment_haps(), Time::zero(), Time::one());
    assert_eq!(haps.len(), 2);
    assert_eq!(haps[0].value, 1);
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(haps[0].part.end, Rational::new(2, 3).unwrap());
    assert_eq!(haps[1].value, 2);
}

#[test]
fn discrete_and_onsets_only() {
    let cont = sine();
    assert!(q(&cont.discrete_only(), Time::zero(), Time::one()).is_empty());

    let p = fastcat(vec![pure("a"), pure("b")]);
    let full = q(&p.onsets_only(), Time::zero(), Time::one());
    assert_eq!(full.len(), 2);
    // Arc starting mid-hap: first (clipped) hap is not an onset.
    let clipped = q(&p.onsets_only(), Rational::new(1, 4).unwrap(), Time::one());
    assert_eq!(clipped.len(), 1);
    assert_eq!(clipped[0].value, "b");
}

#[test]
fn remove_undefineds_drops_nulls() {
    let p = fastcat(vec![
        pure(Value::Int(1)),
        pure(Value::Null),
        pure(Value::Int(3)),
    ]);
    let got = vals(&p.remove_undefineds(), Time::zero(), Time::one());
    assert_eq!(got, vec![Value::Int(1), Value::Int(3)]);
}

#[test]
fn rot_l_rot_r_rotate_within_cycle() {
    let p = fastcat(vec![pure("a"), pure("b")]);
    let rotated = p.rot_l(Rational::new(1, 2).unwrap());
    let mut got = q(&rotated, Time::zero(), Time::one());
    got.sort_by_key(|h| h.part.begin);
    let vs: Vec<_> = got.iter().map(|h| h.value).collect();
    assert_eq!(vs, vec!["b", "a"]);
    assert_eq!(got[0].part.begin, Time::zero());
    assert_eq!(got[1].part.begin, Rational::new(1, 2).unwrap());

    let back = rotated.rot_r(Rational::new(1, 2).unwrap());
    let mut got2 = q(&back, Time::zero(), Time::one());
    got2.sort_by_key(|h| h.part.begin);
    let vs2: Vec<_> = got2.iter().map(|h| h.value).collect();
    assert_eq!(vs2, vec!["a", "b"]);
}

#[test]
fn join_flattens_pattern_of_patterns() {
    let nested = pure(pure(7));
    let joined = nested.join();
    assert_eq!(vals(&joined, Time::zero(), Time::one()), vec![7]);
}

#[test]
fn bind_whole_family_wholes() {
    let outer = pure(2i64);
    let inner = |&n: &i64| fastcat(vec![pure(n), pure(n * 10)]);

    let inner_haps = q(&outer.inner_bind(inner), Time::zero(), Time::one());
    assert_eq!(inner_haps.len(), 2);
    assert!(
        inner_haps.iter().all(|h| h.whole.is_some()),
        "inner_bind keeps inner wholes"
    );
    assert_eq!(
        inner_haps[0].whole.unwrap().end,
        Rational::new(1, 2).unwrap()
    );

    let outer_haps = q(&outer.outer_bind(inner), Time::zero(), Time::one());
    assert_eq!(outer_haps.len(), 2);
    assert!(
        outer_haps
            .iter()
            .all(|h| h.whole == Some(silverwave_core::TimeSpan::cycle_of(Time::zero()))),
        "outer_bind keeps outer whole"
    );

    let squeezed = outer.squeeze_bind(inner);
    let got = vals(&squeezed, Time::zero(), Time::one());
    assert_eq!(got.len(), 2);
}

#[test]
fn app_whole_applies_with_chosen_whole() {
    let f: silverwave_core::BoxedFn<i64, i64> = StdArc::new(|&x| x + 100);
    let funcs = pure(f);
    let values = pure(5i64);
    let out = app_whole(|a, _b| a, &funcs, &values);
    let haps = q(&out, Time::zero(), Time::one());
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, 105);
    assert_eq!(
        haps[0].whole,
        Some(silverwave_core::TimeSpan::cycle_of(Time::zero()))
    );
}

#[test]
fn reset_and_restart_join_match_trig_joins() {
    let nested = fastcat(vec![pure(pure(1)), pure(pure(2))]);
    let a = vals(&reset_join(&nested), Time::zero(), Time::one());
    let b = vals(
        &<Pattern<i64> as silverwave_core::PatternTrigJoin<i64>>::trig_zero_join(&nested),
        Time::zero(),
        Time::one(),
    );
    assert_eq!(a, b);
    let c = vals(&restart_join(&nested), Time::zero(), Time::one());
    let d = vals(
        &<Pattern<i64> as silverwave_core::PatternTrigJoin<i64>>::trig_join(&nested),
        Time::zero(),
        Time::one(),
    );
    assert_eq!(c, d);
}

#[test]
fn context_accessors_and_as_number() {
    use silverwave_core::{Context, SourceLocation};
    let p = pure(1).with_loc(SourceLocation { start: 0, end: 3 });
    let stripped = q(&p.strip_context(), Time::zero(), Time::one());
    assert!(stripped.iter().all(|h| h.context == Context::empty()));

    let ctx = Context {
        locations: alloc::vec![SourceLocation { start: 5, end: 9 }],
        tags: alloc::collections::BTreeSet::new(),
    };
    let set = q(&p.set_context(ctx.clone()), Time::zero(), Time::one());
    assert!(set.iter().all(|h| h.context == ctx));

    let mapped = q(
        &p.with_context(|c: &Context| Context {
            locations: c.locations.clone(),
            tags: c
                .tags
                .union(&alloc::collections::BTreeSet::from(["x".to_string()]))
                .cloned()
                .collect(),
        }),
        Time::zero(),
        Time::one(),
    );
    assert!(mapped.iter().all(|h| h.context.tags.contains("x")));

    let nums = fastcat(vec![
        pure(Value::Int(2)),
        pure(Value::String("nope".to_string())),
        pure(Value::Float(0.5)),
    ]);
    let got = vals(&nums.as_number(), Time::zero(), Time::one());
    assert_eq!(got, vec![2.0, 0.5]);
}

#[test]
fn silence_baseline_still_empty() {
    let s: Pattern<i64> = silence();
    assert!(q(&s, Time::zero(), Time::from_integer(4)).is_empty());
}
