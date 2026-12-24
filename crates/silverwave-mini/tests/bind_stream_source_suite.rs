//! Source-aware `bind_stream_with_source` tests plus parser/compiler edge-branch tests.
//!
//! The legacy `MiniStreamSession::bind_stream` fabricates a silence (`~`)
//! highlight because an already-compiled `ControlPattern` carries no recoverable
//! source spans; these tests pin that documented limitation and prove the
//! source-aware path binds highlight spans (and pattern locations) that match
//! the supplied mini source at the supplied origin.

#![forbid(unsafe_code)]

use silverwave_core::{ControlMap, Pattern, Rational, State, Time, TimeSpan};
use silverwave_mini::{
    CompiledHighlightPattern, MiniStreamSession, ParseError, SourceOrigin, mini, s_mini,
};

fn err_of(result: Result<Pattern<String>, ParseError>) -> ParseError {
    match result {
        Ok(_) => panic!("expected parse error"),
        Err(err) => err,
    }
}

fn s_value(hap: &silverwave_core::Hap<ControlMap>) -> String {
    match hap.value.get("s") {
        Some(silverwave_core::Value::String(s)) => s.clone(),
        other => panic!("expected s control string, got {other:?}"),
    }
}

#[test]
fn bind_stream_with_source_root_origin_spans_match_source() {
    let mut session = MiniStreamSession::new();
    session
        .bind_stream_with_source("d1", "bd sd hh", SourceOrigin::root())
        .expect("valid mini source binds");

    let spans = session.highlight_spans("d1");
    // Independent expectation: atom spans in the supplied source text.
    for expected in [0..2, 3..5, 6..8] {
        assert!(
            spans.contains(&expected),
            "missing span {expected:?} in {spans:?}"
        );
    }
    // And identical to compiling the same source directly at the root origin.
    let direct = CompiledHighlightPattern::<String>::compile_once("bd sd hh", SourceOrigin::root())
        .expect("direct compile");
    assert_eq!(spans, direct.highlight_table());

    let values: Vec<String> = session
        .combined_pattern()
        .first_cycle()
        .iter()
        .map(s_value)
        .collect();
    assert_eq!(values, ["bd", "sd", "hh"]);
}

#[test]
fn bind_stream_with_source_outer_offset_shifts_spans_into_document() {
    let doc = r#"d1: s("bd sd")"#;
    let quote_byte = doc.find('"').expect("opening quote");
    let origin = SourceOrigin::with_outer_offset(quote_byte, 1);

    let mut session = MiniStreamSession::new();
    session
        .bind_stream_with_source("d1", "bd sd", origin)
        .expect("valid mini source binds");

    let spans = session.highlight_spans("d1");
    // Slicing the caller's document at the bound spans yields the source tokens.
    let sliced: Vec<&str> = spans
        .iter()
        .filter_map(|span| doc.get(span.clone()))
        .collect();
    assert!(
        sliced.contains(&"bd"),
        "spans {spans:?} slice to {sliced:?}"
    );
    assert!(
        sliced.contains(&"sd"),
        "spans {spans:?} slice to {sliced:?}"
    );
    let bd_span = spans
        .iter()
        .find(|s| doc.get((**s).clone()) == Some("bd"))
        .expect("bd span");
    assert_eq!(*bd_span, (quote_byte + 1)..(quote_byte + 3));
}

#[test]
fn bind_stream_with_source_escaped_literal_origin_maps_back_to_document() {
    // Document side keeps the two-byte `\n` escape; the bound source is the
    // unescaped inner text, and spans must map back across the escape shift.
    let doc = r#"x("bd\nsd")"#;
    let quote_byte = doc.find('"').expect("opening quote");
    let (unescaped, origin) = SourceOrigin::unescape_with_origin("bd\\nsd", quote_byte, 1);
    assert_eq!(unescaped, "bd\nsd");

    let mut session = MiniStreamSession::new();
    session
        .bind_stream_with_source("d1", &unescaped, origin)
        .expect("unescaped mini source binds");

    let spans = session.highlight_spans("d1");
    assert!(
        spans.iter().any(|s| &doc[s.clone()] == "sd"),
        "expected a span slicing to \"sd\" in {doc:?}, got {spans:?}"
    );
    let values: Vec<String> = session
        .combined_pattern()
        .first_cycle()
        .iter()
        .map(s_value)
        .collect();
    assert_eq!(values, ["bd", "sd"]);
}

#[test]
fn bind_stream_with_source_pattern_locations_match_source() {
    let mut session = MiniStreamSession::new();
    session
        .bind_stream_with_source("d1", "bd sd", SourceOrigin::root())
        .expect("valid mini source binds");

    let mut locations: Vec<(usize, usize)> = session
        .combined_pattern()
        .first_cycle()
        .iter()
        .flat_map(|hap| hap.context.locations.iter().map(|l| (l.start, l.end)))
        .collect();
    locations.sort_unstable();
    assert_eq!(locations, [(0, 2), (3, 5)]);
}

#[test]
fn bind_stream_with_source_error_binds_nothing_and_preserves_previous() {
    let mut session = MiniStreamSession::new();
    session
        .bind_stream_with_source("d1", "bd", SourceOrigin::root())
        .expect("valid mini source binds");
    let before_spans = session.highlight_spans("d1");
    assert!(!before_spans.is_empty());

    let err = session
        .bind_stream_with_source("d1", "bd [sd", SourceOrigin::root())
        .expect_err("unclosed delimiter must fail");
    assert_eq!(err.error_code, "SW-E003-UNCLOSED-OPENING-DELIMITER");
    assert_eq!(session.highlight_spans("d1"), before_spans);
    let values: Vec<String> = session
        .combined_pattern()
        .first_cycle()
        .iter()
        .map(s_value)
        .collect();
    assert_eq!(
        values,
        ["bd"],
        "previous binding retained after failed rebind"
    );

    assert!(
        session
            .bind_stream_with_source("d9", "bd [sd", SourceOrigin::root())
            .is_err()
    );
    assert!(!session.active_stream_ids().contains("d9"));
    assert!(session.highlight_spans("d9").is_empty());
    assert!(session.highlight_spans("unknown").is_empty());
}

#[test]
fn legacy_bind_stream_highlight_is_documented_silence_placeholder() {
    let mut session = MiniStreamSession::new();
    session.bind_stream("d1", s_mini("bd sd"));

    let fabricated = CompiledHighlightPattern::<String>::compile_once("~", SourceOrigin::root())
        .expect("silence compiles");
    assert_eq!(
        session.highlight_spans("d1"),
        fabricated.highlight_table(),
        "legacy bind_stream cannot recover source spans from a compiled pattern"
    );
    // The bound pattern itself still plays the supplied tokens.
    let values: Vec<String> = session
        .combined_pattern()
        .first_cycle()
        .iter()
        .map(s_value)
        .collect();
    assert_eq!(values, ["bd", "sd"]);
}

#[test]
fn parser_choice_and_slow_postfix_error_paths_propagate() {
    // `parse_choice_item` (parser.rs:596): a choice alternative that fails to
    // parse surfaces its diagnostic instead of being silently dropped.
    let err = err_of(mini::<String>("bd|"));
    assert!(!err.error_code.is_empty());
    let err = err_of(mini::<String>("bd|[sd"));
    assert_eq!(err.error_code, "SW-E003-UNCLOSED-OPENING-DELIMITER");

    // `parse_modulated` slow postfix (parser.rs:655): a missing/invalid slow
    // factor is an error, not a silent unit slow.
    let err = err_of(mini::<String>("bd/"));
    assert!(!err.error_code.is_empty());
}

#[test]
fn compiler_weighted_seq_uses_timecat_durations() {
    // `compile_seq_items` (compiler.rs:382): a non-unit `@2` weight routes the
    // sequence through `timecat`, so `bd` occupies two cycles and `sd` one.
    let pat = mini::<String>("bd@2 sd").expect("weighted seq parses");
    let first = pat.query_arc(Time::zero(), Time::one());
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].value, "bd");
    assert_eq!(first[0].part.begin, Rational::zero());
    assert_eq!(first[0].part.end, Rational::new_const(2, 3));
    assert_eq!(first[1].value, "sd");
    assert_eq!(first[1].part.begin, Rational::new_const(2, 3));
    assert_eq!(first[1].part.end, Rational::one());

    // A leading tie (`_` before any step, compiler.rs:349) inserts a unit
    // silence weight instead of panicking on an empty `weighted` vec.
    let tied = mini::<String>("_ bd").expect("leading tie parses");
    let haps = tied.query_arc(Time::zero(), Time::one());
    assert_eq!(haps.len(), 1);
    assert_eq!(haps[0].value, "bd");
    assert_eq!(haps[0].part.begin, Rational::new_const(1, 2));
}

#[test]
fn compiler_state_var_string_target_typed_arms() {
    // `MiniTarget for String::from_state_var` (compiler.rs:28-34): each typed
    // control value formats to its string form; unmapped types yield silence.
    let pat = mini::<String>("^name").expect("state var parses");
    let span = TimeSpan::new_clamped(Time::zero(), Time::one());

    let cases: Vec<(silverwave_core::Value, Option<&str>)> = vec![
        (silverwave_core::Value::String("cp".to_string()), Some("cp")),
        (silverwave_core::Value::Int(42), Some("42")),
        (silverwave_core::Value::Float(1.5), Some("1.5")),
        (
            silverwave_core::Value::Rational(Rational::new_const(3, 4)),
            Some("3/4"),
        ),
        (silverwave_core::Value::Bool(true), None),
    ];
    for (value, expected) in cases {
        let mut controls = ControlMap::new();
        controls.insert("name".to_string(), value);
        let state = State::new(span).with_controls(controls);
        let haps = pat.query(&state);
        match expected {
            Some(text) => {
                assert_eq!(haps.len(), 1);
                assert_eq!(haps[0].value, text);
            }
            None => assert!(
                haps.is_empty(),
                "bool control must not resolve a String var"
            ),
        }
    }

    // Missing control entirely also resolves to silence (no panic).
    let state = State::new(span);
    assert!(pat.query(&state).is_empty());
}
