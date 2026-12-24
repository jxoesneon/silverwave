//! Transport bar (spec §4.6): Evaluate/Halt buttons, CPS numeric input,
//! cycle readout, CPU% and `@title` metadata text. All seams are polled
//! in `tick` into shared state for the shell (no callbacks in Martensite).

use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, LayoutConstraints, LayoutContext, Rect, Widget,
};
use martensite::widgets::{Button, Text, TextInput};
use silverwave_gui::DocMetadata;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Shared seam between `TransportBar` and the shell.
#[derive(Debug, Default, Clone)]
pub struct TransportState {
    /// Panel -> shell: Evaluate pressed since last drain.
    pub eval_requested: bool,
    /// Panel -> shell: Halt pressed since last drain.
    pub halt_requested: bool,
    /// Panel -> shell: parsed CPS edit result (invalid input is an
    /// explicit error, never a silent state change).
    pub cps_edit: Option<Result<f64, String>>,
    /// Shell -> panel: cycle readout text.
    pub cycle_label: String,
    /// Shell -> panel: CPU% readout text.
    pub cpu_label: String,
    /// Shell -> panel: `@title/@by/@genre` readout text.
    pub title_label: String,
    /// Shell -> panel: push this value into the CPS field.
    pub cps_value: Option<f64>,
}

/// Parses CPS field text. Rejects non-numeric, non-finite, and
/// non-positive values with an explicit message (engine guard mirrored).
pub fn parse_cps(text: &str) -> Result<f64, String> {
    match text.trim().parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => Ok(v),
        Ok(v) => Err(format!("invalid cps {v}: must be positive and finite")),
        Err(_) => Err(format!("invalid cps `{}`: expected a number", text.trim())),
    }
}

/// Formats a `DocMetadata` header for the transport title readout.
pub fn metadata_label(m: &DocMetadata) -> String {
    let mut parts = Vec::new();
    if let Some(t) = &m.title {
        parts.push(t.clone());
    }
    if let Some(b) = &m.by {
        parts.push(format!("@{b}"));
    }
    if let Some(g) = &m.genre {
        parts.push(g.clone());
    }
    parts.join(" · ")
}

/// Transport bar widget (manual row layout over concrete children).
pub struct TransportBar {
    eval_btn: Button,
    halt_btn: Button,
    cps_input: TextInput,
    cycle_text: Text,
    cpu_text: Text,
    title_text: Text,
    state: Arc<Mutex<TransportState>>,
    child_rects: [Rect; 6],
    applied_cycle: String,
    applied_cpu: String,
    applied_title: String,
}

impl TransportBar {
    /// Creates the bar; returns widget + shared state.
    pub fn new(initial_cps: f64) -> (Self, Arc<Mutex<TransportState>>) {
        let state = Arc::new(Mutex::new(TransportState {
            cycle_label: "cycle 0.000".to_string(),
            cpu_label: "cpu --%".to_string(),
            ..TransportState::default()
        }));
        (
            Self {
                eval_btn: Button::new("▶ Evaluate").primary(true),
                halt_btn: Button::new("■ Halt"),
                cps_input: TextInput::new("CPS").value(format!("{initial_cps}")),
                cycle_text: Text::new("cycle 0.000"),
                cpu_text: Text::new("cpu --%"),
                title_text: Text::new(""),
                state: Arc::clone(&state),
                child_rects: [Rect::default(); 6],
                applied_cycle: "cycle 0.000".to_string(),
                applied_cpu: "cpu --%".to_string(),
                applied_title: String::new(),
            },
            state,
        )
    }

    /// Shared state handle.
    pub fn state(&self) -> Arc<Mutex<TransportState>> {
        Arc::clone(&self.state)
    }

    /// Current CPS field text (headless driving/tests).
    pub fn cps_text(&self) -> &str {
        &self.cps_input.value
    }

    /// Types into the CPS field directly (headless driving).
    pub fn type_cps(&mut self, text: &str) {
        self.cps_input.set_value(text.to_string());
    }

    /// Presses Evaluate programmatically (headless driving).
    pub fn drive_evaluate(&mut self) {
        // Button activation is event-driven; mirror into shared directly.
        if let Ok(mut s) = self.state.lock() {
            s.eval_requested = true;
        }
    }

    fn apply_labels(&mut self) -> bool {
        let (cycle, cpu, title, cps_value) = {
            let Ok(s) = self.state.lock() else {
                return false;
            };
            (
                s.cycle_label.clone(),
                s.cpu_label.clone(),
                s.title_label.clone(),
                s.cps_value,
            )
        };
        let mut changed = false;
        if cycle != self.applied_cycle {
            self.cycle_text.set_content(cycle.clone());
            self.applied_cycle = cycle;
            changed = true;
        }
        if cpu != self.applied_cpu {
            self.cpu_text.set_content(cpu.clone());
            self.applied_cpu = cpu;
            changed = true;
        }
        if title != self.applied_title {
            self.title_text.set_content(title.clone());
            self.applied_title = title;
            changed = true;
        }
        if let Some(v) = cps_value {
            let text = format!("{v}");
            if self.cps_input.value != text {
                self.cps_input.set_value(text);
                changed = true;
            }
        }
        changed
    }
}

const BAR_H_PT: f32 = 36.0;

impl Widget for TransportBar {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        let w = if c.max_size.x.is_finite() && c.max_size.x > 0.0 {
            c.max_size.x
        } else {
            640.0 * cx.scale
        };
        Vec2::new(w, BAR_H_PT * cx.scale)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        let s = cx.scale;
        let y = bounds.origin.y;
        let h = bounds.height();
        let mut x = bounds.origin.x;
        let widths = [130.0 * s, 90.0 * s, 90.0 * s, 130.0 * s, 90.0 * s];
        let mut rects = [Rect::default(); 6];
        for (i, w) in widths.iter().enumerate() {
            let w = (*w).min(bounds.origin.x + bounds.width() - x).max(0.0);
            rects[i] = Rect::new(x, y, w, h);
            x += w;
        }
        rects[5] = Rect::new(x, y, (bounds.origin.x + bounds.width() - x).max(0.0), h);
        self.child_rects = rects;
        let mut ccx = LayoutContext {
            hot: cx.hot,
            scale: s,
        };
        ccx.layout_child(&mut self.eval_btn, rects[0]);
        ccx.layout_child(&mut self.halt_btn, rects[1]);
        ccx.layout_child(&mut self.cps_input, rects[2]);
        ccx.layout_child(&mut self.cycle_text, rects[3]);
        ccx.layout_child(&mut self.cpu_text, rects[4]);
        ccx.layout_child(&mut self.title_text, rects[5]);
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        for i in (0..6).rev() {
            let r = self.child_rects[i];
            if let Some(pos) = cx.event.position() {
                if !r.contains(pos) {
                    continue;
                }
            }
            let mut child_cx = EventContext {
                event: cx.event,
                bounds: r,
                scale: cx.scale,
            };
            let resp = match i {
                0 => self.eval_btn.event(&mut child_cx),
                1 => self.halt_btn.event(&mut child_cx),
                2 => self.cps_input.event(&mut child_cx),
                3 => self.cycle_text.event(&mut child_cx),
                4 => self.cpu_text.event(&mut child_cx),
                _ => self.title_text.event(&mut child_cx),
            };
            if resp != EventResponse::Ignored {
                return resp;
            }
        }
        EventResponse::Ignored
    }

    fn tick(&mut self, _dt: Duration) -> bool {
        let mut dirty = self.apply_labels();
        let mut eval = false;
        let mut halt = false;
        if self.eval_btn.take_activated() {
            eval = true;
        }
        if self.halt_btn.take_activated() {
            halt = true;
        }
        let mut cps_edit = None;
        if self.cps_input.take_edited() {
            cps_edit = Some(parse_cps(&self.cps_input.value.clone()));
            dirty = true;
        }
        if eval || halt || cps_edit.is_some() {
            if let Ok(mut s) = self.state.lock() {
                s.eval_requested |= eval;
                s.halt_requested |= halt;
                if cps_edit.is_some() {
                    s.cps_edit = cps_edit;
                }
            }
            dirty = true;
        }
        dirty
    }

    fn debug_name(&self) -> &'static str {
        "TransportBar"
    }

    fn child_count(&self) -> usize {
        6
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        match i {
            0 => Some(&self.eval_btn),
            1 => Some(&self.halt_btn),
            2 => Some(&self.cps_input),
            3 => Some(&self.cycle_text),
            4 => Some(&self.cpu_text),
            5 => Some(&self.title_text),
            _ => None,
        }
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        match i {
            0 => Some(&mut self.eval_btn),
            1 => Some(&mut self.halt_btn),
            2 => Some(&mut self.cps_input),
            3 => Some(&mut self.cycle_text),
            4 => Some(&mut self.cpu_text),
            5 => Some(&mut self.title_text),
            _ => None,
        }
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        self.child_rects.get(i).copied()
    }
}
