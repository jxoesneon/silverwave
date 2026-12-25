//! Tonal scales, Unified Superset Chord & Voicing Dictionary (`PP-11` supporting `ireal`,
//! standard, and TidalCycles chord symbols plus inline `@dict` voicing tags), and
//! Microtonal Scala (`.scl` / `.kbm`) tuning engine (`ScalaTuning`).

use crate::algebra::{PatternFunctor, PatternMonad, lift_a2_both, lift_a2_left};
use crate::pattern::Pattern;
use crate::rational::{Time, TimeExt};
use crate::signals::{ln_f64, time_to_rand_seeded};
use crate::span::{Context, Hap, TimeSpan};
use crate::value::{
    ControlMap, EngineCompatibilityProfile, NoteValue, State, Value, exp2_f64, is_note_str,
    is_note_with_octave_str, js_round,
};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// Returns the semitone intervals for a named scale (Tonal.js + TidalCycles dictionary parity).
pub fn scale_intervals(scale_type: &str) -> &'static [i32] {
    match scale_type.trim().to_ascii_lowercase().as_str() {
        "major" | "ionian" => &[0, 2, 4, 5, 7, 9, 11],
        "minor" | "aeolian" | "natural:minor" => &[0, 2, 3, 5, 7, 8, 10],
        "dorian" => &[0, 2, 3, 5, 7, 9, 10],
        "phrygian" => &[0, 1, 3, 5, 7, 8, 10],
        "lydian" => &[0, 2, 4, 6, 7, 9, 11],
        "mixolydian" => &[0, 2, 4, 5, 7, 9, 10],
        "locrian" => &[0, 1, 3, 5, 6, 8, 10],
        "harmonic:minor" | "harmonicminor" => &[0, 2, 3, 5, 7, 8, 11],
        "melodic:minor" | "melodicminor" => &[0, 2, 3, 5, 7, 9, 11],
        "major:pentatonic" | "pentatonic" | "majpent" => &[0, 2, 4, 7, 9],
        "minor:pentatonic" | "minpent" => &[0, 3, 5, 7, 10],
        "blues" => &[0, 3, 5, 6, 7, 10],
        "whole:tone" | "wholetone" => &[0, 2, 4, 6, 8, 10],
        "diminished" | "octatonic" => &[0, 2, 3, 5, 6, 8, 9, 11],
        "augmented" => &[0, 3, 4, 7, 8, 11],
        "bebop" => &[0, 2, 4, 5, 7, 9, 10, 11],
        "hirajoshi" => &[0, 2, 3, 7, 8],
        "iwato" => &[0, 1, 5, 6, 10],
        "kumoi" => &[0, 2, 3, 7, 9],
        "pelog" => &[0, 1, 3, 7, 8],
        "prometheus" => &[0, 2, 4, 6, 9, 10],
        "enigmatic" => &[0, 1, 4, 6, 8, 10, 11],
        "phrygian:dominant" | "spanish" => &[0, 1, 4, 5, 7, 8, 10],
        "chromatic" => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        _ => &[0, 2, 4, 5, 7, 9, 11],
    }
}

/// Parses a scale descriptor like `"C:major"`, `"A2:minor:pentatonic"`, or `"D:dorian"` into
/// `(root_midi, scale_intervals)`.
pub fn parse_scale_descriptor(desc: &str) -> (i32, &'static [i32]) {
    let trimmed = desc.trim();
    if let Some((root_part, mode_part)) = trimmed.split_once(':') {
        let (pc, oct) = NoteValue::parse_pitch_name(root_part).unwrap_or((0, 4));
        let root_midi = 12 * (oct + 1) + pc;
        (root_midi, scale_intervals(mode_part))
    } else {
        (60, scale_intervals(trimmed))
    }
}

/// Resolves an integer scale `degree` (including negative degrees and multi-octave wrapping)
/// to a MIDI note number.
pub fn resolve_scale_degree(root_midi: i32, intervals: &[i32], degree: i64) -> f64 {
    let len = intervals.len() as i64;
    let oct_shift = degree.div_euclid(len) as i32;
    let idx = degree.rem_euclid(len) as usize;
    (root_midi + oct_shift * 12 + intervals[idx]) as f64
}

/// Parsed chord representation from the Unified Superset Chord & Voicing Parser (`PP-11`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedChord {
    pub root_semitone: i32,
    pub root_octave: i32,
    pub quality: String,
    pub intervals: Vec<i32>,
    pub inline_dict: Option<String>,
}

/// Unified Superset Chord & Voicing Parser (`PP-11`):
/// Simultaneously parses `ireal` (`C^7`, `Co7`, `C-7`, `C7b9`, `Ch7`),
/// standard music theory (`Cmaj7`, `Cdim`, `Cdim7`, `Cm7b5`, `Caug`, `Csus4`),
/// and TidalCycles symbols (`c'maj7`, `gm13`, `a7s5`, `dm9`), plus optional inline `@dict` suffix tags
/// (e.g. `"Cmaj7@lefthand"`, `"Dm9@ireal"`, `"G13@drop2"`, `"C6@triad"`).
pub fn parse_chord_symbol(symbol: &str) -> Option<ParsedChord> {
    let s = symbol.trim();
    if s.is_empty() {
        return None;
    }
    let (chord_body, inline_dict) = if let Some((b, d)) = s.split_once('@') {
        (b.trim(), Some(d.trim().to_ascii_lowercase()))
    } else {
        (s, None)
    };

    let mut chars = chord_body.chars().peekable();
    let root_base = match chars.next()?.to_ascii_lowercase() {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    };

    let mut acc = 0i32;
    while let Some(&c) = chars.peek() {
        match c {
            '#' | 's' => {
                // Only treat 's' as sharp if not the start of "sus"
                let rem: String = chars.clone().collect();
                if rem.to_ascii_lowercase().starts_with("sus") {
                    break;
                }
                acc += 1;
                chars.next();
            }
            'b' | 'f' => {
                acc -= 1;
                chars.next();
            }
            _ => break,
        }
    }

    let raw_qual: String = chars.collect();
    // Strip Tidal single-quote separator (`c'maj7` -> `maj7`)
    let qual = raw_qual.trim_start_matches('\'').trim();

    let intervals = match qual {
        "" | "M" | "maj" | "^" => vec![0, 4, 7],
        "m" | "min" | "-" => vec![0, 3, 7],
        "dim" | "o" | "0" => vec![0, 3, 6],
        "dim7" | "o7" => vec![0, 3, 6, 9],
        "m7b5" | "h7" | "h" | "-7b5" => vec![0, 3, 6, 10],
        "aug" | "+" | "s5" | "#5" => vec![0, 4, 8],
        "sus2" => vec![0, 2, 7],
        "sus4" | "sus" => vec![0, 5, 7],
        "6" | "M6" | "maj6" => vec![0, 4, 7, 9],
        "m6" | "min6" | "-6" => vec![0, 3, 7, 9],
        "7" | "dom7" => vec![0, 4, 7, 10],
        "maj7" | "^7" | "M7" => vec![0, 4, 7, 11],
        "m7" | "min7" | "-7" => vec![0, 3, 7, 10],
        "mMaj7" | "-^7" | "minMaj7" => vec![0, 3, 7, 11],
        "7s5" | "7#5" | "+7" | "aug7" => vec![0, 4, 8, 10],
        "7b5" => vec![0, 4, 6, 10],
        "7b9" => vec![0, 4, 7, 10, 13],
        "7#9" | "7s9" => vec![0, 4, 7, 10, 15],
        "9" | "dom9" => vec![0, 4, 7, 10, 14],
        "maj9" | "^9" | "M9" => vec![0, 4, 7, 11, 14],
        "m9" | "min9" | "-9" => vec![0, 3, 7, 10, 14],
        "11" => vec![0, 4, 7, 10, 14, 17],
        "m11" | "min11" | "-11" => vec![0, 3, 7, 10, 14, 17],
        "13" => vec![0, 4, 7, 10, 14, 21],
        "m13" | "min13" | "-13" => vec![0, 3, 7, 10, 14, 21],
        "maj13" | "^13" => vec![0, 4, 7, 11, 14, 21],
        _ => vec![0, 4, 7],
    };

    let final_intervals = match inline_dict.as_deref() {
        Some("triad" | "triads") => intervals.into_iter().take(3).collect(),
        Some("guidetones") => {
            if intervals.len() >= 4 {
                vec![intervals[1], intervals[3]]
            } else {
                intervals
            }
        }
        Some("lefthand") => {
            if intervals.len() >= 4 {
                vec![intervals[1], intervals[2], intervals[3], 14]
            } else {
                intervals
            }
        }
        Some("drop2") => {
            if intervals.len() >= 4 {
                let mut d = intervals.clone();
                let idx = d.len() - 2;
                d[idx] -= 12;
                d.sort();
                d
            } else {
                intervals
            }
        }
        _ => intervals,
    };

    Some(ParsedChord {
        root_semitone: (root_base + acc).rem_euclid(12),
        root_octave: 4,
        quality: qual.to_string(),
        intervals: final_intervals,
        inline_dict,
    })
}

/// Tonal scale/chord/voicing operations on note/degree/symbol patterns.
pub trait TonalExt {
    /// Maps integer scale degrees (or note offsets) through a named scale.
    fn scale(&self, scale_name: &Pattern<String>) -> Pattern<Value>;

    /// Transposes note values by `steps` semitones or scale steps.
    fn scale_transpose(&self, steps: &Pattern<i64>) -> Pattern<Value>;

    /// Chromatic transposition by `semitones`.
    fn transpose(&self, semitones: &Pattern<f64>) -> Pattern<Value>;

    /// Parses chord symbols into chordal `Value::List` pitch sets (`chord`).
    fn chord(&self, chord_pat: &Pattern<String>) -> Pattern<Value>;

    /// Expands chord symbols into voice-led voicings (`voicing`).
    fn voicing(&self) -> Pattern<Value>;

    /// Sets the voicing dictionary used by `voicing()`.
    fn dict(&self, dictionary: &Pattern<String>) -> Pattern<Value>;

    /// Extracts the root note of each chord in a chord pattern (`rootNotes`).
    fn root_notes(&self, octave: i32) -> Pattern<Value>;

    /// Anchors voicing register around a target pitch (`anchor`).
    fn anchor(&self, pitch: &Pattern<String>) -> Pattern<Value>;
}

impl TonalExt for Pattern<Value> {
    fn scale(&self, scale_name: &Pattern<String>) -> Pattern<Value> {
        lift_a2_left(self, scale_name, |val, sname| {
            let (root_midi, intervals) = parse_scale_descriptor(sname);
            let deg = val.as_i64().unwrap_or(0);
            let midi = resolve_scale_degree(root_midi, intervals, deg);
            Value::Note(NoteValue::Midi(midi))
        })
    }

    fn scale_transpose(&self, steps: &Pattern<i64>) -> Pattern<Value> {
        lift_a2_left(self, steps, |val, &st| {
            let base = val.as_f64().unwrap_or(60.0);
            Value::Note(NoteValue::Midi(base + (st as f64)))
        })
    }

    fn transpose(&self, semitones: &Pattern<f64>) -> Pattern<Value> {
        lift_a2_left(self, semitones, |val, &semi| {
            let base = val.as_f64().unwrap_or(60.0);
            Value::Note(NoteValue::Midi(base + semi))
        })
    }

    fn chord(&self, chord_pat: &Pattern<String>) -> Pattern<Value> {
        lift_a2_left(self, chord_pat, |_val, sym| {
            if let Some(parsed) = parse_chord_symbol(sym) {
                let root_midi = 12 * (parsed.root_octave + 1) + parsed.root_semitone;
                let notes = parsed
                    .intervals
                    .into_iter()
                    .map(|iv| Value::Note(NoteValue::Midi((root_midi + iv) as f64)))
                    .collect();
                Value::List(notes)
            } else {
                Value::Null
            }
        })
    }

    fn voicing(&self) -> Pattern<Value> {
        self.fmap(|val| match val {
            Value::String(sym) => {
                if let Some(parsed) = parse_chord_symbol(sym) {
                    let root_midi = 12 * (parsed.root_octave + 1) + parsed.root_semitone;
                    let notes = parsed
                        .intervals
                        .into_iter()
                        .map(|iv| Value::Note(NoteValue::Midi((root_midi + iv) as f64)))
                        .collect();
                    Value::List(notes)
                } else {
                    val.clone()
                }
            }
            _ => val.clone(),
        })
    }

    fn dict(&self, dictionary: &Pattern<String>) -> Pattern<Value> {
        lift_a2_left(self, dictionary, |val, dname| match val {
            Value::String(sym) => {
                let tagged = if sym.contains('@') {
                    sym.clone()
                } else {
                    alloc::format!("{}@{}", sym, dname)
                };
                if let Some(parsed) = parse_chord_symbol(&tagged) {
                    let root_midi = 12 * (parsed.root_octave + 1) + parsed.root_semitone;
                    let notes = parsed
                        .intervals
                        .into_iter()
                        .map(|iv| Value::Note(NoteValue::Midi((root_midi + iv) as f64)))
                        .collect();
                    Value::List(notes)
                } else {
                    Value::String(tagged)
                }
            }
            _ => val.clone(),
        })
    }

    fn root_notes(&self, octave: i32) -> Pattern<Value> {
        self.fmap(move |val| match val {
            Value::String(sym) => {
                if let Some(parsed) = parse_chord_symbol(sym) {
                    let midi = 12 * (octave + 1) + parsed.root_semitone;
                    Value::Note(NoteValue::Midi(midi as f64))
                } else {
                    val.clone()
                }
            }
            Value::List(items) => items.first().cloned().unwrap_or(Value::Null),
            _ => val.clone(),
        })
    }

    fn anchor(&self, pitch: &Pattern<String>) -> Pattern<Value> {
        lift_a2_left(self, pitch, |val, target_str| {
            let anchor_midi = NoteValue::Name(target_str.clone())
                .to_midi(EngineCompatibilityProfile::SuperDoughC4)
                .unwrap_or(60.0);
            match val {
                Value::List(notes) => {
                    let adjusted = notes
                        .iter()
                        .map(|n| {
                            let mut m = n.as_f64().unwrap_or(60.0);
                            while m > anchor_midi + 6.0 {
                                m -= 12.0;
                            }
                            while m < anchor_midi - 6.0 {
                                m += 12.0;
                            }
                            Value::Note(NoteValue::Midi(m))
                        })
                        .collect();
                    Value::List(adjusted)
                }
                _ => val.clone(),
            }
        })
    }
}

/// Patterned arpeggiator `arp_with` accepting a pattern of index-transform functions (`PP-06`, Tidal #620).
pub fn arp_with<F>(chord_list_pat: &Pattern<Value>, mode_pat: &Pattern<F>) -> Pattern<Value>
where
    F: Fn(&[Value]) -> Vec<Value> + Send + Sync + 'static,
{
    let combined = crate::algebra::lift_a2_both(chord_list_pat, mode_pat, |val, f| match val {
        Value::List(notes) => {
            let ordered = f(notes);
            crate::combinators::from_list(ordered)
        }
        other => crate::combinators::pure(other.clone()),
    });
    <Pattern<Value> as PatternMonad<Value>>::squeeze_join(&combined)
}

/// Sharp-spelled pitch-class names indexed by pitch class `0..12` (no octave).
const SHARP_PC_NAMES: [&str; 12] = [
    "c", "c#", "d", "d#", "e", "f", "f#", "g", "g#", "a", "a#", "b",
];

/// Converts a pitch name like `"c4"` or `"bb2"` to a MIDI note number
/// (`12 * (octave + 1) + pc`, with the octave defaulting to `4` when absent).
/// Returns `None` if `name` cannot be parsed as a pitch name.
pub fn note_to_midi(name: &str) -> Option<f64> {
    let (pc, octave) = NoteValue::parse_pitch_name(name)?;
    Some((12 * (octave + 1) + pc) as f64)
}

/// Converts a MIDI note number to a sharp-spelled pitch name like `"c4"` or `"c#4"`.
/// The nearest integer MIDI note is used (ties round away from zero); the octave
/// is `midi.div_euclid(12) - 1`, so negative MIDI values wrap correctly.
pub fn midi_to_note_name(midi: f64) -> String {
    let rounded = crate::value::round_away_f64(midi) as i32;
    let pc = rounded.rem_euclid(12) as usize;
    let octave = rounded.div_euclid(12) - 1;
    alloc::format!("{}{}", SHARP_PC_NAMES[pc], octave)
}

/// Returns the pitch class (`0..12`) of a pitch name like `"c#4"` or `"cb4"`.
/// Returns `None` if `name` cannot be parsed as a pitch name.
pub fn note_to_chroma(name: &str) -> Option<usize> {
    let (pc, _octave) = NoteValue::parse_pitch_name(name)?;
    Some(pc.rem_euclid(12) as usize)
}

/// Returns the pitch class (`0..12`) of a MIDI note number, using the nearest
/// integer MIDI note (ties round away from zero).
pub fn midi_to_chroma(midi: f64) -> usize {
    (crate::value::round_away_f64(midi) as i32).rem_euclid(12) as usize
}

/// Returns the sharp-spelled pitch-class name (no octave) for a pitch class,
/// wrapping `pc` into `0..12` first.
pub fn chroma_to_pc_name(pc: usize) -> String {
    SHARP_PC_NAMES[pc % 12].to_string()
}

/// Parses a pitch-class name like `"c#"`, `"eb"`, or `"f"` to a pitch class
/// (`0..12`). Any octave in `name` is ignored (the parser defaults to octave
/// `4` when none is present). Returns `None` if `name` cannot be parsed.
pub fn pc_name_to_pc(name: &str) -> Option<usize> {
    note_to_chroma(name)
}

/// Returns the pitch-class name (no octave, sharp spelling) of a pitch name
/// like `"c#4"`. Returns `None` if `name` cannot be parsed as a pitch name.
pub fn pitch_to_chroma(name: &str) -> Option<String> {
    note_to_chroma(name).map(chroma_to_pc_name)
}

/// Returns the sounding octave of a pitch name, adjusted for accidental
/// overflow past the written octave: `"b#3"` sounds as C4 (octave `4`) and
/// `"cb4"` sounds as B3 (octave `3`). Returns `None` if unparseable.
pub fn note_to_octave(name: &str) -> Option<i32> {
    let (pc, octave) = NoteValue::parse_pitch_name(name)?;
    Some(octave + pc.div_euclid(12))
}

/// Counts the accidental offset immediately following the note letter of
/// `name`: `'#'` or `'s'`/`'S'` count `+1` each, `'x'`/`'X'` (double sharp)
/// counts `+2`, and `'b'`/`'f'`/`'F'` count `-1` each. The run stops at the
/// first other character (typically a digit or `'-'`).
pub fn accidental_offset(name: &str) -> i32 {
    let mut chars = name.trim().chars();
    // Skip the note letter itself; only the accidental run counts.
    let _ = chars.next();
    let mut offset = 0i32;
    for c in chars {
        match c {
            '#' | 's' | 'S' => offset += 1,
            'x' | 'X' => offset += 2,
            'b' | 'f' | 'F' => offset -= 1,
            _ => break,
        }
    }
    offset
}

/// Rotates the pitch class of a pitch name by `semitones` (wrapping around the
/// octave) and returns the sharp-spelled pitch-class name (no octave).
/// Returns `None` if `name` cannot be parsed as a pitch name.
pub fn rotate_chroma(name: &str, semitones: i32) -> Option<String> {
    let pc = note_to_chroma(name)? as i32;
    Some(chroma_to_pc_name((pc + semitones).rem_euclid(12) as usize))
}

/// Converts a frequency in Hz to a MIDI note number
/// (`69 + 12 * log2(freq / 440)`). Returns [`f64::NAN`] for non-positive or
/// non-finite frequencies.
pub fn freq_to_midi(freq_hz: f64) -> f64 {
    if !freq_hz.is_finite() || freq_hz <= 0.0 {
        return f64::NAN;
    }
    69.0 + 12.0 * (ln_f64(freq_hz / 440.0) / core::f64::consts::LN_2)
}

/// Converts a MIDI note number to a frequency in Hz
/// (`440 * 2^((midi - 69) / 12)`).
pub fn midi_to_freq(midi: f64) -> f64 {
    440.0 * exp2_f64((midi - 69.0) / 12.0)
}

/// Resolves a scale `degree` in `scale_desc` (e.g. `"C:major"`) to semitones
/// relative to the scale root (the root itself is ignored). Negative degrees
/// wrap below the root.
pub fn scale_step_to_semitones(scale_desc: &str, degree: i64) -> f64 {
    let (_root_midi, intervals) = parse_scale_descriptor(scale_desc);
    resolve_scale_degree(0, intervals, degree)
}

/// Resolves a scale `degree` in `scale_desc` (e.g. `"C:major"`) to an
/// absolute MIDI note number. Negative degrees wrap below the scale root.
pub fn step_in_named_scale(scale_desc: &str, degree: i64) -> f64 {
    let (root_midi, intervals) = parse_scale_descriptor(scale_desc);
    resolve_scale_degree(root_midi, intervals, degree)
}

/// Returns the index of the value in `values` closest to `target` (the first
/// such index wins ties). An empty slice returns `0` rather than panicking.
pub fn nearest_number_index(values: &[f64], target: f64) -> usize {
    let mut best = 0usize;
    let mut best_dist = f64::INFINITY;
    for (idx, &value) in values.iter().enumerate() {
        let dist = (value - target).abs();
        if dist < best_dist {
            best_dist = dist;
            best = idx;
        }
    }
    best
}

/// Maps a lower-case solfege syllable (trimmed, case-insensitive) to its
/// natural pitch-class name: `do`->`"c"`, `re`->`"d"`, `mi`->`"e"`,
/// `fa`->`"f"`, `sol`/`so`->`"g"`, `la`->`"a"`, `ti`/`si`->`"b"`.
/// Returns `None` for any other input.
pub fn sol_to_note_name(sol: &str) -> Option<String> {
    match sol.trim().to_ascii_lowercase().as_str() {
        "do" => Some("c".to_string()),
        "re" => Some("d".to_string()),
        "mi" => Some("e".to_string()),
        "fa" => Some("f".to_string()),
        "sol" | "so" => Some("g".to_string()),
        "la" => Some("a".to_string()),
        "ti" | "si" => Some("b".to_string()),
        _ => None,
    }
}

/// Microtonal Scala (`.scl` / `.kbm`) & N-EDO tuning contract.
#[derive(Clone, Debug, PartialEq)]
pub struct ScalaTuning {
    pub description: String,
    pub pitches_cents: Vec<f64>,
    pub reference_midi: i32,
    pub reference_freq_hz: f64,
}

impl ScalaTuning {
    /// Parses standard Scala `.scl` and optional `.kbm` keyboard mapping text into a tuning table.
    pub fn from_scl_kbm(scl_text: &str, kbm_text: Option<&str>) -> Result<Self, String> {
        let mut non_comment_lines = scl_text
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('!'));

        let description = non_comment_lines
            .next()
            .ok_or_else(|| "missing Scala description line".to_string())?
            .to_string();

        let count_line = non_comment_lines
            .next()
            .filter(|l| !l.is_empty())
            .ok_or_else(|| "missing Scala note count line".to_string())?;
        let declared_count = count_line
            .split_whitespace()
            .next()
            .unwrap_or("0")
            .parse::<usize>()
            .map_err(|_| "invalid Scala note count".to_string())?;

        let mut pitches_cents = Vec::with_capacity(declared_count);
        for line in non_comment_lines {
            if line.is_empty() {
                continue;
            }
            let token = line.split_whitespace().next().unwrap_or("");
            if token.contains('.') {
                let cents = token
                    .parse::<f64>()
                    .map_err(|_| "invalid cents pitch value".to_string())?;
                pitches_cents.push(cents);
            } else if let Some((n_str, d_str)) = token.split_once('/') {
                let n = n_str
                    .parse::<f64>()
                    .map_err(|_| "invalid ratio numerator".to_string())?;
                let d = d_str
                    .parse::<f64>()
                    .map_err(|_| "invalid ratio denominator".to_string())?;
                if n <= 0.0 || d <= 0.0 {
                    return Err("Scala ratio must be positive".to_string());
                }
                let cents = 1200.0 * (ln_f64(n / d) / core::f64::consts::LN_2);
                pitches_cents.push(cents);
            } else {
                let ratio = token
                    .parse::<f64>()
                    .map_err(|_| "invalid integer ratio".to_string())?;
                if ratio <= 0.0 {
                    return Err("Scala integer ratio must be positive".to_string());
                }
                let cents = 1200.0 * (ln_f64(ratio) / core::f64::consts::LN_2);
                pitches_cents.push(cents);
            }
        }

        if pitches_cents.len() != declared_count {
            return Err("Scala pitch count mismatch".to_string());
        }

        let mut reference_midi = 69;
        let mut reference_freq_hz = 440.0;
        if let Some(kbm) = kbm_text {
            let kbm_vals: Vec<&str> = kbm
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('!'))
                .collect();
            if kbm_vals.len() >= 6 {
                if let Ok(rm) = kbm_vals[4]
                    .split_whitespace()
                    .next()
                    .unwrap_or("69")
                    .parse::<i32>()
                {
                    reference_midi = rm;
                }
                if let Ok(rf) = kbm_vals[5]
                    .split_whitespace()
                    .next()
                    .unwrap_or("440.0")
                    .parse::<f64>()
                    && rf > 0.0
                {
                    reference_freq_hz = rf;
                }
            }
        }

        Ok(Self {
            description,
            pitches_cents,
            reference_midi,
            reference_freq_hz,
        })
    }

    /// Constructs an `n`-division equal temperament of the `octave_ratio` (default `2.0`).
    pub fn edo(divisions: u32, octave_ratio: f64) -> Self {
        let divs = divisions.max(1);
        let period_cents = 1200.0 * (ln_f64(octave_ratio.max(1.0001)) / core::f64::consts::LN_2);
        let pitches_cents = (1..=divs)
            .map(|k| period_cents * (k as f64) / (divs as f64))
            .collect();
        Self {
            description: alloc::format!("{}-EDO", divs),
            pitches_cents,
            reference_midi: 69,
            reference_freq_hz: 440.0,
        }
    }

    /// Resolves scale step `degree` (relative to `reference_midi` / degree 0) to exact frequency in Hz.
    pub fn degree_to_freq_hz(&self, degree: f64) -> f64 {
        if self.pitches_cents.is_empty() {
            return self.reference_freq_hz;
        }
        let n = self.pitches_cents.len() as i64;
        let period_cents = *self.pitches_cents.last().unwrap_or(&1200.0);
        let int_deg = if degree >= 0.0 {
            degree as i64
        } else {
            let f = degree as i64;
            if (f as f64) == degree { f } else { f - 1 }
        };
        let frac = degree - (int_deg as f64);
        let periods = int_deg.div_euclid(n);
        let step_idx = int_deg.rem_euclid(n) as usize;
        let step_cents = if step_idx == 0 {
            0.0
        } else {
            self.pitches_cents[step_idx - 1]
        };
        let next_cents = self.pitches_cents[step_idx];
        let total_cents =
            (periods as f64) * period_cents + step_cents + frac * (next_cents - step_cents);
        self.reference_freq_hz * exp2_f64(total_cents / 1200.0)
    }
}

/// Splits a note name into `(pitch_class_letter, accidentals, octave)`
/// (`tokenizeNote`): `"c#4" -> ("c", "#", Some(4))`, `"eb" -> ("e", "b", None)`.
/// Non-notes yield `("", "", None)` (the reference returns an empty list).
pub fn tokenize_note(note: &str) -> (String, String, Option<i32>) {
    let t = note.trim();
    if !is_note_str(t) {
        return (String::new(), String::new(), None);
    }
    let mut chars = t.chars();
    let Some(pc) = chars.next() else {
        return (String::new(), String::new(), None);
    };
    let mut acc = String::new();
    let mut rest = chars.as_str();
    while let Some(c) = rest.chars().next() {
        if matches!(c, '#' | 'b' | 's' | 'f' | 'B' | 'S' | 'F') {
            acc.push(c);
            rest = &rest[c.len_utf8()..];
        } else {
            break;
        }
    }
    let octave = rest.parse::<i32>().ok();
    (pc.to_string(), acc, octave)
}

/// Reference `isNote` predicate over a name string.
pub fn is_note(name: &str) -> bool {
    is_note_str(name)
}

/// Reference `isNoteWithOctave` predicate over a name string (the source
/// regex permits an empty octave run; see `is_note_with_octave_str`).
pub fn is_note_with_octave(name: &str) -> bool {
    is_note_with_octave_str(name)
}

/// Sums an accidental *run* (`getAccidentalsOffset`): `'#'`/`'s'`/`'S'` count
/// `+1`, `'b'`/`'f'`/`'F'` count `-1`, anything else is ignored. Unlike
/// [`accidental_offset`], the whole string is treated as accidentals.
pub fn get_accidentals_offset(accidentals: &str) -> i32 {
    accidentals
        .chars()
        .map(|c| match c {
            '#' | 's' | 'S' => 1,
            'b' | 'f' | 'F' => -1,
            _ => 0,
        })
        .sum()
}

/// MIDI-to-note alias (`midi2note` in `util` uses flat spelling; this alias
/// delegates to the sharp-spelled [`midi_to_note_name`] and is named for the
/// reference's deprecated helper — use [`midi2note`] for flat spelling).
pub fn midi_to_note(midi: f64) -> String {
    midi_to_note_name(midi)
}

/// Flat-spelled MIDI note name (`midi2note`): pitch classes
/// `C Db D Eb E F Gb G Ab A Bb B` with octave `floor(midi/12) - 1`.
pub fn midi2note(midi: f64) -> String {
    const FLATS: [&str; 12] = [
        "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
    ];
    let rounded = js_round(midi) as i32;
    let pc = FLATS[rounded.rem_euclid(12) as usize];
    let oct = rounded.div_euclid(12) - 1;
    alloc::format!("{}{}", pc, oct)
}

const SOLFEGGIO_PCS: [&str; 12] = [
    "Do", "Reb", "Re", "Mib", "Mi", "Fa", "Solb", "Sol", "Lab", "La", "Sib", "Si",
];
const INDIAN_PCS: [&str; 7] = ["Sa", "Re", "Ga", "Ma", "Pa", "Dha", "Ni"];
const GERMAN_PCS: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Hb", "H",
];
const BYZANTINE_PCS: [&str; 12] = [
    "Ni", "Pab", "Pa", "Vou", "Vou", "Ga", "Dib", "Di", "Keb", "Ke", "Zob", "Zo",
];
const JAPANESE_PCS: [&str; 7] = ["I", "Ro", "Ha", "Ni", "Ho", "He", "To"];
const ENGLISH_PCS: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
];

/// Maps a MIDI number to a note name in a solmization notation (`sol2note`):
/// `"solfeggio"`, `"indian"`, `"german"`, `"byzantine"`, and `"japanese"`
/// select non-English tables; anything else (including `"letters"`) uses the
/// flat English table. Octave is `floor(midi / 12) - 1`. Shorter tables wrap
/// by their own length (the reference indexes `% 12` and would yield
/// `undefined` past the end; SilverWave stays total).
pub fn sol2note(midi: i64, notation: &str) -> String {
    let table: &[&str] = match notation.trim().to_ascii_lowercase().as_str() {
        "solfeggio" => &SOLFEGGIO_PCS,
        "indian" => &INDIAN_PCS,
        "german" => &GERMAN_PCS,
        "byzantine" => &BYZANTINE_PCS,
        "japanese" => &JAPANESE_PCS,
        _ => &ENGLISH_PCS,
    };
    let len = table.len() as i64;
    let name = table[midi.rem_euclid(len) as usize];
    let oct = midi.div_euclid(12) - 1;
    alloc::format!("{}{}", name, oct)
}

/// Sound index for a (possibly fractional) sample/note number (`getSoundIndex`):
/// `js_round(n)` wrapped Euclidean into `0..num_sounds`. `num_sounds <= 0`
/// yields `0`; `NaN` input falls back to `0` (`nanFallback` semantics).
pub fn get_sound_index(n: f64, num_sounds: i64) -> i64 {
    if num_sounds <= 0 {
        return 0;
    }
    let rounded = if n.is_nan() { 0.0 } else { js_round(n) } as i64;
    rounded.rem_euclid(num_sounds)
}

/// MIDI number of a value (`valueToMidi`), SilverWave spelling without the
/// throw: `freq` keys win in control maps (see
/// [`control_value_to_midi`]); for plain values, `Note`s and note-name
/// strings convert through the SuperDough profile, numerics are taken as
/// MIDI note numbers (the `getPlayableNoteValue` convention), and
/// non-numeric/non-note values yield `None` (the reference's fallback slot).
pub fn value_to_midi(v: &Value) -> Option<f64> {
    match v {
        Value::Note(nv) => nv.to_midi(EngineCompatibilityProfile::SuperDoughC4),
        Value::String(s) => note_to_midi(s).or_else(|| s.trim().parse::<f64>().ok()),
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        Value::Rational(r) => Some(r.to_f64()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// MIDI number of a control map (`valueToMidi` over a hap value object):
/// a numeric `freq` key converts from Hz first, then `note` (name or
/// number), then `n`, then `value`. `None` when none applies.
pub fn control_value_to_midi(map: &ControlMap) -> Option<f64> {
    if let Some(f) = map.get("freq").and_then(Value::as_f64) {
        let m = freq_to_midi(f);
        return if m.is_finite() { Some(m) } else { None };
    }
    for key in ["note", "n", "value"] {
        if let Some(v) = map.get(key)
            && let Some(m) = value_to_midi(v)
        {
            return Some(m);
        }
    }
    None
}

/// Frequency in Hz of a value (`getFrequency`/`getFreq`): note names and
/// notes convert through MIDI, plain numerics are treated as MIDI note
/// numbers (`440 * 2^((n-69)/12)`), lists/maps defer to their first/`freq`
/// entry where applicable. `None` when no pitch can be derived.
pub fn get_frequency(v: &Value) -> Option<f64> {
    match v {
        Value::List(items) => items.first().and_then(get_frequency),
        Value::String(s) => note_to_midi(s).map(midi_to_freq),
        _ => value_to_midi(v).map(midi_to_freq),
    }
}

/// Alias for [`get_frequency`] (`getFreq`).
pub fn get_freq(v: &Value) -> Option<f64> {
    get_frequency(v)
}

/// Frequency of a control map (`getFrequency` over a hap value): a `freq`
/// key passes through verbatim, else the map's MIDI (see
/// [`control_value_to_midi`]) converts to Hz.
pub fn get_frequency_control(map: &ControlMap) -> Option<f64> {
    if let Some(f) = map.get("freq").and_then(Value::as_f64) {
        return Some(f);
    }
    control_value_to_midi(map).map(midi_to_freq)
}

/// Playable note value of a hap value (`getPlayableNoteValue`): numeric
/// values become their frequency (`Float`), note-name strings and `Note`s
/// pass through as note values; lists defer to their first entry. `None`
/// when the value carries no playable note (the reference throws).
pub fn get_playable_note_value(v: &Value) -> Option<Value> {
    match v {
        Value::Note(_) => Some(v.clone()),
        Value::String(s) if is_note_str(s) => Some(v.clone()),
        Value::List(items) => items.first().and_then(get_playable_note_value),
        _ => value_to_midi(v).map(|m| Value::Float(midi_to_freq(m))),
    }
}

/// Playable note value of a control map: extracts `note`, then `n`, then
/// `value`, applying [`get_playable_note_value`].
pub fn get_playable_note_value_control(map: &ControlMap) -> Option<Value> {
    for key in ["note", "n", "value"] {
        if let Some(v) = map.get(key)
            && let Some(p) = get_playable_note_value(v)
        {
            return Some(p);
        }
    }
    None
}

/// Index order of an arpeggio mode over a chord of `len` notes (`arp` modes).
/// Modes (case-insensitive, whitespace-trimmed; unknown modes fall back to
/// `"up"`):
/// - `"up"`: `0, 1, …, n-1`
/// - `"down"`: `n-1, …, 0`
/// - `"updown"`: up then back down without repeating endpoints
///   (`n=4`: `0 1 2 3 2 1`)
/// - `"downup"`: the mirror (`n=4`: `3 2 1 0 1 2`)
/// - `"converge"`: outside-in (`n=5`: `0 4 1 3 2`)
/// - `"diverge"`: centre-out (`n=5`: `2 1 3 0 4`, `n=4`: `1 0 2 3`)
/// - `"rand"`: deterministic seeded permutation (Fisher–Yates keyed by
///   `time` + session seed); `"randnorepeat"` is the same permutation —
///   adjacent entries are always distinct indices, which is the single-cycle
///   guarantee available without cross-cycle state.
/// - `"firstlast"`: `[0, n-1]` (just the two endpoints)
/// - `"invert"`: rotate left by one (`1, …, n-1, 0`)
pub fn arp_mode_order(mode: &str, len: usize, time: Time, session_seed: u64) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let n = len as i64;
    let up: Vec<usize> = (0..len).collect();
    match mode.trim().to_ascii_lowercase().as_str() {
        "down" => up.into_iter().rev().collect(),
        "updown" => {
            if len == 1 {
                return up;
            }
            let mut v: Vec<usize> = (0..len).collect();
            v.extend((1..len - 1).rev());
            v
        }
        "downup" => {
            if len == 1 {
                return up;
            }
            let mut v: Vec<usize> = (0..len).rev().collect();
            v.extend(1..len - 1);
            v
        }
        "converge" => {
            let mut out = Vec::with_capacity(len);
            let (mut lo, mut hi) = (0i64, n - 1);
            while lo <= hi {
                out.push(lo as usize);
                if hi != lo {
                    out.push(hi as usize);
                }
                lo += 1;
                hi -= 1;
            }
            out
        }
        "diverge" => {
            // Centre-out: middle index, then alternating left/right
            // neighbours stepping outward.
            let mid_left = (n - 1) / 2;
            let mut out: Vec<usize> = vec![mid_left as usize];
            let mut lo = mid_left - 1;
            let mut hi = mid_left + 1;
            while lo >= 0 || hi < n {
                if lo >= 0 {
                    out.push(lo as usize);
                    lo -= 1;
                }
                if hi < n {
                    out.push(hi as usize);
                    hi += 1;
                }
            }
            out.truncate(len);
            out
        }
        "rand" | "randnorepeat" => {
            let mut perm = up;
            let mut i = perm.len();
            while i > 1 {
                i -= 1;
                let r = time_to_rand_seeded(
                    time,
                    session_seed,
                    0x4152_5052_414E_4401 ^ (i as u64).wrapping_mul(0x9E37_79B9),
                );
                let j = ((r * ((i + 1) as f64)) as usize).min(i);
                perm.swap(i, j);
            }
            perm
        }
        "firstlast" => {
            if len == 1 {
                vec![0]
            } else {
                vec![0, len - 1]
            }
        }
        "invert" => {
            let mut v = up;
            if len > 1 {
                v.rotate_left(1);
            }
            v
        }
        _ => up,
    }
}

fn squeeze_ordered(
    outer_part: TimeSpan,
    outer_whole: Option<TimeSpan>,
    outer_context: &Context,
    inner: &Pattern<Value>,
    state: &State,
) -> Vec<Hap<Value>> {
    let w = outer_whole.unwrap_or(outer_part);
    let dur = w.duration();
    if dur <= Time::zero() {
        return Vec::new();
    }
    let unit = TimeSpan {
        begin: Time::zero(),
        end: Time::one(),
    };
    let mut out = Vec::new();
    for ih in inner.query(&state.with_span(unit)) {
        let mapped_whole = ih.whole.map(|iw| TimeSpan {
            begin: w.begin + iw.begin * dur,
            end: w.begin + iw.end * dur,
        });
        let mapped_part = TimeSpan {
            begin: w.begin + ih.part.begin * dur,
            end: w.begin + ih.part.end * dur,
        };
        if let Some(part) = outer_part.intersection(mapped_part) {
            out.push(Hap {
                whole: mapped_whole,
                part,
                value: ih.value,
                context: outer_context.combine(&ih.context),
            });
        }
    }
    out
}

/// Mode-based arpeggiator over chord-list patterns (`arp(mode)`): for each
/// chord hap (a `Value::List`) the mode pattern's hap selects an index order
/// (see [`arp_mode_order`]), and the ordered notes are squeezed evenly into
/// the chord hap's span. Non-list chord values pass through unchanged;
/// empty lists are silence. (The reference's `arp` takes an *index* pattern
/// instead — see [`arp_indices`].)
pub fn arp(chord_list_pat: &Pattern<Value>, mode_pat: &Pattern<String>) -> Pattern<Value> {
    let combined = lift_a2_both(chord_list_pat, mode_pat, |v, m| (v.clone(), m.clone()));
    Pattern::new(move |state: &State| {
        let mut out = Vec::new();
        for hap in combined.query(state) {
            let (value, mode) = &hap.value;
            match value {
                Value::List(notes) if !notes.is_empty() => {
                    let cyc = hap.part.begin.sam();
                    let order =
                        arp_mode_order(mode, notes.len(), cyc, state.query_context.session_seed);
                    let ordered: Vec<Value> = order.iter().map(|&i| notes[i].clone()).collect();
                    let inner = crate::combinators::from_list(ordered);
                    out.extend(squeeze_ordered(
                        hap.part,
                        hap.whole,
                        &hap.context,
                        &inner,
                        state,
                    ));
                }
                Value::List(_) => {}
                other => out.push(Hap {
                    whole: hap.whole,
                    part: hap.part,
                    value: other.clone(),
                    context: hap.context.clone(),
                }),
            }
        }
        out
    })
}

impl Pattern<Value> {
    /// Method form of [`arp`].
    pub fn arp(&self, mode_pat: &Pattern<String>) -> Pattern<Value> {
        arp(self, mode_pat)
    }

    /// Reference `arp(indices)`: an index pattern selects notes from each
    /// chord-list hap (indices wrap Euclidean modulo the list length).
    /// The index pattern is queried over each chord hap's span, so its
    /// rhythm subdivides the chord hap.
    pub fn arp_indices(&self, index_pat: &Pattern<i64>) -> Pattern<Value> {
        arp_indices(self, index_pat)
    }
}

/// Reference index-pattern arpeggiator (`arp` in `time-structure.mjs`):
/// see [`Pattern::arp_indices`].
pub fn arp_indices(chord_list_pat: &Pattern<Value>, index_pat: &Pattern<i64>) -> Pattern<Value> {
    let chords = chord_list_pat.clone();
    let indices = index_pat.clone();
    Pattern::new(move |state: &State| {
        let mut out = Vec::new();
        for hap in chords.query(state) {
            match &hap.value {
                Value::List(notes) if !notes.is_empty() => {
                    let len = notes.len() as i64;
                    let sub = state.with_span(hap.part);
                    for ih in indices.query(&sub) {
                        let idx = ih.value.rem_euclid(len) as usize;
                        if let Some(part) = hap.part.intersection(ih.part) {
                            out.push(Hap {
                                whole: ih.whole,
                                part,
                                value: notes[idx].clone(),
                                context: hap.context.combine(&ih.context),
                            });
                        }
                    }
                }
                Value::List(_) => {}
                _ => out.push(hap),
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64, tol: f64) {
        assert!(
            (actual - expected).abs() <= tol,
            "expected {expected} +/- {tol}, got {actual}"
        );
    }

    #[test]
    fn note_to_midi_examples() {
        assert_close(note_to_midi("c4").unwrap(), 60.0, 1e-9);
        assert_close(note_to_midi("bb2").unwrap(), 46.0, 1e-9);
        assert_close(note_to_midi("c").unwrap(), 60.0, 1e-9);
        // Accidental overflow below/above the written octave.
        assert_close(note_to_midi("cb4").unwrap(), 59.0, 1e-9);
        assert_close(note_to_midi("b#3").unwrap(), 60.0, 1e-9);
        assert_close(note_to_midi("a4").unwrap(), 69.0, 1e-9);
    }

    #[test]
    fn note_to_midi_invalid() {
        assert_eq!(note_to_midi("h4"), None);
        assert_eq!(note_to_midi(""), None);
        assert_eq!(note_to_midi("c4x"), None);
        assert_eq!(note_to_midi("4c"), None);
    }

    #[test]
    fn midi_to_note_name_examples() {
        assert_eq!(midi_to_note_name(60.0), "c4");
        assert_eq!(midi_to_note_name(61.0), "c#4");
        assert_eq!(midi_to_note_name(69.0), "a4");
        assert_eq!(midi_to_note_name(59.0), "b3");
        // Nearest integer MIDI note is used.
        assert_eq!(midi_to_note_name(60.4), "c4");
        assert_eq!(midi_to_note_name(60.6), "c#4");
        // Octave boundary and negative MIDI values (floor division).
        assert_eq!(midi_to_note_name(0.0), "c-1");
        assert_eq!(midi_to_note_name(-1.0), "b-2");
        assert_eq!(midi_to_note_name(12.0), "c0");
    }

    #[test]
    fn note_to_chroma_examples() {
        assert_eq!(note_to_chroma("c#4"), Some(1));
        assert_eq!(note_to_chroma("cb4"), Some(11));
        assert_eq!(note_to_chroma("b#3"), Some(0));
        assert_eq!(note_to_chroma("c4"), Some(0));
        assert_eq!(note_to_chroma("h4"), None);
        assert_eq!(note_to_chroma(""), None);
    }

    #[test]
    fn midi_to_chroma_examples() {
        assert_eq!(midi_to_chroma(60.0), 0);
        assert_eq!(midi_to_chroma(61.0), 1);
        assert_eq!(midi_to_chroma(59.0), 11);
        assert_eq!(midi_to_chroma(60.6), 1);
        assert_eq!(midi_to_chroma(-1.0), 11);
        assert_eq!(midi_to_chroma(-13.0), 11);
    }

    #[test]
    fn chroma_to_pc_name_examples() {
        assert_eq!(chroma_to_pc_name(0), "c");
        assert_eq!(chroma_to_pc_name(1), "c#");
        assert_eq!(chroma_to_pc_name(11), "b");
        // Wraps into 0..12.
        assert_eq!(chroma_to_pc_name(13), "c#");
        assert_eq!(chroma_to_pc_name(24), "c");
    }

    #[test]
    fn pc_name_to_pc_examples() {
        assert_eq!(pc_name_to_pc("c#"), Some(1));
        assert_eq!(pc_name_to_pc("eb"), Some(3));
        assert_eq!(pc_name_to_pc("f"), Some(5));
        assert_eq!(pc_name_to_pc("c"), Some(0));
        assert_eq!(pc_name_to_pc("bb"), Some(10));
        assert_eq!(pc_name_to_pc("cb"), Some(11));
        assert_eq!(pc_name_to_pc("h"), None);
        assert_eq!(pc_name_to_pc(""), None);
    }

    #[test]
    fn pitch_to_chroma_examples() {
        assert_eq!(pitch_to_chroma("c#4").as_deref(), Some("c#"));
        assert_eq!(pitch_to_chroma("cb4").as_deref(), Some("b"));
        assert_eq!(pitch_to_chroma("bb2").as_deref(), Some("a#"));
        assert_eq!(pitch_to_chroma("e4").as_deref(), Some("e"));
        assert_eq!(pitch_to_chroma("h4"), None);
    }

    #[test]
    fn note_to_octave_examples() {
        // Sounding octave: accidental overflow adjusts the written octave.
        assert_eq!(note_to_octave("b#3"), Some(4));
        assert_eq!(note_to_octave("cb4"), Some(3));
        assert_eq!(note_to_octave("c4"), Some(4));
        assert_eq!(note_to_octave("c#4"), Some(4));
        assert_eq!(note_to_octave("bb2"), Some(2));
        assert_eq!(note_to_octave("c"), Some(4));
        assert_eq!(note_to_octave("h4"), None);
        assert_eq!(note_to_octave(""), None);
    }

    #[test]
    fn accidental_offset_examples() {
        assert_eq!(accidental_offset("c#4"), 1);
        // The leading 'b' is the note letter, the second 'b' is the flat.
        assert_eq!(accidental_offset("bb2"), -1);
        assert_eq!(accidental_offset("cbb4"), -2);
        assert_eq!(accidental_offset("cx4"), 2);
        assert_eq!(accidental_offset("c4"), 0);
        assert_eq!(accidental_offset("cf4"), -1);
        assert_eq!(accidental_offset("cs4"), 1);
        assert_eq!(accidental_offset("cS4"), 1);
        assert_eq!(accidental_offset("c##4"), 2);
        // The accidental run continues after 'x'.
        assert_eq!(accidental_offset("cx#4"), 3);
        assert_eq!(accidental_offset("c"), 0);
        assert_eq!(accidental_offset(""), 0);
    }

    #[test]
    fn rotate_chroma_examples() {
        assert_eq!(rotate_chroma("c4", 1).as_deref(), Some("c#"));
        assert_eq!(rotate_chroma("c4", -1).as_deref(), Some("b"));
        assert_eq!(rotate_chroma("b3", 1).as_deref(), Some("c"));
        assert_eq!(rotate_chroma("c4", 12).as_deref(), Some("c"));
        assert_eq!(rotate_chroma("eb4", 0).as_deref(), Some("d#"));
        assert_eq!(rotate_chroma("h4", 1), None);
    }

    #[test]
    fn freq_to_midi_examples() {
        assert_close(freq_to_midi(440.0), 69.0, 1e-9);
        assert_close(freq_to_midi(880.0), 81.0, 1e-6);
        assert_close(freq_to_midi(220.0), 57.0, 1e-6);
        assert!(freq_to_midi(0.0).is_nan());
        assert!(freq_to_midi(-440.0).is_nan());
        assert!(freq_to_midi(f64::INFINITY).is_nan());
        assert!(freq_to_midi(f64::NAN).is_nan());
    }

    #[test]
    fn midi_to_freq_examples() {
        assert_close(midi_to_freq(69.0), 440.0, 1e-9);
        assert_close(midi_to_freq(81.0), 880.0, 1e-6);
        assert_close(midi_to_freq(57.0), 220.0, 1e-6);
        assert_close(midi_to_freq(60.0), 261.6255653005986, 1e-6);
    }

    #[test]
    fn freq_midi_roundtrip() {
        for midi in [0.0, 45.0, 60.0, 69.0, 81.0, 108.0] {
            assert_close(freq_to_midi(midi_to_freq(midi)), midi, 1e-6);
        }
        for freq in [110.0, 261.6255653005986, 440.0, 880.0, 3520.0] {
            assert_close(midi_to_freq(freq_to_midi(freq)), freq, 1e-6);
        }
    }

    #[test]
    fn scale_step_to_semitones_examples() {
        assert_close(scale_step_to_semitones("C:major", 0), 0.0, 1e-9);
        assert_close(scale_step_to_semitones("C:major", 1), 2.0, 1e-9);
        assert_close(scale_step_to_semitones("C:major", 4), 7.0, 1e-9);
        assert_close(scale_step_to_semitones("C:major", 7), 12.0, 1e-9);
        // Negative degrees wrap below the root.
        assert_close(scale_step_to_semitones("C:major", -1), -1.0, 1e-9);
        // The root is ignored: relative semitones only.
        assert_close(scale_step_to_semitones("A2:minor", 2), 3.0, 1e-9);
        assert_close(scale_step_to_semitones("major", 1), 2.0, 1e-9);
    }

    #[test]
    fn step_in_named_scale_examples() {
        assert_close(step_in_named_scale("C:major", 0), 60.0, 1e-9);
        assert_close(step_in_named_scale("C:major", 1), 62.0, 1e-9);
        assert_close(step_in_named_scale("C:major", 7), 72.0, 1e-9);
        assert_close(step_in_named_scale("C:major", -1), 59.0, 1e-9);
        assert_close(step_in_named_scale("A4:minor", 0), 69.0, 1e-9);
        assert_close(step_in_named_scale("A4:minor", 1), 71.0, 1e-9);
        assert_close(step_in_named_scale("D:dorian", 1), 64.0, 1e-9);
    }

    #[test]
    fn nearest_number_index_examples() {
        let values = [0.0, 10.0, 20.0];
        assert_eq!(nearest_number_index(&values, 9.0), 1);
        assert_eq!(nearest_number_index(&values, -100.0), 0);
        assert_eq!(nearest_number_index(&values, 100.0), 2);
        // Ties resolve to the first closest index.
        assert_eq!(nearest_number_index(&values, 15.0), 1);
        assert_eq!(nearest_number_index(&values, 5.0), 0);
        // Empty slices return 0 instead of panicking.
        assert_eq!(nearest_number_index(&[], 42.0), 0);
        assert_eq!(nearest_number_index(&[3.5], 0.0), 0);
    }

    #[test]
    fn sol_to_note_name_examples() {
        assert_eq!(sol_to_note_name("do").as_deref(), Some("c"));
        assert_eq!(sol_to_note_name("re").as_deref(), Some("d"));
        assert_eq!(sol_to_note_name("mi").as_deref(), Some("e"));
        assert_eq!(sol_to_note_name("fa").as_deref(), Some("f"));
        assert_eq!(sol_to_note_name("sol").as_deref(), Some("g"));
        assert_eq!(sol_to_note_name("so").as_deref(), Some("g"));
        assert_eq!(sol_to_note_name("la").as_deref(), Some("a"));
        assert_eq!(sol_to_note_name("ti").as_deref(), Some("b"));
        assert_eq!(sol_to_note_name("si").as_deref(), Some("b"));
        // Trimmed and case-insensitive.
        assert_eq!(sol_to_note_name(" DO ").as_deref(), Some("c"));
        assert_eq!(sol_to_note_name("Sol").as_deref(), Some("g"));
        assert_eq!(sol_to_note_name("xyz"), None);
        assert_eq!(sol_to_note_name(""), None);
        assert_eq!(sol_to_note_name("doo"), None);
    }
}
