//! Coverage close-out suite for `silverwave-core` round-2 gaps.
//!
//! Targets the DA-uncovered groups in
//! `crates/silverwave-core/src/combinators.rs` (pick family free forms,
//! `pickmod_out`/`pickmod_reset`/`inhabitmod` methods, empty `pick_f`/
//! `pickmod_f` arms, free `pick_f`/`pickmod_f`, `defragment_haps` merge,
//! `rot_l` zero fraction and wrapped tail piece, `press_by_pat`) and in
//! `crates/silverwave-core/src/signals.rs` (`brand_by_pat`, empty
//! `randcat`, `choose_in_with` free + method, `binary_n_bool`,
//! `binary_nl` non-positive width, `binary_l_pat`/`binary_nl_pat`,
//! `per`/`perx` including the zero-duration arm via a direct
//! `Pattern::query` on a zero-length `State` span).
//!
//! The `signals.rs` `bits_vec` non-positive-width arm (both public
//! callers guard before calling it) and the combinators.rs
//! `push_rot_piece` defensive arms (an `intersection` result carrying
//! `Some` always has positive duration, and with the guard
//! `w.end <= cyc + 1` and `f` in `[0, 1)` the `we > cyc + 1` alternative
//! cannot occur) were provably dead and have been removed, so they are
//! not exercised here.

#![forbid(unsafe_code)]

extern crate alloc;

type PatFn = fn(&Pattern<i64>) -> Pattern<i64>;

use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    Hap, Pattern, PatternFunctor, Rational, State, Time, TimeExt, TimeSpan, binary_l_pat,
    binary_n_bool, binary_nl, binary_nl_pat, brand_by_pat, choose_in_with, fastcat, per, perx,
    pick_f as pick_f_free, pick_indexed, pick_out, pick_reset, pick_restart, pickmod,
    pickmod_f as pickmod_f_free, pickmod_indexed, pickmod_out, pickmod_reset, pickmod_restart,
    pure, randcat, stack,
};

fn q<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<Hap<T>> {
    pat.query_arc(begin, end)
}

fn vals<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<T> {
    q(pat, begin, end).into_iter().map(|h| h.value).collect()
}

fn sorted_haps<T: Clone + 'static>(pat: &Pattern<T>, begin: Time, end: Time) -> Vec<Hap<T>> {
    let mut haps = q(pat, begin, end);
    haps.sort_by_key(|h| h.part.begin);
    haps
}

fn t(num: i64, den: i64) -> Time {
    Rational::new(num, den).unwrap()
}

fn pats_1234() -> Vec<Pattern<i64>> {
    vec![
        fastcat(vec![pure(1), pure(2), pure(3), pure(4)]),
        fastcat(vec![pure(10), pure(20), pure(30), pure(40)]),
    ]
}

fn pats_two() -> Vec<Pattern<i64>> {
    vec![fastcat(vec![pure(1), pure(2)]), pure(9)]
}

// ---------------------------------------------------------------------------
// combinators.rs: pick_impl empty arm (line 179 in the round-2 report)
// ---------------------------------------------------------------------------

#[test]
fn pick_impl_empty_patterns_is_silence_for_every_variant() {
    let idx = pure(0i64);
    assert!(
        q(
            &pick_indexed::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pickmod::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pick_out::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pickmod_out::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pick_reset::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pickmod_reset::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pick_restart::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pickmod_restart::<i64>(idx.clone(), vec![]),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    // Method spellings share the same empty guard.
    assert!(q(&idx.pick::<i64>(vec![]), Time::zero(), Time::one()).is_empty());
    assert!(q(&idx.pickmod::<i64>(vec![]), Time::zero(), Time::one()).is_empty());
    assert!(q(&idx.pickmod_out::<i64>(vec![]), Time::zero(), Time::one()).is_empty());
    let empty: Pattern<i64> = pick_indexed(idx, vec![]);
    assert!(q(&empty, Time::zero(), Time::from_integer(3)).is_empty());
}

// ---------------------------------------------------------------------------
// combinators.rs: free pickmod_indexed / pick_out / pickmod_out
// ---------------------------------------------------------------------------

#[test]
fn pickmod_indexed_free_form_wraps_indices() {
    let idx_big = fastcat(vec![pure(0i64), pure(1), pure(2), pure(3)]);
    assert_eq!(
        vals(
            &pickmod_indexed(idx_big, pats_1234()),
            Time::zero(),
            Time::one()
        ),
        vec![1, 20, 3, 40],
        "free pickmod_indexed wraps like pickmod"
    );
    assert_eq!(
        vals(
            &pickmod_indexed(pure(-1i64), pats_1234()),
            Time::zero(),
            Time::one()
        ),
        vec![10, 20, 30, 40]
    );
}

#[test]
fn pick_out_free_form_keeps_index_structure() {
    let idx = fastcat(vec![pure(0i64), pure(1)]);
    let pats = || vec![pure(7i64), pure(9)];
    let haps = q(&pick_out(idx.clone(), pats()), Time::zero(), Time::one());
    assert_eq!(haps.iter().map(|h| h.value).collect::<Vec<_>>(), vec![7, 9]);
    assert_eq!(
        haps[0].part,
        TimeSpan {
            begin: Time::zero(),
            end: t(1, 2)
        },
        "outer join: part is the selecting event"
    );

    // pickmodOut (free): index 2 wraps to pattern 0, -1 wraps to the last.
    assert_eq!(
        vals(&pickmod_out(pure(2i64), pats()), Time::zero(), Time::one()),
        vec![7]
    );
    assert_eq!(
        vals(&pickmod_out(pure(-1i64), pats()), Time::zero(), Time::one()),
        vec![9]
    );
    // pickmodOut (method): halves select patterns 0 then 1 (3 % 2, 4 % 2 with
    // the second index wrapping back to pattern 0 for a 2-entry list is
    // covered by the pure-index asserts; here both halves stay in range).
    assert_eq!(
        vals(
            &fastcat(vec![pure(2i64), pure(3)]).pickmod_out(pats()),
            Time::zero(),
            Time::one()
        ),
        vec![7, 9]
    );
}

// ---------------------------------------------------------------------------
// combinators.rs: free pick_reset / pickmod_reset / pick_restart /
// pickmod_restart, method pickmod_reset
// ---------------------------------------------------------------------------

#[test]
fn pick_reset_restart_free_forms_and_wrapping_methods() {
    assert_eq!(
        vals(
            &pick_reset(pure(0i64), pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![1, 2]
    );
    assert_eq!(
        vals(
            &pickmod_reset(pure(2i64), pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![1, 2],
        "pickmodReset wraps index 2 onto pattern 0"
    );
    assert_eq!(
        vals(
            &pick_restart(pure(0i64), pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![1, 2]
    );
    assert_eq!(
        vals(
            &pickmod_restart(pure(3i64), pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![9],
        "pickmodRestart wraps index 3 onto pattern 1"
    );
    assert_eq!(
        vals(
            &pure(2i64).pickmod_reset(pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![1, 2],
        "method pickmod_reset wraps"
    );
    assert_eq!(
        vals(
            &pickmod_reset(pure(-1i64), pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![9]
    );
}

// ---------------------------------------------------------------------------
// combinators.rs: method inhabitmod (squeeze pick, wrapping)
// ---------------------------------------------------------------------------

#[test]
fn inhabitmod_method_wraps_the_squeeze_pick() {
    assert_eq!(
        vals(
            &pure(2i64).inhabitmod(pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![1, 2],
        "inhabitmod wraps index 2 onto pattern 0, squeezed into the cycle"
    );
    assert_eq!(
        vals(
            &pure(3i64).inhabitmod(pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![9]
    );
    assert_eq!(
        vals(
            &pure(-1i64).inhabitmod(pats_two()),
            Time::zero(),
            Time::one()
        ),
        vec![9],
        "negative index wraps euclidically to the last pattern"
    );
}

// ---------------------------------------------------------------------------
// combinators.rs: pick_f / pickmod_f empty arms + free forms
// ---------------------------------------------------------------------------

#[test]
fn pick_f_and_pickmod_f_empty_and_free_forms() {
    let base = fastcat(vec![pure(1i64), pure(2)]);
    let empty_funcs: Vec<PatFn> = vec![];
    assert!(
        q(
            &pure(0i64).pick_f(empty_funcs.clone(), &base),
            Time::zero(),
            Time::one()
        )
        .is_empty(),
        "method pick_f with no funcs is silence"
    );
    assert!(
        q(
            &pure(0i64).pickmod_f(empty_funcs, &base),
            Time::zero(),
            Time::one()
        )
        .is_empty(),
        "method pickmod_f with no funcs is silence"
    );

    let mk_funcs = || {
        vec![|p: &Pattern<i64>| p.clone(), |p: &Pattern<i64>| {
            p.fmap(|&v| v + 100)
        }]
    };
    let idx2 = fastcat(vec![pure(0i64), pure(1)]);
    assert_eq!(
        vals(
            &pick_f_free(idx2, mk_funcs(), &base),
            Time::zero(),
            Time::one()
        ),
        vec![1, 102],
        "free pick_f delegates to the method form"
    );
    assert_eq!(
        vals(
            &pickmod_f_free(pure(5i64), mk_funcs(), &pure(7i64)),
            Time::zero(),
            Time::one()
        ),
        vec![107],
        "free pickmod_f wraps index 5 % 2 == 1"
    );
    // Free forms with empty funcs also silence through the delegation.
    let no_funcs: Vec<PatFn> = vec![];
    assert!(
        q(
            &pick_f_free(pure(0i64), no_funcs.clone(), &base),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    assert!(
        q(
            &pickmod_f_free(pure(0i64), no_funcs, &base),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
}

// ---------------------------------------------------------------------------
// combinators.rs: press_by_pat
// ---------------------------------------------------------------------------

#[test]
fn press_by_pat_matches_press_by_for_constant_and_silences_at_one() {
    let pat = fastcat(vec![pure("a"), pure("b"), pure("c"), pure("d")]);
    let via_pat = sorted_haps(&pat.press_by_pat(pure(t(1, 2))), Time::zero(), Time::one());
    let direct = sorted_haps(&pat.press_by(t(1, 2)), Time::zero(), Time::one());
    assert_eq!(via_pat, direct, "press_by_pat(pure(1/2)) == press_by(1/2)");
    assert_eq!(via_pat[0].part.begin, t(1, 8));

    // Patterned 0 is the identity displacement.
    assert_eq!(
        sorted_haps(
            &pat.press_by_pat(pure(Time::zero())),
            Time::zero(),
            Time::one()
        ),
        sorted_haps(&pat, Time::zero(), Time::one())
    );
    // Patterned >= 1 silences every event (press_by guard).
    assert!(
        q(
            &pat.press_by_pat(pure(Time::one())),
            Time::zero(),
            Time::one()
        )
        .is_empty()
    );
    // A two-step displacement pattern: first half identity, second half
    // pressed by 1/2 within the second half's events.
    let two_step = pat.press_by_pat(fastcat(vec![pure(Time::zero()), pure(t(1, 2))]));
    let haps = sorted_haps(&two_step, Time::zero(), Time::one());
    assert_eq!(haps.len(), 4);
    assert_eq!(haps[0].value, "a");
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(haps[2].value, "c");
    assert_eq!(
        haps[2].part.begin,
        t(5, 8),
        "c pressed into the final half of its step"
    );
}

// ---------------------------------------------------------------------------
// combinators.rs: rot_l zero fraction, wrapped tail piece
// ---------------------------------------------------------------------------

#[test]
fn rot_l_zero_fraction_is_identity() {
    let pat = fastcat(vec![pure("a"), pure("b")]);
    let original = q(&pat, Time::zero(), Time::one());
    assert_eq!(
        q(&pat.rot_l(Time::zero()), Time::zero(), Time::one()),
        original
    );
    assert_eq!(
        q(&pat.rot_l(Time::one()), Time::zero(), Time::one()),
        original
    );
    assert_eq!(
        q(&pat.rot_r(Time::zero()), Time::zero(), Time::one()),
        original
    );
    assert_eq!(
        q(&pat.rot_r(Time::from_integer(2)), Time::zero(), Time::one()),
        original,
        "whole-cycle rotations reduce to the zero fraction"
    );
}

#[test]
fn rot_l_wrapped_event_splits_into_head_and_tail_pieces() {
    // Hap "a" spans [0, 1/2); rotL by 1/4 wraps its head to [3/4, 1) and
    // leaves a tail piece at the cycle start [0, 1/4).
    let pat = fastcat(vec![pure("a"), pure("b")]);
    let haps = sorted_haps(&pat.rot_l(t(1, 4)), Time::zero(), Time::one());
    assert_eq!(
        haps.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec!["a", "b", "a"]
    );
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(
        haps[0].part.end,
        t(1, 4),
        "tail piece stays at the cycle start"
    );
    assert_eq!(haps[1].part.begin, t(1, 4));
    assert_eq!(haps[1].part.end, t(3, 4));
    assert_eq!(
        haps[2].part.begin,
        t(3, 4),
        "head piece wraps to the cycle end"
    );
    assert_eq!(haps[2].part.end, Time::one());

    // Four steps rotated by 1/2: the first hap's shifted end is still
    // negative, so no tail piece is emitted for it (sorted order rotates).
    let four = fastcat(vec![pure("a"), pure("b"), pure("c"), pure("d")]);
    let haps4 = sorted_haps(&four.rot_l(t(1, 2)), Time::zero(), Time::one());
    assert_eq!(
        haps4.iter().map(|h| h.value).collect::<Vec<_>>(),
        vec!["c", "d", "a", "b"]
    );
    assert_eq!(haps4.len(), 4);
}

#[test]
fn defragment_merges_three_touching_equal_haps_and_drops_whole() {
    let pat = fastcat(vec![pure(1), pure(1), pure(1), pure(2)]);
    let haps = q(&pat.defragment_haps(), Time::zero(), Time::one());
    assert_eq!(haps.len(), 2);
    assert_eq!(haps[0].value, 1);
    assert_eq!(haps[0].part.begin, Time::zero());
    assert_eq!(haps[0].part.end, t(3, 4));
    assert_eq!(
        haps[0].whole, None,
        "merged pieces had distinct wholes, so the merged whole is dropped"
    );
    assert_eq!(haps[1].value, 2);

    // Equal but non-touching values are not merged.
    let disjoint = fastcat(vec![pure(1), pure(2), pure(1)]);
    assert_eq!(
        q(&disjoint.defragment_haps(), Time::zero(), Time::one()).len(),
        3
    );
    // Stacked identical pure haps share a whole and overlap (not touching),
    // so defragment keeps both.
    let stacked = stack(vec![pure(5i64), pure(5)]);
    assert_eq!(
        q(&stacked.defragment_haps(), Time::zero(), Time::one()).len(),
        2
    );
}

// ---------------------------------------------------------------------------
// signals.rs: brand_by_pat
// ---------------------------------------------------------------------------

#[test]
fn brand_by_pat_selects_brand_by_per_probability_event() {
    assert_eq!(
        vals(
            &brand_by_pat(pure(1.0f64)),
            Time::zero(),
            Time::from_integer(2)
        ),
        vec![true, true],
        "probability 1 is all-true"
    );
    assert_eq!(
        vals(
            &brand_by_pat(pure(0.0f64)),
            Time::zero(),
            Time::from_integer(2)
        ),
        vec![false, false],
        "probability 0 is all-false"
    );
    // Scalar IntoPattern spelling.
    assert_eq!(
        vals(&brand_by_pat(1.0f64), Time::zero(), Time::one()),
        vec![true]
    );
    // Deterministic at 0.5 and held per selecting event.
    let half = brand_by_pat(pure(0.5f64));
    let a = vals(&half, Time::zero(), Time::from_integer(4));
    let b = vals(&half, Time::zero(), Time::from_integer(4));
    assert_eq!(a, b);
    assert_eq!(a.len(), 4);
    // Two-step probability pattern: first half always true, second always false.
    let stepped = brand_by_pat(fastcat(vec![pure(1.0f64), pure(0.0f64)]));
    assert_eq!(vals(&stepped, Time::zero(), Time::one()), vec![true, false]);
}

// ---------------------------------------------------------------------------
// signals.rs: randcat empty arm
// ---------------------------------------------------------------------------

#[test]
fn randcat_empty_input_is_silence() {
    let empty: Pattern<i64> = randcat(vec![]);
    assert!(q(&empty, Time::zero(), Time::from_integer(4)).is_empty());
    // Single candidate always wins.
    assert_eq!(
        vals(
            &randcat(vec![pure(3i64)]),
            Time::zero(),
            Time::from_integer(3)
        ),
        vec![3, 3, 3]
    );
}

// ---------------------------------------------------------------------------
// signals.rs: choose_in_with free + method, clamping, empty arm
// ---------------------------------------------------------------------------

#[test]
fn choose_in_with_clamps_scales_and_empty_is_silence() {
    let pats = || vec![pure(10i64), pure(20), pure(30)];
    assert_eq!(
        vals(
            &choose_in_with(pure(0.0f64), pats()),
            Time::zero(),
            Time::one()
        ),
        vec![10]
    );
    assert_eq!(
        vals(
            &choose_in_with(pure(0.5f64), pats()),
            Time::zero(),
            Time::one()
        ),
        vec![20],
        "floor(0.5 * 3) == 1"
    );
    assert_eq!(
        vals(
            &choose_in_with(pure(1.0f64), pats()),
            Time::zero(),
            Time::one()
        ),
        vec![30],
        "index 1.0 scales past the end and clamps to the last pattern"
    );
    assert_eq!(
        vals(
            &choose_in_with(pure(-4.0f64), pats()),
            Time::zero(),
            Time::one()
        ),
        vec![10],
        "negative index clamps to 0"
    );
    assert_eq!(
        vals(
            &choose_in_with(pure(9.0f64), pats()),
            Time::zero(),
            Time::one()
        ),
        vec![30]
    );
    // Stepped index pattern selects per half-cycle.
    assert_eq!(
        vals(
            &choose_in_with(fastcat(vec![pure(0.0f64), pure(1.0f64)]), pats()),
            Time::zero(),
            Time::one()
        ),
        vec![10, 30]
    );
    // Method form delegates to the free form.
    assert_eq!(
        vals(
            &pure(0.5f64).choose_in_with(pats()),
            Time::zero(),
            Time::one()
        ),
        vec![20]
    );
    assert_eq!(
        vals(
            &fastcat(vec![pure(0.0f64), pure(1.0f64)]).choose_in_with(pats()),
            Time::zero(),
            Time::one()
        ),
        vec![10, 30]
    );
    // Empty pattern list is silence in both spellings.
    let empty_free: Pattern<i64> = choose_in_with(pure(0.0f64), vec![]);
    assert!(q(&empty_free, Time::zero(), Time::one()).is_empty());
    let empty_method: Pattern<i64> = pure(0.0f64).choose_in_with(vec![]);
    assert!(q(&empty_method, Time::zero(), Time::one()).is_empty());
}

// ---------------------------------------------------------------------------
// signals.rs: binary_n_bool, binary_nl non-positive width,
// binary_l_pat, binary_nl_pat
// ---------------------------------------------------------------------------

#[test]
fn binary_bool_list_and_patterned_edges() {
    assert_eq!(
        vals(&binary_n_bool(5, 4), Time::zero(), Time::one()),
        vec![false, true, false, true]
    );
    assert_eq!(
        vals(&binary_n_bool(0, 3), Time::zero(), Time::one()),
        vec![false, false, false]
    );
    assert!(
        q(&binary_n_bool(5, 0), Time::zero(), Time::one()).is_empty(),
        "non-positive width is silence for the bool form too"
    );
    assert!(
        q(&binary_nl(5, 0), Time::zero(), Time::one()).is_empty(),
        "binary_nl with zero width is silence"
    );
    assert!(
        q(&binary_nl(5, -3), Time::zero(), Time::one()).is_empty(),
        "binary_nl with negative width is silence"
    );
    assert_eq!(
        vals(&binary_l_pat(pure(5i64)), Time::zero(), Time::one()),
        vec![vec![1, 0, 1]]
    );
    assert_eq!(
        vals(
            &binary_l_pat(fastcat(vec![pure(5i64), pure(8)])),
            Time::zero(),
            Time::one()
        ),
        vec![vec![1, 0, 1], vec![1, 0, 0, 0]],
        "each value squeezed into its half-cycle with its own width"
    );
    assert_eq!(
        vals(
            &binary_nl_pat(pure(5i64), pure(4)),
            Time::zero(),
            Time::one()
        ),
        vec![vec![0, 1, 0, 1]]
    );
    assert_eq!(
        vals(
            &binary_nl_pat(fastcat(vec![pure(5i64), pure(8)]), pure(2)),
            Time::zero(),
            Time::one()
        ),
        vec![vec![0, 1], vec![0, 0]],
        "low two bits of each value, squeezed per half-cycle"
    );
    assert!(
        q(
            &binary_nl_pat(pure(5i64), pure(0)),
            Time::zero(),
            Time::one()
        )
        .is_empty(),
        "patterned zero width squeezes silence"
    );
}

// ---------------------------------------------------------------------------
// signals.rs: per / perx normal durations and the zero-duration arm
// (reached through a direct Pattern::query on a zero-length State span,
// the public-API path query_arc cannot take: it returns empty for
// begin >= end without querying).
// ---------------------------------------------------------------------------

#[test]
fn per_and_perx_values_and_zero_duration_arm() {
    assert_eq!(vals(&perx(), Time::zero(), Time::one()), vec![1.0]);
    assert_eq!(vals(&perx(), Time::zero(), t(1, 2)), vec![2.0]);
    assert_eq!(vals(&perx(), Time::zero(), t(1, 4)), vec![3.0]);
    assert_eq!(
        vals(&per(), Time::zero(), t(1, 4)),
        vec![Time::from_integer(4)]
    );

    let zero_span = TimeSpan {
        begin: Time::zero(),
        end: Time::zero(),
    };
    let state = State::new(zero_span);
    let per_haps = per().query(&state);
    assert_eq!(per_haps.len(), 1);
    assert_eq!(per_haps[0].value, Time::zero(), "zero duration -> per is 0");
    assert_eq!(per_haps[0].whole, None);

    let perx_haps = perx().query(&state);
    assert_eq!(perx_haps.len(), 1);
    assert_eq!(perx_haps[0].value, 0.0, "zero duration -> perx is 0.0");

    // The same zero-span direct query at a non-zero instant behaves the same.
    let at_one = State::new(TimeSpan {
        begin: Time::one(),
        end: Time::one(),
    });
    assert_eq!(per().query(&at_one)[0].value, Time::zero());
    assert_eq!(perx().query(&at_one)[0].value, 0.0);
    // Sanity: cycle_pos exists on Time for the helpers above.
    let _ = t(1, 3).cycle_pos();
}
