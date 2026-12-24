//! Parity: expanded transpiler chain dispatch (Strudel method chains on
//! `s("…")` streams now apply combinators/controls instead of no-oping).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::ToString;
use alloc::vec::Vec;
use silverwave_core::{Time, Value};
use silverwave_mini::MiniStreamSession;

fn s_values(session: &MiniStreamSession, begin: Time, end: Time) -> Vec<String> {
    let mut haps = session.combined_pattern().query_arc(begin, end);
    haps.sort_by_key(|h| h.part.begin);
    haps.iter()
        .filter_map(|h| match h.value.get("s") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn chain_euclid_and_float_fast_apply() {
    let mut session = MiniStreamSession::new();
    let res = session.eval_script("d1: s(\"bd\").euclid(3,8)");
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    assert_eq!(session.combined_pattern().first_cycle().len(), 3);

    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd\").fast(1.5)");
    // 1.5x: bd@0, sd@1/3, bd@2/3 land in cycle 0 (the boundary sd@1 is
    // also emitted by core `fast` query clipping).
    let got = s_values(&session, Time::zero(), Time::one());
    assert!(
        got.starts_with(&["bd".to_string(), "sd".to_string(), "bd".to_string()]),
        "{got:?}"
    );
}

#[test]
fn chain_palindrome_and_every_rev() {
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd hh\").palindrome()");
    let c0 = s_values(&session, Time::zero(), Time::one());
    let c1 = s_values(&session, Time::one(), Time::from_integer(2));
    // SilverWave `palindrome` = `every(2, rev)`: even cycles reversed.
    assert_eq!(
        c0,
        vec!["hh".to_string(), "sd".to_string(), "bd".to_string()]
    );
    assert_eq!(
        c1,
        vec!["bd".to_string(), "sd".to_string(), "hh".to_string()]
    );

    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd hh cp\").every(2, rev)");
    let c0 = s_values(&session, Time::zero(), Time::one());
    let c1 = s_values(&session, Time::one(), Time::from_integer(2));
    assert_eq!(
        c0,
        vec![
            "cp".to_string(),
            "hh".to_string(),
            "sd".to_string(),
            "bd".to_string()
        ]
    );
    assert_eq!(
        c1,
        vec![
            "bd".to_string(),
            "sd".to_string(),
            "hh".to_string(),
            "cp".to_string()
        ]
    );
}

#[test]
fn chain_controls_alias_and_vowel() {
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd\").cutoff(1200).gain(0.5).pan(-0.5).vowel(\"a\")");
    let haps = session.combined_pattern().first_cycle();
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value.get("lpf"), Some(&Value::Float(1200.0)));
    assert_eq!(haps[0].value.get("gain"), Some(&Value::Float(0.5)));
    assert_eq!(haps[0].value.get("pan"), Some(&Value::Float(-0.5)));
    assert_eq!(
        haps[0].value.get("vowel"),
        Some(&Value::String("a".to_string()))
    );
}

#[test]
fn chain_scale_maps_degree_to_note() {
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd\").n(2).scale(\"c:minor\")");
    let haps = session.combined_pattern().first_cycle();
    assert_eq!(haps.len(), 1);
    // c:minor root C4=60, degree 2 -> Eb4 = 63.
    assert_eq!(
        haps[0].value.get("note"),
        Some(&Value::Note(silverwave_core::NoteValue::Midi(63.0)))
    );
    assert!(!haps[0].value.contains_key("n"));
}
