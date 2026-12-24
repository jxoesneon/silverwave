//! Core `Pattern<T>` functional representation, query transformations, Dual-Timeframe
//! controller queries (`PP-04`), and Universal `IntoPattern<T>` argument lifting (`PP-06`).

use crate::combinators::{fastcat, pure, silence};
use crate::rational::Time;
use crate::span::{Context, Hap, SourceLocation, TimeSpan};
use crate::value::{ControlMap, NoteValue, QueryContext, State, Value};
use alloc::string::{String, ToString};
use alloc::sync::Arc as StdArc;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Debug;

/// Query function type: pure, deterministic mapping from `State` to `Vec<Hap<T>>`.
pub type QueryFn<T> = dyn Fn(&State) -> Vec<Hap<T>> + Send + Sync + 'static;

/// A pattern of control parameter maps, matching TidalCycles `ControlPattern`.
pub type ControlPattern = Pattern<ControlMap>;

/// Core pattern representation. Cloning is `O(1)` via atomic reference counting.
pub struct Pattern<T> {
    query_fn: StdArc<QueryFn<T>>,
}

impl<T> Clone for Pattern<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            query_fn: StdArc::clone(&self.query_fn),
        }
    }
}

impl<T: 'static> Pattern<T> {
    /// Constructs a `Pattern<T>` from a pure query function.
    #[inline]
    pub fn new<F>(f: F) -> Self
    where
        F: Fn(&State) -> Vec<Hap<T>> + Send + Sync + 'static,
    {
        Self {
            query_fn: StdArc::new(f),
        }
    }

    /// Executes the pattern query for the given `State`.
    #[inline]
    pub fn query(&self, state: &State) -> Vec<Hap<T>> {
        (self.query_fn)(state)
    }

    /// Executes the pattern query with an explicit `QueryContext` (`PP-04`).
    #[inline]
    pub fn query_with_context(&self, ctx: &QueryContext) -> Vec<Hap<T>> {
        let state = State {
            span: ctx.local_span,
            controls: ControlMap::new(),
            query_context: ctx.clone(),
        };
        self.query(&state)
    }

    /// Convenience helper: queries `[begin, end)` with an empty `ControlMap`.
    pub fn query_arc(&self, begin: Time, end: Time) -> Vec<Hap<T>> {
        let Some(span) = TimeSpan::new(begin, end) else {
            return Vec::new();
        };
        let mut haps = Vec::new();
        let base_state = State::new(span);
        for sub in span.split_cycles() {
            let sub_state = base_state.with_span(sub);
            haps.extend(self.query(&sub_state));
        }
        haps
    }

    /// Queries `[0, 1)` (the first cycle) with an empty `ControlMap`.
    #[inline]
    pub fn first_cycle(&self) -> Vec<Hap<T>> {
        self.query_arc(Time::zero(), Time::one())
    }

    /// Splits the query `state.span` at cycle boundaries, queries each cycle independently,
    /// and concatenates the results while preserving `state.query_context.global_span` (`PP-04`).
    pub fn split_queries(&self) -> Self {
        let pat = self.clone();
        Self::new(move |state: &State| {
            let local_cycles = state.span.split_cycles();
            let global_cycles = state.query_context.global_span.split_cycles();
            let mut out = Vec::new();
            for (idx, sub) in local_cycles.into_iter().enumerate() {
                let mut sub_state = state.with_span(sub);
                if let Some(&g_sub) = global_cycles.get(idx).or_else(|| global_cycles.last()) {
                    sub_state.query_context.global_span = g_sub;
                }
                out.extend(pat.query(&sub_state));
            }
            out
        })
    }

    /// Transforms the `State` before passing it to `self.query`.
    pub fn with_query_state<F>(&self, f: F) -> Self
    where
        F: Fn(&State) -> State + Send + Sync + 'static,
    {
        let pat = self.clone();
        Self::new(move |state| pat.query(&f(state)))
    }

    /// Transforms the query `TimeSpan` (`local_span`) before passing it to `self.query`
    /// while preserving `global_span` (`PP-04`).
    pub fn with_query_span<F>(&self, f: F) -> Self
    where
        F: Fn(TimeSpan) -> TimeSpan + Send + Sync + 'static,
    {
        let pat = self.clone();
        Self::new(move |state| {
            let new_span = f(state.span);
            if new_span.begin >= new_span.end {
                return Vec::new();
            }
            pat.query(&state.with_span(new_span))
        })
    }

    /// Transforms both `begin` and `end` of the query `TimeSpan` using `f`.
    pub fn with_query_time<F>(&self, f: F) -> Self
    where
        F: Fn(Time) -> Time + Send + Sync + 'static,
    {
        self.with_query_span(move |s| s.with_time(&f))
    }

    /// Transforms each `Hap<T>` returned by `self.query`.
    pub fn with_hap<U, F>(&self, f: F) -> Pattern<U>
    where
        U: 'static,
        F: Fn(Hap<T>) -> Hap<U> + Send + Sync + 'static,
    {
        let pat = self.clone();
        Pattern::new(move |state| pat.query(state).into_iter().map(&f).collect())
    }

    /// Transforms both `whole` and `part` spans of every returned `Hap<T>`.
    pub fn with_hap_span<F>(&self, f: F) -> Self
    where
        F: Fn(TimeSpan) -> TimeSpan + Send + Sync + 'static,
    {
        self.with_hap(move |hap| hap.with_span(&f))
    }

    /// Transforms both `begin` and `end` of `whole` and `part` spans of every returned `Hap<T>`.
    pub fn with_hap_time<F>(&self, f: F) -> Self
    where
        F: Fn(Time) -> Time + Send + Sync + 'static,
    {
        self.with_hap_span(move |s| s.with_time(&f))
    }

    /// Filters returned `Hap<T>`s by predicate `f`.
    pub fn filter_haps<F>(&self, f: F) -> Self
    where
        F: Fn(&Hap<T>) -> bool + Send + Sync + 'static,
    {
        let pat = self.clone();
        Self::new(move |state| pat.query(state).into_iter().filter(|h| f(h)).collect())
    }

    /// Filters returned `Hap<T>`s by their values.
    pub fn filter_values<F>(&self, f: F) -> Self
    where
        F: Fn(&T) -> bool + Send + Sync + 'static,
    {
        self.filter_haps(move |h| f(&h.value))
    }

    /// Attaches a `SourceLocation` to every `Hap` emitted by `self`.
    pub fn with_loc(&self, loc: SourceLocation) -> Self {
        self.with_hap(move |mut h| {
            if !h.context.locations.contains(&loc) {
                h.context.locations.push(loc);
            }
            h
        })
    }

    /// Attaches a string tag to every `Hap` emitted by `self`.
    pub fn tag(&self, label: &str) -> Self {
        let label_str = label.to_string();
        self.with_hap(move |mut h| {
            h.context.tags.insert(label_str.clone());
            h
        })
    }

    /// Transforms every hap's `Context` with `f` (Strudel `withContext`).
    pub fn with_context<F>(&self, f: F) -> Self
    where
        F: Fn(&Context) -> Context + Send + Sync + 'static,
    {
        self.with_hap(move |mut h| {
            h.context = f(&h.context);
            h
        })
    }

    /// Replaces every hap's `Context` with `ctx` (Strudel `setContext`).
    pub fn set_context(&self, ctx: Context) -> Self {
        self.with_hap(move |mut h| {
            h.context = ctx.clone();
            h
        })
    }

    /// Clears every hap's `Context` to empty (Strudel `stripContext`).
    pub fn strip_context(&self) -> Self {
        self.set_context(Context::empty())
    }

    /// Strudel `logValues()` parity: tags every hap with `log:<debug-of-value>`
    /// in its `Context`, leaving spans and values untouched. Requires no
    /// `std` logger — the tags are the log record; a GUI/devtools consumer
    /// can surface them. Use [`Self::log_values_with`] to also emit to a
    /// caller-provided sink at query time.
    pub fn log_values(&self) -> Self
    where
        T: Debug,
    {
        self.with_hap(|mut hap| {
            hap.context
                .tags
                .insert(alloc::format!("log:{:?}", hap.value));
            hap
        })
    }

    /// Strudel `log()` parity: like [`Self::log_values`] but the tag carries
    /// the hap's whole span alongside the debug value
    /// (`log:<begin> - <end>: <value>`), mirroring `hap.showWhole()`.
    pub fn log(&self) -> Self
    where
        T: Debug,
    {
        self.with_hap(|mut hap| {
            let whole = hap.whole_or_part();
            hap.context.tags.insert(alloc::format!(
                "log:{} - {}: {:?}",
                whole.begin,
                whole.end,
                hap.value
            ));
            hap
        })
    }

    /// Named variant of [`Self::log`]: tags every hap `log:<name>:<debug>`.
    pub fn log_named(&self, name: &str) -> Self
    where
        T: Debug,
    {
        let name = name.to_string();
        self.with_hap(move |mut hap| {
            hap.context
                .tags
                .insert(alloc::format!("log:{name}:{:?}", hap.value));
            hap
        })
    }

    /// Sink variant of [`Self::log`]: invokes `sink` once per hap at query
    /// time with `"[hap] <begin> - <end>: <debug>"` and also tags the hap as
    /// [`Self::log`] does. Spans/values are unchanged; note the sink fires
    /// per query (not per schedule), so repeated queries re-emit lines.
    pub fn log_with<F>(&self, sink: F) -> Self
    where
        F: Fn(&str) + Send + Sync + 'static,
        T: Debug,
    {
        let sink: StdArc<F> = StdArc::new(sink);
        self.with_hap(move |mut hap| {
            let whole = hap.whole_or_part();
            sink(&alloc::format!(
                "[hap] {} - {}: {:?}",
                whole.begin,
                whole.end,
                hap.value
            ));
            hap.context.tags.insert(alloc::format!(
                "log:{} - {}: {:?}",
                whole.begin,
                whole.end,
                hap.value
            ));
            hap
        })
    }

    /// Sink variant of [`Self::log_values`]: invokes `sink` once per hap at
    /// query time with `"[hap] <debug>"` (Strudel's default `logValues`
    /// formatter) and tags the hap as [`Self::log_values`] does.
    pub fn log_values_with<F>(&self, sink: F) -> Self
    where
        F: Fn(&str) + Send + Sync + 'static,
        T: Debug,
    {
        let sink: StdArc<F> = StdArc::new(sink);
        self.with_hap(move |mut hap| {
            sink(&alloc::format!("[hap] {:?}", hap.value));
            hap.context
                .tags
                .insert(alloc::format!("log:{:?}", hap.value));
            hap
        })
    }

    /// Values of the haps in the first cycle (`[0, 1)`), delegating to
    /// [`Self::first_cycle`] (Strudel `firstCycleValues`).
    pub fn first_cycle_values(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.first_cycle()
            .into_iter()
            .map(|hap| hap.value)
            .collect()
    }

    /// Human-readable first-cycle listing (Strudel `showFirstCycle`
    /// accessor): one `"<value>: <begin> - <end>"` string per first-cycle hap.
    pub fn show_first_cycle_values(&self) -> Vec<String>
    where
        T: Debug,
    {
        self.first_cycle()
            .iter()
            .map(|hap| {
                let whole = hap.whole_or_part();
                alloc::format!("{:?}: {} - {}", hap.value, whole.begin, whole.end)
            })
            .collect()
    }

    /// Strudel `showFirstCycle` parity (pattern-returning form): tags haps
    /// whose `part` intersects the first cycle `[0, 1)` with the
    /// `showFirstCycle` marker so a GUI can render just those haps.
    /// Spans and values are unchanged; haps outside cycle 0 are untagged.
    pub fn show_first_cycle(&self) -> Self {
        self.with_hap(|mut hap| {
            if hap.part.begin < Time::one() && hap.part.end > Time::zero() {
                hap.context.tags.insert("showFirstCycle".to_string());
            }
            hap
        })
    }

    /// Scope marker (Strudel `.scope()` inline-viz parity): tags every hap
    /// with the `scope` context tag so a GUI inline-visualisation pass can
    /// pick the haps out later. Spans and values are unchanged.
    pub fn scope(&self) -> Self {
        self.tag("scope")
    }

    /// Maps every value through `fmt` into a `Pattern<String>` (generic
    /// form of Strudel `stringifyValues`, which needs a formatter here
    /// because `T` carries no `Display` bound in general). Spans and
    /// contexts are preserved.
    pub fn stringify_values_with<F>(&self, fmt: F) -> Pattern<String>
    where
        F: Fn(&T) -> String + Send + Sync + 'static,
    {
        self.with_hap(move |hap| {
            let rendered = fmt(&hap.value);
            hap.with_value(|_| rendered)
        })
    }

    /// Opts a controller/signal pattern into reading pattern-warped `local_span` rather than
    /// `global_span` (`PP-04` `.localTime()` / `^^var`).
    pub fn local_time(&self) -> Self {
        let pat = self.clone();
        Self::new(move |state| {
            let mut local_ctx = state.query_context.clone();
            local_ctx.global_span = state.span;
            let s = state.with_query_context(local_ctx);
            pat.query(&s)
        })
    }
}

/// Renders a dynamic [`Value`] the way Strudel's `stringifyValues` does:
/// strings/notes verbatim, numbers and bools via their plain form, lists
/// JSON-style. Used by the `Pattern<Value>` / `Pattern<ControlMap>`
/// `stringify_values` specialisations below.
fn stringify_value(value: &Value) -> String {
    match value {
        Value::String(s) | Value::Note(NoteValue::Name(s)) => s.clone(),
        Value::Note(NoteValue::Midi(m)) => alloc::format!("{m}"),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => alloc::format!("{f}"),
        Value::Rational(r) => r.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        Value::List(items) => {
            let inner: Vec<String> = items.iter().map(stringify_value_json).collect();
            alloc::format!("[{}]", inner.join(","))
        }
    }
}

/// JSON-flavoured rendering for list elements (strings get quoted).
fn stringify_value_json(value: &Value) -> String {
    match value {
        Value::String(s) | Value::Note(NoteValue::Name(s)) => {
            alloc::format!("\"{}\"", s.replace('"', "\\\""))
        }
        other => stringify_value(other),
    }
}

impl Pattern<Value> {
    /// Maps every value to its Strudel `stringifyValues` rendering
    /// (`Pattern<String>`); spans and contexts are preserved.
    pub fn stringify_values(&self) -> Pattern<String> {
        self.stringify_values_with(stringify_value)
    }
}

impl Pattern<ControlMap> {
    /// Control-pattern form of `stringifyValues`: each map renders as
    /// space-separated `key:value` pairs with values stringified like
    /// [`stringify_value`], mirroring Strudel's compact object rendering.
    /// Spans and contexts are preserved.
    pub fn stringify_values(&self) -> Pattern<String> {
        self.stringify_values_with(|map| {
            let pairs: Vec<String> = map
                .iter()
                .map(|(key, value)| alloc::format!("{}:{}", key, stringify_value(value)))
                .collect();
            pairs.join(" ")
        })
    }
}

/// Constructs a hardware/UI controller continuous signal (`cF`, `slider`, `cc`) that reads from
/// unwarped `global_span` by default (`PP-04`, resolving Tidal Issue #1029), so `.slow(2)` on a
/// pattern never time-warps live hardware knob reads unless `.local_time()` is called.
pub fn global_controller<T, F>(eval_at_global_midpoint: F) -> Pattern<T>
where
    T: Clone + Send + Sync + 'static,
    F: Fn(Time) -> T + Send + Sync + 'static,
{
    Pattern::new(move |state: &State| {
        let g_mid = state.query_context.global_span.midpoint();
        let val = eval_at_global_midpoint(g_mid);
        vec![Hap::continuous(state.span, val, Context::empty())]
    })
}

/// Universal argument-lifting trait (`PP-06`): allows any combinator parameter to accept
/// scalar literals (`4`, `0.5`, `"bd"`), vectors, or dynamic `Pattern<T>`s uniformly.
pub trait IntoPattern<T: 'static> {
    fn into_pattern(self) -> Pattern<T>;
}

impl<T: 'static> IntoPattern<T> for Pattern<T> {
    #[inline]
    fn into_pattern(self) -> Pattern<T> {
        self
    }
}

impl<T: Clone + 'static> IntoPattern<T> for &Pattern<T> {
    #[inline]
    fn into_pattern(self) -> Pattern<T> {
        self.clone()
    }
}

impl IntoPattern<i64> for i64 {
    #[inline]
    fn into_pattern(self) -> Pattern<i64> {
        pure(self)
    }
}

impl IntoPattern<usize> for usize {
    #[inline]
    fn into_pattern(self) -> Pattern<usize> {
        pure(self)
    }
}

impl IntoPattern<isize> for isize {
    #[inline]
    fn into_pattern(self) -> Pattern<isize> {
        pure(self)
    }
}

impl IntoPattern<f64> for f64 {
    #[inline]
    fn into_pattern(self) -> Pattern<f64> {
        pure(self)
    }
}

impl IntoPattern<bool> for bool {
    #[inline]
    fn into_pattern(self) -> Pattern<bool> {
        pure(self)
    }
}

impl IntoPattern<Time> for Time {
    #[inline]
    fn into_pattern(self) -> Pattern<Time> {
        pure(self)
    }
}

impl IntoPattern<Time> for i64 {
    #[inline]
    fn into_pattern(self) -> Pattern<Time> {
        pure(Time::from_integer(self))
    }
}

impl IntoPattern<String> for &str {
    #[inline]
    fn into_pattern(self) -> Pattern<String> {
        pure(self.to_string())
    }
}

impl IntoPattern<String> for String {
    #[inline]
    fn into_pattern(self) -> Pattern<String> {
        pure(self)
    }
}

impl IntoPattern<Value> for Value {
    #[inline]
    fn into_pattern(self) -> Pattern<Value> {
        pure(self)
    }
}

impl<T: Clone + Send + Sync + 'static> IntoPattern<T> for Vec<T> {
    fn into_pattern(self) -> Pattern<T> {
        if self.is_empty() {
            silence()
        } else {
            fastcat(self.into_iter().map(pure).collect())
        }
    }
}
