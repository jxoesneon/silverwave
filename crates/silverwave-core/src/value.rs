//! Dynamic control values (`Value`, `NoteValue`, `ControlMap`), compatibility profiles
//! (`EngineCompatibilityProfile` solving `PP-11`), and dual-timeframe query states (`PP-04`).

use crate::rational::{Rational64, Time};
use crate::signals::log2_f64;
use crate::span::TimeSpan;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Canonical musical pitch representation supporting MIDI, frequency, and note names.
#[derive(Clone, Debug, PartialEq, PartialOrd)]
pub enum NoteValue {
    /// Pitch name with accidental and octave (e.g. "c4", "f#3", "bb2").
    Name(String),
    /// MIDI note number (may be fractional for microtonal pitch).
    Midi(f64),
}

impl NoteValue {
    /// Parses a pitch name like `"c4"`, `"f#3"`, `"bb2"`, `"eb5"`, `"g#-1"` into a semitone offset
    /// relative to `C0` (`MIDI 12`).
    pub fn parse_pitch_name(name: &str) -> Option<(i32, i32)> {
        let s = name.trim();
        if s.is_empty() {
            return None;
        }
        let mut chars = s.chars().peekable();
        // `s` is non-empty (guarded above), so `chars.next()` always yields
        // `Some`; `unwrap_or_default` keeps the expression branch-free and
        // routes the impossible `None` case through the `_ => return None` arm.
        let base = match chars.next().unwrap_or_default().to_ascii_lowercase() {
            'c' => 0,
            'd' => 2,
            'e' => 4,
            'f' => 5,
            'g' => 7,
            'a' => 9,
            'b' => 11,
            _ => return None,
        };
        let mut accidental = 0i32;
        while let Some(&c) = chars.peek() {
            match c {
                '#' | 's' | 'S' => {
                    accidental += 1;
                    chars.next();
                }
                'b' | 'f' | 'F' => {
                    accidental -= 1;
                    chars.next();
                }
                _ => break,
            }
        }
        let rest: String = chars.collect();
        let octave = if rest.is_empty() {
            4
        } else {
            rest.parse::<i32>().ok()?
        };
        Some((base + accidental, octave))
    }

    /// Converts `self` to a fractional MIDI note number under the specified compatibility profile.
    pub fn to_midi(&self, profile: EngineCompatibilityProfile) -> Option<f64> {
        match self {
            NoteValue::Midi(m) => Some(*m),
            NoteValue::Name(s) => {
                let (pc, oct) = Self::parse_pitch_name(s)?;
                let c_zero_midi = match profile {
                    EngineCompatibilityProfile::SuperDoughC4 => 12.0,
                    EngineCompatibilityProfile::SuperDirtC5 => 0.0,
                };
                Some(c_zero_midi + (oct as f64) * 12.0 + (pc as f64))
            }
        }
    }

    /// Converts `self` to frequency in Hz (`A4 = 440.0 Hz`, MIDI 69).
    pub fn to_freq_hz(&self, profile: EngineCompatibilityProfile) -> Option<f64> {
        let midi = self.to_midi(profile)?;
        Some(440.0 * exp2_f64((midi - 69.0) / 12.0))
    }
}

/// Fast, dependency-free $2^x$ approximation accurate to $< 10^{-13}$ across musical pitch ranges.
#[inline]
pub fn exp2_f64(x: f64) -> f64 {
    // Range guards: beyond these the result saturates (and the scaling
    // exponent math below would overflow for saturated `k`).
    if x >= 1024.0 {
        return f64::INFINITY;
    }
    if x <= -1075.0 {
        return 0.0;
    }
    let ln2 = core::f64::consts::LN_2;
    let k = if x >= 0.0 {
        (x + 0.5) as i32
    } else {
        (x - 0.5) as i32
    };
    let r = (x - (k as f64)) * ln2;
    // 11-term Taylor series for exp(r) where |r| <= ln(2)/2
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut i = 1;
    while i <= 14 {
        term *= r / (i as f64);
        sum += term;
        i += 1;
    }
    let scale = if k >= 0 {
        if k < 62 {
            (1u64 << k) as f64
        } else {
            f64::from_bits(((1023 + k) as u64) << 52)
        }
    } else if k > -62 {
        1.0 / ((1u64 << (-k)) as f64)
    } else {
        f64::from_bits(((1023 + k).max(1) as u64) << 52)
    };
    sum * scale
}

/// Engine compatibility profile resolving `StrudelDirt` (`superdough`) vs `SuperDirt` semantic
/// divergences (`PP-11`, SuperDirt Issue #302).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EngineCompatibilityProfile {
    /// Strudel (`superdough`) defaults: `note 0` = `C4` (`261.63 Hz`), filter env inherits amp ADSR,
    /// sustained synths scaled by `0.5` (`-6.02 dB`).
    SuperDoughC4,
    /// TidalCycles (`SuperDirt`) defaults: `note 0` = `C5` (`523.25 Hz`), independent filter env,
    /// unity synth gain (`1.0`).
    SuperDirtC5,
}

impl EngineCompatibilityProfile {
    /// Parses `"strudel"` / `"superdough"` vs `"superdirt"` / `"tidal"`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "strudel" | "superdough" | "c4" => Some(Self::SuperDoughC4),
            "superdirt" | "tidal" | "tidalcycles" | "c5" => Some(Self::SuperDirtC5),
            _ => None,
        }
    }

    /// Octave assigned to `note 0`.
    pub const fn middle_c_octave(self) -> i32 {
        match self {
            Self::SuperDoughC4 => 4,
            Self::SuperDirtC5 => 5,
        }
    }

    /// Gain scalar applied to sustained synthesizers relative to percussion samples.
    pub const fn sustained_synth_gain_scale(self) -> f64 {
        match self {
            Self::SuperDoughC4 => 0.5,
            Self::SuperDirtC5 => 1.0,
        }
    }

    /// Whether the filter envelope inherits the amplitude ADSR when unset.
    pub const fn filter_env_inherits_amp_adsr(self) -> bool {
        match self {
            Self::SuperDoughC4 => true,
            Self::SuperDirtC5 => false,
        }
    }

    /// Converts a semitone offset (`note 0` = middle C) into MIDI note number.
    pub const fn note_offset_to_midi(self, semitones: f64) -> f64 {
        match self {
            Self::SuperDoughC4 => 60.0 + semitones,
            Self::SuperDirtC5 => 72.0 + semitones,
        }
    }
}

/// Unified dynamic value representation for TidalCycles `Value` and Strudel control parameters.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Rational(Time),
    String(String),
    Bool(bool),
    Note(NoteValue),
    List(Vec<Value>),
    Null,
}

impl Value {
    /// Coerces numeric values (`Float`, `Int`, `Rational`, `Bool`, `Note`) to `f64`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Float(v) => Some(*v),
            Value::Int(v) => Some(*v as f64),
            Value::Rational(r) => Some(r.to_f64()),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::Note(NoteValue::Midi(m)) => Some(*m),
            Value::Note(NoteValue::Name(s)) => {
                NoteValue::Name(s.clone()).to_midi(EngineCompatibilityProfile::SuperDoughC4)
            }
            _ => None,
        }
    }

    /// Coerces integer-compatible values to `i64`.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            Value::Float(v) => Some(*v as i64),
            Value::Rational(r) => Some(r.floor_i64()),
            Value::Bool(b) => Some(if *b { 1 } else { 0 }),
            _ => None,
        }
    }

    /// Coerces rational-compatible values to `Time`.
    pub fn as_rational(&self) -> Option<Time> {
        match self {
            Value::Rational(r) => Some(*r),
            Value::Int(v) => Some(Time::from_integer(*v)),
            Value::Float(v) => Time::from_f64_approx(*v, 1_000_000),
            _ => None,
        }
    }

    /// Returns `&str` if `Value::String` or `Value::Note(NoteValue::Name)`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) | Value::Note(NoteValue::Name(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Coerces boolean or non-zero numeric values to `bool` (`PP-06`).
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::Int(i) => Some(*i != 0),
            Value::Float(f) => Some(*f != 0.0),
            Value::Rational(r) => Some(!r.is_zero()),
            _ => None,
        }
    }

    /// Arithmetic addition for `ControlPatternOps::add_ctrl` (`|+`).
    pub fn add_numeric(&self, other: &Self) -> Self {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => Value::Int(a.saturating_add(*b)),
            (Value::Rational(a), Value::Rational(b)) => Value::Rational(*a + *b),
            _ => match (self.as_f64(), other.as_f64()) {
                (Some(a), Some(b)) => Value::Float(a + b),
                _ => other.clone(),
            },
        }
    }

    /// Arithmetic subtraction for `ControlPatternOps::sub_ctrl` (`|-`).
    pub fn sub_numeric(&self, other: &Self) -> Self {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => Value::Int(a.saturating_sub(*b)),
            (Value::Rational(a), Value::Rational(b)) => Value::Rational(*a - *b),
            _ => match (self.as_f64(), other.as_f64()) {
                (Some(a), Some(b)) => Value::Float(a - b),
                _ => self.clone(),
            },
        }
    }

    /// Arithmetic multiplication for `ControlPatternOps::mul_ctrl` (`|*`).
    pub fn mul_numeric(&self, other: &Self) -> Self {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => Value::Int(a.saturating_mul(*b)),
            (Value::Rational(a), Value::Rational(b)) => Value::Rational(*a * *b),
            _ => match (self.as_f64(), other.as_f64()) {
                (Some(a), Some(b)) => Value::Float(a * b),
                _ => self.clone(),
            },
        }
    }

    /// Arithmetic division for `ControlPatternOps::div_ctrl` (`|/`), zero-division safe (`0.0`).
    pub fn div_numeric(&self, other: &Self) -> Self {
        match (self, other) {
            (Value::Rational(a), Value::Rational(b)) => {
                if b.is_zero() {
                    Value::Float(0.0)
                } else {
                    Value::Rational(*a / *b)
                }
            }
            _ => match (self.as_f64(), other.as_f64()) {
                (Some(a), Some(b)) => {
                    if b.abs() < 1e-15 {
                        Value::Float(0.0)
                    } else {
                        Value::Float(a / b)
                    }
                }
                _ => self.clone(),
            },
        }
    }

    /// Euclidean modulo (`mod`): result has the divisor's sign removed
    /// (`((a % b) + b) % b` in the reference), so `mod_numeric(-1, 3) == 2`.
    /// A zero divisor yields `Float(0.0)` instead of the reference's `NaN`.
    pub fn mod_numeric(&self, other: &Self) -> Self {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => {
                if *b == 0 {
                    Value::Float(0.0)
                } else {
                    Value::Int(a.rem_euclid(*b))
                }
            }
            (Value::Rational(a), Value::Rational(b)) => {
                if b.is_zero() {
                    Value::Float(0.0)
                } else {
                    let q = (*a / *b).floor();
                    Value::Rational(*a - *b * q)
                }
            }
            _ => match (self.as_f64(), other.as_f64()) {
                (Some(a), Some(b)) => {
                    if b == 0.0 || !b.is_finite() {
                        Value::Float(0.0)
                    } else {
                        Value::Float(rem_euclid_f64(a, b))
                    }
                }
                _ => self.clone(),
            },
        }
    }

    /// Exponentiation (`pow`): integer `Int^Int` with a non-negative exponent
    /// stays integral when it fits; everything else goes through [`pow_f64`].
    pub fn pow_numeric(&self, other: &Self) -> Self {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) if *b >= 0 => {
                if let Ok(exp) = u32::try_from(*b)
                    && let Some(v) = a.checked_pow(exp)
                {
                    return Value::Int(v);
                }
                Value::Float(pow_f64(*a as f64, *b as f64))
            }
            _ => match (self.as_f64(), other.as_f64()) {
                (Some(a), Some(b)) => Value::Float(pow_f64(a, b)),
                _ => self.clone(),
            },
        }
    }

    /// Bitwise `and`/`or`/`xor` and shifts (`band`, `bor`, `bxor`, `blshift`,
    /// `brshift` in the reference): operands coerce through `as_i64`
    /// (truncating floats, bools as 0/1); non-numeric operands pass `self`
    /// through unchanged. Shift amounts wrap modulo 64.
    pub fn band_numeric(&self, other: &Self) -> Self {
        match (self.as_i64(), other.as_i64()) {
            (Some(a), Some(b)) => Value::Int(a & b),
            _ => self.clone(),
        }
    }

    /// Bitwise `or` (`bor`); see [`Value::band_numeric`] for coercion rules.
    pub fn bor_numeric(&self, other: &Self) -> Self {
        match (self.as_i64(), other.as_i64()) {
            (Some(a), Some(b)) => Value::Int(a | b),
            _ => self.clone(),
        }
    }

    /// Bitwise `xor` (`bxor`); see [`Value::band_numeric`] for coercion rules.
    pub fn bxor_numeric(&self, other: &Self) -> Self {
        match (self.as_i64(), other.as_i64()) {
            (Some(a), Some(b)) => Value::Int(a ^ b),
            _ => self.clone(),
        }
    }

    /// Bitwise left shift (`blshift`); the shift amount wraps modulo 64.
    pub fn blshift_numeric(&self, other: &Self) -> Self {
        match (self.as_i64(), other.as_i64()) {
            (Some(a), Some(b)) => Value::Int(a.wrapping_shl(b.rem_euclid(64) as u32)),
            _ => self.clone(),
        }
    }

    /// Bitwise arithmetic right shift (`brshift`); amount wraps modulo 64.
    pub fn brshift_numeric(&self, other: &Self) -> Self {
        match (self.as_i64(), other.as_i64()) {
            (Some(a), Some(b)) => Value::Int(a.wrapping_shr(b.rem_euclid(64) as u32)),
            _ => self.clone(),
        }
    }

    /// Clamps a numeric value between `min` and `max` (inclusive). When all
    /// three values are `Int`, the result stays `Int`; otherwise `Float`.
    /// Non-numeric values pass through unchanged; inverted bounds clamp to `min`.
    pub fn clamp_numeric(&self, min: &Self, max: &Self) -> Self {
        match (self.as_f64(), min.as_f64(), max.as_f64()) {
            (Some(v), Some(lo), Some(hi)) => {
                let clamped = clamp_f64(v, lo, hi);
                match (self, min, max) {
                    (Value::Int(_), Value::Int(_), Value::Int(_)) => Value::Int(clamped as i64),
                    _ => Value::Float(clamped),
                }
            }
            _ => self.clone(),
        }
    }

    /// `true` when the value parses as a note name (`isNote` in the reference:
    /// letter `a`–`g`, accidentals `#bsf`, optional `-octave`/octave). `Note`
    /// values and parseable `String`s qualify; numbers do not.
    pub fn is_note(&self) -> bool {
        match self {
            Value::Note(NoteValue::Name(s)) => is_note_with_octave_str(s) || is_note_str(s),
            Value::String(s) => is_note_with_octave_str(s) || is_note_str(s),
            _ => false,
        }
    }

    /// `true` when the value is a note name carrying an explicit octave digit
    /// run (the stricter reference regex `isNoteWithOctave` actually requires
    /// digits to be present to distinguish it from [`Value::is_note`]).
    pub fn is_note_with_octave(&self) -> bool {
        match self {
            Value::Note(NoteValue::Name(s)) | Value::String(s) => {
                let t = s.trim();
                let has_digit = t.chars().any(|c| c.is_ascii_digit());
                has_digit && is_note_str(t)
            }
            _ => false,
        }
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::Int(v)
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Float(v)
    }
}

impl From<Time> for Value {
    fn from(v: Time) -> Self {
        Value::Rational(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::String(v.to_string())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::String(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}

/// Deterministic ordered map of control parameter names to `Value`s.
pub type ControlMap = BTreeMap<String, Value>;

/// Execution context passed through `Pattern::query` (`PP-04`).
#[derive(Debug, Clone, PartialEq)]
pub struct QueryContext {
    /// TimeSpan after pattern-local time transformations (`fast`, `slow`, `rev`, `late`).
    pub local_span: TimeSpan,
    /// Unwarped global scheduler cycle TimeSpan for hardware CC / slider / Link synchronization.
    pub global_span: TimeSpan,
    /// Deterministic PRNG seed for reproducible randomness and offline bounces.
    pub session_seed: u64,
    /// Stream slot index (`0..64`) for voice-continuation & state checkpoint lookup.
    pub stream_slot: u16,
    /// Performance FILL latch state (`@fill` / `@!fill` in `CK-01`).
    pub fill_active: bool,
}

impl QueryContext {
    /// Creates a default `QueryContext` where `local_span` and `global_span` start identical.
    #[inline]
    pub fn new(span: TimeSpan) -> Self {
        Self {
            local_span: span,
            global_span: span,
            session_seed: 0,
            stream_slot: 0,
            fill_active: false,
        }
    }
}

/// Query context passed into every `Pattern::query` invocation.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub span: TimeSpan,
    pub controls: ControlMap,
    pub query_context: QueryContext,
}

impl State {
    /// Constructs a `State` for `span` with empty controls and unwarped `global_span = span`.
    #[inline]
    pub fn new(span: TimeSpan) -> Self {
        Self {
            span,
            controls: ControlMap::new(),
            query_context: QueryContext::new(span),
        }
    }

    /// Updates the local query `span` (`local_span`) while preserving `query_context.global_span` (`PP-04`).
    #[inline]
    pub fn with_span(&self, span: TimeSpan) -> Self {
        let mut ctx = self.query_context.clone();
        ctx.local_span = span;
        Self {
            span,
            controls: self.controls.clone(),
            query_context: ctx,
        }
    }

    /// Replaces `controls`.
    #[inline]
    pub fn with_controls(&self, controls: ControlMap) -> Self {
        Self {
            span: self.span,
            controls,
            query_context: self.query_context.clone(),
        }
    }

    /// Replaces `query_context`.
    #[inline]
    pub fn with_query_context(&self, query_context: QueryContext) -> Self {
        Self {
            span: query_context.local_span,
            controls: self.controls.clone(),
            query_context,
        }
    }
}

/// Pitch glide curve shape (`PP-03`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlideCurve {
    Linear,
    Exponential,
    EqualPowerScurve,
}

/// Legato portamento specification (`PP-03`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegatoGlideSpec {
    pub duration_cycles: Rational64,
    pub curve: GlideCurve,
    pub legato_tie: bool,
}

// ---------------------------------------------------------------------------
// Scalar numeric helpers, list utilities, control-map transforms, and
// base64 codecs (Strudel `util.mjs` / `value.mjs` scalar surface).
// ---------------------------------------------------------------------------

/// Clamps `x` into `[min, max]`; inverted bounds (`min > max`) yield `min`.
#[inline]
pub fn clamp_f64(x: f64, min: f64, max: f64) -> f64 {
    if min > max {
        return min;
    }
    if x < min {
        min
    } else if x > max {
        max
    } else {
        x
    }
}

/// Floor toward `-∞` without `std` (`f64::floor` is std-only, unavailable in
/// `no_std`): truncating cast plus one step down when the truncated value
/// overshoots. Non-finite input and magnitudes at/above $2^{63}$ (already
/// integral) pass through unchanged.
#[inline]
pub fn floor_f64(x: f64) -> f64 {
    if x.is_finite() && x.abs() < 9223372036854775808.0 {
        let t = x as i64 as f64;
        if t > x { t - 1.0 } else { t }
    } else {
        x
    }
}

/// Ceiling toward `+∞` without `std`; see [`floor_f64`].
#[inline]
pub fn ceil_f64(x: f64) -> f64 {
    -floor_f64(-x)
}

/// Round half away from zero without `std` (Rust `f64::round` semantics).
#[inline]
pub fn round_away_f64(x: f64) -> f64 {
    if x >= 0.0 {
        floor_f64(x + 0.5)
    } else {
        ceil_f64(x - 0.5)
    }
}

/// Euclidean remainder without `std` (identical to `f64::rem_euclid`:
/// `a % b`, lifted by `|b|` when negative); `NaN` when `b == 0.0`.
#[inline]
pub fn rem_euclid_f64(a: f64, b: f64) -> f64 {
    let r = a % b;
    if r < 0.0 { r + b.abs() } else { r }
}

/// Truncation toward zero without `std` (`f64::trunc` is std-only);
/// non-finite input and magnitudes at/above $2^{63}$ pass through.
#[inline]
pub fn trunc_f64(x: f64) -> f64 {
    if x.is_finite() && x.abs() < 9223372036854775808.0 {
        x as i64 as f64
    } else {
        x
    }
}

/// Fractional part without `std` (`x - trunc(x)`; `f64::fract` semantics,
/// so infinities and `NaN` yield `NaN`).
#[inline]
pub fn fract_f64(x: f64) -> f64 {
    x - trunc_f64(x)
}

/// Square root without `std` (`f64::sqrt` is std-only): `exp2(log2(x) / 2)`
/// plus two Newton refinements, which lands exact results for perfect
/// squares. Negative/`NaN` input is `NaN`; `0` and `+∞` pass through.
#[inline]
pub fn sqrt_f64(x: f64) -> f64 {
    if x > 0.0 && x.is_finite() {
        let y0 = exp2_f64(log2_f64(x) * 0.5);
        let y1 = (y0 + x / y0) * 0.5;
        (y1 + x / y1) * 0.5
    } else if x < 0.0 || x.is_nan() {
        f64::NAN
    } else {
        x
    }
}

/// Power without `std` (`f64::powf` is std-only): exact repeated squaring
/// for integer exponents, `exp2(exp * log2(base))` otherwise. Mirrors
/// `powf` edges: `x^0 == 1` (even `0^0`), `1^NaN == 1`, `0^negative == +∞`,
/// negative base with non-integer exponent is `NaN`.
pub fn pow_f64(base: f64, exp: f64) -> f64 {
    if exp == 0.0 || base == 1.0 {
        return 1.0;
    }
    if base == 0.0 {
        return if exp > 0.0 { 0.0 } else { f64::INFINITY };
    }
    if base < 0.0 {
        if floor_f64(exp) != exp {
            return f64::NAN;
        }
        let magnitude = pow_pos_f64(-base, exp);
        if (exp % 2.0).abs() == 1.0 {
            -magnitude
        } else {
            magnitude
        }
    } else {
        pow_pos_f64(base, exp)
    }
}

/// Positive-base power core for [`pow_f64`]: repeated squaring for integer
/// exponents in `u32` range, the `exp2`/`log2` path otherwise.
fn pow_pos_f64(base: f64, exp: f64) -> f64 {
    if floor_f64(exp) == exp && exp.abs() < 4294967296.0 {
        let mut e = exp.abs() as u32;
        let mut result = 1.0;
        let mut b = base;
        while e > 0 {
            if e & 1 == 1 {
                result *= b;
            }
            e >>= 1;
            if e > 0 {
                b *= b;
            }
        }
        if exp < 0.0 { 1.0 / result } else { result }
    } else {
        exp2_f64(exp * log2_f64(base))
    }
}

/// Greatest common divisor of two integers (signs ignored); `gcd_i64(0, 0) == 0`.
pub fn gcd_i64(a: i64, b: i64) -> i64 {
    let mut x = a.unsigned_abs();
    let mut y = b.unsigned_abs();
    while y != 0 {
        let t = y;
        y = x % y;
        x = t;
    }
    x as i64
}

/// Least common multiple of two integers; `0` when either operand is `0`.
/// Saturates to `i64::MAX` on overflow (computed in `i128` first).
pub fn lcm_i64(a: i64, b: i64) -> i64 {
    if a == 0 || b == 0 {
        return 0;
    }
    let g = gcd_i64(a, b) as i128;
    let l = (a as i128 / g * b as i128).abs();
    if l > i64::MAX as i128 {
        i64::MAX
    } else {
        l as i64
    }
}

/// Mean of a slice of numbers (`averageArray`); empty input yields `0.0`
/// (the JavaScript original throws on an empty reduce — SilverWave is total).
pub fn average_array(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.iter().sum::<f64>() / xs.len() as f64
}

/// Mean of the numeric entries of a value slice; non-numeric entries are
/// skipped and an all-non-numeric/empty slice yields `0.0`.
pub fn average_values(xs: &[Value]) -> f64 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for v in xs {
        if let Some(n) = v.as_f64() {
            sum += n;
            count += 1;
        }
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

/// Replaces `NaN` with `fallback` (`nanFallback`); infinities pass through.
#[inline]
pub fn nan_fallback_f64(x: f64, fallback: f64) -> f64 {
    if x.is_nan() { fallback } else { x }
}

/// Replaces a non-numeric / `NaN`float value with `fallback` (`nanFallback`
/// over `Value`): `Float(NaN)` and non-numeric values become `fallback.clone()`.
pub fn nan_fallback_value(v: &Value, fallback: &Value) -> Value {
    match v {
        Value::Float(f) if f.is_nan() => fallback.clone(),
        _ if v.as_f64().is_none() => fallback.clone(),
        _ => v.clone(),
    }
}

/// JavaScript `Math.round` semantics: halves round toward `+∞`
/// (`js_round(-1.5) == -1.0`), unlike Rust's round-half-away-from-zero.
#[inline]
pub fn js_round(x: f64) -> f64 {
    floor_f64(x + 0.5)
}

/// Reference `isNote`: `^[a-gA-G][#bsf]*-?[0-9]*$` (octave optional).
pub fn is_note_str(name: &str) -> bool {
    let t = name.trim();
    let mut chars = t.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() && ('a'..='g').contains(&c.to_ascii_lowercase()) => {}
        _ => return false,
    }
    let mut rest = chars.as_str();
    while let Some(c) = rest.chars().next() {
        if matches!(c, '#' | 'b' | 's' | 'f' | 'B' | 'S' | 'F') {
            rest = &rest[c.len_utf8()..];
        } else {
            break;
        }
    }
    if let Some(stripped) = rest.strip_prefix('-') {
        rest = stripped;
    }
    rest.chars().all(|c| c.is_ascii_digit())
}

/// Reference `isNoteWithOctave`: `^[a-gA-G][#bsf]*[0-9]*$` in the source
/// (which, like `isNote`, permits an empty octave run — kept faithful here;
/// [`Value::is_note_with_octave`] is the strict digits-present predicate).
pub fn is_note_with_octave_str(name: &str) -> bool {
    let t = name.trim();
    let mut chars = t.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() && ('a'..='g').contains(&c.to_ascii_lowercase()) => {}
        _ => return false,
    }
    let rest = chars.as_str();
    let digit_start = rest
        .char_indices()
        .find(|(_, c)| !matches!(c, '#' | 'b' | 's' | 'f' | 'B' | 'S' | 'F'))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    rest[digit_start..].chars().all(|c| c.is_ascii_digit())
}

/// `true` for rational (fraction) values — the analogue of the reference's
/// `isFraction(x) = x instanceof Fraction` for SilverWave `Time` values.
#[inline]
pub fn is_fraction_value(v: &Value) -> bool {
    matches!(v, Value::Rational(_))
}

/// Parses a numeral (`parseNumeral`): a decimal number, or a note name
/// converted to MIDI under the SuperDough profile (`c4 == 60`). `None` when
/// neither parses (the reference throws; SilverWave returns `Option`).
pub fn parse_numeral_str(s: &str) -> Option<f64> {
    let t = s.trim();
    if let Ok(n) = t.parse::<f64>()
        && (n.is_finite() || t.eq_ignore_ascii_case("inf") || t.eq_ignore_ascii_case("-inf"))
    {
        return Some(n);
    }
    NoteValue::Name(t.to_string()).to_midi(EngineCompatibilityProfile::SuperDoughC4)
}

/// [`parse_numeral_str`] over a `Value`: numerics via `as_f64` (note names
/// included), strings via [`parse_numeral_str`], everything else `None`.
pub fn parse_numeral_value(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => parse_numeral_str(s),
        other => other.as_f64(),
    }
}

/// Inclusive integer range `[min, max]` (`listRange`); empty when `max < min`.
pub fn list_range(min: i64, max: i64) -> Vec<i64> {
    if max < min {
        return Vec::new();
    }
    (min..=max).collect()
}

/// Consecutive pairs of a slice (`pairs`): `pairs([1,2,3]) == [(1,2),(2,3)]`.
pub fn pairs_list<T: Clone>(xs: &[T]) -> Vec<(T, T)> {
    xs.windows(2)
        .map(|w| (w[0].clone(), w[1].clone()))
        .collect()
}

/// Splits a slice at `index` (`splitAt`): `(xs[..index], xs[index..])`,
/// with `index` clamped to `xs.len()`.
pub fn split_at_list<T: Clone>(index: usize, xs: &[T]) -> (Vec<T>, Vec<T>) {
    let idx = index.min(xs.len());
    (xs[..idx].to_vec(), xs[idx..].to_vec())
}

/// Splits a list-valued `Value` at `index` into two list values. Non-list
/// values yield `(Null, self.clone())` (documented total-function choice).
pub fn split_at_value(index: usize, v: &Value) -> (Value, Value) {
    match v {
        Value::List(items) => {
            let (a, b) = split_at_list(index, items);
            (Value::List(a), Value::List(b))
        }
        _ => (Value::Null, v.clone()),
    }
}

/// Order-preserving deduplication (`uniq`).
pub fn uniq_vec<T: Clone + PartialEq>(xs: &[T]) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for x in xs {
        if !out.contains(x) {
            out.push(x.clone());
        }
    }
    out
}

/// Sorted deduplication (`uniqsort`) for ordered values.
pub fn uniq_sort_vec<T: Clone + Ord>(xs: &[T]) -> Vec<T> {
    let mut sorted: Vec<T> = xs.to_vec();
    sorted.sort();
    uniq_vec(&sorted)
}

/// Reverse-sorted deduplication (`uniqsortr`): the `r` spelling sorts
/// descending for `Ord` values (the reference sorts objects by their
/// `compare` method; for primitives reversed order is the useful reading).
pub fn uniq_sort_r_vec<T: Clone + Ord>(xs: &[T]) -> Vec<T> {
    let mut sorted: Vec<T> = xs.to_vec();
    sorted.sort_by(|a, b| b.cmp(a));
    uniq_vec(&sorted)
}

/// Maps `f(key, value) -> value` over every entry of a control map
/// (`objectMap` over objects).
pub fn object_map<F>(map: &ControlMap, f: F) -> ControlMap
where
    F: Fn(&str, &Value) -> Value,
{
    map.iter().map(|(k, v)| (k.clone(), f(k, v))).collect()
}

/// Merges two control maps, applying `f(a_value, b_value)` to keys present in
/// both (`unionWithObj`): result is `a` overridden by `b`, with common keys
/// replaced by the combiner. Key order follows the `BTreeMap`.
pub fn union_with_obj<F>(a: &ControlMap, b: &ControlMap, f: F) -> ControlMap
where
    F: Fn(&Value, &Value) -> Value,
{
    let mut out = a.clone();
    for (k, vb) in b {
        let merged = match out.get(k) {
            Some(va) => f(va, vb),
            None => vb.clone(),
        };
        out.insert(k.clone(), merged);
    }
    out
}

// --- Base64 codecs (`unicodeToBase64` / `base64ToUnicode` / URL hashes) ---

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Encodes text as standard-alphabet Base64 (with padding) over its UTF-8
/// bytes — the reference's `unicodeToBase64` (a `btoa`-safe UTF-8 encode).
pub fn unicode_to_base64(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(B64_ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64_ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Decodes standard Base64 back to UTF-8 text (`base64ToUnicode`). Missing
/// padding is tolerated (input is padded to a multiple of four); invalid
/// characters, bad padding placement, or invalid UTF-8 yield `None`.
pub fn base64_to_unicode(input: &str) -> Option<String> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() {
        return Some(String::new());
    }
    let pad_at = cleaned.iter().position(|&b| b == b'=');
    if let Some(p) = pad_at
        && (cleaned[p..].iter().any(|&b| b != b'=') || cleaned.len() - p > 2)
    {
        return None;
    }
    let data_len = pad_at.unwrap_or(cleaned.len());
    if data_len % 4 == 1 {
        return None;
    }
    let mut padded = cleaned[..data_len].to_vec();
    while !padded.len().is_multiple_of(4) {
        padded.push(b'=');
    }
    let mut bytes: Vec<u8> = Vec::with_capacity(padded.len() / 4 * 3);
    for chunk in padded.chunks(4) {
        let mut vals = [0u32; 4];
        let mut pads = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                pads += 1;
                vals[i] = 0;
            } else {
                vals[i] = b64_value(b)? as u32;
            }
        }
        let n = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        bytes.push((n >> 16) as u8);
        if pads < 2 {
            bytes.push((n >> 8) as u8);
        }
        if pads < 1 {
            bytes.push(n as u8);
        }
    }
    core::str::from_utf8(&bytes).ok().map(ToString::to_string)
}

fn percent_encode(s: &str) -> String {
    // `encodeURIComponent` leaves `A-Za-z0-9 - _ . ! ~ * ' ( )` untouched.
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&alloc::format!("%{:02X}", b));
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    _ => None,
                }
            };
            out.push((hex(bytes[i + 1])? << 4) | hex(bytes[i + 2])?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    core::str::from_utf8(&out).ok().map(ToString::to_string)
}

/// Converts unicode text into a URL-hash-safe string (`code2hash`):
/// percent-encoded Base64 of the UTF-8 bytes.
pub fn code2hash(code: &str) -> String {
    percent_encode(&unicode_to_base64(code))
}

/// Inverse of [`code2hash`] (`hash2code`); `None` on malformed input.
pub fn hash2code(hash: &str) -> Option<String> {
    let decoded = percent_decode(hash)?;
    base64_to_unicode(&decoded)
}
