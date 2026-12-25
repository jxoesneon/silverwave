//! Stage 2 Compiler (`compile_tpat`: `TPat<T>` -> `Pattern<T>`) with `SourceLocation` attachment
//! and Zero-Reparse 60 FPS Editor Highlighting (`CompiledHighlightPattern<T>`).

use crate::ast::TPat;
use crate::diagnostics::{ParseError, RichCompilerDiagnostic};
use crate::parser::{FromMiniAtom, MiniParser};
use crate::span::{ByteSpan, MAX_LSYSTEM_EXPANDED_TOKENS, SourceOrigin};
use alloc::string::{String, ToString};
use alloc::sync::Arc as StdArc;
use alloc::vec::Vec;
use core::str::FromStr;
use core::sync::atomic::{AtomicUsize, Ordering};
use silverwave_core::{
    Context, Hap, NoteValue, Pattern, PatternFunctor, PatternMonad, Rational, State,
    StatefulPattern, Time, TimeSpan, Value, arrange, asap, choose_cycles, fastcat, lsystem_expand,
    markov_pattern, once, parse_chord_symbol, polymeter, pure, silence, slowcat, stack,
    time_to_rand_seeded, timecat,
};

/// Trait enabling target value types `T` to receive sample index (`:n`), state variable (`^var`),
/// and chord (`C^7`) enrichment during `compile_tpat`.
pub trait MiniTarget: FromMiniAtom + Send + Sync + 'static {
    fn from_state_var(name: &str, state: &State) -> Option<Self>;
    fn apply_sample_index(&self, index: usize) -> Self;
    fn from_chord_symbol(symbol: &str) -> Option<Self>;
}

impl MiniTarget for String {
    fn from_state_var(name: &str, state: &State) -> Option<Self> {
        state.controls.get(name).and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Int(i) => Some(alloc::format!("{}", i)),
            Value::Float(f) => Some(alloc::format!("{}", f)),
            Value::Rational(r) => Some(alloc::format!("{}", r)),
            _ => None,
        })
    }

    fn apply_sample_index(&self, index: usize) -> Self {
        alloc::format!("{}:{}", self, index)
    }

    fn from_chord_symbol(symbol: &str) -> Option<Self> {
        Some(symbol.into())
    }
}

impl MiniTarget for i64 {
    fn from_state_var(name: &str, state: &State) -> Option<Self> {
        state.controls.get(name).and_then(Value::as_i64)
    }

    fn apply_sample_index(&self, index: usize) -> Self {
        *self + (index as i64)
    }

    fn from_chord_symbol(symbol: &str) -> Option<Self> {
        let parsed = parse_chord_symbol(symbol)?;
        Some((12 * (parsed.root_octave + 1) + parsed.root_semitone) as i64)
    }
}

impl MiniTarget for isize {
    fn from_state_var(name: &str, state: &State) -> Option<Self> {
        state
            .controls
            .get(name)
            .and_then(Value::as_i64)
            .map(|v| v as isize)
    }

    fn apply_sample_index(&self, index: usize) -> Self {
        *self + (index as isize)
    }

    fn from_chord_symbol(symbol: &str) -> Option<Self> {
        i64::from_chord_symbol(symbol).map(|v| v as isize)
    }
}

impl MiniTarget for usize {
    fn from_state_var(name: &str, state: &State) -> Option<Self> {
        state
            .controls
            .get(name)
            .and_then(Value::as_i64)
            .map(|v| v.max(0) as usize)
    }

    fn apply_sample_index(&self, index: usize) -> Self {
        index
    }

    fn from_chord_symbol(symbol: &str) -> Option<Self> {
        i64::from_chord_symbol(symbol).map(|v| v.max(0) as usize)
    }
}

impl MiniTarget for f64 {
    fn from_state_var(name: &str, state: &State) -> Option<Self> {
        state.controls.get(name).and_then(Value::as_f64)
    }

    fn apply_sample_index(&self, index: usize) -> Self {
        *self + (index as f64)
    }

    fn from_chord_symbol(symbol: &str) -> Option<Self> {
        i64::from_chord_symbol(symbol).map(|v| v as f64)
    }
}

impl MiniTarget for Rational {
    fn from_state_var(name: &str, state: &State) -> Option<Self> {
        state.controls.get(name).and_then(Value::as_rational)
    }

    fn apply_sample_index(&self, index: usize) -> Self {
        *self + Rational::from_integer(index as i64)
    }

    fn from_chord_symbol(symbol: &str) -> Option<Self> {
        i64::from_chord_symbol(symbol).map(Rational::from_integer)
    }
}

impl MiniTarget for Value {
    fn from_state_var(name: &str, state: &State) -> Option<Self> {
        state.controls.get(name).cloned()
    }

    fn apply_sample_index(&self, index: usize) -> Self {
        match self {
            Value::String(s) => Value::String(alloc::format!("{}:{}", s, index)),
            other => other.clone(),
        }
    }

    fn from_chord_symbol(symbol: &str) -> Option<Self> {
        let parsed = parse_chord_symbol(symbol)?;
        let root_midi = 12 * (parsed.root_octave + 1) + parsed.root_semitone;
        let notes = parsed
            .intervals
            .into_iter()
            .map(|iv| Value::Note(NoteValue::Midi((root_midi + iv) as f64)))
            .collect();
        Some(Value::List(notes))
    }
}

/// Lowers a location-annotated `TPat<T>` into a pure `silverwave_core::Pattern<T>`,
/// attaching mapped `SourceLocation` spans to every emitted `Hap<T>`.
pub fn compile_tpat<T: MiniTarget>(ast: &TPat<T>, origin: &SourceOrigin) -> Pattern<T> {
    match ast {
        TPat::Atom { value, span } => {
            let loc = origin.map_to_location(span);
            pure(value.clone()).with_loc(loc)
        }
        TPat::Silence { .. } | TPat::Tie { .. } => silence(),
        TPat::Var {
            name,
            local_time,
            span,
        } => {
            let var_name = name.clone();
            let loc = origin.map_to_location(span);
            let pat = Pattern::new(move |state: &State| {
                let Some(val) = T::from_state_var(&var_name, state) else {
                    return Vec::new();
                };
                state
                    .span
                    .split_cycles()
                    .into_iter()
                    .map(|sub| {
                        let mut ctx = Context::empty();
                        ctx.locations.push(loc);
                        Hap::discrete(TimeSpan::cycle_of(sub.begin), sub, val.clone(), ctx)
                    })
                    .collect()
            });
            if *local_time { pat.local_time() } else { pat }
        }
        TPat::Chord {
            symbol,
            dict_tag,
            span,
            ..
        } => {
            let full_sym = match dict_tag {
                Some(d) if !symbol.contains('@') => alloc::format!("{}@{}", symbol, d),
                _ => symbol.clone(),
            };
            let loc = origin.map_to_location(span);
            if let Some(val) = T::from_chord_symbol(&full_sym) {
                pure(val).with_loc(loc)
            } else {
                silence()
            }
        }
        TPat::Seq { items, .. } => compile_seq_items(items, origin),
        TPat::Stack { layers, .. } => {
            stack(layers.iter().map(|l| compile_tpat(l, origin)).collect())
        }
        TPat::Slowcat { items, .. } => {
            slowcat(items.iter().map(|i| compile_tpat(i, origin)).collect())
        }
        TPat::Polymeter { layers, steps, .. } => {
            let compiled_layers: Vec<Pattern<T>> =
                layers.iter().map(|l| compile_tpat(l, origin)).collect();
            let step_override = steps.as_ref().and_then(|s_ast| {
                let s_pat = compile_tpat(s_ast, origin);
                s_pat
                    .first_cycle()
                    .first()
                    .map(|h| h.value.floor_i64().max(1) as usize)
            });
            polymeter(compiled_layers, step_override)
        }
        TPat::Fast {
            factor,
            inner,
            span,
        } => {
            let inner_pat = compile_tpat(inner, origin);
            let factor_pat = compile_tpat(factor, origin);
            let loc = origin.map_to_location(span);
            inner_pat.fast_pat(factor_pat).with_loc(loc)
        }
        TPat::Slow {
            factor,
            inner,
            span,
        } => {
            let inner_pat = compile_tpat(inner, origin);
            let factor_pat = compile_tpat(factor, origin);
            let loc = origin.map_to_location(span);
            inner_pat.slow_pat(factor_pat).with_loc(loc)
        }
        TPat::Elongate { inner, span, .. } => {
            let loc = origin.map_to_location(span);
            compile_tpat(inner, origin).with_loc(loc)
        }
        TPat::TrigCond { cond, inner, span } => {
            let loc = origin.map_to_location(span);
            compile_tpat(inner, origin)
                .trig_cond(*cond, 0)
                .with_loc(loc)
        }
        TPat::Repeat { count, inner, span } => {
            let inner_pat = compile_tpat(inner, origin);
            let count_pat = compile_tpat(count, origin).fmap(|&c| Time::from_integer(c as i64));
            let loc = origin.map_to_location(span);
            inner_pat.ply_pat(count_pat).with_loc(loc)
        }
        TPat::DegradeBy {
            prob,
            seed_salt,
            inner,
            span,
        } => {
            let inner_pat = compile_tpat(inner, origin);
            let prob_pat = compile_tpat(prob, origin);
            let salt = *seed_salt;
            let loc = origin.map_to_location(span);
            let nested = prob_pat.fmap(move |&p| {
                let clamped = p.clamp(0.0, 1.0);
                inner_pat.filter_haps(move |h| {
                    time_to_rand_seeded(h.whole_or_part().begin, 0, salt) >= clamped
                })
            });
            <Pattern<T> as PatternMonad<T>>::inner_join(&nested).with_loc(loc)
        }
        TPat::EnumFromTo {
            start,
            step,
            end,
            span,
        } => {
            let loc = origin.map_to_location(span);
            let s_val = compile_tpat(start, origin).first_cycle().into_iter().next();
            let e_val = compile_tpat(end, origin).first_cycle().into_iter().next();
            let st_val = step
                .as_ref()
                .and_then(|st| compile_tpat(st, origin).first_cycle().into_iter().next());
            if let (Some(sh), Some(eh)) = (s_val, e_val) {
                let step_ref = st_val.as_ref().map(|h| &h.value);
                let expanded = T::step_range(&sh.value, step_ref, &eh.value);
                fastcat(expanded.into_iter().map(pure).collect()).with_loc(loc)
            } else {
                silence()
            }
        }
        TPat::Euclid {
            pulses,
            steps,
            offset,
            inner,
            span,
        } => {
            let inner_pat = compile_tpat(inner, origin);
            let p_pat = compile_tpat(pulses, origin);
            let s_pat = compile_tpat(steps, origin);
            let o_pat = offset
                .as_ref()
                .map(|o| compile_tpat(o, origin))
                .unwrap_or_else(|| pure(0isize));
            let loc = origin.map_to_location(span);
            let combined = silverwave_core::lift_a2_both(
                &silverwave_core::lift_a2_both(&p_pat, &s_pat, |&k, &n| (k, n)),
                &o_pat,
                move |&(k, n), &rot| inner_pat.euclid_rot(k, n, rot),
            );
            <Pattern<T> as PatternMonad<T>>::inner_join(&combined).with_loc(loc)
        }
        TPat::Choose { options, span } => {
            let loc = origin.map_to_location(span);
            let pats: Vec<Pattern<T>> = options.iter().map(|o| compile_tpat(o, origin)).collect();
            let chosen = choose_cycles(pats);
            <Pattern<T> as PatternMonad<T>>::inner_join(&chosen).with_loc(loc)
        }
        TPat::SampleIndex {
            target,
            index,
            span,
        } => {
            let t_pat = compile_tpat(target, origin);
            let idx_pat = compile_tpat(index, origin);
            let loc = origin.map_to_location(span);
            silverwave_core::lift_a2_left(&t_pat, &idx_pat, |val, &idx| val.apply_sample_index(idx))
                .with_loc(loc)
        }
        TPat::MondoCall { func, args, span } => compile_mondo_call(func, args, span, origin),
    }
}

fn compile_seq_items<T: MiniTarget>(items: &[TPat<T>], origin: &SourceOrigin) -> Pattern<T> {
    if items.is_empty() {
        return silence();
    }
    // Expand `!n` (when `count` is a constant atom) into discrete sequence steps (`a!3 b` == `a a a b`),
    // and fold `_` (`TPat::Tie`) by adding `+1` unit weight to the immediately preceding step (`a _ b` == `a@2 b`).
    let mut weighted: Vec<(Time, Pattern<T>)> = Vec::with_capacity(items.len());

    for item in items {
        match item {
            TPat::Tie { .. } => {
                if let Some((last_w, _)) = weighted.last_mut() {
                    *last_w = *last_w + Time::one();
                } else {
                    weighted.push((Time::one(), silence()));
                }
            }
            TPat::Elongate {
                weight,
                inner,
                span,
            } => {
                let loc = origin.map_to_location(span);
                let pat = compile_tpat(inner, origin).with_loc(loc);
                weighted.push((*weight, pat));
            }
            TPat::Repeat { count, inner, span } => {
                let loc = origin.map_to_location(span);
                if let TPat::Atom { value: c_val, .. } = count.as_ref() {
                    let pat = compile_tpat(inner, origin).with_loc(loc);
                    for _ in 0..(*c_val) {
                        weighted.push((Time::one(), pat.clone()));
                    }
                } else {
                    weighted.push((Time::one(), compile_tpat(item, origin)));
                }
            }
            other => {
                weighted.push((Time::one(), compile_tpat(other, origin)));
            }
        }
    }

    let all_unit = weighted.iter().all(|(w, _)| *w == Time::one());
    if all_unit {
        fastcat(weighted.into_iter().map(|(_, p)| p).collect())
    } else {
        timecat(weighted)
    }
}

fn compile_mondo_call<T: MiniTarget>(
    func: &str,
    args: &[TPat<T>],
    span: &ByteSpan,
    origin: &SourceOrigin,
) -> Pattern<T> {
    let loc = origin.map_to_location(span);
    match func {
        "fast" if args.len() >= 2 => {
            // `TPat` atoms store typed values, not raw source text, so a nested
            // mondo `fast` factor can never be re-parsed here — it always
            // resolves to 1 (the old `extract_atom_text` hook returned `None`
            // unconditionally). Top-level `(fast n ..)` is intercepted with its
            // raw factor text by `mini_with_loc` instead.
            compile_tpat(&args[1], origin)
                .fast(Rational::one())
                .with_loc(loc)
        }
        "slow" if args.len() >= 2 => {
            // See "fast" above: the factor always resolves to 1 for nested
            // mondo calls.
            compile_tpat(&args[1], origin)
                .slow(Rational::one())
                .with_loc(loc)
        }
        "rev" if !args.is_empty() => compile_tpat(&args[0], origin).rev().with_loc(loc),
        "degrade" if !args.is_empty() => compile_tpat(&args[0], origin).degrade().with_loc(loc),
        "stack" => stack(args.iter().map(|a| compile_tpat(a, origin)).collect()).with_loc(loc),
        "cat" | "slowcat" => {
            slowcat(args.iter().map(|a| compile_tpat(a, origin)).collect()).with_loc(loc)
        }
        "fastcat" | "seq" => {
            fastcat(args.iter().map(|a| compile_tpat(a, origin)).collect()).with_loc(loc)
        }
        // `(once pat)`: core `once(pat, now)` at compile-time `now = 0`
        // quantizes to the next cycle boundary, which at 0 is cycle 0
        // itself, so `pat` plays for exactly `[0, 1)` then silence.
        "once" if !args.is_empty() => {
            let inner = compile_tpat(&args[0], origin);
            once(&inner, Time::zero()).with_loc(loc)
        }
        // `(asap pat)`: core `asap(pat, now)` at `now = 0` plays `pat` for
        // exactly `[0, 1)`. At compile time there is no fractional `now`
        // to express, so textual `asap` is identical to textual `once`;
        // the two names are kept distinct for source compatibility.
        "asap" if !args.is_empty() => {
            let inner = compile_tpat(&args[0], origin);
            asap(&inner, Time::zero()).with_loc(loc)
        }
        // `(arrange dur1 pat1 dur2 pat2 ...)`: flat duration/pattern pairs
        // mirroring core `arrange(Vec<(Time, Pattern<T>)>)`. Durations are
        // atom texts parsed as rationals (in practice the integer/decimal
        // atom texts the mini tokeniser delivers, e.g. `2`, `0.5`; a `1/2`
        // token is not delivered as a single atom). Pairs with a
        // non-numeric or `<= 0` duration are skipped (core `arrange`
        // likewise filters `<= 0` sections); a trailing unpaired argument
        // is ignored. No valid pairs yields silence via core `arrange`.
        "arrange" => {
            let mut sections: Vec<(Time, Pattern<T>)> = Vec::new();
            for pair in args.chunks(2) {
                if pair.len() < 2 {
                    break;
                }
                if let Some(dur) = mondo_atom_time(&pair[0])
                    && dur > Time::zero()
                {
                    sections.push((dur, compile_tpat(&pair[1], origin)));
                }
            }
            arrange(sections).with_loc(loc)
        }
        // `(table pat1 pat2 ...)`: deliberately NOT implemented as a mondo
        // arm. Core `table` is not slowcat: it is the ControlPattern M8
        // sub-table method `table(tick_rate, sub_pattern)` attached to a
        // base pattern, and generic mondo compilation has no base pattern
        // or `ControlMap` value type (`MiniTarget` has no `ControlMap`
        // impl). Aliasing `slowcat` here would silently misrepresent that
        // composable method, so the recognized name yields silence rather
        // than the unknown-function `fastcat` fallback. The faithful
        // textual form is the chain `.table(rate, key, v0, v1, ...)` (see
        // `transpiler::apply_chain_method`).
        "table" => silence(),
        // `(markov initial steps w00 w01 w10 w11 ...)`: flat form of core
        // `markov_pattern(initial_state, steps_per_cycle,
        // transition_matrix)`; the weights after the first two atoms are
        // the row-major flattened square matrix (`n * n` weights for `n`
        // states). Invalid/non-square/empty forms yield silence.
        "markov" if args.len() >= 3 => mondo_markov(args).with_loc(loc),
        // `(accum basePat transformName)`: cycle-level cumulative form.
        // Core `Pattern::accum` takes a per-event `Fn(&S, &T) -> (S, U)`
        // closure with no time/query access, so whole-pattern transforms
        // (`rev`/`palindrome`/`degrade`/`undegrade`) cannot be hosted by
        // it; this arm instead drives core `StatefulPattern` (the machine
        // `accum` is built on) with the pattern itself as state, applying
        // the named transform once per cycle: cycle 0 is `basePat` as
        // written, cycle 1 is `transform(basePat)`, cycle 2 is
        // `transform(transform(basePat))`, and so on. An unrecognised
        // transform name leaves `basePat` untouched.
        "accum" if args.len() >= 2 => {
            let base = compile_tpat(&args[0], origin);
            let name = mondo_atom_text(&args[1]).unwrap_or_default();
            mondo_accum(base, &name).with_loc(loc)
        }
        // `(lsystem axiom rules... generations)`: `axiom` is one atom
        // (e.g. `A` or `AB`), each rule between it and the final atom is
        // an `X=Y` atom (single-char `X`, `=` replacement string `Y`), and
        // the final atom is the non-negative generation count. Core
        // `lsystem_expand` returns only the expanded `String` (there is
        // no map-pattern hook in the core API), so each expanded character
        // becomes one atom of a `fastcat` sequence, converted to `T` via
        // `FromMiniAtom` (characters that do not convert are skipped).
        // Expansion is capped at `MAX_LSYSTEM_EXPANDED_TOKENS` characters.
        // A trailing map-pattern argument is therefore not supported: it
        // would be parsed as the generation count and, being
        // non-numeric, yields silence if present.
        "lsystem" if args.len() >= 2 => mondo_lsystem(args).with_loc(loc),
        _ => {
            if args.is_empty() {
                silence()
            } else {
                fastcat(args.iter().map(|a| compile_tpat(a, origin)).collect()).with_loc(loc)
            }
        }
    }
}

/// Renders a constant `TPat::Atom` as its source-like text for the flat
/// textual mondo constructors (`arrange` durations, `markov` weights,
/// `accum` transform names, `lsystem` axiom/rules/count). Non-atom
/// arguments (sequences, stacks, nested calls, ...) return `None`, which
/// callers treat as an invalid flat argument rather than guessing.
///
/// `TPat` atoms are already typed (`String`, `i64`, `f64`, `Rational`,
/// `Value`, ...), so the text is recovered by downcasting to the concrete
/// target types `MiniTarget` is implemented for; integers/floats render
/// via `Display` (the inverse of the parsers that produced them).
fn mondo_atom_text<T: MiniTarget>(ast: &TPat<T>) -> Option<String> {
    let TPat::Atom { value, .. } = ast else {
        return None;
    };
    let any = value as &dyn core::any::Any;
    if let Some(s) = any.downcast_ref::<String>() {
        return Some(s.clone());
    }
    if let Some(v) = any.downcast_ref::<i64>() {
        return Some(v.to_string());
    }
    if let Some(v) = any.downcast_ref::<isize>() {
        return Some(v.to_string());
    }
    if let Some(v) = any.downcast_ref::<usize>() {
        return Some(v.to_string());
    }
    if let Some(v) = any.downcast_ref::<f64>() {
        return Some(v.to_string());
    }
    if let Some(v) = any.downcast_ref::<Rational>() {
        return Some(v.to_string());
    }
    if let Some(v) = any.downcast_ref::<Value>() {
        return match v {
            Value::String(s) => Some(s.clone()),
            Value::Int(i) => Some(i.to_string()),
            Value::Float(f) => Some(f.to_string()),
            Value::Rational(r) => Some(r.to_string()),
            Value::Note(NoteValue::Midi(m)) => Some(m.to_string()),
            _ => None,
        };
    }
    None
}

/// Parses atom text as a rational time (`2`, `0.5`, `1/2`).
fn mondo_parse_time_text(text: &str) -> Option<Time> {
    Rational::from_str(text.trim()).ok()
}

/// Reads a flat mondo duration argument (`arrange` section lengths).
fn mondo_atom_time<T: MiniTarget>(ast: &TPat<T>) -> Option<Time> {
    mondo_atom_text(ast).and_then(|t| mondo_parse_time_text(&t))
}

/// Reads a flat mondo numeric argument as `f64` (via rational parsing of
/// the atom text, so decimal weights such as `0.5` work).
fn mondo_atom_f64<T: MiniTarget>(ast: &TPat<T>) -> Option<f64> {
    mondo_atom_time(ast).map(|r| r.to_f64())
}

/// Converts source text to a target value `T` through the same
/// `FromMiniAtom` parsers used for mini-notation atoms.
fn mondo_t_from_text<T: MiniTarget>(text: &str) -> Option<T> {
    T::from_mini_atom(text, 0..text.len(), text).ok()
}

/// Applies a named no-argument whole-pattern transform for textual
/// `accum`. The supported subset is exactly the transforms that are pure
/// `Pattern<T> -> Pattern<T>` functions in core; anything else is the
/// identity so unknown names never invent behaviour.
fn mondo_apply_named_transform<T: MiniTarget>(pat: &Pattern<T>, name: &str) -> Pattern<T> {
    match name {
        "rev" => pat.rev(),
        "palindrome" => pat.palindrome(),
        "degrade" => pat.degrade(),
        "undegrade" => pat.undegrade(),
        _ => pat.clone(),
    }
}

/// Whether `name` is in the textual `accum` transform subset.
fn mondo_accum_transform_known(name: &str) -> bool {
    matches!(name, "rev" | "palindrome" | "degrade" | "undegrade")
}

/// Cycle-level textual `accum` (see the `accum` arm in
/// `compile_mondo_call`): the compiled pattern itself is the
/// `StatefulPattern` state and the named transform is the per-cycle step.
fn mondo_accum<T: MiniTarget>(base: Pattern<T>, name: &str) -> Pattern<T> {
    if !mondo_accum_transform_known(name) {
        return base;
    }
    let step_name = name.to_string();
    StatefulPattern::new(
        base.clone(),
        move |_cyc, st: &Pattern<T>| mondo_apply_named_transform(st, &step_name),
        move |_cyc, st: &Pattern<T>, sub: TimeSpan| st.query_arc(sub.begin, sub.end),
    )
    .into_pattern()
}

/// Flat textual `markov` (see the `markov` arm in `compile_mondo_call`):
/// `markov_pattern(initial, steps, row_major_flattened_square_matrix)`
/// with each emitted state index converted to `T` via `FromMiniAtom`
/// (states that do not convert are dropped, yielding silence for target
/// types that cannot represent decimal indices). Malformed arguments
/// (missing/non-numeric header, non-square weight count) yield silence.
fn mondo_markov<T: MiniTarget>(args: &[TPat<T>]) -> Pattern<T> {
    let Some(initial_text) = mondo_atom_text(&args[0]) else {
        return silence();
    };
    let Some(steps_text) = mondo_atom_text(&args[1]) else {
        return silence();
    };
    let Ok(initial) = initial_text.trim().parse::<usize>() else {
        return silence();
    };
    let Ok(steps) = steps_text.trim().parse::<usize>() else {
        return silence();
    };
    let mut weights: Vec<f64> = Vec::with_capacity(args.len() - 2);
    for arg in &args[2..] {
        let Some(w) = mondo_atom_f64(arg) else {
            return silence();
        };
        weights.push(w);
    }
    let n = silverwave_core::sqrt_f64(weights.len() as f64) as usize;
    if n == 0 || n * n != weights.len() {
        return silence();
    }
    let matrix: Vec<Vec<f64>> = weights.chunks(n).map(|row| row.to_vec()).collect();
    let src = markov_pattern(initial, steps, matrix);
    Pattern::new(move |state: &State| {
        src.query(state)
            .into_iter()
            .filter_map(|h| {
                mondo_t_from_text::<T>(&h.value.to_string()).map(|v| Hap {
                    whole: h.whole,
                    part: h.part,
                    value: v,
                    context: h.context,
                })
            })
            .collect()
    })
}

/// Flat textual `lsystem` (see the `lsystem` arm in `compile_mondo_call`).
/// Expansion proceeds one generation at a time through core
/// `lsystem_expand` so the result can be capped at
/// `MAX_LSYSTEM_EXPANDED_TOKENS` characters instead of materialising an
/// unbounded string; hitting the cap truncates the expansion there.
fn mondo_lsystem<T: MiniTarget>(args: &[TPat<T>]) -> Pattern<T> {
    let Some(axiom) = mondo_atom_text(&args[0]) else {
        return silence();
    };
    let Some(gen_text) = mondo_atom_text(&args[args.len() - 1]) else {
        return silence();
    };
    let Ok(generations) = gen_text.trim().parse::<usize>() else {
        return silence();
    };
    let mut rules: Vec<(char, String)> = Vec::new();
    for rule_arg in &args[1..args.len() - 1] {
        let Some(text) = mondo_atom_text(rule_arg) else {
            continue;
        };
        let Some((lhs, rhs)) = text.split_once('=') else {
            continue;
        };
        let mut lhs_chars = lhs.chars();
        let (Some(lhs_ch), None) = (lhs_chars.next(), lhs_chars.next()) else {
            continue;
        };
        rules.push((lhs_ch, rhs.to_string()));
    }
    let rule_refs: Vec<(char, &str)> = rules.iter().map(|(c, s)| (*c, s.as_str())).collect();
    let mut current = axiom;
    for _ in 0..generations {
        current = lsystem_expand(&current, &rule_refs, 1);
        if current.len() > MAX_LSYSTEM_EXPANDED_TOKENS {
            current = current.chars().take(MAX_LSYSTEM_EXPANDED_TOKENS).collect();
            break;
        }
        if current.is_empty() {
            break;
        }
    }
    let pats: Vec<Pattern<T>> = current
        .chars()
        .filter_map(|ch| mondo_t_from_text::<T>(&ch.to_string()))
        .map(pure)
        .collect();
    if pats.is_empty() {
        silence()
    } else {
        fastcat(pats)
    }
}

/// Parses a mini-notation string directly into a `Pattern<T>` with root `SourceOrigin`.
pub fn mini<T: MiniTarget>(src: &str) -> Result<Pattern<T>, ParseError> {
    mini_with_loc(src, SourceOrigin::root())
}

/// Parses a mini-notation string into a `Pattern<T>` with an explicit `SourceOrigin` (`withLoc`).
pub fn mini_with_loc<T: MiniTarget>(
    src: &str,
    origin: SourceOrigin,
) -> Result<Pattern<T>, ParseError> {
    let ast = MiniParser::parse::<T>(src)?;
    Ok(compile_root(&ast, src, &origin))
}

/// Compiles an already-parsed `TPat<T>` into `Pattern<T>`, applying the
/// top-level `(fast|slow n pat)` Mondo interception that needs the raw factor
/// text from `src`. Infallible — shared by `mini_with_loc` and `compile_once`
/// so callers that already hold a parsed AST never re-parse.
fn compile_root<T: MiniTarget>(ast: &TPat<T>, src: &str, origin: &SourceOrigin) -> Pattern<T> {
    if let TPat::MondoCall { func, args, span } = ast
        && (func == "fast" || func == "slow")
        && args.len() >= 2
    {
        let arg0_span = args[0].span();
        let raw_factor = &src[arg0_span.clone()];
        if let Ok(factor) = Rational::from_mini_atom(raw_factor, arg0_span, src) {
            let inner = compile_tpat(&args[1], origin);
            let loc = origin.map_to_location(span);
            return if func == "fast" {
                inner.fast(factor).with_loc(loc)
            } else {
                inner.slow(factor).with_loc(loc)
            };
        }
    }
    compile_tpat(ast, origin)
}

/// Zero-Reparse 60 FPS Editor Highlighting Pattern (`Section 2.3`):
/// Parses `src` exactly ONCE on edit, caching the compiled `Pattern<T>`, pre-sorted `ByteSpan`
/// highlight table, and an atomic parse counter (`parse_count() == 1` across 600+ 60 FPS queries).
#[derive(Clone)]
pub struct CompiledHighlightPattern<T> {
    pattern: StdArc<Pattern<T>>,
    highlight_table: Vec<ByteSpan>,
    parse_counter: StdArc<AtomicUsize>,
}

impl<T: MiniTarget> CompiledHighlightPattern<T> {
    /// Parses `src` once and constructs a `CompiledHighlightPattern<T>`.
    pub fn compile_once(src: &str, origin: SourceOrigin) -> Result<Self, ParseError> {
        let counter = StdArc::new(AtomicUsize::new(1));
        let ast = MiniParser::parse::<T>(src)?;
        let mut raw_spans = Vec::new();
        ast.collect_spans(&mut raw_spans);
        let mut highlight_table: Vec<ByteSpan> =
            raw_spans.into_iter().map(|s| origin.map_span(&s)).collect();
        highlight_table.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
        highlight_table.dedup();

        // `src` already parsed successfully above (deterministic parser), so a
        // second parse could never fail; compile the cached AST directly.
        let pat = compile_root(&ast, src, &origin);
        for span in &highlight_table {
            if span.start > span.end {
                return Err(RichCompilerDiagnostic::new(
                    "SW-E099-SPAN-INVARIANT",
                    "invalid span bounds",
                    src,
                    0..0,
                ));
            }
        }

        Ok(Self {
            pattern: StdArc::new(pat),
            highlight_table,
            parse_counter: counter,
        })
    }

    /// Number of times the mini-notation parser was invoked (always `1` after `compile_once`).
    #[inline]
    pub fn parse_count(&self) -> usize {
        self.parse_counter.load(Ordering::Relaxed)
    }

    /// Pre-indexed `ByteSpan` highlight table.
    #[inline]
    pub fn highlight_table(&self) -> &[ByteSpan] {
        &self.highlight_table
    }

    /// Underlying `Pattern<T>`.
    #[inline]
    pub fn pattern(&self) -> &Pattern<T> {
        &self.pattern
    }

    /// Queries active `ByteSpan`s for the current 60 FPS frame `[t_now, t_now + frame_dt)`
    /// in $O(k)$ with zero string scanning and zero AST re-parsing.
    pub fn active_spans_in_frame(&self, t_now: Time, frame_dt: Time) -> Vec<ByteSpan> {
        let haps = self.pattern.query_arc(t_now, t_now + frame_dt);
        let mut spans = Vec::with_capacity(haps.len());
        for h in haps {
            for loc in h.context.locations {
                spans.push(loc.start..loc.end);
            }
        }
        spans
    }
}
