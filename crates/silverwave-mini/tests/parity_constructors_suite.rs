//! Parity: remaining textual constructor/method forms —
//! `plock(step,total,key,value)` and `table(rate,key,v0,…)` /
//! `accum(transform)` / `once()` / `asap()` as transpiler chain methods,
//! and `(once pat)`, `(asap pat)`, `(arrange dur pat …)`,
//! `(markov initial steps w00 w01 …)`, `(accum pat transform)`,
//! `(lsystem axiom X=Y … generations)` as mondo constructors.
//! `(table …)` as a mondo call is intentionally silence: core `table`
//! is the ControlPattern M8 sub-table method, not a slowcat (see the
//! `table` arm in `compiler.rs`).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::ToString;
use alloc::vec::Vec;
use silverwave_core::{Pattern, Time, Value};
use silverwave_mini::{MiniStreamSession, mini};

fn sorted_haps(
    pat: &silverwave_core::ControlPattern,
    cycle: i64,
) -> Vec<silverwave_core::Hap<silverwave_core::ControlMap>> {
    let begin = Time::from_integer(cycle);
    let mut haps = pat.query_arc(begin, begin + Time::one());
    haps.sort_by_key(|h| h.part.begin);
    haps
}

fn s_values(session: &MiniStreamSession, cycle: i64) -> Vec<String> {
    sorted_haps(&session.combined_pattern(), cycle)
        .iter()
        .filter_map(|h| match h.value.get("s") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn str_cycle(pat: &Pattern<String>, cycle: i64) -> Vec<String> {
    let begin = Time::from_integer(cycle);
    let mut haps = pat.query_arc(begin, begin + Time::one());
    haps.sort_by_key(|h| h.part.begin);
    haps.iter().map(|h| h.value.clone()).collect()
}

fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

#[test]
fn chain_plock_numeric_float_and_string_values() {
    // Integer patch value lands only on the locked step.
    let mut session = MiniStreamSession::new();
    let res = session.eval_script("d1: s(\"bd sd hh cp\").plock(2,4,lpf,350)");
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let haps = sorted_haps(&session.combined_pattern(), 0);
    assert_eq!(haps.len(), 4);
    let lpfs: Vec<Option<Value>> = haps.iter().map(|h| h.value.get("lpf").cloned()).collect();
    assert_eq!(
        lpfs,
        vec![None, None, Some(Value::Int(350)), None],
        "{lpfs:?}"
    );
    assert_eq!(s_values(&session, 0), strs(&["bd", "sd", "hh", "cp"]));

    // Float patch value.
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd\").plock(0,2,pan,-0.25)");
    let haps = sorted_haps(&session.combined_pattern(), 0);
    assert_eq!(haps[0].value.get("pan"), Some(&Value::Float(-0.25)));
    assert_eq!(haps[1].value.get("pan"), None);

    // Bare-identifier patch value stays a string.
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd\").plock(1,2,vowel,a)");
    let haps = sorted_haps(&session.combined_pattern(), 0);
    assert_eq!(haps[0].value.get("vowel"), None);
    assert_eq!(
        haps[1].value.get("vowel"),
        Some(&Value::String("a".to_string()))
    );
}

#[test]
fn chain_plock_invalid_args_leave_pattern_untouched() {
    for script in [
        "d1: s(\"bd sd\").plock()",
        "d1: s(\"bd sd\").plock(1,2,lpf)",
        "d1: s(\"bd sd\").plock(x,2,lpf,350)",
        "d1: s(\"bd sd\").plock(1,2,,350)",
        // Core `plock` itself no-ops zero/out-of-range step ranges.
        "d1: s(\"bd sd\").plock(1,0,lpf,350)",
        "d1: s(\"bd sd\").plock(5,2,lpf,350)",
    ] {
        let mut session = MiniStreamSession::new();
        let res = session.eval_script(script);
        assert!(
            res.diagnostics.is_empty(),
            "{script}: {:?}",
            res.diagnostics
        );
        assert_eq!(s_values(&session, 0), strs(&["bd", "sd"]), "{script}");
        for hap in sorted_haps(&session.combined_pattern(), 0) {
            assert!(!hap.value.contains_key("lpf"), "{script}: {hap:?}");
        }
    }
}

#[test]
fn chain_table_m8_subtable_cycles_values_per_onset() {
    // Mirrors core usage `note(_).table(4, &fastcat([lpf(400), …]))`:
    // one base onset per cycle ticks the sub-table four times.
    let mut session = MiniStreamSession::new();
    let res = session.eval_script("d1: s(\"bd\").table(4,lpf,400,800,1200,1600)");
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    let haps = sorted_haps(&session.combined_pattern(), 0);
    assert_eq!(haps.len(), 4);
    let lpfs: Vec<Option<Value>> = haps.iter().map(|h| h.value.get("lpf").cloned()).collect();
    assert_eq!(
        lpfs,
        vec![
            Some(Value::Int(400)),
            Some(Value::Int(800)),
            Some(Value::Int(1200)),
            Some(Value::Int(1600)),
        ],
        "{lpfs:?}"
    );
    assert!(
        haps.iter()
            .all(|h| h.value.get("s") == Some(&Value::String("bd".to_string())))
    );
}

#[test]
fn chain_table_invalid_args_leave_pattern_untouched() {
    for script in [
        "d1: s(\"bd sd\").table()",
        "d1: s(\"bd sd\").table(0,gain,0.5)",
        "d1: s(\"bd sd\").table(2,gain)",
        "d1: s(\"bd sd\").table(2,,0.5)",
        "d1: s(\"bd sd\").table(nope,gain,0.5)",
    ] {
        let mut session = MiniStreamSession::new();
        let res = session.eval_script(script);
        assert!(
            res.diagnostics.is_empty(),
            "{script}: {:?}",
            res.diagnostics
        );
        assert_eq!(s_values(&session, 0), strs(&["bd", "sd"]), "{script}");
        for hap in sorted_haps(&session.combined_pattern(), 0) {
            assert!(!hap.value.contains_key("gain"), "{script}: {hap:?}");
        }
    }
}

#[test]
fn chain_once_and_asap_play_cycle_zero_only() {
    for method in ["once", "asap"] {
        let mut session = MiniStreamSession::new();
        let script = alloc::format!("d1: s(\"bd sd\").{method}()");
        let res = session.eval_script(&script);
        assert!(
            res.diagnostics.is_empty(),
            "{script}: {:?}",
            res.diagnostics
        );
        assert_eq!(s_values(&session, 0), strs(&["bd", "sd"]), "{script}");
        assert!(s_values(&session, 1).is_empty(), "{script} cycle 1");
        assert!(s_values(&session, 2).is_empty(), "{script} cycle 2");
    }
}

#[test]
fn chain_accum_rev_toggles_each_cycle() {
    let mut session = MiniStreamSession::new();
    let res = session.eval_script("d1: s(\"bd sd hh\").accum(rev)");
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    assert_eq!(s_values(&session, 0), strs(&["bd", "sd", "hh"]));
    assert_eq!(s_values(&session, 1), strs(&["hh", "sd", "bd"]));
    assert_eq!(s_values(&session, 2), strs(&["bd", "sd", "hh"]));
    assert_eq!(s_values(&session, 3), strs(&["hh", "sd", "bd"]));
}

#[test]
fn chain_accum_unknown_or_malformed_transform_is_untouched() {
    // `.accum(1)` is the pre-existing coverage case: a non-name argument
    // is not a transform, so nothing is applied (and nothing errors).
    for script in [
        "d1: s(\"bd sd\").accum(1)",
        "d1: s(\"bd sd\").accum(wiggly)",
        "d1: s(\"bd sd\").accum()",
        "d1: s(\"bd sd\").accum(rev, extra)",
    ] {
        let mut session = MiniStreamSession::new();
        let res = session.eval_script(script);
        assert!(
            res.diagnostics.is_empty(),
            "{script}: {:?}",
            res.diagnostics
        );
        assert_eq!(s_values(&session, 0), strs(&["bd", "sd"]), "{script}");
        assert_eq!(s_values(&session, 1), strs(&["bd", "sd"]), "{script}");
    }

    // `palindrome`/`degrade` are in the supported subset: cycle 0 is
    // always the head pattern as written, later cycles never panic and
    // never invent events.
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd hh\").accum(palindrome)");
    assert_eq!(s_values(&session, 0), strs(&["bd", "sd", "hh"]));
    let mut session = MiniStreamSession::new();
    session.eval_script("d1: s(\"bd sd hh\").accum(degrade)");
    assert_eq!(s_values(&session, 0), strs(&["bd", "sd", "hh"]));
    assert!(s_values(&session, 1).len() <= 3);
}

#[test]
fn mondo_once_and_asap_play_cycle_zero_only() {
    for src in ["(once [a b])", "(asap [a b])"] {
        let pat = mini::<String>(src).expect("mondo once/asap parses");
        assert_eq!(str_cycle(&pat, 0), strs(&["a", "b"]), "{src}");
        assert!(str_cycle(&pat, 1).is_empty(), "{src} cycle 1");
        assert!(str_cycle(&pat, 2).is_empty(), "{src} cycle 2");
    }
    // No argument: recognised name, empty pattern (not a fallback seq).
    assert!(mini::<String>("(once)").unwrap().first_cycle().is_empty());
    assert!(mini::<String>("(asap)").unwrap().first_cycle().is_empty());

    // Mondo inside a quoted stream: exercises the quote-aware chain
    // splitter (`)` inside `"…"` must not truncate the primary call).
    let mut session = MiniStreamSession::new();
    let res = session.eval_script("d1: s(\"(once [bd sd])\")");
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    assert_eq!(s_values(&session, 0), strs(&["bd", "sd"]));
    assert!(s_values(&session, 1).is_empty());
}

#[test]
fn mondo_arrange_duration_pattern_pairs() {
    let pat = mini::<String>("(arrange 2 a 1 b)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["a"]));
    assert_eq!(str_cycle(&pat, 1), strs(&["a"]));
    assert_eq!(str_cycle(&pat, 2), strs(&["b"]));
    // The arrangement loops with its 3-cycle total length.
    assert_eq!(str_cycle(&pat, 3), strs(&["a"]));

    // Decimal durations.
    let pat = mini::<String>("(arrange 0.5 a 0.5 b)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["a", "b"]));

    // Non-numeric / non-positive durations drop their pair (core skips
    // `<= 0` sections); a trailing unpaired argument is ignored.
    let pat = mini::<String>("(arrange x a 1 b)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["b"]));
    let pat = mini::<String>("(arrange 1 a 2)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["a"]));
    assert_eq!(str_cycle(&pat, 1), strs(&["a"]));
    assert!(
        mini::<String>("(arrange 0 a)")
            .unwrap()
            .first_cycle()
            .is_empty()
    );
    assert!(
        mini::<String>("(arrange)")
            .unwrap()
            .first_cycle()
            .is_empty()
    );

    // Mondo arrange inside a quoted stream.
    let mut session = MiniStreamSession::new();
    let res = session.eval_script("d1: s(\"(arrange 1 bd 1 sd)\")");
    assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
    assert_eq!(s_values(&session, 0), strs(&["bd"]));
    assert_eq!(s_values(&session, 1), strs(&["sd"]));
}

#[test]
fn mondo_table_is_explicit_silence_not_slowcat() {
    // Core `table` is the M8 sub-table method (chain form above), not a
    // pattern-cycling constructor, so the mondo name must not fall
    // through to the unknown-function fastcat arm either.
    let pat = mini::<String>("(table a b)").unwrap();
    assert!(str_cycle(&pat, 0).is_empty());
    assert!(str_cycle(&pat, 1).is_empty());
}

#[test]
fn mondo_markov_flat_row_major_matrix() {
    // Deterministic 2-state alternation: [[0,1],[1,0]] with 2 steps.
    let pat = mini::<String>("(markov 0 2 0 1 1 0)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["0", "1"]));
    assert_eq!(str_cycle(&pat, 1), strs(&["0", "1"]));

    // Same form at the core's native `usize` target type.
    let pat = mini::<usize>("(markov 0 2 0 1 1 0)").unwrap();
    let vals: Vec<usize> = pat.first_cycle().iter().map(|h| h.value).collect();
    assert_eq!(vals, vec![0, 1]);

    // Decimal weights and a single step per cycle.
    let pat = mini::<String>("(markov 0 1 0.0 1.0 1.0 0.0)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["0"]));
}

#[test]
fn mondo_markov_invalid_forms_are_silent_not_panics() {
    for src in [
        // Non-square weight count (3 weights).
        "(markov 0 2 0 1 1)",
        // Non-numeric initial state.
        "(markov x 2 0 1 1 0)",
        // Non-numeric weight.
        "(markov 0 2 0 1 x 0)",
        // Non-numeric steps-per-cycle.
        "(markov 0 x 0 1 1 0)",
    ] {
        let pat = mini::<String>(src).unwrap();
        assert!(str_cycle(&pat, 0).is_empty(), "{src}");
    }
    // steps_per_cycle = 0 is clamped to 1 by core `markov_pattern`.
    let pat = mini::<String>("(markov 0 0 1)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["0"]));
}

#[test]
fn mondo_accum_rev_toggles_and_unknown_name_is_identity() {
    let pat = mini::<String>("(accum [a b c] rev)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["a", "b", "c"]));
    assert_eq!(str_cycle(&pat, 1), strs(&["c", "b", "a"]));
    assert_eq!(str_cycle(&pat, 2), strs(&["a", "b", "c"]));

    let pat = mini::<String>("(accum [a b] wiggly)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["a", "b"]));
    assert_eq!(str_cycle(&pat, 1), strs(&["a", "b"]));

    // Missing transform name falls back to the pre-existing
    // unknown-arity behaviour (sequence of its arguments); crucially it
    // neither panics nor fabricates a transform.
    let pat = mini::<String>("(accum [a b])").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["a", "b"]));
}

#[test]
fn mondo_lsystem_expands_to_character_sequence() {
    // Core reference: lsystem_expand("A", [('A',"AB"),('B',"A")], 3)
    // == "ABAAB".
    let pat = mini::<String>("(lsystem A A=AB B=A 3)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["A", "B", "A", "A", "B"]));

    // Zero generations and rule-free expansion keep the axiom.
    let pat = mini::<String>("(lsystem AB A=AA 0)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["A", "B"]));
    let pat = mini::<String>("(lsystem AB nope 1)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["A", "B"]));

    // Non-numeric generation count: silence, not a panic.
    let pat = mini::<String>("(lsystem A A=AB x)").unwrap();
    assert!(str_cycle(&pat, 0).is_empty());

    // Expansion is capped at MAX_LSYSTEM_EXPANDED_TOKENS characters
    // (2^13 = 8192 would exceed the 4096 cap).
    let pat = mini::<String>("(lsystem A A=AA 13)").unwrap();
    assert_eq!(pat.first_cycle().len(), 4096);
}

#[test]
fn constructor_invalid_forms_never_panic() {
    for src in [
        "(once)",
        "(asap)",
        "(arrange)",
        "(arrange 1)",
        "(arrange 1 a b c)",
        "(table)",
        "(markov)",
        "(accum)",
        "(lsystem)",
        "(markov 0 2)",
    ] {
        let pat = mini::<String>(src).unwrap();
        let _ = pat.query_arc(Time::zero(), Time::from_integer(3));
    }
    // `(lsystem A)` has an axiom but no generation count: it takes the
    // pre-existing fallback arm (sequence of its arguments).
    let pat = mini::<String>("(lsystem A)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["A"]));

    for script in [
        "d1: s(\"bd\").plock()",
        "d1: s(\"bd\").table()",
        "d1: s(\"bd\").accum()",
        "d1: s(\"bd\").once(1,2,3)",
        "d1: s(\"bd\").asap(xyz)",
        // Chain forms of the mondo-only constructors stay documented
        // no-ops rather than guessing (see apply_chain_method docs).
        "d1: s(\"bd\").markov(0,2,0,1,1,0)",
        "d1: s(\"bd\").lsystem(A,A=AB,2)",
        "d1: s(\"bd\").arrange(1,sd)",
    ] {
        let mut session = MiniStreamSession::new();
        let res = session.eval_script(script);
        assert!(
            res.diagnostics.is_empty(),
            "{script}: {:?}",
            res.diagnostics
        );
        let _ = session
            .combined_pattern()
            .query_arc(Time::zero(), Time::from_integer(2));
    }
}

#[test]
fn unknown_chain_method_still_errors_via_known_symbols() {
    // A typo near `plock` must still be rejected by the
    // KNOWN_DSL_SYMBOLS validation before dispatch.
    let mut session = MiniStreamSession::new();
    let res = session.eval_script("d1: s(\"bd\").plok(1,2,gain,0.5)");
    assert_eq!(res.diagnostics.len(), 1);
    assert_eq!(res.diagnostics[0].error_code, "SW-E007-UNKNOWN-METHOD");
    assert!(res.updated_streams.is_empty());
}
