//! `SilverWaveShell` root widget (spec §3.2, §4.2, §5): a `Flex` column
//! delegate `[MenuBar, TransportBar, ShareExportPanel, MainSplit,
//! StatusBar]` implementing the full child protocol by delegating to the
//! inner `Flex`. The main split is a `DockHost` (blessed `DockTree` over
//! a `SplitView`) with editor+sliders on the left and viz/side tabs on
//! the right.
//!
//! Reactive bridge: the shell owns the normative signals
//! (`sig_source`, `sig_cps`, `sig_cycle`, `sig_generation`, `sig_widgets`,
//! `sig_diagnostics`, `sig_meters`, `sig_playing` memo). Panels poll their
//! stock-widget seams in their own `tick` into shared state; the shell
//! reconciles widget -> signal and signal -> widget once per tick inside
//! one `batch()` (spec §3.2 — signals are NOT auto-bound).
//!
//! In the runner, `WidgetArena::tick` recurses into internal children, so
//! `SilverWaveShell::tick` is reconcile-only. Headless direct-widget
//! tests call [`SilverWaveShell::pump`], which ticks the subtree first.

use crate::backend::{BackendEvent, BackendKind, DesktopBackend, InProcessBackend};
use crate::daemon_client::DaemonBackend;
use crate::editor::{EditorCommand, EditorPane, EditorShared, apply_patch_to_text};
use crate::sliders::{SliderPanel, SliderPanelState};
use crate::tour::{TourPanel, TourState};
use crate::tracker::{TrackerGrid, TrackerState, regen_code, view_from_source};
use crate::transport::{TransportBar, TransportState, metadata_label};
use crate::viz_canvas::{
    VizCanvas, VizCanvasState, VizTabsPanel, VizTabsState, render_frame, viewport_for_bounds,
};
use glam::Vec2;
use martensite::blessed::{DockPanel, DockTree, SplitDirection};
use martensite::core::{
    EventContext, EventResponse, LayoutConstraints, LayoutContext, OverlayLayer, PaintContext,
    Rect, Widget, WidgetEvent,
};
use martensite::reactive::{Memo, Signal, batch};
use martensite::theme::tokens::{default_dark, default_light};
use martensite::theme::{Oklab, Theme, ThemeToken, TokenKey};
use martensite::widgets::{
    Button, Flex, ListView, MenuBar, MenuItem, MenuPath, SplitView, StatusBar, TabActivation, Tabs,
    Text, TextInput,
};
use silverwave_gui::{
    ByteSpan, FrontendCapabilities, InlineVizAnchor, NativeFrontend, ReplCommand, ReplError,
    ReplViewState, ShareCodec, SilverWaveShareCodec, WidgetDescriptor,
};
use silverwave_viz::{AudioExportFormat, VizFrame};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

/// Seed buffer shown on first launch.
pub const DEFAULT_SOURCE: &str = "s(\"bd sd hh cp\")";

/// The SilverWave themes: stock Martensite defaults with token
/// corrections for one conflict. Stock `MenuBar` paints its
/// hovered/focused button pill as a `DividerColor` *fill* under the
/// `TextColor` label, but the defaults pair badly: dark
/// `DividerColor l=0.62` renders `[129,135,142]`, only 3.24:1 under
/// the dark theme's `[236,243,250]` text (`InsufficientContrast`,
/// needs 4.5:1). The same token is also stroked as `Table` column
/// separators (needs 3:1 on `SurfaceColor`), so neither side can
/// move far alone. The joint fix: dark `TextColor l=1.0` (pure
/// white; contrast rises on every dark surface) + dark
/// `DividerColor l=0.55` — text-on-pill 4.95:1, stroke-on-surface
/// 3.29:1, both verified through the audit's sRGB8 pipeline. Light
/// needs no text change: `DividerColor l=0.64` gives 5.37:1 under
/// light text and 3.19:1 strokes on the light surface.
pub fn silverwave_theme(dark: bool) -> Theme {
    if dark {
        let mut theme = default_dark();
        theme.set(
            TokenKey::TextColor,
            ThemeToken::Color(Oklab {
                l: 1.0,
                a: -0.004,
                b: -0.012,
                alpha: 1.0,
            }),
        );
        theme.set(
            TokenKey::DividerColor,
            ThemeToken::Color(Oklab {
                l: 0.55,
                a: -0.004,
                b: -0.012,
                alpha: 1.0,
            }),
        );
        theme
    } else {
        let mut theme = default_light();
        theme.set(
            TokenKey::DividerColor,
            ThemeToken::Color(Oklab {
                l: 0.64,
                a: -0.002,
                b: -0.008,
                alpha: 1.0,
            }),
        );
        theme
    }
}

/// Normative shell signals (spec §3.2).
pub struct ShellSignals {
    /// Editor text shadow.
    pub source: Signal<String>,
    /// Cycles-per-second.
    pub cps: Signal<f64>,
    /// Authoritative cycle clock (per tick).
    pub cycle: Signal<f64>,
    /// Last successful evaluation generation.
    pub generation: Signal<u64>,
    /// Widget descriptors from the last evaluation.
    pub widgets: Signal<Vec<WidgetDescriptor>>,
    /// Diagnostics from the last failed evaluation.
    pub diagnostics: Signal<Vec<ReplError>>,
    /// Audio (RMS, peak) meters.
    pub meters: Signal<(f32, f32)>,
    /// Playing flag backing the memo.
    pub playing_flag: Signal<bool>,
    /// Memoized playing state.
    pub playing: Memo<bool>,
}

impl ShellSignals {
    /// Creates the signal set with initial values.
    pub fn new(source: String, cps: f64) -> Self {
        let playing_flag = Signal::new(false);
        let playing = Memo::new({
            let f = playing_flag.clone();
            move || f.get()
        });
        Self {
            source: Signal::new(source),
            cps: Signal::new(cps),
            cycle: Signal::new(0.0),
            generation: Signal::new(0),
            widgets: Signal::new(Vec::new()),
            diagnostics: Signal::new(Vec::new()),
            meters: Signal::new((0.0, 0.0)),
            playing_flag,
            playing,
        }
    }
}

/// Menu activation paths (indices follow construction order in `new`).
pub mod menu_paths {
    /// File > Evaluate.
    pub const EVALUATE: &[usize] = &[0, 0];
    /// File > Export audio…
    pub const EXPORT: &[usize] = &[0, 1];
    /// File > Share URL…
    pub const SHARE: &[usize] = &[0, 2];
    /// File > Quit.
    pub const QUIT: &[usize] = &[0, 4];
    /// Edit > Halt.
    pub const HALT: &[usize] = &[1, 0];
    /// Edit > Mute.
    pub const MUTE: &[usize] = &[1, 1];
    /// View > Toggle theme.
    pub const THEME: &[usize] = &[2, 0];
    /// View > Reset dock.
    pub const RESET_DOCK: &[usize] = &[2, 1];
    /// View > Next viz tab.
    pub const NEXT_VIZ: &[usize] = &[2, 2];
    /// View > Reset tour.
    pub const RESET_TOUR: &[usize] = &[2, 3];
}

/// Export/share action queued by the panel for the shell.
#[derive(Debug, Clone, PartialEq)]
pub enum ExportAction {
    /// Export audio bytes to `path`.
    Export {
        /// WAV/FLAC variant.
        format: AudioExportFormat,
        /// Number of cycles to render.
        cycles: f64,
        /// Destination path.
        path: String,
    },
    /// Load code from a share URL fragment.
    LoadShare {
        /// `#code=...` fragment (or bare payload).
        url: String,
    },
}

/// Shared state for the export/share dialog panel.
#[derive(Debug, Clone)]
pub struct ExportShared {
    /// Panel visible.
    pub open: bool,
    /// Selected export format.
    pub format: AudioExportFormat,
    /// Cycles text field contents.
    pub cycles_text: String,
    /// Destination path field contents.
    pub path_text: String,
    /// Share URL field contents.
    pub share_url: String,
    /// Panel -> shell action.
    pub action: Option<ExportAction>,
    /// Last export attempt result (bytes written or explicit error).
    pub last_result: Option<Result<usize, String>>,
}

impl Default for ExportShared {
    fn default() -> Self {
        Self {
            open: false,
            format: AudioExportFormat::WavPcm16,
            cycles_text: "4".to_string(),
            path_text: "silverwave-export.wav".to_string(),
            share_url: String::new(),
            action: None,
            last_result: None,
        }
    }
}

/// Shared state for `DockHost`.
#[derive(Debug, Clone)]
pub struct DockShared {
    /// Shell -> host: rebuild the default dock layout.
    pub reset_requested: bool,
    /// Current split ratio (0..1).
    pub ratio: f32,
    /// Panel count in the blessed tree (diagnostics/tests).
    pub panel_count: usize,
}

impl Default for DockShared {
    fn default() -> Self {
        Self {
            reset_requested: false,
            ratio: 0.6,
            panel_count: 2,
        }
    }
}

/// Shared anchor-strip state.
#[derive(Debug, Default, Clone)]
pub struct AnchorShared {
    /// Inline anchors from the last evaluation.
    pub anchors: Vec<InlineVizAnchor>,
    /// Per-anchor canvas states (parallel, capped).
    pub canvases: Vec<Arc<Mutex<VizCanvasState>>>,
}

// ---------- small wrapper panels (stock widgets + shared seams) ----------

struct MenuPanel {
    bar: MenuBar,
    state: Arc<Mutex<Vec<MenuPath>>>,
}

impl MenuPanel {
    fn new() -> (Self, Arc<Mutex<Vec<MenuPath>>>) {
        let state = Arc::new(Mutex::new(Vec::new()));
        let bar = MenuBar::new()
            .menu(
                "File",
                vec![
                    // No shortcut annotation: upstream Menu paints
                    // shortcuts at a hardcoded 11pt, below the 12pt
                    // paint-audit floor (no token drives it).
                    // Ctrl+Enter still evaluates (see editor.rs).
                    MenuItem::action("Evaluate"),
                    MenuItem::action("Export audio…"),
                    MenuItem::action("Share URL…"),
                    MenuItem::separator(),
                    MenuItem::action("Quit"),
                ],
            )
            .menu(
                "Edit",
                vec![MenuItem::action("Halt"), MenuItem::action("Mute")],
            )
            .menu(
                "View",
                vec![
                    MenuItem::action("Toggle theme"),
                    MenuItem::action("Reset dock"),
                    MenuItem::action("Next viz tab"),
                    MenuItem::action("Reset tour"),
                ],
            );
        (
            Self {
                bar,
                state: Arc::clone(&state),
            },
            state,
        )
    }
}

impl Widget for MenuPanel {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        <MenuBar as Widget>::measure(&mut self.bar, cx, c)
    }
    fn layout(&mut self, cx: &mut LayoutContext, b: Rect) {
        <MenuBar as Widget>::layout(&mut self.bar, cx, b);
    }
    fn paint(&self, cx: &mut PaintContext) {
        <MenuBar as Widget>::paint(&self.bar, cx);
    }
    fn paint_overlay(&self, cx: &mut PaintContext) {
        <MenuBar as Widget>::paint_overlay(&self.bar, cx);
    }
    fn sync_overlay(&mut self, overlay: &mut OverlayLayer) {
        // Without this forward the MenuBar popup never reaches the
        // arena overlay layer and menu items cannot activate.
        <MenuBar as Widget>::sync_overlay(&mut self.bar, overlay);
    }
    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        <MenuBar as Widget>::event(&mut self.bar, cx)
    }
    fn tick(&mut self, _dt: Duration) -> bool {
        if let Some(path) = self.bar.take_activated() {
            if let Ok(mut s) = self.state.lock() {
                s.push(path);
            }
            return true;
        }
        false
    }
    fn debug_name(&self) -> &'static str {
        "MenuPanel"
    }
    fn child_count(&self) -> usize {
        <MenuBar as Widget>::child_count(&self.bar)
    }
    fn child(&self, i: usize) -> Option<&dyn Widget> {
        <MenuBar as Widget>::child(&self.bar, i)
    }
    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        <MenuBar as Widget>::child_mut(&mut self.bar, i)
    }
    fn child_bounds(&self, i: usize) -> Option<Rect> {
        <MenuBar as Widget>::child_bounds(&self.bar, i)
    }
}

struct StatusPanel {
    bar: StatusBar,
    state: Arc<Mutex<String>>,
    applied: String,
}

impl StatusPanel {
    fn new() -> (Self, Arc<Mutex<String>>) {
        let state = Arc::new(Mutex::new("ready".to_string()));
        (
            Self {
                bar: StatusBar::new().message("ready"),
                state: Arc::clone(&state),
                applied: "ready".to_string(),
            },
            state,
        )
    }
}

impl Widget for StatusPanel {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        <StatusBar as Widget>::measure(&mut self.bar, cx, c)
    }
    fn layout(&mut self, cx: &mut LayoutContext, b: Rect) {
        <StatusBar as Widget>::layout(&mut self.bar, cx, b);
    }
    fn paint(&self, cx: &mut PaintContext) {
        <StatusBar as Widget>::paint(&self.bar, cx);
    }
    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        <StatusBar as Widget>::event(&mut self.bar, cx)
    }
    fn tick(&mut self, _dt: Duration) -> bool {
        if let Ok(s) = self.state.lock() {
            if *s != self.applied {
                self.bar.set_message(s.clone());
                self.applied = s.clone();
                return true;
            }
        }
        false
    }
    fn debug_name(&self) -> &'static str {
        "StatusPanel"
    }
    fn child_count(&self) -> usize {
        <StatusBar as Widget>::child_count(&self.bar)
    }
    fn child(&self, i: usize) -> Option<&dyn Widget> {
        <StatusBar as Widget>::child(&self.bar, i)
    }
    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        <StatusBar as Widget>::child_mut(&mut self.bar, i)
    }
    fn child_bounds(&self, i: usize) -> Option<Rect> {
        <StatusBar as Widget>::child_bounds(&self.bar, i)
    }
}

struct NamedListPanel {
    list: ListView,
    state: Arc<Mutex<Vec<String>>>,
    built: Vec<String>,
    bounds: Rect,
    name: &'static str,
}

impl NamedListPanel {
    fn new(name: &'static str, initial: Vec<String>) -> (Self, Arc<Mutex<Vec<String>>>) {
        let state = Arc::new(Mutex::new(initial.clone()));
        (
            Self {
                list: ListView::new().items(initial.clone()),
                state: Arc::clone(&state),
                built: initial,
                bounds: Rect::default(),
                name,
            },
            state,
        )
    }
}

impl Widget for NamedListPanel {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        self.list.measure(cx, c)
    }
    fn layout(&mut self, cx: &mut LayoutContext, b: Rect) {
        self.bounds = b;
        cx.layout_child(&mut self.list, b);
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
        if let Ok(s) = self.state.lock() {
            if *s != self.built {
                self.list.set_items(s.clone());
                self.built = s.clone();
                return true;
            }
        }
        false
    }
    fn debug_name(&self) -> &'static str {
        self.name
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

/// Slim inline-viz anchor gutter strip (M1 decision, spec §4.2): one small
/// canvas per anchor, rendered by the shell from `viz_haps_for_anchor`.
struct AnchorStrip {
    canvases: Vec<VizCanvas>,
    shared: Arc<Mutex<AnchorShared>>,
    bounds: Rect,
    rects: Vec<Rect>,
}

const ANCHOR_CAP: usize = 4;
const ANCHOR_H_PT: f32 = 56.0;

impl AnchorStrip {
    fn new() -> (Self, Arc<Mutex<AnchorShared>>) {
        let shared = Arc::new(Mutex::new(AnchorShared::default()));
        (
            Self {
                canvases: Vec::new(),
                shared: Arc::clone(&shared),
                bounds: Rect::default(),
                rects: Vec::new(),
            },
            shared,
        )
    }

    fn sync(&mut self) -> bool {
        let (anchors, states) = {
            let Ok(s) = self.shared.lock() else {
                return false;
            };
            (s.anchors.clone(), s.canvases.clone())
        };
        let want = anchors.len().min(ANCHOR_CAP);
        let mut changed = false;
        if self.canvases.len() != want {
            let mut next = Vec::with_capacity(want);
            for (i, anchor) in anchors.iter().take(want).enumerate() {
                let st = states
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(Mutex::new(VizCanvasState::new(anchor.kind))));
                next.push(VizCanvas::with_state(st));
            }
            self.canvases = next;
            changed = true;
        }
        changed
    }
}

impl Widget for AnchorStrip {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        let _ = self.sync();
        let w = if c.max_size.x.is_finite() && c.max_size.x > 0.0 {
            c.max_size.x
        } else {
            320.0 * cx.scale
        };
        Vec2::new(w, ANCHOR_H_PT * cx.scale * self.canvases.len() as f32)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        let _ = self.sync();
        self.rects.clear();
        let rh = ANCHOR_H_PT * cx.scale;
        for (i, cv) in self.canvases.iter_mut().enumerate() {
            let r = Rect::new(
                bounds.origin.x,
                bounds.origin.y + rh * i as f32,
                bounds.width(),
                rh,
            );
            self.rects.push(r);
            cx.layout_child(cv, r);
        }
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        for i in (0..self.canvases.len()).rev() {
            let Some(r) = self.rects.get(i).copied() else {
                continue;
            };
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
            let resp = self.canvases[i].event(&mut child_cx);
            if resp != EventResponse::Ignored {
                return resp;
            }
        }
        EventResponse::Ignored
    }

    fn tick(&mut self, _dt: Duration) -> bool {
        self.sync()
    }

    fn debug_name(&self) -> &'static str {
        "AnchorStrip"
    }

    fn child_count(&self) -> usize {
        self.canvases.len()
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        self.canvases.get(i).map(|c| c as &dyn Widget)
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        self.canvases.get_mut(i).map(|c| c as &mut dyn Widget)
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        self.rects.get(i).copied()
    }
}

/// Blessed-`DockTree`-backed host over a `SplitView` (M4). The tree is the
/// layout-of-record (split/merge via rebuild on ratio change/reset); the
/// `SplitView` is the interactive surface.
struct DockHost {
    split: SplitView,
    tree: DockTree,
    shared: Arc<Mutex<DockShared>>,
}

impl DockHost {
    fn new(
        first: impl Widget + 'static,
        second: impl Widget + 'static,
        shared: Arc<Mutex<DockShared>>,
    ) -> Self {
        let split = SplitView::horizontal()
            .first(first)
            .second(second)
            .minimums(0.15);
        let mut host = Self {
            split,
            tree: DockTree::new(),
            shared,
        };
        host.rebuild_tree();
        host
    }

    fn rebuild_tree(&mut self) {
        let ratio = self.split.get_ratio() as f64;
        let mut tree = DockTree::new();
        let root = tree.insert_root(DockPanel::new(1, "Editor"));
        let _ = tree.split_leaf(
            root,
            SplitDirection::Vertical,
            ratio.clamp(0.05, 0.95),
            DockPanel::new(2, "Visuals"),
        );
        self.tree = tree;
        if let Ok(mut s) = self.shared.lock() {
            s.ratio = self.split.get_ratio();
            s.panel_count = self.tree.panel_count();
        }
    }
}

impl Widget for DockHost {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        <SplitView as Widget>::measure(&mut self.split, cx, c)
    }
    fn layout(&mut self, cx: &mut LayoutContext, b: Rect) {
        <SplitView as Widget>::layout(&mut self.split, cx, b);
    }
    fn paint(&self, cx: &mut PaintContext) {
        <SplitView as Widget>::paint(&self.split, cx);
    }
    fn paint_overlay(&self, cx: &mut PaintContext) {
        <SplitView as Widget>::paint_overlay(&self.split, cx);
    }
    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        // Martensite's SplitView handles only divider interaction and
        // does not forward to panes; forward unconsumed events through
        // the child protocol (DockHost delegates child_* to the split).
        //
        // Pointer events go to the split first so a divider press wins
        // over pane content. Every other event (keys, IME, semantics)
        // forwards to the panes first: the split's own keyboard
        // handler claims Arrow/Home/End for divider adjustment, which
        // must not steal those keys from a focused pane (e.g. the
        // editor's End key previously slammed the divider to its max).
        let pointer = matches!(
            cx.event,
            WidgetEvent::PointerPressed { .. }
                | WidgetEvent::PointerMoved { .. }
                | WidgetEvent::PointerReleased { .. }
                | WidgetEvent::PointerLeave
        );
        if !pointer {
            let forwarded = self.forward_event_to_children(cx);
            if forwarded != EventResponse::Ignored {
                return forwarded;
            }
        }
        let r = <SplitView as Widget>::event(&mut self.split, cx);
        if r != EventResponse::Ignored {
            return r;
        }
        if pointer {
            self.forward_event_to_children(cx)
        } else {
            r
        }
    }
    fn tick(&mut self, _dt: Duration) -> bool {
        let reset = self
            .shared
            .lock()
            .map(|mut s| std::mem::take(&mut s.reset_requested))
            .unwrap_or(false);
        let mut dirty = false;
        if reset {
            self.split.set_ratio(0.6);
            self.rebuild_tree();
            dirty = true;
        }
        if let Some(r) = self.split.take_moved() {
            let _ = r;
            self.rebuild_tree();
            dirty = true;
        }
        dirty
    }
    fn debug_name(&self) -> &'static str {
        "DockHost"
    }
    fn child_count(&self) -> usize {
        <SplitView as Widget>::child_count(&self.split)
    }
    fn child(&self, i: usize) -> Option<&dyn Widget> {
        <SplitView as Widget>::child(&self.split, i)
    }
    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        <SplitView as Widget>::child_mut(&mut self.split, i)
    }
    fn child_bounds(&self, i: usize) -> Option<Rect> {
        <SplitView as Widget>::child_bounds(&self.split, i)
    }
}

/// Custom export/share dialog panel (task allowance: custom `Dialog`).
/// Collapsed to height 0 while closed.
struct ExportSharePanel {
    format_text: Text,
    cycles_input: TextInput,
    path_input: TextInput,
    share_input: TextInput,
    export_btn: Button,
    load_btn: Button,
    close_btn: Button,
    shared: Arc<Mutex<ExportShared>>,
    bounds: Rect,
    rects: [Rect; 7],
    applied_share: String,
    applied_path: String,
    applied_cycles: String,
}

const PANEL_ROW_PT: f32 = 28.0;
const PANEL_ROWS: usize = 5;

impl ExportSharePanel {
    fn new() -> (Self, Arc<Mutex<ExportShared>>) {
        let shared = Arc::new(Mutex::new(ExportShared::default()));
        (
            Self {
                format_text: Text::new("Export WAV16 · cycles"),
                cycles_input: TextInput::new("Cycles").value("4"),
                path_input: TextInput::new("Path").value("silverwave-export.wav"),
                share_input: TextInput::new("Share URL"),
                export_btn: Button::new("Export").primary(true),
                load_btn: Button::new("Load share"),
                close_btn: Button::new("Close"),
                shared: Arc::clone(&shared),
                bounds: Rect::default(),
                rects: [Rect::default(); 7],
                applied_share: String::new(),
                applied_path: "silverwave-export.wav".to_string(),
                applied_cycles: "4".to_string(),
            },
            shared,
        )
    }

    fn is_open(&self) -> bool {
        self.shared.lock().map(|s| s.open).unwrap_or(false)
    }

    fn apply_shared(&mut self) -> bool {
        let (share, path, cycles) = {
            let Ok(s) = self.shared.lock() else {
                return false;
            };
            (
                s.share_url.clone(),
                s.path_text.clone(),
                s.cycles_text.clone(),
            )
        };
        let mut changed = false;
        if share != self.applied_share {
            self.share_input.set_value(share.clone());
            self.applied_share = share;
            changed = true;
        }
        if path != self.applied_path && !path.is_empty() {
            self.path_input.set_value(path.clone());
            self.applied_path = path;
            changed = true;
        }
        if cycles != self.applied_cycles && !cycles.is_empty() {
            self.cycles_input.set_value(cycles.clone());
            self.applied_cycles = cycles;
            changed = true;
        }
        changed
    }
}

impl Widget for ExportSharePanel {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        let w = if c.max_size.x.is_finite() && c.max_size.x > 0.0 {
            c.max_size.x
        } else {
            640.0 * cx.scale
        };
        let h = if self.is_open() {
            PANEL_ROW_PT * cx.scale * PANEL_ROWS as f32
        } else {
            0.0
        };
        Vec2::new(w, h)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        if !self.is_open() {
            self.rects = [Rect::default(); 7];
            return;
        }
        let s = cx.scale;
        let rh = PANEL_ROW_PT * s;
        let x = bounds.origin.x;
        let y = bounds.origin.y;
        let w = bounds.width();
        let bw = w / 3.0;
        self.rects = [
            Rect::new(x, y, w, rh),
            Rect::new(x, y + rh, w, rh),
            Rect::new(x, y + 2.0 * rh, w, rh),
            Rect::new(x, y + 3.0 * rh, w, rh),
            Rect::new(x, y + 4.0 * rh, bw, rh),
            Rect::new(x + bw, y + 4.0 * rh, bw, rh),
            Rect::new(x + 2.0 * bw, y + 4.0 * rh, bw, rh),
        ];
        let mut ccx = LayoutContext {
            hot: cx.hot,
            scale: s,
        };
        ccx.layout_child(&mut self.format_text, self.rects[0]);
        ccx.layout_child(&mut self.cycles_input, self.rects[1]);
        ccx.layout_child(&mut self.path_input, self.rects[2]);
        ccx.layout_child(&mut self.share_input, self.rects[3]);
        ccx.layout_child(&mut self.export_btn, self.rects[4]);
        ccx.layout_child(&mut self.load_btn, self.rects[5]);
        ccx.layout_child(&mut self.close_btn, self.rects[6]);
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        if !self.is_open() {
            return EventResponse::Ignored;
        }
        for i in (0..7).rev() {
            let r = self.rects[i];
            if r.width() <= 0.0 || r.height() <= 0.0 {
                continue;
            }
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
                0 => self.format_text.event(&mut child_cx),
                1 => self.cycles_input.event(&mut child_cx),
                2 => self.path_input.event(&mut child_cx),
                3 => self.share_input.event(&mut child_cx),
                4 => self.export_btn.event(&mut child_cx),
                5 => self.load_btn.event(&mut child_cx),
                _ => self.close_btn.event(&mut child_cx),
            };
            if resp != EventResponse::Ignored {
                return resp;
            }
        }
        EventResponse::Ignored
    }

    fn tick(&mut self, _dt: Duration) -> bool {
        if !self.is_open() {
            return self.apply_shared();
        }
        let mut dirty = self.apply_shared();
        // Field mirrors (panel -> shared).
        let cycles_changed = self.cycles_input.take_edited();
        let path_changed = self.path_input.take_edited();
        let share_changed = self.share_input.take_edited();
        let export_hit = self.export_btn.take_activated();
        let load_hit = self.load_btn.take_activated();
        let close_hit = self.close_btn.take_activated();
        if cycles_changed || path_changed || share_changed || export_hit || load_hit || close_hit {
            if let Ok(mut s) = self.shared.lock() {
                if cycles_changed {
                    s.cycles_text = self.cycles_input.value.clone();
                    self.applied_cycles = s.cycles_text.clone();
                }
                if path_changed {
                    s.path_text = self.path_input.value.clone();
                    self.applied_path = s.path_text.clone();
                }
                if share_changed {
                    s.share_url = self.share_input.value.clone();
                    self.applied_share = s.share_url.clone();
                }
                if export_hit {
                    let cycles = s
                        .cycles_text
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or(4.0);
                    s.action = Some(ExportAction::Export {
                        format: s.format,
                        cycles,
                        path: if s.path_text.trim().is_empty() {
                            "silverwave-export.wav".to_string()
                        } else {
                            s.path_text.clone()
                        },
                    });
                }
                if load_hit {
                    s.action = Some(ExportAction::LoadShare {
                        url: s.share_url.clone(),
                    });
                }
                if close_hit {
                    s.open = false;
                }
            }
            dirty = true;
        }
        dirty
    }

    fn debug_name(&self) -> &'static str {
        "ExportSharePanel"
    }

    fn child_count(&self) -> usize {
        if self.is_open() { 7 } else { 0 }
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        if !self.is_open() {
            return None;
        }
        match i {
            0 => Some(&self.format_text),
            1 => Some(&self.cycles_input),
            2 => Some(&self.path_input),
            3 => Some(&self.share_input),
            4 => Some(&self.export_btn),
            5 => Some(&self.load_btn),
            6 => Some(&self.close_btn),
            _ => None,
        }
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        if !self.is_open() {
            return None;
        }
        match i {
            0 => Some(&mut self.format_text),
            1 => Some(&mut self.cycles_input),
            2 => Some(&mut self.path_input),
            3 => Some(&mut self.share_input),
            4 => Some(&mut self.export_btn),
            5 => Some(&mut self.load_btn),
            6 => Some(&mut self.close_btn),
            _ => None,
        }
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        if !self.is_open() {
            return None;
        }
        self.rects.get(i).copied()
    }
}

// ---------- root shell ----------

/// Root desktop widget (spec §4.2 layout tree).
pub struct SilverWaveShell {
    inner: Flex,
    backend: Mutex<Box<dyn DesktopBackend>>,
    signals: ShellSignals,
    editor_shared: Arc<Mutex<EditorShared>>,
    transport_shared: Arc<Mutex<TransportState>>,
    sliders_shared: Arc<Mutex<SliderPanelState>>,
    tracker_shared: Arc<Mutex<TrackerState>>,
    tour_shared: Arc<Mutex<TourState>>,
    viz_shared: Arc<Mutex<VizTabsState>>,
    anchor_shared: Arc<Mutex<AnchorShared>>,
    menu_shared: Arc<Mutex<Vec<MenuPath>>>,
    status_shared: Arc<Mutex<String>>,
    export_shared: Arc<Mutex<ExportShared>>,
    dock_shared: Arc<Mutex<DockShared>>,
    streams_shared: Arc<Mutex<Vec<String>>>,
    samples_shared: Arc<Mutex<Vec<String>>>,
    theme_dark: Arc<AtomicBool>,
    dark_theme: Theme,
    light_theme: Theme,
    bounds: Rect,
    stanza_slot: u8,
    quit_requested: bool,
    quit_shared: Arc<AtomicBool>,
    last_cps_pushed: f64,
    last_status: String,
    last_error: Option<String>,
    closed: bool,
}

impl SilverWaveShell {
    /// Builds a shell over `backend` with its own dark-theme flag.
    pub fn new(backend: Box<dyn DesktopBackend>) -> Self {
        Self::new_with_theme(backend, Arc::new(AtomicBool::new(true)))
    }

    /// Builds a shell sharing `theme_dark` with the app drain.
    pub fn new_with_theme(backend: Box<dyn DesktopBackend>, theme_dark: Arc<AtomicBool>) -> Self {
        let cps0 = backend.cps();
        let signals = ShellSignals::new(DEFAULT_SOURCE.to_string(), cps0);

        let (editor_pane, editor_shared) = EditorPane::new(DEFAULT_SOURCE);
        let (transport, transport_shared) = TransportBar::new(cps0);
        let (slider_panel, sliders_shared) = SliderPanel::new();
        let (tracker_grid, tracker_shared) = TrackerGrid::new();
        let (tour_panel, tour_shared) = TourPanel::new();
        let (viz_tabs, viz_shared) = VizTabsPanel::new();
        let (anchor_strip, anchor_shared) = AnchorStrip::new();
        let (menu_panel, menu_shared) = MenuPanel::new();
        let (status_panel, status_shared) = StatusPanel::new();
        let (export_panel, export_shared) = ExportSharePanel::new();
        let (streams_panel, streams_shared) =
            NamedListPanel::new("StreamsPanel", vec!["(no streams)".to_string()]);
        let (samples_panel, samples_shared) =
            NamedListPanel::new("SamplesPanel", vec!["(no samples loaded)".to_string()]);
        let dock_shared = Arc::new(Mutex::new(DockShared::default()));

        let side_tabs = Tabs::new()
            .activation(TabActivation::Automatic)
            .tab("Tracker", tracker_grid)
            .tab("Tour", tour_panel)
            .tab("Streams", streams_panel)
            .tab("Samples", samples_panel);
        let right = Flex::column()
            .child_flex(viz_tabs, 1.0)
            .child_flex(side_tabs, 1.0);
        let left = Flex::column()
            .child_flex(editor_pane, 1.0)
            .child(anchor_strip)
            .child(slider_panel);
        let dock_host = DockHost::new(left, right, Arc::clone(&dock_shared));
        let inner = Flex::column()
            .child(menu_panel)
            .child(transport)
            .child(export_panel)
            .child_flex(dock_host, 1.0)
            .child(status_panel);

        Self {
            inner,
            backend: Mutex::new(backend),
            signals,
            editor_shared,
            transport_shared,
            sliders_shared,
            tracker_shared,
            tour_shared,
            viz_shared,
            anchor_shared,
            menu_shared,
            status_shared,
            export_shared,
            dock_shared,
            streams_shared,
            samples_shared,
            theme_dark,
            dark_theme: silverwave_theme(true),
            light_theme: silverwave_theme(false),
            bounds: Rect::default(),
            stanza_slot: 1,
            quit_requested: false,
            quit_shared: Arc::new(AtomicBool::new(false)),
            last_cps_pushed: cps0,
            last_status: String::new(),
            last_error: None,
            closed: false,
        }
    }

    /// Builds a shell over a fresh in-process backend.
    pub fn with_inprocess() -> Self {
        Self::new(Box::new(InProcessBackend::new()))
    }

    /// Tries the daemon first, falling back to in-process (spec §6.2).
    pub fn with_daemon_fallback() -> Self {
        match DaemonBackend::try_connect_default() {
            Some(d) => Self::new(Box::new(d)),
            None => Self::with_inprocess(),
        }
    }

    fn lock_backend(&self) -> std::sync::MutexGuard<'_, Box<dyn DesktopBackend>> {
        self.backend.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Normative signals.
    pub fn signals(&self) -> &ShellSignals {
        &self.signals
    }

    /// Clone of the generation signal (embedding/tests keep a handle
    /// after the shell is boxed into the arena).
    pub fn generation_signal(&self) -> Signal<u64> {
        self.signals.generation.clone()
    }

    /// Clone of the playing-flag signal.
    pub fn playing_signal(&self) -> Signal<bool> {
        self.signals.playing_flag.clone()
    }

    /// Editor shared seam (embedding/tests).
    pub fn editor_shared_state(&self) -> Arc<Mutex<EditorShared>> {
        Arc::clone(&self.editor_shared)
    }

    /// Tracker shared seam (embedding/tests).
    pub fn tracker_shared_state(&self) -> Arc<Mutex<TrackerState>> {
        Arc::clone(&self.tracker_shared)
    }

    /// Tour shared seam (embedding/tests).
    pub fn tour_shared_state(&self) -> Arc<Mutex<TourState>> {
        Arc::clone(&self.tour_shared)
    }

    /// Viz tabs shared seam (embedding/tests).
    pub fn viz_shared_state(&self) -> Arc<Mutex<VizTabsState>> {
        Arc::clone(&self.viz_shared)
    }

    /// Transport shared seam (embedding/tests).
    pub fn transport_shared_state(&self) -> Arc<Mutex<TransportState>> {
        Arc::clone(&self.transport_shared)
    }

    /// Slider panel shared seam (embedding/tests).
    pub fn sliders_shared_state(&self) -> Arc<Mutex<SliderPanelState>> {
        Arc::clone(&self.sliders_shared)
    }

    /// Anchor strip shared seam (embedding/tests).
    pub fn anchor_shared_state(&self) -> Arc<Mutex<AnchorShared>> {
        Arc::clone(&self.anchor_shared)
    }

    /// Menu activation seam (embedding/tests): paths queued here are
    /// drained by the shell on its next tick, exactly as `MenuPanel`
    /// queues real activations.
    pub fn menu_shared_state(&self) -> Arc<Mutex<Vec<MenuPath>>> {
        Arc::clone(&self.menu_shared)
    }

    /// Status bar shared seam (embedding/tests).
    pub fn status_shared_state(&self) -> Arc<Mutex<String>> {
        Arc::clone(&self.status_shared)
    }

    /// Backend kind (status bar).
    pub fn backend_kind(&self) -> BackendKind {
        self.lock_backend().kind()
    }

    /// Current generation signal value.
    pub fn generation(&self) -> u64 {
        self.signals.generation.get_untracked()
    }

    /// Whether playback is running.
    pub fn is_playing(&self) -> bool {
        self.lock_backend().is_playing()
    }

    /// Authoritative cycle.
    pub fn cycle(&self) -> f64 {
        self.lock_backend().cycle()
    }

    /// Current cycles-per-second.
    pub fn cps(&self) -> f64 {
        self.lock_backend().cps()
    }

    /// Whether the backend engine reports muted output (in-process only;
    /// `false` for backends without a local engine).
    pub fn is_muted(&self) -> bool {
        self.lock_backend()
            .engine()
            .map(|e| e.state.muted)
            .unwrap_or(false)
    }

    /// Last explicit error surfaced by evaluate/export/share/CPS handling.
    pub fn last_error(&self) -> Option<String> {
        self.last_error.clone()
    }

    /// Editor text shadow.
    pub fn editor_text(&self) -> String {
        self.editor_shared
            .lock()
            .map(|s| s.text_shadow.clone())
            .unwrap_or_default()
    }

    /// Quit requested via File > Quit.
    pub fn quit_requested(&self) -> bool {
        self.quit_requested
    }

    /// Shared quit flag for the hand-rolled host loop, which cannot
    /// downcast the boxed shell widget each frame.
    pub fn quit_shared_state(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.quit_shared)
    }

    /// Dark-theme flag shared with the app drain.
    pub fn theme_dark_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.theme_dark)
    }

    /// Whether the light theme is active.
    pub fn is_dark(&self) -> bool {
        self.theme_dark.load(Ordering::Relaxed)
    }

    /// Export panel shared state.
    pub fn export_state(&self) -> Arc<Mutex<ExportShared>> {
        Arc::clone(&self.export_shared)
    }

    /// Dock shared state.
    pub fn dock_state(&self) -> Arc<Mutex<DockShared>> {
        Arc::clone(&self.dock_shared)
    }

    /// Streams list shared state.
    pub fn streams_state(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.streams_shared)
    }

    /// Samples list shared state.
    pub fn samples_state(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.samples_shared)
    }

    /// Direct-drive tick for headless tests: ticks the whole subtree,
    /// then reconciles. The arena path calls only `tick` (reconcile)
    /// because `WidgetArena::tick` already recurses.
    pub fn pump(&mut self, dt: Duration) -> bool {
        let mut dirty = tick_tree(&mut self.inner, dt);
        dirty |= self.tick(dt);
        dirty
    }

    fn error_message(e: &ReplError) -> String {
        match e {
            ReplError::ParseError { message, .. } => message.clone(),
            ReplError::EvalError { message, .. } => message.clone(),
            ReplError::AudioBackendError { message } => message.clone(),
            ReplError::ExportError { message } => message.clone(),
            ReplError::ProtocolError { message, .. } => message.clone(),
            ReplError::ShareDecodeError { message } => message.clone(),
        }
    }

    fn error_span(e: &ReplError) -> Option<ByteSpan> {
        match e {
            ReplError::ParseError { span, .. } => *span,
            ReplError::EvalError { span, .. } => *span,
            _ => None,
        }
    }

    fn do_evaluate(&mut self, span: Option<ByteSpan>) -> bool {
        let code = match self.editor_shared.lock() {
            Ok(s) => s.text_shadow.clone(),
            Err(_) => return false,
        };
        // Backend lock scope: evaluate + snapshot engine highlights, then
        // drop the guard before touching other shared states.
        let result = {
            let mut b = self.lock_backend();
            match b.evaluate(&code, span) {
                Ok(outcome) => Ok((
                    outcome,
                    b.engine()
                        .map(|e| e.state.active_highlights.clone())
                        .unwrap_or_default(),
                )),
                Err(e) => Err(e),
            }
        };
        match result {
            Ok((outcome, highlights)) => {
                self.last_error = None;
                let widgets = outcome.widgets.clone();
                let resource_widgets = widgets.clone();
                let flash = outcome.flash.clone();
                let metadata = outcome.metadata.clone();
                let generation = outcome.eval_generation;
                let anchors = outcome.inline_viz_anchors.clone();
                batch(|| {
                    self.signals.generation.set(generation);
                    self.signals.widgets.set(widgets);
                    self.signals.diagnostics.set(Vec::new());
                    self.signals.source.set(code.clone());
                });
                if let Ok(mut s) = self.editor_shared.lock() {
                    s.highlights = highlights;
                    s.flash = Some(flash);
                    s.diagnostic = None;
                }
                if let Ok(mut s) = self.sliders_shared.lock() {
                    s.descriptors = resource_widgets;
                }
                if let Ok(mut s) = self.tracker_shared.lock() {
                    s.view = view_from_source(&code, "d1");
                    s.source_code = code.clone();
                    s.dirty = true;
                }
                if let Ok(mut s) = self.anchor_shared.lock() {
                    s.anchors = anchors;
                }
                if let Ok(mut s) = self.tour_shared.lock() {
                    s.verify_and_advance(&code);
                }
                if let Ok(mut s) = self.transport_shared.lock() {
                    s.title_label = metadata_label(&metadata);
                }
                true
            }
            Err(e) => {
                let span = Self::error_span(&e);
                let msg = Self::error_message(&e);
                self.last_error = Some(msg);
                batch(|| {
                    self.signals.diagnostics.set(vec![e]);
                });
                if let Ok(mut s) = self.editor_shared.lock() {
                    s.diagnostic = span;
                }
                false
            }
        }
    }

    fn handle_editor_command(&mut self, cmd: EditorCommand) {
        match cmd {
            EditorCommand::EvaluateBuffer => {
                self.do_evaluate(None);
            }
            EditorCommand::EvaluateStanza => {
                let (text, cursor) = {
                    let Ok(s) = self.editor_shared.lock() else {
                        return;
                    };
                    (s.text_shadow.clone(), s.cursor_byte)
                };
                let span = crate::editor::stanza_span(&text, cursor);
                self.stanza_slot = (self.stanza_slot % 16) + 1;
                self.do_evaluate(Some(span));
            }
            EditorCommand::EvaluateBlock { span } => {
                self.do_evaluate(Some(span));
            }
            EditorCommand::Halt => {
                self.lock_backend().halt();
            }
            EditorCommand::ToggleMute => {
                self.lock_backend().toggle_mute();
            }
        }
    }

    fn handle_menu_path(&mut self, path: &[usize]) {
        match path {
            p if p == menu_paths::EVALUATE => {
                self.do_evaluate(None);
            }
            p if p == menu_paths::EXPORT || p == menu_paths::SHARE => {
                let text = self.editor_text();
                if let Ok(mut s) = self.export_shared.lock() {
                    s.open = true;
                    s.share_url = SilverWaveShareCodec::encode_url_fragment(&text);
                }
            }
            p if p == menu_paths::QUIT => {
                self.quit_requested = true;
                self.quit_shared.store(true, Ordering::Relaxed);
            }
            p if p == menu_paths::HALT => {
                self.lock_backend().halt();
            }
            p if p == menu_paths::MUTE => {
                self.lock_backend().toggle_mute();
            }
            p if p == menu_paths::THEME => {
                let cur = self.theme_dark.load(Ordering::Relaxed);
                self.theme_dark.store(!cur, Ordering::Relaxed);
            }
            p if p == menu_paths::RESET_DOCK => {
                if let Ok(mut s) = self.dock_shared.lock() {
                    s.reset_requested = true;
                }
            }
            p if p == menu_paths::NEXT_VIZ => {
                if let Ok(mut s) = self.viz_shared.lock() {
                    s.selected = (s.selected + 1) % s.canvases.len().max(1);
                }
            }
            p if p == menu_paths::RESET_TOUR => {
                if let Ok(mut s) = self.tour_shared.lock() {
                    s.reset();
                }
            }
            _ => {}
        }
    }

    fn handle_export_action(&mut self, action: ExportAction) {
        match action {
            ExportAction::Export {
                format,
                cycles,
                path,
            } => {
                let result = self
                    .lock_backend()
                    .export_audio_bytes(format, cycles)
                    .and_then(|bytes| {
                        std::fs::write(&path, &bytes)
                            .map(|_| bytes.len())
                            .map_err(|e| ReplError::ExportError {
                                message: format!("export write to `{path}` failed: {e}"),
                            })
                    });
                let stored = match &result {
                    Ok(n) => Ok(*n),
                    Err(e) => {
                        self.last_error = Some(Self::error_message(e));
                        Err(Self::error_message(e))
                    }
                };
                if let Ok(mut s) = self.export_shared.lock() {
                    s.last_result = Some(stored);
                }
            }
            ExportAction::LoadShare { url } => {
                match SilverWaveShareCodec::decode_url_fragment(&url) {
                    Ok(code) => {
                        if let Ok(mut s) = self.editor_shared.lock() {
                            s.set_text = Some(code.clone());
                            s.text_shadow = code.clone();
                        }
                        batch(|| {
                            self.signals.source.set(code);
                        });
                        self.last_error = None;
                    }
                    Err(e) => {
                        self.last_error = Some(Self::error_message(&e));
                        batch(|| {
                            self.signals.diagnostics.set(vec![e]);
                        });
                    }
                }
            }
        }
    }

    fn rebuild_viz(&mut self, now: f64) {
        let (canvases, selected) = {
            let Ok(s) = self.viz_shared.lock() else {
                return;
            };
            (s.canvases.clone(), s.selected)
        };
        let _ = selected;
        let haps = self.lock_backend().viz_haps_in_arc(now - 8.0, now + 8.0);
        let tap = self.lock_backend().audio_tap();
        let guard = tap.as_ref().and_then(|t| t.lock().ok());
        for st in &canvases {
            let (kind, bounds) = {
                let Ok(s) = st.lock() else { continue };
                (s.kind, s.bounds)
            };
            let viewport = if bounds.width() > 1.0 && bounds.height() > 1.0 {
                viewport_for_bounds(bounds, 1.0)
            } else {
                silverwave_viz::VizViewport::default()
            };
            let cmds = render_frame(
                kind,
                &haps,
                now,
                &viewport,
                guard.as_deref().map(|g| g as &dyn silverwave_viz::AudioTap),
            );
            if let Ok(mut s) = st.lock() {
                s.commands = cmds;
                s.last_now = now;
            }
        }
        // Anchor gutter canvases.
        let (anchors, anchor_canvases) = {
            let Ok(s) = self.anchor_shared.lock() else {
                return;
            };
            (s.anchors.clone(), s.canvases.clone())
        };
        for (i, anchor) in anchors.iter().enumerate().take(ANCHOR_CAP) {
            let Some(st) = anchor_canvases.get(i) else {
                continue;
            };
            let bounds = st.lock().map(|s| s.bounds).unwrap_or_default();
            let viewport = if bounds.width() > 1.0 && bounds.height() > 1.0 {
                viewport_for_bounds(bounds, 1.0)
            } else {
                silverwave_viz::VizViewport::default()
            };
            let ah = self
                .lock_backend()
                .viz_haps_for_anchor(anchor, now - 8.0, now + 8.0);
            let cmds = render_frame(
                anchor.kind,
                &ah,
                now,
                &viewport,
                guard.as_deref().map(|g| g as &dyn silverwave_viz::AudioTap),
            );
            if let Ok(mut s) = st.lock() {
                s.commands = cmds;
                s.last_now = now;
            }
        }
    }

    fn reconcile(&mut self, dt: Duration) -> bool {
        let mut dirty = false;

        // 1. Drain backend (guard dropped before match arms re-lock).
        let backend_event = self.lock_backend().poll();
        match backend_event {
            BackendEvent::Meter(rms, peak) => {
                batch(|| {
                    self.signals.meters.set((rms, peak));
                });
            }
            BackendEvent::ResourcesChanged => {
                if let Some(engine) = self.lock_backend().engine() {
                    let widgets = engine.state.widgets.clone();
                    let anchors = engine.state.inline_viz_anchors.clone();
                    batch(|| {
                        self.signals.widgets.set(widgets.clone());
                    });
                    if let Ok(mut s) = self.sliders_shared.lock() {
                        s.descriptors = widgets;
                    }
                    if let Ok(mut s) = self.anchor_shared.lock() {
                        s.anchors = anchors;
                    }
                }
                dirty = true;
            }
            BackendEvent::Closed => {
                self.closed = true;
                self.last_error = Some("backend closed".to_string());
            }
        }

        // 2. Editor seam: text shadow + commands.
        let (edited, commands) = match self.editor_shared.lock() {
            Ok(mut s) => {
                let edited = std::mem::take(&mut s.edited);
                let commands = std::mem::take(&mut s.commands);
                (edited, commands)
            }
            Err(_) => (false, Vec::new()),
        };
        if edited {
            let text = self.editor_text();
            batch(|| {
                self.signals.source.set(text);
            });
            dirty = true;
        }
        for cmd in commands {
            self.handle_editor_command(cmd);
            dirty = true;
        }

        // 3. Transport seams.
        {
            let (eval_req, halt_req, cps_edit) = match self.transport_shared.lock() {
                Ok(mut s) => {
                    let e = std::mem::take(&mut s.eval_requested);
                    let h = std::mem::take(&mut s.halt_requested);
                    let c = s.cps_edit.take();
                    (e, h, c)
                }
                Err(_) => (false, false, None),
            };
            if eval_req {
                self.do_evaluate(None);
                dirty = true;
            }
            if halt_req {
                self.lock_backend().halt();
                dirty = true;
            }
            if let Some(res) = cps_edit {
                match res {
                    Ok(v) => {
                        self.lock_backend().set_cps(v);
                    }
                    Err(msg) => {
                        // Explicit error, no state change (spec §4.6).
                        self.last_error = Some(msg);
                        dirty = true;
                    }
                }
            }
        }

        // 4. Menu activations.
        let paths: Vec<MenuPath> = self
            .menu_shared
            .lock()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default();
        for p in &paths {
            self.handle_menu_path(p);
            dirty = true;
        }

        // 5. Slider drags -> patch editor, never re-eval (SLIDER-04).
        let drags: Vec<(silverwave_gui::WidgetId, f64)> = self
            .sliders_shared
            .lock()
            .map(|mut s| std::mem::take(&mut s.changed))
            .unwrap_or_default();
        for (id, v) in drags {
            let patch_opt = self.lock_backend().drag_slider(id, v);
            if let Some(patch) = patch_opt {
                let text = self.editor_text();
                if let Some(new_text) = apply_patch_to_text(&text, &patch) {
                    if let Ok(mut s) = self.editor_shared.lock() {
                        s.text_shadow = new_text.clone();
                    }
                    batch(|| {
                        self.signals.source.set(new_text);
                    });
                }
                if let Ok(mut s) = self.editor_shared.lock() {
                    s.apply_patch = Some(patch.clone());
                }
                if let Some(engine) = self.lock_backend().engine() {
                    let widgets = engine.state.widgets.clone();
                    batch(|| {
                        self.signals.widgets.set(widgets.clone());
                    });
                    if let Ok(mut s2) = self.sliders_shared.lock() {
                        s2.descriptors = widgets;
                    }
                }
                dirty = true;
            }
        }

        // 6. Export/share action.
        let action = self
            .export_shared
            .lock()
            .ok()
            .and_then(|mut s| s.action.take());
        if let Some(a) = action {
            self.handle_export_action(a);
            dirty = true;
        }

        // 7. Tracker regeneration -> editor + evaluate.
        let pending = self
            .tracker_shared
            .lock()
            .ok()
            .and_then(|mut s| s.pending_mini.take());
        if let Some(mini) = pending {
            let code = regen_code(&mini);
            if let Ok(mut s) = self.editor_shared.lock() {
                s.set_text = Some(code.clone());
                s.text_shadow = code.clone();
            }
            self.do_evaluate(None);
            dirty = true;
        }

        // 8. Clock (desktop-owned, spec §5 step 4).
        self.lock_backend().advance_clock(dt.as_secs_f64());

        // CPS signal -> field (only on engine-side change).
        let cps_now = self.lock_backend().cps();
        if (cps_now - self.last_cps_pushed).abs() > f64::EPSILON {
            self.last_cps_pushed = cps_now;
            if let Ok(mut s) = self.transport_shared.lock() {
                s.cps_value = Some(cps_now);
            }
        }

        // 9. Viz frames with sized viewport; scrub overrides now.
        let now = {
            let scrub = self.viz_shared.lock().ok().and_then(|s| {
                let sel = s.selected.min(s.canvases.len().saturating_sub(1));
                s.canvases
                    .get(sel)
                    .and_then(|c| c.lock().ok().and_then(|st| st.scrub_cycle))
            });
            scrub.unwrap_or_else(|| self.lock_backend().cycle())
        };
        self.rebuild_viz(now);

        // 10. Signals (one batch) + labels + status.
        let meters = self.signals.meters.get_untracked();
        let generation = self.generation();
        let playing = self.lock_backend().is_playing();
        batch(|| {
            self.signals.cycle.set(now);
            self.signals.cps.set(cps_now);
            self.signals.playing_flag.set(playing);
        });
        let flash_active = self
            .editor_shared
            .lock()
            .map(|s| s.flash.is_some())
            .unwrap_or(false);
        let scrubbing = self
            .viz_shared
            .lock()
            .ok()
            .and_then(|s| {
                let sel = s.selected.min(s.canvases.len().saturating_sub(1));
                s.canvases
                    .get(sel)
                    .and_then(|c| c.lock().ok())
                    .map(|st| st.scrub_cycle.is_some())
            })
            .unwrap_or(false);
        if let Ok(mut s) = self.transport_shared.lock() {
            let cycle_label = format!("cycle {now:.3}");
            if s.cycle_label != cycle_label {
                s.cycle_label = cycle_label;
            }
            let cpu_label = format!("peak {:.0}%", meters.1 * 100.0);
            if s.cpu_label != cpu_label {
                s.cpu_label = cpu_label;
            }
        }
        let kind_label = match self.lock_backend().kind() {
            BackendKind::InProcess => "in-process",
            BackendKind::Daemon => "daemon",
        };
        let status = if self.closed {
            "backend closed — evaluate falls back locally".to_string()
        } else if let Some(err) = &self.last_error {
            format!("error: {err} · gen {generation} · {kind_label}")
        } else if playing {
            format!("playing · gen {generation} · {kind_label}")
        } else {
            format!("stopped · gen {generation} · {kind_label}")
        };
        if status != self.last_status {
            self.last_status = status.clone();
            if let Ok(mut s) = self.status_shared.lock() {
                *s = status;
            }
            dirty = true;
        }

        dirty || playing || flash_active || scrubbing
    }
}

fn tick_tree(w: &mut dyn Widget, dt: Duration) -> bool {
    let mut dirty = false;
    for i in 0..w.child_count() {
        // Clone the index loop; child_mut borrows w mutably per child.
        if let Some(child) = w.child_mut(i) {
            dirty |= tick_tree(child, dt);
        }
    }
    dirty | w.tick(dt)
}

impl Widget for SilverWaveShell {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        <Flex as Widget>::measure(&mut self.inner, cx, c)
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        cx.layout_child(&mut self.inner, bounds);
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        self.forward_event_to_children(cx)
    }

    fn tick(&mut self, dt: Duration) -> bool {
        self.reconcile(dt)
    }

    fn theme_override(&self) -> Option<&Theme> {
        // Pin the corrected SilverWave tokens for the whole subtree
        // regardless of the arena theme the host installs (overlay
        // popups still resolve through the arena theme; their token
        // pairs pass on stock defaults).
        if self.is_dark() {
            Some(&self.dark_theme)
        } else {
            Some(&self.light_theme)
        }
    }

    fn debug_name(&self) -> &'static str {
        "SilverWaveShell"
    }

    fn child_count(&self) -> usize {
        <Flex as Widget>::child_count(&self.inner)
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        <Flex as Widget>::child(&self.inner, i)
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        <Flex as Widget>::child_mut(&mut self.inner, i)
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        <Flex as Widget>::child_bounds(&self.inner, i)
    }
}

impl NativeFrontend for SilverWaveShell {
    fn poll_events(&mut self) -> Vec<ReplCommand> {
        let mut out = Vec::new();
        if let Ok(mut s) = self.editor_shared.lock() {
            for cmd in std::mem::take(&mut s.commands) {
                out.push(match cmd {
                    EditorCommand::EvaluateBuffer => ReplCommand::EvaluateBuffer {
                        code: s.text_shadow.clone(),
                    },
                    EditorCommand::EvaluateStanza => ReplCommand::EvaluateBuffer {
                        code: s.text_shadow.clone(),
                    },
                    EditorCommand::EvaluateBlock { span } => ReplCommand::EvaluateBlock {
                        code: s.text_shadow.clone(),
                        block_span: span,
                    },
                    EditorCommand::Halt => ReplCommand::Halt,
                    EditorCommand::ToggleMute => ReplCommand::Halt,
                });
            }
        }
        if let Ok(mut s) = self.transport_shared.lock() {
            if std::mem::take(&mut s.eval_requested) {
                out.push(ReplCommand::EvaluateBuffer {
                    code: self.editor_text(),
                });
            }
            if std::mem::take(&mut s.halt_requested) {
                out.push(ReplCommand::Halt);
            }
            if let Some(Ok(v)) = s.cps_edit.take() {
                out.push(ReplCommand::SetCps(v));
            }
        }
        out
    }

    fn render_frame(&mut self, state: &ReplViewState, draws: &[VizFrame]) -> Result<(), ReplError> {
        batch(|| {
            self.signals.generation.set(state.eval_generation);
            self.signals.widgets.set(state.widgets.clone());
            self.signals.cycle.set(state.cycle);
        });
        if let Some(frame) = draws.first() {
            if let Ok(s) = self.viz_shared.lock() {
                if let Some(st) = s.canvases.first() {
                    if let Ok(mut c) = st.lock() {
                        c.commands = frame.commands.clone();
                    }
                }
            }
        }
        Ok(())
    }

    fn capabilities(&self) -> FrontendCapabilities {
        FrontendCapabilities {
            supports_inline_widgets: true,
            supports_inline_viz: true,
            supports_gpu_shaders: true,
            supports_css_mark: false,
            pixel_ratio_milli: 1000,
        }
    }
}

/// Re-exported helper for tests: evaluates the current editor buffer.
impl SilverWaveShell {
    /// Forces a whole-buffer evaluation of the editor shadow (menu path).
    pub fn evaluate_now(&mut self) -> bool {
        self.do_evaluate(None)
    }

    /// The outcome flash currently queued for the editor, if any.
    pub fn pending_flash(&self) -> Option<silverwave_gui::EvalFlashEvent> {
        self.editor_shared.lock().ok().and_then(|s| s.flash.clone())
    }
}
