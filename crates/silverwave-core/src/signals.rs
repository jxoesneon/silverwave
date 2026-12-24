//! Deterministic time-hashed SplitMix64 PRNG (`time_to_rand`), stochastic combinators
//! (`choose`, `wchoose`, `choose_cycles`), and continuous signals (`rand`, `irand`,
//! $C^2$-continuous quintic `perlin`, `berlin`, `sine`, `cosine`, `saw`, `isaw`, `tri`, `square`).

use crate::algebra::{PatternFunctor, PatternMonad, lift_a2_both};
use crate::combinators::{from_list, pure, silence};
use crate::pattern::{ControlPattern, IntoPattern, Pattern};
use crate::rational::{Time, TimeExt};
use crate::span::{Context, Hap, TimeSpan};
use crate::value::{ControlMap, State, Value};
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::TAU;

/// SplitMix64 avalanche mixer producing uniform 64-bit hashes from rational time coordinates.
#[inline]
pub const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Deterministic seeded time-to-unit-interval hash in `[0.0, 1.0)`.
#[inline]
pub fn time_to_rand_seeded(t: Time, seed: u64, salt: u64) -> f64 {
    let n = t.numer() as u64;
    let d = t.denom() as u64;
    let h = splitmix64(n ^ splitmix64(d) ^ splitmix64(seed) ^ salt);
    // 53-bit mantissa in `[0.0, 1.0)`
    ((h >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

/// Deterministic time-to-unit-interval hash in `[0.0, 1.0)`.
/// Contract: Pure function of `Time`; uniform distribution over `[0.0, 1.0)`.
#[inline]
pub fn time_to_rand(t: Time) -> f64 {
    time_to_rand_seeded(t, 0, 0x517C_C1B7_2722_0A95)
}

/// Continuous random signal in `[0.0, 1.0)` (`whole == None`).
pub fn rand() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let mid = state.span.midpoint();
        let v = time_to_rand_seeded(mid, state.query_context.session_seed, 0x517C_C1B7_2722_0A95);
        vec![Hap::continuous(state.span, v, Context::empty())]
    })
}

/// Continuous integer random signal in `0..n` (`whole == None`).
pub fn irand(n: i64) -> Pattern<i64> {
    if n <= 0 {
        return silence();
    }
    rand().fmap(move |&r| ((r * (n as f64)) as i64).clamp(0, n - 1))
}

/// Continuous 1D smooth Perlin noise signal in `[0.0, 1.0]` (`whole == None`).
/// $C^2$-continuous across integer cycle boundaries using Ken Perlin's quintic curve $6t^5 - 15t^4 + 10t^3$.
pub fn perlin() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let t = state.span.midpoint();
        let c0 = t.sam();
        let c1 = t.next_sam();
        let u = t.cycle_pos().to_f64().clamp(0.0, 1.0);
        let fade = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
        let y0 = time_to_rand_seeded(c0, state.query_context.session_seed, 0xA24B_AED4_963E_E407);
        let y1 = time_to_rand_seeded(c1, state.query_context.session_seed, 0xA24B_AED4_963E_E407);
        let val = (y0 + fade * (y1 - y0)).clamp(0.0, 1.0);
        vec![Hap::continuous(state.span, val, Context::empty())]
    })
}

/// Continuous Berlin noise signal in `[0.0, 1.0]` (`whole == None`).
/// Piecewise-linear interpolation between deterministic per-cycle random anchors.
pub fn berlin() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let t = state.span.midpoint();
        let c0 = t.sam();
        let c1 = t.next_sam();
        let u = t.cycle_pos().to_f64().clamp(0.0, 1.0);
        let y0 = time_to_rand_seeded(c0, state.query_context.session_seed, 0x9E37_79B9_7F4A_7C15);
        let y1 = time_to_rand_seeded(c1, state.query_context.session_seed, 0x9E37_79B9_7F4A_7C15);
        let val = (y0 + u * (y1 - y0)).clamp(0.0, 1.0);
        vec![Hap::continuous(state.span, val, Context::empty())]
    })
}

/// Dependency-free, high-accuracy $\sin(x)$ using range reduction to $[-\pi, \pi]$ and 7-term minimax Taylor polynomial.
#[inline]
pub fn sin_f64(x: f64) -> f64 {
    let pi = core::f64::consts::PI;
    let mut r = x % TAU;
    if r > pi {
        r -= TAU;
    } else if r < -pi {
        r += TAU;
    }
    if r > core::f64::consts::FRAC_PI_2 {
        r = pi - r;
    } else if r < -core::f64::consts::FRAC_PI_2 {
        r = -pi - r;
    }
    let r2 = r * r;
    let r4 = r2 * r2;
    let r8 = r4 * r4;
    r * (1.0 - r2 / 6.0 + r4 / 120.0 - r4 * r2 / 5040.0 + r8 / 362_880.0 - r8 * r2 / 39_916_800.0
        + r8 * r4 / 6_227_020_800.0
        - r8 * r4 * r2 / 1_307_674_368_000.0
        + r8 * r8 / 355_687_428_096_000.0
        - r8 * r8 * r2 / 121_645_100_408_832_000.0)
}

#[inline]
pub fn cos_f64(x: f64) -> f64 {
    sin_f64(x + core::f64::consts::FRAC_PI_2)
}

/// Continuous unipolar sine oscillator in `[0.0, 1.0]` (`whole == None`).
pub fn sine() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let phase = state.span.midpoint().cycle_pos().to_f64();
        let val = ((sin_f64(phase * TAU) + 1.0) * 0.5).clamp(0.0, 1.0);
        vec![Hap::continuous(state.span, val, Context::empty())]
    })
}

/// Continuous unipolar cosine oscillator in `[0.0, 1.0]` (`whole == None`).
pub fn cosine() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let phase = state.span.midpoint().cycle_pos().to_f64();
        let val = ((cos_f64(phase * TAU) + 1.0) * 0.5).clamp(0.0, 1.0);
        vec![Hap::continuous(state.span, val, Context::empty())]
    })
}

/// Continuous rising sawtooth signal in `[0.0, 1.0)` (`whole == None`).
pub fn saw() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let val = state.span.midpoint().cycle_pos().to_f64().clamp(0.0, 1.0);
        vec![Hap::continuous(state.span, val, Context::empty())]
    })
}

/// Continuous inverted (falling) sawtooth signal in `(0.0, 1.0]` (`whole == None`).
pub fn isaw() -> Pattern<f64> {
    saw().fmap(|&v| (1.0 - v).clamp(0.0, 1.0))
}

/// Continuous triangle wave signal in `[0.0, 1.0]` (`whole == None`).
pub fn tri() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let p = state.span.midpoint().cycle_pos().to_f64();
        let val = if p < 0.5 { p * 2.0 } else { 2.0 - p * 2.0 };
        vec![Hap::continuous(
            state.span,
            val.clamp(0.0, 1.0),
            Context::empty(),
        )]
    })
}

/// Continuous square wave signal (`1.0` for `[0, 0.5)`, `0.0` for `[0.5, 1.0)`).
pub fn square() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let p = state.span.midpoint().cycle_pos().to_f64();
        let val = if p < 0.5 { 1.0 } else { 0.0 };
        vec![Hap::continuous(state.span, val, Context::empty())]
    })
}

/// Uniformly chooses one item from `items` as a continuous random signal (`choose`).
pub fn choose<T: Clone + Send + Sync + 'static>(items: Vec<T>) -> Pattern<T> {
    if items.is_empty() {
        return silence();
    }
    let n = items.len();
    rand().fmap(move |&r| {
        let idx = ((r * (n as f64)) as usize).min(n - 1);
        items[idx].clone()
    })
}

/// Chooses one item per integer cycle deterministically (`chooseCycles`).
pub fn choose_cycles<T: Clone + Send + Sync + 'static>(items: Vec<T>) -> Pattern<T> {
    choose(items).segment(Time::one())
}

/// Weighted random choice (`wchoose`).
pub fn wchoose<T: Clone + Send + Sync + 'static>(weighted: Vec<(f64, T)>) -> Pattern<T> {
    let active: Vec<(f64, T)> = weighted.into_iter().filter(|(w, _)| *w > 0.0).collect();
    if active.is_empty() {
        return silence();
    }
    let total: f64 = active.iter().map(|(w, _)| *w).sum();
    rand().fmap(move |&r| {
        let target = r * total;
        let mut acc = 0.0;
        let last_idx = active.len() - 1;
        for (w, item) in &active[..last_idx] {
            acc += *w;
            if target <= acc {
                return item.clone();
            }
        }
        // `r` lies in `[0,1)`, so `target <= total`: reaching the final entry
        // means it is the weighted pick. The former post-scan fallback could
        // never trigger (`target` can never exceed the final cumulative weight)
        // and has been folded into this tail.
        active[last_idx].1.clone()
    })
}

// ---------------------------------------------------------------------------
// Brand / randcat / wrandcat / choose-in / binary / per
// (Strudel `signal.mjs`, TidalCycles `UI.hs`)
// ---------------------------------------------------------------------------

const BRAND_SALT: u64 = 0x4252_414e_4442_5954;
const RANDCAT_SALT: u64 = 0x5241_4e44_4341_5458;

/// Random boolean held constant for one whole cycle (`brand`).
///
/// Strudel/Tidal `brand` is a continuous random-boolean stream (`rand < 0.5`)
/// usually sampled per event; SilverWave holds one deterministic draw per
/// cycle (seeded by the cycle onset via [`time_to_rand_seeded`]), so sub-cycle
/// queries inside a cycle always agree. Same query twice gives identical haps.
pub fn brand() -> Pattern<bool> {
    brand_by(0.5)
}

/// Random boolean per cycle true with probability `prob` (`brandBy`).
/// `prob` is clamped to `[0, 1]`: `0` is all-false, `1` is all-true.
pub fn brand_by(prob: f64) -> Pattern<bool> {
    let p = prob.clamp(0.0, 1.0);
    Pattern::new(move |state: &State| {
        state
            .span
            .split_cycles()
            .into_iter()
            .map(|sub| {
                let cyc = sub.begin.sam();
                let v = time_to_rand_seeded(cyc, state.query_context.session_seed, BRAND_SALT) < p;
                Hap::discrete(TimeSpan::cycle_of(sub.begin), sub, v, Context::empty())
            })
            .collect()
    })
}

/// Patterned [`brand_by`]: the probability pattern selects a [`brand_by`]
/// pattern per event (inner-join alignment, cf. Strudel `brandBy(pPat)`).
pub fn brand_by_pat<P: IntoPattern<f64>>(prob: P) -> Pattern<bool> {
    let ppat = prob.into_pattern();
    let nested = ppat.fmap(|&p| brand_by(p));
    <Pattern<bool> as PatternMonad<bool>>::inner_join(&nested)
}

/// Picks one pattern per cycle, uniformly at random (`randcat` /
/// Strudel `chooseCycles`): the choice is a deterministic function of the
/// cycle onset and the session seed, so repeated queries over the same arc
/// return identical haps. The chosen pattern is queried at the original
/// cycle times (not squeezed/reset). Empty input is silence.
pub fn randcat<T: 'static>(patterns: Vec<Pattern<T>>) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let n = patterns.len();
    Pattern::new(move |state: &State| {
        let mut out = Vec::new();
        for sub in state.span.split_cycles() {
            let r = time_to_rand_seeded(
                sub.begin.sam(),
                state.query_context.session_seed,
                RANDCAT_SALT,
            );
            let idx = ((r * (n as f64)) as usize).min(n - 1);
            out.extend(patterns[idx].query(&state.with_span(sub)));
        }
        out
    })
}

/// Weighted `randcat` (`wrandcat`): per cycle, deterministically chooses one
/// pattern with probability proportional to its rational (`Time`) weight.
/// Zero/negative-weight entries are dropped; all-zero weights give silence.
/// Deterministic per cycle onset + session seed, like [`randcat`].
pub fn wrandcat<T: 'static>(weighted: Vec<(Pattern<T>, Time)>) -> Pattern<T> {
    let active: Vec<(Pattern<T>, f64)> = weighted
        .into_iter()
        .filter(|(_, w)| *w > Time::zero())
        .map(|(p, w)| (p, w.to_f64()))
        .collect();
    if active.is_empty() {
        return silence();
    }
    let total: f64 = active.iter().map(|(_, w)| *w).sum();
    Pattern::new(move |state: &State| {
        let mut out = Vec::new();
        for sub in state.span.split_cycles() {
            let r = time_to_rand_seeded(
                sub.begin.sam(),
                state.query_context.session_seed,
                RANDCAT_SALT ^ 0x5752_414e_4443_4154,
            );
            let target = r * total;
            let mut acc = 0.0;
            let mut idx = active.len() - 1;
            for (i, (_, w)) in active.iter().enumerate() {
                acc += *w;
                if target <= acc {
                    idx = i;
                    break;
                }
            }
            out.extend(active[idx].0.query(&state.with_span(sub)));
        }
        out
    })
}

/// `f64`-weight variant of [`wrandcat`] with `(weight, pattern)` pairs,
/// mirroring the pair order of [`wchoose`].
pub fn wrandcat_f64<T: 'static>(weighted: Vec<(f64, Pattern<T>)>) -> Pattern<T> {
    let converted: Vec<(Pattern<T>, Time)> = weighted
        .into_iter()
        .map(|(w, p)| {
            let t = Time::from_f64_approx(w, 1_000_000).unwrap_or_else(Time::zero);
            (p, t)
        })
        .collect();
    wrandcat(converted)
}

/// Chooses an element of `values` per event of `index_pat` (`chooseIn` by
/// integer index): indices wrap Euclidean modulo `values.len()`, so `-1`
/// picks the last element and overflow wraps — matching SilverWave's other
/// indexing helpers. The index pattern's structure is preserved exactly
/// (a `fmap` over its haps). Empty `values` gives silence.
pub fn choose_in<T: Clone + Send + Sync + 'static>(
    index_pat: Pattern<i64>,
    values: Vec<T>,
) -> Pattern<T> {
    if values.is_empty() {
        return silence();
    }
    let len = values.len() as i64;
    index_pat.fmap(move |&i| values[i.rem_euclid(len) as usize].clone())
}

impl Pattern<i64> {
    /// Method form of [`choose_in`]: choose from `values` by this pattern's
    /// integer events, wrapping modulo `values.len()`.
    pub fn choose_in<T: Clone + Send + Sync + 'static>(&self, values: Vec<T>) -> Pattern<T> {
        choose_in(self.clone(), values)
    }
}

/// Strudel `chooseInWith`: a `[0, 1]`-valued index pattern selects patterns
/// scaled by `floor(index * len)` clamped to the last entry; the chosen
/// patterns' structure governs (inner-join, cf. `chooseInWith` vs the
/// outer-join `chooseWith`). Indices are clamped, not wrapped.
pub fn choose_in_with<T: Clone + 'static>(
    index_pat: Pattern<f64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let len = patterns.len();
    let nested = index_pat.fmap(move |&x| {
        let scaled = (x.clamp(0.0, 1.0) * (len as f64)) as usize;
        patterns[scaled.min(len - 1)].clone()
    });
    <Pattern<T> as PatternMonad<T>>::inner_join(&nested)
}

impl Pattern<f64> {
    /// Method form of [`choose_in_with`].
    pub fn choose_in_with<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        choose_in_with(self.clone(), patterns)
    }
}

/// Bit width needed for `n`: `floor(log2(|n|)) + 1`, with `n == 0` needing 1.
fn bit_width(n: i64) -> i64 {
    if n == 0 {
        1
    } else {
        64 - n.unsigned_abs().leading_zeros() as i64
    }
}

/// MSB-first bit vector of `n` within `n_bits` (arithmetic-shift bits, so
/// negative values read as their two's-complement low bits). Widths above
/// 64 clamp to 64; a non-positive width yields an empty range (and every
/// caller guards `n_bits <= 0` before calling).
fn bits_vec(n: i64, n_bits: i64) -> Vec<i64> {
    let bits = n_bits.min(64);
    (0..bits)
        .map(|k| {
            let shift = bits - 1 - k;
            (n >> shift) & 1
        })
        .collect()
}

/// Strudel `binary(n)`: the bits of `n` (most-significant bit first) as a
/// `0/1` pattern stepped evenly across one cycle, using only as many steps
/// as `n` needs (`floor(log2(n)) + 1`; `binary(5)` is `1 0 1`, `binary(0)`
/// is `0`). Values are `i64` (Strudel returns numbers; Tidal's `binary`
/// returns bools fixed at 8 bits — see [`binary_bool`]).
pub fn binary(n: i64) -> Pattern<i64> {
    binary_n(n, bit_width(n))
}

/// Strudel `binaryN(n, nBits)`: bits of `n` MSB-first, zero-padded (or
/// truncated to the low bits) to exactly `n_bits` steps per cycle.
/// `n_bits <= 0` gives silence; widths above 64 clamp to 64.
pub fn binary_n(n: i64, n_bits: i64) -> Pattern<i64> {
    if n_bits <= 0 {
        return silence();
    }
    from_list(bits_vec(n, n_bits))
}

/// Bool-valued [`binary`] (TidalCycles `binary` returns `Pattern Bool`).
pub fn binary_bool(n: i64) -> Pattern<bool> {
    binary(n).fmap(|&b| b != 0)
}

/// Bool-valued [`binary_n`].
pub fn binary_n_bool(n: i64, n_bits: i64) -> Pattern<bool> {
    binary_n(n, n_bits).fmap(|&b| b != 0)
}

/// Strudel `binaryL(n)`: like [`binary`], but each cycle yields one hap whose
/// value is the whole MSB-first bit list (for list-valued controls such as
/// harmonics `partials`). Width is `floor(log2(|n|)) + 1` (1 for zero).
pub fn binary_l(n: i64) -> Pattern<Vec<i64>> {
    binary_nl(n, bit_width(n))
}

/// Strudel `binaryNL(n, nBits)`: [`binary_l`] with an explicit bit width.
pub fn binary_nl(n: i64, n_bits: i64) -> Pattern<Vec<i64>> {
    if n_bits <= 0 {
        return silence();
    }
    pure(bits_vec(n, n_bits))
}

/// Patterned [`binary`]: each event of `value_pat` is replaced by a squeezed
/// copy of its own minimal-width bit pattern (Tidal `_binaryN`-style squeeze
/// alignment with per-value width).
pub fn binary_pat(value_pat: Pattern<i64>) -> Pattern<i64> {
    value_pat.squeeze_bind(|&n| binary(n))
}

/// Patterned [`binary_n`]: both value and width come from patterns, paired
/// by `appBoth` alignment, then squeezed per event (cf. Strudel
/// `binaryN(pure(0x1337), pure(14))`, Tidal `binaryN "<4 8>" "8"`).
pub fn binary_n_pat(value_pat: Pattern<i64>, bits_pat: Pattern<i64>) -> Pattern<i64> {
    let paired = lift_a2_both(&value_pat, &bits_pat, |&n, &b| (n, b));
    paired.squeeze_bind(|&(n, b)| binary_n(n, b))
}

/// Patterned [`binary_l`]: patterned-value version of [`binary_l`].
pub fn binary_l_pat(value_pat: Pattern<i64>) -> Pattern<Vec<i64>> {
    value_pat.squeeze_bind(|&n| binary_l(n))
}

/// Patterned [`binary_nl`]: patterned value and width, list-valued bits.
pub fn binary_nl_pat(value_pat: Pattern<i64>, bits_pat: Pattern<i64>) -> Pattern<Vec<i64>> {
    let paired = lift_a2_both(&value_pat, &bits_pat, |&n, &b| (n, b));
    paired.squeeze_bind(|&(n, b)| binary_nl(n, b))
}

/// Strudel `per` / `perCycle`: a structureless continuous pattern whose value
/// is the reciprocal of the duration of whatever span it is queried over —
/// events-per-cycle of the event it is combined with (e.g. combined with a
/// 4-step structure via `appLeft` it yields `4` per step; alone over a full
/// cycle it yields `1`). This is a signal, not an `(n, f)` combinator; for
/// "apply `f` every `n` cycles" use `every`/`whenmod` instead.
pub fn per() -> Pattern<Time> {
    Pattern::new(|state: &State| {
        let d = state.span.duration();
        let v = if d > Time::zero() {
            Time::one() / d
        } else {
            Time::zero()
        };
        vec![Hap::continuous(state.span, v, Context::empty())]
    })
}

/// Alias for [`per`] (Strudel `perCycle`).
pub fn per_cycle() -> Pattern<Time> {
    per()
}

/// Reciprocal of [`per`] (Strudel `cyclesPer`): value is the queried span's
/// duration in cycles.
pub fn cycles_per() -> Pattern<Time> {
    Pattern::new(|state: &State| {
        vec![Hap::continuous(
            state.span,
            state.span.duration(),
            Context::empty(),
        )]
    })
}

/// Strudel `secondsPer`: value is the queried span's duration read as
/// seconds. At `cps = 1` cycles and seconds coincide; for other tempi use
/// [`seconds_per_cps`].
pub fn seconds_per() -> Pattern<Time> {
    cycles_per()
}

/// [`seconds_per`] at a fixed tempo: value is the queried span's duration
/// in cycles divided by `cps` (cycles per second). Non-positive `cps`
/// yields zero.
pub fn seconds_per_cps(cps: f64) -> Pattern<Time> {
    let factor = if cps.is_finite() && cps > 0.0 {
        Time::from_f64_approx(1.0 / cps, 1_000_000).unwrap_or_default()
    } else {
        Time::zero()
    };
    Pattern::new(move |state: &State| {
        vec![Hap::continuous(
            state.span,
            state.span.duration() * factor,
            Context::empty(),
        )]
    })
}

/// Strudel `perx`: [`per`] on a log2 scale — `log2(1/duration) + 1`, so
/// halving the event duration raises the value by exactly 1.
pub fn perx() -> Pattern<f64> {
    Pattern::new(|state: &State| {
        let d = state.span.duration();
        let v = if d > Time::zero() {
            ln_f64((Time::one() / d).to_f64()) / core::f64::consts::LN_2 + 1.0
        } else {
            0.0
        };
        vec![Hap::continuous(state.span, v, Context::empty())]
    })
}

/// Scales a `[0.0, 1.0]` signal pattern into `[min, max]`.
pub trait SignalRange: PatternFunctor<f64> {
    /// Linearly maps `[0.0, 1.0]` into `[min, max]`.
    fn range(&self, min: f64, max: f64) -> Pattern<f64>;
    /// Exponentially maps `[0.0, 1.0]` into `[min, max]` (for positive frequency ranges).
    fn rangex(&self, min: f64, max: f64) -> Pattern<f64>;
    /// Quantizes signal values to steps of `1 / steps`.
    fn quantize(&self, steps: f64) -> Pattern<f64>;
    /// Applies symmetric temporal boxcar smoothing over `window` cycles.
    fn smooth(&self, window: Time) -> Pattern<f64>;
    /// Maps bipolar `[-1, 1]` values into `[min, max]` (`range2` in the
    /// reference: `fromBipolar` then linear range). Default-implemented.
    fn range2(&self, min: f64, max: f64) -> Pattern<f64> {
        self.fmap(move |&x| {
            let u = ((x + 1.0) * 0.5).clamp(0.0, 1.0);
            min + u * (max - min)
        })
    }
    /// Scales unipolar `[0, 1]` values to bipolar `[-1, 1]` (`toBipolar`).
    fn to_bipolar(&self) -> Pattern<f64> {
        self.fmap(|&x| x * 2.0 - 1.0)
    }
    /// Scales bipolar `[-1, 1]` values to unipolar `[0, 1]` (`fromBipolar`).
    // Strudel method-name parity: reference calls this instance method
    // `fromBipolar`, hence the `from_` name on an instance method.
    #[allow(clippy::wrong_self_convention)]
    fn from_bipolar(&self) -> Pattern<f64> {
        self.fmap(|&x| (x + 1.0) * 0.5)
    }
}

impl SignalRange for Pattern<f64> {
    fn range(&self, min: f64, max: f64) -> Pattern<f64> {
        self.fmap(move |&x| min + x * (max - min))
    }

    fn rangex(&self, min: f64, max: f64) -> Pattern<f64> {
        let safe_min = min.abs().max(1e-6);
        let safe_max = max.abs().max(1e-6);
        let ratio = safe_max / safe_min;
        self.fmap(move |&x| {
            // safe_min * (ratio ^ x) via base-2 log/exp
            let log2_ratio = ln_f64(ratio) / core::f64::consts::LN_2;
            safe_min * crate::value::exp2_f64(x * log2_ratio)
        })
    }

    fn quantize(&self, steps: f64) -> Pattern<f64> {
        if steps <= 0.0 {
            return self.clone();
        }
        self.fmap(move |&x| {
            let scaled = x * steps;
            let rounded = if scaled >= 0.0 {
                (scaled + 0.5) as i64 as f64
            } else {
                (scaled - 0.5) as i64 as f64
            };
            rounded / steps
        })
    }

    fn smooth(&self, window: Time) -> Pattern<f64> {
        if window <= Time::zero() {
            return self.clone();
        }
        let half = window / Time::from_integer(2);
        let a = self.early(half);
        let b = self.clone();
        let c = self.late(half);
        crate::algebra::lift_a2_both(
            &crate::algebra::lift_a2_both(&a, &b, |&va, &vb| va + vb),
            &c,
            |&vab, &vc| (vab + vc) / 3.0,
        )
    }
}

/// Natural logarithm helper for `rangex` and `ScalaTuning`.
#[inline]
pub fn ln_f64(x: f64) -> f64 {
    if x <= 0.0 {
        return -1e9;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let m = f64::from_bits((bits & ((1u64 << 52) - 1)) | (1023u64 << 52));
    // Pade/series for ln(m) where m in [1, 2)
    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let mut term = y;
    let mut sum = 0.0;
    let mut k = 1;
    while k <= 19 {
        sum += term / (k as f64);
        term *= y2;
        k += 2;
    }
    2.0 * sum + (exp as f64) * core::f64::consts::LN_2
}

/// Base-2 logarithm via [`ln_f64`]; `NaN` for non-positive or non-finite input
/// (the reference's `Math.log2` behaviour, without the `ln_f64` sentinel).
#[inline]
pub fn log2_f64(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return f64::NAN;
    }
    ln_f64(x) / core::f64::consts::LN_2
}

/// Creates a continuous signal from a sampling function of cycle time
/// (`signal(func)`): each query yields one continuous hap (`whole == None`)
/// spanning the query arc, valued `f(state.span.begin)` — the reference
/// samples at the span begin; SilverWave's built-in oscillators below sample
/// at the midpoint (they are built on `fmap`/segment sampling instead).
pub fn signal<T, F>(f: F) -> Pattern<T>
where
    T: Clone + Send + Sync + 'static,
    F: Fn(Time) -> T + Send + Sync + 'static,
{
    Pattern::new(move |state: &State| {
        vec![Hap::continuous(
            state.span,
            f(state.span.begin),
            Context::empty(),
        )]
    })
}

/// Bipolar sine in `[-1, 1]` (`sine2`): the `2` suffix means bipolar in the
/// reference, not two cycles. Equals `toBipolar(sine())`.
pub fn sine2() -> Pattern<f64> {
    sine().fmap(|&x| x * 2.0 - 1.0)
}

/// Bipolar cosine in `[-1, 1]` (`cosine2`).
pub fn cosine2() -> Pattern<f64> {
    cosine().fmap(|&x| x * 2.0 - 1.0)
}

/// Bipolar rising sawtooth in `[-1, 1)` (`saw2`).
pub fn saw2() -> Pattern<f64> {
    saw().fmap(|&x| x * 2.0 - 1.0)
}

/// Bipolar falling sawtooth in `(-1, 1]` (`isaw2`).
pub fn isaw2() -> Pattern<f64> {
    isaw().fmap(|&x| x * 2.0 - 1.0)
}

/// Inverted square wave in `[0, 1]` (`isquare`): `0` where [`square`] is `1`.
pub fn isquare() -> Pattern<f64> {
    square().fmap(|&x| 1.0 - x)
}

/// Bipolar inverted square wave in `[-1, 1]` (`isquare2`).
pub fn isquare2() -> Pattern<f64> {
    isquare().fmap(|&x| x * 2.0 - 1.0)
}

/// Bipolar square wave in `[-1, 1]` (`square2`); follows SilverWave's
/// [`square`] convention (`1` in the first half-cycle).
pub fn square2() -> Pattern<f64> {
    square().fmap(|&x| x * 2.0 - 1.0)
}

/// Bipolar triangle wave in `[-1, 1]` (`tri2`).
pub fn tri2() -> Pattern<f64> {
    tri().fmap(|&x| x * 2.0 - 1.0)
}

/// Inverted triangle wave in `[0, 1]` (`itri`): starts at `1`, valleys at
/// the quarter-cycle points. Equals `1 - tri()` by symmetry.
pub fn itri() -> Pattern<f64> {
    tri().fmap(|&x| (1.0 - x).clamp(0.0, 1.0))
}

/// Bipolar inverted triangle wave in `[-1, 1]` (`itri2`).
pub fn itri2() -> Pattern<f64> {
    itri().fmap(|&x| x * 2.0 - 1.0)
}

/// Bipolar random signal in `[-1, 1)` (`rand2`).
pub fn rand2() -> Pattern<f64> {
    rand().fmap(|&x| x * 2.0 - 1.0)
}

/// Deterministic vector of `n` seeded randoms in `[0, 1)` at time `t`
/// (`getRandsAtTime(t, n, seed)`): each entry re-keys [`time_to_rand_seeded`]
/// with a per-index salt, so entry `0` agrees with the `n == 1` draw.
/// (The reference's legacy RNG repeats every 300 cycles; SilverWave uses its
/// SplitMix64 time hash uniformly — see the `useRNG` skip note in
/// `combinators`.)
pub fn get_rands_at_time(t: Time, n: usize, seed: u64) -> Vec<f64> {
    const SALT: u64 = 0x4745_5452_414E_4453;
    (0..n)
        .map(|i| {
            time_to_rand_seeded(
                t,
                seed,
                SALT ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
            )
        })
        .collect()
}

/// Continuous list-valued random signal (`randL(n)`): each query yields one
/// continuous hap holding a fresh deterministic list of `n` randoms in
/// `[0, 1)`, drawn at the query midpoint with the session seed.
pub fn rand_l(n: usize) -> Pattern<Vec<f64>> {
    Pattern::new(move |state: &State| {
        let mid = state.span.midpoint();
        let v = get_rands_at_time(mid, n, state.query_context.session_seed);
        vec![Hap::continuous(state.span, v, Context::empty())]
    })
}

/// Continuous random signal scaled into `[min, max]` (SilverWave spelling of
/// `rand.range(min, max)`; with `min > max` the interval flips as in `range`).
pub fn rand_range(min: f64, max: f64) -> Pattern<f64> {
    rand().fmap(move |&x| min + x * (max - min))
}

/// Free-form bipolar range (`range2(min, max, pat)` reads the reference's
/// registered argument order at the method; here the pattern comes first):
/// maps bipolar `[-1, 1]` values of `pat` into `[min, max]`.
pub fn range2(pat: &Pattern<f64>, min: f64, max: f64) -> Pattern<f64> {
    pat.range2(min, max)
}

/// Chooses patterns with a custom `[0, 1]` index pattern (`chooseWith`):
/// `floor(index * len)` clamped to the last entry selects per index hap, and
/// the *index* pattern's structure governs (outer-join) — the counterpart of
/// [`choose_in_with`] (inner-join). Empty input is silence.
pub fn choose_with<T: Clone + 'static>(
    rand_pat: Pattern<f64>,
    patterns: Vec<Pattern<T>>,
) -> Pattern<T> {
    if patterns.is_empty() {
        return silence();
    }
    let len = patterns.len();
    let nested = rand_pat.fmap(move |&x| {
        let scaled = (x.clamp(0.0, 1.0) * (len as f64)) as usize;
        patterns[scaled.min(len - 1)].clone()
    });
    <Pattern<T> as PatternMonad<T>>::outer_join(&nested)
}

impl Pattern<f64> {
    /// Method form of [`choose_with`]: this `[0, 1]` pattern chooses.
    pub fn choose_with<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        choose_with(self.clone(), patterns)
    }

    /// Bipolar choice (`choose2`): this `[-1, 1]` pattern chooses via
    /// [`choose_with`] after conversion to `[0, 1]`.
    pub fn choose2<T: Clone + 'static>(&self, patterns: Vec<Pattern<T>>) -> Pattern<T> {
        self.from_bipolar().choose_with(patterns)
    }
}

const DEGRADE_SALT: u64 = 0x4445_4752_4144_4553;

/// Keeps only the parts of `pat` overlapping haps of `with_pat` whose value
/// is strictly greater than `threshold` (`degradeByWith` with a pattern
/// signal; structure comes from `pat`, cf. `appLeft`).
pub fn degrade_by_with<T: Clone + 'static>(
    pat: &Pattern<T>,
    with_pat: &Pattern<f64>,
    threshold: f64,
) -> Pattern<T> {
    pat.degrade_by_with(with_pat, threshold)
}

impl<T: Clone + 'static> Pattern<T> {
    /// Method form of [`degrade_by_with`].
    pub fn degrade_by_with(&self, with_pat: &Pattern<f64>, threshold: f64) -> Self {
        let kept = with_pat.filter_values(move |&v| v > threshold);
        crate::algebra::lift_a2_left(self, &kept, |v, _| v.clone())
    }

    /// `degrade_by_with` with a custom random *function* of onset time:
    /// keeps haps where `f(onset) > threshold`. Passing `time_to_rand`
    /// reproduces [`Pattern::degrade_by`] semantics with `>=` replaced by
    /// the reference's strict `>`.
    pub fn degrade_by_with_fn<F>(&self, f: F, threshold: f64) -> Self
    where
        F: Fn(Time) -> f64 + Send + Sync + 'static,
    {
        self.filter_haps(move |hap| f(hap.whole_or_part().begin) > threshold)
    }

    /// `degrade_by` re-keyed by an explicit `seed` (the `seed()` machinery
    /// below only re-keys draws that read the session seed; this variant
    /// exists so degrade-style draws can be salted directly).
    pub fn degrade_by_seeded(&self, prob: f64, seed: u64) -> Self {
        let p = prob.clamp(0.0, 1.0);
        self.filter_haps(move |hap| {
            time_to_rand_seeded(hap.whole_or_part().begin, seed, DEGRADE_SALT) >= p
        })
    }

    /// Inverse of [`Pattern::degrade_by_seeded`]: keeps the complementary set.
    pub fn undegrade_by_seeded(&self, prob: f64, seed: u64) -> Self {
        let p = prob.clamp(0.0, 1.0);
        self.filter_haps(move |hap| {
            time_to_rand_seeded(hap.whole_or_part().begin, seed, DEGRADE_SALT) < p
        })
    }

    /// Re-keys every seeded draw of `self` (rand/brand/randcat/some_cycles,
    /// plus [`Pattern::degrade_by_seeded`] when called explicitly) by applying
    /// `f` to the session seed at query time (`withSeed`). Legacy
    /// `degrade_by`/`sometimes_by` draws use a fixed salt in SilverWave and
    /// are intentionally unaffected — use the seeded variants for those.
    pub fn with_seed_fn<F>(&self, f: F) -> Self
    where
        F: Fn(u64) -> u64 + Send + Sync + 'static,
    {
        let pat = self.clone();
        Pattern::new(move |state: &State| {
            let mut ctx = state.query_context.clone();
            ctx.session_seed = f(ctx.session_seed);
            let sub = State {
                span: state.span,
                controls: state.controls.clone(),
                query_context: ctx,
            };
            pat.query(&sub)
        })
    }

    /// Re-keys seeded draws by `old_seed ^ splitmix64(salt)` — a salted
    /// variant of seed remapping that keeps distinct salts decorrelated
    /// without collapsing onto a single absolute seed.
    pub fn with_seed(&self, salt: u64) -> Self {
        self.with_seed_fn(move |old| old ^ splitmix64(salt))
    }

    /// Sets the session seed for every seeded draw of `self` (`seed(n)`):
    /// two patterns at the same time with different seeds draw different
    /// `rand()`/`brand()` values.
    pub fn seed(&self, seed: u64) -> Self {
        self.with_seed_fn(move |_| seed)
    }
}

/// Free-form [`Pattern::with_seed_fn`].
pub fn with_seed_fn<T: Clone + 'static, F>(pat: &Pattern<T>, f: F) -> Pattern<T>
where
    F: Fn(u64) -> u64 + Send + Sync + 'static,
{
    pat.with_seed_fn(f)
}

/// Free-form [`Pattern::seed`].
pub fn seed<T: Clone + 'static>(pat: &Pattern<T>, seed: u64) -> Pattern<T> {
    pat.seed(seed)
}

/// Random-permutation step pattern (`randrun(n)`): each cycle, a seeded
/// permutation of `0..n` is generated from the cycle's random vector
/// (sampled at `cycle + 1/2`, so cycle 0 is not the identity permutation),
/// and its entries are stepped evenly across that cycle. `n <= 0` is silence.
pub fn randrun(n: i64) -> Pattern<i64> {
    if n <= 0 {
        return silence();
    }
    Pattern::new(move |state: &State| {
        let count = n as usize;
        let mut out = Vec::new();
        for sub in state.span.split_cycles() {
            let cyc = sub.begin.sam();
            let sample_t = cyc + Time::new_const(1, 2);
            let rands = get_rands_at_time(sample_t, count, state.query_context.session_seed);
            let mut indexed: Vec<(usize, f64)> = rands.iter().copied().enumerate().collect();
            indexed.sort_by(|a, b| {
                a.1.partial_cmp(&b.1)
                    .unwrap_or(core::cmp::Ordering::Equal)
                    .then(a.0.cmp(&b.0))
            });
            let perm: Vec<i64> = indexed.iter().map(|(i, _)| *i as i64).collect();
            let step = Time::one() / Time::from_integer(n);
            for (k, v) in perm.into_iter().enumerate() {
                let wb = cyc + Time::from_integer(k as i64) * step;
                let we = wb + step;
                if let Some(part) = sub.intersection(TimeSpan { begin: wb, end: we }) {
                    out.push(Hap::discrete(
                        TimeSpan { begin: wb, end: we },
                        part,
                        v,
                        Context::empty(),
                    ));
                }
            }
        }
        out
    })
}

fn list_value(xs: &[f64]) -> Value {
    Value::List(xs.iter().map(|&x| Value::Float(x)).collect())
}

impl Pattern<ControlMap> {
    /// Sets the `partials` key from a fixed magnitude list on every hap
    /// (`partials` method in `misc.mjs`).
    pub fn partials(&self, list: Vec<f64>) -> ControlPattern {
        self.partials_pat(pure(list))
    }

    /// Sets the `partials` key from a list pattern (`appLeft` alignment:
    /// `self`'s structure governs, the list is sampled within each hap).
    pub fn partials_pat(&self, list: Pattern<Vec<f64>>) -> ControlPattern {
        crate::algebra::lift_a2_left(self, &list, |m, l| {
            let mut out = m.clone();
            out.insert("partials".to_string(), list_value(l));
            out
        })
    }

    /// Sets the `phases` key from a fixed phase list on every hap
    /// (`phases` method in `misc.mjs`).
    pub fn phases(&self, list: Vec<f64>) -> ControlPattern {
        self.phases_pat(pure(list))
    }

    /// Sets the `phases` key from a list pattern (see [`Pattern::partials_pat`]).
    pub fn phases_pat(&self, list: Pattern<Vec<f64>>) -> ControlPattern {
        crate::algebra::lift_a2_left(self, &list, |m, l| {
            let mut out = m.clone();
            out.insert("phases".to_string(), list_value(l));
            out
        })
    }
}

/// Top-level `partials(list)`: a control pattern carrying only the
/// `partials` key (the reference's free function form).
pub fn partials(list: Vec<f64>) -> ControlPattern {
    let v = list_value(&list);
    pure({
        let mut m = ControlMap::new();
        m.insert("partials".to_string(), v);
        m
    })
}

/// Top-level `phases(list)`: a control pattern carrying only the `phases` key.
pub fn phases(list: Vec<f64>) -> ControlPattern {
    let v = list_value(&list);
    pure({
        let mut m = ControlMap::new();
        m.insert("phases".to_string(), v);
        m
    })
}

/// Strudel `wchooseCycles(values)`: per-cycle weighted random choice of a
/// value (each `(value, weight)` pair), deterministic per cycle onset.
/// Delegates to [`wrandcat_f64`] over single-value `pure` patterns.
pub fn wchoose_cycles<T: Clone + Send + Sync + 'static>(weighted: Vec<(T, f64)>) -> Pattern<T> {
    wrandcat_f64(weighted.into_iter().map(|(v, w)| (w, pure(v))).collect())
}

/// Strudel `bypass(on, pat)`: returns silence when `on` is truthy,
/// otherwise `pat` unchanged (a hard pattern kill-switch).
pub fn bypass<T: 'static>(on: bool, pat: Pattern<T>) -> Pattern<T> {
    if on { silence() } else { pat }
}

/// Reference list-rotation helper (`rotate(list, n)`): left-rotates by `n`
/// positions; negative `n` rotates right, wrapping Euclidean.
pub fn rotate<T: Clone>(items: &mut [T], n: i64) {
    if items.is_empty() {
        return;
    }
    let len = items.len() as i64;
    items.rotate_left(n.rem_euclid(len) as usize);
}
