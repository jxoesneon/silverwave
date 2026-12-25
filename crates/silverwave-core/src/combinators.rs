//! Complete 1:1 Strudel + TidalCycles pattern constructors, time modifiers,
//! conditional/structural combinators, stereo juxtaposition, and `ControlPatternOps`.

use crate::algebra::{
    PatternFunctor, PatternMonad, lift_a2_both, lift_a2_left, lift_a2_right, reset_join,
    restart_join,
};
use crate::pattern::{ControlPattern, IntoPattern, Pattern};
use crate::rational::{Time, TimeExt};
use crate::signals::{log2_f64, time_to_rand, time_to_rand_seeded};
use crate::span::{Context, Hap, TimeSpan};
use crate::value::{ControlMap, NoteValue, State, Value};
use alloc::string::{String, ToString};
use alloc::sync::Arc as StdArc;
use alloc::vec;
use alloc::vec::Vec;

/// Returns a discrete pattern repeating `value` once per integer cycle `[n, n + 1)`.
pub fn pure<T: Clone + Send + Sync + 'static>(value: T) -> Pattern<T> {
    Pattern::new(move |state: &State| {
        state
            .span
            .split_cycles()
            .into_iter()
            .map(|sub| {
                let whole = TimeSpan::cycle_of(sub.begin);
                Hap::discrete(whole, sub, value.clone(), Context::empty())
            })
            .collect()
    })
}

/// Returns the empty pattern yielding `vec![]` for every query.
pub fn silence<T: 'static>() -> Pattern<T> {
    Pattern::new(|_| Vec::new())
}

/// Overlays all patterns simultaneously in time, concatenating their `Hap`s.
pub fn stack<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    Pattern::new(move |state: &State| {
        let mut out = Vec::new();
        for p in &patterns {
            out.extend(p.query(state));
        }
        out
    })
}

/// Plays `patterns` sequentially, one pattern per cycle, cycling modulo `patterns.len()`.
pub fn slowcat<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    Pattern::new(move |state: &State| {
        let n = patterns.len() as i64;
        let mut out = Vec::new();
        for sub in state.span.split_cycles() {
            let cyc = sub.begin.sam().numer();
            let idx = cyc.rem_euclid(n) as usize;
            let pat_cyc = cyc.div_euclid(n);
            let offset = Time::from_integer(cyc - pat_cyc);
            let shifted_span = sub.shift(-offset);
            let sub_state = state.with_span(shifted_span);
            for hap in patterns[idx].query(&sub_state) {
                out.push(hap.with_span(|s| s.shift(offset)));
            }
        }
        out
    })
}

/// Alias for `slowcat` (`cat` in Strudel/Tidal).
#[inline]
pub fn cat<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    slowcat(patterns)
}

/// TidalCycles `slowcatPrime`: queries each selected pattern at the original cycle time `c`.
pub fn slowcat_prime<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    Pattern::new(move |state: &State| {
        let n = patterns.len() as i64;
        let mut out = Vec::new();
        for sub in state.span.split_cycles() {
            let cyc = sub.begin.sam().numer();
            let idx = cyc.rem_euclid(n) as usize;
            let sub_state = state.with_span(sub);
            out.extend(patterns[idx].query(&sub_state));
        }
        out
    })
}

/// Concatenates all `patterns` within a single cycle (`slowcat(patterns).fast(patterns.len())`).
pub fn fastcat<T: Clone + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let len = Time::from_integer(patterns.len() as i64);
    slowcat(patterns).fast(len)
}

/// Alias for `fastcat` (`sequence` in Tidal).
#[inline]
pub fn sequence<T: Clone + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    fastcat(patterns)
}

/// Converts a list of values into a single-cycle equal subdivision pattern (`fromList`).
pub fn from_list<T: Clone + Send + Sync + 'static>(items: Vec<T>) -> Pattern<T> {
    fastcat(items.into_iter().map(pure).collect())
}

/// Concatenates weighted `(duration, pattern)` pairs within a single cycle.
pub fn timecat<T: Clone + 'static>(weighted: Vec<(Time, Pattern<T>)>) -> Pattern<T> {
    let active: Vec<(Time, Pattern<T>)> = weighted
        .into_iter()
        .filter(|(w, _)| *w > Time::zero())
        .collect();
    if active.is_empty() {
        return silence();
    }
    // `active` is non-empty and every weight passed the `w > 0` filter, so `total > 0`.
    let total: Time = active.iter().fold(Time::zero(), |acc, (w, _)| acc + *w);
    let mut segments = Vec::with_capacity(active.len());
    let mut cursor = Time::zero();
    for (w, pat) in active {
        let begin = cursor / total;
        let end = (cursor + w) / total;
        cursor = cursor + w;
        segments.push(pat.compress(begin, end));
    }
    stack(segments)
}

/// Generates `[0, 1, ..., n - 1]` subdivided evenly across each cycle (`run`).
pub fn run(n: i64) -> Pattern<i64> {
    if n <= 0 {
        return silence();
    }
    from_list((0..n).collect())
}

/// Generates `[0..1]`, `[0..2]`, ..., `[0..n]` across consecutive cycles (`scan`).
pub fn scan(n: i64) -> Pattern<i64> {
    if n <= 0 {
        return silence();
    }
    slowcat((1..=n).map(run).collect())
}

// ---------------------------------------------------------------------------
// Pick family (Strudel `pick` / `pickmod` / `pickOut` / `pickReset` /
// `pickRestart` / `pickF` and their modulo variants), plus the simpler
// cycle-indexed shorthand requested for SilverWave.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum PickJoin {
    Inner,
    Outer,
    Squeeze,
    Reset,
    Restart,
}

fn pick_impl<T: Clone + 'static>(
    index_pat: &Pattern<i64>,
    patterns: Vec<Pattern<T>>,
    modulo: bool,
    join: PickJoin,
) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let len = patterns.len() as i64;
    let nested = index_pat.fmap(move |&i| {
        let idx = if modulo {
            i.rem_euclid(len)
        } else {
            i.clamp(0, len - 1)
        } as usize;
        patterns[idx].clone()
    });
    match join {
        PickJoin::Inner => <Pattern<T> as PatternMonad<T>>::inner_join(&nested),
        PickJoin::Outer => <Pattern<T> as PatternMonad<T>>::outer_join(&nested),
        PickJoin::Squeeze => <Pattern<T> as PatternMonad<T>>::squeeze_join(&nested),
        PickJoin::Reset => reset_join(&nested),
        PickJoin::Restart => restart_join(&nested),
    }
}

/// Cycle-indexed pattern rotation: plays `patterns[i]` during cycles where
/// `cycle_index % patterns.len() == i`, one whole pattern per cycle.
/// This is exactly `slowcat(patterns)`; it is provided under a `pick` name
/// for the cycle-indexed reading of Strudel `pick` (where a slow-cycling
/// index pattern such as `<0 1 2>` produces the same rotation).
/// For the full Strudel semantics — where an arbitrary index pattern's
/// event structure selects patterns — use `Pattern<i64>::pick` (method)
/// or `pick_indexed` (free function).
pub fn pick_cycle<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    slowcat(patterns)
}

/// Free-function shorthand for [`pick_cycle`]: cycle-indexed rotation,
/// `patterns[i]` sounding in cycles `cycle % len == i`.
/// (The Strudel index-pattern form is `index_pat.pick(patterns)` or
/// [`pick_indexed`]; both spellings coexist because Rust methods and free
/// functions live in different namespaces.)
pub fn pick<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    pick_cycle(patterns)
}

/// Strudel `pick` (free form): an index pattern selects a pattern from
/// `patterns` for each of its events; out-of-range indices clamp to the
/// nearest valid entry. The selected pattern is flattened with inner-join
/// alignment — its own event structure (`whole`s) survives, intersected
/// with the selecting event's `part` (Strudel `innerJoin`).
pub fn pick_indexed<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, false, PickJoin::Inner)
}

/// Strudel `pickmod` (free form): like [`pick_indexed`], but indices wrap
/// modulo `patterns.len()` instead of clamping. Negative indices wrap
/// Euclidean-style (`-1` picks the last pattern), matching SilverWave's
/// other indexing helpers rather than JavaScript's signed `%`.
pub fn pickmod<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, true, PickJoin::Inner)
}

/// Alias for [`pickmod`] making the index-pattern argument explicit.
pub fn pickmod_indexed<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pickmod(index_pat, patterns)
}

/// Strudel `pickOut` (free form): like [`pick_indexed`], but flattened with
/// outer-join alignment — the selecting (outer) event keeps its `whole`
/// and `part`.
pub fn pick_out<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, false, PickJoin::Outer)
}

/// Strudel `pickmodOut` (free form): wrapping-index version of [`pick_out`].
pub fn pickmod_out<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, true, PickJoin::Outer)
}

/// Strudel `pickReset` (free form): like [`pick_indexed`], but each selected
/// pattern is reset to `t = 0` at its selecting event's onset (`resetJoin`).
pub fn pick_reset<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, false, PickJoin::Reset)
}

/// Strudel `pickmodReset` (free form): wrapping-index version of [`pick_reset`].
pub fn pickmod_reset<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, true, PickJoin::Reset)
}

/// Strudel `pickRestart` (free form): like [`pick_indexed`], but each
/// selected pattern restarts from cycle 0 at its selecting event
/// (`restartJoin`).
pub fn pick_restart<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, false, PickJoin::Restart)
}

/// Strudel `pickmodRestart` (free form): wrapping-index version of
/// [`pick_restart`].
pub fn pickmod_restart<T: Clone + 'static>(
    index_pat: Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    pick_impl(&index_pat, patterns, true, PickJoin::Restart)
}

impl Pattern<i64> {
    /// Strudel `pick`: this index pattern selects patterns from `patterns`
    /// (clamping out-of-range indices), flattened with inner-join alignment.
    /// Example (Strudel docs): index events `0 1 0 [0,1]` over patterns
    /// `[1 2 3 4]` and `[10 20 30 40]` yield `1 20 3 [4,40]`.
    pub fn pick<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, false, PickJoin::Inner)
    }

    /// Strudel `pickmod`: like [`Pattern::pick`], but indices wrap modulo
    /// `patterns.len()` (Euclidean, so negatives wrap from the end).
    pub fn pickmod<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, true, PickJoin::Inner)
    }

    /// Strudel `pickOut`: [`Pattern::pick`] with outer-join alignment.
    pub fn pick_out<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, false, PickJoin::Outer)
    }

    /// Strudel `pickmodOut`: wrapping [`Pattern::pick_out`].
    pub fn pickmod_out<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, true, PickJoin::Outer)
    }

    /// Strudel `pickReset`: [`Pattern::pick`] with reset-join flattening —
    /// the chosen pattern restarts its cycle at each selecting onset.
    pub fn pick_reset<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, false, PickJoin::Reset)
    }

    /// Strudel `pickmodReset`: wrapping [`Pattern::pick_reset`].
    pub fn pickmod_reset<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, true, PickJoin::Reset)
    }

    /// Strudel `pickRestart`: [`Pattern::pick`] with restart-join flattening.
    pub fn pick_restart<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, false, PickJoin::Restart)
    }

    /// Strudel `pickmodRestart`: wrapping [`Pattern::pick_restart`].
    pub fn pickmod_restart<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, true, PickJoin::Restart)
    }

    /// Strudel `inhabit` / `pickSqueeze`: [`Pattern::pick`] with squeeze-join
    /// flattening — one full cycle of the chosen pattern is compressed into
    /// each selecting event.
    pub fn inhabit<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, false, PickJoin::Squeeze)
    }

    /// Strudel `inhabitmod`: wrapping [`Pattern::inhabit`].
    pub fn inhabitmod<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        pick_impl(self, patterns, true, PickJoin::Squeeze)
    }

    /// Strudel `pickF`: this index pattern picks which function in `funcs`
    /// to apply to `pat` (clamping out-of-range indices). The transformed
    /// patterns are flattened with inner-join alignment, so each function
    /// governs the selecting event's span in its own transformed time.
    pub fn pick_f<T, F>(&self, funcs: Vec<F>, pat: &Pattern<T>) -> Pattern<T>
    where
        T: Clone + 'static,
        F: Fn(&Pattern<T>) -> Pattern<T> + Send + Sync + 'static,
    {
        if funcs.is_empty() {
            return silence();
        }
        let transformed: Vec<Pattern<T>> = funcs.iter().map(|f| f(pat)).collect();
        let len = transformed.len() as i64;
        let nested = self.fmap(move |&i| {
            let idx = i.clamp(0, len - 1) as usize;
            transformed[idx].clone()
        });
        <Pattern<T> as PatternMonad<T>>::inner_join(&nested)
    }

    /// Strudel `pickmodF`: wrapping [`Pattern::pick_f`].
    pub fn pickmod_f<T, F>(&self, funcs: Vec<F>, pat: &Pattern<T>) -> Pattern<T>
    where
        T: Clone + 'static,
        F: Fn(&Pattern<T>) -> Pattern<T> + Send + Sync + 'static,
    {
        if funcs.is_empty() {
            return silence();
        }
        let transformed: Vec<Pattern<T>> = funcs.iter().map(|f| f(pat)).collect();
        let len = transformed.len() as i64;
        let nested = self.fmap(move |&i| {
            let idx = i.rem_euclid(len) as usize;
            transformed[idx].clone()
        });
        <Pattern<T> as PatternMonad<T>>::inner_join(&nested)
    }
}

/// Strudel `pickF` (free form): see [`Pattern::pick_f`].
pub fn pick_f<T, F>(index_pat: Pattern<i64>, funcs: Vec<F>, pat: &Pattern<T>) -> Pattern<T>
where
    T: Clone + 'static,
    F: Fn(&Pattern<T>) -> Pattern<T> + Send + Sync + 'static,
{
    index_pat.pick_f(funcs, pat)
}

/// Strudel `pickmodF` (free form): see [`Pattern::pickmod_f`].
pub fn pickmod_f<T, F>(index_pat: Pattern<i64>, funcs: Vec<F>, pat: &Pattern<T>) -> Pattern<T>
where
    T: Clone + 'static,
    F: Fn(&Pattern<T>) -> Pattern<T> + Send + Sync + 'static,
{
    index_pat.pickmod_f(funcs, pat)
}

/// Applicative zip (Strudel/Tidal `appBoth` alignment, `<*>`): intersects the
/// `part`s of `a` and `b` hap-by-hap and combines overlapping values with
/// `f`. `whole`s are intersected when both sides are discrete; pairs whose
/// discrete `whole`s do not overlap are dropped. This is *not* Strudel's
/// stepwise `zip` (which interleaves patterns' steps into one dense cycle);
/// that stepwise sense is intentionally not provided under this name.
pub fn zip_with<A, B, C, F>(f: F, a: &Pattern<A>, b: &Pattern<B>) -> Pattern<C>
where
    A: 'static,
    B: 'static,
    C: 'static,
    F: Fn(&A, &B) -> C + Send + Sync + 'static,
{
    lift_a2_both(a, b, f)
}

/// Pair-valued [`zip_with`]: overlapping haps yield `(a_value, b_value)`.
pub fn zip<A, B>(a: &Pattern<A>, b: &Pattern<B>) -> Pattern<(A, B)>
where
    A: Clone + 'static,
    B: Clone + 'static,
{
    zip_with(|x, y| (x.clone(), y.clone()), a, b)
}

/// Strudel free-form `mask(mask_pat, pat)`: keeps only the parts of `pat`
/// that overlap `true` events of `mask_pat`. (The method form
/// `pat.mask(mask_pat)` is the idiomatic spelling; argument order here
/// follows the task's `mask(pat, mask_pat)` description via delegation.)
pub fn mask<T: Clone + 'static>(pat: &Pattern<T>, mask_pat: &Pattern<bool>) -> Pattern<T> {
    pat.mask(mask_pat)
}

/// Strudel `pressBy` (free form): each event of `pat` is displaced into the
/// final `(1 - r)` fraction of its own span. See [`Pattern::press_by`].
pub fn press_by<T: Clone + 'static>(r: Time, pat: &Pattern<T>) -> Pattern<T> {
    pat.press_by(r)
}

/// Strudel `press` (free form): [`press_by`] with `r = 1/2`.
pub fn press<T: Clone + 'static>(pat: &Pattern<T>) -> Pattern<T> {
    pat.press()
}

/// Strudel `steady(value)`: a constant continuous pattern — one hap with
/// `whole == None` spanning the whole query arc, holding `value`.
/// Distinct from [`pure`] (one discrete event per cycle) and from the
/// method [`Pattern::steady`] (sample-and-hold of an existing pattern).
pub fn steady<T: Clone + Send + Sync + 'static>(value: T) -> Pattern<T> {
    Pattern::new(move |state: &State| {
        vec![Hap::continuous(state.span, value.clone(), Context::empty())]
    })
}

impl<T: Clone + 'static> Pattern<T> {
    /// Speeds up the pattern by `factor`. If `factor < 0`, reverses and speeds up by `|factor|`.
    pub fn fast(&self, factor: Time) -> Self {
        if factor == Time::zero() {
            return silence();
        }
        if factor < Time::zero() {
            return self.rev().fast(factor.abs());
        }
        let inv = Time::one() / factor;
        self.with_query_time(move |t| t * factor)
            .with_hap_time(move |t| t * inv)
    }

    /// Patterned `fast` accepting a `Pattern<Time>` (or any `IntoPattern<Time>`).
    pub fn fast_pat<P: IntoPattern<Time>>(&self, factor: P) -> Self {
        let base = self.clone();
        let fpat = factor.into_pattern();
        let nested = fpat.fmap(move |&f| base.fast(f));
        <Self as PatternMonad<T>>::inner_join(&nested)
    }

    /// Slows down the pattern by `factor` (`fast(1 / factor)`).
    pub fn slow(&self, factor: Time) -> Self {
        if factor == Time::zero() {
            return silence();
        }
        self.fast(Time::one() / factor)
    }

    /// Patterned `slow` accepting a `Pattern<Time>` (or any `IntoPattern<Time>`).
    pub fn slow_pat<P: IntoPattern<Time>>(&self, factor: P) -> Self {
        let base = self.clone();
        let fpat = factor.into_pattern();
        let nested = fpat.fmap(move |&f| base.slow(f));
        <Self as PatternMonad<T>>::inner_join(&nested)
    }

    /// Reverses the order of events within each integer cycle `[n, n + 1)`.
    pub fn rev(&self) -> Self {
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                let mirror = |t: Time| cyc + Time::one() - (t - cyc);
                let reflected_query = TimeSpan::new_clamped(mirror(sub.end), mirror(sub.begin));
                let sub_state = state.with_span(reflected_query);
                for hap in pat.query(&sub_state) {
                    let mapped_whole = hap
                        .whole
                        .map(|w| TimeSpan::new_clamped(mirror(w.end), mirror(w.begin)));
                    let mapped_part =
                        TimeSpan::new_clamped(mirror(hap.part.end), mirror(hap.part.begin));
                    if let Some(part) = sub.intersection(mapped_part) {
                        out.push(Hap {
                            whole: mapped_whole,
                            part,
                            value: hap.value,
                            context: hap.context,
                        });
                    }
                }
            }
            out
        })
    }

    /// Alternates normal and reversed cycles (`every(2, |p| p.rev())`).
    pub fn palindrome(&self) -> Self {
        self.every(2, |p| p.rev())
    }

    /// Shifts the pattern earlier in time by `offset` cycles (`<~`).
    pub fn early(&self, offset: Time) -> Self {
        self.with_query_time(move |t| t + offset)
            .with_hap_time(move |t| t - offset)
    }

    /// Patterned `early`.
    pub fn early_pat<P: IntoPattern<Time>>(&self, offset: P) -> Self {
        let base = self.clone();
        let opat = offset.into_pattern();
        let nested = opat.fmap(move |&o| base.early(o));
        <Self as PatternMonad<T>>::inner_join(&nested)
    }

    /// Shifts the pattern later in time by `offset` cycles (`~>`).
    pub fn late(&self, offset: Time) -> Self {
        self.early(-offset)
    }

    /// Patterned `late`.
    pub fn late_pat<P: IntoPattern<Time>>(&self, offset: P) -> Self {
        let base = self.clone();
        let opat = offset.into_pattern();
        let nested = opat.fmap(move |&o| base.late(o));
        <Self as PatternMonad<T>>::inner_join(&nested)
    }

    /// Rotates the pattern start by `1 / n` of a cycle each cycle (`iter`).
    pub fn iter(&self, n: i64) -> Self {
        if n <= 0 {
            return silence();
        }
        let shifts: Vec<Self> = (0..n).map(|i| self.early(Time::new_const(i, n))).collect();
        slowcat_prime(shifts)
    }

    /// Rotates the pattern start backwards by `1 / n` of a cycle each cycle (`iterBack` / `iter'`).
    pub fn iter_back(&self, n: i64) -> Self {
        if n <= 0 {
            return silence();
        }
        let shifts: Vec<Self> = (0..n).map(|i| self.late(Time::new_const(i, n))).collect();
        slowcat_prime(shifts)
    }

    /// Samples a (possibly continuous) pattern at `n` evenly spaced discrete steps per cycle.
    pub fn segment(&self, n: Time) -> Self {
        if n <= Time::zero() {
            return silence();
        }
        let pat = self.clone();
        let step_dur = Time::one() / n;
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                let steps = n.floor_i64().max(1);
                for k in 0..steps {
                    let sb = cyc + Time::from_integer(k) * step_dur;
                    let se = (sb + step_dur).min(cyc + Time::one());
                    // `step_dur > 0` and `k < n` implies `sb < cyc + 1`, so `se > sb`
                    // and the step window is always a valid span.
                    let step_whole = TimeSpan { begin: sb, end: se };
                    let Some(step_part) = sub.intersection(step_whole) else {
                        continue;
                    };
                    let mid = step_whole.midpoint();
                    let sample_span =
                        TimeSpan::new_clamped(mid, mid + Time::new_const(1, 1_000_000));
                    let mut sample_state = state.with_span(sample_span);
                    sample_state.query_context.global_span = sample_span;
                    for h in pat.query(&sample_state) {
                        out.push(Hap::discrete(step_whole, step_part, h.value, h.context));
                    }
                }
            }
            out
        })
    }

    /// Compresses each cycle of `self` into `[begin, end)` within the cycle (`0 <= begin < end <= 1`).
    pub fn compress(&self, begin: Time, end: Time) -> Self {
        if begin < Time::zero() || end > Time::one() || begin >= end {
            return silence();
        }
        let dur = end - begin;
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                // `begin < end` is enforced by the guard above, so `win` is always valid.
                let win = TimeSpan {
                    begin: cyc + begin,
                    end: cyc + end,
                };
                let Some(active) = sub.intersection(win) else {
                    continue;
                };
                let qb = cyc + (active.begin - win.begin) / dur;
                let qe = cyc + (active.end - win.begin) / dur;
                // `active` is non-empty and `dur > 0`, so `qe - qb = active.duration() / dur > 0`.
                let qspan = TimeSpan { begin: qb, end: qe };
                for hap in pat.query(&state.with_span(qspan)) {
                    let map_t = |t: Time| cyc + begin + (t - cyc) * dur;
                    let mapped = hap.with_span(|s| s.with_time(map_t));
                    if let Some(p) = active.intersection(mapped.part) {
                        out.push(Hap {
                            whole: mapped.whole,
                            part: p,
                            value: mapped.value,
                            context: mapped.context,
                        });
                    }
                }
            }
            out
        })
    }

    /// Zooms into `[begin, end)` of each cycle, expanding it to fill the full cycle `[0, 1)`.
    pub fn zoom(&self, begin: Time, end: Time) -> Self {
        if begin < Time::zero() || end > Time::one() || begin >= end {
            return silence();
        }
        let dur = end - begin;
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                let qb = cyc + begin + (sub.begin - cyc) * dur;
                let qe = cyc + begin + (sub.end - cyc) * dur;
                // `sub` is non-empty and `dur > 0`, so `qe - qb = sub.duration() * dur > 0`.
                let qspan = TimeSpan { begin: qb, end: qe };
                for hap in pat.query(&state.with_span(qspan)) {
                    let map_t = |t: Time| cyc + (t - (cyc + begin)) / dur;
                    let mapped = hap.with_span(|s| s.with_time(map_t));
                    if let Some(p) = sub.intersection(mapped.part) {
                        out.push(Hap {
                            whole: mapped.whole,
                            part: p,
                            value: mapped.value,
                            context: mapped.context,
                        });
                    }
                }
            }
            out
        })
    }

    /// Applies `f` inside cycles scaled by `factor`: `self.fast(factor)` -> `f` -> `.slow(factor)`.
    pub fn inside<F>(&self, factor: Time, f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        if factor == Time::zero() {
            return silence();
        }
        f(&self.fast(factor)).slow(factor)
    }

    /// Applies `f` outside cycles scaled by `factor`: `self.slow(factor)` -> `f` -> `.fast(factor)`.
    pub fn outside<F>(&self, factor: Time, f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        if factor == Time::zero() {
            return silence();
        }
        f(&self.slow(factor)).fast(factor)
    }

    /// Applies `f` only within the sub-cycle window `[begin, end)` of each cycle (`within`).
    pub fn within<F>(&self, begin: Time, end: Time, f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        if begin >= end || begin < Time::zero() || end > Time::one() {
            return self.clone();
        }
        let transformed = f(self);
        let orig = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                if begin > Time::zero()
                    && let Some(pre) =
                        TimeSpan::new(cyc, cyc + begin).and_then(|w| sub.intersection(w))
                {
                    out.extend(orig.query(&state.with_span(pre)));
                }
                if let Some(mid) =
                    TimeSpan::new(cyc + begin, cyc + end).and_then(|w| sub.intersection(w))
                {
                    out.extend(transformed.query(&state.with_span(mid)));
                }
                if end < Time::one()
                    && let Some(post) = TimeSpan::new(cyc + end, cyc + Time::one())
                        .and_then(|w| sub.intersection(w))
                {
                    out.extend(orig.query(&state.with_span(post)));
                }
            }
            out
        })
    }

    /// Loops the first `fraction` of each cycle across the entire cycle.
    pub fn linger(&self, fraction: Time) -> Self {
        if fraction <= Time::zero() {
            return silence();
        }
        self.zoom(Time::zero(), fraction.min(Time::one()))
            .fast(Time::one() / fraction)
    }

    /// Delays every second subdivision of `n` per cycle by `offset` (`0 <= offset <= 1`).
    pub fn swing_by(&self, offset: Time, n: Time) -> Self {
        if n <= Time::zero() {
            return self.clone();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let step = Time::one() / n;
            let shift = step * offset / Time::from_integer(2);
            let mut out = Vec::new();
            for hap in pat.query(state) {
                let onset = hap.whole_or_part().begin;
                let idx = (onset.cycle_pos() * n).floor_i64();
                if idx.rem_euclid(2) == 1 {
                    out.push(hap.with_span(|s| s.shift(shift)));
                } else {
                    out.push(hap);
                }
            }
            out
        })
    }

    /// Shorthand for `swing_by(Time::new_const(1, 3), n)`.
    pub fn swing(&self, n: Time) -> Self {
        self.swing_by(Time::new_const(1, 3), n)
    }

    /// Loops a slice of `cycles` length starting at `offset` cycles indefinitely (`ribbon`).
    pub fn ribbon(&self, offset: Time, cycles: Time) -> Self {
        if cycles <= Time::zero() {
            return silence();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let rel = sub.begin % cycles;
                let wrapped_begin = offset
                    + if rel < Time::zero() {
                        rel + cycles
                    } else {
                        rel
                    };
                let delta = sub.begin - wrapped_begin;
                let qspan = sub.shift(-delta);
                for hap in pat.query(&state.with_span(qspan)) {
                    out.push(hap.with_span(|s| s.shift(delta)));
                }
            }
            out
        })
    }

    /// Applies `f` every `n` cycles (`cycle % n == 0`).
    pub fn every<F>(&self, n: i64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.every_offset(n, 0, f)
    }

    /// Applies `f` to every `n`-th cycle with a cycle offset `offset` (`(cycle - offset) % n == 0`).
    pub fn every_offset<F>(&self, n: i64, offset: i64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        if n <= 0 {
            return self.clone();
        }
        self.when(move |cyc| (cyc - offset).rem_euclid(n) == 0, f)
    }

    /// Applies each function in `fs` across consecutive cycles (`each`).
    pub fn each<F>(&self, fs: Vec<F>) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        if fs.is_empty() {
            return self.clone();
        }
        let variants: Vec<Self> = fs.into_iter().map(|f| f(self)).collect();
        slowcat_prime(variants)
    }

    /// Applies `f` only during cycles where `cond(cycle_index)` returns `true`.
    pub fn when<C, F>(&self, cond: C, f: F) -> Self
    where
        C: Fn(i64) -> bool + Send + Sync + 'static,
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        let base = self.clone();
        let transformed = f(self);
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam().numer();
                let s = state.with_span(sub);
                if cond(cyc) {
                    out.extend(transformed.query(&s));
                } else {
                    out.extend(base.query(&s));
                }
            }
            out
        })
    }

    /// Applies `f` when `(cycle_index % a) >= b`.
    pub fn whenmod<F>(&self, a: i64, b: i64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        if a <= 0 {
            return self.clone();
        }
        self.when(move |cyc| cyc.rem_euclid(a) >= b, f)
    }

    /// Patterned `whenmod` accepting `IntoPattern<i64>` for both `a` and `b` (`PP-06`, Uzu #2722).
    pub fn whenmod_pat<PA, PB, F>(&self, a: PA, b: PB, f: F) -> Self
    where
        PA: IntoPattern<i64>,
        PB: IntoPattern<i64>,
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        let base = self.clone();
        let f = StdArc::new(f);
        let pat_a = a.into_pattern();
        let pat_b = b.into_pattern();
        let combined = lift_a2_both(&pat_a, &pat_b, move |&va, &vb| {
            let f_ref = StdArc::clone(&f);
            base.whenmod(va, vb, move |p| f_ref(p))
        });
        <Self as PatternMonad<T>>::inner_join(&combined)
    }

    /// Applies `f` with probability `prob` per event (`sometimesBy`).
    pub fn sometimes_by<F>(&self, prob: f64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        let kept = self.degrade_by(prob);
        let transformed = f(&self.undegrade_by(prob));
        stack(vec![kept, transformed])
    }

    /// Applies `f` 50% of the time (`sometimes`).
    pub fn sometimes<F>(&self, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.sometimes_by(0.5, f)
    }

    /// Applies `f` 75% of the time (`often`).
    pub fn often<F>(&self, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.sometimes_by(0.75, f)
    }

    /// Applies `f` 25% of the time (`rarely`).
    pub fn rarely<F>(&self, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.sometimes_by(0.25, f)
    }

    /// Applies `f` 90% of the time (`almostAlways`).
    pub fn almost_always<F>(&self, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.sometimes_by(0.9, f)
    }

    /// Applies `f` 10% of the time (`almostNever`).
    pub fn almost_never<F>(&self, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.sometimes_by(0.1, f)
    }

    /// Always applies `f` (`always`).
    pub fn always<F>(&self, f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        f(self)
    }

    /// Never applies `f` (`never`).
    pub fn never<F>(&self, _f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        self.clone()
    }

    /// Divides each cycle into `n` chunks and applies `f` to a different chunk each cycle (`chunk`).
    pub fn chunk<F>(&self, n: i64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        if n <= 0 {
            return self.clone();
        }
        let variants: Vec<Self> = (0..n)
            .map(|i| {
                let b = Time::new_const(i, n);
                let e = Time::new_const(i + 1, n);
                self.within(b, e, &f)
            })
            .collect();
        slowcat_prime(variants)
    }

    /// Divides each cycle into `n` chunks and applies `f` to chunks in reverse cycle order (`chunkBack`).
    pub fn chunk_back<F>(&self, n: i64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        if n <= 0 {
            return self.clone();
        }
        let variants: Vec<Self> = (0..n)
            .rev()
            .map(|i| {
                let b = Time::new_const(i, n);
                let e = Time::new_const(i + 1, n);
                self.within(b, e, &f)
            })
            .collect();
        slowcat_prime(variants)
    }

    /// Repeats each event `n` times within its original `whole` duration (`ply`).
    pub fn ply(&self, n: Time) -> Self {
        let count = n.floor_i64();
        if count <= 0 {
            return silence();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for hap in pat.query(state) {
                let w = hap.whole_or_part();
                let sub_dur = w.duration() / Time::from_integer(count);
                for k in 0..count {
                    let sb = w.begin + Time::from_integer(k) * sub_dur;
                    let se = sb + sub_dur;
                    if let Some(sub_whole) = TimeSpan::new(sb, se)
                        && let Some(part) = hap.part.intersection(sub_whole)
                    {
                        out.push(Hap::discrete(
                            sub_whole,
                            part,
                            hap.value.clone(),
                            hap.context.clone(),
                        ));
                    }
                }
            }
            out
        })
    }

    /// Patterned `ply`.
    pub fn ply_pat<P: IntoPattern<Time>>(&self, n: P) -> Self {
        let base = self.clone();
        let npat = n.into_pattern();
        let nested = npat.fmap(move |&factor| base.ply(factor));
        <Self as PatternMonad<T>>::inner_join(&nested)
    }

    /// Stacks `self` with a time-shifted (`late(offset)`) and transformed (`f`) copy (`off`).
    pub fn off<F>(&self, offset: Time, f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        stack(vec![self.clone(), f(&self.late(offset))])
    }

    /// Stacks `self` with `f(self)` (`superimpose`).
    pub fn superimpose<F>(&self, f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        stack(vec![self.clone(), f(self)])
    }

    /// Applies each function in `fs` to `self` and stacks the results (`layer`).
    pub fn layer<F>(&self, fs: Vec<F>) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        stack(fs.into_iter().map(|f| f(self)).collect())
    }
}

impl Pattern<ControlMap> {
    /// Echoes `self` `n` times, each delayed by `time` cycles with `gain` attenuated by `feedback^k` (`stut`).
    pub fn stut(&self, n: usize, feedback: f64, time: Time) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let mut layers = Vec::with_capacity(n);
        let mut amp = 1.0;
        for k in 0..n {
            let offset = Time::from_integer(k as i64) * time;
            let cur_amp = amp;
            layers.push(self.late(offset).fmap(move |m| {
                let mut next = m.clone();
                let base_gain = next.get("gain").and_then(Value::as_f64).unwrap_or(1.0);
                next.insert("gain".to_string(), Value::Float(base_gain * cur_amp));
                next
            }));
            amp *= feedback;
        }
        stack(layers)
    }

    /// Strudel `echo`: `stut` with `(times, time, feedback)` parameter order.
    pub fn echo(&self, times: usize, time: Time, feedback: f64) -> ControlPattern {
        self.stut(times, feedback, time)
    }

    /// Echoes `self` `times` times, applying `f` cumulatively to each delayed tap (`echoWith`).
    pub fn echo_with<F>(&self, times: usize, time: Time, f: F) -> ControlPattern
    where
        F: Fn(&ControlPattern) -> ControlPattern,
    {
        if times == 0 {
            return silence();
        }
        let mut layers = Vec::with_capacity(times);
        let mut current = self.clone();
        for k in 0..times {
            let offset = Time::from_integer(k as i64) * time;
            layers.push(current.late(offset));
            current = f(&current);
        }
        stack(layers)
    }
}

/// Stereo juxtaposition combinators for `ControlPattern`.
pub trait StereoJux {
    /// Pans original pattern left (`pan = 0.0`) and `f(self)` right (`pan = 1.0`).
    fn jux<F>(&self, f: F) -> ControlPattern
    where
        F: FnOnce(&ControlPattern) -> ControlPattern;

    /// Pans original pattern to `0.5 - amount / 2` and `f(self)` to `0.5 + amount / 2`.
    fn jux_by<F>(&self, amount: f64, f: F) -> ControlPattern
    where
        F: FnOnce(&ControlPattern) -> ControlPattern;
}

impl StereoJux for ControlPattern {
    fn jux<F>(&self, f: F) -> ControlPattern
    where
        F: FnOnce(&ControlPattern) -> ControlPattern,
    {
        self.jux_by(1.0, f)
    }

    fn jux_by<F>(&self, amount: f64, f: F) -> ControlPattern
    where
        F: FnOnce(&ControlPattern) -> ControlPattern,
    {
        let amt = amount.clamp(0.0, 1.0);
        let left_pan = 0.5 - amt * 0.5;
        let right_pan = 0.5 + amt * 0.5;
        let left = self.fmap(move |m| {
            let mut next = m.clone();
            next.insert("pan".to_string(), Value::Float(left_pan));
            next
        });
        let right = f(self).fmap(move |m| {
            let mut next = m.clone();
            next.insert("pan".to_string(), Value::Float(right_pan));
            next
        });
        stack(vec![left, right])
    }
}

/// ControlPattern merge and arithmetic operators (`|>`, `#`, `<|`, `|+`, `|-`, `|*`, `|/`).
pub trait ControlPatternOps {
    /// `|>` and `#`: merges `other` into `self`, preferring `other`'s values on key collision (`app_left`).
    fn union_right(&self, other: &ControlPattern) -> ControlPattern;
    /// `<|`: merges `other` into `self`, preferring `self`'s values on key collision (`app_left`).
    fn union_left(&self, other: &ControlPattern) -> ControlPattern;

    /// `|+`, `|-`, `|*`, `|/`: structure-preserving (`app_left`) arithmetic on matching keys.
    fn add_ctrl(&self, other: &ControlPattern) -> ControlPattern;
    fn sub_ctrl(&self, other: &ControlPattern) -> ControlPattern;
    fn mul_ctrl(&self, other: &ControlPattern) -> ControlPattern;
    fn div_ctrl(&self, other: &ControlPattern) -> ControlPattern;

    /// Variants with explicit alignment (`app_left`, `app_right`, `app_both`).
    fn add_ctrl_in(&self, other: &ControlPattern) -> ControlPattern;
    fn add_ctrl_out(&self, other: &ControlPattern) -> ControlPattern;
    fn add_ctrl_both(&self, other: &ControlPattern) -> ControlPattern;

    /// Imposes rhythmic structure of a boolean pattern onto `self` (`struct`).
    fn struct_pat(&self, mask: &Pattern<bool>) -> ControlPattern;
}

fn merge_maps_arith<F>(a: &ControlMap, b: &ControlMap, op: F) -> ControlMap
where
    F: Fn(&Value, &Value) -> Value,
{
    let mut out = a.clone();
    for (k, vb) in b {
        if let Some(va) = out.get(k) {
            out.insert(k.clone(), op(va, vb));
        } else {
            out.insert(k.clone(), vb.clone());
        }
    }
    out
}

impl ControlPatternOps for ControlPattern {
    fn union_right(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_left(self, other, |a, b| {
            let mut out = a.clone();
            for (k, v) in b {
                out.insert(k.clone(), v.clone());
            }
            out
        })
    }

    fn union_left(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_left(self, other, |a, b| {
            let mut out = b.clone();
            for (k, v) in a {
                out.insert(k.clone(), v.clone());
            }
            out
        })
    }

    fn add_ctrl(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_left(self, other, |a, b| {
            merge_maps_arith(a, b, Value::add_numeric)
        })
    }

    fn sub_ctrl(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_left(self, other, |a, b| {
            merge_maps_arith(a, b, Value::sub_numeric)
        })
    }

    fn mul_ctrl(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_left(self, other, |a, b| {
            merge_maps_arith(a, b, Value::mul_numeric)
        })
    }

    fn div_ctrl(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_left(self, other, |a, b| {
            merge_maps_arith(a, b, Value::div_numeric)
        })
    }

    fn add_ctrl_in(&self, other: &ControlPattern) -> ControlPattern {
        self.add_ctrl(other)
    }

    fn add_ctrl_out(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_right(self, other, |a, b| {
            merge_maps_arith(a, b, Value::add_numeric)
        })
    }

    fn add_ctrl_both(&self, other: &ControlPattern) -> ControlPattern {
        lift_a2_both(self, other, |a, b| {
            merge_maps_arith(a, b, Value::add_numeric)
        })
    }

    fn struct_pat(&self, mask: &Pattern<bool>) -> ControlPattern {
        let filtered_mask = mask.filter_values(|&b| b);
        lift_a2_right(self, &filtered_mask, |m, _| m.clone())
    }
}

/// Helper to build a single-key `ControlPattern` from any `IntoPattern<Value>`.
pub fn ctrl_param<P: IntoPattern<Value>>(key: &str, pat: P) -> ControlPattern {
    let k = key.to_string();
    pat.into_pattern().fmap(move |v| {
        let mut m = ControlMap::new();
        m.insert(k.clone(), v.clone());
        m
    })
}

/// Sample / synth name control pattern (`s("bd")` / `sound("bd")`).
pub fn s<P: IntoPattern<String>>(pat: P) -> ControlPattern {
    pat.into_pattern().fmap(|name| {
        let mut m = ControlMap::new();
        m.insert("s".to_string(), Value::String(name.clone()));
        m
    })
}

/// Sample index control pattern (`n(0)`).
pub fn n<P: IntoPattern<i64>>(pat: P) -> ControlPattern {
    pat.into_pattern().fmap(|&idx| {
        let mut m = ControlMap::new();
        m.insert("n".to_string(), Value::Int(idx));
        m
    })
}

/// Note name or MIDI pitch control pattern (`note("c4")`).
pub fn note<P: IntoPattern<String>>(pat: P) -> ControlPattern {
    pat.into_pattern().fmap(|pitch| {
        let mut m = ControlMap::new();
        m.insert(
            "note".to_string(),
            Value::Note(NoteValue::Name(pitch.clone())),
        );
        m
    })
}

/// Gain control pattern (`gain(0.8)`).
pub fn gain<P: IntoPattern<f64>>(pat: P) -> ControlPattern {
    pat.into_pattern().fmap(|&g| {
        let mut m = ControlMap::new();
        m.insert("gain".to_string(), Value::Float(g));
        m
    })
}

/// Pan control pattern (`pan(0.5)`).
pub fn pan<P: IntoPattern<f64>>(pat: P) -> ControlPattern {
    pat.into_pattern().fmap(|&p| {
        let mut m = ControlMap::new();
        m.insert("pan".to_string(), Value::Float(p));
        m
    })
}

/// Low-pass filter cutoff control pattern (`lpf(800.0)`).
pub fn lpf<P: IntoPattern<f64>>(pat: P) -> ControlPattern {
    pat.into_pattern().fmap(|&hz| {
        let mut m = ControlMap::new();
        m.insert("lpf".to_string(), Value::Float(hz));
        m
    })
}

impl<T: Clone + 'static> Pattern<T> {
    /// Randomly drops events with probability `0.5` (`degrade_by(0.5)`).
    pub fn degrade(&self) -> Self {
        self.degrade_by(0.5)
    }

    /// Randomly drops events with probability `prob` in `[0.0, 1.0]`, keyed deterministically
    /// by each `Hap`'s onset time.
    pub fn degrade_by(&self, prob: f64) -> Self {
        let p = prob.clamp(0.0, 1.0);
        self.filter_haps(move |hap| time_to_rand(hap.whole_or_part().begin) >= p)
    }

    /// Patterned `degrade_by`.
    pub fn degrade_by_pat<P: IntoPattern<f64>>(&self, prob: P) -> Self {
        let base = self.clone();
        let ppat = prob.into_pattern();
        let nested = ppat.fmap(move |&p| base.degrade_by(p));
        <Self as PatternMonad<T>>::inner_join(&nested)
    }

    /// Inverse of `degrade`: retains the complementary 50% of events.
    pub fn undegrade(&self) -> Self {
        self.undegrade_by(0.5)
    }

    /// Inverse of `degrade_by(prob)`: retains events that `degrade_by(prob)` would drop.
    pub fn undegrade_by(&self, prob: f64) -> Self {
        let p = prob.clamp(0.0, 1.0);
        self.filter_haps(move |hap| time_to_rand(hap.whole_or_part().begin) < p)
    }
}

impl<T: Clone + 'static> Pattern<T> {
    /// `density(factor)`: TidalCycles alias for `fast` — plays the pattern
    /// `factor` times faster (density 2 = twice per cycle).
    pub fn density(&self, factor: Time) -> Self {
        self.fast(factor)
    }

    /// `with_haps(f)`: post-query transform over the whole `Vec<Hap<T>>`
    /// result for the query span (Strudel `withHaps`).
    pub fn with_haps<F>(&self, f: F) -> Self
    where
        F: Fn(&[Hap<T>]) -> Vec<Hap<T>> + Send + Sync + 'static,
    {
        let pat = self.clone();
        Self::new(move |state| f(&pat.query(state)))
    }

    /// `filter_when(pred)`: Strudel alias for `filter_haps`.
    pub fn filter_when<F>(&self, pred: F) -> Self
    where
        F: Fn(&Hap<T>) -> bool + Send + Sync + 'static,
    {
        self.filter_haps(pred)
    }

    /// `sort_haps_by_part()`: sorts each query result by `part` begin (then end).
    pub fn sort_haps_by_part(&self) -> Self {
        self.with_haps(|haps| {
            let mut out: Vec<Hap<T>> = haps.to_vec();
            out.sort_by(|a, b| {
                a.part
                    .begin
                    .cmp(&b.part.begin)
                    .then(a.part.end.cmp(&b.part.end))
            });
            out
        })
    }

    /// `defragment_haps()`: merges adjacent haps (sorted by `part`) that carry
    /// equal values and touch (`prev.part.end == next.part.begin`) into single
    /// haps spanning the union. The merged `whole` is kept only when both
    /// haps share it, otherwise `None`; context comes from the first hap.
    pub fn defragment_haps(&self) -> Self
    where
        T: PartialEq,
    {
        self.with_haps(|haps| {
            let mut sorted: Vec<Hap<T>> = haps.to_vec();
            sorted.sort_by(|a, b| {
                a.part
                    .begin
                    .cmp(&b.part.begin)
                    .then(a.part.end.cmp(&b.part.end))
            });
            let mut out: Vec<Hap<T>> = Vec::with_capacity(sorted.len());
            for hap in sorted {
                let mergeable = out.last().is_some_and(|last: &Hap<T>| {
                    last.value == hap.value && last.part.end == hap.part.begin
                });
                if mergeable {
                    // `mergeable` was just computed from `out.last()`, and
                    // nothing mutates `out` in between, so it is non-empty.
                    let last = out
                        .last_mut()
                        .expect("mergeable implies `out` is non-empty");
                    if last.whole != hap.whole {
                        last.whole = None;
                    }
                    last.part.end = hap.part.end;
                } else {
                    out.push(hap);
                }
            }
            out
        })
    }

    /// `discrete_only()`: keeps only discrete haps (`whole.is_some()`),
    /// dropping continuous-signal haps (Strudel `discreteOnly`).
    pub fn discrete_only(&self) -> Self {
        self.filter_haps(|hap| hap.whole.is_some())
    }

    /// `onsets_only()`: keeps only haps that begin at their onset:
    /// discrete haps whose `part` contains `whole.begin`, plus continuous
    /// haps starting exactly at the query span begin (Strudel `onsetsOnly`).
    pub fn onsets_only(&self) -> Self {
        let pat = self.clone();
        Self::new(move |state| {
            let arc_begin = state.span.begin;
            pat.query(state)
                .into_iter()
                .filter(|hap| {
                    hap.has_onset() || (hap.whole.is_none() && hap.part.begin == arc_begin)
                })
                .collect()
        })
    }

    /// `rot_l(fraction)`: rotates events left within each cycle by `fraction`
    /// of a cycle (TidalCycles `rotL`). Events crossing the cycle boundary
    /// wrap to the end of the same cycle; `whole` is preserved (shifted) only
    /// for unwrapped single-cycle segments, otherwise `None`.
    pub fn rot_l(&self, fraction: Time) -> Self {
        let f = fraction.cycle_pos();
        if f == Time::zero() {
            return self.clone();
        }
        let pat = self.clone();
        Self::new(move |state| {
            let arc = state.span;
            let expanded = TimeSpan::new_clamped(
                arc.begin.floor() - Time::one(),
                arc.end.ceil() + Time::one(),
            );
            let src_state = state.with_span(expanded);
            let mut out = Vec::new();
            for hap in pat.query(&src_state) {
                let mut seg_begin = hap.part.begin;
                while seg_begin < hap.part.end {
                    let cyc = seg_begin.floor();
                    let seg_end = hap.part.end.min(cyc + Time::one());
                    let s_local = seg_begin - cyc;
                    let e_local = seg_end - cyc;
                    let shifted_begin = s_local - f;
                    let shifted_end = e_local - f;
                    // Unwrapped piece (within the same cycle).
                    if shifted_begin >= Time::zero() {
                        push_rot_piece(
                            &mut out,
                            &hap,
                            cyc + shifted_begin,
                            cyc + shifted_end,
                            arc,
                            f,
                            cyc,
                        );
                    } else {
                        // Head piece wraps to the end of this cycle.
                        push_rot_piece(
                            &mut out,
                            &hap,
                            cyc + Time::one() + shifted_begin,
                            cyc + Time::one(),
                            arc,
                            f,
                            cyc,
                        );
                        // Tail piece stays at the cycle start.
                        if shifted_end > Time::zero() {
                            push_rot_piece(&mut out, &hap, cyc, cyc + shifted_end, arc, f, cyc);
                        }
                    }
                    seg_begin = seg_end;
                }
            }
            out
        })
    }

    /// `rot_r(fraction)`: rotates events right within each cycle by
    /// `fraction` of a cycle (TidalCycles `rotR`).
    pub fn rot_r(&self, fraction: Time) -> Self {
        self.rot_l(-fraction)
    }

    /// `focus_arc(begin, end)`: TidalCycles `focusArc` / Strudel `focus`
    /// restricted to an in-cycle arc — identical to [`Pattern::zoom`]:
    /// the `[begin, end)` slice of each cycle fills the full cycle, repeating
    /// every cycle. (`zoom` returns silence for arcs outside `[0, 1]`;
    /// Strudel's `focusSpan` additionally allows arcs longer than a cycle,
    /// which is not aliased here.)
    pub fn focus_arc(&self, begin: Time, end: Time) -> Self {
        self.zoom(begin, end)
    }

    /// Strudel `focus`: alias for [`Pattern::focus_arc`] / [`Pattern::zoom`].
    pub fn focus(&self, begin: Time, end: Time) -> Self {
        self.zoom(begin, end)
    }

    /// Method form of [`zip_with`]: intersect `self` with `other`, combining
    /// overlapping values with `f` (`appBoth` alignment).
    pub fn zip_with<B, C, F>(&self, f: F, other: &Pattern<B>) -> Pattern<C>
    where
        B: 'static,
        C: 'static,
        F: Fn(&T, &B) -> C + Send + Sync + 'static,
    {
        zip_with(f, self, other)
    }

    /// Method form of [`zip`]: pair overlapping values of `self` and `other`.
    pub fn zip<B>(&self, other: &Pattern<B>) -> Pattern<(T, B)>
    where
        B: Clone + 'static,
    {
        zip(self, other)
    }

    /// Strudel `mask(mask_pat)`: structure comes from `self` (`keepif.in`
    /// alignment). Only the parts of `self`'s haps overlapping `true` mask
    /// haps survive — a `self` hap can be fragmented into several pieces by
    /// a finer mask, and its original `whole` is preserved on each piece.
    /// Mask values `false` cut holes; non-overlapping mask regions drop out.
    pub fn mask(&self, mask_pat: &Pattern<bool>) -> Self {
        let filtered_mask = mask_pat.filter_values(|&b| b);
        lift_a2_left(self, &filtered_mask, |v, _| v.clone())
    }

    /// Strudel `maskAll`: like [`Pattern::mask`], but the mask's boolean
    /// values are ignored — `self` is fragmented by the mask's event
    /// structure (`keep.in` alignment) regardless of true/false.
    pub fn mask_all(&self, mask_pat: &Pattern<bool>) -> Self {
        lift_a2_left(self, mask_pat, |v, _| v.clone())
    }

    /// Strudel/Tidal `pressBy(r)`: displaces each event into the final
    /// `(1 - r)` fraction of its own `whole` (or `part` for continuous
    /// haps) — the event onset shifts later by `r * duration` and its
    /// sounding span shrinks accordingly. It does *not* truncate to the
    /// first `r` fraction. `r` is clamped: `r <= 0` is the identity,
    /// `r >= 1` silences every event. A queried (clipped) `part` is
    /// intersected with the displaced span.
    pub fn press_by(&self, r: Time) -> Self {
        if r >= Time::one() {
            return silence();
        }
        let frac = if r < Time::zero() { Time::zero() } else { r };
        let pat = self.clone();
        Self::new(move |state| {
            pat.query(state)
                .into_iter()
                .filter_map(|hap| {
                    let w = hap.whole_or_part();
                    let new_begin = w.begin + frac * w.duration();
                    let new_span = TimeSpan::new(new_begin, w.end)?;
                    let part = hap.part.intersection(new_span)?;
                    Some(Hap {
                        whole: hap.whole.map(|_| new_span),
                        part,
                        value: hap.value,
                        context: hap.context,
                    })
                })
                .collect()
        })
    }

    /// Patterned `press_by` accepting a `Pattern<Time>` displacement.
    pub fn press_by_pat<P: IntoPattern<Time>>(&self, r: P) -> Self {
        let base = self.clone();
        let rpat = r.into_pattern();
        let nested = rpat.fmap(move |&frac| base.press_by(frac));
        <Self as PatternMonad<T>>::inner_join(&nested)
    }

    /// Strudel/Tidal `press`: syncopation by half an event — [`Pattern::press_by`]
    /// with `r = 1/2`, so `"a b c d"` sounds at the second eighth of each step.
    pub fn press(&self) -> Self {
        self.press_by(Time::new_const(1, 2))
    }

    /// Sample-and-hold per cycle: emits one continuous hap per cycle holding
    /// the value of `self` sampled at the cycle start (`[cycle, cycle+eps)`).
    /// Cycles with no event at their start produce silence for that cycle.
    /// (Distinct from the free function [`steady`], a constant-value signal.)
    pub fn steady(&self) -> Self {
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                let sample_span = TimeSpan::new_clamped(cyc, cyc + Time::new_const(1, 1_000_000));
                let sample_state = state.with_span(sample_span);
                if let Some(h) = pat.query(&sample_state).into_iter().next() {
                    out.push(Hap::continuous(sub, h.value, h.context));
                }
            }
            out
        })
    }

    /// Alias for [`Pattern::steady`] (sample-and-hold per cycle).
    pub fn hold_cycle(&self) -> Self {
        self.steady()
    }
}

/// Emits one rotated segment piece intersected with the query arc.
fn push_rot_piece<T: Clone + 'static>(
    out: &mut Vec<Hap<T>>,
    hap: &Hap<T>,
    begin: Time,
    end: Time,
    arc: TimeSpan,
    f: Time,
    cyc: Time,
) {
    let piece = TimeSpan::new_clamped(begin, end);
    // `intersection` only returns `Some` for a non-empty span, so `part`
    // always has positive duration here.
    let Some(part) = piece.intersection(arc) else {
        return;
    };
    // Preserve a (shifted) whole only when this piece is the hap's full,
    // unwrapped segment: piece equals the segment shifted by -f with no wrap.
    // The shifted end stays within the cycle: the guard bounds `w.end` by
    // `cyc + 1` and the sole caller passes `f` in `[0, 1)`, so `w.end - f`
    // is at most `cyc + 1`.
    let whole = match hap.whole {
        Some(w)
            if w.begin >= cyc
                && w.end <= cyc + Time::one()
                && w.begin - cyc - f >= Time::zero() =>
        {
            Some(TimeSpan::new_clamped(w.begin - f, w.end - f))
        }
        _ => None,
    };
    out.push(Hap {
        whole,
        part,
        value: hap.value.clone(),
        context: hap.context.clone(),
    });
}

impl<T: Clone + 'static> Pattern<Pattern<T>> {
    /// `join()`: flattens a pattern of patterns (Strudel `join` / Tidal
    /// `join`): wholes and parts are intersected (`unwrap` semantics).
    pub fn join(&self) -> Pattern<T> {
        <Pattern<T> as PatternMonad<T>>::unwrap(self)
    }
}

impl Pattern<Value> {
    /// `remove_undefineds()`: drops haps whose value is `Value::Null`
    /// (Strudel `removeUndefineds` over control values).
    pub fn remove_undefineds(&self) -> Self {
        self.filter_values(|v| !matches!(v, Value::Null))
    }

    /// `valued()`: Strudel alias for [`Pattern::remove_undefineds`] —
    /// drops haps whose value is `Value::Null` (undefined).
    pub fn valued(&self) -> Self {
        self.remove_undefineds()
    }

    /// `as_number()`: converts hap values to numbers via `Value::as_f64`,
    /// dropping haps with no numeric value (Strudel `asNumber`).
    pub fn as_number(&self) -> Pattern<f64> {
        let pat = self.clone();
        Pattern::new(move |state| {
            pat.query(state)
                .into_iter()
                .filter_map(|h| h.value.as_f64().map(|n| h.with_value(|_| n)))
                .collect()
        })
    }
}

// ---------------------------------------------------------------------------
// Strudel core utility surface, round 3 (operators/values/misc).
//
// Skipped here (documented, with reasons):
// - Global registry mutation — `register`/`stepRegister`/`setDefaultJoin`/
//   `setStringParser`/`useRNG`: `no_std` core has no safe global registry
//   without `unsafe` (forbidden); alignment/seed choices are explicit
//   arguments instead (`lift_a2_*`, `seed`/`with_seed` in `signals`).
// - Currying/introspection helpers — `apply`/`applyN`/`curry`/`func`/`id`:
//   Rust closures and typed generics supersede them; `Pattern::always`
//   already covers `apply`.
// - Host-owned signals — `ClockCollator`/`reset_timelines`/`worklet`/
//   `strudelScope`/`net`/`open`/`close`/`mouseX`/`mouseY`/`keyDown` and
//   `keyAlias`: external IO/clock state owned by the parallel slot.
// - Logging — `errorLogger`/`logger`/`logKey`: owned by the parallel slot.
// - `mapArgs`/`numeralArgs` wrappers: typed closures supersede them;
//   the underlying `parse_numeral_*` helpers live in `value`.
// Binary numeric operators below use `lift_a2_left` (the reference's default
// `in` alignment: the left pattern's structure governs), matching the
// established `ControlPatternOps` convention in this module.
// ---------------------------------------------------------------------------

/// `constant(value)`: alias for [`steady`] (a constant continuous pattern).
pub fn constant<T: Clone + Send + Sync + 'static>(value: T) -> Pattern<T> {
    steady(value)
}

/// `reify(value)`: alias for [`pure`] — lifts a plain value to a pattern.
/// (SilverWave is typed, so unlike the reference this cannot also accept an
/// existing `Pattern<T>`; use `IntoPattern` for that.)
pub fn reify<T: Clone + Send + Sync + 'static>(value: T) -> Pattern<T> {
    pure(value)
}

/// `true` for every `Pattern<T>` (`isPattern`): SilverWave patterns are a
/// single typed nominal type, so the check is constant-true by construction.
pub fn is_pattern<T>(_pat: &Pattern<T>) -> bool {
    true
}

impl<T: Clone + 'static> Pattern<T> {
    /// Value-predicate filter (`filter`): alias for `filter_values` — drops
    /// haps whose value fails `pred`. (Named `filter`, not a conflict: this
    /// is `Pattern`, not `Iterator`.)
    pub fn filter<F>(&self, pred: F) -> Self
    where
        F: Fn(&T) -> bool + Send + Sync + 'static,
    {
        self.filter_values(pred)
    }
}

// --- Numeric binary operators on Pattern<f64> -------------------------------

// Explicit binary operators (kept expanded for documentation and grep-ability).

/// Free-form `add` over `Pattern<f64>` (`appLeft` alignment).
pub fn add(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<f64> {
    a.add(b)
}
/// Free-form `sub`.
pub fn sub(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<f64> {
    a.sub(b)
}
/// Free-form `mul`.
pub fn mul(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<f64> {
    a.mul(b)
}
/// Free-form `div`.
pub fn div(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<f64> {
    a.div(b)
}
/// Free-form `mod` (Euclidean; zero divisor yields `0.0`).
pub fn mod_(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<f64> {
    a.mod_(b)
}
/// Free-form `pow`.
pub fn pow(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<f64> {
    a.pow(b)
}

impl Pattern<f64> {
    /// Adds `other` hap-wise (`add`, `appLeft` alignment).
    pub fn add(&self, other: &Pattern<f64>) -> Pattern<f64> {
        lift_a2_left(self, other, |a, b| a + b)
    }
    /// Adds a scalar to every hap.
    pub fn add_scalar(&self, x: f64) -> Pattern<f64> {
        self.fmap(move |&v| v + x)
    }
    /// Subtracts `other` hap-wise.
    pub fn sub(&self, other: &Pattern<f64>) -> Pattern<f64> {
        lift_a2_left(self, other, |a, b| a - b)
    }
    /// Subtracts a scalar from every hap.
    pub fn sub_scalar(&self, x: f64) -> Pattern<f64> {
        self.fmap(move |&v| v - x)
    }
    /// Multiplies by `other` hap-wise.
    pub fn mul(&self, other: &Pattern<f64>) -> Pattern<f64> {
        lift_a2_left(self, other, |a, b| a * b)
    }
    /// Multiplies every hap by a scalar.
    pub fn mul_scalar(&self, x: f64) -> Pattern<f64> {
        self.fmap(move |&v| v * x)
    }
    /// Divides by `other` hap-wise (IEEE semantics; `x / 0` follows `f64`).
    pub fn div(&self, other: &Pattern<f64>) -> Pattern<f64> {
        lift_a2_left(self, other, |a, b| a / b)
    }
    /// Divides every hap by a scalar.
    pub fn div_scalar(&self, x: f64) -> Pattern<f64> {
        self.fmap(move |&v| v / x)
    }
    /// Euclidean modulo by `other` hap-wise (`mod`): result in `[0, |b|)`;
    /// a zero divisor yields `0.0` (see `Value::mod_numeric`).
    pub fn mod_(&self, other: &Pattern<f64>) -> Pattern<f64> {
        lift_a2_left(self, other, |a, b| {
            if *b == 0.0 {
                0.0
            } else {
                crate::value::rem_euclid_f64(*a, *b)
            }
        })
    }
    /// Euclidean modulo by a scalar.
    pub fn mod_scalar(&self, x: f64) -> Pattern<f64> {
        self.mod_(&pure(x))
    }
    /// Raises to `other` hap-wise (`pow`).
    pub fn pow(&self, other: &Pattern<f64>) -> Pattern<f64> {
        lift_a2_left(self, other, |a, b| crate::value::pow_f64(*a, *b))
    }
    /// Raises every hap to a scalar power.
    pub fn pow_scalar(&self, x: f64) -> Pattern<f64> {
        self.fmap(move |&v| crate::value::pow_f64(v, x))
    }

    // Comparisons (`lt`/`gt`/`lte`/`gte`/`eq`/`ne`), `appLeft` alignment.
    /// `self < other` hap-wise.
    pub fn lt(&self, other: &Pattern<f64>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| a < b)
    }
    /// `self > other` hap-wise.
    pub fn gt(&self, other: &Pattern<f64>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| a > b)
    }
    /// `self <= other` hap-wise.
    pub fn lte(&self, other: &Pattern<f64>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| a <= b)
    }
    /// `self >= other` hap-wise.
    pub fn gte(&self, other: &Pattern<f64>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| a >= b)
    }
    /// `self == other` hap-wise (typed equality; `eqt` is an alias — in a
    /// typed language there is no loose/strict distinction to preserve).
    pub fn eq(&self, other: &Pattern<f64>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| a == b)
    }
    /// Strict-equality alias for [`Pattern::eq`].
    pub fn eqt(&self, other: &Pattern<f64>) -> Pattern<bool> {
        self.eq(other)
    }
    /// `self != other` hap-wise.
    pub fn ne(&self, other: &Pattern<f64>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| a != b)
    }
    /// Strict-inequality alias for [`Pattern::ne`].
    pub fn net(&self, other: &Pattern<f64>) -> Pattern<bool> {
        self.ne(other)
    }

    /// Clamps every hap into `[min, max]` (`clamp`).
    pub fn clamp(&self, min: f64, max: f64) -> Pattern<f64> {
        self.fmap(move |&v| crate::value::clamp_f64(v, min, max))
    }

    /// Patterned clamp: bounds are `Pattern<f64>`s aligned `appBoth`
    /// (intersecting structure).
    pub fn clamp_pat(&self, min: &Pattern<f64>, max: &Pattern<f64>) -> Pattern<f64> {
        lift_a2_both(
            &lift_a2_both(self, min, |v, lo| (*v, *lo)),
            max,
            |&(v, lo), &hi| crate::value::clamp_f64(v, lo, hi),
        )
    }

    /// Rounds to the nearest integer, halves toward `+∞` (JS `Math.round`).
    pub fn round(&self) -> Pattern<f64> {
        self.fmap(|&v| crate::value::js_round(v))
    }

    /// Mathematical floor per hap.
    pub fn floor(&self) -> Pattern<f64> {
        self.fmap(|&v| crate::value::floor_f64(v))
    }

    /// Mathematical ceiling per hap.
    pub fn ceil(&self) -> Pattern<f64> {
        self.fmap(|&v| crate::value::ceil_f64(v))
    }

    /// Base-2 logarithm per hap (`NaN` for non-positive values).
    pub fn log2(&self) -> Pattern<f64> {
        self.fmap(|&v| log2_f64(v))
    }

    /// Scales unipolar `[0, 1]` values to bipolar `[-1, 1]` (`toBipolar`).
    pub fn to_bipolar(&self) -> Pattern<f64> {
        self.fmap(|&v| v * 2.0 - 1.0)
    }

    /// Scales bipolar `[-1, 1]` values to unipolar `[0, 1]` (`fromBipolar`).
    pub fn from_bipolar(&self) -> Pattern<f64> {
        self.fmap(|&v| (v + 1.0) * 0.5)
    }

    /// Replaces `NaN` hap values with `fallback` (`nanFallback`); other
    /// values (including infinities) pass through.
    pub fn nan_fallback(&self, fallback: f64) -> Pattern<f64> {
        self.fmap(move |&v| crate::value::nan_fallback_f64(v, fallback))
    }

    /// Random `±amount` offset per hap (`plusminus`): the sign is a seeded
    /// coin flip keyed by hap onset (deterministic per onset + session seed),
    /// so repeated queries agree. `amount == 0` is the identity.
    pub fn plusminus(&self, amount: f64) -> Pattern<f64> {
        let pat = self.clone();
        Pattern::new(move |state: &State| {
            pat.query(state)
                .into_iter()
                .map(|mut h| {
                    let onset = h.whole_or_part().begin;
                    let r = time_to_rand_seeded(
                        onset,
                        state.query_context.session_seed,
                        0x504C_5553_4D49_4E55,
                    );
                    let sign = if r < 0.5 { -1.0 } else { 1.0 };
                    h.value += sign * amount;
                    h
                })
                .collect()
        })
    }
}

/// Free-form `lt` over `Pattern<f64>`.
pub fn lt(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.lt(b)
}
/// Free-form `gt`.
pub fn gt(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.gt(b)
}
/// Free-form `lte`.
pub fn lte(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.lte(b)
}
/// Free-form `gte`.
pub fn gte(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.gte(b)
}
/// Free-form `eq`.
pub fn eq(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.eq(b)
}
/// Free-form `eqt` (alias of `eq` in typed Rust).
pub fn eqt(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.eqt(b)
}
/// Free-form `ne`.
pub fn ne(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.ne(b)
}
/// Free-form `net` (alias of `ne` in typed Rust).
pub fn net(a: &Pattern<f64>, b: &Pattern<f64>) -> Pattern<bool> {
    a.net(b)
}

/// Free-form `toBipolar` over `Pattern<f64>`.
pub fn to_bipolar(pat: &Pattern<f64>) -> Pattern<f64> {
    pat.to_bipolar()
}

/// Free-form `fromBipolar` over `Pattern<f64>`.
pub fn from_bipolar(pat: &Pattern<f64>) -> Pattern<f64> {
    pat.from_bipolar()
}

// --- Bitwise / gcd / lcm on Pattern<i64> ------------------------------------

/// Free-form `band`.
pub fn band(a: &Pattern<i64>, b: &Pattern<i64>) -> Pattern<i64> {
    a.band(b)
}
/// Free-form `bor`.
pub fn bor(a: &Pattern<i64>, b: &Pattern<i64>) -> Pattern<i64> {
    a.bor(b)
}
/// Free-form `bxor`.
pub fn bxor(a: &Pattern<i64>, b: &Pattern<i64>) -> Pattern<i64> {
    a.bxor(b)
}
/// Free-form `blshift`.
pub fn blshift(a: &Pattern<i64>, b: &Pattern<i64>) -> Pattern<i64> {
    a.blshift(b)
}
/// Free-form `brshift`.
pub fn brshift(a: &Pattern<i64>, b: &Pattern<i64>) -> Pattern<i64> {
    a.brshift(b)
}
/// Free-form `gcd` over integer patterns.
pub fn gcd_pat(a: &Pattern<i64>, b: &Pattern<i64>) -> Pattern<i64> {
    a.gcd(b)
}
/// Free-form `lcm` over integer patterns.
pub fn lcm_pat(a: &Pattern<i64>, b: &Pattern<i64>) -> Pattern<i64> {
    a.lcm(b)
}

impl Pattern<i64> {
    /// Bitwise `and` hap-wise.
    pub fn band(&self, other: &Pattern<i64>) -> Pattern<i64> {
        lift_a2_left(self, other, |a, b| a & b)
    }
    /// Bitwise `or` hap-wise.
    pub fn bor(&self, other: &Pattern<i64>) -> Pattern<i64> {
        lift_a2_left(self, other, |a, b| a | b)
    }
    /// Bitwise `xor` hap-wise.
    pub fn bxor(&self, other: &Pattern<i64>) -> Pattern<i64> {
        lift_a2_left(self, other, |a, b| a ^ b)
    }
    /// Bitwise left shift hap-wise (amount wraps modulo 64).
    pub fn blshift(&self, other: &Pattern<i64>) -> Pattern<i64> {
        lift_a2_left(self, other, |a, b| a.wrapping_shl(b.rem_euclid(64) as u32))
    }
    /// Bitwise arithmetic right shift hap-wise (amount wraps modulo 64).
    pub fn brshift(&self, other: &Pattern<i64>) -> Pattern<i64> {
        lift_a2_left(self, other, |a, b| a.wrapping_shr(b.rem_euclid(64) as u32))
    }
    /// Greatest common divisor hap-wise (`gcd`); signs ignored, `gcd(0,0)=0`.
    pub fn gcd(&self, other: &Pattern<i64>) -> Pattern<i64> {
        lift_a2_left(self, other, |a, b| crate::value::gcd_i64(*a, *b))
    }
    /// Least common multiple hap-wise (`lcm`); `0` if either side is `0`.
    pub fn lcm(&self, other: &Pattern<i64>) -> Pattern<i64> {
        lift_a2_left(self, other, |a, b| crate::value::lcm_i64(*a, *b))
    }

    /// Base-`base` digits (`base(n, b, d)`): each hap's integer value is
    /// replaced by its base-`base` digit sequence squeezed into the hap's
    /// span, most-significant digit first. `max_digits > 0` keeps only the
    /// rightmost `max_digits` digits (the reference truncates from the left
    /// when the digit count exceeds `d`). Non-positive values and bases
    /// `< 2` produce no haps for that value (the reference loops forever on
    /// base 1; SilverWave is total instead).
    pub fn base_digits(&self, base: i64, max_digits: usize) -> Pattern<i64> {
        if base < 2 {
            return silence();
        }
        self.squeeze_bind(move |&v| {
            if v <= 0 {
                return silence();
            }
            let mut digits: Vec<i64> = Vec::new();
            let mut x = v;
            while x > 0 {
                digits.push(x % base);
                x /= base;
            }
            digits.reverse();
            if max_digits > 0 && digits.len() > max_digits {
                digits = digits[digits.len() - max_digits..].to_vec();
            }
            from_list(digits)
        })
    }
}

/// Free-form `base`: see [`Pattern::base_digits`].
pub fn base(pat: &Pattern<i64>, base: i64, max_digits: usize) -> Pattern<i64> {
    pat.base_digits(base, max_digits)
}

// --- Logic on Pattern<bool> -------------------------------------------------

/// Free-form logical `and` (`appLeft` alignment).
pub fn and_pat(a: &Pattern<bool>, b: &Pattern<bool>) -> Pattern<bool> {
    a.and(b)
}
/// Free-form logical `or` (`appLeft` alignment).
pub fn or_pat(a: &Pattern<bool>, b: &Pattern<bool>) -> Pattern<bool> {
    a.or(b)
}

impl Pattern<bool> {
    /// Logical `and` hap-wise.
    pub fn and(&self, other: &Pattern<bool>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| *a && *b)
    }
    /// Logical `or` hap-wise.
    pub fn or(&self, other: &Pattern<bool>) -> Pattern<bool> {
        lift_a2_left(self, other, |a, b| *a || *b)
    }
}

// --- Type-flexible arithmetic on Pattern<Value> -----------------------------

macro_rules! value_binop {
    ($name:ident, $free:ident, $method:ident) => {
        /// Binary operator over `Value` patterns via `Value` numeric ops
        /// (`appLeft` alignment).
        pub fn $free(a: &Pattern<Value>, b: &Pattern<Value>) -> Pattern<Value> {
            a.$method(b)
        }
    };
}

value_binop!(add_value_op, add_value, add);
value_binop!(sub_value_op, sub_value, sub);
value_binop!(mul_value_op, mul_value, mul);
value_binop!(div_value_op, div_value, div);
value_binop!(mod_value_op, mod_value, mod_);
value_binop!(pow_value_op, pow_value, pow);
value_binop!(band_value_op, band_value, band);
value_binop!(bor_value_op, bor_value, bor);
value_binop!(bxor_value_op, bxor_value, bxor);
value_binop!(blshift_value_op, blshift_value, blshift);
value_binop!(brshift_value_op, brshift_value, brshift);

impl Pattern<Value> {
    /// `Value`-typed `add` via `Value::add_numeric`.
    pub fn add(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::add_numeric)
    }
    /// `Value`-typed `sub`.
    pub fn sub(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::sub_numeric)
    }
    /// `Value`-typed `mul`.
    pub fn mul(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::mul_numeric)
    }
    /// `Value`-typed `div`.
    pub fn div(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::div_numeric)
    }
    /// `Value`-typed Euclidean `mod`.
    pub fn mod_(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::mod_numeric)
    }
    /// `Value`-typed `pow`.
    pub fn pow(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::pow_numeric)
    }
    /// `Value`-typed bitwise `band`.
    pub fn band(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::band_numeric)
    }
    /// `Value`-typed bitwise `bor`.
    pub fn bor(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::bor_numeric)
    }
    /// `Value`-typed bitwise `bxor`.
    pub fn bxor(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::bxor_numeric)
    }
    /// `Value`-typed `blshift`.
    pub fn blshift(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::blshift_numeric)
    }
    /// `Value`-typed `brshift`.
    pub fn brshift(&self, other: &Pattern<Value>) -> Pattern<Value> {
        lift_a2_left(self, other, Value::brshift_numeric)
    }

    /// `nanFallback` over values: non-numeric and `Float(NaN)` haps become
    /// `fallback`.
    pub fn nan_fallback_value(&self, fallback: Value) -> Pattern<Value> {
        let fb = fallback;
        self.fmap(move |v| crate::value::nan_fallback_value(v, &fb))
    }

    /// Clamps numeric hap values between `min` and `max` `Value`s.
    pub fn clamp_value(&self, min: Value, max: Value) -> Pattern<Value> {
        self.fmap(move |v| v.clamp_numeric(&min, &max))
    }

    /// Splits list-valued haps at `index` into (prefix, suffix) list
    /// patterns (`splitAt` over list haps); non-list haps yield
    /// `(Null, value)` — see `value::split_at_value`.
    pub fn split_at(&self, index: usize) -> (Pattern<Value>, Pattern<Value>) {
        (
            self.fmap(move |v| crate::value::split_at_value(index, v).0),
            self.fmap(move |v| crate::value::split_at_value(index, v).1),
        )
    }
}

impl<T: Clone + 'static> Pattern<Vec<T>> {
    /// Splits list-valued haps at `index` (clamped) into two list patterns.
    pub fn split_at(&self, index: usize) -> (Pattern<Vec<T>>, Pattern<Vec<T>>) {
        (
            self.fmap(move |v| crate::value::split_at_list(index, v).0),
            self.fmap(move |v| crate::value::split_at_list(index, v).1),
        )
    }
}

impl Pattern<Vec<f64>> {
    /// `ratio`: folds a list hap `a:b:c…` to `a / b / c …` (the reference's
    /// `:`-notation division); an empty list yields `0.0`.
    pub fn ratio(&self) -> Pattern<f64> {
        self.fmap(|v| {
            if v.is_empty() {
                0.0
            } else {
                v[1..].iter().fold(v[0], |acc, n| acc / n)
            }
        })
    }

    /// Mean of each list hap (`averageArray`); empty lists yield `0.0`.
    pub fn average_array(&self) -> Pattern<f64> {
        self.fmap(|v| crate::value::average_array(v))
    }
}

/// Free-form `ratio`: see [`Pattern::ratio`].
pub fn ratio(pat: &Pattern<Vec<f64>>) -> Pattern<f64> {
    pat.ratio()
}

/// Free-form per-hap `averageArray`: see [`Pattern::average_array`].
pub fn average_array_pat(pat: &Pattern<Vec<f64>>) -> Pattern<f64> {
    pat.average_array()
}

// --- keep / keepif / whenKey (control patterns) -----------------------------

impl<T: Clone + 'static> Pattern<T> {
    /// `keepif(cond)`: keeps only the parts of `self` overlapping `true`
    /// haps of `cond` (the operator's `b ? a : undefined` reading) — i.e.
    /// `mask` under its operator name.
    pub fn keepif(&self, cond: &Pattern<bool>) -> Self {
        self.mask(cond)
    }
}

impl ControlPattern {
    /// `keep(other)`: structure from `self`; keys already defined in `self`
    /// win, keys only in `other` fill in (the operator inverse of `set`).
    /// Identical to `union_left`.
    pub fn keep(&self, other: &ControlPattern) -> ControlPattern {
        self.union_left(other)
    }

    /// `whenKey(key, f)`: applies `f` only to haps whose control map
    /// contains `key`; other haps pass through unchanged. (The reference
    /// version gates on a held keyboard key — host IO owned elsewhere; this
    /// is the control-map reading named by the task.)
    pub fn when_key<F>(&self, key: &str, f: F) -> ControlPattern
    where
        F: FnOnce(&ControlPattern) -> ControlPattern,
    {
        let key = key.to_string();
        let transformed = f(self);
        let base = self.clone();
        Pattern::new(move |state: &State| {
            let mut out = Vec::new();
            for hap in base.query(state) {
                if hap.value.contains_key(&key) {
                    for th in transformed.query(&state.with_span(hap.part)) {
                        if let Some(part) = hap.part.intersection(th.part) {
                            out.push(Hap {
                                whole: th.whole,
                                part,
                                value: th.value.clone(),
                                context: hap.context.combine(&th.context),
                            });
                        }
                    }
                } else {
                    out.push(hap);
                }
            }
            out
        })
    }

    /// Sets `begin`/`end` slice keys (`bite` over sample slicing): every
    /// hap's map gains `begin = begin` and `end = end` as `Float` fractions
    /// of the sample. Bounds are clamped into `[0, 1]`; `end <= begin`
    /// after clamping still writes both keys (the engine decides playback).
    pub fn bite_keys(&self, begin: f64, end: f64) -> ControlPattern {
        let b = begin.clamp(0.0, 1.0);
        let e = end.clamp(0.0, 1.0);
        self.fmap(move |m| {
            let mut out = m.clone();
            out.insert("begin".to_string(), Value::Float(b));
            out.insert("end".to_string(), Value::Float(e));
            out
        })
    }

    /// `brak()`: every other cycle (odd cycles) the pattern is squeezed into
    /// the first half-cycle and shifted by a quarter cycle, sounding in
    /// `[0.25, 0.75)` — the reference's breakbeat chop (even cycles unchanged).
    pub fn brak(&self) -> ControlPattern {
        self.brak_generic()
    }

    /// Maps every entry of every hap's map through `f(key, value)`
    /// (`objectMap` over a control pattern).
    pub fn object_map<F>(&self, f: F) -> ControlPattern
    where
        F: Fn(&str, &Value) -> Value + Send + Sync + 'static,
    {
        self.fmap(move |m| crate::value::object_map(m, |k, v| f(k, v)))
    }

    /// Merges `other` into `self` with `unionWithObj` semantics per hap
    /// (common keys combined by `f`; structure from `self`).
    pub fn union_with_obj<F>(&self, other: &ControlPattern, f: F) -> ControlPattern
    where
        F: Fn(&Value, &Value) -> Value + Send + Sync + 'static,
    {
        lift_a2_left(self, other, move |a, b| {
            crate::value::union_with_obj(a, b, |x, y| f(x, y))
        })
    }
}

// --- Generic structural combinators: bite / brak / revv / morph / squeeze --

impl<T: Clone + 'static> Pattern<T> {
    /// `bite(n, indices)` (reference `bite`): slices the pattern into `n`
    /// equal cycle slices; each index hap (squeezed into its span) plays the
    /// `index`-th slice zoomed to fill that span. Indices wrap modulo `n`;
    /// `n <= 0` is silence. For sample `begin`/`end` keys on control
    /// patterns use [`ControlPattern::bite_keys`].
    pub fn bite(&self, n: i64, indices: &Pattern<i64>) -> Self {
        if n <= 0 {
            return silence();
        }
        let pat = self.clone();
        let nested = indices.fmap(move |&i| {
            let k = i.rem_euclid(n);
            let a = Time::new_const(k, n);
            let b = Time::new_const(k + 1, n);
            pat.zoom(a, b)
        });
        <Self as PatternMonad<T>>::squeeze_join(&nested)
    }

    /// `brak()`: generic form of the control-pattern breakbeat chop — odd
    /// cycles are squeezed into `[0.25, 0.75)`. See
    /// `ControlPattern::brak` for the control-typed spelling (identical
    /// semantics).
    pub fn brak_generic(&self) -> Self {
        let base = self.clone();
        // every(2, f) applies f on cycles 0, 2, ... (firstOf); brak needs the
        // odd cycles transformed, i.e. lastOf(2, f).
        base.last_of(2, |p| {
            let chopped = fastcat(vec![p.clone(), silence()]);
            chopped.late(Time::new_const(1, 4))
        })
    }

    /// `revv()`: reverses the whole (multi-cycle) pattern by negating time
    /// spans about 0 (`<a b>` becomes `b a` over two cycles), as opposed to
    /// per-cycle `rev`.
    pub fn revv(&self) -> Self {
        self.with_query_span(|s| TimeSpan {
            begin: -s.end,
            end: -s.begin,
        })
        .with_hap_span(|s| TimeSpan {
            begin: -s.end,
            end: -s.begin,
        })
    }

    /// `lastOf(n, f)`: applies `f` on every `n`-th cycle counting from the
    /// last (`slowcatPrime` of `n-1` copies of `self` then `f(self)`).
    /// `n <= 1` always applies `f`.
    pub fn last_of<F>(&self, n: i64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        if n <= 1 {
            return f(self);
        }
        let transformed = f(self);
        let mut pats: Vec<Self> = (0..n - 1).map(|_| self.clone()).collect();
        pats.push(transformed);
        slowcat_prime(pats)
    }

    /// `firstOf(n, f)`: alias of `every(n, f)` (applies `f` on cycle 0 of
    /// every `n` cycles).
    pub fn first_of<F>(&self, n: i64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.every(n, f)
    }

    /// `someCyclesBy(prob, f)`: applies `f` to whole cycles independently
    /// with probability `prob` (seeded by cycle onset + session seed) —
    /// the per-cycle counterpart of `sometimes_by`. `prob` clamps to `[0,1]`.
    pub fn some_cycles_by<F>(&self, prob: f64, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        let p = prob.clamp(0.0, 1.0);
        let base = self.clone();
        let transformed = f(self);
        Pattern::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                let r = time_to_rand_seeded(
                    cyc,
                    state.query_context.session_seed,
                    0x534F_4D45_4359_434C,
                );
                let s = state.with_span(sub);
                if r < p {
                    out.extend(transformed.query(&s));
                } else {
                    out.extend(base.query(&s));
                }
            }
            out
        })
    }

    /// `someCycles(f)`: [`Pattern::some_cycles_by`] with probability `0.5`.
    pub fn some_cycles<F>(&self, f: F) -> Self
    where
        F: Fn(&Self) -> Self + Send + Sync + 'static,
    {
        self.some_cycles_by(0.5, f)
    }

    /// `plyWith(n, f)`: applies `f` to the pattern, then repeats each event
    /// `n` times (`ply`). SilverWave extension of the reference `ply`,
    /// which takes only the count.
    pub fn ply_with<F>(&self, n: Time, f: F) -> Self
    where
        F: FnOnce(&Self) -> Self,
    {
        f(self).ply(n)
    }

    /// `plyForEach(n, f)`: repeats each event `n` times, mapping the value
    /// of the `k`-th repetition through `f(value, k)` (structure as `ply`).
    pub fn ply_for_each<F>(&self, n: Time, f: F) -> Self
    where
        F: Fn(&T, usize) -> T + Send + Sync + 'static,
    {
        let count = n.floor_i64();
        if count <= 0 {
            return silence();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for hap in pat.query(state) {
                let w = hap.whole_or_part();
                let sub_dur = w.duration() / Time::from_integer(count);
                for k in 0..count {
                    let sb = w.begin + Time::from_integer(k) * sub_dur;
                    let se = sb + sub_dur;
                    let Some(sub_whole) = TimeSpan::new(sb, se) else {
                        continue;
                    };
                    if let Some(part) = hap.part.intersection(sub_whole) {
                        out.push(Hap::discrete(
                            sub_whole,
                            part,
                            f(&hap.value, k as usize),
                            hap.context.clone(),
                        ));
                    }
                }
            }
            out
        })
    }
}

/// Free-form `lastOf`: see [`Pattern::last_of`].
pub fn last_of<T: Clone + 'static, F>(pat: &Pattern<T>, n: i64, f: F) -> Pattern<T>
where
    F: Fn(&Pattern<T>) -> Pattern<T> + Send + Sync + 'static,
{
    pat.last_of(n, f)
}

/// Free-form `bite`: see [`Pattern::bite`].
pub fn bite<T: Clone + 'static>(pat: &Pattern<T>, n: i64, indices: &Pattern<i64>) -> Pattern<T> {
    pat.bite(n, indices)
}

/// Free-form `brak`: see [`Pattern::brak_generic`].
pub fn brak<T: Clone + 'static>(pat: &Pattern<T>) -> Pattern<T> {
    pat.brak_generic()
}

/// Free-form `revv`: see [`Pattern::revv`].
pub fn revv<T: Clone + 'static>(pat: &Pattern<T>) -> Pattern<T> {
    pat.revv()
}

impl Pattern<i64> {
    /// `squeeze(patterns)`: this index pattern squeezes whole cycles of the
    /// selected patterns into its events (see free [`squeeze`]).
    pub fn squeeze<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        squeeze(self, patterns)
    }
}

/// `squeeze(index_pat, patterns)`: each index hap squeezes one whole cycle
/// of the pattern selected by `round(index) mod len` into its span.
/// Empty `patterns` is silence.
pub fn squeeze<T: Clone + 'static>(
    index_pat: &Pattern<i64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let len = patterns.len() as i64;
    let nested = index_pat.fmap(move |&i| {
        let key = crate::value::js_round(i as f64) as i64;
        patterns[key.rem_euclid(len) as usize].clone()
    });
    <Pattern<T> as PatternMonad<T>>::squeeze_join(&nested)
}

/// `pr(patterns)`: polyrhythm synonym of `stack` (the reference registers
/// `pr` as a `stack`/`polyrhythm` synonym).
pub fn pr<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    stack(patterns)
}

/// `morph(a, b, period)`: repeating crossfade between two patterns over
/// `period` cycles. Within each period the mix fraction `u` sweeps
/// `0 → 1` per cycle and the two patterns cross-degrade event-by-event
/// (`a` kept with probability `1-u`, `b` with `u`, complementary draws at
/// shared onsets — the `clutchIn` mechanism), then the sweep restarts.
/// At period boundaries (`u == 0`) only `a` sounds.
pub fn morph<T: Clone + 'static>(a: &Pattern<T>, b: &Pattern<T>, period: Time) -> Pattern<T> {
    let a = a.clone();
    let b = b.clone();
    let period = if period <= Time::zero() {
        Time::one()
    } else {
        period
    };
    Pattern::new(move |state: &State| {
        let mut out = Vec::new();
        for sub in state.span.split_cycles() {
            let cyc = sub.begin.sam();
            let rel = cyc % period;
            let u = (rel / period).to_f64().clamp(0.0, 1.0);
            let s = state.with_span(sub);
            out.extend(a.degrade_by(u).query(&s));
            out.extend(b.undegrade_by(u).query(&s));
        }
        out
    })
}

// --- Dedup over query results (uniq/uniqsort/uniqsortr) ---------------------

impl<T: Clone + PartialEq + 'static> Pattern<T> {
    /// Drops hap values already seen earlier in the same query result,
    /// preserving first-occurrence order (`uniq` over hap values; since
    /// `query_arc` splits per cycle, deduplication is per cycle in tests).
    pub fn uniq(&self) -> Self {
        self.with_haps(|haps| {
            let mut seen: Vec<T> = Vec::new();
            let mut out = Vec::new();
            for h in haps {
                if !seen.contains(&h.value) {
                    seen.push(h.value.clone());
                    out.push(h.clone());
                }
            }
            out
        })
    }
}

impl<T: Clone + Eq + PartialOrd + 'static> Pattern<T> {
    /// Sorts haps by value (stable) and drops duplicates (`uniqsort`).
    pub fn uniqsort(&self) -> Self {
        self.with_haps(|haps| {
            let mut sorted: Vec<Hap<T>> = haps.to_vec();
            sorted.sort_by(|a, b| {
                a.value
                    .partial_cmp(&b.value)
                    .unwrap_or(core::cmp::Ordering::Equal)
            });
            let mut out: Vec<Hap<T>> = Vec::new();
            for h in sorted {
                let dup = out
                    .last()
                    .is_some_and(|last: &Hap<T>| last.value == h.value);
                if !dup {
                    out.push(h);
                }
            }
            out
        })
    }

    /// Reverse-sorted deduplication (`uniqsortr`); see
    /// `value::uniq_sort_r_vec` for the `Ord` reading.
    pub fn uniqsortr(&self) -> Self {
        self.with_haps(|haps| {
            let mut sorted: Vec<Hap<T>> = haps.to_vec();
            sorted.sort_by(|a, b| {
                b.value
                    .partial_cmp(&a.value)
                    .unwrap_or(core::cmp::Ordering::Equal)
            });
            let mut out: Vec<Hap<T>> = Vec::new();
            for h in sorted {
                let dup = out
                    .last()
                    .is_some_and(|last: &Hap<T>| last.value == h.value);
                if !dup {
                    out.push(h);
                }
            }
            out
        })
    }
}
