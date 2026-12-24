//! Sample-Accurate DAW Host Transport Synchronizer (`DawTransportSynchronizer` — `AUD-03`, `PP-12`),
//! Tonal.js JSON Theory Bridge, Faust/Csound External Synth Node Bridge (`00-MASTER-ROADMAP` §2 `v0.6.0`),
//! and Embedded DAW Co-Performance Bridge (`silverwave-gui` + `silverwave-lsp` — `08-SPEC` §8.2.3).

#![forbid(unsafe_code)]

use silverwave_core::{Rational64, TimeSpan};
use silverwave_gui::{EvalOutcome, ReplEngine, ReplError};
use silverwave_io::{HostTransportSnapshot, PluginSyncMode};
use silverwave_lsp::{EditorRpcNotification, EditorRpcRequest, SilverWaveLspServer};

/// Sample-accurate DAW transport synchronizer converting host `pos_beats`, `tempo_bpm`, and
/// `time_sig` into exact `Rational64` cycle spans (`[cycle_start, cycle_end)`) per audio buffer (`AUD-03`, `PP-12`).
#[derive(Debug, Clone)]
pub struct DawTransportSynchronizer {
    pub sync_mode: PluginSyncMode,
    pub sample_rate: f64,
    pub tempo_bpm: f64,
    pub beats_per_cycle: f64,
    pub playing: bool,
    pub current_cycle_f64: f64,
}

impl Default for DawTransportSynchronizer {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl DawTransportSynchronizer {
    /// Creates a new `DawTransportSynchronizer` at `sample_rate`.
    pub fn new(sample_rate: f64) -> Self {
        Self {
            sync_mode: PluginSyncMode::HostTransport,
            sample_rate: sample_rate.max(8_000.0),
            tempo_bpm: 120.0,
            beats_per_cycle: 4.0,
            playing: true,
            current_cycle_f64: 0.0,
        }
    }

    /// Synchronizes internal state with the DAW host's `HostTransportSnapshot` and computes the
    /// exact rational `TimeSpan` covered by `buffer_frames` samples (`AUD-03`, `PP-12`).
    pub fn advance_buffer_span(
        &mut self,
        snapshot: &HostTransportSnapshot,
        buffer_frames: usize,
    ) -> Option<TimeSpan> {
        self.tempo_bpm = snapshot.tempo_bpm.max(1.0);
        let bpc =
            (snapshot.time_sig_num.max(1) as f64) * (4.0 / (snapshot.time_sig_den.max(1) as f64));
        self.beats_per_cycle = bpc.max(1.0);
        self.playing = snapshot.playing;

        if !self.playing || buffer_frames == 0 {
            return None;
        }

        let cps = (self.tempo_bpm / 60.0) / self.beats_per_cycle;
        let delta_cycles = (buffer_frames as f64 / self.sample_rate) * cps;

        if self.sync_mode == PluginSyncMode::HostTransport
            && let Some(pos_beats) = snapshot.pos_beats
        {
            let host_cycle = pos_beats / self.beats_per_cycle;
            // Snap to the host when it jumped backwards by more than one
            // buffer (loop restart / seek) or moved forwards at all
            // (catch-up). A host re-reporting a position within the last
            // buffer of travel keeps our internal advance, so no span is
            // ever duplicated.
            if host_cycle < self.current_cycle_f64 - delta_cycles - 1.0e-9
                || host_cycle > self.current_cycle_f64
            {
                self.current_cycle_f64 = host_cycle;
            }
        }

        let start_c = self.current_cycle_f64;
        let end_c = start_c + delta_cycles;
        self.current_cycle_f64 = end_c;

        Some(TimeSpan::new_clamped(
            Rational64::from_f64_approx(start_c, Rational64::MAX_DENOMINATOR)?,
            Rational64::from_f64_approx(end_c, Rational64::MAX_DENOMINATOR)?,
        ))
    }

    /// Converts a rational `cycle` onset inside `[span.begin, span.end)` into an exact sample frame offset `0..buffer_frames`.
    pub fn cycle_to_frame_offset(
        span: TimeSpan,
        event_cycle: Rational64,
        buffer_frames: usize,
    ) -> u32 {
        if buffer_frames == 0 {
            return 0;
        }
        let dur = (span.end - span.begin).to_f64();
        if dur <= 1.0e-12 {
            return 0;
        }
        let rel = ((event_cycle - span.begin).to_f64() / dur).clamp(0.0, 1.0);
        ((rel * (buffer_frames as f64)).round() as usize).min(buffer_frames.saturating_sub(1))
            as u32
    }
}

/// Tonal.js-compatible JSON theory descriptor (`00-MASTER-ROADMAP` §2 `v0.6.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TonalTheoryDescriptor {
    pub tonic: String,
    pub scale_name: String,
    pub intervals: Vec<String>,
    pub pitch_classes: Vec<String>,
}

impl TonalTheoryDescriptor {
    /// Resolves a Tonal.js scale query (e.g., `"C:minor"`, `"D:dorian"`, `"G:major"`) into intervals and pitch classes (`v0.6.0`).
    ///
    /// Pitch classes are genuinely transposed to the tonic and spelled by
    /// letter advancement (each degree takes the next letter name, with
    /// `#`/`b` accidentals as needed), so `F:major` yields `Bb` and
    /// `D:dorian` yields `B` natural — not a hard-coded C-major list.
    /// Unknown scale names fall back to the major interval pattern.
    pub fn resolve_scale(query: &str) -> Self {
        let mut parts = query.splitn(2, ':');
        let tonic = parts.next().unwrap_or("C").trim().to_uppercase();
        let scale_name = parts.next().unwrap_or("major").trim().to_ascii_lowercase();
        let (semitones, intervals): ([i32; 7], [&str; 7]) = match scale_name.as_str() {
            "minor" | "aeolian" => (
                [0, 2, 3, 5, 7, 8, 10],
                ["1P", "2M", "3m", "4P", "5P", "6m", "7m"],
            ),
            "dorian" => (
                [0, 2, 3, 5, 7, 9, 10],
                ["1P", "2M", "3m", "4P", "5P", "6M", "7m"],
            ),
            "phrygian" => (
                [0, 1, 3, 5, 7, 8, 10],
                ["1P", "2m", "3m", "4P", "5P", "6m", "7m"],
            ),
            "lydian" => (
                [0, 2, 4, 6, 7, 9, 11],
                ["1P", "2M", "3M", "4#", "5P", "6M", "7M"],
            ),
            "mixolydian" => (
                [0, 2, 4, 5, 7, 9, 10],
                ["1P", "2M", "3M", "4P", "5P", "6M", "7m"],
            ),
            "locrian" => (
                [0, 1, 3, 5, 6, 8, 10],
                ["1P", "2m", "3m", "4P", "5d", "6m", "7m"],
            ),
            _ => (
                [0, 2, 4, 5, 7, 9, 11],
                ["1P", "2M", "3M", "4P", "5P", "6M", "7M"],
            ),
        };
        let (tonic_pc, tonic_letter_idx) = parse_tonic(&tonic);
        // Musical letter cycle starting at C.
        const LETTERS: [char; 7] = ['C', 'D', 'E', 'F', 'G', 'A', 'B'];
        const NATURAL_PC: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
        const SHARP_NAMES: [&str; 12] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        let pitch_classes: Vec<String> = semitones
            .iter()
            .enumerate()
            .map(|(degree, &semi)| {
                let letter_idx = (tonic_letter_idx + degree) % 7;
                let target = (tonic_pc + semi).rem_euclid(12);
                let mut diff = (target - NATURAL_PC[letter_idx]).rem_euclid(12);
                if diff > 6 {
                    diff -= 12;
                }
                let accidental = match diff {
                    0 => "",
                    1 => "#",
                    2 => "##",
                    -1 => "b",
                    -2 => "bb",
                    // Diatonic spellings never need triple accidentals;
                    // fall back to the sharp pitch-class name.
                    _ => return SHARP_NAMES[target as usize].to_string(),
                };
                format!("{}{}", LETTERS[letter_idx], accidental)
            })
            .collect();
        Self {
            tonic,
            scale_name,
            intervals: intervals.into_iter().map(String::from).collect(),
            pitch_classes,
        }
    }

    /// Serializes `self` into a deterministic Tonal.js-compatible JSON object string.
    pub fn to_json(&self) -> String {
        let ivs = self
            .intervals
            .iter()
            .map(|s| format!(r#""{}""#, json_escape(s)))
            .collect::<Vec<_>>()
            .join(",");
        let pcs = self
            .pitch_classes
            .iter()
            .map(|s| format!(r#""{}""#, json_escape(s)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"tonic":"{}","scale":"{}","intervals":[{}],"notes":[{}]}}"#,
            json_escape(&self.tonic),
            json_escape(&self.scale_name),
            ivs,
            pcs
        )
    }
}

/// Parses an upper-cased tonic token (`C`, `F#`, `DB`, `BB`) into
/// `(pitch_class 0..12, letter index in C..B cycle)`. Unparseable tonics
/// fall back to C rather than panicking.
fn parse_tonic(tonic: &str) -> (i32, usize) {
    const LETTERS: [char; 7] = ['C', 'D', 'E', 'F', 'G', 'A', 'B'];
    const NATURAL_PC: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
    let mut chars = tonic.chars();
    let Some(first) = chars.next() else {
        return (0, 0);
    };
    let Some(letter_idx) = LETTERS.iter().position(|&l| l == first) else {
        return (0, 0);
    };
    let mut pc = NATURAL_PC[letter_idx];
    for c in chars {
        match c {
            '#' => pc += 1,
            'B' => pc -= 1,
            _ => break,
        }
    }
    (pc.rem_euclid(12), letter_idx)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Embedded Co-Performance Bridge running inside the DAW plugin instance (`08-SPEC` §8.2.3).
#[derive(Debug, Clone, Default)]
pub struct DawCoPerformanceBridge {
    pub gui_repl: ReplEngine,
    pub lsp_daemon: SilverWaveLspServer,
}

impl DawCoPerformanceBridge {
    /// Creates a new `DawCoPerformanceBridge`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates live code inside the DAW plugin's embedded GUI (`08-SPEC` §8.2.3).
    pub fn evaluate_in_daw_gui(&mut self, code: &str) -> Result<EvalOutcome, ReplError> {
        self.gui_repl.evaluate_buffer(code)
    }

    /// Processes an external editor (`VSCode` / `Neovim`) or MCP co-performer JSON-RPC request attached to the DAW plugin.
    pub fn handle_external_rpc(
        &mut self,
        req: EditorRpcRequest,
    ) -> Result<Vec<EditorRpcNotification>, ReplError> {
        self.lsp_daemon.handle_request(req)
    }
}
