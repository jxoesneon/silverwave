//! Semantic (`silverwave-mini`-backed) REPL evaluation suite.
//!
//! Proves `evaluate_span` no longer stops at delimiter balance: mini
//! literals fed to pattern heads are really parsed/compiled, slider
//! arguments are really validated, invalid spans error explicitly, and
//! compiled patterns are retained/queryable for renderers.

#![forbid(unsafe_code)]

use silverwave_gui::{
    ByteSpan, ClockSource, MAX_QUOTED_TOKEN_HIGHLIGHTS, ReplEngine, ReplError, WidgetRegistry,
};
use silverwave_viz::{DrawCmd, RgbaColor, RingBufferAudioTap, VizKind, VizViewport};
use std::sync::{Arc, Mutex};

fn parse_err(result: Result<impl std::fmt::Debug, ReplError>) -> (String, Option<ByteSpan>) {
    match result {
        Err(ReplError::ParseError { message, span }) => (message, span),
        other => panic!("expected ParseError, got {other:?}"),
    }
}

#[test]
fn mini_errors_in_pattern_literals_surface_with_codes_and_absolute_spans() {
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"note("c4 e4")"#).unwrap();
    let generation = repl.state.eval_generation;

    // Unclosed `[` inside `s("…")`: mini diagnostic SW-E003, span mapped
    // back into the outer buffer (content starts at byte 3, `[` at +3).
    let (msg, span) = parse_err(repl.evaluate_buffer(r#"s("bd [sd")"#));
    assert!(msg.contains("SW-E003-UNCLOSED-OPENING-DELIMITER"), "{msg}");
    assert_eq!(span, Some(ByteSpan::new(6, 7)), "{msg}");
    // Hot-swap preservation: previous pattern still playing, generation kept.
    assert!(repl.is_playing());
    assert_eq!(repl.state.eval_generation, generation);
    assert_eq!(repl.state.source, r#"note("c4 e4")"#);

    // Malformed euclid tuple is a real mini parse error, not balance noise.
    let (msg, span) = parse_err(repl.evaluate_buffer(r#"note("c2(3,)")"#));
    assert!(msg.contains("SW-E016-MISSING-OPERAND"), "{msg}");
    assert_eq!(span, Some(ByteSpan::new(11, 11)), "{msg}");

    // Unclosed slowcat angle group inside the literal.
    let (msg, span) = parse_err(repl.evaluate_buffer(r#"s("<bd sd")"#));
    assert!(msg.contains("SW-E003-UNCLOSED-OPENING-DELIMITER"), "{msg}");
    assert_eq!(span, Some(ByteSpan::new(3, 4)), "{msg}");

    // Backtick literals are mini-parsed too.
    let (msg, _) = parse_err(repl.evaluate_buffer("s(`bd [sd`)"));
    assert!(msg.contains("SW-E003-UNCLOSED-OPENING-DELIMITER"), "{msg}");
}

#[test]
fn non_pattern_strings_are_not_mini_parsed() {
    let mut repl = ReplEngine::new();
    // `background: red; --x` is not valid mini, but `.markcss()` does not
    // take a pattern, so evaluation must succeed.
    repl.evaluate_buffer(r#"s("bd").markcss("background: red; --x: 1")"#)
        .unwrap();
    repl.evaluate_buffer(r#"s("bd").color("cyan")"#).unwrap();
    // Template interpolation is a host expression, not a mini literal.
    repl.evaluate_buffer("s(`bd ${dyn}`)").unwrap();
}

#[test]
fn balance_check_is_comment_and_quote_aware() {
    let mut repl = ReplEngine::new();
    // Delimiters inside comments do not unbalance the slice.
    repl.evaluate_buffer("// )\ns(\"bd\")").unwrap();
    repl.evaluate_buffer(r#"s("bd") /* ) ] */"#).unwrap();

    let (msg, span) = parse_err(repl.evaluate_buffer(r#"s("bd") /* oops"#));
    assert!(msg.contains("unclosed block comment"), "{msg}");
    assert_eq!(span, Some(ByteSpan::new(8, 10)), "{msg}");

    // Single-quoted strings are tracked (previously only `"` was).
    let (msg, _) = parse_err(repl.evaluate_buffer("s('bd"));
    assert_eq!(msg, "unclosed string literal");
    repl.evaluate_buffer("s('bd sd')").unwrap();
}

#[test]
fn invalid_evaluation_spans_error_explicitly_without_state_mutation() {
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd")"#).unwrap();

    let (msg, span) = parse_err(repl.evaluate_block(r#"s("bd")"#, ByteSpan::new(0, 999)));
    assert!(msg.contains("out of bounds"), "{msg}");
    assert_eq!(span, Some(ByteSpan::new(0, 999)));

    // `é` occupies bytes 4..6 in `s("bé")`; ending at 5 is mid-codepoint.
    let (msg, _) = parse_err(repl.evaluate_block("s(\"bé\")", ByteSpan::new(4, 5)));
    assert!(msg.contains("char boundary"), "{msg}");

    assert!(repl.is_playing());
    assert_eq!(repl.state.eval_generation, 1);
    assert_eq!(repl.state.source, r#"s("bd")"#);
    assert!(!repl.query_compiled_minis(0.0, 1.0).is_empty());
}

#[test]
fn block_evaluation_only_validates_and_compiles_its_slice() {
    let mut repl = ReplEngine::new();
    // Second line carries an invalid mini literal; evaluating only the
    // first line's span must succeed and compile only that line.
    let code = "s(\"bd\")\ns(\"sd [\")";
    repl.evaluate_block(code, ByteSpan::new(0, 7)).unwrap();
    let haps = repl.query_compiled_minis(0.0, 1.0);
    let values: Vec<&str> = haps.iter().map(|h| h.value.as_str()).collect();
    assert_eq!(values, ["bd"]);
}

#[test]
fn slider_arguments_are_validated_and_masked_in_strings() {
    let mut repl = ReplEngine::new();
    let code = r#"s("bd").gain(slider(abc, 0, 1))"#;
    let abc_at = code.find("abc").unwrap();
    let (msg, span) = parse_err(repl.evaluate_buffer(code));
    assert!(msg.contains("invalid slider argument `abc`"), "{msg}");
    assert_eq!(span, Some(ByteSpan::new(abc_at, abc_at + 3)), "{msg}");

    let (msg, _) = parse_err(repl.evaluate_buffer(r#"s("bd").gain(slider(0.5, 2, 1))"#));
    assert!(msg.contains("min must not exceed max"), "{msg}");

    let (msg, _) = parse_err(repl.evaluate_buffer(r#"s("bd").gain(slider(0.5, 0, 1, -0.1))"#));
    assert!(msg.contains("step must not be negative"), "{msg}");

    // Spaced numeric args are fine; a slider mentioned in a string is not a widget.
    let out = repl
        .evaluate_buffer(r#"s("bd").gain(slider( 0.5 , 0 , 1 , 0.1 ))"#)
        .unwrap();
    assert_eq!(out.widgets.len(), 1);
    let out = repl.evaluate_buffer(r#"s("bd")"#).unwrap();
    assert!(out.widgets.is_empty());
}

#[test]
fn compiled_minis_are_queryable_and_drive_anchor_frames() {
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"note("c4 e4 g4")"#).unwrap();
    let haps = repl.query_compiled_minis(0.0, 1.0);
    let values: Vec<&str> = haps.iter().map(|h| h.value.as_str()).collect();
    assert_eq!(values, ["c4", "e4", "g4"]);
    assert!((haps[0].start_cycle - 0.0).abs() < 1e-9);
    assert!((haps[2].start_cycle - 2.0 / 3.0).abs() < 1e-9);
    assert_eq!(haps[0].literal_span, ByteSpan::new(6, 14));
    assert_eq!(haps[0].source_span, ByteSpan::new(6, 8));

    // A later failed evaluation keeps the previously compiled patterns.
    assert!(repl.evaluate_buffer(r#"note("c4(3,)")"#).is_err());
    assert_eq!(repl.query_compiled_minis(0.0, 1.0).len(), 3);

    // Anchor frames are rendered from the anchor's own chain segment.
    let mut repl2 = ReplEngine::new();
    let out = repl2
        .evaluate_buffer(r#"note("c4 e4")._pianoroll()"#)
        .unwrap();
    assert_eq!(out.inline_viz_anchors.len(), 1);
    assert_eq!(out.inline_viz_anchors[0].kind, VizKind::Pianoroll);
    let anchor = out.inline_viz_anchors[0].clone();
    let viz_haps = repl2.viz_haps_for_anchor(&anchor, 0.0, 1.0);
    let midis: Vec<f32> = viz_haps.iter().map(|h| h.midi_pitch).collect();
    assert_eq!(midis, [60.0, 64.0]);
    let frame = repl2.render_anchor_frame(&anchor, 0.25);
    assert!(
        frame
            .iter()
            .any(|c| matches!(c, DrawCmd::FillRect { w, .. } if *w > 0.0)),
        "expected a filled note rect, got {frame:?}"
    );

    // Sample atoms have no pitch: a pianoroll over `s("bd sd")` draws only
    // the playhead instead of fabricated pitches.
    let mut repl3 = ReplEngine::new();
    let out = repl3.evaluate_buffer(r#"s("bd sd")._pianoroll()"#).unwrap();
    let anchor = out.inline_viz_anchors[0].clone();
    let frame = repl3.render_anchor_frame(&anchor, 0.5);
    assert_eq!(frame.len(), 1, "{frame:?}");
    assert!(matches!(frame[0], DrawCmd::Line { .. }));
}

#[test]
fn engine_debug_shows_compiled_literal_spans_without_the_pattern() {
    // Derived `Debug` for `ReplEngine` delegates to the hand-written
    // `CompiledMiniLiteral` debug (no pattern payload is printed).
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"note("c4 e4")"#).unwrap();
    let debug = format!("{repl:?}");
    assert!(
        debug.contains(
            "compiled_minis: [CompiledMiniLiteral { literal_span: ByteSpan { start: 6, end: 11 }"
        ),
        "{debug}"
    );
    // `finish_non_exhaustive`: the pattern payload never appears in the
    // compiled-literal debug segment (only in the plain `source` field).
    let compiled_segment = debug.split("compiled_minis:").nth(1).unwrap();
    assert!(!compiled_segment.contains("Pattern"), "{debug}");
}

#[test]
fn query_compiled_minis_rejects_nonfinite_and_empty_arcs() {
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"note("c4 e4")"#).unwrap();
    assert!(!repl.query_compiled_minis(0.0, 1.0).is_empty());
    // `Rational::from_f64_approx` returns `None` for non-finite bounds:
    // both the NaN and infinity variants must yield an empty result.
    for (begin, end) in [
        (f64::NAN, 1.0),
        (0.0, f64::NAN),
        (0.0, f64::INFINITY),
        (f64::NEG_INFINITY, 1.0),
    ] {
        assert!(
            repl.query_compiled_minis(begin, end).is_empty(),
            "{begin}..{end}"
        );
        assert!(
            repl.viz_haps_in_arc(begin, end).is_empty(),
            "{begin}..{end}"
        );
    }
    // Empty / inverted arcs are empty, not a panic or a fabricated span.
    assert!(repl.query_compiled_minis(1.0, 1.0).is_empty());
    assert!(repl.query_compiled_minis(2.0, 1.0).is_empty());
    assert!(repl.query_compiled_minis(0.5, 0.5).is_empty());
}

#[test]
fn preceding_callee_edge_shapes_are_not_mini_parsed() {
    let mut repl = ReplEngine::new();
    // Bare literal at offset 0 (no preceding byte at all) and after
    // leading whitespace only: no callee, so the mini-invalid `bd [`
    // content is never fed to the mini parser.
    repl.evaluate_buffer("\"bd [\"").unwrap();
    repl.evaluate_buffer("   \"bd [\"").unwrap();
    // Grouped literal: `(` precedes the quote but no identifier does.
    repl.evaluate_buffer(r#"("bd [")"#).unwrap();
    repl.evaluate_buffer(r#"( "bd [" )"#).unwrap();
    // Assignment literal: the byte before the quote is `=`, not `(`.
    repl.evaluate_buffer(r#"let label = "bd [";"#).unwrap();
    // Whitespace between head and `(` still resolves the callee.
    repl.evaluate_buffer(r#"s ("bd")"#).unwrap();
    repl.evaluate_buffer(r#"s( "bd" )"#).unwrap();
    // `$`-prefixed / suffixed non-pattern heads are not pattern heads,
    // even when their literal is mini-invalid.
    repl.evaluate_buffer(r#"$s("bd [")"#).unwrap();
    repl.evaluate_buffer(r#"mysound("bd [")"#).unwrap();
    // A real pattern head after whitespace *is* still mini-parsed.
    let (msg, _) = parse_err(repl.evaluate_buffer(r#"note ( "c4(3,)" )"#));
    assert!(msg.contains("SW-E016"), "{msg}");
}

#[test]
fn slider_masked_boundary_and_extra_arg_branches() {
    let mut repl = ReplEngine::new();
    // `slider(` inside a string or a comment is documentation, not a call:
    // evaluation succeeds, no widget is registered, and an unterminated
    // trailing line comment (no newline at EOF) masks to end-of-input.
    let out = repl
        .evaluate_buffer(r#"s("bd").markcss("slider(abc,0,1)")"#)
        .unwrap();
    assert!(out.widgets.is_empty());
    let out = repl
        .evaluate_buffer("// slider(abc,0,1)\ns(\"bd\")")
        .unwrap();
    assert!(out.widgets.is_empty());
    let out = repl.evaluate_buffer("s(\"bd\") /* slider(abc) */").unwrap();
    assert!(out.widgets.is_empty());
    let out = repl
        .evaluate_buffer(r#"s("bd") // slider(abc,0,1)"#)
        .unwrap();
    assert!(out.widgets.is_empty());
    assert!(out.inline_viz_anchors.is_empty());

    // Direct registry extraction: a masked `slider(` is skipped, the
    // next real slider keeps the next id.
    let mut reg = WidgetRegistry::new();
    let got = reg.extract_from_source(r#""slider(0.9,0,1)" slider(0.25,0,1,0.05)"#);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, 1);
    assert_eq!(got[0].value, 0.25);

    // Identifier-boundary guard: `myslider(` / `_slider(` are not
    // `slider(` calls, so their (invalid) arguments are not validated.
    repl.evaluate_buffer(r#"s("bd").gain(myslider(abc,0,1))"#)
        .unwrap();
    repl.evaluate_buffer(r#"s("bd").gain(_slider(abc,0,1))"#)
        .unwrap();
    repl.evaluate_buffer(r#"s("bd").gain($slider(abc,0,1))"#)
        .unwrap();

    // A fifth argument is ignored by validation (breaks before parsing
    // it), even when it is not numeric; the widget keeps step arg 4.
    let out = repl
        .evaluate_buffer(r#"s("bd").gain(slider(0.5,0,1,0.1,999))"#)
        .unwrap();
    assert_eq!(out.widgets.len(), 1);
    assert_eq!(out.widgets[0].step, 0.1);
    let out = repl
        .evaluate_buffer(r#"s("bd").gain(slider(0.5,0,1,0.1,abc))"#)
        .unwrap();
    assert_eq!(out.widgets.len(), 1);

    // Trailing line-comment tail also masks a viz anchor at EOF.
    repl.set_cps(0.5);
    let out = repl.evaluate_buffer("s(\"bd\") // ._pianoroll()").unwrap();
    assert!(out.inline_viz_anchors.is_empty());
}

#[test]
fn numeric_and_modified_atoms_become_viz_haps() {
    let mut repl = ReplEngine::new();
    // Plain numeric atoms (`n("60 …")`) parse as pitches directly.
    let out = repl
        .evaluate_buffer(r#"n("60 62 64")._pianoroll()"#)
        .unwrap();
    let anchor = out.inline_viz_anchors[0].clone();
    let midis: Vec<f32> = repl
        .viz_haps_for_anchor(&anchor, 0.0, 1.0)
        .iter()
        .map(|h| h.midi_pitch)
        .collect();
    assert_eq!(midis, [60.0, 62.0, 64.0]);

    // `60:2` (value:subdivision) keeps the numeric head pitch.
    let out = repl
        .evaluate_buffer(r#"n("60:2 62")._pianoroll()"#)
        .unwrap();
    let anchor = out.inline_viz_anchors[0].clone();
    let midis: Vec<f32> = repl
        .viz_haps_for_anchor(&anchor, 0.0, 1.0)
        .iter()
        .map(|h| h.midi_pitch)
        .collect();
    assert_eq!(midis, [60.0, 62.0]);

    // A modifier suffix (`@2`) on a note atom still resolves its pitch
    // via the bare-atom fallback rather than being dropped.
    let out = repl
        .evaluate_buffer(r#"note("c4@2 e4")._pianoroll()"#)
        .unwrap();
    let anchor = out.inline_viz_anchors[0].clone();
    let haps = repl.viz_haps_for_anchor(&anchor, 0.0, 1.0);
    assert!(
        haps.iter().any(|h| h.midi_pitch == 60.0),
        "expected c4 pitch among {haps:?}"
    );
}

#[test]
fn every_viz_kind_renders_or_honestly_empties_per_anchor() {
    let cases: [(&str, VizKind, &str); 6] = [
        (r#"note("c4 e4")._pianoroll()"#, VizKind::Pianoroll, "fill"),
        (r#"note("c4 e4")._punchcard()"#, VizKind::Punchcard, "fill"),
        (
            r#"note("c4 e4")._pitchwheel()"#,
            VizKind::Pitchwheel,
            "circle",
        ),
        (r#"note("c4 e4")._spiral()"#, VizKind::Spiral, "arc"),
        (r#"s("bd sd")._scope()"#, VizKind::Scope, "empty"),
        (r#"s("bd sd")._spectrum()"#, VizKind::Spectrum, "empty"),
    ];
    for (code, kind, expect) in cases {
        let mut repl = ReplEngine::new();
        let out = repl.evaluate_buffer(code).unwrap();
        assert_eq!(out.inline_viz_anchors.len(), 1, "{code}");
        assert_eq!(out.inline_viz_anchors[0].kind, kind, "{code}");
        let anchor = out.inline_viz_anchors[0].clone();
        let frame = repl.render_anchor_frame(&anchor, 0.25);
        let global = repl.render_global_frame(kind, 0.25);
        assert_eq!(frame, global, "{code}");
        match expect {
            "fill" => assert!(
                frame
                    .iter()
                    .any(|c| matches!(c, DrawCmd::FillRect { w, .. } if *w > 0.0)),
                "{code}: {frame:?}"
            ),
            "circle" => assert!(
                frame.iter().any(|c| matches!(c, DrawCmd::Circle { .. })),
                "{code}: {frame:?}"
            ),
            "arc" => assert!(
                frame.iter().any(|c| matches!(c, DrawCmd::Arc { .. })),
                "{code}: {frame:?}"
            ),
            _ => assert!(frame.is_empty(), "{code}: tap-less kind must be empty"),
        }
    }

    // `_tscope` is an alias anchor of kind `Scope`.
    let mut repl = ReplEngine::new();
    let out = repl.evaluate_buffer(r#"s("bd")._tscope()"#).unwrap();
    assert_eq!(out.inline_viz_anchors[0].kind, VizKind::Scope);
    assert!(
        repl.render_anchor_frame(&out.inline_viz_anchors[0], 0.0)
            .is_empty()
    );
}

#[test]
fn anchor_segments_split_the_pattern_chain_at_each_anchor() {
    let mut repl = ReplEngine::new();
    let out = repl
        .evaluate_buffer(r#"note("c4")._pianoroll() note("e4")._pianoroll()"#)
        .unwrap();
    assert_eq!(out.inline_viz_anchors.len(), 2);
    let first: Vec<f32> = repl
        .viz_haps_for_anchor(&out.inline_viz_anchors[0], 0.0, 1.0)
        .iter()
        .map(|h| h.midi_pitch)
        .collect();
    let second: Vec<f32> = repl
        .viz_haps_for_anchor(&out.inline_viz_anchors[1], 0.0, 1.0)
        .iter()
        .map(|h| h.midi_pitch)
        .collect();
    assert_eq!(first, [60.0]);
    assert_eq!(second, [64.0]);
    // Global view still sees both literals.
    let global: Vec<f32> = repl
        .viz_haps_in_arc(0.0, 1.0)
        .iter()
        .map(|h| h.midi_pitch)
        .collect();
    assert_eq!(global, [60.0, 64.0]);
}

#[test]
fn anchors_inside_comments_are_not_extracted() {
    let mut repl = ReplEngine::new();
    let out = repl.evaluate_buffer("// ._pianoroll()\ns(\"bd\")").unwrap();
    assert!(out.inline_viz_anchors.is_empty());
}

#[test]
fn every_quoted_literal_is_highlighted_with_escape_aware_spans() {
    let mut repl = ReplEngine::new();
    // Two pattern literals on one line plus one in a comment.
    repl.evaluate_buffer("// s(\"nope\")\ns(\"bd sd\") note(\"c4\")")
        .unwrap();
    let spans: Vec<ByteSpan> = repl
        .state
        .active_highlights
        .iter()
        .map(|h| h.span)
        .collect();
    assert_eq!(spans.len(), 2, "{spans:?}");
    assert_eq!(&repl.state.source[spans[0].start..spans[0].end], "bd sd");
    assert_eq!(&repl.state.source[spans[1].start..spans[1].end], "c4");

    // Escaped quote inside the literal does not close it early; the
    // span covers the raw escape bytes (`b\"d`).
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("b\"d")"#).unwrap();
    assert_eq!(repl.state.active_highlights.len(), 1);
    let span = repl.state.active_highlights[0].span;
    assert_eq!(span, ByteSpan::new(3, 7));
    assert_eq!(&repl.state.source[span.start..span.end], r#"b\"d"#);

    // Quotes inside another string do not double-count: the outer
    // assignment literal is one highlight, `sd` is the other.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"let x = "s(\"bd\")"; s("sd")"#)
        .unwrap();
    let texts: Vec<String> = repl
        .state
        .active_highlights
        .iter()
        .map(|h| repl.state.source[h.span.start..h.span.end].to_string())
        .collect();
    assert_eq!(texts, [r#"s(\"bd\")"#, "sd"]);

    // Block evaluation highlights only the evaluated slice, with
    // absolute spans into the full buffer.
    let mut repl = ReplEngine::new();
    let code = "s(\"bd\")\ns(\"sd\")";
    repl.evaluate_block(code, ByteSpan::new(0, 7)).unwrap();
    assert_eq!(repl.state.active_highlights.len(), 1);
    assert_eq!(repl.state.active_highlights[0].span, ByteSpan::new(3, 5));
}

#[test]
fn highlight_styles_come_from_color_and_markcss_chain_suffixes() {
    let amber = RgbaColor::new(255, 202, 40, 255);
    let mut repl = ReplEngine::new();
    // `.color()` after an intervening transform still styles the
    // pattern literal; the following bare literal keeps the default.
    repl.evaluate_buffer("s(\"bd\").gain(0.5).color(\"cyan\")\ns(\"sd\")")
        .unwrap();
    let highlights = &repl.state.active_highlights;
    assert_eq!(highlights[0].style.color, RgbaColor::new(0, 255, 255, 255));
    assert_eq!(
        highlights[highlights.len() - 1].style.color,
        amber,
        "later bare literal must not inherit the earlier chain style"
    );

    let mut repl = ReplEngine::new();
    repl.evaluate_buffer("s(\"bd\").color(\"red\").markcss(\"background: blue\")")
        .unwrap();
    let style = &repl.state.active_highlights[0].style;
    assert_eq!(style.color, RgbaColor::new(255, 0, 0, 255));
    assert_eq!(
        style.native.background,
        Some(RgbaColor::new(0, 0, 255, 255))
    );
    assert_eq!(style.mark_css_raw.as_deref(), Some("background:blue"));

    // Patterned colour: first parseable token wins for the highlight.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer("s(\"bd\").color(\"cyan magenta\")")
        .unwrap();
    assert_eq!(
        repl.state.active_highlights[0].style.color,
        RgbaColor::new(0, 255, 255, 255)
    );
}

#[test]
fn quoted_highlights_are_capped() {
    let mut repl = ReplEngine::new();
    let code = "s(\"bd\") ".repeat(MAX_QUOTED_TOKEN_HIGHLIGHTS + 44);
    repl.evaluate_buffer(&code).unwrap();
    assert_eq!(
        repl.state.active_highlights.len(),
        MAX_QUOTED_TOKEN_HIGHLIGHTS
    );
}

#[test]
fn regex_literals_do_not_unbalance_but_division_and_comments_still_work() {
    let mut repl = ReplEngine::new();
    for ok in [
        "s(\"bd\").pattern(/a(b/)",
        "let r = /[/]/; s(\"bd\")",
        "let r = /a\\/b(c/gi; s(\"bd\")",
        "let x = 8 / 2; s(\"bd\")",
        "let x = a / b / c; s(\"bd\")",
        "let f = () => { return /a(b/; }; s(\"bd\")",
        "// /a(b/\ns(\"bd\")",
        "s(\"bd\") /* ) ] } */",
        "let label = \"/[/\"; s(\"bd\")",
    ] {
        repl.evaluate_buffer(ok)
            .unwrap_or_else(|e| panic!("{ok:?} -> {e:?}"));
    }
    // Real imbalance around a regex/division still errors.
    assert!(repl.evaluate_buffer("s(/a(b/").is_err());
    assert!(repl.evaluate_buffer("let x = 8 / 2; (").is_err());
    assert!(repl.evaluate_buffer("// ) \ns(\"bd\"").is_err());
}

#[test]
fn scope_and_spectrum_render_from_the_installed_audio_tap() {
    let mut repl = ReplEngine::new();
    let out = repl
        .evaluate_buffer(r#"s("bd")._scope() s("sd")._spectrum()"#)
        .unwrap();
    assert_eq!(out.inline_viz_anchors.len(), 2);
    // No tap: both kinds honestly empty (anchor and global alike).
    for anchor in &out.inline_viz_anchors {
        assert!(repl.render_anchor_frame(anchor, 0.0).is_empty());
        assert!(repl.render_global_frame(anchor.kind, 0.0).is_empty());
    }

    // Install a tap with a known waveform/spectrum.
    let tap = Arc::new(Mutex::new(RingBufferAudioTap {
        // No rising trigger crossing in the first half, so scope
        // alignment keeps all four points.
        time_samples: vec![0.5, 0.25, -0.5, -0.25],
        spectrum_bins_db: vec![-10.0, -40.0, -80.0],
        sample_rate: 48_000,
    }));
    repl.set_audio_tap(Some(tap.clone()));
    assert!(repl.has_audio_tap());
    let scope_anchor = &out.inline_viz_anchors[0];
    let spectrum_anchor = &out.inline_viz_anchors[1];
    let scope = repl.render_anchor_frame(scope_anchor, 0.0);
    assert_eq!(scope.len(), 1, "{scope:?}");
    assert!(matches!(&scope[0], DrawCmd::Polyline { points, .. } if points.len() == 4));
    let spectrum = repl.render_global_frame(VizKind::Spectrum, 0.0);
    assert_eq!(spectrum.len(), 1, "{spectrum:?}");
    assert!(matches!(&spectrum[0], DrawCmd::Polyline { points, .. } if points.len() == 3));
    // Anchor/global parity for tap kinds too.
    assert_eq!(repl.render_anchor_frame(spectrum_anchor, 0.0), spectrum);

    // Sized viewport path: geometry follows the caller's viewport.
    let viewport = VizViewport {
        width: 400.0,
        height: 100.0,
        ..VizViewport::default()
    };
    let sized = repl.render_global_frame_with_viewport(VizKind::Scope, 0.0, &viewport);
    assert!(matches!(&sized[0], DrawCmd::Polyline { points, .. }
        if points.iter().all(|(x, y)| *x <= 400.0 && *y <= 100.0)));
    let sized2 = repl.render_anchor_frame_sized(scope_anchor, 0.0, 200.0, 50.0);
    assert!(matches!(&sized2[0], DrawCmd::Polyline { points, .. }
        if points.iter().all(|(x, y)| *x <= 200.0 && *y <= 50.0)));

    // Writes through the shared handle are visible to the next frame.
    tap.lock().unwrap().time_samples[1] = -1.0;
    let updated = repl.render_global_frame(VizKind::Scope, 0.0);
    assert_ne!(updated, scope);

    // Clearing the tap restores honest emptiness.
    repl.set_audio_tap(None);
    assert!(!repl.has_audio_tap());
    assert!(repl.render_global_frame(VizKind::Scope, 0.0).is_empty());
    assert!(repl.render_global_frame(VizKind::Spectrum, 0.0).is_empty());
}

#[test]
fn advance_cycle_only_moves_the_playhead_while_playing() {
    let mut repl = ReplEngine::new();
    // Stopped: no advance, whatever the delta.
    assert!(!repl.advance_cycle(1.0));
    assert_eq!(repl.now_cycles(), 0.0);

    repl.evaluate_buffer(r#"s("bd")"#).unwrap();
    repl.set_cps(0.5);
    assert!(repl.advance_cycle(2.0));
    assert!((repl.now_cycles() - 1.0).abs() < 1e-12);
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(!repl.advance_cycle(bad), "{bad}");
    }
    assert!((repl.now_cycles() - 1.0).abs() < 1e-12);

    // Halted again: frozen.
    repl.halt();
    assert!(!repl.advance_cycle(2.0));
    assert!((repl.now_cycles() - 1.0).abs() < 1e-12);
}

#[test]
fn audio_tap_getter_sized_global_and_empty_tap_frames() {
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd")"#).unwrap();
    // Getter mirrors the setter: None before install, the same shared
    // handle after.
    assert!(repl.audio_tap().is_none());
    let tap = Arc::new(Mutex::new(RingBufferAudioTap {
        time_samples: vec![0.5, -0.5],
        spectrum_bins_db: vec![-20.0],
        sample_rate: 48_000,
    }));
    repl.set_audio_tap(Some(tap.clone()));
    let got = repl.audio_tap().expect("installed tap");
    assert_eq!(got.lock().unwrap().time_samples, vec![0.5, -0.5]);

    // render_global_frame_sized agrees with the viewport-taking form,
    // and its geometry is bounded by the requested size.
    let sized = repl.render_global_frame_sized(VizKind::Scope, 0.0, 200.0, 50.0);
    let via_viewport = repl.render_global_frame_with_viewport(
        VizKind::Scope,
        0.0,
        &VizViewport {
            width: 200.0,
            height: 50.0,
            ..VizViewport::default()
        },
    );
    assert_eq!(sized, via_viewport);

    // An installed but empty tap renders honest emptiness for both
    // tap-driven kinds (no fabricated waveform/spectrum).
    repl.set_audio_tap(Some(Arc::new(Mutex::new(RingBufferAudioTap {
        time_samples: Vec::new(),
        spectrum_bins_db: Vec::new(),
        sample_rate: 48_000,
    }))));
    assert!(repl.has_audio_tap());
    assert!(repl.render_global_frame(VizKind::Scope, 0.0).is_empty());
    assert!(repl.render_global_frame(VizKind::Spectrum, 0.0).is_empty());
    assert!(
        repl.render_global_frame_sized(VizKind::Spectrum, 0.0, 10.0, 10.0)
            .is_empty()
    );
}

#[test]
fn poisoned_audio_tap_lock_renders_empty_instead_of_panicking() {
    // Poison the tap mutex by panicking in a thread while holding it;
    // Scope/Spectrum frames then honestly render nothing.
    let tap = Arc::new(Mutex::new(RingBufferAudioTap {
        time_samples: vec![0.5, -0.5],
        spectrum_bins_db: vec![-20.0],
        sample_rate: 48_000,
    }));
    let poisoner = {
        let tap = tap.clone();
        std::thread::spawn(move || {
            let _guard = tap.lock().unwrap();
            panic!("poison the audio tap lock");
        })
    };
    assert!(poisoner.join().is_err(), "poisoning thread must panic");

    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd")"#).unwrap();
    repl.set_audio_tap(Some(tap));
    assert!(repl.render_global_frame(VizKind::Scope, 0.0).is_empty());
    assert!(repl.render_global_frame(VizKind::Spectrum, 0.0).is_empty());
}

#[test]
fn tracker_tokens_ignore_duplicate_suffix_segments() {
    // Duplicate `:v…` volume segments and duplicate instrument
    // segments hit the tracker's ignore arm: the first volume and
    // first instrument win, empty segments are skipped outright.
    let view =
        silverwave_gui::TrackerPhraseView::from_mini_pattern("bd:3:v32:v10 sd:4:5 c4::v40", "bd");
    assert_eq!(view.rows.len(), 3);
    assert_eq!(view.rows[0].instrument, "3");
    assert_eq!(view.rows[0].volume_hex, 0x32);
    assert_eq!(view.rows[1].instrument, "4");
    assert_eq!(view.rows[1].volume_hex, 0x64, "default unity volume");
    assert_eq!(
        view.rows[2].instrument, "bd",
        "empty segment keeps the default"
    );
    assert_eq!(view.rows[2].volume_hex, 0x40);
    assert_eq!(view.to_mini_pattern(), "bd:3:v32 sd:4 c4:v40");
}

#[test]
fn highlight_chain_walks_property_access_and_trailing_dot() {
    // Property accesses (`.foo.bar`) in a chain do not stop the
    // style walk: the later `.color()` still lands on the literal.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd").foo.bar.color("cyan")"#)
        .unwrap();
    let style = &repl.state.active_highlights[0].style;
    assert_eq!(style.color, RgbaColor::new(0, 255, 255, 255));

    // A trailing chain dot at end of input ends the walk cleanly
    // with the default color (no identifier follows it).
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd")."#).unwrap();
    let style = &repl.state.active_highlights[0].style;
    assert_eq!(style.color, RgbaColor::new(255, 202, 40, 255));
}

#[test]
fn method_chains_apply_to_compiled_literals() {
    // Strudel-style chains after the literal must transform the compiled
    // pattern used for playback/viz, not only feed highlight styles.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd sd").fast(2)"#).unwrap();
    assert_eq!(repl.query_compiled_minis(0.0, 1.0).len(), 4);

    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd").euclid(3,8)"#).unwrap();
    assert_eq!(repl.query_compiled_minis(0.0, 1.0).len(), 3);

    // Control-only chains leave the string pattern untouched (no panic,
    // literal still compiled) — controls live on the transpiler path.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd sd").lpf(900).gain(0.5)"#)
        .unwrap();
    assert_eq!(repl.query_compiled_minis(0.0, 1.0).len(), 2);
}

#[test]
fn control_chains_surface_on_snapshots_with_controls() {
    use silverwave_core::Value;

    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd sd").lpf(900).gain(0.5)"#)
        .unwrap();
    let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
    assert_eq!(wrapped.len(), 2);
    // Deref exposes the plain snapshot fields transparently.
    assert_eq!(wrapped[0].value, "bd");
    assert_eq!(wrapped[1].snapshot.value, "sd");
    for w in &wrapped {
        assert_eq!(w.control_f64("lpf"), Some(900.0), "{w:?}");
        assert_eq!(w.control_f64("gain"), Some(0.5), "{w:?}");
        assert_eq!(w.controls.get("lpf"), Some(&Value::Float(900.0)));
        assert_eq!(w.controls.get("gain"), Some(&Value::Float(0.5)));
        // The sound key stays in `value`, not in the params map.
        assert!(!w.controls.contains_key("s"), "{w:?}");
    }

    // The plain snapshot query is unchanged: same values/spans, no panic.
    let plain = repl.query_compiled_minis(0.0, 1.0);
    let plain_values: Vec<&str> = plain.iter().map(|h| h.value.as_str()).collect();
    assert_eq!(plain_values, ["bd", "sd"]);
    assert_eq!(plain[0].literal_span, wrapped[0].snapshot.literal_span);
    assert_eq!(plain[0].source_span, wrapped[0].snapshot.source_span);

    // Plain literals report empty controls on every hap.
    let mut repl2 = ReplEngine::new();
    repl2.evaluate_buffer(r#"s("bd sd")"#).unwrap();
    let wrapped2 = repl2.query_compiled_minis_with_controls(0.0, 1.0);
    assert_eq!(wrapped2.len(), 2);
    assert!(
        wrapped2.iter().all(|w| w.controls.is_empty()),
        "{wrapped2:?}"
    );

    // Viz haps are unaffected by control chains on note literals.
    let mut repl3 = ReplEngine::new();
    repl3.evaluate_buffer(r#"note("c4 e4").lpf(900)"#).unwrap();
    let midis: Vec<f32> = repl3
        .viz_haps_in_arc(0.0, 1.0)
        .iter()
        .map(|h| h.midi_pitch)
        .collect();
    assert_eq!(midis, [60.0, 64.0]);
}

#[test]
fn combinator_and_control_chain_apply_both_on_snapshots() {
    use silverwave_core::Value;

    // `fast(2)` quadruples the haps in cycle 0 AND `lpf(900)` lands on each.
    let mut repl = ReplEngine::new();
    repl.evaluate_buffer(r#"s("bd sd").fast(2).lpf(900)"#)
        .unwrap();
    let wrapped = repl.query_compiled_minis_with_controls(0.0, 1.0);
    assert_eq!(wrapped.len(), 4, "{wrapped:?}");
    let values: Vec<&str> = wrapped.iter().map(|w| w.value.as_str()).collect();
    assert_eq!(values, ["bd", "sd", "bd", "sd"]);
    let starts: Vec<f64> = wrapped.iter().map(|w| w.start_cycle).collect();
    for (got, want) in starts.iter().zip([0.0, 0.25, 0.5, 0.75]) {
        assert!((got - want).abs() < 1e-9, "{starts:?}");
    }
    assert!(wrapped.iter().all(|w| w.control_f64("lpf") == Some(900.0)));

    // Order flipped still applies both (`lpf` before `fast`).
    let mut repl2 = ReplEngine::new();
    repl2
        .evaluate_buffer(r#"s("bd sd").lpf(900).fast(2)"#)
        .unwrap();
    let wrapped2 = repl2.query_compiled_minis_with_controls(0.0, 1.0);
    assert_eq!(wrapped2.len(), 4, "{wrapped2:?}");
    assert!(wrapped2.iter().all(|w| w.control_f64("lpf") == Some(900.0)));

    // Glide setters ride the same aux-control path.
    let mut repl3 = ReplEngine::new();
    repl3
        .evaluate_buffer(r#"s("bd").glide(0.5, linear)"#)
        .unwrap();
    let wrapped3 = repl3.query_compiled_minis_with_controls(0.0, 1.0);
    assert_eq!(wrapped3.len(), 1, "{wrapped3:?}");
    // Duration round-trips through rational time, so compare approx.
    let glide_dur = wrapped3[0].control_f64("glide").expect("glide control");
    assert!((glide_dur - 0.5).abs() < 1e-6, "{glide_dur}");
    assert_eq!(
        wrapped3[0].controls.get("glide_curve"),
        Some(&Value::String("linear".to_string()))
    );
}
