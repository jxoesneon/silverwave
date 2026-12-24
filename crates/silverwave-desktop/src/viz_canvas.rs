//! `VizCanvas` custom widget + sized-viewport frame rendering (spec §4.4, §5).
//!
//! The shell owns each canvas's shared state (`Arc<Mutex<VizCanvasState>>`):
//! it rebuilds `commands` every tick with a `VizViewport` sized to the
//! canvas's last laid-out bounds (bypassing `ReplEngine`'s hard-coded
//! 800x200 default), then `paint` translates them 1:1. Pointer scrubbing
//! writes `scrub_cycle` into the same state for the shell to consume.

use crate::draw_translate;
use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, LayoutConstraints, LayoutContext, PaintContext, PointerButton,
    Rect, Widget, WidgetEvent,
};
use martensite::widgets::Tabs;
use silverwave_viz::{
    AudioTap, CycleTime, DrawCmd, PianorollOptions, PianorollRenderer, PitchwheelOptions,
    PitchwheelRenderer, ScopeOptions, ScopeRenderer, SilverWavePianoroll, SilverWavePitchwheel,
    SilverWaveScope, SilverWaveSpectrum, SilverWaveSpiral, SpectrumOptions, SpectrumRenderer,
    SpiralOptions, SpiralRenderer, VizHap, VizKind, VizViewport,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The four global viz kinds shown as tabs (spec §4.2 `VizDock`).
pub const GLOBAL_VIZ_KINDS: [VizKind; 4] = [
    VizKind::Pianoroll,
    VizKind::Punchcard,
    VizKind::Spiral,
    VizKind::Pitchwheel,
];

/// Tab labels parallel to [`GLOBAL_VIZ_KINDS`].
pub const GLOBAL_VIZ_LABELS: [&str; 4] = ["Pianoroll", "Punchcard", "Spiral", "Pitchwheel"];

/// Shared mutable state behind one `VizCanvas`.
#[derive(Debug, Clone)]
pub struct VizCanvasState {
    /// Kind this canvas renders.
    pub kind: VizKind,
    /// Last frame's commands (device-pixel coincides with `bounds`).
    pub commands: Vec<DrawCmd>,
    /// Last laid-out bounds.
    pub bounds: Rect,
    /// Cycle at last render (scrub/playhead reference).
    pub last_now: CycleTime,
    /// User scrub position, when set.
    pub scrub_cycle: Option<CycleTime>,
}

impl VizCanvasState {
    /// Creates empty state for `kind`.
    pub fn new(kind: VizKind) -> Self {
        Self {
            kind,
            commands: Vec::new(),
            bounds: Rect::default(),
            last_now: 0.0,
            scrub_cycle: None,
        }
    }
}

/// Builds a `VizViewport` from device-pixel bounds (spec §4.4: the widget
/// sets the viewport to its bounds so renderers emit in device pixels).
pub fn viewport_for_bounds(bounds: Rect, scale: f32) -> VizViewport {
    let defaults = VizViewport::default();
    VizViewport {
        width: bounds.width().max(1.0),
        height: bounds.height().max(1.0),
        dpi_scale: if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        },
        ..defaults
    }
}

/// Renders one frame of `kind` from `haps` at `now` with a sized
/// `viewport`. Scope/Spectrum require an `AudioTap`; without one they
/// honestly render empty (spec §5 step 5).
pub fn render_frame(
    kind: VizKind,
    haps: &[VizHap],
    now: CycleTime,
    viewport: &VizViewport,
    tap: Option<&dyn AudioTap>,
) -> Vec<DrawCmd> {
    match kind {
        VizKind::Pianoroll => {
            SilverWavePianoroll::render_pianoroll(haps, now, &PianorollOptions::default(), viewport)
        }
        VizKind::Punchcard => {
            SilverWavePianoroll::render_punchcard(haps, now, &PianorollOptions::default(), viewport)
        }
        VizKind::Spiral => {
            SilverWaveSpiral::render_spiral(haps, now, &SpiralOptions::default(), viewport)
        }
        VizKind::Pitchwheel => SilverWavePitchwheel::render_pitchwheel(
            haps,
            now,
            &PitchwheelOptions::default(),
            viewport,
        ),
        VizKind::Scope => match tap {
            Some(t) => {
                let mut samples = vec![0.0f32; 512];
                let n = t.read_time_domain(&mut samples);
                samples.truncate(n);
                SilverWaveScope::render_scope(&samples, &ScopeOptions::default(), viewport)
            }
            None => Vec::new(),
        },
        VizKind::Spectrum => match tap {
            Some(t) => {
                let mut bins = vec![0.0f32; 256];
                let sr = t.read_spectrum_db(&mut bins);
                SilverWaveSpectrum::render_spectrum(
                    &bins,
                    sr,
                    &SpectrumOptions::default(),
                    viewport,
                )
            }
            None => Vec::new(),
        },
    }
}

/// Custom viz surface widget. Paints its shared commands; pointer scrub
/// sets `scrub_cycle` in shared state.
pub struct VizCanvas {
    state: Arc<Mutex<VizCanvasState>>,
}

impl VizCanvas {
    /// Creates a canvas with fresh shared state, returning a clone of the
    /// state handle for the shell.
    pub fn new(kind: VizKind) -> (Self, Arc<Mutex<VizCanvasState>>) {
        let state = Arc::new(Mutex::new(VizCanvasState::new(kind)));
        (
            Self {
                state: Arc::clone(&state),
            },
            state,
        )
    }

    /// Wraps an existing shared state.
    pub fn with_state(state: Arc<Mutex<VizCanvasState>>) -> Self {
        Self { state }
    }

    /// Shared state handle.
    pub fn state(&self) -> Arc<Mutex<VizCanvasState>> {
        Arc::clone(&self.state)
    }
}

fn clamp_dim(v: f32, min: f32, max: f32) -> f32 {
    let hi = if max.is_finite() && max > 0.0 {
        max
    } else {
        f32::MAX
    };
    v.clamp(min.max(0.0), hi)
}

impl Widget for VizCanvas {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        // Default 480x180 logical, scaled; aspect-clamped to constraints.
        let w = clamp_dim(480.0 * cx.scale, c.min_size.x, c.max_size.x);
        let h = clamp_dim(180.0 * cx.scale, c.min_size.y, c.max_size.y);
        Vec2::new(w, h)
    }

    fn layout(&mut self, _cx: &mut LayoutContext, bounds: Rect) {
        if let Ok(mut s) = self.state.lock() {
            s.bounds = bounds;
        }
    }

    fn paint(&self, cx: &mut PaintContext) {
        if let Ok(s) = self.state.lock() {
            // Commands were rendered against bounds-sized viewport: 1:1.
            draw_translate::translate(&s.commands, cx.bounds, 1.0, cx.list);
        }
    }

    fn paint_overlay(&self, cx: &mut PaintContext) {
        if let Ok(s) = self.state.lock() {
            if let Some(scrub) = s.scrub_cycle {
                // Playhead at scrub position within [now-8, now+8].
                let frac = ((scrub - (s.last_now - 8.0)) / 16.0).clamp(0.0, 1.0) as f32;
                let x = cx.bounds.origin.x + frac * cx.bounds.width();
                let r = kurbo::Rect::new(
                    f64::from(x),
                    f64::from(cx.bounds.origin.y),
                    f64::from(x + cx.pt(2.0)),
                    f64::from(cx.bounds.origin.y + cx.bounds.height()),
                );
                cx.list.push_fill_rect(r, [255, 255, 255, 200]);
            }
        }
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        match cx.event {
            WidgetEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
                count,
            } => {
                if *count >= 2 {
                    if let Ok(mut s) = self.state.lock() {
                        s.scrub_cycle = None;
                    }
                    return EventResponse::Handled;
                }
                self.scrub_to(*position, cx.bounds);
                EventResponse::CapturePointer
            }
            WidgetEvent::PointerMoved { position } => {
                let scrubbing = self
                    .state
                    .lock()
                    .map(|s| s.scrub_cycle.is_some())
                    .unwrap_or(false);
                if scrubbing {
                    self.scrub_to(*position, cx.bounds);
                    EventResponse::Handled
                } else {
                    EventResponse::Ignored
                }
            }
            WidgetEvent::PointerReleased { .. } => EventResponse::ReleasePointer,
            _ => EventResponse::Ignored,
        }
    }

    fn tick(&mut self, _dt: Duration) -> bool {
        false
    }

    fn debug_name(&self) -> &'static str {
        "VizCanvas"
    }
}

impl VizCanvas {
    fn scrub_to(&self, pos: Vec2, bounds: Rect) {
        if bounds.width() <= 0.0 {
            return;
        }
        let frac = ((pos.x - bounds.origin.x) / bounds.width()).clamp(0.0, 1.0) as f64;
        if let Ok(mut s) = self.state.lock() {
            s.scrub_cycle = Some(s.last_now - 8.0 + frac * 16.0);
        }
    }
}

/// Shared state for the viz tab strip.
#[derive(Debug, Clone)]
pub struct VizTabsState {
    /// Selected tab index into `GLOBAL_VIZ_KINDS`.
    pub selected: usize,
    /// Per-kind canvas states (parallel to `GLOBAL_VIZ_KINDS`).
    pub canvases: Vec<Arc<Mutex<VizCanvasState>>>,
}

impl VizTabsState {
    /// Currently selected kind.
    pub fn selected_kind(&self) -> VizKind {
        GLOBAL_VIZ_KINDS[self.selected.min(GLOBAL_VIZ_KINDS.len() - 1)]
    }
}

/// `Tabs[Pianoroll | Punchcard | Spiral | Pitchwheel]` wrapper whose ticks
/// sync the stock `Tabs` selection from shared state.
pub struct VizTabsPanel {
    tabs: Tabs,
    state: Arc<Mutex<VizTabsState>>,
    /// Last selection both sides agreed on. `tick` compares each side
    /// against this: whichever moved since the last sync wins, so a
    /// user click on the stock `Tabs` is not immediately reverted by
    /// the shared state, and an external write (View ▸ Next viz tab)
    /// is not immediately reverted by the stock widget.
    last_synced: usize,
}

impl VizTabsPanel {
    /// Builds the panel; returns the widget and shared state handle.
    pub fn new() -> (Self, Arc<Mutex<VizTabsState>>) {
        let mut canvases = Vec::new();
        let mut tabs = Tabs::new();
        for (kind, label) in GLOBAL_VIZ_KINDS.iter().zip(GLOBAL_VIZ_LABELS) {
            let (canvas, st) = VizCanvas::new(*kind);
            canvases.push(st);
            tabs = tabs.tab(label, canvas);
        }
        let state = Arc::new(Mutex::new(VizTabsState {
            selected: 0,
            canvases,
        }));
        (
            Self {
                tabs,
                state: Arc::clone(&state),
                last_synced: 0,
            },
            state,
        )
    }

    /// Shared state handle.
    pub fn state(&self) -> Arc<Mutex<VizTabsState>> {
        Arc::clone(&self.state)
    }
}

impl Default for VizTabsPanel {
    fn default() -> Self {
        Self::new().0
    }
}

macro_rules! delegate_to_tabs {
    () => {
        fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
            <Tabs as Widget>::measure(&mut self.tabs, cx, c)
        }
        fn layout(&mut self, cx: &mut LayoutContext, b: Rect) {
            <Tabs as Widget>::layout(&mut self.tabs, cx, b);
        }
        fn paint(&self, cx: &mut PaintContext) {
            <Tabs as Widget>::paint(&self.tabs, cx);
        }
        fn paint_overlay(&self, cx: &mut PaintContext) {
            <Tabs as Widget>::paint_overlay(&self.tabs, cx);
        }
        fn event(&mut self, cx: &mut EventContext) -> EventResponse {
            <Tabs as Widget>::event(&mut self.tabs, cx)
        }
        fn child_count(&self) -> usize {
            <Tabs as Widget>::child_count(&self.tabs)
        }
        fn child(&self, i: usize) -> Option<&dyn Widget> {
            <Tabs as Widget>::child(&self.tabs, i)
        }
        fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
            <Tabs as Widget>::child_mut(&mut self.tabs, i)
        }
        fn child_bounds(&self, i: usize) -> Option<Rect> {
            <Tabs as Widget>::child_bounds(&self.tabs, i)
        }
        fn debug_name(&self) -> &'static str {
            "VizTabsPanel"
        }
    };
}

impl Widget for VizTabsPanel {
    delegate_to_tabs!();

    fn tick(&mut self, _dt: Duration) -> bool {
        let tabs_selected = self.tabs.selected();
        if let Ok(mut s) = self.state.lock() {
            // External write (menu/shell) moved shared state first.
            if s.selected != self.last_synced && s.selected < s.canvases.len() {
                self.tabs.activate(s.selected);
                self.last_synced = s.selected;
                return true;
            }
            // User clicked the stock Tabs: adopt its selection.
            if tabs_selected != self.last_synced {
                s.selected = tabs_selected;
                self.last_synced = tabs_selected;
                return true;
            }
        }
        false
    }
}
