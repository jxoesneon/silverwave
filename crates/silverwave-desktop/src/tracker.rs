//! Tracker grid panel (spec §4.7): Martensite `Table` over
//! `silverwave_gui::TrackerPhraseView`. Cell activation advances the note
//! (deterministic edit gesture) and regenerates the mini pattern, which
//! the shell re-evaluates. Instrument/volume/FX columns round-trip
//! through `edit_cell`; the regeneration is lossy for display-only
//! fields beyond note/plocks (documented limitation, spec §4.7).

use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, LayoutConstraints, LayoutContext, Rect, Widget,
};
use martensite::widgets::{Table, TableColumn};
use silverwave_gui::{TrackerFxCommand, TrackerPhraseView};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Shared seam between `TrackerGrid` and the shell.
#[derive(Debug, Default, Clone)]
pub struct TrackerState {
    /// Current phrase view (shell-written on eval, grid-edited on tap).
    pub view: TrackerPhraseView,
    /// Full source code the view was derived from.
    pub source_code: String,
    /// Grid -> shell: regenerated mini pattern awaiting re-evaluation.
    pub pending_mini: Option<String>,
    /// Rebuild table rows on next tick.
    pub dirty: bool,
}

/// Extracts the first quoted pattern passed to `s`/`sound`/`note` (or the
/// bare trimmed source) and builds a phrase view from it.
pub fn view_from_source(source: &str, slot: &str) -> TrackerPhraseView {
    let content = extract_pattern_literal(source).unwrap_or_else(|| source.trim().to_string());
    let _ = slot;
    TrackerPhraseView::from_mini_pattern(&content, "d1")
}

/// First `"..."` / `'...'` literal in `source`, if any.
pub fn extract_pattern_literal(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\'' {
            if let Some(rel) = source[i + 1..].find(b as char) {
                return Some(source[i + 1..i + 1 + rel].to_string());
            }
            return None;
        }
        i += 1;
    }
    None
}

/// Applies one cell edit and returns the regenerated mini pattern.
/// Columns: 0 NOTE, 1 INST, 2 VOL, 3..5 FX1..FX3. `---`/`~` rests the step.
pub fn edit_cell(
    view: &mut TrackerPhraseView,
    row_idx: usize,
    col: usize,
    value: &str,
) -> Option<String> {
    let row = view.rows.get_mut(row_idx)?;
    let v = value.trim();
    match col {
        0 => {
            row.note = if v.is_empty() || v == "~" || v == "---" {
                "---".to_string()
            } else {
                v.to_uppercase()
            };
        }
        1 => {
            row.instrument = if v.is_empty() {
                "d1".to_string()
            } else {
                v.to_string()
            };
        }
        2 => {
            // Volume accepts hex byte ("64"), decimal 0..=127, or 0.0..=1.0.
            let vol = if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
                u8::from_str_radix(hex, 16).ok()?
            } else if let Ok(n) = v.parse::<f64>() {
                if n <= 1.0 {
                    (n * 100.0).round().clamp(0.0, 127.0) as u8
                } else {
                    n.round().clamp(0.0, 255.0) as u8
                }
            } else {
                return None;
            };
            row.volume_hex = vol;
            let gain = f64::from(vol) / 100.0;
            return view.set_step_plock(row_idx, "gain", gain);
        }
        3..=5 => {
            let fx_idx = col - 3;
            if v.is_empty() || v == "--" || v == "---" {
                row.fx[fx_idx] = None;
            } else {
                let mut chars = v.chars();
                let cmd = chars.next().map(|c| c.to_string()).unwrap_or_default();
                let rest = chars.as_str();
                let value_hex = u8::from_str_radix(rest, 16).unwrap_or(0);
                row.fx[fx_idx] = Some(TrackerFxCommand { cmd, value_hex });
            }
        }
        _ => return None,
    }
    Some(view.to_mini_pattern())
}

/// Advances a note one chromatic step (C-major-friendly deterministic
/// cycle through common tracker tokens). `---` becomes `c4`.
pub fn advance_note(note: &str) -> String {
    const SCALE: [&str; 13] = [
        "C4", "C#4", "D4", "D#4", "E4", "F4", "F#4", "G4", "G#4", "A4", "A#4", "B4", "C5",
    ];
    let up = note.to_uppercase();
    if up == "---" || up.is_empty() {
        return "C4".to_string();
    }
    // Parse letter + optional #/b + octave digit.
    let parse = |s: &str| -> Option<(i32, i32)> {
        let bytes: Vec<char> = s.chars().collect();
        if bytes.is_empty() {
            return None;
        }
        let letter = bytes[0].to_ascii_uppercase();
        let pc = match letter {
            'C' => Some(0),
            'D' => Some(2),
            'E' => Some(4),
            'F' => Some(5),
            'G' => Some(7),
            'A' => Some(9),
            'B' => Some(11),
            _ => None,
        }?;
        let mut idx = 1;
        // Signed pitch class: flats on C (Cb) step below 0, which
        // underflowed the former usize arithmetic.
        let mut pc = pc;
        if idx < bytes.len() && bytes[idx] == '#' {
            pc += 1;
            idx += 1;
        } else if idx < bytes.len() && bytes[idx] == 'B' {
            pc -= 1;
            idx += 1;
        }
        let oct: i32 = bytes[idx..].iter().collect::<String>().parse().ok()?;
        Some((pc, oct))
    };
    // Bare drum tokens (BD, SD, HH...) cycle to C4 then chromatic.
    let Some((pc, oct)) = parse(&up) else {
        return "C4".to_string();
    };
    let midi = 12 * (oct + 1) + pc + 1;
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let name = names[(midi.rem_euclid(12)) as usize];
    let o = midi.div_euclid(12) - 1;
    let _ = SCALE;
    format!("{name}{o}")
}

/// Wraps a regenerated mini pattern as an evaluable buffer.
pub fn regen_code(mini: &str) -> String {
    format!("s(\"{mini}\")")
}

/// Table columns for the tracker grid.
pub fn tracker_columns() -> Vec<TableColumn> {
    vec![
        TableColumn::new("note", "NOTE").width(72.0),
        TableColumn::new("inst", "INST").width(72.0),
        TableColumn::new("vol", "VOL").width(56.0),
        TableColumn::new("fx1", "FX1").width(64.0),
        TableColumn::new("fx2", "FX2").width(64.0),
        TableColumn::new("fx3", "FX3").width(64.0),
    ]
}

/// Row cells for one tracker row.
pub fn row_cells(row: &silverwave_gui::TrackerRow) -> Vec<String> {
    let fx = |i: usize| -> String {
        match &row.fx[i] {
            Some(f) => format!("{}{:02X}", f.cmd, f.value_hex),
            None => "--".to_string(),
        }
    };
    vec![
        row.note.clone(),
        row.instrument.clone(),
        format!("{:02X}", row.volume_hex),
        fx(0),
        fx(1),
        fx(2),
    ]
}

/// Tracker grid widget wrapping a Martensite `Table`.
pub struct TrackerGrid {
    table: Table,
    state: Arc<Mutex<TrackerState>>,
    bounds: Rect,
}

impl TrackerGrid {
    /// Creates the grid; returns widget + shared state.
    pub fn new() -> (Self, Arc<Mutex<TrackerState>>) {
        let state = Arc::new(Mutex::new(TrackerState::default()));
        (
            Self {
                table: Table::new().columns(tracker_columns()),
                state: Arc::clone(&state),
                bounds: Rect::default(),
            },
            state,
        )
    }

    /// Shared state handle.
    pub fn state(&self) -> Arc<Mutex<TrackerState>> {
        Arc::clone(&self.state)
    }

    fn rebuild(&mut self) {
        if let Ok(s) = self.state.lock() {
            let rows: Vec<Vec<String>> = s.view.rows.iter().map(row_cells).collect();
            self.table.set_rows(rows);
        }
    }
}

impl Default for TrackerGrid {
    fn default() -> Self {
        Self::new().0
    }
}

impl Widget for TrackerGrid {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        self.table.measure(cx, c)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        cx.layout_child(&mut self.table, bounds);
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        let mut child_cx = EventContext {
            event: cx.event,
            bounds: self.bounds,
            scale: cx.scale,
        };
        self.table.event(&mut child_cx)
    }

    fn tick(&mut self, _dt: Duration) -> bool {
        let mut dirty = false;
        let needs_rebuild = self
            .state
            .lock()
            .map(|mut s| {
                let d = s.dirty;
                s.dirty = false;
                d
            })
            .unwrap_or(false);
        if needs_rebuild {
            self.rebuild();
            dirty = true;
        }
        if let Some(row_idx) = self.table.take_activated() {
            if let Ok(mut s) = self.state.lock() {
                let current = s
                    .view
                    .rows
                    .get(row_idx)
                    .map(|r| r.note.clone())
                    .unwrap_or_default();
                let next = advance_note(&current);
                if let Some(mini) = edit_cell(&mut s.view, row_idx, 0, &next) {
                    s.pending_mini = Some(mini);
                    s.dirty = true;
                    dirty = true;
                }
            }
            if dirty {
                self.rebuild();
            }
        }
        dirty
    }

    fn debug_name(&self) -> &'static str {
        "TrackerGrid"
    }

    fn child_count(&self) -> usize {
        1
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        if i == 0 { Some(&self.table) } else { None }
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        if i == 0 { Some(&mut self.table) } else { None }
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        if i == 0 { Some(self.bounds) } else { None }
    }
}
