//! Interactive tour dock panel (spec §4.7): `ListView` over
//! `silverwave_gui::InteractiveTour` stages. The shell calls
//! `verify_and_advance` on each successful evaluation; this panel
//! rebuilds its rows whenever the stage changes.

use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, LayoutConstraints, LayoutContext, Rect, Widget,
};
use martensite::widgets::ListView;
use silverwave_gui::{InteractiveTour, TourStage};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Shared seam between `TourPanel` and the shell.
#[derive(Debug, Clone)]
pub struct TourState {
    /// The canonical 5-stage tour.
    pub tour: InteractiveTour,
}

impl Default for TourState {
    fn default() -> Self {
        Self {
            tour: InteractiveTour::new(),
        }
    }
}

impl TourState {
    /// Resets the tour to stage 1.
    pub fn reset(&mut self) {
        self.tour = InteractiveTour::new();
    }

    /// Delegates to `InteractiveTour::verify_and_advance`.
    pub fn verify_and_advance(&mut self, code: &str) -> bool {
        self.tour.verify_and_advance(code)
    }
}

/// One list row for a stage, with completion/current markers.
pub fn stage_label(stage: &TourStage, is_current: bool) -> String {
    let marker = if stage.completed {
        "[done]"
    } else if is_current {
        "[>]"
    } else {
        "[ ]"
    };
    format!("{marker} {}", stage.title)
}

/// All row labels for a tour state.
pub fn stage_labels(tour: &InteractiveTour) -> Vec<String> {
    tour.stages
        .iter()
        .enumerate()
        .map(|(i, s)| stage_label(s, i == tour.current_stage))
        .collect()
}

/// Tour panel widget wrapping a `ListView`.
pub struct TourPanel {
    list: ListView,
    state: Arc<Mutex<TourState>>,
    bounds: Rect,
    built_stage: usize,
    built_done: u8,
}

impl TourPanel {
    /// Creates the panel; returns widget + shared state.
    pub fn new() -> (Self, Arc<Mutex<TourState>>) {
        let state = Arc::new(Mutex::new(TourState::default()));
        let labels = {
            let s = state.lock().unwrap();
            stage_labels(&s.tour)
        };
        (
            Self {
                list: ListView::new().items(labels),
                state: Arc::clone(&state),
                bounds: Rect::default(),
                built_stage: 0,
                built_done: 0,
            },
            state,
        )
    }

    /// Shared state handle.
    pub fn state(&self) -> Arc<Mutex<TourState>> {
        Arc::clone(&self.state)
    }

    /// Visible row count (tests).
    pub fn item_count(&self) -> usize {
        self.list.item_count()
    }
}

impl Default for TourPanel {
    fn default() -> Self {
        Self::new().0
    }
}

impl Widget for TourPanel {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        self.list.measure(cx, c)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        cx.layout_child(&mut self.list, bounds);
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        let mut child_cx = EventContext {
            event: cx.event,
            bounds: self.bounds,
            scale: cx.scale,
        };
        self.list.event(&mut child_cx)
    }

    fn tick(&mut self, _dt: Duration) -> bool {
        let (stage, done, labels) = {
            let Ok(s) = self.state.lock() else {
                return false;
            };
            let done = s.tour.stages.iter().filter(|x| x.completed).count() as u8;
            (s.tour.current_stage, done, stage_labels(&s.tour))
        };
        if stage != self.built_stage || done != self.built_done {
            self.list.set_items(labels);
            self.built_stage = stage;
            self.built_done = done;
            return true;
        }
        false
    }

    fn debug_name(&self) -> &'static str {
        "TourPanel"
    }

    fn child_count(&self) -> usize {
        1
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        if i == 0 { Some(&self.list) } else { None }
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        if i == 0 { Some(&mut self.list) } else { None }
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        if i == 0 { Some(self.bounds) } else { None }
    }
}
