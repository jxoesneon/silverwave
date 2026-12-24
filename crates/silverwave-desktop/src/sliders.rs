//! Inline slider rows (spec §4.5): one Martensite `Slider` row per
//! `WidgetDescriptor` from the last evaluation. Drags are polled in
//! `tick`, handed to the shell, which calls `DesktopBackend::drag_slider`
//! and applies the returned `SliderPatch` to the editor (zero re-eval,
//! `eval_generation` unchanged).

use crate::editor::contrast_safe_stroke;
use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, LayoutConstraints, LayoutContext, PaintContext, Rect, Widget,
};
use martensite::widgets::{Slider, Text};
use silverwave_gui::{ModulationRingOverlay, WidgetDescriptor, WidgetId as SwWidgetId};
use silverwave_viz::RgbaColor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Shared seam between `SliderPanel` and the shell.
#[derive(Debug, Default, Clone)]
pub struct SliderPanelState {
    /// Descriptors from the latest `EvalOutcome` (shell-written).
    pub descriptors: Vec<WidgetDescriptor>,
    /// Modulation delta for the ring overlay, when a lane is active.
    pub modulation_delta: Option<f64>,
    /// Panel -> shell: queued `(widget_id, value)` drags.
    pub changed: Vec<(SwWidgetId, f64)>,
}

/// One slider row: label + `Slider` + numeric readout, manual layout
/// (SplitView-style concrete children, no downcasting needed).
pub struct SliderRow {
    desc: WidgetDescriptor,
    label: Text,
    slider: Slider,
    readout: Text,
    last_applied: f64,
    modulation_delta: Option<f64>,
    bounds: Rect,
    child_rects: [Rect; 3],
}

impl SliderRow {
    /// Builds a row for `desc`.
    pub fn new(desc: WidgetDescriptor) -> Self {
        let step = if desc.step > 0.0 {
            desc.step
        } else {
            f64::EPSILON
        };
        let slider = Slider::new(desc.min, desc.max)
            .step(step)
            .with_value(desc.value);
        let value = slider.value();
        Self {
            label: Text::new(format!("slider_{}", desc.id)),
            slider,
            readout: Text::new(format_value(value)),
            last_applied: value,
            desc: desc.clone(),
            modulation_delta: None,
            bounds: Rect::default(),
            child_rects: [Rect::default(); 3],
        }
    }

    /// SilverWave widget id (never converted from Martensite ids).
    pub fn widget_id(&self) -> SwWidgetId {
        self.desc.id
    }

    /// Current slider value.
    pub fn value(&self) -> f64 {
        self.slider.value()
    }

    /// Sets the value programmatically (engine/clamp sync; no drag queued).
    pub fn set_value(&mut self, v: f64) {
        self.slider.set_value(v);
        self.last_applied = self.slider.value();
        self.readout.set_content(format_value(self.last_applied));
    }

    /// Sets the modulation-lane delta for the ring overlay.
    pub fn set_modulation(&mut self, delta: Option<f64>) {
        self.modulation_delta = delta;
    }

    /// Polls the drag seam: `Some(v)` once per distinct value.
    pub fn take_changed(&mut self) -> Option<f64> {
        let v = self.slider.value();
        if (v - self.last_applied).abs() > f64::EPSILON {
            self.last_applied = v;
            self.readout.set_content(format_value(v));
            Some(v)
        } else {
            None
        }
    }

    /// Descriptor this row is bound to.
    pub fn descriptor(&self) -> &WidgetDescriptor {
        &self.desc
    }
}

fn format_value(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

const ROW_H_PT: f32 = 28.0;
const LABEL_W_PT: f32 = 84.0;
const VALUE_W_PT: f32 = 72.0;

impl Widget for SliderRow {
    fn measure(&mut self, _cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        let w = if c.max_size.x.is_finite() && c.max_size.x > 0.0 {
            c.max_size.x
        } else {
            320.0 * _cx.scale
        };
        Vec2::new(w, ROW_H_PT * _cx.scale)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        let s = cx.scale;
        let label_w = (LABEL_W_PT * s).min(bounds.width());
        let value_w = (VALUE_W_PT * s).min((bounds.width() - label_w).max(0.0));
        let slider_w = bounds.width() - label_w - value_w;
        let y = bounds.origin.y;
        let h = bounds.height();
        self.child_rects = [
            Rect::new(bounds.origin.x, y, label_w, h),
            Rect::new(bounds.origin.x + label_w, y, slider_w.max(0.0), h),
            Rect::new(bounds.origin.x + label_w + slider_w.max(0.0), y, value_w, h),
        ];
        let mut ccx = LayoutContext {
            hot: cx.hot,
            scale: s,
        };
        for (i, r) in self.child_rects.iter().enumerate() {
            match i {
                0 => ccx.layout_child(&mut self.label, *r),
                1 => ccx.layout_child(&mut self.slider, *r),
                _ => ccx.layout_child(&mut self.readout, *r),
            }
        }
    }

    fn paint_overlay(&self, cx: &mut PaintContext) {
        let Some(delta) = self.modulation_delta else {
            return;
        };
        if self.child_rects[1].width() <= 0.0 {
            return;
        }
        let ring = ModulationRingOverlay::from_values(
            &self.desc,
            delta,
            RgbaColor::new(255, 202, 40, 255),
        );
        let sr = self.child_rects[1];
        let frac = ((self.slider.value() - self.desc.min)
            / (self.desc.max - self.desc.min).max(f64::EPSILON))
        .clamp(0.0, 1.0) as f32;
        let tx = sr.origin.x + frac * sr.width();
        let cy = sr.origin.y + sr.height() * 0.5;
        let rad = (sr.height() * 0.45).min(14.0 * cx.scale);
        let mut b = martensite::core::PathBuilder::new();
        let steps = 16;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let a = ring.start_angle_rad + (ring.end_angle_rad - ring.start_angle_rad) * t;
            let p = kurbo::Point::new(f64::from(tx + rad * a.cos()), f64::from(cy + rad * a.sin()));
            if i == 0 {
                b.move_to(p);
            } else {
                b.line_to(p);
            }
        }
        cx.list.push_stroke_path(
            b.build(),
            2.0 * cx.scale,
            contrast_safe_stroke(cx.theme, [255, 202, 40, 255]),
        );
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        // Forward positionally to the three children.
        for i in (0..3).rev() {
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
                0 => self.label.event(&mut child_cx),
                1 => self.slider.event(&mut child_cx),
                _ => self.readout.event(&mut child_cx),
            };
            if resp != EventResponse::Ignored {
                return resp;
            }
        }
        EventResponse::Ignored
    }

    fn debug_name(&self) -> &'static str {
        "SliderRow"
    }

    fn child_count(&self) -> usize {
        3
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        match i {
            0 => Some(&self.label),
            1 => Some(&self.slider),
            2 => Some(&self.readout),
            _ => None,
        }
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        match i {
            0 => Some(&mut self.label),
            1 => Some(&mut self.slider),
            2 => Some(&mut self.readout),
            _ => None,
        }
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        self.child_rects.get(i).copied()
    }
}

/// Column of slider rows rebuilt from shared-state descriptors.
pub struct SliderPanel {
    rows: Vec<SliderRow>,
    state: Arc<Mutex<SliderPanelState>>,
    bounds: Rect,
    row_rects: Vec<Rect>,
    built_signature: Vec<(SwWidgetId, u64)>,
}

impl SliderPanel {
    /// Creates an empty panel; returns widget + shared state.
    pub fn new() -> (Self, Arc<Mutex<SliderPanelState>>) {
        let state = Arc::new(Mutex::new(SliderPanelState::default()));
        (
            Self {
                rows: Vec::new(),
                state: Arc::clone(&state),
                bounds: Rect::default(),
                row_rects: Vec::new(),
                built_signature: Vec::new(),
            },
            state,
        )
    }

    /// Shared state handle.
    pub fn state(&self) -> Arc<Mutex<SliderPanelState>> {
        Arc::clone(&self.state)
    }

    /// Number of rows.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Sets a row's slider value directly (tests/headless driving).
    pub fn drive_row(&mut self, index: usize, v: f64) {
        if let Some(r) = self.rows.get_mut(index) {
            r.slider.set_value(v);
        }
    }

    fn signature(descs: &[WidgetDescriptor]) -> Vec<(SwWidgetId, u64)> {
        descs.iter().map(|d| (d.id, d.value.to_bits())).collect()
    }

    fn rebuild_if_needed(&mut self) -> bool {
        let (descs, modulation) = {
            let Ok(s) = self.state.lock() else {
                return false;
            };
            (s.descriptors.clone(), s.modulation_delta)
        };
        let mut changed = false;
        let sig = Self::signature(&descs);
        if sig != self.built_signature {
            // Preserve live slider positions across a descriptor refresh
            // with the same ids (engine clamp sync after drag).
            let mut old: Vec<(SwWidgetId, f64)> = self
                .rows
                .iter()
                .map(|r| (r.widget_id(), r.value()))
                .collect();
            self.rows = descs
                .into_iter()
                .map(|d| {
                    let mut row = SliderRow::new(d);
                    if let Some(pos) = old.iter().position(|(id, _)| *id == row.widget_id()) {
                        let v = old.swap_remove(pos).1;
                        // Only keep the live drag position when it differs
                        // from the descriptor's pre-drag value baseline:
                        // SliderRow::new already used desc.value; applying
                        // the polled position keeps the thumb where the
                        // user left it. take_changed was already drained
                        // into last_applied by poll in tick, so set_value
                        // here must not queue a second change.
                        row.set_value(v);
                    }
                    row
                })
                .collect();
            self.built_signature = sig;
            changed = true;
        }
        for r in &mut self.rows {
            r.set_modulation(modulation);
        }
        changed
    }
}

impl Default for SliderPanel {
    fn default() -> Self {
        Self::new().0
    }
}

impl Widget for SliderPanel {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        let _ = self.rebuild_if_needed();
        let w = if c.max_size.x.is_finite() && c.max_size.x > 0.0 {
            c.max_size.x
        } else {
            320.0 * cx.scale
        };
        let h = ROW_H_PT * cx.scale * self.rows.len() as f32;
        Vec2::new(w, h)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        let _ = self.rebuild_if_needed();
        let rh = ROW_H_PT * cx.scale;
        self.row_rects.clear();
        for (i, row) in self.rows.iter_mut().enumerate() {
            let r = Rect::new(
                bounds.origin.x,
                bounds.origin.y + rh * i as f32,
                bounds.width(),
                rh,
            );
            self.row_rects.push(r);
            cx.layout_child(row, r);
        }
    }

    fn tick(&mut self, _dt: Duration) -> bool {
        let rebuilt = self.rebuild_if_needed();
        let mut dirty = rebuilt;
        let mut changes = Vec::new();
        for row in &mut self.rows {
            if let Some(v) = row.take_changed() {
                changes.push((row.widget_id(), v));
                dirty = true;
            }
        }
        if !changes.is_empty() {
            if let Ok(mut s) = self.state.lock() {
                s.changed.extend(changes);
            }
        }
        dirty
    }

    fn debug_name(&self) -> &'static str {
        "SliderPanel"
    }

    fn child_count(&self) -> usize {
        self.rows.len()
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        self.rows.get(i).map(|r| r as &dyn Widget)
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        self.rows.get_mut(i).map(|r| r as &mut dyn Widget)
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        self.row_rects.get(i).copied().or_else(|| {
            if self.rows.is_empty() {
                None
            } else {
                let rh = self.bounds.height() / self.rows.len() as f32;
                Some(Rect::new(
                    self.bounds.origin.x,
                    self.bounds.origin.y + rh * i as f32,
                    self.bounds.width(),
                    rh,
                ))
            }
        })
    }
}
