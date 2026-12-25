//! Live-Eval Transpiler (`@strudel/transpiler` Parity, `Section 3.2`) and Fault-Tolerant
//! Per-Stream Session Evaluator (`FaultTolerantCompileResult`, `PP-07`).

use crate::compiler::CompiledHighlightPattern;
use crate::diagnostics::{RichCompilerDiagnostic, suggest_symbol};
use crate::span::{ByteSpan, SourceOrigin};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use silverwave_core::{
    ControlMap, ControlPattern, GlideCurve, NoteValue, PatternFunctor, Rational, SamplePatternOps,
    StatefulPattern, StereoJux, Time, Value, asap, fastcat, once, parse_scale_descriptor, pure,
    resolve_scale_degree, silence, stack,
};

/// Fault-isolated compilation output allowing valid streams to update even when sibling blocks fail (`PP-07`).
#[derive(Debug, Clone)]
pub struct FaultTolerantCompileResult {
    pub updated_streams: Vec<String>,
    pub retained_previous_streams: Vec<String>,
    pub muted_streams: Vec<String>,
    pub diagnostics: Vec<RichCompilerDiagnostic>,
}

/// Active stream slot entry inside `MiniStreamSession`.
#[derive(Clone)]
pub struct StreamEntry {
    pub id: String,
    pub pattern: ControlPattern,
    pub highlight: CompiledHighlightPattern<String>,
    pub muted: bool,
    pub soloed: bool,
}

/// Multi-stream live-coding session supporting `d1..d16`, anonymous `$:` streams,
/// instant-muted `_$:` streams (`Section 3.2`), `hush()`, `solo()`, `mute()`, `all()`,
/// and Fault-Tolerant Per-Stream Evaluation (`PP-07`).
#[derive(Default)]
pub struct MiniStreamSession {
    streams: BTreeMap<String, StreamEntry>,
    muted_diagnostics: BTreeMap<String, CompiledHighlightPattern<String>>,
    anon_counter: usize,
}

impl MiniStreamSession {
    /// Creates a new empty `MiniStreamSession`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates a multi-line script containing `d1: ...` .. `d16: ...`, `$: ...`, and `_$: ...` stream declarations.
    /// If one stream contains a syntax error or unknown method typo, all valid streams update
    /// while the broken stream retains its last known valid pattern (`PP-07`).
    pub fn eval_script(&mut self, script: &str) -> FaultTolerantCompileResult {
        let mut updated_streams = Vec::new();
        let mut retained_previous_streams = Vec::new();
        let mut muted_streams = Vec::new();
        let mut diagnostics = Vec::new();

        self.anon_counter = 0;
        let mut offset = 0usize;

        for raw_line in script.split('\n') {
            let line_start = offset;
            offset += raw_line.len() + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with("//") {
                continue;
            }

            let (stream_id, is_muted_prefix, rhs, rhs_offset) =
                if let Some(rest) = trimmed.strip_prefix("_$:") {
                    self.anon_counter += 1;
                    let id = alloc::format!("_anon_{}", self.anon_counter);
                    let rhs_idx = raw_line.find("_$:").unwrap_or(0) + 3;
                    (id, true, rest.trim(), line_start + rhs_idx)
                } else if let Some(rest) = trimmed.strip_prefix("$:") {
                    self.anon_counter += 1;
                    let id = alloc::format!("anon_{}", self.anon_counter);
                    let rhs_idx = raw_line.find("$:").unwrap_or(0) + 2;
                    (id, false, rest.trim(), line_start + rhs_idx)
                } else if let Some((lhs, rest)) = trimmed.split_once(':') {
                    let id = lhs.trim().to_string();
                    let colon_idx = raw_line.find(':').unwrap_or(0) + 1;
                    (id, false, rest.trim(), line_start + colon_idx)
                } else {
                    self.anon_counter += 1;
                    let id = alloc::format!("anon_{}", self.anon_counter);
                    (id, false, trimmed, line_start)
                };

            match eval_stream_expr(script, rhs, rhs_offset, &stream_id) {
                Ok((pat, hl)) => {
                    if is_muted_prefix {
                        self.muted_diagnostics.insert(stream_id.clone(), hl);
                        muted_streams.push(stream_id);
                    } else {
                        self.insert_stream(&stream_id, pat, hl);
                        updated_streams.push(stream_id);
                    }
                }
                Err(mut diag) => {
                    diag.isolated_stream_id = Some(stream_id.clone());
                    diagnostics.push(diag);
                    if self.streams.contains_key(&stream_id) {
                        retained_previous_streams.push(stream_id);
                    }
                }
            }
        }

        FaultTolerantCompileResult {
            updated_streams,
            retained_previous_streams,
            muted_streams,
            diagnostics,
        }
    }

    /// Binds a `ControlPattern` directly to `id` (e.g. `"d1"`).
    ///
    /// Legacy path: an already-compiled `ControlPattern` carries no recoverable
    /// mini-notation source spans (it may have been built programmatically,
    /// transformed, or compiled from another document whose offsets are unknown
    /// here), so the stream's highlight is a fabricated silence (`~`) pattern at
    /// the root origin and does **not** correspond to `pattern`'s source. Prefer
    /// [`Self::bind_stream_with_source`] whenever the source text is available so
    /// highlight spans match the bound pattern's source.
    pub fn bind_stream(&mut self, id: &str, pattern: ControlPattern) {
        let hl = CompiledHighlightPattern::compile_once("~", SourceOrigin::root())
            .expect("static silence mini pattern compiles");
        self.insert_stream(id, pattern, hl);
    }

    /// Binds stream `id` by compiling the mini-notation source `src` at `origin`.
    ///
    /// `src` is the raw inner mini text (without surrounding quotes or an
    /// `s("...")` wrapper); `origin` locates that text inside the caller's
    /// document (`SourceOrigin::root()` for a standalone snippet, or
    /// `SourceOrigin::with_outer_offset(quote_byte, 1)` / an
    /// `unescape_with_origin` origin for text extracted from a larger buffer).
    /// The bound `ControlPattern` maps each token to an `s` control (as in
    /// `eval_script`), and the highlight pattern is compiled from the same
    /// `src`/`origin`, so highlight spans and pattern locations correspond to
    /// the supplied source. On a parse/compile error nothing is bound for `id`
    /// (any previous stream under `id` is left untouched) and the diagnostic is
    /// returned.
    pub fn bind_stream_with_source(
        &mut self,
        id: &str,
        src: &str,
        origin: SourceOrigin,
    ) -> Result<(), RichCompilerDiagnostic> {
        let hl = CompiledHighlightPattern::<String>::compile_once(src, origin.clone())?;
        let pattern: ControlPattern = hl.pattern().clone().fmap(|tok| {
            let mut m = ControlMap::new();
            m.insert("s".to_string(), Value::String(tok.clone()));
            m
        });
        self.insert_stream(id, pattern, hl);
        Ok(())
    }

    fn insert_stream(
        &mut self,
        id: &str,
        pattern: ControlPattern,
        highlight: CompiledHighlightPattern<String>,
    ) {
        self.streams.insert(
            id.to_string(),
            StreamEntry {
                id: id.to_string(),
                pattern,
                highlight,
                muted: false,
                soloed: false,
            },
        );
    }

    /// Returns the highlight spans bound to active stream `id` (empty if unknown).
    pub fn highlight_spans(&self, id: &str) -> Vec<ByteSpan> {
        self.streams
            .get(id)
            .map(|entry| entry.highlight.highlight_table().to_vec())
            .unwrap_or_default()
    }

    /// Silences and clears all active streams (`hush()`).
    pub fn hush(&mut self) {
        self.streams.clear();
    }

    /// Mutes stream `id`.
    pub fn mute(&mut self, id: &str) {
        if let Some(entry) = self.streams.get_mut(id) {
            entry.muted = true;
        }
    }

    /// Unmutes stream `id`.
    pub fn unmute(&mut self, id: &str) {
        if let Some(entry) = self.streams.get_mut(id) {
            entry.muted = false;
        }
    }

    /// Solos stream `id`.
    pub fn solo(&mut self, id: &str) {
        if let Some(entry) = self.streams.get_mut(id) {
            entry.soloed = true;
        }
    }

    /// Unsolos stream `id`.
    pub fn unsolo(&mut self, id: &str) {
        if let Some(entry) = self.streams.get_mut(id) {
            entry.soloed = false;
        }
    }

    /// Applies global transformation `f` to every active stream (`all`).
    pub fn all<F>(&mut self, f: F)
    where
        F: Fn(&ControlPattern) -> ControlPattern,
    {
        for entry in self.streams.values_mut() {
            entry.pattern = f(&entry.pattern);
        }
    }

    /// Returns the combined `ControlPattern` across all audible (non-muted, solo-filtered) streams.
    pub fn combined_pattern(&self) -> ControlPattern {
        let any_solo = self.streams.values().any(|s| s.soloed);
        let active: Vec<ControlPattern> = self
            .streams
            .values()
            .filter(|s| !s.muted && (!any_solo || s.soloed))
            .map(|s| s.pattern.clone())
            .collect();
        if active.is_empty() {
            silence()
        } else {
            stack(active)
        }
    }

    /// Returns all highlight spans for a muted `_$:` stream (`test_transpiler_streams_and_mute`).
    pub fn muted_highlight_spans(&self, id: &str) -> Vec<ByteSpan> {
        self.muted_diagnostics
            .get(id)
            .map(|hl| hl.highlight_table().to_vec())
            .unwrap_or_default()
    }

    /// Returns the active stream IDs.
    pub fn active_stream_ids(&self) -> BTreeSet<String> {
        self.streams.keys().cloned().collect()
    }
}

fn eval_stream_expr(
    full_script: &str,
    expr: &str,
    expr_byte_offset: usize,
    stream_id: &str,
) -> Result<(ControlPattern, CompiledHighlightPattern<String>), RichCompilerDiagnostic> {
    // Check for chained method calls (`s("bd sd").rom(0.5)` or `s("bd sd").fast(2)`)
    let (primary_call, chain_calls) = split_method_chain(expr);

    // Validate chained method names against KNOWN_DSL_SYMBOLS using Damerau-Levenshtein (`PP-06`)
    for (m_name, m_arg, m_rel_offset) in &chain_calls {
        let abs_start = expr_byte_offset + *m_rel_offset;
        let abs_end = abs_start + m_name.len() + 1;
        if !crate::diagnostics::KNOWN_DSL_SYMBOLS.contains(&m_name.as_str()) {
            let mut diag = RichCompilerDiagnostic::new(
                "SW-E007-UNKNOWN-METHOD",
                alloc::format!("unknown method '.{}' on stream '{}'", m_name, stream_id),
                full_script,
                abs_start..abs_end,
            );
            diag.did_you_mean = suggest_symbol(&alloc::format!(".{}", m_name));
            diag.isolated_stream_id = Some(stream_id.to_string());
            let _ = m_arg;
            return Err(diag);
        }
    }

    // Extract quoted mini-notation literal (`"..."` or `` `...` ``) or raw mini string
    let (mini_str, origin) = extract_mini_literal(full_script, primary_call, expr_byte_offset)?;
    let hl = CompiledHighlightPattern::<String>::compile_once(&mini_str, origin)?;
    // `compile_once` already parsed and compiled `mini_str` with this `origin`
    // (deterministic parser), so re-parsing could never fail — reuse the
    // cached pattern instead of a fallible second parse.
    let str_pat = hl.pattern().clone();
    let mut ctrl_pat: ControlPattern = str_pat.fmap(|tok| {
        let mut m = ControlMap::new();
        m.insert("s".to_string(), Value::String(tok.clone()));
        m
    });

    for (m_name, m_arg, _) in chain_calls {
        ctrl_pat = apply_chain_method(ctrl_pat, &m_name, &m_arg);
    }

    Ok((ctrl_pat, hl))
}

/// Splits a chain-call argument string on top-level commas, trimming
/// whitespace and surrounding quotes from each argument.
fn parse_chain_args(arg: &str) -> Vec<String> {
    if arg.trim().is_empty() {
        return Vec::new();
    }
    arg.split(',')
        .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
        .collect()
}

fn arg_f64(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn arg_time(s: &str) -> Option<Time> {
    arg_f64(s).and_then(|v| Rational::from_f64_approx(v, Rational::MAX_DENOMINATOR))
}

fn arg_i64(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

fn arg_usize(s: &str) -> Option<usize> {
    s.parse::<usize>().ok()
}

/// Maps a textual glide-curve name onto [`GlideCurve`] (the three core
/// variants). Aliases are accepted only where unambiguous: `exp` /
/// `exponential` → [`GlideCurve::Exponential`]; `scurve`, `s-curve`,
/// `s_curve`, `smooth`, `equalpower`/`equal_power`/`equal-power` →
/// [`GlideCurve::EqualPowerScurve`]. Unknown names return `None` so the
/// caller leaves the pattern untouched rather than guessing a curve.
fn parse_glide_curve(name: &str) -> Option<GlideCurve> {
    match name.trim().to_ascii_lowercase().as_str() {
        "linear" => Some(GlideCurve::Linear),
        "exp" | "exponential" => Some(GlideCurve::Exponential),
        "scurve" | "s-curve" | "s_curve" | "smooth" | "equalpower" | "equal_power"
        | "equal-power" => Some(GlideCurve::EqualPowerScurve),
        _ => None,
    }
}

/// Sets one float-valued control key on every hap (Strudel control setters).
fn set_float_ctrl(pat: ControlPattern, key: &str, val: f64) -> ControlPattern {
    let key = key.to_string();
    pat.fmap(move |m| {
        let mut next = m.clone();
        next.insert(key.clone(), Value::Float(val));
        next
    })
}

/// Parses one flat textual control value for `plock`/`table`: integer
/// text becomes [`Value::Int`], finite float text [`Value::Float`], and
/// anything else (bare identifiers, quoted strings already unquoted by
/// `parse_chain_args`) becomes [`Value::String`].
fn chain_value(text: &str) -> Value {
    let text = text.trim();
    if let Ok(i) = text.parse::<i64>() {
        Value::Int(i)
    } else if let Ok(f) = text.parse::<f64>()
        && f.is_finite()
    {
        Value::Float(f)
    } else {
        Value::String(text.to_string())
    }
}

/// Builds a single-key control map for `plock` patches / `table`
/// sub-pattern steps.
fn chain_single_key_map(key: &str, value: &str) -> ControlMap {
    let mut m = ControlMap::new();
    m.insert(key.to_string(), chain_value(value));
    m
}

/// Textual chain `accum(transform)`: cycle-level cumulative application
/// of a named whole-pattern transform. Core `Pattern::accum` takes a
/// per-event `Fn(&S, &T) -> (S, U)` closure with no time/query access, so
/// whole-pattern transforms (`rev`/`palindrome`/`degrade`/`undegrade`)
/// cannot be hosted by it; this instead drives core `StatefulPattern`
/// (the machine `accum` is built on) with the head pattern itself as
/// state: cycle 0 is the head pattern as written, cycle 1 is
/// `transform(head)`, cycle 2 is `transform(transform(head))`, and so
/// on. Unknown transform names return the pattern untouched.
fn accum_chain_transform(pat: &ControlPattern, name: &str) -> ControlPattern {
    if !matches!(name, "rev" | "palindrome" | "degrade" | "undegrade") {
        return pat.clone();
    }
    let step_name = name.to_string();
    StatefulPattern::new(
        pat.clone(),
        move |_cyc, st: &ControlPattern| apply_named_transform(st, &step_name),
        move |_cyc, st: &ControlPattern, sub| st.query_arc(sub.begin, sub.end),
    )
    .into_pattern()
}

/// Applies a named no-argument transform (used for the function argument of
/// `every`/`off`/`superimpose`/… chain calls, which textually name a method).
fn apply_named_transform(pat: &ControlPattern, name: &str) -> ControlPattern {
    match name {
        "rev" => pat.rev(),
        "palindrome" => pat.palindrome(),
        "degrade" => pat.degrade(),
        "undegrade" => pat.undegrade(),
        _ => pat.clone(),
    }
}

/// Applies one `.method(args)` chain call to a control pattern. Covers the
/// Strudel method surface listed in `KNOWN_DSL_SYMBOLS`: time modifiers,
/// conditionals (with named transforms), Euclidean/stepwise shaping,
/// sample slicing, stochastic drops, tonal `scale`, control setters,
/// legato `glide(durationCycles, curve)` (curve text mapped via
/// [`parse_glide_curve`]; omitted curve defaults to linear),
/// `groove(w0, w1, …)` tick weights (flat positive integers, optionally
/// bracketed), `plock(step, total, key, value)` parameter locks (single
/// `{key: value}` patch; see the arm for the value encoding),
/// `table(rate, key, v0, v1, …)` M8 sub-tables (each `v` becomes a
/// single-key pure sub-pattern, mirroring core `table(rate,
/// &fastcat(vec![pure({key: v0}), …]))` usage),
/// `accum(transform)` cycle-level cumulative named transforms (see
/// [`accum_chain_transform`]), and `once()`/`asap()` one-shot cycle-0
/// playback at textual `now = 0`.
/// Methods whose textual form needs richer arguments than a flat chain
/// remain left unapplied rather than guessed at, and are available only
/// as mondo constructors instead: `markov` (a free core constructor
/// needing an initial state plus a transition matrix; a chain head would
/// be silently discarded), `lsystem` (needs axiom+rules+generations;
/// the chain head would ambiguously become the axiom), and `arrange`
/// (needs duration/pattern section pairs; following section patterns
/// cannot be named by flat scalar chain arguments). Invalid arguments
/// to a handled method leave the pattern untouched (consistent with the
/// `glide`/`groove` arms); wholly unknown methods never reach this
/// function because `eval_stream_expr` validates chain names against
/// `KNOWN_DSL_SYMBOLS` first.
fn apply_chain_method(pat: ControlPattern, name: &str, raw_arg: &str) -> ControlPattern {
    let args = parse_chain_args(raw_arg);
    let a0 = args.first().map(String::as_str).unwrap_or("");
    let a1 = args.get(1).map(String::as_str).unwrap_or("");
    match name {
        // Time modifiers
        "fast" => arg_time(a0).map_or(pat.clone(), |f| pat.fast(f)),
        "slow" => arg_time(a0).map_or(pat.clone(), |f| pat.slow(f)),
        "rev" => pat.rev(),
        "palindrome" => pat.palindrome(),
        "early" => arg_time(a0).map_or(pat.clone(), |t| pat.early(t)),
        "late" => arg_time(a0).map_or(pat.clone(), |t| pat.late(t)),
        "iter" => arg_i64(a0).map_or(pat.clone(), |n| pat.iter(n)),
        "iterBack" => arg_i64(a0).map_or(pat.clone(), |n| pat.iter_back(n)),
        "segment" => arg_time(a0).map_or(pat.clone(), |n| pat.segment(n)),
        "compress" => match (arg_time(a0), arg_time(a1)) {
            (Some(a), Some(b)) => pat.compress(a, b),
            _ => pat,
        },
        "zoom" => match (arg_time(a0), arg_time(a1)) {
            (Some(a), Some(b)) => pat.zoom(a, b),
            _ => pat,
        },
        "linger" => arg_time(a0).map_or(pat.clone(), |f| pat.linger(f)),
        "swing" => arg_time(a0).map_or(pat.clone(), |n| pat.swing(n)),
        "swingBy" => match (arg_time(a0), arg_time(a1)) {
            (Some(off), Some(n)) => pat.swing_by(off, n),
            (Some(off), None) => pat.swing_by(off, Time::from_integer(2)),
            _ => pat,
        },
        "ply" => arg_time(a0).map_or(pat.clone(), |n| pat.ply(n)),
        "stut" => match (
            arg_usize(a0),
            arg_time(a1),
            args.get(2).and_then(|s| arg_f64(s)),
        ) {
            (Some(n), Some(t), Some(fb)) => pat.stut(n, fb, t),
            (Some(n), Some(t), None) => pat.stut(n, 0.8, t),
            _ => pat,
        },
        "echo" => match (
            arg_usize(a0),
            arg_time(a1),
            args.get(2).and_then(|s| arg_f64(s)),
        ) {
            (Some(n), Some(t), Some(fb)) => pat.echo(n, t, fb),
            (Some(n), Some(t), None) => pat.echo(n, t, 0.8),
            _ => pat,
        },
        "ribbon" => arg_i64(a0).map_or(pat.clone(), |n| {
            pat.ribbon(Time::zero(), Time::from_integer(n))
        }),
        // Conditionals with named transforms
        "every" => {
            let tname = a1.to_string();
            let f = move |p: &ControlPattern| apply_named_transform(p, &tname);
            arg_i64(a0).map_or(pat.clone(), |n| pat.every(n, f))
        }
        "whenmod" => {
            let tname = args.get(2).cloned().unwrap_or_default();
            let f = move |p: &ControlPattern| apply_named_transform(p, &tname);
            match (arg_i64(a0), arg_i64(a1)) {
                (Some(a), Some(b)) => pat.whenmod(a, b, f),
                _ => pat,
            }
        }
        "sometimes" => {
            let tname = a0.to_string();
            pat.sometimes_by(0.5, move |p: &ControlPattern| {
                apply_named_transform(p, &tname)
            })
        }
        "often" => {
            let tname = a0.to_string();
            pat.often(move |p: &ControlPattern| apply_named_transform(p, &tname))
        }
        "rarely" => {
            let tname = a0.to_string();
            pat.rarely(move |p: &ControlPattern| apply_named_transform(p, &tname))
        }
        "almostAlways" => {
            let tname = a0.to_string();
            pat.almost_always(move |p: &ControlPattern| apply_named_transform(p, &tname))
        }
        "almostNever" => {
            let tname = a0.to_string();
            pat.almost_never(move |p: &ControlPattern| apply_named_transform(p, &tname))
        }
        "chunk" => {
            let tname = a1.to_string();
            let f = move |p: &ControlPattern| apply_named_transform(p, &tname);
            arg_i64(a0).map_or(pat.clone(), |n| pat.chunk(n, f))
        }
        "off" => {
            let tname = a1.to_string();
            arg_time(a0).map_or(pat.clone(), |t| {
                pat.off(t, move |p: &ControlPattern| {
                    apply_named_transform(p, &tname)
                })
            })
        }
        "superimpose" => {
            let tname = a0.to_string();
            pat.superimpose(move |p: &ControlPattern| apply_named_transform(p, &tname))
        }
        "layer" => {
            let tname = a0.to_string();
            pat.layer(vec![move |p: &ControlPattern| {
                apply_named_transform(p, &tname)
            }])
        }
        "inside" => {
            let tname = a1.to_string();
            arg_time(a0).map_or(pat.clone(), |t| {
                pat.inside(t, move |p: &ControlPattern| {
                    apply_named_transform(p, &tname)
                })
            })
        }
        "outside" => {
            let tname = a1.to_string();
            arg_time(a0).map_or(pat.clone(), |t| {
                pat.outside(t, move |p: &ControlPattern| {
                    apply_named_transform(p, &tname)
                })
            })
        }
        "within" => {
            let tname = args.get(2).cloned().unwrap_or_default();
            match (arg_time(a0), arg_time(a1)) {
                (Some(a), Some(b)) => pat.within(a, b, move |p: &ControlPattern| {
                    apply_named_transform(p, &tname)
                }),
                _ => pat,
            }
        }
        "jux" => {
            let tname = a0.to_string();
            pat.jux_by(1.0, move |p: &ControlPattern| {
                apply_named_transform(p, &tname)
            })
        }
        "juxBy" => {
            let tname = a1.to_string();
            arg_f64(a0).map_or(pat.clone(), |amt| {
                pat.jux_by(amt, move |p: &ControlPattern| {
                    apply_named_transform(p, &tname)
                })
            })
        }
        // Stochastic drops
        "degrade" => pat.degrade(),
        "degradeBy" => arg_f64(a0).map_or(pat.clone(), |p| pat.degrade_by(p)),
        "undegrade" => pat.undegrade(),
        // Euclidean & stepwise (Strudel `^` stepwise family)
        "euclid" => match (arg_i64(a0), arg_i64(a1)) {
            (Some(p), Some(s)) => pat.euclid(p as isize, s as isize),
            _ => pat,
        },
        "euclidRot" => match (
            arg_i64(a0),
            arg_i64(a1),
            args.get(2).and_then(|s| arg_i64(s)),
        ) {
            (Some(p), Some(s), Some(r)) => pat.euclid_rot(p as isize, s as isize, r as isize),
            (Some(p), Some(s), None) => pat.euclid_rot(p as isize, s as isize, 0),
            _ => pat,
        },
        "euclidInv" => match (arg_i64(a0), arg_i64(a1)) {
            (Some(p), Some(s)) => pat.euclid_inv(p as isize, s as isize),
            _ => pat,
        },
        "step" => arg_time(a0).map_or(pat.clone(), |n| pat.step(n)),
        "expand" => arg_time(a0).map_or(pat.clone(), |n| pat.expand(n)),
        "pace" => arg_time(a0).map_or(pat.clone(), |n| pat.pace(n)),
        // Sample slicing (SamplePatternOps on control patterns)
        "striate" => arg_usize(a0).map_or(pat.clone(), |n| pat.striate(n)),
        "chop" => arg_usize(a0).map_or(pat.clone(), |n| pat.chop(n)),
        "randslice" => arg_usize(a0).map_or(pat.clone(), |n| pat.randslice(n)),
        "scramble" => arg_usize(a0).map_or(pat.clone(), |n| pat.scramble(n)),
        "shuffle" => arg_usize(a0).map_or(pat.clone(), |n| pat.shuffle(n)),
        // Tonal: scale degrees in `n` (or written pitches in `note`) through a named scale
        "scale" => {
            if a0.is_empty() {
                pat
            } else {
                let desc = a0.to_string();
                pat.fmap(move |m| {
                    let mut next = m.clone();
                    let (root, intervals) = parse_scale_descriptor(&desc);
                    // Only an `n` degree is scaled. A `note` written as a
                    // String (`note("c4")`) or a Midi note left by a prior
                    // `.scale` falls through unchanged (`_ => None`).
                    let deg = match next.get("n") {
                        Some(Value::Int(i)) => Some(*i),
                        Some(Value::Float(f)) => Some(*f as i64),
                        _ => None,
                    };
                    if let Some(deg) = deg {
                        let midi = resolve_scale_degree(root, intervals, deg);
                        next.remove("n");
                        next.insert("note".to_string(), Value::Note(NoteValue::Midi(midi)));
                    }
                    next
                })
            }
        }
        // Control setters (canonical key = method name; alias spellings map
        // onto the key the DSP/OSC layers read).
        "gain" | "pan" | "speed" | "begin" | "end" | "room" | "size" | "delay" | "delaytime"
        | "delayfeedback" | "crush" | "coarse" | "shape" | "distort" | "lpq" | "hpq" | "bpq"
        | "orbit" | "cut" => match arg_f64(a0) {
            Some(v) => set_float_ctrl(pat, name, v),
            None => pat,
        },
        "lpf" | "cutoff" => match arg_f64(a0) {
            Some(v) => set_float_ctrl(pat, "lpf", v),
            None => pat,
        },
        "hpf" | "hcutoff" => match arg_f64(a0) {
            Some(v) => set_float_ctrl(pat, "hpf", v),
            None => pat,
        },
        "bpf" | "bandf" => match arg_f64(a0) {
            Some(v) => set_float_ctrl(pat, "bpf", v),
            None => pat,
        },
        "resonance" => match arg_f64(a0) {
            Some(v) => set_float_ctrl(pat, "lpq", v),
            None => pat,
        },
        "vowel" => {
            if a0.is_empty() {
                pat
            } else {
                let key = "vowel".to_string();
                let val = a0.to_string();
                pat.fmap(move |m| {
                    let mut next = m.clone();
                    next.insert(key.clone(), Value::String(val.clone()));
                    next
                })
            }
        }
        // Legato pitch portamento: `glide(durationCycles, curve)`. Core
        // stores `glide` (float cycles) + `glide_curve` (string) keys.
        "glide" => match arg_time(a0) {
            Some(dur) => {
                if a1.is_empty() {
                    pat.glide(dur, GlideCurve::Linear)
                } else {
                    match parse_glide_curve(a1) {
                        Some(curve) => pat.glide(dur, curve),
                        None => pat,
                    }
                }
            }
            None => pat,
        },
        // M8 groove swing: flat positive tick weights, `groove(7,5,7,5)`
        // or bracketed `groove([7,5,7,5])` (brackets stripped per token).
        "groove" => {
            let weights: Option<Vec<u8>> = if args.is_empty() {
                None
            } else {
                let parsed: Option<Vec<u8>> = args
                    .iter()
                    .map(|s| {
                        s.trim()
                            .trim_matches(|c| c == '[' || c == ']')
                            .trim()
                            .parse::<u8>()
                            .ok()
                            .filter(|&w| w > 0)
                    })
                    .collect();
                parsed.filter(|w| !w.is_empty())
            };
            match weights {
                Some(w) => pat.groove(&w),
                None => pat,
            }
        }
        // Sound/note heads used mid-chain (`s("bd").n(3)` style overrides)
        "n" => match arg_f64(a0) {
            Some(v) => {
                let key = "n".to_string();
                // Integral degrees are stored as Int so the `scale` arm's
                // Int branch is reachable; downstream numeric decode
                // (`as_f64`/`as_i64`) handles Int and Float identically.
                let val = if silverwave_core::fract_f64(v) == 0.0
                    && v >= i64::MIN as f64
                    && v < 9_223_372_036_854_775_808.0
                {
                    Value::Int(v as i64)
                } else {
                    Value::Float(v)
                };
                pat.fmap(move |m| {
                    let mut next = m.clone();
                    next.insert(key.clone(), val.clone());
                    next
                })
            }
            None => pat,
        },
        "note" | "freq" | "midinote" => {
            if a0.is_empty() {
                pat
            } else {
                let key = "note".to_string();
                let text = a0.to_string();
                pat.fmap(move |m| {
                    let mut next = m.clone();
                    next.insert(key.clone(), Value::String(text.clone()));
                    next
                })
            }
        }
        // Parameter locks: `.plock(step, total, key, value)` — flat form of
        // core `ControlPattern::plock(step_idx, total_steps, patch)`. The
        // patch is the single-key map `{key: value}` built as a `pure`
        // pattern; `value` uses [`chain_value`] encoding (integer text →
        // `Int`, finite float text → `Float`, anything else, including
        // bare identifiers, → `String`). Core itself no-ops out-of-range
        // steps; malformed/header-only argument lists leave `pat`
        // untouched here.
        "plock" => {
            let key = args.get(2).map(String::as_str).unwrap_or("");
            match (
                a0.parse::<u16>(),
                a1.parse::<u16>(),
                args.get(3).map(String::as_str),
            ) {
                (Ok(step), Ok(total), Some(value)) if !key.is_empty() && !value.is_empty() => {
                    let patch = pure(chain_single_key_map(key, value));
                    pat.plock(step, total, &patch)
                }
                _ => pat,
            }
        }
        // M8 sub-tables: `.table(rate, key, v0, v1, …)` — flat form of
        // core `ControlPattern::table(tick_rate, sub_pattern)`, where the
        // sub-pattern is `fastcat` of one pure single-key pattern per
        // value (the textual analogue of core
        // `fastcat(vec![lpf(400.0), lpf(800.0), …])`). Values use the
        // [`chain_value`] encoding. A non-positive rate, empty key, or
        // missing values leave `pat` untouched. This is intentionally
        // NOT a slowcat: core `table` restarts the sub-pattern at every
        // base-pattern onset (`trig_zero_join`).
        "table" => {
            let rate = arg_time(a0).filter(|r| *r > Time::zero());
            if let Some(rate) = rate
                && !a1.is_empty()
                && args.len() >= 3
            {
                let key = a1.to_string();
                let sub: Vec<ControlPattern> = args[2..]
                    .iter()
                    .map(|v| pure(chain_single_key_map(&key, v)))
                    .collect();
                pat.table(rate, &fastcat(sub))
            } else {
                pat
            }
        }
        // Cycle-level cumulative named transforms: `.accum(rev)` (also
        // `palindrome`/`degrade`/`undegrade`). See
        // [`accum_chain_transform`] for why this is a `StatefulPattern`
        // cycle step rather than core per-event `Pattern::accum`.
        // Anything that is not exactly one known transform name (e.g.
        // the legacy `.accum(1)`) leaves `pat` untouched.
        "accum" => {
            if args.len() == 1 {
                accum_chain_transform(&pat, a0)
            } else {
                pat
            }
        }
        // One-shot playback: `.once()` / `.asap()` at textual `now = 0`
        // both play cycle 0 only (core `once` quantizes to the next
        // boundary, which at 0 is 0 itself). Any arguments are ignored.
        "once" => once(&pat, Time::zero()),
        "asap" => asap(&pat, Time::zero()),
        // Documented unapplied chain forms (mondo constructors exist):
        // `markov`, `lsystem`, `arrange` — see the doc comment above.
        _ => pat,
    }
}

/// Finds `target` at or after `from`, ignoring occurrences inside
/// `'...'` / `"..."` / `` `...` `` spans (a backslash escapes the next
/// byte inside a quoted span). This keeps `split_method_chain` from
/// truncating at a `)` that lives inside the quoted mini-notation, e.g.
/// a mondo call written as `s("(once [bd sd])")`.
fn find_unquoted(s: &str, target: u8, from: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = from;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' || b == b'`' {
            quote = Some(b);
        } else if b == target {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn split_method_chain(expr: &str) -> (&str, Vec<(String, String, usize)>) {
    // Find `.method(arg)` suffixes after the initial `s("...")` or `"..."`
    let mut chains = Vec::new();
    let mut main_end = expr.len();
    let mut search_from = 0usize;
    if let Some(first_close) = find_unquoted(expr, b')', 0) {
        search_from = first_close + 1;
        main_end = search_from;
    }
    let tail = &expr[search_from..];
    let mut rel = 0usize;
    while let Some(dot_idx) = tail[rel..].find('.') {
        let m_start = rel + dot_idx;
        let after_dot = &tail[(m_start + 1)..];
        if let Some(open_p) = after_dot.find('(') {
            let m_name = after_dot[..open_p].trim().to_string();
            let after_open = &after_dot[(open_p + 1)..];
            if let Some(close_p) = find_unquoted(after_open, b')', 0) {
                let m_arg = after_open[..close_p].trim().to_string();
                chains.push((m_name, m_arg, search_from + m_start));
                rel = m_start + 1 + open_p + 1 + close_p + 1;
                continue;
            }
        }
        break;
    }
    (&expr[..main_end], chains)
}

fn extract_mini_literal(
    full_script: &str,
    primary: &str,
    primary_offset: usize,
) -> Result<(String, SourceOrigin), RichCompilerDiagnostic> {
    for quote in ['"', '`'] {
        if let Some(q_start) = primary.find(quote) {
            let rest = &primary[(q_start + 1)..];
            let Some(q_end) = rest.rfind(quote) else {
                let abs_q = primary_offset + q_start;
                return Err(RichCompilerDiagnostic::new(
                    "SW-E003-UNCLOSED-OPENING-DELIMITER",
                    alloc::format!("unclosed quote '{}' at byte {}", quote, abs_q),
                    full_script,
                    abs_q..(abs_q + 1),
                ));
            };
            let raw_inner = &rest[..q_end];
            let abs_quote_byte = primary_offset + q_start;
            let (unescaped, origin) =
                SourceOrigin::unescape_with_origin(raw_inner, abs_quote_byte, 1);
            return Ok((unescaped, origin));
        }
    }
    Ok((
        primary.trim().to_string(),
        SourceOrigin {
            outer_content_offset: primary_offset,
            escape_shifts: Vec::new(),
        },
    ))
}
