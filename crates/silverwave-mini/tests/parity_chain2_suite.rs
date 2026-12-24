//! Parity round 2: remaining flat-arg transpiler chain methods —
//! `glide(durationCycles, curve)` (textual curve → `GlideCurve`) and
//! `groove(w0, w1, …)` tick weights. Stateful/nested-arg methods
//! (`accum`/`markov`/`lsystem`/`table`) intentionally stay unapplied.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::ToString;
use alloc::vec::Vec;
use silverwave_core::{Time, Value};
use silverwave_mini::MiniStreamSession;

fn first_hap_values(session: &MiniStreamSession) -> Vec<silverwave_core::ControlMap> {
    session
        .combined_pattern()
        .first_cycle()
        .into_iter()
        .map(|h| h.value)
        .collect()
}

#[test]
fn chain_glide_maps_curve_names() {
    // Canonical core names + the documented aliases.
    for (arg, curve) in [
        ("linear", "linear"),
        ("exp", "exponential"),
        ("exponential", "exponential"),
        ("scurve", "scurve"),
        ("smooth", "scurve"),
    ] {
        let mut session = MiniStreamSession::new();
        session.eval_script(&alloc::format!("d1: s(\"c4\").glide(0.5, \"{arg}\")"));
        let maps = first_hap_values(&session);
        assert_eq!(maps.len(), 1, "{arg}");
        // Duration round-trips through rational time; compare approx.
        match maps[0].get("glide") {
            Some(Value::Float(v)) => {
                assert!((v - 0.5).abs() < 1e-6, "{arg}: glide={v} {maps:?}")
            }
            other => panic!("{arg}: expected glide float, got {other:?}"),
        }
        assert_eq!(
            maps[0].get("glide_curve"),
            Some(&Value::String(curve.to_string())),
            "{arg}: {maps:?}"
        );
    }

    // Omitted curve defaults to linear (core stores the canonical name).
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"c4\").glide(0.25)");
    let maps = first_hap_values(&session);
    match maps[0].get("glide") {
        Some(Value::Float(v)) => assert!((v - 0.25).abs() < 1e-6, "glide={v}"),
        other => panic!("expected glide float, got {other:?}"),
    }
    assert_eq!(
        maps[0].get("glide_curve"),
        Some(&Value::String("linear".to_string()))
    );

    // An unrecognised curve name leaves the pattern untouched (no keys
    // are guessed at).
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"c4\").glide(0.5, wiggly)");
    let maps = first_hap_values(&session);
    assert!(!maps[0].contains_key("glide"), "{maps:?}");
    assert!(!maps[0].contains_key("glide_curve"), "{maps:?}");

    // A non-numeric duration likewise applies nothing.
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"c4\").glide(later, linear)");
    let maps = first_hap_values(&session);
    assert!(!maps[0].contains_key("glide"), "{maps:?}");
}

#[test]
fn chain_groove_warps_onsets_to_tick_weights() {
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd hh cp\").groove(7,5,7,5)");
    let mut haps = session
        .combined_pattern()
        .query_arc(Time::zero(), Time::one());
    haps.sort_by_key(|h| h.part.begin);
    let starts: Vec<f64> = haps.iter().map(|h| h.part.begin.to_f64()).collect();
    assert_eq!(starts.len(), 4, "{starts:?}");
    // Cumulative weights 7,12,19 of 24: sd at 7/24, hh at 12/24, cp at 19/24.
    let expected = [0.0, 7.0 / 24.0, 12.0 / 24.0, 19.0 / 24.0];
    for (got, want) in starts.iter().zip(expected) {
        assert!((got - want).abs() < 1e-9, "{starts:?} vs {expected:?}");
    }
    let values: Vec<String> = haps
        .iter()
        .filter_map(|h| match h.value.get("s") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        values,
        vec![
            "bd".to_string(),
            "sd".to_string(),
            "hh".to_string(),
            "cp".to_string()
        ]
    );

    // Bracketed weights parse the same way.
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd\").groove([3,1])");
    let mut haps = session
        .combined_pattern()
        .query_arc(Time::zero(), Time::one());
    haps.sort_by_key(|h| h.part.begin);
    assert_eq!(haps.len(), 2);
    assert!(
        (haps[1].part.begin.to_f64() - 0.75).abs() < 1e-9,
        "{haps:?}"
    );

    // Non-numeric weights leave the equal subdivision untouched.
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd\").groove(3, nope)");
    let haps = session.combined_pattern().first_cycle();
    assert_eq!(haps.len(), 2);
    assert!((haps[1].part.begin.to_f64() - 0.5).abs() < 1e-9);
}
