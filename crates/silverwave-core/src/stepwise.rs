//! Bjorklund Euclidean rhythms (`euclid`, `euclid_rot`, `euclid_inv`, `euclid_full`),
//! Strudel Stepwise combinators (`step`, `expand`, `pace`, `take_steps`, `drop_steps`, `stepcat`),
//! and sample-slicing / permutation combinators (`striate`, `chop`, `slice`, `splice`, `randslice`, `scramble`, `shuffle`, `rot`).

use crate::algebra::{PatternFunctor, PatternMonad, lift_a2_left};
use crate::combinators::{fastcat, silence, slowcat, stack, timecat};
use crate::pattern::{ControlPattern, Pattern};
use crate::rational::{Rational64, Time, TimeExt};
use crate::signals::time_to_rand_seeded;
use crate::span::{Hap, TimeSpan};
use crate::value::{State, Value};
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

/// Exact Bjorklund Euclidean rhythm generator returning a boolean step vector of length `steps`
/// with `pulses` evenly distributed onsets rotated by `rotation`.
pub fn bjorklund(pulses: isize, steps: isize, rotation: isize) -> Vec<bool> {
    if steps <= 0 {
        return Vec::new();
    }
    let n = steps as usize;
    if pulses <= 0 {
        return alloc::vec![false; n];
    }
    if pulses >= steps {
        return alloc::vec![true; n];
    }
    let k = pulses;
    let mut pattern = Vec::with_capacity(n);
    for i in 0..steps {
        let hit = ((i * k).rem_euclid(steps)) < k;
        pattern.push(hit);
    }
    let rot = rotation.rem_euclid(steps) as usize;
    if rot != 0 {
        pattern.rotate_left(rot);
    }
    pattern
}

impl<T: Clone + Send + Sync + 'static> Pattern<T> {
    /// Distributes `pulses` onsets across `steps` subdivisions using Bjorklund's algorithm (`euclid`).
    pub fn euclid(&self, pulses: isize, steps: isize) -> Self {
        self.euclid_rot(pulses, steps, 0)
    }

    /// Bjorklund Euclidean rhythm rotated by `rotation` steps (`euclidRot`).
    /// A negative `steps` delegates to [`Pattern::euclid_legato_rot`], matching
    /// the reference (`euclid` with negative steps is `euclidLegato`).
    pub fn euclid_rot(&self, pulses: isize, steps: isize, rotation: isize) -> Self {
        if steps < 0 {
            return self.euclid_legato_rot(pulses, -steps, rotation);
        }
        let rhythm = bjorklund(pulses, steps, rotation);
        if rhythm.is_empty() {
            return silence();
        }
        let step_pats: Vec<Self> = rhythm
            .into_iter()
            .map(|hit| if hit { self.clone() } else { silence() })
            .collect();
        fastcat(step_pats)
    }

    /// Inverted Euclidean rhythm (`euclidInv`): plays on the rests of `euclid(pulses, steps)`.
    pub fn euclid_inv(&self, pulses: isize, steps: isize) -> Self {
        let rhythm = bjorklund(pulses, steps, 0);
        if rhythm.is_empty() {
            return silence();
        }
        let step_pats: Vec<Self> = rhythm
            .into_iter()
            .map(|hit| if !hit { self.clone() } else { silence() })
            .collect();
        fastcat(step_pats)
    }

    /// Alternates `self` on Euclidean hits and `other` on Euclidean rests (`euclidFull`).
    pub fn euclid_full(&self, pulses: isize, steps: isize, other: &Self) -> Self {
        let rhythm = bjorklund(pulses, steps, 0);
        if rhythm.is_empty() {
            return silence();
        }
        let step_pats: Vec<Self> = rhythm
            .into_iter()
            .map(|hit| if hit { self.clone() } else { other.clone() })
            .collect();
        fastcat(step_pats)
    }

    /// Intrinsic metrical step count in the first cycle `[0, 1)`.
    pub fn intrinsic_steps(&self) -> usize {
        self.first_cycle()
            .into_iter()
            .filter(|h| h.has_onset())
            .count()
            .max(1)
    }

    /// Strudel `step`: sets the playback rate to `steps_per_cycle` steps per cycle.
    pub fn step(&self, steps_per_cycle: Time) -> Self {
        if steps_per_cycle <= Time::zero() {
            return silence();
        }
        let intrinsic = Time::from_integer(self.intrinsic_steps() as i64);
        self.fast(steps_per_cycle / intrinsic)
    }

    /// Strudel `expand`: multiplies the temporal duration of each step by `factor` (`slow(factor)`).
    pub fn expand(&self, factor: Time) -> Self {
        self.slow(factor)
    }

    /// Strudel `pace`: adjusts playback speed so `target_steps` fit inside each cycle.
    pub fn pace(&self, target_steps: Time) -> Self {
        self.step(target_steps)
    }

    /// Strudel `take`: keeps the first `count` steps (or last `|count|` steps if negative) per cycle.
    pub fn take_steps(&self, count: isize) -> Self {
        if count == 0 {
            return silence();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let mut haps = pat.query(&state.with_span(sub));
                haps.sort_by_key(|a| a.part.begin);
                let n = haps.len();
                let k = count.unsigned_abs().min(n);
                if count > 0 {
                    out.extend(haps.into_iter().take(k));
                } else {
                    out.extend(haps.into_iter().skip(n - k));
                }
            }
            out
        })
    }

    /// Strudel `drop`: drops the first `count` steps (or last `|count|` steps if negative) per cycle.
    pub fn drop_steps(&self, count: isize) -> Self {
        if count == 0 {
            return self.clone();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let mut haps = pat.query(&state.with_span(sub));
                haps.sort_by_key(|a| a.part.begin);
                let n = haps.len();
                let k = count.unsigned_abs().min(n);
                if count > 0 {
                    out.extend(haps.into_iter().skip(k));
                } else {
                    out.extend(haps.into_iter().take(n - k));
                }
            }
            out
        })
    }

    /// Rotates step values within each cycle by `shift` positions (`rot`).
    pub fn rot(&self, shift: isize) -> Self {
        if shift == 0 {
            return self.clone();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc_span = TimeSpan::cycle_of(sub.begin);
                let mut full_haps = pat.query(&state.with_span(cyc_span));
                full_haps.sort_by_key(|a| a.part.begin);
                let len = full_haps.len();
                if len == 0 {
                    continue;
                }
                let values: Vec<T> = full_haps.iter().map(|h| h.value.clone()).collect();
                for (i, mut hap) in full_haps.into_iter().enumerate() {
                    let src_idx = (i as isize + shift).rem_euclid(len as isize) as usize;
                    hap.value = values[src_idx].clone();
                    if let Some(p) = sub.intersection(hap.part) {
                        hap.part = p;
                        out.push(hap);
                    }
                }
            }
            out
        })
    }
}

/// Concatenates patterns proportionally by their intrinsic metrical step counts (`stepcat`).
pub fn stepcat<T: Clone + Send + Sync + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    let weighted: Vec<(Time, Pattern<T>)> = patterns
        .into_iter()
        .map(|p| {
            let w = Time::from_integer(p.intrinsic_steps() as i64);
            (w, p)
        })
        .collect();
    crate::combinators::timecat(weighted)
}

/// Polymeter: aligns multiple patterns to the step count of the first pattern (or `steps_override`).
pub fn polymeter<T: Clone + Send + Sync + 'static>(
    patterns: Vec<Pattern<T>>,
    steps_override: Option<usize>,
) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let ref_steps = steps_override.unwrap_or_else(|| patterns[0].intrinsic_steps());
    let target = Time::from_integer(ref_steps.max(1) as i64);
    stack(patterns.into_iter().map(|p| p.step(target)).collect())
}

/// Polyrhythm: stacks patterns in parallel over the same cycle (`stack`).
pub fn polyrhythm<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    stack(patterns)
}

/// Sample-slicing and permutation combinators on `ControlPattern`.
pub trait SamplePatternOps {
    /// Cuts each sample into `n` parts and interleaves them across cycles (`striate`).
    fn striate(&self, n: usize) -> ControlPattern;
    /// Cuts each event into `n` granular sub-events with `begin`/`end` spans (`chop`).
    fn chop(&self, n: usize) -> ControlPattern;
    /// Selects slice `indices` out of `n` equal subdivisions of the sample (`slice`).
    fn slice(&self, n: usize, indices: &Pattern<i64>) -> ControlPattern;
    /// Like `slice`, but scales `speed` so each slice fits its event duration (`splice`).
    fn splice(&self, n: usize, indices: &Pattern<i64>) -> ControlPattern;
    /// Randomly selects one of `n` slices per cycle/event (`randslice`).
    fn randslice(&self, n: usize) -> ControlPattern;
    /// Subdivides cycle into `n` parts and randomly permutes them with replacement (`scramble`).
    fn scramble(&self, n: usize) -> ControlPattern;
    /// Subdivides cycle into `n` parts and randomly permutes them without replacement (`shuffle`).
    fn shuffle(&self, n: usize) -> ControlPattern;
}

impl SamplePatternOps for ControlPattern {
    fn striate(&self, n: usize) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let slices: Vec<ControlPattern> = (0..n)
            .map(|i| {
                let b = (i as f64) / (n as f64);
                let e = ((i + 1) as f64) / (n as f64);
                self.fmap(move |m| {
                    let mut next = m.clone();
                    next.insert("begin".to_string(), Value::Float(b));
                    next.insert("end".to_string(), Value::Float(e));
                    next
                })
            })
            .collect();
        slowcat(slices).fast(Time::from_integer(n as i64))
    }

    fn chop(&self, n: usize) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let pat = self.clone();
        Pattern::new(move |state: &State| {
            let mut out = Vec::new();
            let count = n as i64;
            for hap in pat.query(state) {
                let w = hap.whole_or_part();
                let sub_dur = w.duration() / Time::from_integer(count);
                for k in 0..count {
                    let sb = w.begin + Time::from_integer(k) * sub_dur;
                    let se = sb + sub_dur;
                    if let Some(sub_whole) = TimeSpan::new(sb, se)
                        && let Some(part) = hap.part.intersection(sub_whole)
                    {
                        let mut m = hap.value.clone();
                        m.insert("begin".to_string(), Value::Float((k as f64) / (n as f64)));
                        m.insert(
                            "end".to_string(),
                            Value::Float(((k + 1) as f64) / (n as f64)),
                        );
                        out.push(Hap::discrete(sub_whole, part, m, hap.context.clone()));
                    }
                }
            }
            out
        })
    }

    fn slice(&self, n: usize, indices: &Pattern<i64>) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let n_i64 = n as i64;
        let slice_ctrl = indices.fmap(move |&idx| {
            let k = idx.rem_euclid(n_i64);
            let b = (k as f64) / (n as f64);
            let e = ((k + 1) as f64) / (n as f64);
            let mut m = crate::value::ControlMap::new();
            m.insert("begin".to_string(), Value::Float(b));
            m.insert("end".to_string(), Value::Float(e));
            m
        });
        lift_a2_left(&slice_ctrl, self, |s_map, base_map| {
            let mut out = base_map.clone();
            for (k, v) in s_map {
                out.insert(k.clone(), v.clone());
            }
            out
        })
    }

    fn splice(&self, n: usize, indices: &Pattern<i64>) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let sliced = self.slice(n, indices);
        let n_f64 = n as f64;
        Pattern::new(move |state: &State| {
            sliced
                .query(state)
                .into_iter()
                .map(|mut hap| {
                    let dur = hap.whole_or_part().duration().to_f64().max(1e-9);
                    let speed = 1.0 / (n_f64 * dur);
                    hap.value.insert("speed".to_string(), Value::Float(speed));
                    hap
                })
                .collect()
        })
    }

    fn randslice(&self, n: usize) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let idx_pat = crate::signals::irand(n as i64).segment(Time::one());
        self.slice(n, &idx_pat)
    }

    fn scramble(&self, n: usize) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let pat = self.clone();
        let count = n as i64;
        Pattern::new(move |state: &State| {
            let mut out = Vec::new();
            let sub_dur = Time::new_const(1, count);
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                for k in 0..count {
                    let dst_begin = cyc + Time::from_integer(k) * sub_dur;
                    let dst_end = dst_begin + sub_dur;
                    // `sub_dur > 0`, so `dst_end > dst_begin` and the window is always valid.
                    let dst_win = TimeSpan {
                        begin: dst_begin,
                        end: dst_end,
                    };
                    let Some(active) = sub.intersection(dst_win) else {
                        continue;
                    };
                    let r =
                        time_to_rand_seeded(dst_begin, state.query_context.session_seed, k as u64);
                    let src_idx = ((r * (count as f64)) as i64).clamp(0, count - 1);
                    let src_begin = cyc + Time::from_integer(src_idx) * sub_dur;
                    let shift = dst_begin - src_begin;
                    let qspan = active.shift(-shift);
                    for hap in pat.query(&state.with_span(qspan)) {
                        out.push(hap.with_span(|s| s.shift(shift)));
                    }
                }
            }
            out
        })
    }

    fn shuffle(&self, n: usize) -> ControlPattern {
        if n == 0 {
            return silence();
        }
        let pat = self.clone();
        let count = n as i64;
        Pattern::new(move |state: &State| {
            let mut out = Vec::new();
            let sub_dur = Time::new_const(1, count);
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam();
                // Deterministic Fisher-Yates permutation per cycle
                let mut perm: Vec<i64> = (0..count).collect();
                for i in (1..n).rev() {
                    let r = time_to_rand_seeded(cyc, state.query_context.session_seed, i as u64);
                    let j = ((r * ((i + 1) as f64)) as usize).min(i);
                    perm.swap(i, j);
                }
                for (k, &src_idx) in perm.iter().enumerate() {
                    let dst_begin = cyc + Time::from_integer(k as i64) * sub_dur;
                    let dst_end = dst_begin + sub_dur;
                    // `sub_dur > 0`, so `dst_end > dst_begin` and the window is always valid.
                    let dst_win = TimeSpan {
                        begin: dst_begin,
                        end: dst_end,
                    };
                    let Some(active) = sub.intersection(dst_win) else {
                        continue;
                    };
                    let src_begin = cyc + Time::from_integer(src_idx) * sub_dur;
                    let shift = dst_begin - src_begin;
                    let qspan = active.shift(-shift);
                    for hap in pat.query(&state.with_span(qspan)) {
                        out.push(hap.with_span(|s| s.shift(shift)));
                    }
                }
            }
            out
        })
    }
}

// ---------------------------------------------------------------------------
// Stepwise surface round 3: gap/contract/extend/replicate, stack alignment
// variants, stepalt, stepearly/steplate, shrink/grow lists, step/poly bind,
// euclid legato, rhythm morph. SilverWave has no `_steps` metadata channel;
// the `stack_*`/`stepcat` helpers below therefore carry explicit step
// weights (see `stepcat_weighted`) instead of counting onsets of silence.
// ---------------------------------------------------------------------------

/// Silence occupying `steps` metrical steps (`gap`): timing is inert — the
/// step *weight* only matters inside [`stepcat_weighted`] and the `stack_*`
/// alignment combinators, which pass weights explicitly.
pub fn gap<T: 'static>(steps: Time) -> Pattern<T> {
    let _ = steps;
    silence()
}

/// `stepcat` with explicit `(step_weight, pattern)` weights: each pattern is
/// compressed into a cycle segment proportional to its weight. Zero/negative
/// weights are dropped; all-dropped is silence.
pub fn stepcat_weighted<T: Clone + 'static>(weighted: Vec<(Time, Pattern<T>)>) -> Pattern<T> {
    timecat(weighted)
}

fn steps_time<T: Clone + Send + Sync + 'static>(pat: &Pattern<T>) -> Time {
    Time::from_integer(pat.intrinsic_steps().max(1) as i64)
}

impl<T: Clone + Send + Sync + 'static> Pattern<T> {
    /// Repeats each source cycle `n` times before advancing (`repeatCycles`):
    /// destination cycle `c` plays source cycle `floor(c / n)`.
    /// `n <= 0` is silence; `n == 1` is the identity.
    pub fn repeat_cycles(&self, n: i64) -> Self {
        if n <= 0 {
            return silence();
        }
        if n == 1 {
            return self.clone();
        }
        let pat = self.clone();
        Self::new(move |state: &State| {
            let mut out = Vec::new();
            for sub in state.span.split_cycles() {
                let cyc = sub.begin.sam().numer();
                // Reference: source_cycle = floor(cycle / n), delta = cycle - source.
                let src = cyc.div_euclid(n);
                let delta = Time::from_integer(cyc - src);
                let qspan = sub.shift(-delta);
                for hap in pat.query(&state.with_span(qspan)) {
                    out.push(hap.with_span(|s| s.shift(delta)));
                }
            }
            out
        })
    }

    /// `extend(factor)`: increases the step count by `factor`. In the
    /// reference this is `fast(factor).expand(factor)` where `expand` only
    /// rewrites step metadata; SilverWave's `expand` is `slow`, so the
    /// literal composition would cancel to the identity. The observable
    /// step-doubling equivalent (what `stepcat`/`pace` see via
    /// `intrinsic_steps`) is implemented: `fast(factor)` speeds the whole
    /// timeline so `factor` times as many steps sound per cycle. (Replaying
    /// each *source* cycle is [`Pattern::replicate`] instead.) Non-integer
    /// factors are honoured through `fast`.
    pub fn extend(&self, factor: Time) -> Self {
        self.fast(factor)
    }

    /// `replicate(factor)`: like [`Pattern::extend`], but each *source* cycle
    /// is repeated `factor` times before advancing (reference:
    /// `repeatCycles(factor).fast(factor).expand(factor)`, with `expand`
    /// dropped for the reason given on `extend`). Integer factors only;
    /// `factor < 1` (after flooring) is silence.
    pub fn replicate(&self, factor: Time) -> Self {
        let count = factor.floor_i64();
        if count < 1 {
            return silence();
        }
        self.repeat_cycles(count).fast(Time::from_integer(count))
    }

    /// `contract(factor)`: the inverse of `expand` (`slow`), i.e. `fast` —
    /// presented as "compress the step size" so `expand(f).contract(f)` is
    /// the identity. (Reference `contract` divides step metadata only.)
    pub fn contract(&self, factor: Time) -> Self {
        self.fast(factor)
    }

    /// `stepearly(t)`: nudges by `t` intrinsic steps. Faithful to the
    /// reference code, which defines it as `_late(t / steps)` — moving events
    /// *later* in time (the name is retained for parity; see
    /// [`Pattern::steplate`]). A pattern with no onsets is unchanged.
    pub fn stepearly(&self, steps: Time) -> Self {
        let intrinsic = steps_time(self);
        self.late(steps / intrinsic)
    }

    /// `steplate(t)`: the reference's `_stepearly(-t)`, i.e. an *early*
    /// shift by `t` intrinsic steps (see [`Pattern::stepearly`]).
    pub fn steplate(&self, steps: Time) -> Self {
        let intrinsic = steps_time(self);
        self.early(steps / intrinsic)
    }

    /// Zoom ranges for `shrinklist`/`growlist` (`shrinklist(amount)`):
    /// a positive `amount` progressively drops steps from the start
    /// (`[s, 1)` windows), a negative amount from the end (`[0, e)` windows),
    /// advancing one step per range. Zero amount is `[self]`.
    pub fn shrinklist_n(&self, amount: Time, times: i64) -> Vec<Self> {
        if amount == Time::zero() || times <= 0 {
            return vec![self.clone()];
        }
        let steps = steps_time(self);
        let seg = amount.abs() / steps;
        let mut ranges: Vec<Self> = Vec::new();
        for i in 0..times {
            let off = seg * Time::from_integer(i);
            if amount > Time::zero() {
                if off >= Time::one() {
                    break;
                }
                ranges.push(self.zoom(off, Time::one()));
            } else {
                let end = Time::one() - off;
                if end <= Time::zero() {
                    break;
                }
                ranges.push(self.zoom(Time::zero(), end));
            }
        }
        if ranges.is_empty() {
            vec![self.clone()]
        } else {
            ranges
        }
    }

    /// `shrinklist(amount)`: [`Pattern::shrinklist_n`] with `times` equal to
    /// the intrinsic step count.
    pub fn shrinklist(&self, amount: Time) -> Vec<Self> {
        let times = self.intrinsic_steps().max(1) as i64;
        self.shrinklist_n(amount, times)
    }

    /// `growlist(amount)`: the reversed [`Pattern::shrinklist`].
    pub fn growlist(&self, amount: Time) -> Vec<Self> {
        let mut list = self.shrinklist(amount);
        list.reverse();
        list
    }

    /// `shrink(amount)`: `stepcat` of [`Pattern::shrinklist`] — progressively
    /// shorter suffixes of the pattern concatenated stepwise.
    pub fn shrink(&self, amount: Time) -> Self {
        stepcat(self.shrinklist(amount))
    }

    /// `grow(amount)`: `stepcat` of the reversed negative-amount shrinklist
    /// (progressively longer prefixes, as in the reference `grow`).
    pub fn grow(&self, amount: Time) -> Self {
        let mut list = self.shrinklist(-amount);
        list.reverse();
        stepcat(list)
    }

    /// `stepBind(f)`: maps `f` over values and flattens stepwise — one full
    /// cycle of each inner pattern is squeezed into the outer hap's span
    /// (the SilverWave observable equivalent of the reference `stepJoin`
    /// retiming over an `intrinsic_steps`-weighted cycle).
    pub fn step_bind<U, F>(&self, f: F) -> Pattern<U>
    where
        U: Clone + 'static,
        F: Fn(&T) -> Pattern<U> + Send + Sync + 'static,
    {
        let pat = self.clone();
        Pattern::new(move |state: &State| {
            let mut out = Vec::new();
            for outer in pat.query(state) {
                let w = outer.whole_or_part();
                let dur = w.duration();
                if dur <= Time::zero() {
                    continue;
                }
                let unit = TimeSpan {
                    begin: Time::zero(),
                    end: Time::one(),
                };
                let inner = f(&outer.value);
                for ih in inner.query(&state.with_span(unit)) {
                    let map_span = |s: TimeSpan| TimeSpan {
                        begin: w.begin + s.begin * dur,
                        end: w.begin + s.end * dur,
                    };
                    let mapped_part = map_span(ih.part);
                    if let Some(part) = outer.part.intersection(mapped_part) {
                        out.push(Hap {
                            whole: ih.whole.map(map_span),
                            part,
                            value: ih.value.clone(),
                            context: outer.context.combine(&ih.context),
                        });
                    }
                }
            }
            out
        })
    }

    /// `polyBind(f)`: each inner pattern is extended (`fast`) by the ratio of
    /// outer to inner step counts, then flattened with outer structure
    /// (`polyJoin` in the reference).
    pub fn poly_bind<U, F>(&self, f: F) -> Pattern<U>
    where
        U: Clone + Send + Sync + 'static,
        F: Fn(&T) -> Pattern<U> + Send + Sync + 'static,
    {
        let outer_steps = steps_time(self);
        let nested = self.fmap(move |v| {
            let inner = f(v);
            let inner_steps = steps_time(&inner);
            inner.fast(outer_steps / inner_steps)
        });
        <Pattern<U> as PatternMonad<U>>::outer_join(&nested)
    }

    /// `euclidLegato(pulses, steps)`: Euclidean onsets with each pulse held
    /// until the next onset (no gaps), via `_euclid(pulses, -steps, 0)`.
    /// `steps <= 0` or `pulses <= 0` is silence.
    pub fn euclid_legato(&self, pulses: isize, steps: isize) -> Self {
        self.euclid_legato_rot(pulses, steps, 0)
    }

    /// `euclidLegatoRot(pulses, steps, rotation)`: [`Pattern::euclid_legato`]
    /// with the whole legato rhythm shifted by `rotation` steps (applied as a
    /// `late` offset of `(first_onset + rotation) / steps`, as in the
    /// reference `gapless` construction).
    pub fn euclid_legato_rot(&self, pulses: isize, steps: isize, rotation: isize) -> Self {
        if steps <= 0 || pulses <= 0 {
            return silence();
        }
        let rhythm = bjorklund(pulses, steps, 0);
        let Some(first) = rhythm.iter().position(|&hit| hit) else {
            return silence();
        };
        let mut rotated = rhythm.clone();
        rotated.rotate_left(first);
        let mut onsets: Vec<i64> = rotated
            .iter()
            .enumerate()
            .filter(|entry| *entry.1)
            .map(|(i, _)| i as i64)
            .collect();
        if onsets.is_empty() {
            return silence();
        }
        onsets.push(steps as i64);
        let mut weighted: Vec<(Time, Self)> = Vec::new();
        for w in onsets.windows(2) {
            let len = w[1] - w[0];
            if len > 0 {
                weighted.push((Time::from_integer(len), self.clone()));
            }
        }
        let offset = Time::new_const(first as i64 + rotation as i64, steps as i64);
        timecat(weighted).late(offset)
    }
}

/// Free-form `stepBind`: see [`Pattern::step_bind`].
pub fn step_bind<T, U, F>(pat: &Pattern<T>, f: F) -> Pattern<U>
where
    T: Clone + Send + Sync + 'static,
    U: Clone + 'static,
    F: Fn(&T) -> Pattern<U> + Send + Sync + 'static,
{
    pat.step_bind(f)
}

/// Free-form `polyBind`: see [`Pattern::poly_bind`].
pub fn poly_bind<T, U, F>(pat: &Pattern<T>, f: F) -> Pattern<U>
where
    T: Clone + Send + Sync + 'static,
    U: Clone + Send + Sync + 'static,
    F: Fn(&T) -> Pattern<U> + Send + Sync + 'static,
{
    pat.poly_bind(f)
}

/// `pm` alias for [`polymeter`] (reference stepwise synonym).
pub fn pm<T: Clone + Send + Sync + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    polymeter(patterns, None)
}

fn max_steps<T: Clone + Send + Sync + 'static>(pats: &[Pattern<T>]) -> Time {
    pats.iter().map(steps_time).fold(Time::zero(), Time::max)
}

/// Left-aligns patterns stepwise, padding shorter ones with trailing silence
/// (`stackLeft`); step weights are the patterns' intrinsic step counts.
pub fn stack_left<T: Clone + Send + Sync + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    if patterns.len() == 1 {
        return patterns.into_iter().next().unwrap_or_else(silence);
    }
    let max = max_steps(&patterns);
    let padded: Vec<Pattern<T>> = patterns
        .into_iter()
        .map(|pat| {
            let s = steps_time(&pat);
            if s == max {
                pat
            } else {
                stepcat_weighted(vec![(s, pat), (max - s, silence())])
            }
        })
        .collect();
    stack(padded)
}

/// Right-aligns patterns stepwise (`stackRight`); see [`stack_left`].
pub fn stack_right<T: Clone + Send + Sync + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    if patterns.len() == 1 {
        return patterns.into_iter().next().unwrap_or_else(silence);
    }
    let max = max_steps(&patterns);
    let padded: Vec<Pattern<T>> = patterns
        .into_iter()
        .map(|pat| {
            let s = steps_time(&pat);
            if s == max {
                pat
            } else {
                stepcat_weighted(vec![(max - s, silence()), (s, pat)])
            }
        })
        .collect();
    stack(padded)
}

/// Centre-aligns patterns stepwise (`stackCenter`, `stackCentre`): trailing
/// and leading silence split the step deficit in two (fractional halves are
/// kept exact as rational weights).
pub fn stack_center<T: Clone + Send + Sync + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    if patterns.len() == 1 {
        return patterns.into_iter().next().unwrap_or_else(silence);
    }
    let max = max_steps(&patterns);
    let two = Time::from_integer(2);
    let padded: Vec<Pattern<T>> = patterns
        .into_iter()
        .map(|pat| {
            let s = steps_time(&pat);
            if s == max {
                pat
            } else {
                let half = (max - s) / two;
                stepcat_weighted(vec![
                    (half, silence()),
                    (s, pat),
                    (max - s - half, silence()),
                ])
            }
        })
        .collect();
    stack(padded)
}

/// Alias for [`stack_center`] (reference `stackCentre` synonym).
pub fn stack_centre<T: Clone + Send + Sync + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    stack_center(patterns)
}

/// Repeats shorter patterns stepwise to the maximum step count (`stackRepeat`):
/// every pattern is paced to `max_steps` and stacked.
pub fn stack_repeat<T: Clone + Send + Sync + 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let max = max_steps(&patterns);
    stack(patterns.into_iter().map(|p| p.step(max)).collect())
}

/// Conditional stacking by name (`stackBy`): `"left"`, `"right"`, `"centre"`/
/// `"center"`, `"repeat"`, or `"expand"` (= plain [`stack`]); unknown names
/// fall back to `expand` (plain stacking), matching the reference's lookup.
pub fn stack_by<T: Clone + Send + Sync + 'static>(
    by: &str,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    match by.trim().to_ascii_lowercase().as_str() {
        "left" => stack_left(patterns),
        "right" => stack_right(patterns),
        "centre" | "center" => stack_center(patterns),
        "repeat" => stack_repeat(patterns),
        _ => stack(patterns),
    }
}

/// Stepwise alternation (`stepalt`): each group is a list of alternatives;
/// over `lcm(group lengths)` cycles the selections rotate (group-major within
/// each cycle), and the chosen patterns are `stepcat`-concatenated. Empty
/// groups contribute nothing; all-empty input is silence.
pub fn stepalt<T: Clone + Send + Sync + 'static>(groups: Vec<Vec<Pattern<T>>>) -> Pattern<T> {
    let active: Vec<Vec<Pattern<T>>> = groups.into_iter().filter(|g| !g.is_empty()).collect();
    if active.is_empty() {
        return silence();
    }
    let cycles = active
        .iter()
        .map(|g| g.len() as i64)
        .fold(1i64, crate::value::lcm_i64);
    let mut weighted: Vec<(Time, Pattern<T>)> = Vec::new();
    for cycle in 0..cycles {
        for group in &active {
            let idx = cycle.rem_euclid(group.len() as i64) as usize;
            let pat = group[idx].clone();
            weighted.push((steps_time(&pat), pat));
        }
    }
    stepcat_weighted(weighted)
}

/// Binary-rhythm morph (`_morph`): morphs between two `0/1` rhythms by
/// fraction `by` (`0` = `from`, `1` = `to`, clamped). Onsets of `to` are
/// paired positionally with onsets of `from`; each resulting onset is a
/// `1/ from.len()`-wide true hap at the interpolated position within the
/// cycle. Empty `from` is silence.
pub fn morph_rhythm(from: &[bool], to: &[bool], by: f64) -> Pattern<bool> {
    if from.is_empty() {
        return silence();
    }
    let t = by.clamp(0.0, 1.0);
    let dur = Rational64::new_const(1, from.len() as i64);
    let pos_of = |list: &[bool]| -> Vec<f64> {
        list.iter()
            .enumerate()
            .filter(|entry| *entry.1)
            .map(|(i, _)| i as f64 / list.len() as f64)
            .collect()
    };
    let from_pos = pos_of(from);
    let to_pos = pos_of(to);
    let mut arcs: Vec<(f64, f64)> = Vec::new();
    for (pa, pb) in from_pos.iter().zip(to_pos.iter()) {
        let b = pa + t * (pb - pa);
        arcs.push((b, b + dur.to_f64()));
    }
    Pattern::new(move |state: &State| {
        let mut out = Vec::new();
        for sub in state.span.split_cycles() {
            let cyc = sub.begin.sam();
            for &(bf, ef) in &arcs {
                let b = cyc + Time::from_f64_approx(bf, 1_000_000).unwrap_or_default();
                let e = cyc + Time::from_f64_approx(ef, 1_000_000).unwrap_or(Time::one());
                let whole = TimeSpan { begin: b, end: e };
                if let Some(part) = sub.intersection(whole) {
                    out.push(Hap::discrete(
                        whole,
                        part,
                        true,
                        crate::span::Context::empty(),
                    ));
                }
            }
        }
        out
    })
}
