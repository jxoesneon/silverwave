//! Per-instantiation gate suite for `repl.rs` (round-3 snapshot).
//!
//! The round-3 lcov reports `repl.rs` with every physical line hit
//! somewhere (DA misses = 0) but 37 gate-counted misses: whole
//! `apply_string_chain` arms (the `map_or_else` closures for
//! `fast`/`slow`/`density`/`early`/`late`/`rotL`/`rotR`/`segment`/
//! `linger`/`swing`/`ply`/`degradeBy`/`step`/`expand`/`pace`, plus the
//! bare `rev`/`palindrome`/`degrade`/`undegrade` arms) were never
//! exercised through `evaluate_buffer`, the postfix `++`/`--`
//! sub-region of the regex-vs-division heuristic at the scanner was
//! never taken, and the no-parseable-token fallthrough of the
//! patterned `.color(...)` highlight walk was never taken. The
//! existing suites cover the remaining arms (`iter`/`compress`/
//! `zoom`/`swingBy`/`ribbon`/`euclid*` and the conditional/layering
//! combinators); this suite fills the gaps above, each arm in valid,
//! invalid-argument, and empty-argument form.
//!
//! It also drives the mini compiler (`compile_tpat`) for every
//! `MiniTarget` type (`String`, `i64`, `isize`, `usize`, `f64`,
//! `Rational`, `Value`) through `silverwave_mini::mini`, covering the
//! `compiler.rs` per-instantiation miss from the gui binary's
//! instantiation of the mini crate.

#![forbid(unsafe_code)]

use silverwave_core::{Pattern, Rational, Value};
use silverwave_gui::ReplEngine;
use silverwave_mini::{CompiledHighlightPattern, SourceOrigin, mini};
use silverwave_viz::RgbaColor;

fn engine_for(code: &str) -> ReplEngine {
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(code)
        .unwrap_or_else(|e| panic!("{code:?} -> {e:?}"));
    repl
}

fn values(repl: &ReplEngine, begin: f64, end: f64) -> Vec<String> {
    repl.query_compiled_minis(begin, end)
        .iter()
        .map(|h| h.value.clone())
        .collect()
}

/// The transformed pattern still yields only the original atoms.
fn assert_atoms(repl: &ReplEngine, begin: f64, end: f64, code: &str) {
    let vals = values(repl, begin, end);
    assert!(!vals.is_empty(), "{code}: expected haps in {begin}..{end}");
    assert!(
        vals.iter().all(|v| v == "bd" || v == "sd"),
        "{code}: unexpected atoms {vals:?}"
    );
}

/// An unparseable chain argument leaves the pattern untouched
/// (`map_or_else(|| pat.clone(), ...)` arms).
fn assert_original(repl: &ReplEngine, code: &str) {
    assert_eq!(values(repl, 0.0, 1.0), ["bd", "sd"], "{code}");
}

#[test]
fn string_chain_fast_slow_density_valid_and_invalid_args() {
    for code in [
        r#"s("bd sd").fast(2)"#,
        r#"s("bd sd").fast(0.5)"#,
        r#"s("bd sd").slow(2)"#,
        r#"s("bd sd").slow(0.5)"#,
        r#"s("bd sd").density(2)"#,
        r#"s("bd sd").density(3)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 4.0, code);
    }
    for code in [
        r#"s("bd sd").fast(abc)"#,
        r#"s("bd sd").fast()"#,
        r#"s("bd sd").slow(xyz)"#,
        r#"s("bd sd").slow()"#,
        r#"s("bd sd").density(abc)"#,
        r#"s("bd sd").density()"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_rev_and_palindrome_bare_arms() {
    for code in [
        r#"s("bd sd").rev()"#,
        r#"s("bd sd").palindrome()"#,
        r#"s("bd sd").rev().palindrome()"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 2.0, code);
    }
    // rev still yields exactly the two atoms (order is by span).
    let repl = engine_for(r#"s("bd sd").rev()"#);
    let mut got = values(&repl, 0.0, 1.0);
    got.sort();
    assert_eq!(got, ["bd", "sd"]);
}

#[test]
fn string_chain_early_late_rot_valid_and_invalid_args() {
    for code in [
        r#"s("bd sd").early(0.25)"#,
        r#"s("bd sd").early(0.5)"#,
        r#"s("bd sd").late(0.25)"#,
        r#"s("bd sd").late(0.5)"#,
        r#"s("bd sd").rotL(0.25)"#,
        r#"s("bd sd").rotL(0.5)"#,
        r#"s("bd sd").rotR(0.25)"#,
        r#"s("bd sd").rotR(0.5)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 2.0, code);
    }
    for code in [
        r#"s("bd sd").early(abc)"#,
        r#"s("bd sd").early()"#,
        r#"s("bd sd").late(abc)"#,
        r#"s("bd sd").late()"#,
        r#"s("bd sd").rotL(abc)"#,
        r#"s("bd sd").rotL()"#,
        r#"s("bd sd").rotR(xyz)"#,
        r#"s("bd sd").rotR()"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_segment_linger_swing_ply_valid_and_invalid_args() {
    for code in [
        r#"s("bd sd").segment(2)"#,
        r#"s("bd sd").segment(3)"#,
        r#"s("bd sd").linger(0.5)"#,
        r#"s("bd sd").linger(0.25)"#,
        r#"s("bd sd").swing(2)"#,
        r#"s("bd sd").swing(4)"#,
        r#"s("bd sd").ply(2)"#,
        r#"s("bd sd").ply(3)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 4.0, code);
    }
    for code in [
        r#"s("bd sd").segment(abc)"#,
        r#"s("bd sd").segment()"#,
        r#"s("bd sd").linger(abc)"#,
        r#"s("bd sd").linger()"#,
        r#"s("bd sd").swing(abc)"#,
        r#"s("bd sd").swing()"#,
        r#"s("bd sd").ply(abc)"#,
        r#"s("bd sd").ply()"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_degrade_family_valid_and_invalid_args() {
    for code in [
        r#"s("bd sd").degrade()"#,
        r#"s("bd sd").undegrade()"#,
        r#"s("bd sd").degradeBy(0.5)"#,
        r#"s("bd sd").degradeBy(0)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 4.0, code);
    }
    for code in [r#"s("bd sd").degradeBy(abc)"#, r#"s("bd sd").degradeBy()"#] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
    // degradeBy(1) drops every event (probability 1 never passes).
    let repl = engine_for(r#"s("bd sd").degradeBy(1)"#);
    assert!(values(&repl, 0.0, 1.0).is_empty());
    // degradeBy(0) keeps everything.
    let repl = engine_for(r#"s("bd sd").degradeBy(0)"#);
    assert_eq!(values(&repl, 0.0, 1.0), ["bd", "sd"]);
}

#[test]
fn string_chain_step_expand_pace_valid_and_invalid_args() {
    for code in [
        r#"s("bd sd").step(2)"#,
        r#"s("bd sd").step(4)"#,
        r#"s("bd sd").expand(2)"#,
        r#"s("bd sd").expand(0.5)"#,
        r#"s("bd sd").pace(2)"#,
        r#"s("bd sd").pace(3)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 4.0, code);
    }
    for code in [
        r#"s("bd sd").step(abc)"#,
        r#"s("bd sd").step()"#,
        r#"s("bd sd").expand(abc)"#,
        r#"s("bd sd").expand()"#,
        r#"s("bd sd").pace(abc)"#,
        r#"s("bd sd").pace()"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_all_arms_composed_in_one_buffer() {
    // Every arm in one long chain: the composed pattern still yields
    // only the original atoms somewhere in the queried cycles.
    let code = r#"s("bd sd").fast(2).slow(2).density(2).rev().palindrome().early(0.25).late(0.25).rotL(0.25).rotR(0.25).linger(0.5).swing(2).step(2).expand(2).pace(2)"#;
    let repl = engine_for(code);
    assert_atoms(&repl, 0.0, 16.0, code);
}

#[test]
fn postfix_increment_decrement_before_division_is_division() {
    // `x++ / 2`: the `/` follows a postfix `++`, so the scanner must
    // read it as division (the `bytes[i - 2] == prev` sub-region of
    // `regex_allowed_before`), not as a regex opener.
    for code in [
        "let x = a++ / 2; s(\"bd\")",
        "let x = a-- / 2; s(\"bd\")",
        "let x = a++ / b; s(\"bd sd\")",
        "let x = a-- / b; s(\"bd sd\")",
        "let x = a + +b / 2; s(\"bd\")",
        "let x = a++ / 2; let y = c-- / 3; s(\"sd\")",
    ] {
        let repl = engine_for(code);
        assert!(
            !values(&repl, 0.0, 1.0).is_empty(),
            "{code}: expected compiled haps"
        );
    }
    // A genuine regex after a binary operator is still a regex (the
    // neighboring true arm of the same heuristic).
    let repl = engine_for("let r = /a(b/; s(\"bd\")");
    assert_eq!(values(&repl, 0.0, 1.0), ["bd"]);
}

#[test]
fn color_with_no_parseable_token_keeps_default_highlight() {
    // Patterned colour with no CSS-parseable token: the
    // `find_map(RgbaColor::parse_css)` fallthrough leaves the
    // default amber highlight untouched.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer("s(\"bd\").color(\"notacolor alsobad\")")
        .unwrap();
    assert_eq!(
        repl.state.active_highlights[0].style.color,
        RgbaColor::new(255, 202, 40, 255)
    );

    // First parseable token wins even when earlier tokens are junk.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer("s(\"bd\").color(\"junk cyan magenta\")")
        .unwrap();
    assert_eq!(
        repl.state.active_highlights[0].style.color,
        RgbaColor::new(0, 255, 255, 255)
    );
}

#[test]
fn mini_compile_for_every_target_type() {
    // String target (the repl's own instantiation).
    let pat: Pattern<String> = mini("bd sd hh").unwrap();
    assert_eq!(pat.first_cycle().len(), 3);

    // i64 / isize / usize targets.
    let pat: Pattern<i64> = mini("1 2 3").unwrap();
    assert_eq!(pat.first_cycle().len(), 3);
    let pat: Pattern<isize> = mini("1 2 3").unwrap();
    assert_eq!(pat.first_cycle().len(), 3);
    let pat: Pattern<usize> = mini("1 2 3").unwrap();
    assert_eq!(pat.first_cycle().len(), 3);

    // f64 and Rational targets.
    let pat: Pattern<f64> = mini("0.5 1.5").unwrap();
    assert_eq!(pat.first_cycle().len(), 2);
    let pat: Pattern<Rational> = mini("0.5 1.5").unwrap();
    assert_eq!(pat.first_cycle().len(), 2);

    // Value target.
    let pat: Pattern<Value> = mini("1 2.5 x").unwrap();
    assert_eq!(pat.first_cycle().len(), 3);
}

#[test]
fn mini_compile_structural_forms_for_numeric_targets() {
    // Slowcat (angle) and stack forms drive the remaining
    // `compile_tpat` match arms under f64 / Rational / i64 targets.
    let pat: Pattern<f64> = mini("<0.5 1.5>").unwrap();
    assert!(!pat.first_cycle().is_empty());
    let pat: Pattern<Rational> = mini("<0.5 1.5>").unwrap();
    assert!(!pat.first_cycle().is_empty());
    let pat: Pattern<i64> = mini("<1 2>").unwrap();
    assert!(!pat.first_cycle().is_empty());

    let pat: Pattern<Value> = mini("[1, 2.5]").unwrap();
    assert!(!pat.first_cycle().is_empty());
    let pat: Pattern<String> = mini("[bd, sd]").unwrap();
    assert!(!pat.first_cycle().is_empty());
}

#[test]
fn compiled_highlight_pattern_for_every_target_type() {
    let compiled =
        CompiledHighlightPattern::<String>::compile_once("bd sd", SourceOrigin::root()).unwrap();
    assert_eq!(compiled.pattern().first_cycle().len(), 2);

    let compiled =
        CompiledHighlightPattern::<i64>::compile_once("1 2", SourceOrigin::root()).unwrap();
    assert_eq!(compiled.pattern().first_cycle().len(), 2);

    let compiled =
        CompiledHighlightPattern::<usize>::compile_once("1 2", SourceOrigin::root()).unwrap();
    assert_eq!(compiled.pattern().first_cycle().len(), 2);

    let compiled =
        CompiledHighlightPattern::<f64>::compile_once("0.5 1.5", SourceOrigin::root()).unwrap();
    assert_eq!(compiled.pattern().first_cycle().len(), 2);

    let compiled =
        CompiledHighlightPattern::<Rational>::compile_once("0.5 1.5", SourceOrigin::root())
            .unwrap();
    assert_eq!(compiled.pattern().first_cycle().len(), 2);

    let compiled =
        CompiledHighlightPattern::<Value>::compile_once("1 x", SourceOrigin::root()).unwrap();
    assert_eq!(compiled.pattern().first_cycle().len(), 2);
}
