//! Round-7 close-out for typed Mondo atom conversion, malformed flat
//! constructors, named `accum` transforms, and quote-aware chain splitting.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{NoteValue, Rational, State, Time, Value};
use silverwave_mini::{
    ByteSpan, FromMiniAtom, MiniParser, MiniStreamSession, MiniTarget, ParseError, SourceOrigin,
    TPat, compile_tpat, mini,
};

fn str_cycle(pat: &silverwave_core::Pattern<String>, cycle: i64) -> Vec<String> {
    let begin = Time::from_integer(cycle);
    let mut haps = pat.query_arc(begin, begin + Time::one());
    haps.sort_by_key(|hap| hap.part.begin);
    haps.into_iter().map(|hap| hap.value).collect()
}

fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn session_s_values(session: &MiniStreamSession, cycle: i64) -> Vec<String> {
    let begin = Time::from_integer(cycle);
    let mut haps = session
        .combined_pattern()
        .query_arc(begin, begin + Time::one());
    haps.sort_by_key(|hap| hap.part.begin);
    haps.into_iter()
        .filter_map(|hap| match hap.value.get("s") {
            Some(Value::String(value)) => Some(value.clone()),
            _ => None,
        })
        .collect()
}

#[derive(Clone)]
struct ForeignAtom;

impl FromMiniAtom for ForeignAtom {
    fn from_mini_atom(_token: &str, _span: ByteSpan, _src: &str) -> Result<Self, ParseError> {
        Ok(Self)
    }
}

impl MiniTarget for ForeignAtom {
    fn from_state_var(_name: &str, _state: &State) -> Option<Self> {
        None
    }

    fn apply_sample_index(&self, _index: usize) -> Self {
        self.clone()
    }

    fn from_chord_symbol(_symbol: &str) -> Option<Self> {
        None
    }
}

#[test]
fn mondo_atom_text_supports_all_numeric_mini_target_types() {
    let pat = mini::<i64>("(arrange 1 60)").unwrap();
    assert_eq!(pat.first_cycle()[0].value, 60);

    let pat = mini::<isize>("(arrange 1 61)").unwrap();
    assert_eq!(pat.first_cycle()[0].value, 61);

    let pat = mini::<usize>("(arrange 1 62)").unwrap();
    assert_eq!(pat.first_cycle()[0].value, 62usize);

    let pat = mini::<f64>("(arrange 0.5 2.5)").unwrap();
    assert_eq!(pat.first_cycle().len(), 2);
    assert!(pat.first_cycle().iter().all(|hap| hap.value == 2.5));

    let pat = mini::<Rational>("(arrange h q)").unwrap();
    assert_eq!(pat.first_cycle().len(), 2);
    assert!(
        pat.first_cycle()
            .iter()
            .all(|hap| hap.value == Rational::new_const(1, 4))
    );

    // Value atoms: invalid String duration, Int, Float, Rational shorthand,
    // and a Note(Midi) whose numeric text is accepted as a duration.
    let pat = mini::<Value>("(arrange zz 0 1 1 0.5 2 h 3 c4 4)").unwrap();
    assert_eq!(pat.first_cycle()[0].value, Value::Int(1));
}

#[test]
fn mondo_atom_text_rejects_non_atoms_unsupported_values_and_foreign_types() {
    // A parsed sequence is not a flat atom. Each constructor has its own
    // defensive early return for this case.
    for src in [
        "(markov [0] 2 0 1 1 0)",
        "(markov 0 [2] 0 1 1 0)",
        "(markov 0 2 0 [1] 1 0)",
        "(lsystem [A] 0)",
        "(lsystem A [0])",
    ] {
        let ast = MiniParser::parse::<String>(src).unwrap();
        let pat = compile_tpat(&ast, &SourceOrigin::root());
        assert!(pat.first_cycle().is_empty(), "{src}");
    }

    // Parser-produced Value atoms never include Bool; an explicitly supplied
    // public AST exercises the unsupported-Value fallback without src edits.
    let atom = |value| TPat::Atom { value, span: 0..1 };
    let ast = TPat::MondoCall {
        func: "arrange".to_string(),
        args: vec![atom(Value::Bool(true)), atom(Value::Int(9))],
        span: 0..1,
    };
    assert!(
        compile_tpat(&ast, &SourceOrigin::root())
            .first_cycle()
            .is_empty()
    );

    // A downstream MiniTarget need not be one of the built-in downcast types.
    let pat = mini::<ForeignAtom>("(arrange 1 ignored)").unwrap();
    assert!(pat.first_cycle().is_empty());
}

#[test]
fn mondo_atom_text_value_variants_are_valid_flat_durations() {
    let atom = |value| TPat::Atom { value, span: 0..1 };
    for duration in [
        Value::String("1".to_string()),
        Value::Int(1),
        Value::Float(1.0),
        Value::Rational(Rational::new_const(1, 2)),
        Value::Note(NoteValue::Midi(1.0)),
    ] {
        let ast = TPat::MondoCall {
            func: "arrange".to_string(),
            args: vec![atom(duration.clone()), atom(Value::Int(9))],
            span: 0..1,
        };
        assert!(
            !compile_tpat(&ast, &SourceOrigin::root())
                .first_cycle()
                .is_empty(),
            "{duration:?} should render as a valid arrange duration"
        );
    }
}

#[test]
fn mondo_accum_applies_palindrome_degrade_and_undegrade_per_cycle() {
    for name in ["palindrome", "degrade", "undegrade"] {
        let src = format!("(accum [a b c] {name})");
        let pat = mini::<String>(&src).unwrap();
        assert_eq!(str_cycle(&pat, 0), strs(&["a", "b", "c"]), "{src}");
        let transformed = str_cycle(&pat, 1);
        match name {
            "palindrome" => assert!(transformed.len() >= 3, "{transformed:?}"),
            _ => assert!(transformed.len() <= 3, "{name}: {transformed:?}"),
        }
    }
}

#[test]
fn mondo_accum_non_atom_transform_name_is_identity() {
    let atom = |text: &str| TPat::Atom {
        value: text.to_string(),
        span: 0..1,
    };
    let base = TPat::Seq {
        items: vec![atom("a"), atom("b")],
        span: 0..1,
    };
    let non_atom_name = TPat::Seq {
        items: vec![atom("rev")],
        span: 0..1,
    };
    let ast = TPat::MondoCall {
        func: "accum".to_string(),
        args: vec![base, non_atom_name],
        span: 0..1,
    };
    let pat = compile_tpat(&ast, &SourceOrigin::root());
    assert_eq!(str_cycle(&pat, 0), strs(&["a", "b"]));
    assert_eq!(str_cycle(&pat, 1), strs(&["a", "b"]));
}

#[test]
fn mondo_lsystem_skips_malformed_rules_and_handles_empty_expansion() {
    // A nested sequence is skipped as a non-atom rule; a multi-character LHS
    // is skipped as malformed. With zero generations the axiom remains.
    let pat = mini::<String>("(lsystem A [A=AB] AB=C 0)").unwrap();
    assert_eq!(str_cycle(&pat, 0), strs(&["A"]));

    // Replacing A with the empty string hits both the empty-expansion break
    // and the final no-patterns silence arm.
    let pat = mini::<String>("(lsystem A A= 1)").unwrap();
    assert!(str_cycle(&pat, 0).is_empty());

    let atom = |text: &str| TPat::Atom {
        value: text.to_string(),
        span: 0..1,
    };
    let ast = TPat::MondoCall {
        func: "lsystem".to_string(),
        args: vec![atom("A"), atom("=B"), atom("0")],
        span: 0..1,
    };
    let pat = compile_tpat(&ast, &SourceOrigin::root());
    assert_eq!(str_cycle(&pat, 0), strs(&["A"]));
}

#[test]
fn quoted_mondo_chain_split_ignores_escaped_bytes_and_closing_parens() {
    for script in [
        r#"d1: s("(once [bd sd])")"#,
        // The source-level \n is unescaped to mini-notation whitespace after
        // find_unquoted skips the escaped byte while looking for `)`.
        r#"d1: s("(once [bd\nsd])")"#,
    ] {
        let mut session = MiniStreamSession::new();
        let result = session.eval_script(script);
        assert!(
            result.diagnostics.is_empty(),
            "{script}: {:?}",
            result.diagnostics
        );
        assert_eq!(
            session_s_values(&session, 0),
            strs(&["bd", "sd"]),
            "{script}"
        );
        assert!(session_s_values(&session, 1).is_empty(), "{script}");
    }
}
