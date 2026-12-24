//! Category-King UI Extensions (`05-SPEC` §6):
//! - Bidirectional Tracker / Phrase Grid View (`TrackerPhraseView` — `NOTE | INST | VOL | FX1 | FX2 | FX3`, `CK-04`)
//! - 5-Stage Docked `InteractiveTour` (`CK-07`)
//! - Dual-Cursor Co-Performance `ActorBadge` (`[HUMAN: Performer]` vs `[MCP AGENT]` — `CK-09`)

#![forbid(unsafe_code)]

use crate::span_map::ByteSpan;

/// Single tracker effect column (`FX1`, `FX2`, or `FX3` — `05-SPEC` §6.1, `CK-04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackerFxCommand {
    pub cmd: String,
    pub value_hex: u8,
}

/// Single step row in the Dirtywave M8 / Renoise-style `TrackerPhraseView` (`05-SPEC` §6.1, `CK-04`).
#[derive(Debug, Clone, PartialEq)]
pub struct TrackerRow {
    pub step_index: usize,
    pub note: String,
    pub instrument: String,
    pub volume_hex: u8,
    pub fx: [Option<TrackerFxCommand>; 3],
    pub plocks: Vec<(String, f64)>,
    pub source_span: ByteSpan,
}

/// Bidirectional Tracker / Phrase Grid View synchronized 1:1 with Mini-Notation AST spans (`CK-04`).
#[derive(Debug, Clone, Default)]
pub struct TrackerPhraseView {
    pub rows: Vec<TrackerRow>,
    /// Instrument assigned by the originating `from_mini_pattern` call
    /// (empty for a `Default`/hand-built view). Rows still carrying
    /// this instrument serialize without an instrument suffix;
    /// deviating rows emit `:instrument` (see `to_mini_pattern`).
    pub default_instrument: String,
}

/// Default tracker step volume (`0x64` = 100, unity) — the serialised
/// form omits the volume suffix at exactly this value.
const DEFAULT_VOLUME_HEX: u8 = 0x64;

/// Parses one whitespace-delimited tracker token into
/// `(base, instrument, volume_hex)`.
///
/// Grammar (tracker serialisation extension over plain mini atoms):
/// `base[:instrument][:v<hex>]` — e.g. `bd:3`, `bd:v32`, `bd:3:v32`,
/// `c4:square`. A `:v…` segment (1–2 hex digits) is the volume, any
/// other first suffix segment is the instrument/sample index (the
/// mini `:n` sample-index form). Extra segments are ignored (lossy,
/// matching the documented FX/plock limitation).
fn parse_tracker_token(tok: &str) -> (&str, Option<&str>, Option<u8>) {
    let mut parts = tok.split(':');
    let base = parts.next().unwrap_or(tok);
    let mut instrument = None;
    let mut volume = None;
    for seg in parts {
        let vol = seg
            .strip_prefix(['v', 'V'])
            .filter(|h| !h.is_empty() && h.len() <= 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match vol {
            Some(v) if volume.is_none() => volume = Some(v),
            _ if instrument.is_none() && !seg.is_empty() => instrument = Some(seg),
            _ => {}
        }
    }
    (base, instrument, volume)
}

impl TrackerPhraseView {
    /// Builds a 16- or 64-step `TrackerPhraseView` from a space-separated mini-notation token sequence.
    pub fn from_mini_pattern(source: &str, default_inst: &str) -> Self {
        let mut rows = Vec::new();
        let mut offset = 0usize;
        for (idx, tok) in source.split_whitespace().enumerate() {
            let start = source[offset..]
                .find(tok)
                .map(|i| offset + i)
                .unwrap_or(offset);
            let end = start + tok.len();
            offset = end;
            let (base, inst_suffix, vol_suffix) = parse_tracker_token(tok);
            let note_str = if base == "~" || base == "-" {
                "---".to_string()
            } else {
                base.to_uppercase()
            };
            rows.push(TrackerRow {
                step_index: idx,
                note: note_str,
                instrument: inst_suffix
                    .map(str::to_string)
                    .unwrap_or_else(|| default_inst.to_string()),
                volume_hex: vol_suffix.unwrap_or(DEFAULT_VOLUME_HEX),
                fx: [None, None, None],
                plocks: Vec::new(),
                source_span: ByteSpan::new(start, end),
            });
        }
        Self {
            rows,
            default_instrument: default_inst.to_string(),
        }
    }

    /// Sets a click-hold parameter lock (`plock`) on `step_index` and returns the updated mini-notation string (`CK-04`).
    pub fn set_step_plock(&mut self, step_index: usize, param: &str, value: f64) -> Option<String> {
        let row = self.rows.get_mut(step_index)?;
        if let Some(existing) = row.plocks.iter_mut().find(|(k, _)| k == param) {
            existing.1 = value;
        } else {
            row.plocks.push((param.to_string(), value));
        }
        Some(self.to_mini_pattern())
    }

    /// Serializes the tracker phrase back into a mini-notation string.
    ///
    /// Best-effort lossless for note + instrument + volume:
    /// - a row whose instrument differs from the view's
    ///   `default_instrument` (or any non-empty instrument on a
    ///   hand-built view with no default) emits the mini sample-index
    ///   suffix form, e.g. `bd:3` / `c4:square`;
    /// - a row whose volume differs from unity (`0x64`) emits the
    ///   tracker `:v<hex>` suffix, e.g. `bd:3:v32` — mini has no
    ///   per-step gain syntax (`.gain(…)` is a pattern-level chain
    ///   outside the mini string), so volume round-trips through this
    ///   tracker's own token grammar ([`parse_tracker_token`]) rather
    ///   than native mini semantics;
    /// - rests (`---`) always emit a bare `~` (suffixes on a rest are
    ///   meaningless and are dropped).
    ///
    /// Remaining documented loss: FX columns and parameter locks
    /// (`plocks`) are *not* encoded — mini has no per-token FX syntax
    /// and appending JS-style `.lpf(…)` calls inside a mini string
    /// would corrupt the atom fed to the real mini parser. They stay
    /// display-side state until an AST-synced editor lands.
    pub fn to_mini_pattern(&self) -> String {
        self.rows
            .iter()
            .map(|r| {
                if r.note == "---" {
                    return "~".to_string();
                }
                let mut tok = r.note.to_ascii_lowercase();
                let emit_instrument = !r.instrument.is_empty()
                    && (self.default_instrument.is_empty()
                        || r.instrument != self.default_instrument);
                if emit_instrument {
                    tok.push(':');
                    tok.push_str(&r.instrument);
                }
                if r.volume_hex != DEFAULT_VOLUME_HEX {
                    tok.push_str(&format!(":v{:02x}", r.volume_hex));
                }
                tok
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Single stage of the 5-stage docked `InteractiveTour` (`05-SPEC` §6.3, `CK-07`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TourStage {
    pub stage_number: u8,
    pub title: String,
    pub target_code: String,
    pub completed: bool,
}

/// Docked 5-Stage "First Beat in 30 Seconds" `InteractiveTour` (`05-SPEC` §6.3, `CK-07`).
#[derive(Debug, Clone)]
pub struct InteractiveTour {
    pub stages: [TourStage; 5],
    pub current_stage: usize,
}

impl Default for InteractiveTour {
    fn default() -> Self {
        Self::new()
    }
}

impl InteractiveTour {
    /// Creates the canonical 5-stage onboarding tour (`CK-07`).
    pub fn new() -> Self {
        Self {
            stages: [
                TourStage {
                    stage_number: 1,
                    title: "Stage 1: Four-on-the-Floor Kick".to_string(),
                    target_code: r#"s("bd*4")"#.to_string(),
                    completed: false,
                },
                TourStage {
                    stage_number: 2,
                    title: "Stage 2: Backbeat Snare & Hi-Hats".to_string(),
                    target_code: r#"s("bd sd [~ bd] sd, hh*8")"#.to_string(),
                    completed: false,
                },
                TourStage {
                    stage_number: 3,
                    title: "Stage 3: Euclidean Acid Bassline".to_string(),
                    target_code: r#"note("c2(3,8)").s("sawtooth").lpf(800)"#.to_string(),
                    completed: false,
                },
                TourStage {
                    stage_number: 4,
                    title: "Stage 4: Live Slider & Modulation Bus".to_string(),
                    target_code: r#"s("bd*4").lpf(slider(800, 100, 4000, 10))"#.to_string(),
                    completed: false,
                },
                TourStage {
                    stage_number: 5,
                    title: "Stage 5: Inline Punchcard Visualizer".to_string(),
                    target_code: r#"s("bd sd hh cp")._punchcard()"#.to_string(),
                    completed: false,
                },
            ],
            current_stage: 0,
        }
    }

    /// Validates `user_code` against the current stage and advances if matched (`CK-07`).
    pub fn verify_and_advance(&mut self, user_code: &str) -> bool {
        if self.current_stage >= self.stages.len() {
            return true;
        }
        let target = &self.stages[self.current_stage].target_code;
        if user_code.trim().contains(target.as_str()) {
            self.stages[self.current_stage].completed = true;
            self.current_stage += 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_round_trip_preserves_note_instrument_and_volume() {
        // Sample-index suffixes parse into per-row instruments and
        // re-emit verbatim; the default-instrument row stays bare.
        let view = TrackerPhraseView::from_mini_pattern("bd:3 sd:1 hh c4", "drums");
        assert_eq!(view.rows[0].instrument, "3");
        assert_eq!(view.rows[2].instrument, "drums");
        assert_eq!(view.to_mini_pattern(), "bd:3 sd:1 hh c4");

        // Volume suffix round-trips through the tracker token grammar.
        let view = TrackerPhraseView::from_mini_pattern("bd:3:v20 c4:vff", "drums");
        assert_eq!(view.rows[0].volume_hex, 0x20);
        assert_eq!(view.rows[1].volume_hex, 0xff);
        assert_eq!(view.rows[1].instrument, "drums");
        assert_eq!(view.to_mini_pattern(), "bd:3:v20 c4:vff");

        // Mutating instrument/volume on a row emits suffixes; parsing
        // the emitted string (with the same default) restores them.
        let mut view = TrackerPhraseView::from_mini_pattern("c4 e4", "saw");
        view.rows[0].instrument = "square".to_string();
        view.rows[0].volume_hex = 0x32;
        let emitted = view.to_mini_pattern();
        assert_eq!(emitted, "c4:square:v32 e4");
        let restored = TrackerPhraseView::from_mini_pattern(&emitted, "saw");
        assert_eq!(restored.rows[0].note, "C4");
        assert_eq!(restored.rows[0].instrument, "square");
        assert_eq!(restored.rows[0].volume_hex, 0x32);
        assert_eq!(restored.rows[1].instrument, "saw");

        // Hand-built view (no default instrument): a non-empty
        // instrument always emits, so manually built rows are lossless.
        let mut manual = TrackerPhraseView::default();
        manual.rows.push(TrackerRow {
            step_index: 0,
            note: "BD".to_string(),
            instrument: "3".to_string(),
            volume_hex: 0x64,
            fx: [None, None, None],
            plocks: Vec::new(),
            source_span: ByteSpan::new(0, 2),
        });
        assert_eq!(manual.to_mini_pattern(), "bd:3");
    }

    #[test]
    fn tracker_serialisation_documents_fx_and_plock_loss() {
        let mut view = TrackerPhraseView::from_mini_pattern("bd:2 c4", "drums");
        view.rows[0].fx[0] = Some(TrackerFxCommand {
            cmd: "LPF".to_string(),
            value_hex: 0x80,
        });
        view.set_step_plock(0, "lpf", 1200.0).unwrap();
        // FX/plocks are display-side only: nothing about them reaches
        // the mini string, so a round-trip restores defaults for
        // those fields while note/instrument/volume survive intact.
        let emitted = view.to_mini_pattern();
        assert_eq!(emitted, "bd:2 c4");
        let restored = TrackerPhraseView::from_mini_pattern(&emitted, "drums");
        assert_eq!(restored.rows[0].fx, [None, None, None]);
        assert!(restored.rows[0].plocks.is_empty());
        assert_eq!(restored.rows[0].instrument, "2");

        // Rests emit bare `~` regardless of instrument/volume edits.
        let mut view = TrackerPhraseView::from_mini_pattern("~ c4", "saw");
        view.rows[0].volume_hex = 0x10;
        view.rows[0].instrument = "3".to_string();
        assert_eq!(view.to_mini_pattern(), "~ c4");
    }
}
