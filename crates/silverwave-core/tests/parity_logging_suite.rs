//! Parity: Pattern logging (`log`/`logValues`/`log_with`), first-cycle
//! accessors, `stringifyValues`, and the `scope` marker — tags must be
//! attached without altering hap spans or values.

#![forbid(unsafe_code)]

use silverwave_core::{ControlMap, Hap, IntoPattern, Pattern, Time, Value, fastcat, pure};
use std::sync::{Arc, Mutex};

fn haps<T: Clone + 'static>(pat: &Pattern<T>, begin: i64, end: i64) -> Vec<Hap<T>> {
    pat.query_arc(Time::from_integer(begin), Time::from_integer(end))
}

fn spans_values<T: Clone + 'static>(pat: &Pattern<T>) -> Vec<(Time, Time, T)> {
    haps(pat, 0, 1)
        .iter()
        .map(|h| {
            (
                h.whole_or_part().begin,
                h.whole_or_part().end,
                h.value.clone(),
            )
        })
        .collect()
}

#[test]
fn log_values_tags_without_altering_spans_or_values() {
    let base = fastcat(vec![pure("bd"), pure("sd")]);
    let logged = base.log_values();
    let want = spans_values(&base);
    let got_haps = haps(&logged, 0, 1);
    assert_eq!(spans_values(&logged), want);
    assert_eq!(got_haps.len(), 2);
    assert!(
        got_haps[0].context.tags.contains("log:\"bd\""),
        "{got_haps:?}"
    );
    assert!(
        got_haps[1].context.tags.contains("log:\"sd\""),
        "{got_haps:?}"
    );
}

#[test]
fn log_and_log_named_tag_with_span_and_name() {
    let base = fastcat(vec![pure(1), pure(2)]);
    let got = haps(&base.log(), 0, 1);
    assert_eq!(spans_values(&base.log()), spans_values(&base));
    assert!(
        got.iter()
            .any(|h| h.context.tags.iter().any(|t| t.starts_with("log:"))),
        "{got:?}"
    );
    let named = haps(&base.log_named("drums"), 0, 1);
    assert!(named[0].context.tags.contains("log:drums:1"), "{named:?}");
    assert!(named[1].context.tags.contains("log:drums:2"), "{named:?}");
}

#[test]
fn log_with_sink_receives_lines_and_tags() {
    let base = fastcat(vec![pure("bd"), pure("sd")]);
    let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_lines = Arc::clone(&lines);
    let logged = base.log_with(move |line| sink_lines.lock().unwrap().push(line.to_string()));
    let got_haps = haps(&logged, 0, 1);
    // Single query above (sink fires per query); spans still match base.
    let got_spans: Vec<(Time, Time, &str)> = got_haps
        .iter()
        .map(|h| (h.whole_or_part().begin, h.whole_or_part().end, h.value))
        .collect();
    let want_spans: Vec<(Time, Time, &str)> = haps(&base, 0, 1)
        .iter()
        .map(|h| (h.whole_or_part().begin, h.whole_or_part().end, h.value))
        .collect();
    assert_eq!(got_spans, want_spans);
    assert!(
        got_haps
            .iter()
            .all(|h| h.context.tags.iter().any(|t| t.starts_with("log:")))
    );
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("[hap] "), "{lines:?}");
    assert!(lines[0].contains("\"bd\""), "{lines:?}");
    assert!(lines[0].contains(" - "), "line carries span: {lines:?}");
}

#[test]
fn log_values_with_sink_receives_value_lines() {
    let base = fastcat(vec![pure(7), pure(8)]);
    let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_lines = Arc::clone(&lines);
    let logged =
        base.log_values_with(move |line| sink_lines.lock().unwrap().push(line.to_string()));
    let got = haps(&logged, 0, 1);
    let got_vals: Vec<i32> = got.iter().map(|h| h.value).collect();
    assert_eq!(got_vals, vec![7, 8]);
    assert!(got[0].context.tags.contains("log:7"), "{got:?}");
    let lines = lines.lock().unwrap();
    assert_eq!(lines.as_slice(), ["[hap] 7", "[hap] 8"]);
}

#[test]
fn first_cycle_values_match_first_cycle_haps() {
    let pat = fastcat(vec![pure(1), pure(2), pure(3)]);
    let expect: Vec<i32> = pat.first_cycle().iter().map(|h| h.value).collect();
    assert_eq!(pat.first_cycle_values(), expect);
    assert_eq!(pat.first_cycle_values(), vec![1, 2, 3]);
}

#[test]
fn show_first_cycle_tags_only_first_cycle_haps() {
    let pat = fastcat(vec![pure(1), pure(2)]).show_first_cycle();
    // Two cycles: cycle 0 haps tagged, repeated cycle 1 haps not.
    let got = haps(&pat, 0, 2);
    assert_eq!(got.len(), 4, "{got:?}");
    assert!(got[0].context.tags.contains("showFirstCycle"), "{got:?}");
    assert!(got[1].context.tags.contains("showFirstCycle"), "{got:?}");
    assert!(!got[2].context.tags.contains("showFirstCycle"), "{got:?}");
    assert!(!got[3].context.tags.contains("showFirstCycle"), "{got:?}");
    assert_eq!(spans_values(&pat), {
        let base = fastcat(vec![pure(1), pure(2)]);
        spans_values(&base)
    });
}

#[test]
fn show_first_cycle_values_render_value_and_span() {
    let pat = fastcat(vec![pure("bd"), pure("sd")]);
    let shown = pat.show_first_cycle_values();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(
        shown[0].contains("bd") && shown[0].contains(" - "),
        "{shown:?}"
    );
    assert!(shown[1].contains("sd"), "{shown:?}");
}

#[test]
fn stringify_values_on_value_pattern() {
    let pat: Pattern<Value> = pure(Value::String("bd".to_string()));
    let got = haps(&pat.stringify_values(), 0, 1);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].value, "bd");
    assert_eq!(got[0].whole_or_part().begin, Time::zero());

    let num: Pattern<Value> = pure(Value::Int(3));
    assert_eq!(haps(&num.stringify_values(), 0, 1)[0].value, "3");

    let via_into: Pattern<Value> = Value::from("cp").into_pattern();
    assert_eq!(haps(&via_into.stringify_values(), 0, 1)[0].value, "cp");
}

#[test]
fn stringify_values_on_control_pattern() {
    let mut map = ControlMap::new();
    map.insert("s".to_string(), Value::String("bd".to_string()));
    map.insert("gain".to_string(), Value::Float(0.5));
    let pat = pure(map);
    let got = haps(&pat.stringify_values(), 0, 1);
    assert_eq!(got.len(), 1);
    assert!(got[0].value.contains("s:bd"), "{}", got[0].value);
    assert!(got[0].value.contains("gain:0.5"), "{}", got[0].value);
}

#[test]
fn stringify_values_with_generic_formatter() {
    let pat = fastcat(vec![pure(1), pure(2)]);
    let got: Vec<String> = haps(&pat.stringify_values_with(|v| format!("n={v}")), 0, 1)
        .into_iter()
        .map(|h| h.value)
        .collect();
    assert_eq!(got, vec!["n=1", "n=2"]);
}

#[test]
fn scope_marker_tags_every_hap() {
    let base = fastcat(vec![pure("bd"), pure("sd")]);
    let scoped = base.scope();
    let got = haps(&scoped, 0, 1);
    assert!(
        got.iter().all(|h| h.context.tags.contains("scope")),
        "{got:?}"
    );
    assert_eq!(spans_values(&scoped), spans_values(&base));
}
