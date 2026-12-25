//! Coverage close-out for `crates/silverwave-mini/src/transpiler.rs`
//! uncovered lines from `parity_coverage_round2.txt` (DA missed=127):
//! - `arg_usize` (333-335) via `stut`/`echo`/`striate`/`chop` valid+invalid args
//! - `apply_named_transform` palindrome/degrade/undegrade/default arms (368-371)
//! - `compress`/`zoom` valid+invalid (404-411), `swingBy` 2-arg/1-arg/invalid
//!   (414-418), `stut`/`echo` 3-arg/2-arg/invalid (420-437), `ribbon` (438-440)
//! - conditionals: `whenmod` (447-454), `sometimes`/`often`/`rarely`/
//!   `almostAlways`/`almostNever` (455-476), `chunk`/`off` (477-489),
//!   `superimpose`/`layer` (490-499), `inside`/`outside`/`within`
//!   (500-524), `jux`/`juxBy` (525-538)
//! - `euclid` invalid (546), `euclidRot` all arms (548-556),
//!   `euclidInv` valid+invalid (557-560)
//! - `early`/`late`/`iter`/`iterBack`/`segment` (460-464), `linger`/
//!   `swing`/`ply` (473-474, 480), `degrade`/`degradeBy`/`undegrade`
//!   chain arms (601-603), `step`/`expand`/`pace` (622-624)
//! - `scale` empty (573) and no-`n` falls through to the `note` lookup
//!   (583, 597-598) via String/Midi notes
//! - `hpf` valid alias (622), `bpf`/`bandf` valid+invalid (625-628),
//!   `resonance` valid+invalid (629-632), `vowel` empty (633-635)
//! - `groove()` empty args (665), `n` invalid (688),
//!   `note`/`freq`/`midinote` empty+valid (690-702), default arm (703)
//!
//! Round-3 dead-arm close-out: the `.n` setter now stores integral
//! values as `Value::Int` (non-integral / out-of-i64-range as `Float`),
//! so `.n(2).scale(...)` reaches the Int scale-degree arm and
//! `.n(2.5).scale(...)` reaches the Float arm. The former
//! `Value::Note(NoteValue::Name)` nearest-step arm was deleted: chain
//! setters only ever produce String `note` values (or Midi from a prior
//! `.scale`), both of which already fell through unchanged, and that
//! String-note fallthrough behavior is asserted below. Probe evidence:
//! `s("bd:2").scale("c:minor")` leaves `s="bd:2"` with no `n`/`note`
//! keys (asserted below).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use silverwave_core::{Time, Value};
use silverwave_mini::{FaultTolerantCompileResult, MiniStreamSession};

fn eval(script: &str) -> (MiniStreamSession, FaultTolerantCompileResult) {
    let mut session = MiniStreamSession::new();
    let res = session.eval_script(script);
    (session, res)
}

/// `s` values of haps with onsets in `[begin, end)`, sorted by onset.
fn s_sorted(session: &MiniStreamSession, begin: Time, end: Time) -> Vec<String> {
    let mut haps = session.combined_pattern().query_arc(begin, end);
    haps.sort_by_key(|h| h.part.begin);
    haps.iter()
        .filter_map(|h| match h.value.get("s") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn c0_s(session: &MiniStreamSession) -> Vec<String> {
    s_sorted(session, Time::zero(), Time::one())
}

fn first_maps(session: &MiniStreamSession) -> Vec<silverwave_core::ControlMap> {
    session
        .combined_pattern()
        .first_cycle()
        .into_iter()
        .map(|h| h.value)
        .collect()
}

fn begins_c0(session: &MiniStreamSession) -> Vec<f64> {
    let mut haps = session
        .combined_pattern()
        .query_arc(Time::zero(), Time::one());
    haps.sort_by_key(|h| h.part.begin);
    haps.iter().map(|h| h.part.begin.to_f64()).collect()
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn assert_begins(got: &[f64], want: &[f64], ctx: &str) {
    assert_eq!(got.len(), want.len(), "{ctx}: begins {got:?} vs {want:?}");
    for (g, w) in got.iter().zip(want.iter()) {
        assert!((g - w).abs() < 1e-9, "{ctx}: begins {got:?} vs {want:?}");
    }
}

fn assert_updated_empty_diag(res: &FaultTolerantCompileResult, ctx: &str) {
    assert!(
        res.diagnostics.is_empty(),
        "{ctx}: unexpected diagnostics {:?}",
        res.diagnostics
    );
    assert_eq!(res.updated_streams, vec!["d1".to_string()], "{ctx}");
}

fn gain_values(session: &MiniStreamSession) -> Vec<f64> {
    first_maps(session)
        .iter()
        .filter_map(|m| match m.get("gain") {
            Some(Value::Float(v)) => Some(*v),
            _ => None,
        })
        .collect()
}

fn assert_has_gain(session: &MiniStreamSession, want: f64, ctx: &str) {
    let gains = gain_values(session);
    assert!(
        gains.iter().any(|g| approx(*g, want)),
        "{ctx}: gains {gains:?} missing {want}"
    );
}

/// `s` values in `[begin, end)` with clamped boundary artefacts dropped
/// (shifted patterns emit a hap starting exactly at a boundary, clamped
/// by query clipping to a 1e-6-wide span; it carries no sounding
/// interval, unlike every real event asserted through this helper).
fn s_sorted_nonzero(session: &MiniStreamSession, begin: Time, end: Time) -> Vec<String> {
    let mut haps = session.combined_pattern().query_arc(begin, end);
    haps.sort_by_key(|h| h.part.begin);
    haps.iter()
        .filter(|h| h.part.duration().to_f64() > 1e-5)
        .filter_map(|h| match h.value.get("s") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn begins_nonzero(session: &MiniStreamSession, begin: Time, end: Time) -> Vec<f64> {
    let mut haps = session.combined_pattern().query_arc(begin, end);
    haps.sort_by_key(|h| h.part.begin);
    haps.iter()
        .filter(|h| h.part.duration().to_f64() > 1e-5)
        .map(|h| h.part.begin.to_f64())
        .collect()
}

fn cycle_s(session: &MiniStreamSession, cycle: i64) -> Vec<String> {
    let begin = Time::from_integer(cycle);
    s_sorted_nonzero(session, begin, begin + Time::one())
}

fn cycle_begins(session: &MiniStreamSession, cycle: i64) -> Vec<f64> {
    let begin = Time::from_integer(cycle);
    begins_nonzero(session, begin, begin + Time::one())
}

#[test]
fn cov_compress_and_zoom_valid_and_invalid() {
    // transpiler.rs 404-411: compress/zoom both-arms require two Time args.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").compress(0,0.5)");
    assert_updated_empty_diag(&res, "compress valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);
    let mut haps = session
        .combined_pattern()
        .query_arc(Time::zero(), Time::one());
    haps.sort_by_key(|h| h.part.begin);
    assert_eq!(haps.len(), 4);
    for hap in &haps {
        assert!(
            hap.part.end.to_f64() < 0.51,
            "compress(0,0.5) must squeeze into first half: {:?}",
            hap.part
        );
    }

    for script in [
        "d1: s(\"bd sd\").compress(0.5)",
        "d1: s(\"bd sd\").compress(xx,yy)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_eq!(c0_s(&session), vec!["bd", "sd"], "{script}");
    }

    let (session, res) = eval("d1: s(\"bd sd hh cp\").zoom(0,0.5)");
    assert_updated_empty_diag(&res, "zoom valid");
    // Zooming into [0,0.5) stretches bd/sd (and a sliver of hh at the
    // boundary) across cycle 0; cp falls outside the zoom window.
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh"]);
    let begins = begins_c0(&session);
    assert!(approx(begins[0], 0.0), "zoom begins {begins:?}");
    assert!(
        (begins[1] - 0.5).abs() < 0.01,
        "zoom sd onset near 0.5: {begins:?}"
    );

    for script in [
        "d1: s(\"bd sd\").zoom(0.5)",
        "d1: s(\"bd sd\").zoom(xx,0.5)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_eq!(c0_s(&session), vec!["bd", "sd"], "{script}");
    }
}

#[test]
fn cov_early_late_iter_segment_and_iterback() {
    // transpiler.rs 460-464: early/late shift by a quarter cycle; the
    // wrapping event lands at the end of the same cycle.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").early(0.25)");
    assert_updated_empty_diag(&res, "early valid");
    assert_eq!(cycle_s(&session, 0), vec!["sd", "hh", "cp", "bd"]);
    assert_begins(
        &cycle_begins(&session, 0),
        &[0.0, 0.25, 0.5, 0.75],
        "early(0.25)",
    );

    let (session, res) = eval("d1: s(\"bd sd hh cp\").early(xx)");
    assert_updated_empty_diag(&res, "early invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);

    let (session, res) = eval("d1: s(\"bd sd hh cp\").late(0.25)");
    assert_updated_empty_diag(&res, "late valid");
    assert_eq!(cycle_s(&session, 0), vec!["cp", "bd", "sd", "hh"]);
    assert_begins(
        &cycle_begins(&session, 0),
        &[0.0, 0.25, 0.5, 0.75],
        "late(0.25)",
    );

    let (session, res) = eval("d1: s(\"bd sd hh cp\").late(xx)");
    assert_updated_empty_diag(&res, "late invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);

    // iter(n) rotates the start by 1/n of a cycle per cycle: with n=2
    // odd cycle is the half-cycle rotation (reversed order at this grid).
    let (session, res) = eval("d1: s(\"bd sd\").iter(2)");
    assert_updated_empty_diag(&res, "iter valid");
    assert_eq!(cycle_s(&session, 0), vec!["bd", "sd"]);
    assert_eq!(cycle_s(&session, 1), vec!["sd", "bd"]);
    assert_eq!(cycle_s(&session, 2), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").iter(4)");
    assert_updated_empty_diag(&res, "iter(4)");
    assert_eq!(cycle_s(&session, 1), vec!["bd", "sd", "bd"]);
    assert_begins(
        &cycle_begins(&session, 1),
        &[1.0, 1.25, 1.75],
        "iter(4) cycle 1",
    );

    for script in ["d1: s(\"bd sd\").iter(xx)", "d1: s(\"bd sd\").iterBack(xx)"] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_eq!(cycle_s(&session, 0), vec!["bd", "sd"], "{script}");
        assert_eq!(cycle_s(&session, 1), vec!["bd", "sd"], "{script}");
    }
    // A valid zero is not the invalid fallback: core iter/iterBack
    // silence the pattern for n <= 0.
    for script in ["d1: s(\"bd sd\").iter(0)", "d1: s(\"bd sd\").iterBack(0)"] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert!(cycle_s(&session, 0).is_empty(), "{script}");
    }

    // iterBack(2) coincides with iter(2) (half-cycle), but iterBack(4)
    // rotates the other way: cycle 1 is sd/bd/sd where iter(4) is
    // bd/sd/bd at the same onsets.
    let (session, res) = eval("d1: s(\"bd sd\").iterBack(2)");
    assert_updated_empty_diag(&res, "iterBack valid");
    assert_eq!(cycle_s(&session, 0), vec!["bd", "sd"]);
    assert_eq!(cycle_s(&session, 1), vec!["sd", "bd"]);

    let (session, res) = eval("d1: s(\"bd sd\").iterBack(4)");
    assert_updated_empty_diag(&res, "iterBack(4)");
    assert_eq!(cycle_s(&session, 1), vec!["sd", "bd", "sd"]);
    assert_begins(
        &cycle_begins(&session, 1),
        &[1.0, 1.25, 1.75],
        "iterBack(4) cycle 1",
    );

    // segment(n) samples the pattern at the midpoint of each of n
    // subdivisions: segment(2) over four sounds lands on sd and cp.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").segment(2)");
    assert_updated_empty_diag(&res, "segment valid");
    assert_eq!(c0_s(&session), vec!["sd", "cp"]);
    assert_begins(&begins_c0(&session), &[0.0, 0.5], "segment(2)");

    let (session, res) = eval("d1: s(\"bd sd hh cp\").segment(4)");
    assert_updated_empty_diag(&res, "segment(4)");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);

    let (session, res) = eval("d1: s(\"bd sd\").segment(xx)");
    assert_updated_empty_diag(&res, "segment invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").segment(0)");
    assert_updated_empty_diag(&res, "segment(0)");
    assert!(c0_s(&session).is_empty());
}

#[test]
fn cov_linger_swing_and_ply() {
    // transpiler.rs 473: linger(f) loops the first fraction of the
    // cycle: linger(0.5) repeats bd/sd twice, linger(0.25) repeats bd.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").linger(0.5)");
    assert_updated_empty_diag(&res, "linger valid");
    assert_eq!(cycle_s(&session, 0), vec!["bd", "sd", "bd", "sd"]);
    assert_begins(
        &cycle_begins(&session, 0),
        &[0.0, 0.25, 0.5, 0.75],
        "linger(0.5)",
    );

    let (session, res) = eval("d1: s(\"bd sd hh cp\").linger(0.25)");
    assert_updated_empty_diag(&res, "linger(0.25)");
    assert_eq!(cycle_s(&session, 0), vec!["bd", "bd", "bd", "bd"]);

    let (session, res) = eval("d1: s(\"bd sd\").linger(xx)");
    assert_updated_empty_diag(&res, "linger invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").linger(0)");
    assert_updated_empty_diag(&res, "linger(0)");
    assert!(cycle_s(&session, 0).is_empty());

    // transpiler.rs 474: swing(n) is swing_by(1/3, n) -- odd
    // subdivisions delayed by step * (1/3) / 2.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").swing(2)");
    assert_updated_empty_diag(&res, "swing valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);
    assert_begins(
        &begins_c0(&session),
        &[0.0, 0.25, 7.0 / 12.0, 5.0 / 6.0],
        "swing(2)",
    );

    let (session, res) = eval("d1: s(\"bd sd hh cp\").swing(4)");
    assert_updated_empty_diag(&res, "swing(4)");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);
    assert_begins(
        &begins_c0(&session),
        &[0.0, 7.0 / 24.0, 0.5, 19.0 / 24.0],
        "swing(4)",
    );

    let (session, res) = eval("d1: s(\"bd sd\").swing(xx)");
    assert_updated_empty_diag(&res, "swing invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);
    assert_begins(&begins_c0(&session), &[0.0, 0.5], "swing invalid");

    // transpiler.rs 480: ply(n) repeats each event n times in place.
    let (session, res) = eval("d1: s(\"bd sd\").ply(2)");
    assert_updated_empty_diag(&res, "ply valid");
    assert_eq!(c0_s(&session), vec!["bd", "bd", "sd", "sd"]);
    assert_begins(&begins_c0(&session), &[0.0, 0.25, 0.5, 0.75], "ply(2)");

    let (session, res) = eval("d1: s(\"bd sd\").ply(3)");
    assert_updated_empty_diag(&res, "ply(3)");
    assert_eq!(c0_s(&session), vec!["bd", "bd", "bd", "sd", "sd", "sd"]);
    assert_begins(
        &begins_c0(&session),
        &[0.0, 1.0 / 6.0, 1.0 / 3.0, 0.5, 2.0 / 3.0, 5.0 / 6.0],
        "ply(3)",
    );

    let (session, res) = eval("d1: s(\"bd sd\").ply(xx)");
    assert_updated_empty_diag(&res, "ply invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").ply(0)");
    assert_updated_empty_diag(&res, "ply(0)");
    assert!(c0_s(&session).is_empty());
}

#[test]
fn cov_degrade_family_chain_arms() {
    // transpiler.rs 601-603: direct .degrade()/.degradeBy(p)/
    // .undegrade() chain arms (the every(n, degrade) named-transform
    // route is covered in cov_named_transform_arms_via_every). The
    // deterministic per-onset hash keeps hh/cp in cycle 0 at p=0.5.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").degrade()");
    assert_updated_empty_diag(&res, "degrade valid");
    assert_eq!(c0_s(&session), vec!["hh", "cp"]);

    let (session, res) = eval("d1: s(\"bd sd hh cp\").degradeBy(0.5)");
    assert_updated_empty_diag(&res, "degradeBy(0.5)");
    assert_eq!(c0_s(&session), vec!["hh", "cp"]);

    let (session, res) = eval("d1: s(\"bd sd hh cp\").degradeBy(0)");
    assert_updated_empty_diag(&res, "degradeBy(0)");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);

    let (session, res) = eval("d1: s(\"bd sd hh cp\").degradeBy(1)");
    assert_updated_empty_diag(&res, "degradeBy(1)");
    assert!(c0_s(&session).is_empty());

    let (session, res) = eval("d1: s(\"bd sd hh cp\").degradeBy(xx)");
    assert_updated_empty_diag(&res, "degradeBy invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "hh", "cp"]);

    // undegrade() keeps exactly the complement degrade() dropped.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").undegrade()");
    assert_updated_empty_diag(&res, "undegrade valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);
}

#[test]
fn cov_step_expand_pace_stepwise_chain_arms() {
    // transpiler.rs 622-624: step(n) speeds the pattern to n steps per
    // cycle relative to its intrinsic step count (2 for "bd sd").
    let (session, res) = eval("d1: s(\"bd sd\").step(4)");
    assert_updated_empty_diag(&res, "step valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "bd", "sd"]);
    assert_begins(&begins_c0(&session), &[0.0, 0.25, 0.5, 0.75], "step(4)");

    let (session, res) = eval("d1: s(\"bd sd\").step(2)");
    assert_updated_empty_diag(&res, "step(2)");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").step(1)");
    assert_updated_empty_diag(&res, "step(1)");
    assert_eq!(c0_s(&session), vec!["bd"]);
    assert_eq!(cycle_s(&session, 1), vec!["sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").step(xx)");
    assert_updated_empty_diag(&res, "step invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").step(0)");
    assert_updated_empty_diag(&res, "step(0)");
    assert!(c0_s(&session).is_empty());

    // expand(f) is slow(f): expand(2) stretches each event over a
    // whole cycle, expand(0.5) plays the sequence twice per cycle.
    let (session, res) = eval("d1: s(\"bd sd\").expand(2)");
    assert_updated_empty_diag(&res, "expand valid");
    assert_eq!(c0_s(&session), vec!["bd"]);
    assert_eq!(cycle_s(&session, 1), vec!["sd"]);
    assert_eq!(cycle_s(&session, 2), vec!["bd"]);

    let (session, res) = eval("d1: s(\"bd sd\").expand(0.5)");
    assert_updated_empty_diag(&res, "expand(0.5)");
    assert_eq!(cycle_s(&session, 0), vec!["bd", "sd", "bd", "sd"]);
    assert_begins(
        &cycle_begins(&session, 0),
        &[0.0, 0.25, 0.5, 0.75],
        "expand(0.5)",
    );

    let (session, res) = eval("d1: s(\"bd sd\").expand(xx)");
    assert_updated_empty_diag(&res, "expand invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    // pace(n) is step(n): pace(4) over two intrinsic steps doubles
    // the rate; pace(2) over four intrinsic steps halves it.
    let (session, res) = eval("d1: s(\"bd sd\").pace(4)");
    assert_updated_empty_diag(&res, "pace valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd", "bd", "sd"]);
    assert_begins(&begins_c0(&session), &[0.0, 0.25, 0.5, 0.75], "pace(4)");

    let (session, res) = eval("d1: s(\"bd sd hh cp\").pace(2)");
    assert_updated_empty_diag(&res, "pace(2)");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);
    assert_eq!(cycle_s(&session, 1), vec!["hh", "cp"]);

    let (session, res) = eval("d1: s(\"bd sd\").pace(xx)");
    assert_updated_empty_diag(&res, "pace invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").pace(0)");
    assert_updated_empty_diag(&res, "pace(0)");
    assert!(c0_s(&session).is_empty());
}

#[test]
fn cov_swingby_ribbon_and_stut_echo() {
    // transpiler.rs 414-418: swingBy(off, n), swingBy(off) defaults n=2,
    // and the invalid-args fallthrough.
    for script in [
        "d1: s(\"bd sd hh cp\").swingBy(1,2)",
        "d1: s(\"bd sd hh cp\").swingBy(1)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_eq!(
            session.combined_pattern().first_cycle().len(),
            4,
            "{script}"
        );
        // Odd subdivisions (hh @ 1/2) are delayed by step*off/2 = 1/4.
        let mut haps = session
            .combined_pattern()
            .query_arc(Time::zero(), Time::one());
        haps.sort_by_key(|h| h.part.begin);
        let hh = haps
            .iter()
            .find(|h| h.value.get("s") == Some(&Value::String("hh".to_string())))
            .expect("hh hap");
        assert!(
            (hh.part.begin.to_f64() - 0.75).abs() < 1e-6,
            "{script}: hh begin {}",
            hh.part.begin.to_f64()
        );
    }
    let (session, res) = eval("d1: s(\"bd sd\").swingBy(xx,2)");
    assert_updated_empty_diag(&res, "swingBy invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    // transpiler.rs 438-440: ribbon(n) valid + invalid. With an
    // every(2,rev) prefix the ribbon effect is observable: cycle 2
    // replays the [0,2) block (reversed cycle 0) instead of the
    // un-reversed even cycle plain `every` would produce.
    let (session, res) = eval("d1: s(\"bd sd\").ribbon(2)");
    assert_updated_empty_diag(&res, "ribbon valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);
    let (session, res) = eval("d1: s(\"bd sd hh cp\").every(2,rev).ribbon(2)");
    assert_updated_empty_diag(&res, "ribbon over every");
    let c2 = s_sorted(&session, Time::from_integer(2), Time::from_integer(3));
    assert_eq!(
        c2,
        vec!["cp", "hh", "sd", "bd"],
        "ribbon cycle 2 replays cycle 0"
    );
    let (session, res) = eval("d1: s(\"bd sd\").ribbon(xx)");
    assert_updated_empty_diag(&res, "ribbon invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    // transpiler.rs 420-437 (+ arg_usize 333-335): stut/echo parse
    // (n, time[, feedback]); omitted feedback defaults to 0.8.
    let (session, res) = eval("d1: s(\"bd\").stut(3,0.25)");
    assert_updated_empty_diag(&res, "stut 2-arg");
    for want in [1.0, 0.8, 0.64] {
        assert_has_gain(&session, want, "stut default feedback");
    }
    let (session, res) = eval("d1: s(\"bd\").stut(3,0.25,0.5)");
    assert_updated_empty_diag(&res, "stut 3-arg");
    for want in [1.0, 0.5, 0.25] {
        assert_has_gain(&session, want, "stut feedback 0.5");
    }
    let (session, res) = eval("d1: s(\"bd\").stut(3,0.25,xx)");
    assert_updated_empty_diag(&res, "stut bad feedback defaults");
    assert_has_gain(&session, 0.8, "stut bad-feedback default");
    let (session, res) = eval("d1: s(\"bd\").stut(xx,0.25)");
    assert_updated_empty_diag(&res, "stut invalid");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 1);
    assert!(!maps[0].contains_key("gain"), "stut invalid: {maps:?}");

    for (script, mid, last) in [
        ("d1: s(\"bd\").echo(3,0.25)", 0.8, 0.64),
        ("d1: s(\"bd\").echo(3,0.25,0.5)", 0.5, 0.25),
        ("d1: s(\"bd\").echo(3,0.25,xx)", 0.8, 0.64),
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        for want in [1.0, mid, last] {
            assert_has_gain(&session, want, script);
        }
    }
    let (session, res) = eval("d1: s(\"bd\").echo(xx,0.25)");
    assert_updated_empty_diag(&res, "echo invalid");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 1);
    assert!(!maps[0].contains_key("gain"), "echo invalid: {maps:?}");

    // Slicing arms share arg_usize (565-569).
    let (session, res) = eval("d1: s(\"bd\").striate(2)");
    assert_updated_empty_diag(&res, "striate");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 2);
    assert!(
        maps.iter()
            .any(|m| m.get("begin") == Some(&Value::Float(0.0)))
    );
    assert!(
        maps.iter()
            .any(|m| m.get("begin") == Some(&Value::Float(0.5)))
    );
    let (session, res) = eval("d1: s(\"bd\").chop(2)");
    assert_updated_empty_diag(&res, "chop");
    assert_eq!(first_maps(&session).len(), 2);
    for script in [
        "d1: s(\"bd sd\").randslice(xx)",
        "d1: s(\"bd sd\").scramble(xx)",
        "d1: s(\"bd sd\").shuffle(xx)",
        "d1: s(\"bd sd\").striate(xx)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_eq!(c0_s(&session), vec!["bd", "sd"], "{script}");
    }
}

#[test]
fn cov_named_transform_arms_via_every() {
    // transpiler.rs 368-371: palindrome/degrade/undegrade/unknown names.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").every(2,palindrome)");
    assert_updated_empty_diag(&res, "every palindrome");
    assert_eq!(c0_s(&session), vec!["cp", "hh", "sd", "bd"]);
    let c1 = s_sorted(&session, Time::one(), Time::from_integer(2));
    assert_eq!(c1, vec!["bd", "sd", "hh", "cp"]);

    let (session, res) = eval("d1: s(\"bd sd hh cp\").every(1,degrade)");
    assert_updated_empty_diag(&res, "every degrade");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 2, "degrade keeps half the events: {maps:?}");
    let vals: Vec<String> = maps
        .iter()
        .filter_map(|m| match m.get("s") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(vals, vec!["hh".to_string(), "cp".to_string()]);

    let (session, res) = eval("d1: s(\"bd sd hh cp\").every(1,undegrade)");
    assert_updated_empty_diag(&res, "every undegrade");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 2);
    let mut vals: Vec<String> = maps
        .iter()
        .filter_map(|m| match m.get("s") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect();
    vals.sort();
    assert_eq!(vals, vec!["bd".to_string(), "sd".to_string()]);

    // Unknown named transform clones the pattern (371).
    let (session, res) = eval("d1: s(\"bd sd\").every(2,wiggly)");
    assert_updated_empty_diag(&res, "every unknown named");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);
    let c1 = s_sorted(&session, Time::one(), Time::from_integer(2));
    assert_eq!(c1, vec!["bd", "sd"]);
}

#[test]
fn cov_whenmod_and_stochastic_conditionals() {
    // transpiler.rs 447-476.
    let (session, res) = eval("d1: s(\"bd sd\").whenmod(2,1,rev)");
    assert_updated_empty_diag(&res, "whenmod valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);
    let c1 = s_sorted(&session, Time::one(), Time::from_integer(2));
    assert_eq!(c1, vec!["sd", "bd"]);

    for script in [
        "d1: s(\"bd sd\").whenmod(2,rev)",
        "d1: s(\"bd sd\").whenmod(xx,1,rev)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_eq!(c0_s(&session), vec!["bd", "sd"], "{script}");
        let c1 = s_sorted(&session, Time::one(), Time::from_integer(2));
        assert_eq!(c1, vec!["bd", "sd"], "{script}");
    }

    // sometimes/often/rarely/almostAlways/almostNever stack the kept
    // degrade subset with the transformed undegrade subset, so cycle 0
    // still carries each of the four sounds exactly once (deterministic
    // per-onset hash), regardless of which subset each sound fell into.
    for name in [
        "sometimes",
        "often",
        "rarely",
        "almostAlways",
        "almostNever",
    ] {
        let script = format!("d1: s(\"bd sd hh cp\").{name}(rev)");
        let (session, res) = eval(&script);
        assert_updated_empty_diag(&res, &script);
        let mut got = c0_s(&session);
        assert_eq!(got.len(), 4, "{script}: {got:?}");
        got.sort();
        assert_eq!(
            got,
            vec![
                "bd".to_string(),
                "cp".to_string(),
                "hh".to_string(),
                "sd".to_string()
            ],
            "{script}"
        );
    }
    // Stochastic conditional with an unknown named transform still runs
    // (default arm of apply_named_transform) and keeps all four sounds.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").sometimes(wiggly)");
    assert_updated_empty_diag(&res, "sometimes unknown named");
    assert_eq!(c0_s(&session).len(), 4);
}

#[test]
fn cov_chunk_off_superimpose_layer() {
    // transpiler.rs 477-499.
    let (session, res) = eval("d1: s(\"bd sd hh cp\").chunk(2,rev)");
    assert_updated_empty_diag(&res, "chunk valid");
    assert_eq!(c0_s(&session), vec!["cp", "hh", "hh", "cp"]);
    let (session, res) = eval("d1: s(\"bd sd\").chunk(xx,rev)");
    assert_updated_empty_diag(&res, "chunk invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").off(0.25,rev)");
    assert_updated_empty_diag(&res, "off valid");
    let got = c0_s(&session);
    assert!(
        got.len() >= 4,
        "off stacks original + shifted copy: {got:?}"
    );
    assert!(got.contains(&"bd".to_string()) && got.contains(&"sd".to_string()));
    let (session, res) = eval("d1: s(\"bd sd\").off(xx,rev)");
    assert_updated_empty_diag(&res, "off invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").superimpose(rev)");
    assert_updated_empty_diag(&res, "superimpose");
    let mut got = c0_s(&session);
    assert_eq!(got.len(), 4, "superimpose stacks both directions: {got:?}");
    got.sort();
    assert_eq!(
        got,
        vec![
            "bd".to_string(),
            "bd".to_string(),
            "sd".to_string(),
            "sd".to_string()
        ]
    );

    let (session, res) = eval("d1: s(\"bd sd\").layer(rev)");
    assert_updated_empty_diag(&res, "layer");
    assert_eq!(c0_s(&session), vec!["sd", "bd"]);
}

#[test]
fn cov_inside_outside_within_jux() {
    // transpiler.rs 500-538.
    let (session, res) = eval("d1: s(\"bd sd\").inside(2,rev)");
    assert_updated_empty_diag(&res, "inside valid");
    assert_eq!(c0_s(&session), vec!["sd", "bd"]);
    let (session, res) = eval("d1: s(\"bd sd\").inside(xx,rev)");
    assert_updated_empty_diag(&res, "inside invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").outside(2,rev)");
    assert_updated_empty_diag(&res, "outside valid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);
    let (session, res) = eval("d1: s(\"bd sd\").outside(xx,rev)");
    assert_updated_empty_diag(&res, "outside invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd hh cp\").within(0,0.5,rev)");
    assert_updated_empty_diag(&res, "within valid");
    let got = c0_s(&session);
    assert!(got.len() >= 4, "within(0,0.5,rev): {got:?}");
    assert_eq!(got[0], "cp", "within first half reversed: {got:?}");
    assert_eq!(got[1], "hh", "within first half reversed: {got:?}");
    assert_eq!(*got.last().unwrap(), "cp".to_string());
    let (session, res) = eval("d1: s(\"bd sd\").within(0.5,rev)");
    assert_updated_empty_diag(&res, "within invalid");
    assert_eq!(c0_s(&session), vec!["bd", "sd"]);

    let (session, res) = eval("d1: s(\"bd sd\").jux(rev)");
    assert_updated_empty_diag(&res, "jux");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 4);
    let mut pans: Vec<f64> = maps
        .iter()
        .filter_map(|m| match m.get("pan") {
            Some(Value::Float(v)) => Some(*v),
            _ => None,
        })
        .collect();
    pans.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(pans, vec![0.0, 0.0, 1.0, 1.0]);

    let (session, res) = eval("d1: s(\"bd sd\").juxBy(0.5,rev)");
    assert_updated_empty_diag(&res, "juxBy valid");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 4);
    let mut pans: Vec<f64> = maps
        .iter()
        .filter_map(|m| match m.get("pan") {
            Some(Value::Float(v)) => Some(*v),
            _ => None,
        })
        .collect();
    pans.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(pans, vec![0.25, 0.25, 0.75, 0.75]);

    let (session, res) = eval("d1: s(\"bd sd\").juxBy(xx,rev)");
    assert_updated_empty_diag(&res, "juxBy invalid");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 2);
    assert!(maps.iter().all(|m| !m.contains_key("pan")), "{maps:?}");
}

#[test]
fn cov_euclid_family_variants() {
    // transpiler.rs 544-560.
    let (session, res) = eval("d1: s(\"bd\").euclidRot(3,8,2)");
    assert_updated_empty_diag(&res, "euclidRot 3-arg");
    assert_begins(
        &begins_c0(&session),
        &[0.125, 0.5, 0.75],
        "euclidRot(3,8,2)",
    );

    for script in [
        "d1: s(\"bd\").euclidRot(3,8)",
        "d1: s(\"bd\").euclidRot(3,8,xx)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_begins(&begins_c0(&session), &[0.0, 0.375, 0.75], script);
    }

    let (session, res) = eval("d1: s(\"bd\").euclidInv(3,8)");
    assert_updated_empty_diag(&res, "euclidInv valid");
    let begins = begins_c0(&session);
    assert_eq!(begins.len(), 5, "euclidInv(3,8) plays 5 rests: {begins:?}");
    assert!((begins[0] - 0.125).abs() < 1e-9, "{begins:?}");
    assert!((begins[4] - 0.875).abs() < 1e-9, "{begins:?}");

    for script in [
        "d1: s(\"bd sd\").euclid(3)",
        "d1: s(\"bd sd\").euclid(xx,8)",
        "d1: s(\"bd sd\").euclidRot(3)",
        "d1: s(\"bd sd\").euclidInv(xx,8)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_eq!(c0_s(&session), vec!["bd", "sd"], "{script} left untouched");
    }

    // Valid euclid sanity (already-covered arm, kept for contrast).
    let (session, res) = eval("d1: s(\"bd\").euclid(3,8)");
    assert_updated_empty_diag(&res, "euclid valid");
    assert_begins(&begins_c0(&session), &[0.0, 0.375, 0.75], "euclid(3,8)");
}

#[test]
fn cov_scale_empty_note_string_and_int_name_arms() {
    // `scale` arms: empty descriptor, no-`n` fallthrough, and String /
    // Midi notes all fall through unchanged; `.n(2)` (Int degree, now
    // reachable) and `.n(2.5)` (Float degree) both scale to Midi.
    let (session, res) = eval("d1: s(\"bd\").scale()");
    assert_updated_empty_diag(&res, "scale empty");
    let maps = first_maps(&session);
    assert_eq!(maps.len(), 1);
    assert!(
        !maps[0].contains_key("note") && !maps[0].contains_key("n"),
        "{maps:?}"
    );

    let (session, res) = eval("d1: s(\"bd\").scale(\"c:minor\")");
    assert_updated_empty_diag(&res, "scale without n/note");
    let maps = first_maps(&session);
    assert!(
        !maps[0].contains_key("note"),
        "scale with no degree: {maps:?}"
    );

    // A String note is not a NoteValue::Name, so scale leaves it alone.
    let (session, res) = eval("d1: s(\"bd\").note(\"eb4\").scale(\"c:minor\")");
    assert_updated_empty_diag(&res, "scale with String note");
    let maps = first_maps(&session);
    assert_eq!(
        maps[0].get("note"),
        Some(&Value::String("eb4".to_string())),
        "{maps:?}"
    );

    // A prior scale leaves a Midi note; a second scale also leaves it.
    let (session, res) = eval("d1: s(\"bd\").n(2).scale(\"c:minor\").scale(\"c:major\")");
    assert_updated_empty_diag(&res, "scale twice");
    let maps = first_maps(&session);
    assert_eq!(
        maps[0].get("note"),
        Some(&Value::Note(silverwave_core::NoteValue::Midi(63.0))),
        "{maps:?}"
    );

    // The indexed token stays a plain String `s` value, so no degree
    // is formed from it and `scale` leaves the map unchanged.
    let (session, res) = eval("d1: s(\"bd:2\").scale(\"c:minor\")");
    assert_updated_empty_diag(&res, "scale indexed token");
    let maps = first_maps(&session);
    assert_eq!(maps[0].get("s"), Some(&Value::String("bd:2".to_string())));
    assert!(
        !maps[0].contains_key("n") && !maps[0].contains_key("note"),
        "{maps:?}"
    );
}

#[test]
fn cov_n_setter_int_for_integral_float_otherwise_and_scale_arms() {
    // `.n` stores integral values in i64 range as Int, everything else
    // as Float; numeric decode (`as_f64`) reads both back identically.
    for (script, want) in [
        ("d1: s(\"bd\").n(2)", Value::Int(2)),
        ("d1: s(\"bd\").n(-3)", Value::Int(-3)),
        ("d1: s(\"bd\").n(0)", Value::Int(0)),
        ("d1: s(\"bd\").n(2.0)", Value::Int(2)),
        ("d1: s(\"bd\").n(2.5)", Value::Float(2.5)),
        ("d1: s(\"bd\").n(-0.5)", Value::Float(-0.5)),
        ("d1: s(\"bd\").n(1e20)", Value::Float(1e20)),
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        let maps = first_maps(&session);
        assert_eq!(maps.len(), 1, "{script}");
        assert_eq!(maps[0].get("n"), Some(&want), "{script}: {maps:?}");
    }

    // Int arm: `.n(2).scale("c:minor")` (c:minor root C4=60, degree 2
    // -> Eb4 = 63) consumes the Int degree and removes `n`.
    let (session, res) = eval("d1: s(\"bd\").n(2).scale(\"c:minor\")");
    assert_updated_empty_diag(&res, "scale Int degree");
    let maps = first_maps(&session);
    assert_eq!(
        maps[0].get("note"),
        Some(&Value::Note(silverwave_core::NoteValue::Midi(63.0))),
        "{maps:?}"
    );
    assert!(!maps[0].contains_key("n"), "{maps:?}");

    // Float arm: `.n(2.5)` truncates to degree 2 in `scale`, same Midi.
    let (session, res) = eval("d1: s(\"bd\").n(2.5).scale(\"c:minor\")");
    assert_updated_empty_diag(&res, "scale Float degree");
    let maps = first_maps(&session);
    assert_eq!(
        maps[0].get("note"),
        Some(&Value::Note(silverwave_core::NoteValue::Midi(63.0))),
        "{maps:?}"
    );
    assert!(!maps[0].contains_key("n"), "{maps:?}");
}

#[test]
fn cov_control_aliases_and_empty_setters() {
    // transpiler.rs 621-635: hpf/bpf aliases + resonance -> lpq.
    for (script, key, want) in [
        ("d1: s(\"bd\").hpf(400)", "hpf", 400.0),
        ("d1: s(\"bd\").hcutoff(401)", "hpf", 401.0),
        ("d1: s(\"bd\").bpf(300)", "bpf", 300.0),
        ("d1: s(\"bd\").bandf(301)", "bpf", 301.0),
        ("d1: s(\"bd\").resonance(2.5)", "lpq", 2.5),
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        let maps = first_maps(&session);
        assert_eq!(maps.len(), 1, "{script}");
        assert_eq!(
            maps[0].get(key),
            Some(&Value::Float(want)),
            "{script}: {maps:?}"
        );
    }
    for (script, key) in [
        ("d1: s(\"bd\").bpf(xx)", "bpf"),
        ("d1: s(\"bd\").bandf(xx)", "bpf"),
        ("d1: s(\"bd\").resonance(xx)", "lpq"),
        ("d1: s(\"bd\").hpf(xx)", "hpf"),
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        let maps = first_maps(&session);
        assert!(!maps[0].contains_key(key), "{script}: {maps:?}");
    }

    // vowel() with an empty argument leaves the pattern untouched (635).
    let (session, res) = eval("d1: s(\"bd\").vowel()");
    assert_updated_empty_diag(&res, "vowel empty");
    let maps = first_maps(&session);
    assert!(!maps[0].contains_key("vowel"), "{maps:?}");
}

#[test]
fn cov_groove_glide_invalid_and_empty() {
    // transpiler.rs 663-684 (empty args at 665) and glide arm (648-660).
    let (session, res) = eval("d1: s(\"bd sd\").groove()");
    assert_updated_empty_diag(&res, "groove empty");
    assert_begins(&begins_c0(&session), &[0.0, 0.5], "groove() untouched");

    for script in [
        "d1: s(\"bd sd\").groove(0,3)",
        "d1: s(\"bd sd\").groove([0,3])",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        assert_begins(&begins_c0(&session), &[0.0, 0.5], script);
    }

    let (session, res) = eval("d1: s(\"c4\").glide()");
    assert_updated_empty_diag(&res, "glide empty");
    let maps = first_maps(&session);
    assert!(!maps[0].contains_key("glide"), "{maps:?}");
    assert!(!maps[0].contains_key("glide_curve"), "{maps:?}");

    // Trailing comma => empty curve text => linear default.
    let (session, res) = eval("d1: s(\"c4\").glide(0.5,)");
    assert_updated_empty_diag(&res, "glide trailing comma");
    let maps = first_maps(&session);
    assert_eq!(
        maps[0].get("glide_curve"),
        Some(&Value::String("linear".to_string())),
        "{maps:?}"
    );
}

#[test]
fn cov_n_note_freq_midinote_setters() {
    // transpiler.rs 686-702.
    let (session, res) = eval("d1: s(\"bd\").n(xx)");
    assert_updated_empty_diag(&res, "n invalid");
    let maps = first_maps(&session);
    assert!(!maps[0].contains_key("n"), "{maps:?}");

    for (script, want) in [
        ("d1: s(\"bd\").note(\"c4\")", "c4"),
        ("d1: s(\"bd\").freq(440)", "440"),
        ("d1: s(\"bd\").midinote(60)", "60"),
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        let maps = first_maps(&session);
        assert_eq!(
            maps[0].get("note"),
            Some(&Value::String(want.to_string())),
            "{script}: {maps:?}"
        );
    }

    for script in [
        "d1: s(\"bd\").note()",
        "d1: s(\"bd\").freq()",
        "d1: s(\"bd\").midinote()",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        let maps = first_maps(&session);
        assert!(!maps[0].contains_key("note"), "{script}: {maps:?}");
    }
}

#[test]
fn cov_default_arm_known_unimplemented_methods() {
    // transpiler.rs 703: known symbols with no flat-arg dispatch
    // (accum/markov-style stateful or nested-arg methods) pass through.
    for script in [
        "d1: s(\"bd sd\").accum(1)",
        "d1: s(\"bd sd\").euclidFull(3,8)",
        "d1: s(\"bd sd\").slice(4)",
        "d1: s(\"bd\").chord(3)",
    ] {
        let (session, res) = eval(script);
        assert_updated_empty_diag(&res, script);
        let want: Vec<&str> = if script.contains("s(\"bd\")") {
            vec!["bd"]
        } else {
            vec!["bd", "sd"]
        };
        assert_eq!(c0_s(&session), want, "{script} left untouched");
    }
}

#[test]
fn cov_session_bookkeeping_fault_isolation_and_spans() {
    // Fault-tolerant per-stream isolation (PP-07): the broken d2 does
    // not block d1/d3, and its diagnostic is isolated to d2.
    let script = "d1: s(\"bd\")\nd2: s(\"sd\").rom(0.5)\nd3: s(\"hh cp\")";
    let (mut session, res) = eval(script);
    assert_eq!(
        res.updated_streams,
        vec!["d1".to_string(), "d3".to_string()]
    );
    assert!(res.retained_previous_streams.is_empty());
    assert_eq!(res.muted_streams.len(), 0);
    assert_eq!(res.diagnostics.len(), 1);
    assert_eq!(res.diagnostics[0].error_code, "SW-E007-UNKNOWN-METHOD");
    assert_eq!(res.diagnostics[0].isolated_stream_id.as_deref(), Some("d2"));
    assert_eq!(session.combined_pattern().first_cycle().len(), 3);

    // A later broken eval of a bound stream retains its previous pattern.
    let res = session.eval_script("d1: s(\"bd\").rom(1)");
    assert!(res.updated_streams.is_empty());
    assert_eq!(res.retained_previous_streams, vec!["d1".to_string()]);
    assert_eq!(session.combined_pattern().first_cycle().len(), 3);

    // mute/unmute/solo/unsolo (incl. unknown ids) + all + hush.
    let (mut session, _) = eval("d1: s(\"bd\")\nd2: s(\"sd\")");
    session.mute("nope");
    session.unmute("nope");
    session.solo("nope");
    session.unsolo("nope");
    assert_eq!(session.combined_pattern().first_cycle().len(), 2);
    session.mute("d2");
    let got = c0_s(&session);
    assert_eq!(got, vec!["bd"]);
    session.unmute("d2");
    session.solo("d1");
    assert_eq!(c0_s(&session), vec!["bd"]);
    session.unsolo("d1");
    assert_eq!(session.combined_pattern().first_cycle().len(), 2);
    session.hush();
    assert!(session.active_stream_ids().is_empty());
    assert!(session.combined_pattern().first_cycle().is_empty());
    assert!(session.highlight_spans("d1").is_empty());

    let (mut session, _) = eval("d1: s(\"bd sd hh\")");
    session.all(|p| p.rev());
    assert_eq!(c0_s(&session), vec!["hh", "sd", "bd"]);

    // Instant-muted _$: stream + highlight span bookkeeping.
    let script = "_$: s(\"bd\")\nd1: s(\"sd hh\")";
    let (session, res) = eval(script);
    assert_eq!(res.muted_streams, vec!["_anon_1".to_string()]);
    assert_eq!(res.updated_streams, vec!["d1".to_string()]);
    assert_eq!(session.active_stream_ids().len(), 1);
    assert!(session.active_stream_ids().contains("d1"));
    let muted_spans = session.muted_highlight_spans("_anon_1");
    assert!(
        !muted_spans.is_empty(),
        "muted stream keeps highlight spans"
    );
    let spans = session.highlight_spans("d1");
    assert!(!spans.is_empty());
    for span in spans.iter().chain(muted_spans.iter()) {
        assert!(span.end <= script.len(), "span {span:?} within script");
    }
    // d1 is on the second line, so its spans start past line 1.
    assert!(spans.iter().all(|s| s.start >= 13), "d1 spans: {spans:?}");
    assert!(session.highlight_spans("nope").is_empty());
    assert!(session.muted_highlight_spans("nope").is_empty());
    assert!(session.muted_highlight_spans("d1").is_empty());
    // The muted stream contributes nothing audible.
    assert_eq!(c0_s(&session), vec!["sd", "hh"]);
}
