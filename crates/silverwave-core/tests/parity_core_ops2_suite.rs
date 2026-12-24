//! Parity additions round 2: pick family, randcat/wrandcat, zip/mask,
//! binary family, brand, choose_in, focus_arc, press, steady, per, valued.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    Hap, Pattern, PatternFunctor, Rational, Time, Value, binary, binary_bool, binary_l, binary_n,
    binary_n_pat, binary_nl, binary_pat, brand, brand_by, choose_in, cycles_per, fastcat,
    from_list, lift_a2_left, mask as mask_free, per, per_cycle, pick, pick_cycle, pick_indexed,
    pickmod, press, press_by, pure, randcat, silence, stack, steady, wrandcat, wrandcat_f64, zip,
    zip_with,
};

fn q<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<Hap<T>> {
    pat.query_arc(begin, end)
}

fn vals<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    q(pat, begin, end).into_iter().map(|h| h.value).collect()
}

fn sorted_vals<T: Clone + Ord + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    let mut haps = q(pat, begin, end);
    haps.sort_by_key(|h| h.part.begin);
    haps.into_iter().map(|h| h.value).collect()
}

fn r4() -> Time {
    Time::from_integer(4)
}

#[test]
fn pick_cycle_and_free_pick_rotate_per_cycle() {
    let mk = || vec![pure("a"), pure("b"), pure("c")];
    let expected = vec!["a", "b", "c", "a", "b"];
    assert_eq!(
        vals(&pick_cycle(mk()), Time::zero(), Time::from_integer(5)),
        expected,
        "pick_cycle: patterns[i] in cycles cycle % len == i"
    );
    assert_eq!(
        vals(&pick(mk()), Time::zero(), Time::from_integer(5)),
        expected,
        "free pick(patterns) is the cycle-indexed shorthand"
    );
    // Empty input is silence.
    let empty: Pattern<i64> = pick(vec![]);
    assert!(q(&empty, Time::zero(), r4()).is_empty());
}

#[test]
fn pick_index_pattern_strudel_semantics() {
    let pats = || {
        vec![
            fastcat(vec![pure(1), pure(2), pure(3), pure(4)]),
            fastcat(vec![pure(10), pure(20), pure(30), pure(40)]),
        ]
    };
    // Strudel test: sequence(0,1,0,[0,1]).pick([1 2 3 4],[10 20 30 40]) == 1 20 3 [4,40]
    let idx = fastcat(vec![
        pure(0i64),
        pure(1),
        pure(0),
        stack(vec![pure(0), pure(1)]),
    ]);
    let expected = vec![1, 20, 3, 4, 40];
    assert_eq!(vals(&idx.pick(pats()), Time::zero(), Time::one()), expected);
    assert_eq!(
        vals(
            &pick_indexed(idx.clone(), pats()),
            Time::zero(),
            Time::one()
        ),
        expected
    );
    // pick clamps out-of-range indices (Strudel test: 0 1 2 3 -> 1 20 30 40)
    let idx_big = fastcat(vec![pure(0i64), pure(1), pure(2), pure(3)]);
    assert_eq!(
        vals(&idx_big.pick(pats()), Time::zero(), Time::one()),
        vec![1, 20, 30, 40]
    );
    // pickmod wraps (Strudel test: 0 1 2 3 -> 1 20 3 40), negatives wrap euclidically
    assert_eq!(
        vals(&idx_big.pickmod(pats()), Time::zero(), Time::one()),
        vec![1, 20, 3, 40]
    );
    assert_eq!(
        vals(&pickmod(pure(-1i64), pats()), Time::zero(), Time::one()),
        vec![10, 20, 30, 40],
        "-1 wraps to the last pattern"
    );
}

#[test]
fn pick_out_reset_restart_and_f() {
    // pickOut: outer (index) events keep their span, values from chosen patterns.
    let idx = fastcat(vec![pure(0i64), pure(1)]);
    let pats = || vec![pure(7i64), pure(9)];
    let out_haps = q(&idx.pick_out(pats()), Time::zero(), Time::one());
    assert_eq!(
        out_haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![7, 9]
    );
    assert_eq!(
        out_haps[0].whole_or_part(),
        out_haps[0].part,
        "outer join: part is the selecting event"
    );

    // pickReset / pickRestart with a cycle-long index event play the chosen pattern.
    let pats2 = || vec![fastcat(vec![pure(1i64), pure(2)]), pure(9)];
    assert_eq!(
        vals(&pure(0i64).pick_reset(pats2()), Time::zero(), Time::one()),
        vec![1, 2]
    );
    assert_eq!(
        vals(&pure(0i64).pick_restart(pats2()), Time::zero(), Time::one()),
        vec![1, 2]
    );
    assert_eq!(
        vals(
            &pure(2i64).pickmod_restart(pats2()),
            Time::zero(),
            Time::one()
        ),
        vec![1, 2],
        "pickmodRestart wraps index 2 onto pattern 0"
    );

    // inhabit (squeeze pick): whole cycle of chosen pattern squeezed into event.
    let squeezed = pure(0i64).inhabit(pats2());
    assert_eq!(vals(&squeezed, Time::zero(), Time::one()), vec![1, 2]);

    // pickF: index picks the function applied to the base pattern.
    let base = fastcat(vec![pure(1i64), pure(2)]);
    let funcs: Vec<_> = vec![|p: &Pattern<i64>| p.clone(), |p: &Pattern<i64>| {
        p.fmap(|&v| v + 100)
    }];
    let idx2 = fastcat(vec![pure(0i64), pure(1)]);
    assert_eq!(
        vals(
            &idx2.pick_f(funcs.clone(), &base),
            Time::zero(),
            Time::one()
        ),
        vec![1, 102]
    );
    // pickmodF wraps index 5 % 2 == 1 -> +100 function on cycle-long base.
    assert_eq!(
        vals(
            &pure(5i64).pickmod_f(funcs, &pure(7i64)),
            Time::zero(),
            Time::one()
        ),
        vec![107]
    );
}

#[test]
fn randcat_deterministic_per_cycle_choice() {
    let pat = randcat(vec![pure(1i64), pure(2), pure(3)]);
    let a = q(&pat, Time::zero(), Time::from_integer(6));
    let b = q(&pat, Time::zero(), Time::from_integer(6));
    assert_eq!(a, b, "same query twice must be identical");
    assert_eq!(a.len(), 6, "one chosen pattern (one pure hap) per cycle");
    assert!(
        a.iter().all(|h| (1..=3).contains(&h.value)),
        "values come from the candidate patterns: {:?}",
        a.iter().map(|h| h.value).collect::<Vec<_>>()
    );
    // Half-cycle sub-queries of a cycle agree with the full-cycle choice.
    let first = vals(&pat, Time::zero(), Rational::new(1, 2).unwrap());
    let rest = vals(&pat, Rational::new(1, 2).unwrap(), Time::one());
    assert_eq!(first, rest, "choice is held for the whole cycle");
}

#[test]
fn wrandcat_weighted_rational_weights() {
    let zero = Time::zero();
    let pat = wrandcat(vec![
        (pure(1i64), Time::one()),
        (pure(2), zero),
        (pure(3), Time::one()),
    ]);
    let a = vals(&pat, Time::zero(), Time::from_integer(8));
    let b = vals(&pat, Time::zero(), Time::from_integer(8));
    assert_eq!(a, b, "deterministic across repeated queries");
    assert_eq!(a.len(), 8);
    assert!(
        a.iter().all(|v| *v == 1 || *v == 3),
        "zero-weight pattern never chosen: {a:?}"
    );

    // f64-weight spelling, same zero-weight exclusion.
    let pat_f = wrandcat_f64(vec![(1.0, pure(1i64)), (0.0, pure(2)), (2.0, pure(3))]);
    let vf = vals(&pat_f, Time::zero(), Time::from_integer(6));
    assert!(vf.iter().all(|v| *v == 1 || *v == 3), "{vf:?}");

    // All-zero weights -> silence.
    let silent = wrandcat(vec![(pure(1i64), zero)]);
    assert!(q(&silent, Time::zero(), r4()).is_empty());
}

#[test]
fn zip_with_intersects_parts() {
    let a = fastcat(vec![pure(1i64), pure(2)]);
    let b = pure(10i64);
    let zipped = zip_with(|x, y| x + y, &a, &b);
    let haps = q(&zipped, Time::zero(), Time::one());
    assert_eq!(
        haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![11, 12]
    );
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(haps[0].part.end, Rational::new(1, 2).unwrap());
    assert_eq!(haps[1].part.begin, Rational::new(1, 2).unwrap());
    assert_eq!(haps[1].part.end, Time::one());

    // Misaligned grids intersect piece-wise: halves x thirds -> 4 pieces.
    let thirds = fastcat(vec![pure(10i64), pure(20), pure(30)]);
    let mis = zip_with(|x, y| x + y, &a, &thirds);
    let haps = q(&mis, Time::zero(), Time::one());
    assert_eq!(
        haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![11, 21, 22, 32]
    );
    assert_eq!(haps[1].part.begin, Rational::new(1, 3).unwrap());
    assert_eq!(haps[1].part.end, Rational::new(1, 2).unwrap());

    // zip pairs values; method form agrees with free form.
    let paired = zip(&a, &b);
    assert_eq!(
        vals(&paired, Time::zero(), Time::one()),
        vec![(1, 10), (2, 10)]
    );
    assert_eq!(
        vals(&a.zip(&b), Time::zero(), Time::one()),
        vec![(1, 10), (2, 10)]
    );
    assert_eq!(
        vals(&a.zip_with(|x, y| x * y, &b), Time::zero(), Time::one()),
        vec![10, 20]
    );
}

#[test]
fn mask_filters_and_fragments() {
    let pat = fastcat(vec![pure("a"), pure("b")]);
    let m = fastcat(vec![pure(true), pure(false)]);
    let haps = q(&pat.mask(&m), Time::zero(), Time::one());
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, "a");
    assert_eq!(haps[0].part.end, Rational::new(1, 2).unwrap());
    // Free form agrees.
    assert_eq!(
        vals(&mask_free(&pat, &m), Time::zero(), Time::one()),
        vec!["a"]
    );

    // A finer mask fragments one hap into pieces, preserving its whole.
    let thirds = fastcat(vec![pure(true), pure(true), pure(true)]);
    let frag = q(&pure("a").mask(&thirds), Time::zero(), Time::one());
    assert_eq!(frag.len(), 3);
    assert!(frag.iter().all(|h| h.value == "a"));
    assert_eq!(frag[0].part.end, Rational::new(1, 3).unwrap());
    assert_eq!(
        frag[0].whole,
        Some(silverwave_core::TimeSpan::cycle_of(Time::zero()))
    );

    // All-false mask silences; mask_all fragments regardless of values.
    let none = fastcat(vec![pure(false), pure(false)]);
    assert!(q(&pat.mask(&none), Time::zero(), Time::one()).is_empty());
    let all = q(&pure("a").mask_all(&none), Time::zero(), Time::one());
    assert_eq!(all.len(), 2, "mask_all keeps structure without filtering");
}

#[test]
fn binary_family_sequences() {
    assert_eq!(vals(&binary(5), Time::zero(), Time::one()), vec![1, 0, 1]);
    assert_eq!(vals(&binary(0), Time::zero(), Time::one()), vec![0]);
    assert_eq!(vals(&binary(1), Time::zero(), Time::one()), vec![1]);
    assert_eq!(
        vals(&binary(128), Time::zero(), Time::one()),
        vec![1, 0, 0, 0, 0, 0, 0, 0]
    );
    // Repeats every cycle.
    assert_eq!(
        vals(&binary(5), Time::zero(), Time::from_integer(2)),
        vec![1, 0, 1, 1, 0, 1]
    );
    // Strudel binaryN(55532) test vector (16 bits, MSB first).
    assert_eq!(
        vals(&binary_n(55532, 16), Time::zero(), Time::one()),
        vec![1, 1, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 1, 1, 0, 0]
    );
    assert_eq!(
        vals(&binary_n(5, 4), Time::zero(), Time::one()),
        vec![0, 1, 0, 1]
    );
    assert!(
        q(&binary_n(5, 0), Time::zero(), Time::one()).is_empty(),
        "non-positive width is silence"
    );
    // List forms: one hap per cycle carrying the full bit vector.
    assert_eq!(
        vals(&binary_l(5), Time::zero(), Time::one()),
        vec![vec![1, 0, 1]]
    );
    assert_eq!(
        vals(&binary_nl(5, 4), Time::zero(), Time::from_integer(2)),
        vec![vec![0, 1, 0, 1], vec![0, 1, 0, 1]]
    );
    // Bool spelling (Tidal returns Pattern Bool).
    assert_eq!(
        vals(&binary_bool(5), Time::zero(), Time::one()),
        vec![true, false, true]
    );
    // Patterned inputs.
    assert_eq!(
        vals(
            &binary_n_pat(pure(0x1337i64), pure(14)),
            Time::zero(),
            Time::one()
        ),
        vec![0, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 1, 1, 1]
    );
    assert_eq!(
        vals(
            &binary_pat(fastcat(vec![pure(5i64), pure(8)])),
            Time::zero(),
            Time::one()
        ),
        vec![1, 0, 1, 1, 0, 0, 0],
        "each value squeezed into its half-cycle with its own width"
    );
}

#[test]
fn brand_determinism_and_per_cycle_hold() {
    let a = vals(&brand(), Time::zero(), r4());
    let b = vals(&brand(), Time::zero(), r4());
    assert_eq!(a, b, "brand is deterministic for repeated queries");
    assert_eq!(a.len(), 4, "one boolean per cycle");

    assert!(
        vals(&brand_by(0.0), Time::zero(), r4())
            .into_iter()
            .all(|v| !v)
    );
    assert!(
        vals(&brand_by(1.0), Time::zero(), r4())
            .into_iter()
            .all(|v| v)
    );
    // The draw is held across the whole cycle.
    let first_half = vals(&brand_by(0.5), Time::zero(), Rational::new(1, 2).unwrap());
    let second_half = vals(&brand_by(0.5), Rational::new(1, 2).unwrap(), Time::one());
    assert_eq!(first_half, second_half);
}

#[test]
fn choose_in_wraps_negative_and_overflow() {
    let idx = fastcat(vec![pure(-1i64), pure(0), pure(5), pure(2)]);
    let values = || vec!["a", "b", "c"];
    // -1 -> c (last), 0 -> a, 5 -> c (5 % 3), 2 -> c
    let expected = vec!["c", "a", "c", "c"];
    assert_eq!(
        vals(&choose_in(idx.clone(), values()), Time::zero(), Time::one()),
        expected
    );
    assert_eq!(
        vals(&idx.choose_in(values()), Time::zero(), Time::one()),
        expected
    );
    let empty: Pattern<&str> = choose_in(pure(0i64), vec![]);
    assert!(q(&empty, Time::zero(), Time::one()).is_empty());
}

#[test]
fn focus_arc_equals_zoom() {
    let pat = fastcat(vec![pure(1), pure(2), pure(3), pure(4)]);
    let b = Rational::new(1, 4).unwrap();
    let e = Rational::new(3, 4).unwrap();
    let via_zoom = q(&pat.zoom(b, e), Time::zero(), Time::from_integer(2));
    let via_focus = q(&pat.focus_arc(b, e), Time::zero(), Time::from_integer(2));
    assert_eq!(via_zoom, via_focus, "focus_arc delegates to zoom exactly");
    assert_eq!(via_zoom.len(), 4, "2 steps per cycle x 2 cycles");
    assert_eq!(
        q(&pat.focus(b, e), Time::zero(), Time::one()),
        q(&pat.zoom(b, e), Time::zero(), Time::one())
    );
}

#[test]
fn press_displaces_into_last_fraction() {
    let pat = fastcat(vec![pure("a"), pure("b"), pure("c"), pure("d")]);
    // press == pressBy(1/2): each event starts halfway through its step.
    let mut haps = q(&pat.press(), Time::zero(), Time::one());
    haps.sort_by_key(|h| h.part.begin);
    assert_eq!(
        haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec!["a", "b", "c", "d"]
    );
    assert_eq!(haps[0].part.begin, Rational::new(1, 8).unwrap());
    assert_eq!(haps[0].part.end, Rational::new(1, 4).unwrap());
    assert_eq!(haps[3].part.begin, Rational::new(7, 8).unwrap());
    assert_eq!(haps[3].part.end, Time::one());
    assert_eq!(
        vals(&press(&pat), Time::zero(), Time::one()),
        vals(&pat.press(), Time::zero(), Time::one())
    );

    // pressBy(1/3) shifts by a third of the step (1/12 of a cycle here).
    let mut h3 = q(
        &pat.press_by(Rational::new(1, 3).unwrap()),
        Time::zero(),
        Time::one(),
    );
    h3.sort_by_key(|h| h.part.begin);
    assert_eq!(h3[0].part.begin, Rational::new(1, 12).unwrap());
    assert_eq!(h3[0].part.end, Rational::new(1, 4).unwrap());

    // pressBy(0) is identity; pressBy(>=1) silences; free form agrees.
    assert_eq!(
        q(&pat.press_by(Time::zero()), Time::zero(), Time::one()),
        q(&pat, Time::zero(), Time::one())
    );
    assert!(q(&pat.press_by(Time::one()), Time::zero(), Time::one()).is_empty());
    assert_eq!(
        sorted_vals(
            &press_by(Rational::new(1, 2).unwrap(), &pat),
            Time::zero(),
            Time::one()
        ),
        vec!["a", "b", "c", "d"]
    );
}

#[test]
fn steady_constant_and_sample_and_hold() {
    // Free steady(v): continuous constant, no discrete whole.
    let haps = q(&steady(7i64), Time::zero(), Time::from_integer(2));
    assert_eq!(haps.len(), 2, "one continuous hap per cycle arc");
    assert!(haps.iter().all(|h| h.value == 7 && h.whole.is_none()));

    // Method steady(): sample-and-hold at each cycle start.
    let pat = fastcat(vec![pure(10i64), pure(20)]);
    let held = q(&pat.steady(), Time::zero(), Time::from_integer(3));
    assert_eq!(
        held.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec![10, 10, 10],
        "cycle-start value held across each whole cycle"
    );
    assert!(held.iter().all(|h| h.whole.is_none()));
    assert_eq!(
        held[0].part,
        silverwave_core::TimeSpan::cycle_of(Time::zero())
    );

    // No event at cycle start -> that cycle is silent.
    let late_start = fastcat(vec![silence(), pure(5i64)]);
    assert!(q(&late_start.steady(), Time::zero(), Time::one()).is_empty());
    // hold_cycle alias agrees.
    assert_eq!(
        q(&pat.hold_cycle(), Time::zero(), Time::one()),
        q(&pat.steady(), Time::zero(), Time::one())
    );
}

#[test]
fn per_and_cycles_per_measure_structure() {
    // Alone over a half-cycle query, per == 2 events/cycle.
    assert_eq!(
        vals(&per(), Time::zero(), Rational::new(1, 2).unwrap()),
        vec![Time::from_integer(2)]
    );
    assert_eq!(
        vals(&per_cycle(), Time::zero(), Rational::new(1, 2).unwrap()),
        vec![Time::from_integer(2)]
    );
    // Combined (appLeft) with a 4-step structure, per takes each step's span.
    let steps = fastcat(vec![pure(1i64), pure(1), pure(1), pure(1)]);
    let measured = lift_a2_left(&steps, &per(), |_, d| *d);
    assert_eq!(
        vals(&measured, Time::zero(), Time::one()),
        vec![Time::from_integer(4); 4]
    );
    let durations = lift_a2_left(&steps, &cycles_per(), |_, d| *d);
    assert_eq!(
        vals(&durations, Time::zero(), Time::one()),
        vec![Rational::new(1, 4).unwrap(); 4]
    );
}

#[test]
fn valued_alias_and_from_list_baseline() {
    let p = fastcat(vec![
        pure(Value::Int(1)),
        pure(Value::Null),
        pure(Value::Int(3)),
    ]);
    assert_eq!(
        vals(&p.valued(), Time::zero(), Time::one()),
        vec![Value::Int(1), Value::Int(3)]
    );
    assert_eq!(
        q(&p.valued(), Time::zero(), Time::one()),
        q(&p.remove_undefineds(), Time::zero(), Time::one())
    );
    // Sanity: from_list used by binary keeps equal subdivision.
    assert_eq!(
        vals(&from_list(vec![1i64, 2]), Time::zero(), Time::one()),
        vec![1, 2]
    );
}
