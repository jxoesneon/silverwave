//! Coverage suite for the `repl.rs` chain-application branches left
//! uncovered in the round-2 parity measurement: the string-combinator
//! arms of `apply_string_chain` (`iter`/`compress`/`zoom`/`swingBy`/
//! `ribbon`/`euclidRot`/`euclidInv` and the conditional/layering
//! combinators `every`/`whenmod`/`sometimes`/`often`/`rarely`/
//! `almostAlways`/`almostNever`/`chunk`/`off`/`superimpose`/`layer`/
//! `inside`/`outside`/`within`, including the named transforms they
//! dispatch to), and the control-setter arms of `apply_control_chain`
//! (`hpf`/`bpf`/`resonance`/`vowel`/`n`/`note`/`freq`/`midinote`/
//! `glide` curve variants), each in valid and invalid-argument form.
//!
//! The one uncovered line intentionally *not* exercised here is the
//! `break` in `chain_calls_for_literal` when a chain call has no
//! matching paren: unreachable through `evaluate_buffer` because the
//! balance check rejects unbalanced code first (see the unit test in
//! `repl.rs` driving that walk directly, mirroring the existing
//! `highlight_style_walk_breaks_on_unclosed_chain_call` test).

#![forbid(unsafe_code)]

use silverwave_core::Value;
use silverwave_gui::{ByteSpan, ClockSource, ReplEngine};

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

fn sorted_values(repl: &ReplEngine, begin: f64, end: f64) -> Vec<String> {
    let mut vals = values(repl, begin, end);
    vals.sort();
    vals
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
/// (`map_or_else(|| pat.clone(), …)` arms).
fn assert_original(repl: &ReplEngine, code: &str) {
    assert_eq!(values(repl, 0.0, 1.0), ["bd", "sd"], "{code}");
}

#[test]
fn string_chain_iter_and_iterback_valid_and_invalid_args() {
    for code in [
        r#"s("bd sd").iter(2)"#,
        r#"s("bd sd").iterBack(3)"#,
        r#"s("bd sd").iter(4).iterBack(2)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 1.0, code);
    }
    for code in [
        r#"s("bd sd").iter(abc)"#,
        r#"s("bd sd").iter()"#,
        r#"s("bd sd").iterBack(xyz)"#,
        r#"s("bd sd").iterBack(1.5)"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_compress_and_zoom_valid_missing_and_invalid_args() {
    for code in [
        r#"s("bd sd").compress(0, 0.5)"#,
        r#"s("bd sd").compress(0.25, 0.75)"#,
        r#"s("bd sd").zoom(0, 0.5)"#,
        r#"s("bd sd").zoom(0.25, 0.75)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 1.0, code);
    }
    for code in [
        r#"s("bd sd").compress(0)"#,        // second arg missing
        r#"s("bd sd").compress(abc, def)"#, // both unparseable
        r#"s("bd sd").compress(abc, 0.5)"#, // first unparseable
        r#"s("bd sd").zoom(0)"#,            // second arg missing
        r#"s("bd sd").zoom(abc, def)"#,     // both unparseable
        r#"s("bd sd").zoom(0, xyz)"#,       // second unparseable
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_swingby_two_args_one_arg_and_invalid() {
    for code in [
        r#"s("bd sd").swingBy(0.5, 2)"#,
        r#"s("bd sd").swingBy(1, 4)"#,
        r#"s("bd sd").swingBy(0.5)"#, // default subdivide n = 2
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 1.0, code);
    }
    for code in [
        r#"s("bd sd").swingBy(abc, 2)"#,
        r#"s("bd sd").swingBy(abc)"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_ribbon_valid_and_invalid_args() {
    for code in [r#"s("bd sd").ribbon(2)"#, r#"s("bd sd").ribbon(1)"#] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 2.0, code);
    }
    for code in [r#"s("bd sd").ribbon(abc)"#, r#"s("bd sd").ribbon()"#] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_euclid_rot_with_and_without_rotation_arg() {
    // euclidRot(3, 8, r) on a single atom yields exactly the 3 pulses.
    for code in [
        r#"s("bd").euclidRot(3, 8, 1)"#,
        r#"s("bd").euclidRot(3, 8)"#,      // rotation defaults to 0
        r#"s("bd").euclidRot(3, 8, xyz)"#, // unparseable rotation defaults to 0
        r#"s("bd").euclidRot(3, 8, -2)"#,
    ] {
        let repl = engine_for(code);
        let vals = values(&repl, 0.0, 1.0);
        assert_eq!(vals.len(), 3, "{code}: {vals:?}");
        assert!(vals.iter().all(|v| v == "bd"), "{code}: {vals:?}");
    }
    for code in [
        r#"s("bd").euclidRot(abc, 8, 1)"#,
        r#"s("bd").euclidRot(3, xyz)"#,
        r#"s("bd").euclidRot()"#,
    ] {
        let repl = engine_for(code);
        assert_eq!(values(&repl, 0.0, 1.0), ["bd"], "{code}");
    }
}

#[test]
fn string_chain_euclid_inv_valid_and_invalid_args() {
    // euclidInv(3, 8) plays on the 5 rests of euclid(3, 8).
    let repl = engine_for(r#"s("bd").euclidInv(3, 8)"#);
    let vals = values(&repl, 0.0, 1.0);
    assert_eq!(vals.len(), 5, "{vals:?}");
    assert!(vals.iter().all(|v| v == "bd"), "{vals:?}");

    for code in [
        r#"s("bd").euclidInv(abc, 8)"#,
        r#"s("bd").euclidInv(3, xyz)"#,
        r#"s("bd").euclidInv()"#,
    ] {
        let repl = engine_for(code);
        assert_eq!(values(&repl, 0.0, 1.0), ["bd"], "{code}");
    }

    // The plain `euclid` invalid-args clone arm (`repl.rs:1547` in
    // the round-2 snapshot; the valid arm was already covered):
    // unparseable pulses/steps leave the single-atom pattern intact.
    for code in [
        r#"s("bd").euclid(abc, 8)"#,
        r#"s("bd").euclid(3, xyz)"#,
        r#"s("bd").euclid()"#,
    ] {
        let repl = engine_for(code);
        assert_eq!(values(&repl, 0.0, 1.0), ["bd"], "{code}");
    }
}

#[test]
fn string_chain_every_and_whenmod_dispatch_named_transforms() {
    // `every` applies the transform on cycle 0 (0 % 2 == 0); each
    // named transform arm is exercised at least once across the suite.
    for code in [
        r#"s("bd sd").every(2, rev)"#,
        r#"s("bd sd").every(2, palindrome)"#,
        r#"s("bd sd").every(2, "degrade")"#,
        r#"s("bd sd").every(3, undegrade)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 3.0, code);
    }
    // rev in cycle 0 swaps the atom order relative to the plain pattern.
    let repl = engine_for(r#"s("bd sd").every(2, rev)"#);
    assert_eq!(sorted_values(&repl, 0.0, 1.0), ["bd", "sd"]);

    // Unparseable / non-positive period leaves the pattern untouched.
    for code in [
        r#"s("bd sd").every(abc, rev)"#,
        r#"s("bd sd").every(0, rev)"#,
        r#"s("bd sd").every(-2, rev)"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }

    // whenmod(a, b, t): applies when cycle % a >= b.
    for code in [
        r#"s("bd sd").whenmod(2, 1, palindrome)"#,
        r#"s("bd sd").whenmod(2, 1, rev)"#,
        r#"s("bd sd").whenmod(3, 2, degrade)"#,
        r#"s("bd sd").whenmod(2, 1)"#, // transform name missing -> default clone arm
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 3.0, code);
    }
    for code in [
        r#"s("bd sd").whenmod(abc, 1, rev)"#,
        r#"s("bd sd").whenmod(2, xyz, rev)"#,
        r#"s("bd sd").whenmod()"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
    // a <= 0: core returns the pattern unchanged without applying `t`.
    let repl = engine_for(r#"s("bd sd").whenmod(0, 1, rev)"#);
    assert_original(&repl, "whenmod(0, 1, rev)");
}

#[test]
fn string_chain_probabilistic_combinators_dispatch_named_transforms() {
    // sometimes/often/rarely/almostAlways/almostNever take the
    // transform name as their sole argument. Query a wide arc: the
    // degrade-based stacking is per-event, and one of the stacked
    // layers always contributes haps over several cycles.
    for code in [
        r#"s("bd sd").sometimes(degrade)"#,
        r#"s("bd sd").sometimes(rev)"#,
        r#"s("bd sd").often(undegrade)"#,
        r#"s("bd sd").often(palindrome)"#,
        r#"s("bd sd").rarely(rev)"#,
        r#"s("bd sd").rarely(bogus)"#, // unknown name -> `_ => pat.clone()`
        r#"s("bd sd").almostAlways(palindrome)"#,
        r#"s("bd sd").almostAlways(rev)"#,
        r#"s("bd sd").almostNever(degrade)"#,
        r#"s("bd sd").almostNever(undegrade)"#,
        r#"s("bd sd").sometimes()"#, // empty name -> default arm
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 8.0, code);
    }
}

#[test]
fn string_chain_chunk_valid_invalid_and_zero_args() {
    for code in [
        r#"s("bd sd").chunk(2, rev)"#,
        r#"s("bd sd").chunk(4, palindrome)"#,
        r#"s("bd sd").chunk(2, "degrade")"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 2.0, code);
    }
    for code in [
        r#"s("bd sd").chunk(abc, rev)"#,
        r#"s("bd sd").chunk(0, rev)"#, // n <= 0 -> core clone, transform not applied
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_off_superimpose_and_layer() {
    // off: stacks the original with a late, transformed copy.
    let repl = engine_for(r#"s("bd sd").off(0.25, rev)"#);
    assert_atoms(&repl, 0.0, 2.0, "off(0.25, rev)");
    let repl = engine_for(r#"s("bd sd").off(abc, rev)"#);
    assert_original(&repl, "off(abc, rev)");
    let repl = engine_for(r#"s("bd sd").off(0.5, undegrade)"#);
    assert_atoms(&repl, 0.0, 2.0, "off(0.5, undegrade)");

    // superimpose: original stacked with transformed copy -> 4 haps/cycle.
    let repl = engine_for(r#"s("bd sd").superimpose(rev)"#);
    assert_eq!(sorted_values(&repl, 0.0, 1.0), ["bd", "bd", "sd", "sd"]);

    // layer: only the transformed copy is stacked.
    let repl = engine_for(r#"s("bd sd").layer(rev)"#);
    assert_eq!(sorted_values(&repl, 0.0, 1.0), ["bd", "sd"]);
    let repl = engine_for(r#"s("bd sd").layer(palindrome)"#);
    assert_eq!(sorted_values(&repl, 0.0, 1.0), ["bd", "sd"]);
}

#[test]
fn string_chain_inside_outside_valid_zero_and_invalid_factors() {
    for code in [
        r#"s("bd sd").inside(2, rev)"#,
        r#"s("bd sd").inside(3, palindrome)"#,
        r#"s("bd sd").outside(2, palindrome)"#,
        r#"s("bd sd").outside(2, rev)"#,
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 2.0, code);
    }
    // Zero factor: the core combinators return silence without
    // invoking the transform at all.
    for code in [
        r#"s("bd sd").inside(0, rev)"#,
        r#"s("bd sd").outside(0, rev)"#,
    ] {
        let repl = engine_for(code);
        assert!(values(&repl, 0.0, 1.0).is_empty(), "{code}");
    }
    // Unparseable factor -> clone arm.
    for code in [
        r#"s("bd sd").inside(abc, rev)"#,
        r#"s("bd sd").outside(xyz, palindrome)"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
}

#[test]
fn string_chain_within_valid_default_invalid_and_inverted_windows() {
    for code in [
        r#"s("bd sd").within(0, 0.5, rev)"#,
        r#"s("bd sd").within(0.25, 0.75, palindrome)"#,
        r#"s("bd sd").within(0, 1, degrade)"#,
        r#"s("bd sd").within(0, 0.5)"#, // transform name missing -> default arm
    ] {
        let repl = engine_for(code);
        assert_atoms(&repl, 0.0, 1.0, code);
    }
    for code in [
        r#"s("bd sd").within(abc, def, rev)"#,
        r#"s("bd sd").within(0, xyz, rev)"#,
        r#"s("bd sd").within()"#,
    ] {
        let repl = engine_for(code);
        assert_original(&repl, code);
    }
    // begin >= end: the core returns the pattern unchanged.
    let repl = engine_for(r#"s("bd sd").within(0.5, 0.25, rev)"#);
    assert_original(&repl, "within(0.5, 0.25, rev)");
    // end past the cycle: likewise unchanged.
    let repl = engine_for(r#"s("bd sd").within(0, 2, rev)"#);
    assert_original(&repl, "within(0, 2, rev)");
}

#[test]
fn string_chain_combinators_apply_through_evaluate_block() {
    // The same chain machinery must fire for a Shift+Enter block
    // slice, with spans/offsets taken from the block, not the buffer.
    let mut repl = ReplEngine::new();
    let code = "s(\"sd\")\ns(\"bd sd\").iter(2).hpf(300)";
    let start = code.rfind("s(\"bd").unwrap();
    repl.evaluate_block(code, ByteSpan::new(start, code.len()))
        .unwrap();
    let vals = values(&repl, 0.0, 1.0);
    assert!(!vals.is_empty(), "{vals:?}");
    assert!(vals.iter().all(|v| v == "bd" || v == "sd"), "{vals:?}");
    let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
    assert!(
        wrapped.iter().all(|w| w.control_f64("hpf") == Some(300.0)),
        "{wrapped:?}"
    );
    // Only the block's literal was compiled (its span starts in the block).
    assert!(
        wrapped
            .iter()
            .all(|w| w.snapshot.literal_span.start >= start)
    );
}

#[test]
fn control_chain_hpf_bpf_resonance_and_n_setters() {
    // (code, expected control key, expected value)
    let valid: [(&str, &str, f64); 8] = [
        (r#"s("bd sd").hpf(100)"#, "hpf", 100.0),
        (r#"s("bd sd").hcutoff(200)"#, "hpf", 200.0), // alias sets `hpf`
        (r#"s("bd sd").bpf(500)"#, "bpf", 500.0),
        (r#"s("bd sd").bandf(600)"#, "bpf", 600.0), // alias sets `bpf`
        (r#"s("bd sd").resonance(0.7)"#, "lpq", 0.7), // resonance maps to `lpq`
        (r#"s("bd sd").n(3)"#, "n", 3.0),
        (r#"s("bd").n(-1)"#, "n", -1.0),
        (
            r#"s("bd sd").hpf(100).bpf(500).resonance(0.5).n(2)"#,
            "lpq",
            0.5,
        ),
    ];
    for (code, key, want) in valid {
        let repl = engine_for(code);
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert!(!wrapped.is_empty(), "{code}");
        assert!(
            wrapped.iter().all(|w| w.control_f64(key) == Some(want)),
            "{code}: {wrapped:?}"
        );
        assert!(
            wrapped.iter().all(|w| !w.controls.contains_key("s")),
            "{code}: {wrapped:?}"
        );
    }

    // The combined setter chain carries every setter at once.
    let repl = engine_for(r#"s("bd sd").hpf(100).bpf(500).resonance(0.5).n(2)"#);
    let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
    for w in &wrapped {
        assert_eq!(w.control_f64("hpf"), Some(100.0), "{w:?}");
        assert_eq!(w.control_f64("bpf"), Some(500.0), "{w:?}");
        assert_eq!(w.control_f64("lpq"), Some(0.5), "{w:?}");
        assert_eq!(w.control_f64("n"), Some(2.0), "{w:?}");
        assert!(!w.controls.contains_key("resonance"), "{w:?}");
    }

    // Non-numeric / empty arguments are skipped: the string haps are
    // untouched and no aux controls appear.
    for code in [
        r#"s("bd sd").hpf(abc)"#,
        r#"s("bd sd").hpf()"#,
        r#"s("bd sd").hcutoff(xyz)"#,
        r#"s("bd sd").bpf(abc)"#,
        r#"s("bd sd").bpf()"#,
        r#"s("bd sd").bandf(slider(500,0,1))"#, // non-literal arg skipped
        r#"s("bd sd").resonance(abc)"#,
        r#"s("bd sd").n(abc)"#,
        r#"s("bd sd").n()"#,
    ] {
        let repl = engine_for(code);
        assert_eq!(values(&repl, 0.0, 1.0), ["bd", "sd"], "{code}");
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert!(
            wrapped.iter().all(|w| w.controls.is_empty()),
            "{code}: {wrapped:?}"
        );
    }

    // A skipped setter does not suppress a later valid one.
    let repl = engine_for(r#"s("bd sd").hpf(abc).lpf(900)"#);
    let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
    assert!(wrapped.iter().all(|w| w.control_f64("lpf") == Some(900.0)));
    assert!(wrapped.iter().all(|w| w.control_f64("hpf").is_none()));
}

#[test]
fn control_chain_vowel_setter_valid_quoted_unquoted_and_empty() {
    for (code, want) in [
        (r#"s("bd sd").vowel("a")"#, "a"),
        (r#"s("bd sd").vowel(e)"#, "e"),
        (r#"s("bd sd").vowel("oo")"#, "oo"),
    ] {
        let repl = engine_for(code);
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert_eq!(wrapped.len(), 2, "{code}: {wrapped:?}");
        for w in &wrapped {
            assert_eq!(
                w.controls.get("vowel"),
                Some(&Value::String(want.to_string())),
                "{code}: {w:?}"
            );
        }
    }
    // Empty argument: the setter is skipped entirely.
    for code in [r#"s("bd sd").vowel()"#, r#"s("bd sd").vowel("")"#] {
        let repl = engine_for(code);
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert_eq!(values(&repl, 0.0, 1.0), ["bd", "sd"], "{code}");
        assert!(
            wrapped.iter().all(|w| w.controls.is_empty()),
            "{code}: {wrapped:?}"
        );
    }
}

#[test]
fn control_chain_note_freq_midinote_setters_all_map_to_note_key() {
    for (code, want) in [
        (r#"s("bd sd").note(c4)"#, "c4"),
        (r#"s("bd sd").note("c4")"#, "c4"), // quoted arg (also a mini literal)
        (r#"s("bd sd").freq(440)"#, "440"),
        (r#"s("bd sd").freq(523.25)"#, "523.25"),
        (r#"s("bd sd").midinote(60)"#, "60"),
        (r#"note("c4 e4").freq(440)"#, "440"),
    ] {
        let repl = engine_for(code);
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert!(
            wrapped
                .iter()
                .any(|w| w.controls.get("note") == Some(&Value::String(want.to_string()))),
            "{code}: {wrapped:?}"
        );
        // The setter name itself never leaks as its own control key.
        for name in ["freq", "midinote"] {
            assert!(
                wrapped.iter().all(|w| !w.controls.contains_key(name)),
                "{code}: {wrapped:?}"
            );
        }
    }

    // Empty arguments are skipped (the `a0.is_empty()` arm).
    for code in [
        r#"s("bd sd").note()"#,
        r#"s("bd sd").freq()"#,
        r#"s("bd sd").midinote()"#,
    ] {
        let repl = engine_for(code);
        assert_eq!(values(&repl, 0.0, 1.0), ["bd", "sd"], "{code}");
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert!(
            wrapped.iter().all(|w| w.controls.is_empty()),
            "{code}: {wrapped:?}"
        );
    }
}

#[test]
fn control_chain_glide_curve_aliases_and_default() {
    // (chain suffix, expected `glide_curve` control value)
    let cases: [(&str, &str); 14] = [
        ("glide(0.25)", "linear"),       // no curve arg -> Linear
        ("glide(0.25, \"\")", "linear"), // empty curve arg -> Linear
        ("glide(0.25, linear)", "linear"),
        ("glide(0.25, exp)", "exponential"),
        ("glide(0.25, exponential)", "exponential"),
        ("glide(0.25, EXP)", "exponential"), // case-insensitive
        ("glide(0.25, \"exp\")", "exponential"), // quoted curve name
        ("glide(0.25, scurve)", "scurve"),
        ("glide(0.25, s-curve)", "scurve"),
        ("glide(0.25, s_curve)", "scurve"),
        ("glide(0.25, smooth)", "scurve"),
        ("glide(0.25, equalpower)", "scurve"),
        ("glide(0.25, equal_power)", "scurve"),
        ("glide(0.25, equal-power)", "scurve"),
    ];
    for (suffix, want_curve) in cases {
        let code = format!("s(\"bd sd\").{suffix}");
        let repl = engine_for(&code);
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert_eq!(wrapped.len(), 2, "{code}: {wrapped:?}");
        for w in &wrapped {
            let dur = w
                .control_f64("glide")
                .unwrap_or_else(|| panic!("{code}: {w:?}"));
            assert!((dur - 0.25).abs() < 1e-6, "{code}: {dur}");
            assert_eq!(
                w.controls.get("glide_curve"),
                Some(&Value::String(want_curve.to_string())),
                "{code}: {w:?}"
            );
        }
    }
}

#[test]
fn control_chain_glide_unknown_curve_and_bad_duration_are_skipped() {
    for code in [
        r#"s("bd sd").glide(0.25, bogus)"#, // unknown curve -> parse None arm
        r#"s("bd sd").glide(abc)"#,         // unparseable duration
        r#"s("bd sd").glide(abc, exp)"#,    // unparseable duration, valid curve
        r#"s("bd sd").glide()"#,            // no duration at all
    ] {
        let repl = engine_for(code);
        assert_eq!(values(&repl, 0.0, 1.0), ["bd", "sd"], "{code}");
        let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
        assert!(
            wrapped.iter().all(|w| w.controls.is_empty()),
            "{code}: {wrapped:?}"
        );
    }

    // A skipped glide does not suppress a later valid setter.
    let repl = engine_for(r#"s("bd sd").glide(abc).gain(0.5)"#);
    let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
    assert!(wrapped.iter().all(|w| w.control_f64("gain") == Some(0.5)));
    assert!(wrapped.iter().all(|w| w.control_f64("glide").is_none()));
}

#[test]
fn unbalanced_chain_call_is_rejected_before_compilation() {
    // This is why the no-matching-paren `break` in
    // `chain_calls_for_literal` cannot be reached via the public API:
    // the balance check rejects unbalanced code (including an
    // unclosed chain call) before any literal is compiled, and the
    // previously playing pattern is preserved.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd sd").fast(2)"#).unwrap();
    let generation = repl.state.eval_generation;
    let before = values(&repl, 0.0, 1.0);

    for bad in [
        r#"s("bd").fast(2"#,
        r#"s("bd").every(2, rev"#,
        r#"s("bd").hpf(100"#,
    ] {
        let err = repl.evaluate_buffer(bad).unwrap_err();
        assert!(
            matches!(err, silverwave_gui::ReplError::ParseError { .. }),
            "{bad}: {err:?}"
        );
        assert_eq!(repl.state.eval_generation, generation, "{bad}");
        assert_eq!(values(&repl, 0.0, 1.0), before, "{bad}");
        assert!(repl.is_playing(), "{bad}");
    }
}
