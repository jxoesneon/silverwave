//! Parity additions round 3: numeric/binary operators, bipolar/clamp/round/
//! log2/gcd/base/ratio, bipolar signals, rand helpers, seeded degrade,
//! arp modes, bite/brak/morph, stepwise stack/stepalt/grow/shrink,
//! euclid-legato, step/poly bind, tonal helpers, and base64 codecs.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    ControlMap, Hap, Pattern, PatternFunctor, Rational, SignalRange, Time, Value, add, add_value,
    and_pat, arp, arp_indices, arp_mode_order, average_array, average_array_pat, band, base,
    base64_to_unicode, blshift, bor, brak, brshift, bxor, choose_with, clamp_f64, code2hash,
    constant, cosine2, div, eq, fastcat, from_bipolar, from_list, gcd_i64, gcd_pat,
    get_accidentals_offset, get_freq, get_frequency, get_playable_note_value, get_rands_at_time,
    get_sound_index, gt, hash2code, is_fraction_value, is_note, is_note_with_octave, is_pattern,
    js_round, lcm_i64, lcm_pat, list_range, midi_to_freq, midi_to_note, midi2note, mod_, morph,
    morph_rhythm, mul, nan_fallback_f64, ne, object_map, or_pat, pairs_list, parse_numeral_str,
    parse_numeral_value, partials, phases, pm, poly_bind, pow, pr, pure, rand_l, rand_range, rand2,
    randrun, ratio, reify, revv, s, seed, signal, slowcat, slowcat_prime, sol2note, split_at_list,
    split_at_value, squeeze, stack_by, stack_center, stack_centre, stack_left, stack_repeat,
    stack_right, steady, step_bind, stepalt, stepcat_weighted, sub, timecat, to_bipolar,
    tokenize_note, unicode_to_base64, union_with_obj, uniq_sort_r_vec, uniq_sort_vec, uniq_vec,
    value_to_midi, with_seed_fn,
};

fn q<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<Hap<T>> {
    pat.query_arc(begin, end)
}

fn vals<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    q(pat, begin, end).into_iter().map(|h| h.value).collect()
}

fn sorted_vals<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    let mut haps = q(pat, begin, end);
    haps.sort_by_key(|h| h.part.begin);
    haps.into_iter().map(|h| h.value).collect()
}

fn approx_vec(actual: &[f64], expected: &[f64], eps: f64) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "lengths differ: {actual:?} vs {expected:?}"
    );
    for (a, e) in actual.iter().zip(expected.iter()) {
        assert!(
            (a - e).abs() <= eps,
            "expected {e} +/- {eps}, got {a} (full: {actual:?})"
        );
    }
}

fn one() -> Time {
    Time::one()
}

fn two() -> Time {
    Time::from_integer(2)
}

#[test]
fn numeric_binary_ops_f64() {
    let a = fastcat(vec![pure(10.0f64), pure(4.0)]);
    let b = fastcat(vec![pure(2.0f64), pure(8.0)]);
    assert_eq!(vals(&a.add(&b), Time::zero(), one()), vec![12.0, 12.0]);
    assert_eq!(vals(&add(&a, &b), Time::zero(), one()), vec![12.0, 12.0]);
    assert_eq!(vals(&a.sub(&b), Time::zero(), one()), vec![8.0, -4.0]);
    assert_eq!(vals(&sub(&a, &b), Time::zero(), one()), vec![8.0, -4.0]);
    assert_eq!(vals(&a.mul(&b), Time::zero(), one()), vec![20.0, 32.0]);
    assert_eq!(vals(&mul(&a, &b), Time::zero(), one()), vec![20.0, 32.0]);
    assert_eq!(vals(&a.div(&b), Time::zero(), one()), vec![5.0, 0.5]);
    assert_eq!(vals(&div(&a, &b), Time::zero(), one()), vec![5.0, 0.5]);
    // Euclidean mod: 10 % 3 = 1, -1 % 3 = 2, x % 0 = 0.
    assert_eq!(
        vals(
            &fastcat(vec![pure(10.0f64), pure(-1.0)]).mod_(&pure(3.0)),
            Time::zero(),
            one()
        ),
        vec![1.0, 2.0]
    );
    assert_eq!(
        vals(&mod_(&pure(10.0f64), &pure(0.0)), Time::zero(), one()),
        vec![0.0]
    );
    assert_eq!(
        vals(
            &fastcat(vec![pure(2.0f64), pure(3.0)]).pow(&pure(3.0f64)),
            Time::zero(),
            one()
        ),
        vec![8.0, 27.0]
    );
    assert_eq!(
        vals(&pow(&pure(2.0f64), &pure(10.0)), Time::zero(), one()),
        vec![1024.0]
    );
    // Scalar spellings.
    assert_eq!(
        vals(&a.add_scalar(1.0), Time::zero(), one()),
        vec![11.0, 5.0]
    );
    assert_eq!(
        vals(&a.mul_scalar(2.0), Time::zero(), one()),
        vec![20.0, 8.0]
    );
    assert_eq!(
        vals(&a.pow_scalar(2.0), Time::zero(), one()),
        vec![100.0, 16.0]
    );
}

#[test]
fn numeric_comparisons_and_logic() {
    let a = fastcat(vec![pure(1.0f64), pure(5.0), pure(3.0)]);
    let b = fastcat(vec![pure(2.0f64), pure(5.0), pure(3.0)]);
    assert_eq!(
        vals(&a.lt(&b), Time::zero(), one()),
        vec![true, false, false]
    );
    assert_eq!(
        vals(&a.gt(&b), Time::zero(), one()),
        vec![false, false, false]
    );
    assert_eq!(
        vals(&a.lte(&b), Time::zero(), one()),
        vec![true, true, true]
    );
    assert_eq!(
        vals(&a.gte(&b), Time::zero(), one()),
        vec![false, true, true]
    );
    assert_eq!(
        vals(&a.eq(&b), Time::zero(), one()),
        vec![false, true, true]
    );
    assert_eq!(
        vals(&a.eqt(&b), Time::zero(), one()),
        vec![false, true, true]
    );
    assert_eq!(
        vals(&a.ne(&b), Time::zero(), one()),
        vec![true, false, false]
    );
    assert_eq!(
        vals(&a.net(&b), Time::zero(), one()),
        vec![true, false, false]
    );
    assert_eq!(
        vals(&eq(&a, &b), Time::zero(), one()),
        vec![false, true, true]
    );
    assert_eq!(
        vals(&gt(&a, &b), Time::zero(), one()),
        vec![false, false, false]
    );
    assert_eq!(
        vals(&ne(&a, &b), Time::zero(), one()),
        vec![true, false, false]
    );

    let t = fastcat(vec![pure(true), pure(true), pure(false)]);
    let u = fastcat(vec![pure(true), pure(false), pure(false)]);
    assert_eq!(
        vals(&t.and(&u), Time::zero(), one()),
        vec![true, false, false]
    );
    assert_eq!(
        vals(&t.or(&u), Time::zero(), one()),
        vec![true, true, false]
    );
    assert_eq!(
        vals(&and_pat(&t, &u), Time::zero(), one()),
        vec![true, false, false]
    );
    assert_eq!(
        vals(&or_pat(&t, &u), Time::zero(), one()),
        vec![true, true, false]
    );
}

#[test]
fn bitwise_gcd_lcm_i64() {
    let a = fastcat(vec![pure(12i64), pure(10)]);
    let b = fastcat(vec![pure(10i64), pure(12)]);
    assert_eq!(vals(&a.band(&b), Time::zero(), one()), vec![8, 8]);
    assert_eq!(vals(&band(&a, &b), Time::zero(), one()), vec![8, 8]);
    assert_eq!(vals(&a.bor(&b), Time::zero(), one()), vec![14, 14]);
    assert_eq!(vals(&a.bxor(&b), Time::zero(), one()), vec![6, 6]);
    assert_eq!(vals(&bor(&a, &b), Time::zero(), one()), vec![14, 14]);
    assert_eq!(vals(&bxor(&a, &b), Time::zero(), one()), vec![6, 6]);
    assert_eq!(
        vals(&pure(1i64).blshift(&pure(3i64)), Time::zero(), one()),
        vec![8]
    );
    assert_eq!(
        vals(&blshift(&pure(1i64), &pure(3i64)), Time::zero(), one()),
        vec![8]
    );
    assert_eq!(
        vals(&pure(-8i64).brshift(&pure(1i64)), Time::zero(), one()),
        vec![-4]
    );
    assert_eq!(
        vals(&brshift(&pure(-8i64), &pure(1i64)), Time::zero(), one()),
        vec![-4]
    );
    // gcd/lcm over patterns and scalars.
    assert_eq!(
        vals(&pure(12i64).gcd(&pure(18i64)), Time::zero(), one()),
        vec![6]
    );
    assert_eq!(
        vals(&gcd_pat(&pure(12i64), &pure(18i64)), Time::zero(), one()),
        vec![6]
    );
    assert_eq!(
        vals(&pure(4i64).lcm(&pure(6i64)), Time::zero(), one()),
        vec![12]
    );
    assert_eq!(
        vals(&lcm_pat(&pure(4i64), &pure(6i64)), Time::zero(), one()),
        vec![12]
    );
    assert_eq!(gcd_i64(-12, 18), 6);
    assert_eq!(gcd_i64(0, 0), 0);
    assert_eq!(lcm_i64(4, 6), 12);
    assert_eq!(lcm_i64(0, 7), 0);
}

#[test]
fn value_typed_numeric_ops() {
    // Scalar Value ops.
    assert_eq!(Value::Int(-1).mod_numeric(&Value::Int(3)), Value::Int(2));
    assert_eq!(Value::Int(2).pow_numeric(&Value::Int(10)), Value::Int(1024));
    assert_eq!(Value::Int(12).band_numeric(&Value::Int(10)), Value::Int(8));
    assert_eq!(Value::Int(1).blshift_numeric(&Value::Int(3)), Value::Int(8));
    assert_eq!(
        Value::Int(-8).brshift_numeric(&Value::Int(1)),
        Value::Int(-4)
    );
    assert_eq!(
        Value::Int(50).clamp_numeric(&Value::Int(0), &Value::Int(10)),
        Value::Int(10)
    );

    let a = fastcat(vec![pure(Value::Int(10)), pure(Value::Int(4))]);
    let b = pure(Value::Int(3));
    assert_eq!(
        vals(&a.add(&b), Time::zero(), one()),
        vec![Value::Int(13), Value::Int(7)]
    );
    assert_eq!(
        vals(&add_value(&a, &b), Time::zero(), one()),
        vec![Value::Int(13), Value::Int(7)]
    );
    assert_eq!(
        vals(&a.mod_(&b), Time::zero(), one()),
        vec![Value::Int(1), Value::Int(1)]
    );
    assert_eq!(
        vals(&a.band(&pure(Value::Int(12))), Time::zero(), one()),
        vec![Value::Int(8), Value::Int(4)]
    );
    // Float path through mixed Int/Float.
    let mixed = fastcat(vec![pure(Value::Float(1.5)), pure(Value::Float(2.5))]);
    assert_eq!(
        vals(&mixed.mul(&pure(Value::Int(2))), Time::zero(), one()),
        vec![Value::Float(3.0), Value::Float(5.0)]
    );
}

#[test]
fn unary_numeric_clamp_round_log2_bipolar() {
    let p = fastcat(vec![
        pure(-5.0f64),
        pure(0.4),
        pure(0.5),
        pure(1.5),
        pure(9.0),
    ]);
    assert_eq!(
        vals(&p.clamp(0.0, 1.0), Time::zero(), one()),
        vec![0.0, 0.4, 0.5, 1.0, 1.0]
    );
    // Patterned clamp with apBoth bounds: pure bounds behave like scalars.
    assert_eq!(
        vals(
            &p.clamp_pat(&pure(0.0f64), &pure(1.0f64)),
            Time::zero(),
            one()
        ),
        vec![0.0, 0.4, 0.5, 1.0, 1.0]
    );
    // JS Math.round: halves toward +inf (1.5 -> 2, -1.5 -> -1).
    assert_eq!(
        vals(
            &fastcat(vec![pure(0.5f64), pure(1.5), pure(-1.5), pure(2.4)]).round(),
            Time::zero(),
            one()
        ),
        vec![1.0, 2.0, -1.0, 2.0]
    );
    assert_eq!(js_round(-0.5), 0.0);
    assert_eq!(
        vals(
            &fastcat(vec![pure(3.7f64), pure(-4.2)]).floor(),
            Time::zero(),
            one()
        ),
        vec![3.0, -5.0]
    );
    assert_eq!(
        vals(
            &fastcat(vec![pure(3.2f64), pure(-4.2)]).ceil(),
            Time::zero(),
            one()
        ),
        vec![4.0, -4.0]
    );
    let logs = vals(
        &fastcat(vec![pure(8.0f64), pure(1.0)]).log2(),
        Time::zero(),
        one(),
    );
    approx_vec(&logs, &[3.0, 0.0], 1e-9);
    assert!(silverwave_core::log2_f64(0.0).is_nan());

    let uni = fastcat(vec![pure(0.0f64), pure(0.5), pure(1.0)]);
    assert_eq!(
        vals(&uni.to_bipolar(), Time::zero(), one()),
        vec![-1.0, 0.0, 1.0]
    );
    assert_eq!(
        vals(&to_bipolar(&uni), Time::zero(), one()),
        vec![-1.0, 0.0, 1.0]
    );
    let bi = fastcat(vec![pure(-1.0f64), pure(0.0), pure(1.0)]);
    assert_eq!(
        vals(&bi.from_bipolar(), Time::zero(), one()),
        vec![0.0, 0.5, 1.0]
    );
    assert_eq!(
        vals(&from_bipolar(&bi), Time::zero(), one()),
        vec![0.0, 0.5, 1.0]
    );
    // Round trip.
    assert_eq!(
        vals(&uni.to_bipolar().from_bipolar(), Time::zero(), one()),
        vals(&uni, Time::zero(), one())
    );

    assert_eq!(clamp_f64(5.0, 0.0, 10.0), 5.0);
    assert_eq!(clamp_f64(-1.0, 0.0, 10.0), 0.0);
    // nanFallback: NaN replaced, negatives/infinities pass.
    let with_nan = fastcat(vec![pure(f64::NAN), pure(2.0f64), pure(-3.0)]);
    assert_eq!(
        vals(&with_nan.nan_fallback(7.0), Time::zero(), one()),
        vec![7.0, 2.0, -3.0]
    );
    assert_eq!(nan_fallback_f64(f64::NAN, 42.0), 42.0);
    assert_eq!(nan_fallback_f64(1.5, 42.0), 1.5);
    // Value nan fallback.
    let vp = fastcat(vec![
        pure(Value::Float(f64::NAN)),
        pure(Value::Int(3)),
        pure(Value::String("x".into())),
    ]);
    assert_eq!(
        vals(&vp.nan_fallback_value(Value::Int(0)), Time::zero(), one()),
        vec![Value::Int(0), Value::Int(3), Value::Int(0)]
    );
}

#[test]
fn base_ratio_average_and_plusminus() {
    // base(7175, 10, 3): digits 7 1 7 5 -> rightmost 3 -> 1 7 5 squeezed.
    assert_eq!(
        vals(&pure(7175i64).base_digits(10, 3), Time::zero(), one()),
        vec![1, 7, 5]
    );
    // base(543,10,3) -> 5 4 3.
    assert_eq!(
        vals(&base(&pure(543i64), 10, 3), Time::zero(), one()),
        vec![5, 4, 3]
    );
    // base 2 of 5 -> 1 0 1; base 16 of 255 -> 15 15.
    assert_eq!(
        vals(&pure(5i64).base_digits(2, 0), Time::zero(), one()),
        vec![1, 0, 1]
    );
    assert_eq!(
        vals(&pure(255i64).base_digits(16, 0), Time::zero(), one()),
        vec![15, 15]
    );
    // Non-positive values / base < 2 emit nothing.
    assert!(q(&pure(0i64).base_digits(10, 0), Time::zero(), one()).is_empty());
    assert!(q(&pure(5i64).base_digits(1, 0), Time::zero(), one()).is_empty());

    // ratio: [1,5,4] -> 1/5/4 = 0.05; [3,2] -> 1.5.
    let lists = fastcat(vec![pure(vec![1.0f64, 5.0, 4.0]), pure(vec![3.0f64, 2.0])]);
    approx_vec(
        &vals(&lists.ratio(), Time::zero(), one()),
        &[0.05, 1.5],
        1e-12,
    );
    approx_vec(
        &vals(&ratio(&lists), Time::zero(), one()),
        &[0.05, 1.5],
        1e-12,
    );
    assert_eq!(
        vals(&pure(vec![4.0f64]).ratio(), Time::zero(), one()),
        vec![4.0]
    );

    // averageArray per hap: [1,5,4] mean 10/3, [3,2] mean 2.5.
    let avgs = vals(&lists.average_array(), Time::zero(), one());
    approx_vec(&avgs, &[10.0 / 3.0, 2.5], 1e-12);
    approx_vec(
        &vals(&average_array_pat(&lists), Time::zero(), one()),
        &[10.0 / 3.0, 2.5],
        1e-12,
    );
    assert_eq!(average_array(&[1.0, 2.0, 3.0]), 2.0);
    assert_eq!(average_array(&[]), 0.0);

    // plusminus: deterministic, values are v +/- amount, zero amount identity.
    let pm = fastcat(vec![pure(10.0f64), pure(20.0)]).plusminus(2.0);
    let a = vals(&pm, Time::zero(), two());
    let b = vals(&pm, Time::zero(), two());
    assert_eq!(a, b, "plusminus deterministic");
    assert!(
        a.iter()
            .all(|v| *v == 8.0 || *v == 12.0 || *v == 18.0 || *v == 22.0),
        "{a:?}"
    );
    assert_eq!(
        vals(
            &fastcat(vec![pure(10.0f64), pure(20.0)]).plusminus(0.0),
            Time::zero(),
            one()
        ),
        vec![10.0, 20.0]
    );
}

#[test]
fn bipolar_signals_and_rand_helpers() {
    let seg4 = |p: &Pattern<f64>| vals(&p.segment(Time::from_integer(4)), Time::zero(), one());
    approx_vec(
        &seg4(&silverwave_core::sine2()),
        &[
            core::f64::consts::FRAC_1_SQRT_2,
            core::f64::consts::FRAC_1_SQRT_2,
            -core::f64::consts::FRAC_1_SQRT_2,
            -core::f64::consts::FRAC_1_SQRT_2,
        ],
        1e-5,
    );
    // Segment sampling probes at step-begin + eps, hence the 1e-4 tolerance.
    approx_vec(
        &seg4(&silverwave_core::saw2()),
        &[-0.75, -0.25, 0.25, 0.75],
        1e-4,
    );
    approx_vec(
        &seg4(&silverwave_core::isaw2()),
        &[0.75, 0.25, -0.25, -0.75],
        1e-4,
    );
    assert_eq!(
        seg4(&silverwave_core::square2()),
        vec![1.0, 1.0, -1.0, -1.0]
    );
    assert_eq!(seg4(&silverwave_core::isquare()), vec![0.0, 0.0, 1.0, 1.0]);
    assert_eq!(
        seg4(&silverwave_core::isquare2()),
        vec![-1.0, -1.0, 1.0, 1.0]
    );
    approx_vec(
        &seg4(&silverwave_core::tri2()),
        &[-0.5, 0.5, 0.5, -0.5],
        1e-4,
    );
    approx_vec(
        &seg4(&silverwave_core::itri()),
        &[0.75, 0.25, 0.25, 0.75],
        1e-4,
    );
    approx_vec(
        &seg4(&silverwave_core::itri2()),
        &[0.5, -0.5, -0.5, 0.5],
        1e-4,
    );
    let cos2 = seg4(&cosine2());
    assert!(cos2.iter().all(|v| (-1.0..=1.0).contains(v)), "{cos2:?}");
    assert!(
        cos2[0] > 0.0 && cos2[2] < 0.0,
        "cosine2 starts positive: {cos2:?}"
    );

    // rand2 stays in [-1, 1) and is deterministic.
    let r2 = vals(&rand2().segment(Time::from_integer(8)), Time::zero(), two());
    let r2b = vals(&rand2().segment(Time::from_integer(8)), Time::zero(), two());
    assert_eq!(r2, r2b);
    assert!(r2.iter().all(|v| (-1.0..1.0).contains(v)), "{r2:?}");

    // rand_l: lists of the requested length in [0,1), deterministic.
    let l1 = vals(&rand_l(3).segment(Time::one()), Time::zero(), one());
    assert_eq!(l1.len(), 1);
    assert_eq!(l1[0].len(), 3);
    assert!(l1[0].iter().all(|v| (0.0..1.0).contains(v)));
    assert_eq!(
        l1,
        vals(&rand_l(3).segment(Time::one()), Time::zero(), one())
    );
    assert!(vals(&rand_l(0).segment(Time::one()), Time::zero(), one())[0].is_empty());

    // get_rands_at_time: n=0 empty; first entry agrees across n; deterministic.
    assert!(get_rands_at_time(Time::zero(), 0, 7).is_empty());
    let one_r = get_rands_at_time(Time::zero(), 1, 7);
    let three_r = get_rands_at_time(Time::zero(), 3, 7);
    assert_eq!(one_r[0], three_r[0]);
    assert_eq!(three_r, get_rands_at_time(Time::zero(), 3, 7));
    assert!(three_r.iter().all(|v| (0.0..1.0).contains(v)));

    // rand_range lands in range.
    let rr = vals(
        &rand_range(10.0, 20.0).segment(Time::from_integer(8)),
        Time::zero(),
        one(),
    );
    assert!(rr.iter().all(|v| (10.0..20.0).contains(v)), "{rr:?}");

    // range2 trait + free form.
    let via_trait = seg4(&silverwave_core::sine2().range2(0.0, 10.0));
    approx_vec(
        &via_trait,
        &[8.5355339, 8.5355339, 1.4644661, 1.4644661],
        1e-4,
    );
    let via_free = seg4(&silverwave_core::range2(
        &silverwave_core::sine2(),
        0.0,
        10.0,
    ));
    approx_vec(&via_free, &via_trait, 1e-12);
    // SignalRange::to_bipolar/from_bipolar agree with the combinator methods.
    approx_vec(
        &seg4(&silverwave_core::saw().to_bipolar()),
        &seg4(&silverwave_core::saw2()),
        1e-12,
    );
}

#[test]
fn signal_constructor_and_partials_phases() {
    let sig = signal(|t: Time| t.to_f64());
    let haps = q(&sig, Time::zero(), one());
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, 0.0);
    assert!(haps[0].whole.is_none());
    let haps2 = q(&sig, Rational::new(1, 2).unwrap(), one());
    assert_eq!(haps2[0].value, 0.5);

    // Free partials/phases patterns carry only their key.
    let pp = partials(vec![1.0, 0.5]);
    let h = &q(&pp, Time::zero(), one())[0];
    assert_eq!(
        h.value.get("partials"),
        Some(&Value::List(vec![Value::Float(1.0), Value::Float(0.5)]))
    );
    let ph = phases(vec![0.25]);
    let h = &q(&ph, Time::zero(), one())[0];
    assert_eq!(
        h.value.get("phases"),
        Some(&Value::List(vec![Value::Float(0.25)]))
    );

    // Method forms set the key on existing control haps, appLeft structure.
    let base = fastcat(vec![s("bd"), s("sd")]);
    let with_p = base.partials(vec![0.0, 1.0]);
    let haps = q(&with_p, Time::zero(), one());
    assert_eq!(haps.len(), 2);
    assert!(haps.iter().all(|h| h.value.contains_key("partials")));
    assert_eq!(
        haps[0].value.get("s"),
        Some(&Value::String("bd".to_string()))
    );
    let with_ph: Pattern<ControlMap> = base.clone().phases_pat(pure(vec![0.5f64]));
    let haps = q(&with_ph, Time::zero(), one());
    assert!(haps.iter().all(|h| h.value.contains_key("phases")));
}

#[test]
fn choose_with_degrade_by_with_and_seeded_degrade() {
    // chooseWith: outer structure from the index pattern.
    let pats = || vec![pure("a"), pure("b")];
    let chosen = choose_with(pure(0.9f64), pats());
    assert_eq!(vals(&chosen, Time::zero(), one()), vec!["b"]);
    let chosen0 = choose_with(pure(0.1f64), pats());
    assert_eq!(vals(&chosen0, Time::zero(), one()), vec!["a"]);
    let method = pure(0.9f64).choose_with(pats());
    assert_eq!(vals(&method, Time::zero(), one()), vec!["b"]);
    let empty: Pattern<&str> = choose_with(pure(0.5f64), vec![]);
    assert!(q(&empty, Time::zero(), one()).is_empty());
    // choose2 (bipolar index).
    let c2 = pure(1.0f64).choose2(pats());
    assert_eq!(vals(&c2, Time::zero(), one()), vec!["b"]);

    // degradeByWith(pattern signal).
    let pat = fastcat(vec![pure("a"), pure("b")]);
    let with = pure(0.9f64);
    assert_eq!(
        vals(&pat.degrade_by_with(&with, 0.5), Time::zero(), one()),
        vec!["a", "b"]
    );
    assert!(q(&pat.degrade_by_with(&with, 0.95), Time::zero(), one()).is_empty());
    assert_eq!(
        vals(
            &silverwave_core::degrade_by_with(&pat, &with, 0.5),
            Time::zero(),
            one()
        ),
        vec!["a", "b"]
    );
    // degradeByWithFn: keep haps whose onset function exceeds threshold.
    let kept = pat.degrade_by_with_fn(
        |t: Time| {
            if t < Rational::new(1, 2).unwrap() {
                1.0
            } else {
                0.0
            }
        },
        0.5,
    );
    assert_eq!(vals(&kept, Time::zero(), one()), vec!["a"]);

    // Seeded degrade extremes + complementarity.
    let all = vals(&pat.degrade_by_seeded(0.0, 42), Time::zero(), one());
    assert_eq!(all, vec!["a", "b"]);
    assert!(q(&pat.degrade_by_seeded(1.0, 42), Time::zero(), one()).is_empty());
    let kept_n = q(&pat.degrade_by_seeded(0.5, 42), Time::zero(), one()).len();
    let dropped_n = q(&pat.undegrade_by_seeded(0.5, 42), Time::zero(), one()).len();
    assert_eq!(
        kept_n + dropped_n,
        2,
        "seeded degrade/undegrade are complementary"
    );
}

#[test]
fn seeding_remaps_rand_draws() {
    let seg = |seed_v: u64, salt: bool| {
        let base_pat = silverwave_core::rand().segment(Time::from_integer(8));
        let seeded = if salt {
            base_pat.with_seed(seed_v)
        } else {
            base_pat.seed(seed_v)
        };
        vals(&seeded, Time::zero(), one())
    };
    let s1 = seg(1, false);
    let s2 = seg(2, false);
    assert_ne!(s1, s2, "different seeds draw differently");
    assert_eq!(s1, seg(1, false), "same seed repeats");
    // with_seed(salt) re-keys: salt 1 from default seed 0 differs from unseeded.
    let unseeded = vals(
        &silverwave_core::rand().segment(Time::from_integer(8)),
        Time::zero(),
        one(),
    );
    assert_ne!(seg(1, true), unseeded);
    // with_seed_fn(+1) from session seed 0 equals seed(1).
    let via_fn = vals(
        &silverwave_core::rand()
            .segment(Time::from_integer(8))
            .with_seed_fn(|old| old + 1),
        Time::zero(),
        one(),
    );
    assert_eq!(via_fn, s1);
    assert_eq!(
        vals(
            &with_seed_fn(&silverwave_core::rand(), |_| 5).segment(Time::from_integer(8)),
            Time::zero(),
            one()
        ),
        seg(5, false)
    );
    assert_eq!(
        vals(
            &seed(&silverwave_core::rand(), 5).segment(Time::from_integer(8)),
            Time::zero(),
            one()
        ),
        seg(5, false)
    );
}

#[test]
fn randrun_permutation_per_cycle() {
    let pat = randrun(4);
    let c0 = vals(&pat, Time::zero(), one());
    let mut sorted = c0.clone();
    sorted.sort();
    assert_eq!(sorted, vec![0, 1, 2, 3], "cycle 0 is a permutation of 0..n");
    assert_eq!(c0, vals(&pat, Time::zero(), one()));
    let c1 = vals(&pat, one(), two());
    let mut sorted1 = c1.clone();
    sorted1.sort();
    assert_eq!(sorted1, vec![0, 1, 2, 3]);
    assert!(q(&randrun(0), Time::zero(), one()).is_empty());
    assert_eq!(vals(&randrun(1), Time::zero(), two()), vec![0, 0]);
}

#[test]
fn arp_modes_and_indices() {
    // Direct order helper.
    assert_eq!(arp_mode_order("up", 4, Time::zero(), 0), vec![0, 1, 2, 3]);
    assert_eq!(arp_mode_order("down", 4, Time::zero(), 0), vec![3, 2, 1, 0]);
    assert_eq!(arp_mode_order(" UP ", 3, Time::zero(), 0), vec![0, 1, 2]);
    assert_eq!(arp_mode_order("bogus", 3, Time::zero(), 0), vec![0, 1, 2]);
    assert_eq!(
        arp_mode_order("updown", 4, Time::zero(), 0),
        vec![0, 1, 2, 3, 2, 1]
    );
    assert_eq!(
        arp_mode_order("downup", 4, Time::zero(), 0),
        vec![3, 2, 1, 0, 1, 2]
    );
    assert_eq!(
        arp_mode_order("converge", 5, Time::zero(), 0),
        vec![0, 4, 1, 3, 2]
    );
    assert_eq!(
        arp_mode_order("diverge", 5, Time::zero(), 0),
        vec![2, 1, 3, 0, 4]
    );
    assert_eq!(
        arp_mode_order("diverge", 4, Time::zero(), 0),
        vec![1, 0, 2, 3]
    );
    assert_eq!(arp_mode_order("firstlast", 4, Time::zero(), 0), vec![0, 3]);
    assert_eq!(
        arp_mode_order("invert", 4, Time::zero(), 0),
        vec![1, 2, 3, 0]
    );
    assert!(arp_mode_order("up", 0, Time::zero(), 0).is_empty());
    let r = arp_mode_order("rand", 5, Time::zero(), 3);
    let mut rs = r.clone();
    rs.sort();
    assert_eq!(rs, vec![0, 1, 2, 3, 4]);
    assert_eq!(r, arp_mode_order("rand", 5, Time::zero(), 3));

    let chord = pure(Value::List(vec![
        Value::Note(silverwave_core::NoteValue::Midi(60.0)),
        Value::Note(silverwave_core::NoteValue::Midi(64.0)),
        Value::Note(silverwave_core::NoteValue::Midi(67.0)),
    ]));
    let midis = |pat: &Pattern<Value>| -> Vec<f64> {
        vals(pat, Time::zero(), one())
            .into_iter()
            .map(|v| v.as_f64().unwrap_or(f64::NAN))
            .collect()
    };
    assert_eq!(
        midis(&arp(&chord, &pure("up".to_string()))),
        vec![60.0, 64.0, 67.0]
    );
    assert_eq!(
        midis(&arp(&chord, &pure("down".to_string()))),
        vec![67.0, 64.0, 60.0]
    );
    assert_eq!(
        midis(&arp(&chord, &pure("updown".to_string()))),
        vec![60.0, 64.0, 67.0, 64.0]
    );
    assert_eq!(
        midis(&arp(&chord, &pure("converge".to_string()))),
        vec![60.0, 67.0, 64.0]
    );
    assert_eq!(
        midis(&arp(&chord, &pure("diverge".to_string()))),
        vec![64.0, 60.0, 67.0]
    );
    assert_eq!(
        midis(&arp(&chord, &pure("firstlast".to_string()))),
        vec![60.0, 67.0]
    );
    assert_eq!(
        midis(&arp(&chord, &pure("invert".to_string()))),
        vec![64.0, 67.0, 60.0]
    );
    assert_eq!(
        midis(&chord.arp(&pure("up".to_string()))),
        vec![60.0, 64.0, 67.0]
    );
    let rand_midis = midis(&arp(&chord, &pure("rand".to_string())));
    let mut sorted = rand_midis.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(sorted, vec![60.0, 64.0, 67.0]);
    assert_eq!(rand_midis, midis(&arp(&chord, &pure("rand".to_string()))));

    // Reference index-pattern arp.
    let idx = fastcat(vec![pure(0i64), pure(2), pure(1)]);
    assert_eq!(midis(&arp_indices(&chord, &idx)), vec![60.0, 67.0, 64.0]);
    assert_eq!(midis(&chord.arp_indices(&idx)), vec![60.0, 67.0, 64.0]);
    // Non-list chord passes through.
    let scalar = pure(Value::Int(5));
    assert_eq!(
        vals(&arp(&scalar, &pure("up".to_string())), Time::zero(), one()),
        vec![Value::Int(5)]
    );
    // Empty list is silence.
    let empty = pure(Value::List(vec![]));
    assert!(q(&arp(&empty, &pure("up".to_string())), Time::zero(), one()).is_empty());
}

#[test]
fn bite_zoom_slice_and_bite_keys() {
    let pat = fastcat(vec![pure(0i64), pure(2), pure(4), pure(6)]);
    assert_eq!(
        vals(&pat.bite(4, &pure(3i64)), Time::zero(), one()),
        vec![6]
    );
    let idx = fastcat(vec![pure(3i64), pure(2)]);
    assert_eq!(vals(&pat.bite(4, &idx), Time::zero(), one()), vec![6, 4]);
    assert_eq!(
        vals(
            &silverwave_core::bite(&pat, 4, &pure(0i64)),
            Time::zero(),
            one()
        ),
        vec![0]
    );
    assert!(q(&pat.bite(0, &pure(0i64)), Time::zero(), one()).is_empty());

    // ControlPattern begin/end slice keys.
    let bited = s("bd").bite_keys(0.25, 0.5);
    let h = &q(&bited, Time::zero(), one())[0];
    assert_eq!(h.value.get("begin"), Some(&Value::Float(0.25)));
    assert_eq!(h.value.get("end"), Some(&Value::Float(0.5)));
    assert_eq!(h.value.get("s"), Some(&Value::String("bd".to_string())));
    // Bounds clamp into [0, 1].
    let clamped = s("bd").bite_keys(-1.0, 2.0);
    let h = &q(&clamped, Time::zero(), one())[0];
    assert_eq!(h.value.get("begin"), Some(&Value::Float(0.0)));
    assert_eq!(h.value.get("end"), Some(&Value::Float(1.0)));
}

#[test]
fn brak_odd_cycles_chopped() {
    let pat = fastcat(vec![pure(1i64), pure(2), pure(3), pure(4)]);
    let braked = pat.brak_generic();
    let haps = q(&braked, Time::zero(), two());
    let mut sorted = haps.clone();
    sorted.sort_by_key(|h| h.part.begin);
    let values: Vec<i64> = sorted.iter().map(|h| h.value).collect();
    assert_eq!(values, vec![1, 2, 3, 4, 1, 2, 3, 4]);
    // Cycle 0 is untouched (first onset at 0); cycle 1 begins at 1.25.
    assert_eq!(sorted[0].part.begin, Time::zero());
    assert_eq!(
        sorted[4].part.begin,
        Time::from_integer(1) + Rational::new(1, 4).unwrap()
    );
    assert_eq!(vals(&brak(&pat), Time::zero(), two()).len(), 8);
    // Control-typed braking agrees on structure.
    let ctrl = brak(&s("bd"));
    assert_eq!(q(&ctrl, Time::zero(), two()).len(), 2);
}

#[test]
fn revv_whole_pattern_reverse() {
    let pat = slowcat(vec![pure("a"), pure("b")]);
    assert_eq!(vals(&pat.revv(), Time::zero(), two()), vec!["b", "a"]);
    assert_eq!(vals(&revv(&pat), Time::zero(), two()), vec!["b", "a"]);
}

#[test]
fn morph_crossfade_and_rhythm_morph() {
    // morph(a, b, 2): cycle 0 pure a; cycle 1 exactly one of a/b.
    let m = morph(&pure("a"), &pure("b"), two());
    let haps = q(&m, Time::zero(), two());
    assert_eq!(haps.len(), 2);
    assert_eq!(haps[0].value, "a");
    assert!(
        haps[1].value == "a" || haps[1].value == "b",
        "{:?}",
        haps[1].value
    );
    // morph_rhythm endpoints and midpoint.
    let at0 = vals(
        &morph_rhythm(
            &[true, false, true, false],
            &[true, true, false, false],
            0.0,
        ),
        Time::zero(),
        one(),
    );
    assert_eq!(at0, vec![true, true]);
    let mid = q(
        &morph_rhythm(
            &[true, false, true, false],
            &[true, true, false, false],
            0.5,
        ),
        Time::zero(),
        one(),
    );
    assert_eq!(mid.len(), 2);
    assert_eq!(mid[1].part.begin, Rational::new(3, 8).unwrap());
    let at1 = q(
        &morph_rhythm(
            &[true, false, true, false],
            &[true, true, false, false],
            1.0,
        ),
        Time::zero(),
        one(),
    );
    assert_eq!(at1[1].part.begin, Rational::new(1, 4).unwrap());
    assert!(q(&morph_rhythm(&[], &[true], 0.5), Time::zero(), one()).is_empty());
}

#[test]
fn last_of_some_cycles_split_at() {
    let pat = fastcat(vec![pure("a"), pure("b")]);
    let revd = pat.last_of(2, |p: &Pattern<&str>| p.rev());
    // rev emits haps in source order with mirrored parts; sort by part.
    assert_eq!(
        sorted_vals(&revd, Time::zero(), Time::from_integer(3)),
        vec!["a", "b", "b", "a", "a", "b"]
    );
    assert_eq!(
        sorted_vals(
            &silverwave_core::last_of(&pat, 2, |p: &Pattern<&str>| p.rev()),
            Time::zero(),
            Time::from_integer(2)
        ),
        vec!["a", "b", "b", "a"]
    );
    // n <= 1 always applies f.
    assert_eq!(
        sorted_vals(
            &pat.last_of(1, |p: &Pattern<&str>| p.rev()),
            Time::zero(),
            one()
        ),
        vec!["b", "a"]
    );
    // first_of == every.
    assert_eq!(
        vals(
            &pat.first_of(2, |p: &Pattern<&str>| p.rev()),
            Time::zero(),
            two()
        ),
        vals(
            &pat.every(2, |p: &Pattern<&str>| p.rev()),
            Time::zero(),
            two()
        )
    );

    // some_cycles extremes.
    let never = pat.some_cycles_by(0.0, |p: &Pattern<&str>| p.rev());
    assert_eq!(vals(&never, Time::zero(), two()), vec!["a", "b", "a", "b"]);
    let always = pat.some_cycles_by(1.0, |p: &Pattern<&str>| p.rev());
    assert_eq!(
        sorted_vals(&always, Time::zero(), two()),
        vec!["b", "a", "b", "a"]
    );
    let half = pat.some_cycles(|p: &Pattern<&str>| p.fmap(|_| "x"));
    let a = vals(&half, Time::zero(), two());
    assert_eq!(a.len(), 4);
    assert!(
        a.iter().all(|v| *v == "a" || *v == "b" || *v == "x"),
        "{a:?}"
    );
    assert_eq!(a, vals(&half, Time::zero(), two()));

    // split_at over Value lists and Vec lists.
    let plist = pure(Value::List(vec![
        Value::Int(1),
        Value::Int(2),
        Value::Int(3),
    ]));
    let (first, rest) = plist.split_at(1);
    assert_eq!(
        vals(&first, Time::zero(), one()),
        vec![Value::List(vec![Value::Int(1)])]
    );
    assert_eq!(
        vals(&rest, Time::zero(), one()),
        vec![Value::List(vec![Value::Int(2), Value::Int(3)])]
    );
    let (l, r) = split_at_value(
        2,
        &Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
    );
    assert_eq!(l, Value::List(vec![Value::Int(1), Value::Int(2)]));
    assert_eq!(r, Value::List(vec![Value::Int(3)]));
    assert_eq!(split_at_list(1, &[10, 20, 30]), (vec![10], vec![20, 30]));
    let vpat = pure(vec![1i64, 2, 3]);
    let (va, vb) = vpat.split_at(5);
    assert_eq!(vals(&va, Time::zero(), one()), vec![vec![1, 2, 3]]);
    assert_eq!(vals(&vb, Time::zero(), one()), vec![vec![]]);
}

#[test]
fn keep_keepif_when_key_object_ops() {
    let mut m_note = ControlMap::new();
    m_note.insert("note".to_string(), Value::String("c".to_string()));
    let mut m_other = ControlMap::new();
    m_other.insert("s".to_string(), Value::String("bd".to_string()));
    let pat = fastcat(vec![pure(m_note.clone()), pure(m_other)]);

    // keep: self keys win, missing keys filled from other.
    let mut m_fill = ControlMap::new();
    m_fill.insert("note".to_string(), Value::String("e".to_string()));
    m_fill.insert("s".to_string(), Value::String("piano".to_string()));
    let kept = pat.keep(&pure(m_fill));
    let haps = q(&kept, Time::zero(), one());
    assert_eq!(
        haps[0].value.get("note"),
        Some(&Value::String("c".to_string()))
    );
    assert_eq!(
        haps[0].value.get("s"),
        Some(&Value::String("piano".to_string()))
    );

    // keepif (generic mask reading).
    let ab = fastcat(vec![pure("a"), pure("b")]);
    let cond = fastcat(vec![pure(true), pure(false)]);
    assert_eq!(vals(&ab.keepif(&cond), Time::zero(), one()), vec!["a"]);

    // when_key: transform only haps carrying the key.
    let transformed = pat.when_key("note", |p: &Pattern<ControlMap>| {
        p.fmap(|m| {
            let mut out = m.clone();
            out.insert("x".to_string(), Value::Int(1));
            out
        })
    });
    let haps = q(&transformed, Time::zero(), one());
    assert_eq!(haps[0].value.get("x"), Some(&Value::Int(1)));
    assert!(!haps[1].value.contains_key("x"));

    // object_map / union_with_obj (scalar + pattern forms).
    let mut gain_map = ControlMap::new();
    gain_map.insert("gain".to_string(), Value::Float(2.0));
    let gpat = pure(gain_map);
    let mapped = gpat.object_map(|k, v| {
        if k == "gain" {
            Value::Float(v.as_f64().unwrap_or(0.0) + 1.0)
        } else {
            v.clone()
        }
    });
    assert_eq!(
        q(&mapped, Time::zero(), one())[0].value.get("gain"),
        Some(&Value::Float(3.0))
    );

    let mut a_map = ControlMap::new();
    a_map.insert("gain".to_string(), Value::Int(1));
    a_map.insert("pan".to_string(), Value::Int(0));
    let mut b_map = ControlMap::new();
    b_map.insert("gain".to_string(), Value::Int(10));
    b_map.insert("s".to_string(), Value::String("bd".to_string()));
    let merged = union_with_obj(&a_map, &b_map, Value::add_numeric);
    assert_eq!(merged.get("gain"), Some(&Value::Int(11)));
    assert_eq!(merged.get("pan"), Some(&Value::Int(0)));
    assert_eq!(merged.get("s"), Some(&Value::String("bd".to_string())));
    let pmerged = pure(a_map).union_with_obj(&pure(b_map.clone()), Value::add_numeric);
    assert_eq!(
        q(&pmerged, Time::zero(), one())[0].value.get("gain"),
        Some(&Value::Int(11))
    );
    // Scalar object_map.
    let om = object_map(&gain_map_from(), |k, v| {
        let _ = k;
        v.clone()
    });
    assert_eq!(om.get("gain"), Some(&Value::Float(2.0)));
}

fn gain_map_from() -> ControlMap {
    let mut m = ControlMap::new();
    m.insert("gain".to_string(), Value::Float(2.0));
    m
}

#[test]
fn squeeze_and_pr() {
    let pats = || {
        vec![
            fastcat(vec![pure("a"), pure("b")]),
            fastcat(vec![pure("c"), pure("d")]),
        ]
    };
    assert_eq!(
        vals(&squeeze(&pure(1i64), pats()), Time::zero(), one()),
        vec!["c", "d"]
    );
    let idx = fastcat(vec![pure(0i64), pure(1)]);
    assert_eq!(
        vals(&squeeze(&idx.clone(), pats()), Time::zero(), one()),
        vec!["a", "b", "c", "d"]
    );
    assert_eq!(
        vals(&idx.squeeze(pats()), Time::zero(), one()),
        vec!["a", "b", "c", "d"]
    );
    // Index wraps modulo len after rounding.
    assert_eq!(
        vals(&squeeze(&pure(2i64), pats()), Time::zero(), one()),
        vec!["a", "b"]
    );
    let empty: Pattern<&str> = squeeze(&pure(0i64), vec![]);
    assert!(q(&empty, Time::zero(), one()).is_empty());

    // pr == stack (polyrhythm).
    let layered = pr(vec![pure(1i64), pure(2)]);
    assert_eq!(sorted_vals(&layered, Time::zero(), one()), vec![1, 2]);
}

#[test]
fn stepwise_contract_extend_replicate_repeat() {
    let pat = fastcat(vec![pure(1i64), pure(2), pure(3), pure(4)]);
    // contract is the exact inverse of expand (slow).
    let round_trip = pat.expand(two()).contract(two());
    assert_eq!(
        q(&round_trip, Time::zero(), two()),
        q(&pat, Time::zero(), two())
    );
    // extend(2) plays the pattern twice per cycle.
    assert_eq!(
        vals(
            &fastcat(vec![pure(1i64), pure(2)]).extend(two()),
            Time::zero(),
            one()
        ),
        vec![1, 2, 1, 2]
    );
    // repeat_cycles holds each source cycle n times.
    let alt = slowcat(vec![pure(1i64), pure(2)]);
    assert_eq!(
        vals(&alt.repeat_cycles(2), Time::zero(), Time::from_integer(4)),
        vec![1, 1, 2, 2]
    );
    assert_eq!(vals(&alt.repeat_cycles(1), Time::zero(), two()), vec![1, 2]);
    // replicate repeats the *source cycle's content* before advancing.
    let varying = slowcat(vec![
        fastcat(vec![pure("a"), pure("b")]),
        fastcat(vec![pure("c"), pure("d")]),
    ]);
    // extend = fast: the whole timeline speeds up (source cycles are not
    // replayed); replicate below is the per-source-cycle replay.
    assert_eq!(
        vals(&varying.extend(two()), Time::zero(), two()),
        vec!["a", "b", "c", "d", "a", "b", "c", "d"]
    );
    // replicate repeats each source cycle twice (fast over the repeated
    // timeline): abab | cdcd | abab | cdcd over four cycles.
    assert_eq!(
        vals(
            &varying.replicate(two()),
            Time::zero(),
            Time::from_integer(4)
        ),
        vec![
            "a", "b", "a", "b", "c", "d", "c", "d", "a", "b", "a", "b", "c", "d", "c", "d"
        ]
    );
    assert!(q(&varying.replicate(Time::zero()), Time::zero(), one()).is_empty());
}

#[test]
fn stepwise_stack_alignment_and_stepalt() {
    let abcd = fastcat(vec![pure(1i64), pure(2), pure(3), pure(4)]);
    let nine = pure(9i64);
    // Left: nine occupies the first quarter.
    let left = stack_left(vec![abcd.clone(), nine.clone()]);
    assert_eq!(sorted_vals(&left, Time::zero(), one()), vec![1, 9, 2, 3, 4]);
    // Right: nine occupies the last quarter.
    assert_eq!(
        sorted_vals(
            &stack_right(vec![abcd.clone(), nine.clone()]),
            Time::zero(),
            one()
        ),
        vec![1, 2, 3, 4, 9]
    );
    // Centre: nine centred (begins at 3/8).
    let centred = sorted_vals(
        &stack_center(vec![abcd.clone(), nine.clone()]),
        Time::zero(),
        one(),
    );
    assert_eq!(centred, vec![1, 2, 9, 3, 4]);
    assert_eq!(
        stacked_nine_begin(&stack_centre(vec![abcd.clone(), nine.clone()])),
        Rational::new(3, 8).unwrap()
    );
    // Repeat: nine paced to 4 steps.
    assert_eq!(
        sorted_vals(
            &stack_repeat(vec![abcd.clone(), nine.clone()]),
            Time::zero(),
            one()
        ),
        vec![1, 9, 2, 9, 3, 9, 4, 9]
    );
    // stack_by names.
    assert_eq!(
        q(
            &stack_by("left", vec![abcd.clone(), nine.clone()]),
            Time::zero(),
            one()
        ),
        q(
            &stack_left(vec![abcd.clone(), nine.clone()]),
            Time::zero(),
            one()
        )
    );
    assert_eq!(
        sorted_vals(
            &stack_by("expand", vec![abcd.clone(), nine.clone()]),
            Time::zero(),
            one()
        ),
        vec![1, 9, 2, 3, 4]
    );
    assert_eq!(
        sorted_vals(
            &stack_by("bogus", vec![abcd.clone(), nine.clone()]),
            Time::zero(),
            one()
        ),
        vec![1, 9, 2, 3, 4]
    );
    // Single-pattern and empty inputs.
    assert_eq!(
        vals(&stack_left(vec![pure(7i64)]), Time::zero(), one()),
        vec![7]
    );
    let none: Pattern<i64> = stack_left(vec![]);
    assert!(q(&none, Time::zero(), one()).is_empty());

    // pm == polymeter: both patterns paced to the first pattern's step count.
    let pmmed = pm(vec![fastcat(vec![pure(1i64), pure(2)]), pure(9i64)]);
    // Stable sort by part: ties keep stack order (first pattern's hap first).
    assert_eq!(sorted_vals(&pmmed, Time::zero(), one()), vec![1, 9, 2, 9]);

    // stepalt rotates alternatives group-major over lcm cycles, stepcat-ed.
    let alt = stepalt(vec![vec![pure(1i64), pure(2)], vec![pure(3i64)]]);
    assert_eq!(vals(&alt, Time::zero(), one()), vec![1, 3, 2, 3]);
    let empty_alt: Pattern<i64> = stepalt(vec![]);
    assert!(q(&empty_alt, Time::zero(), one()).is_empty());

    // Explicit-weight stepcat: weights 1 and 3 put the second pattern at 1/4.
    let weighted = stepcat_weighted(vec![
        (Time::one(), pure(1i64)),
        (Time::from_integer(3), pure(2i64)),
    ]);
    let haps = q(&weighted, Time::zero(), one());
    assert_eq!(haps.len(), 2);
    assert_eq!(haps[1].part.begin, Rational::new(1, 4).unwrap());

    // gap is silence.
    let g: Pattern<i64> = silverwave_core::gap(Time::from_integer(3));
    assert!(q(&g, Time::zero(), one()).is_empty());
}

fn stacked_nine_begin(pat: &Pattern<i64>) -> Time {
    q(pat, Time::zero(), one())
        .into_iter()
        .find(|h| h.value == 9)
        .map(|h| h.part.begin)
        .unwrap_or(Time::zero())
}

#[test]
fn stepwise_stepearly_steplate_and_grow_shrink() {
    let pat = fastcat(vec![pure("a"), pure("b"), pure("c"), pure("d")]);
    // Reference code: stepearly(t) = late(t/steps), steplate(t) = early(t/steps).
    // late(+1 step) brings the previous cycle's last event to the front.
    assert_eq!(
        vals(&pat.stepearly(Time::one()), Time::zero(), one()),
        vec!["d", "a", "b", "c"]
    );
    assert_eq!(
        vals(&pat.steplate(Time::one()), Time::zero(), one()),
        vec!["b", "c", "d", "a"]
    );

    // shrink(1): suffixes abcd | bcd | cd | d stepcatted by their step counts.
    assert_eq!(
        vals(&pat.shrink(Time::one()), Time::zero(), one()),
        vec!["a", "b", "c", "d", "b", "c", "d", "c", "d", "d"]
    );
    // grow(1): prefixes a | ab | abc | abcd.
    assert_eq!(
        vals(&pat.grow(Time::one()), Time::zero(), one()),
        vec!["a", "a", "b", "a", "b", "c", "a", "b", "c", "d"]
    );
    // shrinklist lengths: 4 ranges for a 4-step pattern at amount 1.
    assert_eq!(pat.shrinklist(Time::one()).len(), 4);
    assert_eq!(pat.growlist(Time::one()).len(), 4);
    // Zero amount is the identity list.
    assert_eq!(pat.shrinklist(Time::zero()).len(), 1);
    // Negative shrink drops from the end: first range is the full pattern.
    let neg = pat.shrinklist(-Time::one());
    assert_eq!(vals(&neg[0], Time::zero(), one()), vec!["a", "b", "c", "d"]);
    assert_eq!(vals(&neg[3], Time::zero(), one()), vec!["a"]);
}

#[test]
fn step_bind_poly_bind_and_ply_variants() {
    let pat = fastcat(vec![pure(1i64), pure(2)]);
    let bound = pat.step_bind(|v| from_list(vec![*v, *v + 10]));
    assert_eq!(vals(&bound, Time::zero(), one()), vec![1, 11, 2, 12]);
    assert_eq!(
        vals(
            &step_bind(&pat, |v| from_list(vec![*v, *v + 10])),
            Time::zero(),
            one()
        ),
        vec![1, 11, 2, 12]
    );
    // poly_bind: outer structure (outer_join) with inner patterns extended
    // by the outer/inner step ratio (1 here for pure inners).
    let poly = pat.poly_bind(|v| pure(*v * 10));
    assert_eq!(vals(&poly, Time::zero(), one()), vec![10, 20]);
    assert_eq!(
        vals(&poly_bind(&pat, |v| pure(*v * 10)), Time::zero(), one()),
        vec![10, 20]
    );

    // ply_with applies f then repeats each event.
    assert_eq!(
        vals(
            &pat.ply_with(two(), |p| p.fmap(|v| v + 100)),
            Time::zero(),
            one()
        ),
        vec![101, 101, 102, 102]
    );
    // ply_for_each maps repetition index into the value.
    assert_eq!(
        vals(
            &pat.ply_for_each(two(), |v, k| v + (k as i64) * 10),
            Time::zero(),
            one()
        ),
        vec![1, 11, 2, 12]
    );
}

#[test]
fn euclid_legato_holds_until_next_onset() {
    let x = pure("x");
    let legato = x.euclid_legato(3, 8);
    let haps = q(&legato, Time::zero(), one());
    assert_eq!(haps.len(), 3);
    assert!(haps.iter().all(|h| h.value == "x"));
    // Contiguous coverage of the cycle (no gaps).
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(haps[0].part.end, haps[1].part.begin);
    assert_eq!(haps[1].part.end, haps[2].part.begin);
    assert_eq!(haps[2].part.end, Time::one());
    // Segment lengths follow Bjorklund(3,8) = onsets at 0, 3, 6.
    assert_eq!(haps[0].part.end, Rational::new(3, 8).unwrap());
    assert_eq!(haps[2].part.begin, Rational::new(6, 8).unwrap());

    // Rotated legato: the late() shift wraps one segment from the previous
    // cycle into the query arc, giving 4 touching haps over [0, 1).
    let rot = x.euclid_legato_rot(3, 8, 1);
    assert_eq!(vals(&rot, Time::zero(), one()), vec!["x", "x", "x", "x"]);

    // euclid with negative steps delegates to legato.
    let neg = x.euclid(3, -8);
    assert_eq!(q(&neg, Time::zero(), one()).len(), 3);
    // Degenerate inputs are silence.
    assert!(q(&x.euclid_legato(0, 8), Time::zero(), one()).is_empty());
    assert!(q(&x.euclid_legato(3, 0), Time::zero(), one()).is_empty());
}

#[test]
fn tonal_helpers_round3() {
    assert_eq!(
        tokenize_note("c#4"),
        ("c".to_string(), "#".to_string(), Some(4))
    );
    assert_eq!(
        tokenize_note("eb"),
        ("e".to_string(), "b".to_string(), None)
    );
    assert_eq!(
        tokenize_note("c-1"),
        ("c".to_string(), "".to_string(), Some(-1))
    );
    assert_eq!(tokenize_note("h4"), ("".to_string(), "".to_string(), None));
    assert!(is_note("c#4"));
    assert!(is_note("c-1"));
    assert!(!is_note("h4"));
    assert!(!is_note("bd"));
    assert!(is_note_with_octave("c#4"));
    assert_eq!(get_accidentals_offset("##b"), 1);
    assert_eq!(get_accidentals_offset("ssff"), 0);
    assert_eq!(get_accidentals_offset(""), 0);

    assert_eq!(sol2note(60, "letters"), "C4");
    assert_eq!(sol2note(61, "letters"), "Db4");
    assert_eq!(sol2note(60, "solfeggio"), "Do4");
    assert_eq!(sol2note(69, "letters"), "A4");
    assert_eq!(midi_to_note(60.0), "c4");
    assert_eq!(midi2note(61.0), "Db4");
    assert_eq!(midi2note(60.0), "C4");

    assert_eq!(get_sound_index(2.6, 3), 0);
    assert_eq!(get_sound_index(-1.0, 4), 3);
    assert_eq!(get_sound_index(5.0, 0), 0);

    assert_eq!(value_to_midi(&Value::Int(60)), Some(60.0));
    assert_eq!(value_to_midi(&Value::String("c4".to_string())), Some(60.0));
    assert_eq!(value_to_midi(&Value::String("eb4".to_string())), Some(63.0));
    assert_eq!(
        value_to_midi(&Value::Note(silverwave_core::NoteValue::Midi(69.0))),
        Some(69.0)
    );
    assert_eq!(value_to_midi(&Value::Null), None);
    let mut freq_map = ControlMap::new();
    freq_map.insert("freq".to_string(), Value::Float(440.0));
    let m = silverwave_core::control_value_to_midi(&freq_map).unwrap();
    assert!((m - 69.0).abs() < 1e-9, "{m}");

    assert!((get_freq(&Value::Int(69)).unwrap() - 440.0).abs() < 1e-9);
    assert!(
        (get_frequency(&Value::String("c4".to_string())).unwrap() - midi_to_freq(60.0)).abs()
            < 1e-9
    );
    assert!(
        (get_frequency(&Value::Note(silverwave_core::NoteValue::Name(
            "a4".to_string()
        )))
        .unwrap()
            - 440.0)
            .abs()
            < 1e-6
    );
    assert_eq!(
        silverwave_core::get_frequency_control(&freq_map),
        Some(440.0)
    );
    assert_eq!(get_freq(&Value::Null), None);

    let playable = get_playable_note_value(&Value::Int(60)).unwrap();
    assert!((playable.as_f64().unwrap() - midi_to_freq(60.0)).abs() < 1e-9);
    assert_eq!(
        get_playable_note_value(&Value::String("c4".to_string())),
        Some(Value::String("c4".to_string()))
    );
    assert_eq!(get_playable_note_value(&Value::Null), None);

    // Value predicates.
    assert!(Value::String("c#4".to_string()).is_note());
    assert!(Value::String("c#4".to_string()).is_note_with_octave());
    assert!(!Value::String("bd".to_string()).is_note());
    assert!(is_fraction_value(&Value::Rational(Time::new_const(1, 2))));
    assert!(!is_fraction_value(&Value::Int(1)));
    assert!(is_pattern(&pure(1i64)));
}

#[test]
fn scalar_list_and_parse_helpers() {
    assert_eq!(list_range(2, 5), vec![2, 3, 4, 5]);
    assert!(list_range(5, 2).is_empty());
    assert_eq!(pairs_list(&[1, 2, 3]), vec![(1, 2), (2, 3)]);
    assert!(pairs_list(&[1]).is_empty());
    assert_eq!(uniq_vec(&[3, 1, 3, 2, 1]), vec![3, 1, 2]);
    assert_eq!(uniq_sort_vec(&[3, 1, 3, 2, 1]), vec![1, 2, 3]);
    assert_eq!(uniq_sort_r_vec(&[3, 1, 3, 2, 1]), vec![3, 2, 1]);

    assert_eq!(parse_numeral_str("3.5"), Some(3.5));
    assert_eq!(parse_numeral_str("c4"), Some(60.0));
    assert_eq!(parse_numeral_str("xyz"), None);
    assert_eq!(parse_numeral_value(&Value::Int(7)), Some(7.0));
    assert_eq!(
        parse_numeral_value(&Value::String("a4".to_string())),
        Some(69.0)
    );
    assert_eq!(parse_numeral_value(&Value::Null), None);
}

#[test]
fn pattern_filter_constant_reify_uniq() {
    let pat = fastcat(vec![pure(1i64), pure(2), pure(3), pure(4)]);
    assert_eq!(
        vals(&pat.filter(|v| v % 2 == 0), Time::zero(), one()),
        vec![2, 4]
    );

    let c = constant(7i64);
    let haps = q(&c, Time::zero(), two());
    assert_eq!(haps.len(), 2);
    assert!(haps.iter().all(|h| h.value == 7 && h.whole.is_none()));
    assert_eq!(
        q(&c, Time::zero(), two()),
        q(&steady(7i64), Time::zero(), two())
    );

    assert_eq!(vals(&reify(3i64), Time::zero(), two()), vec![3, 3]);
    assert_eq!(
        q(&reify(3i64), Time::zero(), two()),
        q(&pure(3i64), Time::zero(), two())
    );

    let dup = fastcat(vec![pure(1i64), pure(2), pure(1), pure(3), pure(2)]);
    assert_eq!(vals(&dup.uniq(), Time::zero(), one()), vec![1, 2, 3]);
    assert_eq!(vals(&dup.uniqsort(), Time::zero(), one()), vec![1, 2, 3]);
    assert_eq!(vals(&dup.uniqsortr(), Time::zero(), one()), vec![3, 2, 1]);
}

#[test]
fn base64_and_url_hash_codecs() {
    assert_eq!(unicode_to_base64("hello"), "aGVsbG8=");
    assert_eq!(unicode_to_base64(""), "");
    assert_eq!(base64_to_unicode("aGVsbG8="), Some("hello".to_string()));
    assert_eq!(base64_to_unicode("aGVsbG8"), Some("hello".to_string()));
    assert_eq!(base64_to_unicode(""), Some(String::new()));
    assert_eq!(base64_to_unicode("!!!"), None);

    let unicode = "héllo wörld";
    assert_eq!(
        base64_to_unicode(&unicode_to_base64(unicode)),
        Some(unicode.to_string())
    );
    let emoji = "music 🎵";
    assert_eq!(
        base64_to_unicode(&unicode_to_base64(emoji)),
        Some(emoji.to_string())
    );

    // code2hash percent-encodes the padding `=`; hash2code inverts it.
    assert_eq!(code2hash("hello"), "aGVsbG8%3D");
    assert_eq!(hash2code("aGVsbG8%3D"), Some("hello".to_string()));
    assert_eq!(hash2code(&code2hash(unicode)), Some(unicode.to_string()));
    assert_eq!(hash2code("%zz"), None);
}

#[test]
fn timecat_and_slowcat_prime_baseline() {
    // Sanity: primitives the new combinators build on still behave.
    let tc = timecat(vec![
        (Time::one(), pure(1i64)),
        (Time::from_integer(3), pure(2i64)),
    ]);
    assert_eq!(vals(&tc, Time::zero(), one()), vec![1, 2]);
    let scp = slowcat_prime(vec![pure(1i64), pure(2)]);
    assert_eq!(vals(&scp, Time::zero(), two()), vec![1, 2]);
}

#[test]
fn bypass_seconds_per_wchoose_cycles_rotate() {
    use silverwave_core::{bypass, rotate, seconds_per, seconds_per_cps, wchoose_cycles};

    // bypass: truthy on -> silence, falsy -> passthrough.
    assert!(
        bypass(true, pure(1i64))
            .query_arc(Time::zero(), one())
            .is_empty()
    );
    assert_eq!(
        vals(&bypass(false, pure(1i64)), Time::zero(), one()),
        vec![1]
    );

    // seconds_per = cycles_per (cps=1); seconds_per_cps divides by cps.
    let sp = seconds_per();
    let haps = sp.query_arc(Time::zero(), one());
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, one());
    let spc = seconds_per_cps(2.0);
    let haps = spc.query_arc(Time::zero(), one());
    assert_eq!(haps[0].value.to_f64(), 0.5);
    let zero = seconds_per_cps(0.0);
    assert_eq!(zero.query_arc(Time::zero(), one())[0].value, Time::zero());

    // wchoose_cycles: deterministic per cycle, weights respected (zero excluded).
    let p = wchoose_cycles(vec![("a", 1.0), ("never", 0.0), ("b", 1.0)]);
    let c0 = vals(&p, Time::zero(), one());
    let c1 = vals(&p, one(), two());
    assert_eq!(c0, vals(&p, Time::zero(), one()));
    assert!(c0.iter().all(|v| *v != "never"));
    assert!(!c0.is_empty() && !c1.is_empty());
    assert!(
        wchoose_cycles::<i32>(vec![])
            .query_arc(Time::zero(), one())
            .is_empty()
    );

    // rotate: Euclidean left/right wrap, empty safe.
    let mut v = vec![1, 2, 3];
    rotate(&mut v, 1);
    assert_eq!(v, vec![2, 3, 1]);
    rotate(&mut v, -1);
    assert_eq!(v, vec![1, 2, 3]);
    let mut empty: Vec<i32> = vec![];
    rotate(&mut empty, 5);
}
