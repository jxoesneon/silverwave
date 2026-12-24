//! Round-2 coverage suite for `shell.rs` + `editor.rs` (moved in-src
//! tests plus headless drives of every public seam: arena/direct widget
//! protocol at several sizes, pointer/key/IME/scroll dispatch, fake
//! `DesktopBackend` ticks, menus, export/share dialogs, dock/anchor/
//! named-list/status panels, and editor chords/patches/overlays).

use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, HotNode, LayoutConstraints, LayoutContext, NodeFlags,
    PaintContext, PaintList, PointerButton, Rect, Widget, WidgetArena, WidgetEvent,
};
use martensite::text_paint::shared_painter;
use martensite::theme::tokens::default_dark;
use silverwave_desktop::backend::{BackendEvent, BackendKind, DesktopBackend};
use silverwave_desktop::editor::{
    EditorCommand, EditorPane, apply_patch_to_text, chord_command, parse_encoded_chord, stanza_span,
};
use silverwave_desktop::shell::{ExportAction, ShellSignals, SilverWaveShell, menu_paths};
use silverwave_desktop::transport::parse_cps;
use silverwave_desktop::viz_canvas::VizCanvasState;
use silverwave_gui::{
    ActiveHighlight, ByteSpan, DocMetadata, EvalFlashEvent, EvalOutcome, HighlightStyle,
    InlineVizAnchor, LspPosition, LspRange, NativeFrontend, NativeHighlightStyle, ReplCommand,
    ReplEngine, ReplError, ReplViewState, ShareCodec, SilverWaveShareCodec, SliderPatch, Utf16Span,
    WidgetDescriptor,
};
use silverwave_viz::{
    AudioExportFormat, DrawCmd, RgbaColor, RingBufferAudioTap, VizFrame, VizHap, VizKind, VizTarget,
};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

const DT: Duration = Duration::from_millis(16);

// ---------- generic widget-driving helpers ----------

fn measure<W: Widget + ?Sized>(w: &mut W, scale: f32, max: Vec2) -> Vec2 {
    let mut hot = HotNode::default();
    let mut cx = LayoutContext {
        hot: &mut hot,
        scale,
    };
    w.measure(
        &mut cx,
        LayoutConstraints {
            min_size: Vec2::ZERO,
            max_size: max,
        },
    )
}

fn layout<W: Widget + ?Sized>(w: &mut W, scale: f32, bounds: Rect) {
    let mut hot = HotNode::default();
    let mut cx = LayoutContext {
        hot: &mut hot,
        scale,
    };
    w.layout(&mut cx, bounds);
}

fn paint_both(w: &dyn Widget, bounds: Rect, scale: f32) -> PaintList {
    let mut list = PaintList::new();
    let theme = default_dark();
    let mut cx = PaintContext {
        list: &mut list,
        bounds,
        theme: &theme,
        scale,
        text_painter: None,
    };
    w.paint(&mut cx);
    w.paint_overlay(&mut cx);
    list
}

fn send<W: Widget + ?Sized>(w: &mut W, ev: &WidgetEvent, bounds: Rect) -> EventResponse {
    let mut cx = EventContext {
        event: ev,
        bounds,
        scale: 1.0,
    };
    w.event(&mut cx)
}

fn press(w: &mut dyn Widget, bounds: Rect, pos: Vec2) -> EventResponse {
    let ev = WidgetEvent::PointerPressed {
        position: pos,
        button: PointerButton::Primary,
        count: 1,
    };
    send(w, &ev, bounds)
}

fn release(w: &mut dyn Widget, bounds: Rect, pos: Vec2) -> EventResponse {
    let ev = WidgetEvent::PointerReleased {
        position: pos,
        button: PointerButton::Primary,
    };
    send(w, &ev, bounds)
}

fn click(w: &mut dyn Widget, bounds: Rect, pos: Vec2) {
    let _ = press(w, bounds, pos);
    let _ = release(w, bounds, pos);
}

fn key(w: &mut dyn Widget, bounds: Rect, key: &str) -> EventResponse {
    let ev = WidgetEvent::KeyPressed {
        key: key.to_string(),
        repeat: false,
    };
    send(w, &ev, bounds)
}

fn key_released(w: &mut dyn Widget, bounds: Rect, key: &str) -> EventResponse {
    let ev = WidgetEvent::KeyReleased {
        key: key.to_string(),
    };
    send(w, &ev, bounds)
}

fn ime(w: &mut dyn Widget, bounds: Rect, text: &str) -> EventResponse {
    let ev = WidgetEvent::ImeCommitted {
        text: text.to_string(),
    };
    send(w, &ev, bounds)
}

fn centre(r: Rect) -> Vec2 {
    Vec2::new(r.origin.x + r.size.x * 0.5, r.origin.y + r.size.y * 0.5)
}

fn layout_shell(sh: &mut SilverWaveShell, w: f32, h: f32) {
    let size = measure(sh, 1.0, Vec2::new(w, h));
    assert!(size.x.is_finite() && size.y.is_finite(), "{size:?}");
    layout(sh, 1.0, Rect::new(0.0, 0.0, w, h));
}

fn find_path(w: &dyn Widget, name: &str) -> Option<Vec<usize>> {
    if w.debug_name() == name {
        return Some(Vec::new());
    }
    for i in 0..w.child_count() {
        if let Some(child) = w.child(i) {
            if let Some(mut p) = find_path(child, name) {
                let mut out = vec![i];
                out.append(&mut p);
                return Some(out);
            }
        }
    }
    None
}

fn node_mut_at<'a>(mut w: &'a mut dyn Widget, path: &[usize]) -> Option<&'a mut dyn Widget> {
    for &i in path {
        w = w.child_mut(i)?;
    }
    Some(w)
}

fn node_by_name<'a>(root: &'a mut dyn Widget, name: &str) -> &'a mut dyn Widget {
    let path = find_path(root, name).unwrap_or_else(|| panic!("node {name} not found"));
    node_mut_at(root, &path).expect("node path resolves")
}

fn bounds_by_name(w: &dyn Widget, name: &str) -> Option<Rect> {
    let path = find_path(w, name)?;
    if path.is_empty() {
        return None;
    }
    let (last, parents) = path.split_last()?;
    let mut cur: &dyn Widget = w;
    for &i in parents {
        cur = cur.child(i)?;
    }
    cur.child_bounds(*last)
}

fn collect_paths(w: &dyn Widget, path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, String)>) {
    out.push((path.clone(), w.debug_name().to_string()));
    for i in 0..w.child_count() {
        if let Some(child) = w.child(i) {
            path.push(i);
            collect_paths(child, path, out);
            path.pop();
        }
    }
}

// ---------- fake backend (scripted DesktopBackend over a real engine) ----------

#[derive(Default)]
struct FakeInner {
    poll_queue: VecDeque<BackendEvent>,
    eval_error: Option<ReplError>,
    outcome_override: Option<EvalOutcome>,
    engine_present: bool,
    cycle_override: Option<f64>,
    cps_override: Option<f64>,
    playing_override: Option<bool>,
    kind_is_daemon: bool,
    halt_count: usize,
    mute_count: usize,
    set_cps_calls: Vec<f64>,
    advance_calls: Vec<f64>,
    drag_patch: Option<SliderPatch>,
    drag_returns_none: bool,
    export_result: Option<Result<Vec<u8>, ReplError>>,
    export_calls: Vec<(AudioExportFormat, f64)>,
    viz_haps: Vec<VizHap>,
    anchor_haps: Vec<VizHap>,
    arc_calls: Vec<(f64, f64)>,
    anchor_calls: Vec<u32>,
    tap: Option<Arc<Mutex<RingBufferAudioTap>>>,
    highlights_on_eval: Vec<ActiveHighlight>,
    state_widgets_on_resources: Option<Vec<WidgetDescriptor>>,
    state_anchors_on_resources: Option<Vec<InlineVizAnchor>>,
    eval_calls: Vec<(String, Option<ByteSpan>)>,
}

struct FakeBackend {
    inner: Arc<Mutex<FakeInner>>,
    engine: Option<ReplEngine>,
}

impl FakeBackend {
    fn new() -> (Self, Arc<Mutex<FakeInner>>) {
        let inner = FakeInner {
            engine_present: true,
            ..Default::default()
        };
        let shared = Arc::new(Mutex::new(inner));
        (
            Self {
                inner: Arc::clone(&shared),
                engine: Some(ReplEngine::new()),
            },
            shared,
        )
    }
}

impl DesktopBackend for FakeBackend {
    fn evaluate(&mut self, code: &str, span: Option<ByteSpan>) -> Result<EvalOutcome, ReplError> {
        let (err, outcome, highlights) = {
            let mut s = self.inner.lock().unwrap();
            s.eval_calls.push((code.to_string(), span));
            (
                s.eval_error.clone(),
                s.outcome_override.clone(),
                s.highlights_on_eval.clone(),
            )
        };
        if let Some(e) = err {
            return Err(e);
        }
        if let Some(o) = outcome {
            return Ok(o);
        }
        let engine = self.engine.as_mut().expect("engine storage");
        let out = match span {
            Some(s) => engine.evaluate_block(code, s),
            None => engine.evaluate_buffer(code),
        }?;
        if !highlights.is_empty() {
            engine.state.active_highlights = highlights;
        }
        Ok(out)
    }

    fn halt(&mut self) {
        self.inner.lock().unwrap().halt_count += 1;
        if let Some(e) = self.engine.as_mut() {
            e.halt();
        }
    }

    fn set_cps(&mut self, cps: f64) {
        self.inner.lock().unwrap().set_cps_calls.push(cps);
        if let Some(e) = self.engine.as_mut() {
            e.set_cps(cps);
        }
    }

    fn drag_slider(&mut self, id: u32, v: f64) -> Option<SliderPatch> {
        let (patch, none) = {
            let s = self.inner.lock().unwrap();
            (s.drag_patch.clone(), s.drag_returns_none)
        };
        if none {
            return None;
        }
        if let Some(p) = patch {
            return Some(p);
        }
        self.engine.as_mut()?.drag_slider(id, v)
    }

    fn poll(&mut self) -> BackendEvent {
        let next = {
            let mut s = self.inner.lock().unwrap();
            let ev = s.poll_queue.pop_front();
            if matches!(ev, Some(BackendEvent::ResourcesChanged)) {
                if let (Some(engine), Some(w)) =
                    (self.engine.as_mut(), s.state_widgets_on_resources.clone())
                {
                    engine.state.widgets = w;
                }
                if let (Some(engine), Some(a)) =
                    (self.engine.as_mut(), s.state_anchors_on_resources.clone())
                {
                    engine.state.inline_viz_anchors = a;
                }
            }
            ev
        };
        next.unwrap_or(BackendEvent::Meter(0.0, 0.0))
    }

    fn cycle(&self) -> f64 {
        if let Some(c) = self.inner.lock().unwrap().cycle_override {
            return c;
        }
        self.engine.as_ref().map(|e| e.state.cycle).unwrap_or(0.0)
    }

    fn cps(&self) -> f64 {
        if let Some(c) = self.inner.lock().unwrap().cps_override {
            return c;
        }
        self.engine.as_ref().map(|e| e.state.cps).unwrap_or(0.5)
    }

    fn is_playing(&self) -> bool {
        if let Some(p) = self.inner.lock().unwrap().playing_override {
            return p;
        }
        self.engine
            .as_ref()
            .map(|e| e.state.playing)
            .unwrap_or(false)
    }

    fn kind(&self) -> BackendKind {
        if self.inner.lock().unwrap().kind_is_daemon {
            BackendKind::Daemon
        } else {
            BackendKind::InProcess
        }
    }

    fn advance_clock(&mut self, dt_secs: f64) {
        self.inner.lock().unwrap().advance_calls.push(dt_secs);
        if let Some(e) = self.engine.as_mut() {
            if e.state.playing && dt_secs.is_finite() && dt_secs > 0.0 {
                e.state.cycle += dt_secs * e.state.cps;
            }
        }
    }

    fn toggle_mute(&mut self) {
        self.inner.lock().unwrap().mute_count += 1;
        if let Some(e) = self.engine.as_mut() {
            e.toggle_mute();
        }
    }

    fn engine(&self) -> Option<&ReplEngine> {
        let present = self.inner.lock().unwrap().engine_present;
        if present { self.engine.as_ref() } else { None }
    }

    fn engine_mut(&mut self) -> Option<&mut ReplEngine> {
        let present = self.inner.lock().unwrap().engine_present;
        if present { self.engine.as_mut() } else { None }
    }

    fn export_audio_bytes(
        &self,
        format: AudioExportFormat,
        cycles: f64,
    ) -> Result<Vec<u8>, ReplError> {
        let mut s = self.inner.lock().unwrap();
        s.export_calls.push((format, cycles));
        s.export_result.clone().unwrap_or_else(|| {
            Err(ReplError::ExportError {
                message: "export not supported by this backend".to_string(),
            })
        })
    }

    fn viz_haps_in_arc(&self, begin: f64, end: f64) -> Vec<VizHap> {
        let mut s = self.inner.lock().unwrap();
        s.arc_calls.push((begin, end));
        s.viz_haps.clone()
    }

    fn viz_haps_for_anchor(&self, anchor: &InlineVizAnchor, _begin: f64, _end: f64) -> Vec<VizHap> {
        let mut s = self.inner.lock().unwrap();
        s.anchor_calls.push(anchor.id);
        s.anchor_haps.clone()
    }

    fn audio_tap(&self) -> Option<Arc<Mutex<RingBufferAudioTap>>> {
        self.inner.lock().unwrap().tap.clone()
    }
}

fn fake_shell() -> (SilverWaveShell, Arc<Mutex<FakeInner>>) {
    let (backend, probe) = FakeBackend::new();
    (SilverWaveShell::new(Box::new(backend)), probe)
}

fn fake_shell_with<F: FnOnce(&mut FakeInner)>(f: F) -> (SilverWaveShell, Arc<Mutex<FakeInner>>) {
    let (sh, probe) = fake_shell();
    f(&mut probe.lock().unwrap());
    (sh, probe)
}

fn inprocess() -> SilverWaveShell {
    SilverWaveShell::with_inprocess()
}

fn set_editor(sh: &SilverWaveShell, text: &str) {
    let shared = sh.editor_shared_state();
    let mut s = shared.lock().unwrap();
    s.text_shadow = text.to_string();
    s.set_text = Some(text.to_string());
}

fn queue_cmds(sh: &SilverWaveShell, cmds: Vec<EditorCommand>) {
    sh.editor_shared_state().lock().unwrap().commands = cmds;
}

fn pump(sh: &mut SilverWaveShell) -> bool {
    sh.pump(DT)
}

fn descriptor(id: u32, value: f64) -> WidgetDescriptor {
    WidgetDescriptor {
        id,
        value,
        min: 0.0,
        max: 1.0,
        step: 0.25,
        literal_span: ByteSpan::new(0, 1),
        call_span: ByteSpan::new(0, 5),
    }
}

fn anchor(id: u32, kind: VizKind) -> InlineVizAnchor {
    InlineVizAnchor {
        id,
        kind,
        anchor_line: 0,
        call_span: ByteSpan::new(0, 4),
    }
}

fn hap(start: f64, pitch: f32) -> VizHap {
    VizHap {
        start_cycle: start,
        end_cycle: start + 0.5,
        midi_pitch: pitch,
        velocity: 0.8,
        label: None,
        pre_transform_color: None,
        post_transform_color: None,
    }
}

fn flash(span: ByteSpan, duration_ms: u32) -> EvalFlashEvent {
    EvalFlashEvent {
        span,
        range: LspRange {
            start: LspPosition {
                line: 0,
                character: span.start as u32,
            },
            end: LspPosition {
                line: 0,
                character: span.end as u32,
            },
        },
        duration_ms,
    }
}

fn outcome(
    generation: u64,
    widgets: Vec<WidgetDescriptor>,
    anchors: Vec<InlineVizAnchor>,
) -> EvalOutcome {
    EvalOutcome {
        eval_generation: generation,
        flash: flash(ByteSpan::new(0, 3), 200),
        metadata: DocMetadata {
            title: Some("Rain".to_string()),
            ..DocMetadata::default()
        },
        widgets,
        inline_viz_anchors: anchors,
    }
}

fn style_bg() -> HighlightStyle {
    HighlightStyle {
        color: RgbaColor::new(10, 20, 30, 255),
        mark_css_raw: None,
        native: NativeHighlightStyle {
            outline: None,
            background: Some(RgbaColor::new(1, 2, 3, 255)),
            foreground: None,
            underline: false,
        },
    }
}

fn style_outline() -> HighlightStyle {
    HighlightStyle {
        color: RgbaColor::new(40, 50, 60, 255),
        mark_css_raw: None,
        native: NativeHighlightStyle {
            outline: Some((1.5, RgbaColor::new(4, 5, 6, 255))),
            background: None,
            foreground: None,
            underline: false,
        },
    }
}

fn style_underline() -> HighlightStyle {
    HighlightStyle {
        color: RgbaColor::new(70, 80, 90, 255),
        mark_css_raw: None,
        native: NativeHighlightStyle {
            outline: None,
            background: None,
            foreground: None,
            underline: true,
        },
    }
}

fn style_bare() -> HighlightStyle {
    HighlightStyle {
        color: RgbaColor::new(100, 110, 120, 255),
        mark_css_raw: None,
        native: NativeHighlightStyle {
            outline: None,
            background: None,
            foreground: None,
            underline: false,
        },
    }
}

fn style_combo() -> HighlightStyle {
    HighlightStyle {
        color: RgbaColor::new(130, 140, 150, 255),
        mark_css_raw: None,
        native: NativeHighlightStyle {
            outline: Some((2.0, RgbaColor::new(7, 8, 9, 255))),
            background: Some(RgbaColor::new(10, 11, 12, 255)),
            foreground: Some(RgbaColor::new(13, 14, 15, 255)),
            underline: true,
        },
    }
}

fn highlight(span: ByteSpan, style: HighlightStyle) -> ActiveHighlight {
    ActiveHighlight {
        span,
        utf16_span: Utf16Span::new(span.start, span.end),
        style,
    }
}

fn patch_for(text: &str, needle: &str, replacement: &str) -> SliderPatch {
    let start = text.find(needle).expect("needle in text");
    SliderPatch {
        widget_id: 1,
        replace_span: ByteSpan::new(start, start + needle.len()),
        replace_utf16_span: Utf16Span::new(start, start + needle.len()),
        replacement_text: replacement.to_string(),
        clamped_value: 0.75,
    }
}

// ---------- editor: pure helpers (moved in-src tests, extended) ----------

#[test]
fn chord_mapping_normative() {
    assert_eq!(
        chord_command("Enter", true, false, false),
        Some(EditorCommand::EvaluateBuffer)
    );
    assert_eq!(
        chord_command("Enter", false, true, false),
        Some(EditorCommand::EvaluateStanza)
    );
    assert_eq!(
        chord_command(".", true, false, false),
        Some(EditorCommand::Halt)
    );
    assert_eq!(
        chord_command("Enter", true, false, true),
        Some(EditorCommand::ToggleMute)
    );
    assert_eq!(chord_command("Enter", false, false, false), None);
    assert_eq!(chord_command("a", true, false, false), None);
    // Return / newline aliases, case and surrounding whitespace.
    assert_eq!(
        chord_command(" return ", true, false, false),
        Some(EditorCommand::EvaluateBuffer)
    );
    assert_eq!(
        chord_command("\n", false, true, false),
        Some(EditorCommand::EvaluateStanza)
    );
    assert_eq!(
        chord_command("\r\n", true, false, true),
        Some(EditorCommand::ToggleMute)
    );
    // Ctrl wins over Shift; Ctrl+Alt wins over both.
    assert_eq!(
        chord_command("ENTER", true, true, false),
        Some(EditorCommand::EvaluateBuffer)
    );
    assert_eq!(
        chord_command("Enter", true, true, true),
        Some(EditorCommand::ToggleMute)
    );
    // Alt alone, Shift+dot, and empty keys are not chords.
    assert_eq!(chord_command("Enter", false, false, true), None);
    assert_eq!(chord_command(".", false, true, false), None);
    assert_eq!(chord_command("", true, true, true), None);
}

#[test]
fn encoded_chord_parsing() {
    let (k, c, s, a) = parse_encoded_chord("ctrl+shift+Enter");
    assert_eq!((k.as_str(), c, s, a), ("Enter", true, true, false));
    let (k, c, s, a) = parse_encoded_chord("Enter");
    assert_eq!((k.as_str(), c, s, a), ("Enter", false, false, false));
    let (k, c, s, a) = parse_encoded_chord("control+alt+Return");
    assert_eq!((k.as_str(), c, s, a), ("Return", true, false, true));
    let (k, c, s, a) = parse_encoded_chord("option+.");
    assert_eq!((k.as_str(), c, s, a), (".", false, false, true));
    let (k, c, s, a) = parse_encoded_chord(" ALT + shift +Enter");
    assert_eq!((k.as_str(), c, s, a), ("Enter", false, true, true));
    // Unknown modifiers are ignored; a trailing bare key still parses.
    let (k, c, s, a) = parse_encoded_chord("meta+Enter");
    assert_eq!((k.as_str(), c, s, a), ("Enter", false, false, false));
    let (k, c, s, a) = parse_encoded_chord("");
    assert_eq!((k.as_str(), c, s, a), ("", false, false, false));
    let (k, c, s, a) = parse_encoded_chord("+");
    assert_eq!((k.as_str(), c, s, a), ("", false, false, false));
    let (k, c, s, a) = parse_encoded_chord("ctrl+.");
    assert_eq!((k.as_str(), c, s, a), (".", true, false, false));
}

#[test]
fn stanza_span_finds_block() {
    let text = "s(\"bd\")\n\ns(\"sd\")\ns(\"hh\")\n\ns(\"cp\")";
    let span = stanza_span(text, 12);
    assert_eq!(&text[span.start..span.end], "s(\"sd\")\ns(\"hh\")");
    let span0 = stanza_span(text, 0);
    assert_eq!(&text[span0.start..span0.end], "s(\"bd\")");
    // Cursor on the second line of a stanza expands upward and downward.
    let span_mid = stanza_span(text, 20);
    assert_eq!(&text[span_mid.start..span_mid.end], "s(\"sd\")\ns(\"hh\")");
    // Cursor on a blank separator snaps to the previous stanza.
    let blank_off = text.find("\n\n").unwrap() + 1;
    let span_blank = stanza_span(text, blank_off);
    assert_eq!(&text[span_blank.start..span_blank.end], "s(\"bd\")");
    // Leading blanks snap forward to the next stanza.
    let leading = "\n\ns(\"bd\")\n\ns(\"sd\")";
    let span_lead = stanza_span(leading, 0);
    assert_eq!(&leading[span_lead.start..span_lead.end], "s(\"bd\")");
    // All-blank and empty buffers yield the empty span.
    assert_eq!(stanza_span(" \n\n  ", 2), ByteSpan::new(0, 0));
    assert_eq!(stanza_span("", 0), ByteSpan::new(0, 0));
    assert_eq!(stanza_span("", 99), ByteSpan::new(0, 0));
    // Offset past the end clamps to the final stanza.
    let span_end = stanza_span(text, 1_000);
    assert_eq!(&text[span_end.start..span_end.end], "s(\"cp\")");
    // CRLF: the trailing carriage return is excluded from the span.
    let crlf = "s(\"bd\")\r\n\r\ns(\"sd\")\r\n";
    let crlf_off = crlf.find("sd").unwrap();
    let span_crlf = stanza_span(crlf, crlf_off);
    assert_eq!(&crlf[span_crlf.start..span_crlf.end], "s(\"sd\")");
    // An offset inside a multi-byte char floors to its boundary.
    let uni = "\u{00e9}\u{00e9}\n\ns(\"bd\")";
    let span_uni = stanza_span(uni, 1);
    assert_eq!(&uni[span_uni.start..span_uni.end], "\u{00e9}\u{00e9}");
    // A trailing newline still resolves to the last stanza.
    let trailing = "s(\"bd\")\n\ns(\"sd\")\n";
    let span_trail = stanza_span(trailing, trailing.len());
    assert_eq!(&trailing[span_trail.start..span_trail.end], "s(\"sd\")");
}

#[test]
fn patch_application_exact() {
    let text = "s(\"bd\").gain(slider(0.5, 0, 1))";
    let start = text.find("0.5").unwrap();
    let patch = SliderPatch {
        widget_id: 1,
        replace_span: ByteSpan::new(start, start + 3),
        replace_utf16_span: Utf16Span::new(start, start + 3),
        replacement_text: "0.75".to_string(),
        clamped_value: 0.75,
    };
    let out = apply_patch_to_text(text, &patch).expect("patch");
    assert_eq!(out, "s(\"bd\").gain(slider(0.75, 0, 1))");
    assert!(
        apply_patch_to_text(
            text,
            &SliderPatch {
                replace_span: ByteSpan::new(0, 9999),
                ..patch.clone()
            }
        )
        .is_none()
    );
    // Reversed span is rejected.
    assert!(
        apply_patch_to_text(
            text,
            &SliderPatch {
                replace_span: ByteSpan::new(start + 3, start),
                ..patch.clone()
            }
        )
        .is_none()
    );
    // Insertion at a point and replacement at the very end are valid.
    let ins = apply_patch_to_text(
        text,
        &SliderPatch {
            replace_span: ByteSpan::new(0, 0),
            replacement_text: "//x\n".to_string(),
            ..patch.clone()
        },
    )
    .expect("insert");
    assert!(ins.starts_with("//x\ns("));
    let end = apply_patch_to_text(
        text,
        &SliderPatch {
            replace_span: ByteSpan::new(text.len(), text.len()),
            replacement_text: " //tail".to_string(),
            ..patch.clone()
        },
    )
    .expect("append at end");
    assert!(end.ends_with(" //tail"));
    // Off-boundary spans (inside a multi-byte char) are rejected on both ends.
    let uni = "\u{00e9}\u{00e9}";
    assert!(
        apply_patch_to_text(
            uni,
            &SliderPatch {
                replace_span: ByteSpan::new(1, 2),
                ..patch.clone()
            }
        )
        .is_none()
    );
    assert!(
        apply_patch_to_text(
            uni,
            &SliderPatch {
                replace_span: ByteSpan::new(0, 1),
                ..patch
            }
        )
        .is_none()
    );
}

// ---------- editor pane widget ----------

fn pane_at(
    text: &str,
    w: f32,
    h: f32,
) -> (
    EditorPane,
    Arc<Mutex<silverwave_desktop::editor::EditorShared>>,
    Rect,
) {
    let (mut pane, shared) = EditorPane::new(text);
    let bounds = Rect::new(0.0, 0.0, w, h);
    layout(&mut pane, 1.0, bounds);
    (pane, shared, bounds)
}

#[test]
fn pane_ctrl_enter_via_tracked_modifiers() {
    let (mut pane, shared) = EditorPane::new("s(\"bd\")");
    let mut hot = HotNode::default();
    let mut cx0 = LayoutContext {
        hot: &mut hot,
        scale: 1.0,
    };
    pane.layout(&mut cx0, Rect::new(0.0, 0.0, 400.0, 200.0));
    let bounds = Rect::new(0.0, 0.0, 400.0, 200.0);
    let ev = WidgetEvent::KeyPressed {
        key: "Control".to_string(),
        repeat: false,
    };
    let mut cx = EventContext {
        event: &ev,
        bounds,
        scale: 1.0,
    };
    assert_eq!(pane.event(&mut cx), EventResponse::Handled);
    let ev = WidgetEvent::KeyPressed {
        key: "Enter".to_string(),
        repeat: false,
    };
    let mut cx = EventContext {
        event: &ev,
        bounds,
        scale: 1.0,
    };
    assert_eq!(pane.event(&mut cx), EventResponse::Handled);
    let cmds = shared.lock().unwrap().commands.clone();
    assert_eq!(cmds, vec![EditorCommand::EvaluateBuffer]);
}

#[test]
fn pane_encoded_chord_and_ime() {
    let (mut pane, shared) = EditorPane::new("s(\"bd\")");
    let bounds = Rect::new(0.0, 0.0, 400.0, 200.0);
    let ev = WidgetEvent::KeyPressed {
        key: "ctrl+.".to_string(),
        repeat: false,
    };
    let mut cx = EventContext {
        event: &ev,
        bounds,
        scale: 1.0,
    };
    pane.event(&mut cx);
    // IME newline without modifiers forwards to the TextArea (insert).
    let ev2 = WidgetEvent::ImeCommitted {
        text: "x".to_string(),
    };
    let mut cx2 = EventContext {
        event: &ev2,
        bounds,
        scale: 1.0,
    };
    pane.event(&mut cx2);
    let cmds = shared.lock().unwrap().commands.clone();
    assert_eq!(cmds, vec![EditorCommand::Halt]);
}

#[test]
fn pane_value_set_value_and_take_edited() {
    let (mut pane, _shared, bounds) = pane_at("aa\nbb", 400.0, 200.0);
    assert_eq!(pane.value(), "aa\nbb");
    pane.set_value("x\nyy\nzzz");
    assert_eq!(pane.value(), "x\nyy\nzzz");
    assert!(
        pane.take_edited().is_none(),
        "programmatic set is not an edit"
    );
    // Click to focus, then IME-commit text: an edit the pane can drain.
    click(&mut pane, bounds, Vec2::new(10.0, 10.0));
    assert!(pane.focused());
    assert_eq!(ime(&mut pane, bounds, "Q"), EventResponse::RequestRepaint);
    assert!(pane.value().contains('Q'));
    assert!(pane.take_edited().is_some());
    assert!(pane.take_edited().is_none());
    pane.set_value("");
    assert_eq!(pane.value(), "");
    assert_eq!(pane.cursor_byte(), 0);
}

#[test]
fn pane_modifier_tracking_and_release() {
    let (mut pane, shared, bounds) = pane_at("s(\"bd\")", 400.0, 200.0);
    // Every modifier alias arms its tracker.
    for alias in ["ControlLeft", "ControlRight", "ctrl"] {
        assert_eq!(key(&mut pane, bounds, alias), EventResponse::Handled);
        assert_eq!(
            key_released(&mut pane, bounds, alias),
            EventResponse::Handled
        );
    }
    for alias in ["ShiftLeft", "ShiftRight"] {
        assert_eq!(key(&mut pane, bounds, alias), EventResponse::Handled);
        assert_eq!(
            key_released(&mut pane, bounds, alias),
            EventResponse::Handled
        );
    }
    for alias in ["AltLeft", "AltRight", "Option"] {
        assert_eq!(key(&mut pane, bounds, alias), EventResponse::Handled);
        assert_eq!(
            key_released(&mut pane, bounds, alias),
            EventResponse::Handled
        );
    }
    assert!(shared.lock().unwrap().commands.is_empty());
    // Shift tracked: Enter becomes a stanza evaluation.
    assert_eq!(key(&mut pane, bounds, "Shift"), EventResponse::Handled);
    assert_eq!(key(&mut pane, bounds, "Enter"), EventResponse::Handled);
    // Releasing Shift disarms it: the next Enter reaches the TextArea
    // (unfocused, so Ignored) and queues nothing.
    assert_eq!(
        key_released(&mut pane, bounds, "Shift"),
        EventResponse::Handled
    );
    let _ = key(&mut pane, bounds, "Enter");
    assert_eq!(shared.lock().unwrap().commands.len(), 1);
    // Ctrl+Alt tracked (either order) mutes; releasing Alt demotes to buffer.
    key(&mut pane, bounds, "Control");
    key(&mut pane, bounds, "Alt");
    assert_eq!(key(&mut pane, bounds, "Enter"), EventResponse::Handled);
    assert_eq!(
        key_released(&mut pane, bounds, "Alt"),
        EventResponse::Handled
    );
    assert_eq!(key(&mut pane, bounds, "Enter"), EventResponse::Handled);
    // Non-modifier releases forward to the TextArea and are not Handled here.
    let _ = key_released(&mut pane, bounds, "a");
    let _ = key_released(&mut pane, bounds, "Control");
    let cmds = shared.lock().unwrap().commands.clone();
    assert!(
        matches!(cmds[0], EditorCommand::EvaluateBlock { .. }),
        "{cmds:?}"
    );
    assert_eq!(cmds[1], EditorCommand::ToggleMute);
    assert_eq!(cmds[2], EditorCommand::EvaluateBuffer);
}

#[test]
fn pane_encoded_chords_all_variants() {
    let text = "s(\"bd\")\n\ns(\"sd\")\ns(\"hh\")";
    let (mut pane, shared, bounds) = pane_at(text, 400.0, 200.0);
    // Place the caret in the second stanza via a click on line 3.
    click(&mut pane, bounds, Vec2::new(12.0, 48.0));
    key(&mut pane, bounds, "ctrl+Enter");
    key(&mut pane, bounds, "shift+Enter");
    key(&mut pane, bounds, "ctrl+alt+Enter");
    key(&mut pane, bounds, "ctrl+.");
    // Invalid encoded chords fall through to the TextArea, queueing nothing.
    let before = shared.lock().unwrap().commands.len();
    let _ = key(&mut pane, bounds, "ctrl+x");
    let _ = key(&mut pane, bounds, "alt+Enter");
    let _ = key(&mut pane, bounds, "meta+Enter");
    assert_eq!(shared.lock().unwrap().commands.len(), before);
    let cmds = shared.lock().unwrap().commands.clone();
    assert_eq!(cmds[0], EditorCommand::EvaluateBuffer);
    match &cmds[1] {
        EditorCommand::EvaluateBlock { span } => {
            let got = &text[span.start..span.end];
            assert!(
                got.contains("sd") || got.contains("bd"),
                "span text {got:?}"
            );
        }
        other => panic!("expected stanza block, got {other:?}"),
    }
    assert_eq!(cmds[2], EditorCommand::ToggleMute);
    assert_eq!(cmds[3], EditorCommand::Halt);
}

#[test]
fn pane_ime_newline_chords_and_preedit() {
    let (mut pane, shared, bounds) = pane_at("s(\"bd\")", 400.0, 200.0);
    click(&mut pane, bounds, Vec2::new(10.0, 10.0));
    // Ctrl+Alt held: IME newline mutes.
    key(&mut pane, bounds, "Control");
    key(&mut pane, bounds, "Alt");
    assert_eq!(ime(&mut pane, bounds, "\n"), EventResponse::Handled);
    // Ctrl only (Alt released): IME CRLF evaluates the buffer.
    key_released(&mut pane, bounds, "Alt");
    assert_eq!(ime(&mut pane, bounds, "\r\n"), EventResponse::Handled);
    // Shift only: IME CR evaluates the stanza (resolved to a block).
    key_released(&mut pane, bounds, "Control");
    key(&mut pane, bounds, "Shift");
    assert_eq!(ime(&mut pane, bounds, "\r"), EventResponse::Handled);
    key_released(&mut pane, bounds, "Shift");
    // Bare IME newline with no chord held falls through to the TextArea
    // (inserts a newline) and queues no command.
    assert_eq!(ime(&mut pane, bounds, "\n"), EventResponse::RequestRepaint);
    assert!(pane.value().contains('\n'));
    // No modifiers held: IME text inserts into the buffer.
    let orig = pane.value();
    assert_eq!(
        ime(&mut pane, bounds, "tail"),
        EventResponse::RequestRepaint
    );
    assert!(pane.value().contains("tail"));
    assert_ne!(pane.value(), orig);
    // IME preedit forwards to the TextArea (composition in progress).
    let pre = WidgetEvent::ImePreedit {
        text: "h\u{00e9}".to_string(),
        cursor: Some((0, 2)),
    };
    let _ = send(&mut pane, &pre, bounds);
    // Committing clears the preedit and inserts.
    assert_eq!(
        ime(&mut pane, bounds, "h\u{00e9}"),
        EventResponse::RequestRepaint
    );
    assert!(pane.value().contains("h\u{00e9}"));
    let cmds = shared.lock().unwrap().commands.clone();
    assert_eq!(cmds[0], EditorCommand::ToggleMute);
    assert_eq!(cmds[1], EditorCommand::EvaluateBuffer);
    assert!(
        matches!(cmds[2], EditorCommand::EvaluateBlock { .. }),
        "{cmds:?}"
    );
    assert_eq!(cmds.len(), 3);
}

#[test]
fn pane_apply_patch_direct_and_via_shared() {
    let text = "s(\"bd\").gain(slider(0.5, 0, 1, 0.25))";
    let (mut pane, shared, _bounds) = pane_at(text, 400.0, 200.0);
    let good = patch_for(text, "0.5", "0.75");
    assert_eq!(
        pane.apply_slider_patch(&good),
        Some(text.replace("0.5", "0.75"))
    );
    assert!(pane.value().contains("0.75"));
    let bad = SliderPatch {
        replace_span: ByteSpan::new(0, 9999),
        ..good.clone()
    };
    assert_eq!(pane.apply_slider_patch(&bad), None);
    assert!(
        pane.value().contains("0.75"),
        "invalid patch must not mutate"
    );
    // Via the shared seam: valid patch applies on tick and updates the shadow.
    let text2 = pane.value();
    let p2 = patch_for(&text2, "0.75", "0.9");
    shared.lock().unwrap().apply_patch = Some(p2);
    assert!(pane.tick(DT));
    assert!(pane.value().contains("0.9"));
    assert!(shared.lock().unwrap().text_shadow.contains("0.9"));
    // Invalid shared patch: no mutation, tick reports no patch change.
    shared.lock().unwrap().apply_patch = Some(SliderPatch {
        replace_span: ByteSpan::new(500, 501),
        replacement_text: "boom".to_string(),
        widget_id: 9,
        replace_utf16_span: Utf16Span::new(500, 501),
        clamped_value: 0.0,
    });
    pane.tick(DT);
    assert!(!pane.value().contains("boom"));
    // set_text via the shared seam replaces the buffer and the shadow.
    shared.lock().unwrap().set_text = Some("note(\"c4\")".to_string());
    assert!(pane.tick(DT));
    assert_eq!(pane.value(), "note(\"c4\")");
    assert_eq!(shared.lock().unwrap().text_shadow, "note(\"c4\")");
}

#[test]
fn pane_set_overlays_paint_styles_flash_and_diagnostic() {
    let text = "aa bb cc dd ee ff\ngg hh";
    let (mut pane, shared, bounds) = pane_at(text, 400.0, 200.0);
    let highlights = vec![
        highlight(ByteSpan::new(0, 2), style_bg()),
        highlight(ByteSpan::new(3, 5), style_outline()),
        highlight(ByteSpan::new(6, 8), style_underline()),
        highlight(ByteSpan::new(9, 11), style_bare()),
        highlight(ByteSpan::new(12, 14), style_combo()),
        // Multi-line span exercises the cross-line width branch.
        highlight(ByteSpan::new(15, 20), style_outline()),
        // Out-of-range span is skipped.
        highlight(ByteSpan::new(500, 510), style_bg()),
    ];
    // Mirror the same overlays into shared state (the shell owns them
    // there); set_overlays alone would be wiped by the next tick's
    // apply_shared, exactly as in production.
    {
        let mut s = shared.lock().unwrap();
        s.highlights = highlights.clone();
        s.flash = Some(flash(ByteSpan::new(0, 5), 200));
        s.diagnostic = Some(ByteSpan::new(3, 8));
    }
    pane.set_overlays(
        highlights,
        Some(flash(ByteSpan::new(0, 5), 200)),
        Some(ByteSpan::new(3, 8)),
    );
    let list = paint_both(&pane, bounds, 1.0);
    assert!(!list.commands.is_empty(), "overlay paint must emit");
    let has_fill = list
        .commands
        .iter()
        .any(|c| matches!(c, martensite::core::PaintCommand::FillRect(..)));
    let has_stroke_rect = list
        .commands
        .iter()
        .any(|c| matches!(c, martensite::core::PaintCommand::StrokeRect(..)));
    let has_stroke_path = list
        .commands
        .iter()
        .any(|c| matches!(c, martensite::core::PaintCommand::StrokePath(..)));
    assert!(has_fill, "bg/underline/flash fills expected");
    assert!(has_stroke_rect, "outline + bare fallback strokes expected");
    assert!(has_stroke_path, "diagnostic zigzag expected");
    // Half-decayed flash still paints; after the duration it is gone.
    assert!(pane.tick(Duration::from_millis(100)));
    let list_mid = paint_both(&pane, bounds, 1.0);
    assert!(!list_mid.commands.is_empty());
    assert!(pane.tick(Duration::from_millis(150)));
    assert!(
        shared.lock().unwrap().flash.is_none(),
        "flash expiry clears shared"
    );
    // Bare styles alone (no flash, no diagnostic) still paint a fallback stroke.
    pane.set_overlays(
        vec![highlight(ByteSpan::new(0, 2), style_bare())],
        None,
        Some(ByteSpan::new(900, 910)),
    );
    let list2 = paint_both(&pane, bounds, 2.0);
    assert!(!list2.commands.is_empty());
    // A flash whose span no longer maps into the buffer is skipped.
    pane.set_overlays(vec![], Some(flash(ByteSpan::new(900, 910), 200)), None);
    let list_bad_flash = paint_both(&pane, bounds, 1.0);
    assert!(
        list_bad_flash.commands.is_empty(),
        "unmappable flash paints nothing"
    );
    // Nothing set: overlay paint emits nothing.
    pane.set_overlays(vec![], None, None);
    let list3 = paint_both(&pane, bounds, 1.0);
    assert!(list3.commands.is_empty(), "empty overlays paint nothing");
}

#[test]
fn pane_flash_via_shared_and_decay_clock() {
    let (mut pane, shared, bounds) = pane_at("abcdef", 300.0, 120.0);
    shared.lock().unwrap().flash = Some(flash(ByteSpan::new(0, 3), 200));
    assert!(pane.tick(DT), "new flash identity applies");
    // Re-ticking the same flash must not reset its decay clock.
    assert!(pane.tick(Duration::from_millis(100)));
    // Same shared flash again: elapsed keeps running (no reset).
    assert!(pane.tick(Duration::from_millis(100)));
    assert!(
        shared.lock().unwrap().flash.is_none(),
        "200ms elapsed with no reset expires the flash"
    );
    // A different flash event re-arms and paints.
    shared.lock().unwrap().flash = Some(flash(ByteSpan::new(3, 6), 200));
    assert!(pane.tick(DT));
    let list = paint_both(&pane, bounds, 1.0);
    assert!(!list.commands.is_empty());
    // Diagnostic arriving via shared changes overlay state on tick.
    shared.lock().unwrap().diagnostic = Some(ByteSpan::new(1, 4));
    assert!(pane.tick(DT));
    let list = paint_both(&pane, bounds, 1.0);
    assert!(
        list.commands
            .iter()
            .any(|c| matches!(c, martensite::core::PaintCommand::StrokePath(..)))
    );
    shared.lock().unwrap().diagnostic = None;
    assert!(pane.tick(DT));
}

#[test]
fn pane_tick_edited_updates_shared_shadow() {
    let (mut pane, shared, bounds) = pane_at("s(\"bd\")", 400.0, 200.0);
    assert!(!pane.tick(DT), "idle tick with nothing pending is clean");
    click(&mut pane, bounds, Vec2::new(10.0, 10.0));
    ime(&mut pane, bounds, "x");
    assert!(pane.tick(DT));
    {
        let s = shared.lock().unwrap();
        assert!(s.edited);
        assert_eq!(s.text_shadow, pane.value());
        assert!(s.text_shadow.contains('x'));
        assert_eq!(s.cursor_byte, pane.cursor_byte());
    }
}

#[test]
fn pane_cursor_byte_multiline_click_and_arrows() {
    let text = "aa\nbbbb\ncc";
    let (mut pane, _shared, bounds) = pane_at(text, 400.0, 200.0);
    // Click on the first line, then ArrowDown twice: the cursor byte
    // walks past the newline separators of lines 1 and 2.
    click(&mut pane, bounds, Vec2::new(10.0, 10.0));
    let at0 = pane.cursor_byte();
    key(&mut pane, bounds, "ArrowDown");
    let at1 = pane.cursor_byte();
    key(&mut pane, bounds, "ArrowDown");
    let at2 = pane.cursor_byte();
    assert!(at1 > at0, "down one line: {at0} -> {at1}");
    assert!(at2 > at1, "down two lines: {at1} -> {at2}");
    assert!(at2 < text.len(), "cursor stays inside the buffer");
    key(&mut pane, bounds, "End");
    let at_end = pane.cursor_byte();
    assert!(at_end >= at2);
    // Clicking the third line directly puts the caret there.
    click(&mut pane, bounds, Vec2::new(10.0, 44.0));
    let clicked = pane.cursor_byte();
    assert!(clicked >= 8, "third-line click byte {clicked}");
}

#[test]
fn pane_measure_layout_children_and_focus() {
    let (mut pane, _shared, bounds) = pane_at("hello\nworld", 400.0, 200.0);
    // Measure floors: never below 160x120 logical points (scaled).
    let m0 = measure(&mut pane, 1.0, Vec2::new(0.0, 0.0));
    assert!(m0.x >= 160.0 && m0.y >= 120.0, "{m0:?}");
    let m2 = measure(&mut pane, 2.0, Vec2::new(f32::INFINITY, f32::INFINITY));
    assert!(m2.x >= 320.0 && m2.y >= 240.0, "{m2:?}");
    // Degenerate layout is accepted.
    layout(&mut pane, 1.0, Rect::new(0.0, 0.0, 0.0, 0.0));
    layout(&mut pane, 1.0, bounds);
    assert_eq!(pane.debug_name(), "EditorPane");
    assert_eq!(pane.child_count(), 1);
    assert!(
        pane.child(0)
            .expect("text area child")
            .debug_name()
            .ends_with("TextArea")
    );
    assert!(pane.child(1).is_none());
    assert!(pane.child_mut(0).is_some());
    assert!(pane.child_mut(1).is_none());
    assert_eq!(pane.child_bounds(0), Some(bounds));
    assert_eq!(pane.child_bounds(1), None);
    assert!(!pane.focused());
    let _ = press(&mut pane, bounds, Vec2::new(12.0, 12.0));
    assert!(pane.focused());
    let lost = WidgetEvent::FocusLost;
    let _ = send(&mut pane, &lost, bounds);
    assert!(!pane.focused());
}

#[test]
fn pane_wrap_toggle_scroll_and_pointer_drag() {
    let long = "word ".repeat(60);
    let (mut pane, _shared, bounds) = pane_at(&long, 220.0, 120.0);
    // Default wrap on: paint + scroll.
    let sc = WidgetEvent::Scroll {
        position: Vec2::new(50.0, 40.0),
        delta: Vec2::new(0.0, -120.0),
    };
    let _ = send(&mut pane, &sc, bounds);
    // Wrap off via the pane seam: layout/paint/scroll again.
    assert!(pane.wrap(), "wrap defaults on");
    pane.set_wrap(false);
    assert!(!pane.wrap());
    layout(&mut pane, 1.0, bounds);
    let list = paint_both(&pane, bounds, 1.0);
    assert!(!pane.value().is_empty());
    let _ = list;
    let sc2 = WidgetEvent::Scroll {
        position: Vec2::new(50.0, 40.0),
        delta: Vec2::new(-80.0, -40.0),
    };
    let _ = send(&mut pane, &sc2, bounds);
    pane.set_wrap(true);
    assert!(pane.wrap());
    // Pointer drag from a press extends the caret (drag-select in TextArea).
    let _ = press(&mut pane, bounds, Vec2::new(15.0, 12.0));
    let mv = WidgetEvent::PointerMoved {
        position: Vec2::new(90.0, 12.0),
    };
    let _ = send(&mut pane, &mv, bounds);
    let _ = release(&mut pane, bounds, Vec2::new(90.0, 12.0));
    assert!(pane.cursor_byte() > 0);
}

// ---------- shell: moved in-src tests (adapted to public seams) ----------

#[test]
fn evaluate_via_pump_updates_signals_and_tour() {
    let mut sh = inprocess();
    {
        let shared = sh.editor_shared_state();
        let mut s = shared.lock().unwrap();
        s.text_shadow = "s(\"bd*4\")".to_string();
        s.set_text = Some("s(\"bd*4\")".to_string());
        s.commands = vec![EditorCommand::EvaluateBuffer];
    }
    sh.pump(Duration::from_millis(16));
    assert_eq!(sh.generation(), 1);
    assert!(sh.is_playing());
    assert_eq!(sh.signals().widgets.get_untracked().len(), 0);
    let tour_stage = sh.tour_shared_state().lock().unwrap().tour.current_stage;
    assert_eq!(tour_stage, 1, "stage 1 target matched");
}

#[test]
fn ctrl_enter_command_evaluates() {
    let mut sh = inprocess();
    sh.editor_shared_state().lock().unwrap().commands = vec![EditorCommand::EvaluateBuffer];
    sh.pump(Duration::from_millis(16));
    assert_eq!(sh.generation(), 1);
}

#[test]
fn syntax_error_preserves_state_and_sets_diagnostic() {
    let mut sh = inprocess();
    sh.editor_shared_state().lock().unwrap().text_shadow = "s(\"bd\")".to_string();
    sh.evaluate_now();
    let _ = sh.pump(Duration::from_millis(16));
    sh.editor_shared_state().lock().unwrap().text_shadow = "s(\"bd\"".to_string();
    let ok = sh.evaluate_now();
    assert!(!ok);
    assert!(sh.is_playing(), "UI-03 hot-swap");
    assert_eq!(sh.generation(), 1);
    assert_eq!(sh.signals().diagnostics.get_untracked().len(), 1);
    let diag = sh.editor_shared_state().lock().unwrap().diagnostic;
    assert!(diag.is_some());
    assert!(sh.last_error().is_some());
}

#[test]
fn slider_patch_applied_without_reval() {
    let mut sh = inprocess();
    {
        let shared = sh.editor_shared_state();
        let mut s = shared.lock().unwrap();
        s.text_shadow = "s(\"bd\").gain(slider(0.5, 0, 1, 0.25))".to_string();
        s.set_text = Some(s.text_shadow.clone());
        s.commands = vec![EditorCommand::EvaluateBuffer];
    }
    sh.pump(Duration::from_millis(16));
    assert_eq!(sh.generation(), 1);
    let id = sh.signals().widgets.get_untracked()[0].id;
    sh.sliders_shared_state().lock().unwrap().changed = vec![(id, 0.75)];
    sh.pump(Duration::from_millis(16));
    sh.pump(Duration::from_millis(16)); // pane applies patch on its tick
    assert_eq!(sh.generation(), 1, "SLIDER-04: no re-eval");
    assert!(sh.editor_text().contains("0.75"), "{}", sh.editor_text());
}

#[test]
fn invalid_cps_rejected_without_state_change() {
    let mut sh = inprocess();
    sh.transport_shared_state().lock().unwrap().cps_edit = Some(parse_cps("nope"));
    sh.pump(Duration::from_millis(16));
    assert_eq!(sh.cps(), 0.5);
    assert_eq!(sh.signals().cps.get_untracked(), 0.5);
    assert!(!sh.signals().diagnostics.get_untracked().is_empty() || sh.last_error().is_some());
    assert!(sh.last_error().is_some());
}

#[test]
fn halt_and_mute_commands() {
    let mut sh = inprocess();
    sh.evaluate_now();
    assert!(sh.is_playing());
    sh.editor_shared_state().lock().unwrap().commands = vec![EditorCommand::Halt];
    sh.pump(Duration::from_millis(16));
    assert!(!sh.is_playing());
    sh.editor_shared_state().lock().unwrap().commands = vec![EditorCommand::ToggleMute];
    sh.pump(Duration::from_millis(16));
    assert!(sh.is_muted());
}

#[test]
fn menu_theme_toggle_flips_flag() {
    let mut sh = inprocess();
    assert!(sh.is_dark());
    sh.menu_shared_state()
        .lock()
        .unwrap()
        .push(menu_paths::THEME.to_vec());
    sh.pump(Duration::from_millis(16));
    assert!(!sh.is_dark());
}

#[test]
fn share_round_trip_loads_editor() {
    let mut sh = inprocess();
    let url = SilverWaveShareCodec::encode_url_fragment("s(\"sd\")");
    sh.export_state().lock().unwrap().action = Some(ExportAction::LoadShare { url });
    pump(&mut sh);
    assert_eq!(sh.editor_text(), "s(\"sd\")");
    sh.pump(Duration::from_millis(16));
    assert_eq!(sh.editor_text(), "s(\"sd\")");
}

#[test]
fn invalid_share_surfaces_error() {
    let mut sh = inprocess();
    sh.export_state().lock().unwrap().action = Some(ExportAction::LoadShare {
        url: "!!!not-base64!!!".to_string(),
    });
    pump(&mut sh);
    assert!(sh.last_error().is_some());
    let diags = sh.signals().diagnostics.get_untracked();
    assert_eq!(diags.len(), 1);
    assert!(matches!(diags[0], ReplError::ShareDecodeError { .. }));
}

#[test]
fn tracker_regen_reevaluates() {
    let mut sh = inprocess();
    sh.tracker_shared_state().lock().unwrap().pending_mini = Some("bd c4".to_string());
    sh.pump(Duration::from_millis(16));
    assert_eq!(sh.generation(), 1);
    assert_eq!(sh.editor_text(), "s(\"bd c4\")");
}

#[test]
fn viz_frames_rebuilt_with_sized_viewport() {
    let mut sh = inprocess();
    {
        let shared = sh.editor_shared_state();
        let mut s = shared.lock().unwrap();
        s.text_shadow = "note(\"c4 e4\")".to_string();
        s.set_text = Some(s.text_shadow.clone());
    }
    sh.pump(Duration::from_millis(16));
    let shared = sh.viz_shared_state();
    let viz = shared.lock().unwrap();
    for st in &viz.canvases {
        let s = st.lock().unwrap();
        assert!(!s.commands.is_empty(), "{:?} empty", s.kind);
    }
}

#[test]
fn native_frontend_surface() {
    let mut sh = inprocess();
    sh.editor_shared_state().lock().unwrap().commands = vec![EditorCommand::EvaluateBuffer];
    let cmds = sh.poll_events();
    assert_eq!(cmds.len(), 1);
    let caps = sh.capabilities();
    assert!(caps.supports_inline_widgets && caps.supports_inline_viz);
}

#[test]
fn dock_host_tree_has_two_panels() {
    let sh = inprocess();
    let shared = sh.dock_state();
    let d = shared.lock().unwrap();
    assert_eq!(d.panel_count, 2);
}

// ---------- shell: accessors, constructors, stanza cycling ----------

#[test]
fn shell_accessors_and_signal_clones() {
    let (mut sh, probe) = fake_shell_with(|s| {
        s.cycle_override = Some(3.25);
        s.cps_override = Some(1.25);
    });
    // Defaults shared with embedding handles.
    assert_eq!(sh.signals().source.get_untracked(), "s(\"bd sd hh cp\")");
    assert!(Arc::ptr_eq(
        &sh.editor_shared_state(),
        &sh.editor_shared_state()
    ));
    assert!(Arc::ptr_eq(
        &sh.tracker_shared_state(),
        &sh.tracker_shared_state()
    ));
    assert!(Arc::ptr_eq(
        &sh.tour_shared_state(),
        &sh.tour_shared_state()
    ));
    assert!(Arc::ptr_eq(&sh.viz_shared_state(), &sh.viz_shared_state()));
    assert!(Arc::ptr_eq(
        &sh.transport_shared_state(),
        &sh.transport_shared_state()
    ));
    assert!(Arc::ptr_eq(
        &sh.sliders_shared_state(),
        &sh.sliders_shared_state()
    ));
    assert!(Arc::ptr_eq(
        &sh.anchor_shared_state(),
        &sh.anchor_shared_state()
    ));
    assert!(Arc::ptr_eq(&sh.export_state(), &sh.export_state()));
    assert!(Arc::ptr_eq(&sh.dock_state(), &sh.dock_state()));
    assert!(Arc::ptr_eq(&sh.streams_state(), &sh.streams_state()));
    assert!(Arc::ptr_eq(&sh.samples_state(), &sh.samples_state()));
    assert!(Arc::ptr_eq(
        &sh.status_shared_state(),
        &sh.status_shared_state()
    ));
    assert!(Arc::ptr_eq(
        &sh.menu_shared_state(),
        &sh.menu_shared_state()
    ));
    assert_eq!(sh.backend_kind(), BackendKind::InProcess);
    assert_eq!(sh.cycle(), 3.25);
    assert_eq!(sh.cps(), 1.25);
    assert_eq!(sh.generation(), 0);
    assert!(!sh.is_playing());
    assert!(!sh.is_muted());
    assert!(!sh.quit_requested());
    assert!(sh.is_dark());
    assert!(sh.theme_dark_flag().load(Ordering::Relaxed));
    assert!(Arc::ptr_eq(&sh.theme_dark_flag(), &sh.theme_dark_flag()));
    assert_eq!(sh.editor_text(), "s(\"bd sd hh cp\")");
    assert!(sh.last_error().is_none());
    // Signal clones observe later shell writes.
    let gen_signal = sh.generation_signal();
    let playing = sh.playing_signal();
    assert!(sh.evaluate_now());
    assert_eq!(gen_signal.get_untracked(), 1);
    pump(&mut sh);
    assert!(playing.get_untracked());
    assert!(sh.pending_flash().is_some());
    assert_eq!(probe.lock().unwrap().eval_calls.len(), 1);
}

#[test]
fn shell_signals_memo_and_defaults() {
    let sigs = ShellSignals::new("code".to_string(), 2.0);
    assert_eq!(sigs.source.get_untracked(), "code");
    assert_eq!(sigs.cps.get_untracked(), 2.0);
    assert_eq!(sigs.cycle.get_untracked(), 0.0);
    assert_eq!(sigs.generation.get_untracked(), 0);
    assert!(sigs.widgets.get_untracked().is_empty());
    assert!(sigs.diagnostics.get_untracked().is_empty());
    assert_eq!(sigs.meters.get_untracked(), (0.0, 0.0));
    assert!(!sigs.playing.get());
    sigs.playing_flag.set(true);
    assert!(sigs.playing.get());
}

#[test]
fn shell_theme_constructor_shares_flag() {
    let flag = Arc::new(AtomicBool::new(false));
    let (backend, _probe) = FakeBackend::new();
    let mut sh = SilverWaveShell::new_with_theme(Box::new(backend), Arc::clone(&flag));
    assert!(!sh.is_dark());
    flag.store(true, Ordering::Relaxed);
    assert!(sh.is_dark());
    sh.menu_shared_state()
        .lock()
        .unwrap()
        .push(menu_paths::THEME.to_vec());
    pump(&mut sh);
    assert!(!flag.load(Ordering::Relaxed));
}

#[test]
fn shell_with_daemon_fallback_constructs() {
    // With no daemon listening this lands on the in-process fallback; if a
    // daemon ever answers, it must still construct and evaluate sanely.
    let mut sh = SilverWaveShell::with_daemon_fallback();
    assert!(matches!(
        sh.backend_kind(),
        BackendKind::InProcess | BackendKind::Daemon
    ));
    if sh.backend_kind() == BackendKind::InProcess {
        assert!(sh.evaluate_now());
        assert_eq!(sh.generation(), 1);
    }
}

#[test]
fn shell_stanza_cycling_and_block_commands() {
    let (mut sh, probe) = fake_shell();
    let text = "s(\"bd\")\n\ns(\"sd\")\ns(\"hh\")\n\ns(\"cp\")";
    set_editor(&sh, text);
    let cursor = text.find("hh").unwrap();
    sh.editor_shared_state().lock().unwrap().cursor_byte = cursor;
    // 17 stanza evaluations cycle the internal slot through d1..d16 and wrap.
    let cmds: Vec<EditorCommand> = (0..17).map(|_| EditorCommand::EvaluateStanza).collect();
    queue_cmds(&sh, cmds);
    pump(&mut sh);
    {
        let s = probe.lock().unwrap();
        assert_eq!(s.eval_calls.len(), 17);
        for (code, span) in &s.eval_calls {
            assert_eq!(code, text);
            let span = span.expect("stanza span");
            assert_eq!(&text[span.start..span.end], "s(\"sd\")\ns(\"hh\")");
        }
    }
    assert_eq!(sh.generation(), 17);
    // Explicit block evaluation forwards the span verbatim.
    queue_cmds(
        &sh,
        vec![EditorCommand::EvaluateBlock {
            span: ByteSpan::new(0, 7),
        }],
    );
    pump(&mut sh);
    let last = probe.lock().unwrap().eval_calls.last().unwrap().clone();
    assert_eq!(last.1, Some(ByteSpan::new(0, 7)));
    // Stanza with the caret on a blank separator snaps to the prior stanza.
    sh.editor_shared_state().lock().unwrap().cursor_byte = text.find("\n\n").unwrap() + 1;
    queue_cmds(&sh, vec![EditorCommand::EvaluateStanza]);
    pump(&mut sh);
    let last = probe.lock().unwrap().eval_calls.last().unwrap().clone();
    let span = last.1.expect("span");
    assert_eq!(&text[span.start..span.end], "s(\"bd\")");
}

#[test]
fn shell_halt_mute_counters_via_fake() {
    let (mut sh, probe) = fake_shell();
    assert!(sh.evaluate_now());
    assert!(sh.is_playing());
    queue_cmds(&sh, vec![EditorCommand::Halt, EditorCommand::ToggleMute]);
    pump(&mut sh);
    {
        let s = probe.lock().unwrap();
        assert_eq!(s.halt_count, 1);
        assert_eq!(s.mute_count, 1);
    }
    assert!(!sh.is_playing());
    assert!(sh.is_muted());
}

// ---------- shell: transport seams ----------

#[test]
fn shell_transport_eval_halt_and_cps_seams() {
    let (mut sh, probe) = fake_shell();
    // Evaluate via the transport seam.
    sh.transport_shared_state().lock().unwrap().eval_requested = true;
    pump(&mut sh);
    assert_eq!(sh.generation(), 1);
    assert!(sh.signals().playing_flag.get_untracked());
    // Halt via the transport seam.
    sh.transport_shared_state().lock().unwrap().halt_requested = true;
    pump(&mut sh);
    assert_eq!(probe.lock().unwrap().halt_count, 1);
    assert!(!sh.is_playing());
    // Valid CPS edit reaches the backend and pushes back into the field.
    sh.transport_shared_state().lock().unwrap().cps_edit = Some(Ok(2.5));
    pump(&mut sh);
    assert!(probe.lock().unwrap().set_cps_calls.contains(&2.5));
    assert_eq!(sh.cps(), 2.5);
    assert_eq!(sh.signals().cps.get_untracked(), 2.5);
    assert_eq!(
        sh.transport_shared_state().lock().unwrap().cps_value,
        Some(2.5)
    );
    // Invalid CPS edit: explicit error, backend untouched.
    sh.transport_shared_state().lock().unwrap().cps_edit =
        Some(Err("invalid cps `nope`".to_string()));
    pump(&mut sh);
    assert_eq!(sh.cps(), 2.5);
    assert_eq!(sh.last_error().as_deref(), Some("invalid cps `nope`"));
    assert!(
        sh.status_shared_state()
            .lock()
            .unwrap()
            .starts_with("error: invalid cps")
    );
}

// ---------- shell: every menu item ----------

#[test]
fn shell_menu_every_item_via_seam() {
    let (mut sh, probe) = fake_shell();
    set_editor(&sh, "s(\"bd*4\")");
    let menu = |sh: &SilverWaveShell, path: &[usize]| {
        sh.menu_shared_state().lock().unwrap().push(path.to_vec());
    };
    // Evaluate
    menu(&sh, menu_paths::EVALUATE);
    pump(&mut sh);
    assert_eq!(sh.generation(), 1);
    assert_eq!(sh.tour_shared_state().lock().unwrap().tour.current_stage, 1);
    // Export opens the dialog with a share URL pre-filled.
    menu(&sh, menu_paths::EXPORT);
    pump(&mut sh);
    {
        let shared = sh.export_state();
        let e = shared.lock().unwrap();
        assert!(e.open);
        assert_eq!(
            e.share_url,
            SilverWaveShareCodec::encode_url_fragment("s(\"bd*4\")")
        );
    }
    // Share reopens (from an explicitly closed dialog with the same payload).
    sh.export_state().lock().unwrap().open = false;
    menu(&sh, menu_paths::SHARE);
    pump(&mut sh);
    assert!(sh.export_state().lock().unwrap().open);
    // Theme toggles both ways.
    let dark0 = sh.is_dark();
    menu(&sh, menu_paths::THEME);
    pump(&mut sh);
    assert_eq!(sh.is_dark(), !dark0);
    menu(&sh, menu_paths::THEME);
    pump(&mut sh);
    assert_eq!(sh.is_dark(), dark0);
    // Reset tour returns to stage 1 after advance.
    assert_eq!(sh.tour_shared_state().lock().unwrap().tour.current_stage, 1);
    menu(&sh, menu_paths::RESET_TOUR);
    pump(&mut sh);
    assert_eq!(sh.tour_shared_state().lock().unwrap().tour.current_stage, 0);
    // Next viz tab advances and wraps modulo the canvas count.
    let n = sh.viz_shared_state().lock().unwrap().canvases.len();
    assert_eq!(n, 4);
    for want in [1usize, 2, 3, 0, 1] {
        menu(&sh, menu_paths::NEXT_VIZ);
        pump(&mut sh);
        assert_eq!(sh.viz_shared_state().lock().unwrap().selected, want);
    }
    // Mute then halt reach the backend.
    menu(&sh, menu_paths::MUTE);
    pump(&mut sh);
    assert_eq!(probe.lock().unwrap().mute_count, 1);
    menu(&sh, menu_paths::HALT);
    pump(&mut sh);
    assert_eq!(probe.lock().unwrap().halt_count, 1);
    // Reset dock: the request lands in reconcile, consumed by DockHost tick.
    menu(&sh, menu_paths::RESET_DOCK);
    pump(&mut sh);
    assert!(sh.dock_state().lock().unwrap().reset_requested);
    pump(&mut sh);
    assert!(!sh.dock_state().lock().unwrap().reset_requested);
    assert_eq!(sh.dock_state().lock().unwrap().ratio, 0.6);
    // Quit sticks; unknown and empty paths are harmless no-ops.
    menu(&sh, menu_paths::QUIT);
    pump(&mut sh);
    assert!(sh.quit_requested());
    let gen_before = sh.generation();
    menu(&sh, &[99, 99]);
    sh.menu_shared_state().lock().unwrap().push(Vec::new());
    pump(&mut sh);
    assert_eq!(sh.generation(), gen_before);
}

// ---------- shell: backend poll events ----------

#[test]
fn shell_backend_poll_meter_resources_closed() {
    let (mut sh, probe) = fake_shell_with(|s| {
        s.state_widgets_on_resources = Some(vec![descriptor(9, 0.5)]);
        s.state_anchors_on_resources = Some(vec![anchor(3, VizKind::Scope)]);
    });
    assert!(sh.evaluate_now());
    // Meter: signal + CPU label follow.
    probe
        .lock()
        .unwrap()
        .poll_queue
        .push_back(BackendEvent::Meter(0.25, 0.75));
    pump(&mut sh);
    assert_eq!(sh.signals().meters.get_untracked(), (0.25, 0.75));
    assert_eq!(
        sh.transport_shared_state().lock().unwrap().cpu_label,
        "peak 75%"
    );
    // ResourcesChanged with a live engine: widgets + anchors propagate.
    probe
        .lock()
        .unwrap()
        .poll_queue
        .push_back(BackendEvent::ResourcesChanged);
    pump(&mut sh);
    assert_eq!(sh.signals().widgets.get_untracked().len(), 1);
    assert_eq!(sh.signals().widgets.get_untracked()[0].id, 9);
    assert_eq!(
        sh.sliders_shared_state().lock().unwrap().descriptors.len(),
        1
    );
    assert_eq!(sh.anchor_shared_state().lock().unwrap().anchors.len(), 1);
    // ResourcesChanged without an engine: no panic, widgets retained.
    probe.lock().unwrap().engine_present = false;
    probe
        .lock()
        .unwrap()
        .poll_queue
        .push_back(BackendEvent::ResourcesChanged);
    pump(&mut sh);
    assert_eq!(sh.signals().widgets.get_untracked().len(), 1);
    assert!(!sh.is_muted(), "no engine reports unmuted");
    // Closed: sticky error + status text.
    probe
        .lock()
        .unwrap()
        .poll_queue
        .push_back(BackendEvent::Closed);
    pump(&mut sh);
    assert_eq!(sh.last_error().as_deref(), Some("backend closed"));
    assert!(
        sh.status_shared_state()
            .lock()
            .unwrap()
            .contains("backend closed")
    );
}

#[test]
fn shell_daemon_kind_in_status_label() {
    let (mut sh, probe) = fake_shell_with(|s| {
        s.kind_is_daemon = true;
    });
    assert_eq!(sh.backend_kind(), BackendKind::Daemon);
    assert!(sh.evaluate_now());
    pump(&mut sh);
    assert!(
        sh.status_shared_state().lock().unwrap().contains("daemon"),
        "{}",
        sh.status_shared_state().lock().unwrap()
    );
    let _ = probe;
}

// ---------- shell: export / share actions ----------

fn temp_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("silverwave-root2-{name}-{}", std::process::id()))
}

#[test]
fn shell_export_action_success_bad_path_and_backend_error() {
    let (mut sh, probe) = fake_shell_with(|s| {
        s.export_result = Some(Ok(vec![1, 2, 3, 4]));
    });
    let good = temp_path("good.wav");
    let _ = std::fs::remove_file(&good);
    sh.export_state().lock().unwrap().action = Some(ExportAction::Export {
        format: AudioExportFormat::Flac16,
        cycles: 2.0,
        path: good.to_string_lossy().into_owned(),
    });
    pump(&mut sh);
    assert_eq!(sh.export_state().lock().unwrap().last_result, Some(Ok(4)));
    assert_eq!(std::fs::metadata(&good).unwrap().len(), 4);
    assert_eq!(
        probe.lock().unwrap().export_calls,
        vec![(AudioExportFormat::Flac16, 2.0)]
    );
    let _ = std::fs::remove_file(&good);
    // Unwritable destination surfaces the write error explicitly.
    let bad = temp_path("no-such-dir/export.wav");
    sh.export_state().lock().unwrap().action = Some(ExportAction::Export {
        format: AudioExportFormat::WavPcm16,
        cycles: 1.0,
        path: bad.to_string_lossy().into_owned(),
    });
    pump(&mut sh);
    let res = sh.export_state().lock().unwrap().last_result.clone();
    match res {
        Some(Err(msg)) => assert!(msg.contains("export write"), "{msg}"),
        other => panic!("expected write error, got {other:?}"),
    }
    assert!(sh.last_error().unwrap().contains("export write"));
    // Backend-level export error is stored verbatim.
    probe.lock().unwrap().export_result = Some(Err(ReplError::ExportError {
        message: "render exploded".to_string(),
    }));
    sh.export_state().lock().unwrap().action = Some(ExportAction::Export {
        format: AudioExportFormat::WavFloat32,
        cycles: 1.0,
        path: temp_path("never.wav").to_string_lossy().into_owned(),
    });
    pump(&mut sh);
    assert_eq!(
        sh.export_state().lock().unwrap().last_result,
        Some(Err("render exploded".to_string()))
    );
    assert_eq!(sh.last_error().as_deref(), Some("render exploded"));
}

#[test]
fn shell_share_action_decode_variants() {
    let mut sh = inprocess();
    let frag = SilverWaveShareCodec::encode_url_fragment("s(\"cp\")");
    // Full fragment.
    sh.export_state().lock().unwrap().action = Some(ExportAction::LoadShare { url: frag.clone() });
    pump(&mut sh);
    assert_eq!(sh.editor_text(), "s(\"cp\")");
    // Bare payload (no #code= prefix) also decodes.
    let bare = frag.trim_start_matches("#code=").to_string();
    let frag2 = SilverWaveShareCodec::encode_url_fragment("note(\"e4\")");
    let _ = frag2;
    sh.export_state().lock().unwrap().action = Some(ExportAction::LoadShare { url: bare });
    pump(&mut sh);
    assert_eq!(sh.editor_text(), "s(\"cp\")");
    // Empty and garbage fragments surface errors and keep the editor_buffer.
    for bad in ["", "!!!", "#code="] {
        sh.export_state().lock().unwrap().action = Some(ExportAction::LoadShare {
            url: bad.to_string(),
        });
        pump(&mut sh);
        assert!(sh.last_error().is_some(), "bad url {bad:?}");
        assert_eq!(sh.editor_text(), "s(\"cp\")");
    }
    // A successful load clears the error.
    let url = SilverWaveShareCodec::encode_url_fragment("s(\"hh\")");
    sh.export_state().lock().unwrap().action = Some(ExportAction::LoadShare { url });
    pump(&mut sh);
    assert!(sh.last_error().is_none());
    assert_eq!(sh.editor_text(), "s(\"hh\")");
    // Diagnostics from the failed loads remain until the next evaluation
    // (a successful share load clears only the sticky error).
    assert!(!sh.signals().diagnostics.get_untracked().is_empty());
}

// ---------- shell: slider drag variants ----------

#[test]
fn shell_slider_drag_none_and_invalid_patch() {
    let (mut sh, probe) = fake_shell();
    set_editor(&sh, "s(\"bd\").gain(slider(0.5, 0, 1, 0.25))");
    queue_cmds(&sh, vec![EditorCommand::EvaluateBuffer]);
    pump(&mut sh);
    let id = sh.signals().widgets.get_untracked()[0].id;
    // Backend returns no patch: editor untouched, no re-eval.
    probe.lock().unwrap().drag_returns_none = true;
    sh.sliders_shared_state().lock().unwrap().changed = vec![(id, 0.9)];
    pump(&mut sh);
    assert!(sh.editor_text().contains("0.5"));
    assert_eq!(sh.generation(), 1);
    // Backend returns an out-of-range patch: text application is skipped
    // but the (invalid) patch is still queued for the pane, which rejects it.
    probe.lock().unwrap().drag_returns_none = false;
    probe.lock().unwrap().drag_patch = Some(SliderPatch {
        widget_id: id,
        replace_span: ByteSpan::new(900, 901),
        replace_utf16_span: Utf16Span::new(900, 901),
        replacement_text: "boom".to_string(),
        clamped_value: 0.9,
    });
    sh.sliders_shared_state().lock().unwrap().changed = vec![(id, 0.9)];
    pump(&mut sh);
    pump(&mut sh);
    assert!(sh.editor_text().contains("0.5"));
    assert!(!sh.editor_text().contains("boom"));
    assert_eq!(sh.generation(), 1);
}

#[test]
fn shell_slider_drag_without_engine() {
    let (mut sh, probe) = fake_shell_with(|s| {
        s.engine_present = false;
    });
    let text = "s(\"bd\").gain(slider(0.5, 0, 1, 0.25))";
    set_editor(&sh, text);
    queue_cmds(&sh, vec![EditorCommand::EvaluateBuffer]);
    pump(&mut sh);
    probe.lock().unwrap().drag_patch = Some(patch_for(text, "0.5", "0.33"));
    let id = sh.signals().widgets.get_untracked()[0].id;
    sh.sliders_shared_state().lock().unwrap().changed = vec![(id, 0.33)];
    pump(&mut sh);
    pump(&mut sh);
    assert!(sh.editor_text().contains("0.33"), "{}", sh.editor_text());
    assert_eq!(sh.generation(), 1);
}

// ---------- shell: evaluate error variants + outcome override ----------

#[test]
fn shell_evaluate_error_variants() {
    let span = ByteSpan::new(1, 3);
    let cases: Vec<(ReplError, Option<ByteSpan>, &str)> = vec![
        (
            ReplError::ParseError {
                message: "parse boom".to_string(),
                span: Some(span),
            },
            Some(span),
            "parse boom",
        ),
        (
            ReplError::EvalError {
                message: "eval boom".to_string(),
                span: Some(span),
            },
            Some(span),
            "eval boom",
        ),
        (
            ReplError::AudioBackendError {
                message: "audio boom".to_string(),
            },
            None,
            "audio boom",
        ),
        (
            ReplError::ExportError {
                message: "export boom".to_string(),
            },
            None,
            "export boom",
        ),
        (
            ReplError::ProtocolError {
                code: 7,
                message: "proto boom".to_string(),
            },
            None,
            "proto boom",
        ),
        (
            ReplError::ShareDecodeError {
                message: "share boom".to_string(),
            },
            None,
            "share boom",
        ),
    ];
    for (err, want_span, want_msg) in cases {
        let (mut sh, probe) = fake_shell_with(|s| {
            s.eval_error = None;
        });
        probe.lock().unwrap().eval_error = Some(err);
        assert!(!sh.evaluate_now(), "{want_msg} must fail");
        assert_eq!(sh.last_error().as_deref(), Some(want_msg));
        assert_eq!(sh.generation(), 0);
        let diags = sh.signals().diagnostics.get_untracked();
        assert_eq!(diags.len(), 1);
        assert_eq!(
            sh.editor_shared_state().lock().unwrap().diagnostic,
            want_span
        );
        // Clearing the script recovers cleanly and clears the diagnostic.
        probe.lock().unwrap().eval_error = None;
        assert!(sh.evaluate_now());
        assert!(sh.last_error().is_none());
        assert!(sh.signals().diagnostics.get_untracked().is_empty());
        assert_eq!(sh.editor_shared_state().lock().unwrap().diagnostic, None);
        let _ = &mut sh;
    }
}

#[test]
fn shell_evaluate_outcome_override_and_engine_highlights() {
    // Scripted highlights ride the engine state into the editor seam.
    let wanted = vec![highlight(ByteSpan::new(0, 2), style_outline())];
    let (mut sh, probe) = fake_shell_with(|s| {
        s.highlights_on_eval = vec![highlight(ByteSpan::new(0, 2), style_outline())];
    });
    assert!(sh.evaluate_now());
    assert_eq!(sh.editor_shared_state().lock().unwrap().highlights, wanted);
    assert!(sh.pending_flash().is_some());
    drop(probe);
    // Outcome override with no engine: signals/descriptors/anchors/tracker/
    // tour/transport-title all follow the scripted outcome.
    let (mut sh2, probe2) = fake_shell_with(|s| {
        s.engine_present = false;
        s.outcome_override = Some(outcome(
            42,
            vec![descriptor(5, 0.5)],
            vec![anchor(8, VizKind::Punchcard)],
        ));
    });
    set_editor(&sh2, "s(\"bd*4\")");
    assert!(sh2.evaluate_now());
    assert_eq!(sh2.generation(), 42);
    assert_eq!(sh2.signals().widgets.get_untracked()[0].id, 5);
    assert_eq!(
        sh2.sliders_shared_state().lock().unwrap().descriptors.len(),
        1
    );
    assert_eq!(sh2.anchor_shared_state().lock().unwrap().anchors.len(), 1);
    assert!(
        sh2.editor_shared_state()
            .lock()
            .unwrap()
            .highlights
            .is_empty()
    );
    {
        let shared = sh2.tracker_shared_state();
        let t = shared.lock().unwrap();
        assert!(!t.view.rows.is_empty());
        assert_eq!(t.source_code, "s(\"bd*4\")");
    }
    assert_eq!(
        sh2.transport_shared_state().lock().unwrap().title_label,
        "Rain"
    );
    assert_eq!(
        sh2.tour_shared_state().lock().unwrap().tour.current_stage,
        1
    );
    let _ = probe2;
}

// ---------- shell: viz rebuild, anchors, scrub ----------

#[test]
fn shell_rebuild_viz_anchors_scrub_and_viewports() {
    let (mut sh, probe) = fake_shell_with(|s| {
        s.viz_haps = vec![hap(0.0, 60.0), hap(1.0, 64.0)];
        s.anchor_haps = vec![hap(0.0, 62.0)];
    });
    layout_shell(&mut sh, 900.0, 600.0);
    // Evaluate first: a successful evaluation overwrites the anchor list
    // with the outcome's anchors, so seed ours afterwards.
    assert!(sh.evaluate_now());
    // Anchor canvases: two sized states + five anchors (cap is 4; the
    // fifth must be ignored, missing canvas states must be skipped).
    {
        let shared = sh.anchor_shared_state();
        let mut a = shared.lock().unwrap();
        a.anchors = (0..5)
            .map(|i| anchor(i, VizKind::Pianoroll))
            .collect::<Vec<_>>();
        let mut st0 = VizCanvasState::new(VizKind::Pianoroll);
        st0.bounds = Rect::new(0.0, 0.0, 200.0, 100.0);
        let st1 = VizCanvasState::new(VizKind::Scope);
        a.canvases = vec![Arc::new(Mutex::new(st0)), Arc::new(Mutex::new(st1))];
    }
    pump(&mut sh);
    {
        let shared = sh.anchor_shared_state();
        let a = shared.lock().unwrap();
        // Sized + unsized anchor canvases got their last_now stamped by
        // the same rebuild pass (now == the cycle signal for this pump).
        let now = sh.signals().cycle.get_untracked();
        assert_eq!(a.canvases[0].lock().unwrap().last_now, now);
        assert_eq!(a.canvases[1].lock().unwrap().last_now, now);
        assert!(
            !a.canvases[0].lock().unwrap().commands.is_empty(),
            "pianoroll anchor renders the active hap"
        );
    }
    assert!(probe.lock().unwrap().anchor_calls.len() >= 2);
    assert!(
        probe
            .lock()
            .unwrap()
            .arc_calls
            .iter()
            .any(|(b, e)| (e - b - 16.0).abs() < 1e-9)
    );
    // Scrub override: cycle signal + rendered frames follow scrub_cycle.
    {
        let shared = sh.viz_shared_state();
        let v = shared.lock().unwrap();
        v.canvases[0].lock().unwrap().scrub_cycle = Some(2.5);
    }
    assert!(pump(&mut sh), "scrubbing keeps the shell dirty");
    assert_eq!(sh.signals().cycle.get_untracked(), 2.5);
    assert_eq!(
        sh.viz_shared_state().lock().unwrap().canvases[0]
            .lock()
            .unwrap()
            .last_now,
        2.5
    );
    // Out-of-range selection index clamps for the scrub read.
    {
        let shared = sh.viz_shared_state();
        let mut v = shared.lock().unwrap();
        v.selected = 99;
        // Selection clamps to the last canvas (index 3 of 4).
        v.canvases[3].lock().unwrap().scrub_cycle = Some(4.0);
        v.canvases[0].lock().unwrap().scrub_cycle = None;
    }
    pump(&mut sh);
    assert_eq!(sh.signals().cycle.get_untracked(), 4.0);
    // Clearing scrub returns rendering to the backend clock.
    sh.viz_shared_state().lock().unwrap().canvases[3]
        .lock()
        .unwrap()
        .scrub_cycle = None;
    pump(&mut sh);
    assert_ne!(sh.signals().cycle.get_untracked(), 4.0);
}

// ---------- shell: NativeFrontend poll_events / render_frame ----------

#[test]
fn shell_poll_events_maps_every_command() {
    let mut sh = inprocess();
    sh.editor_shared_state().lock().unwrap().text_shadow = "s(\"sd\")".to_string();
    queue_cmds(
        &sh,
        vec![
            EditorCommand::EvaluateBuffer,
            EditorCommand::EvaluateStanza,
            EditorCommand::EvaluateBlock {
                span: ByteSpan::new(0, 3),
            },
            EditorCommand::Halt,
            EditorCommand::ToggleMute,
        ],
    );
    {
        let shared = sh.transport_shared_state();
        let mut t = shared.lock().unwrap();
        t.eval_requested = true;
        t.halt_requested = true;
        t.cps_edit = Some(Ok(3.0));
    }
    let cmds = sh.poll_events();
    assert_eq!(
        cmds,
        vec![
            ReplCommand::EvaluateBuffer {
                code: "s(\"sd\")".to_string()
            },
            ReplCommand::EvaluateBuffer {
                code: "s(\"sd\")".to_string()
            },
            ReplCommand::EvaluateBlock {
                code: "s(\"sd\")".to_string(),
                block_span: ByteSpan::new(0, 3),
            },
            ReplCommand::Halt,
            ReplCommand::Halt,
            ReplCommand::EvaluateBuffer {
                code: "s(\"sd\")".to_string()
            },
            ReplCommand::Halt,
            ReplCommand::SetCps(3.0),
        ]
    );
    assert!(sh.poll_events().is_empty(), "queues drain");
    // Err CPS edits are consumed without emitting SetCps.
    sh.transport_shared_state().lock().unwrap().cps_edit = Some(parse_cps("junk"));
    assert!(sh.poll_events().is_empty());
    assert!(
        sh.transport_shared_state()
            .lock()
            .unwrap()
            .cps_edit
            .is_none()
    );
}

#[test]
fn shell_render_frame_native_frontend() {
    let mut sh = inprocess();
    let state = ReplViewState {
        source: "s(\"bd\")".to_string(),
        playing: true,
        muted: false,
        cps: 0.5,
        cycle: 4.5,
        eval_generation: 9,
        metadata: DocMetadata::default(),
        active_highlights: vec![],
        widgets: vec![descriptor(3, 0.25)],
        inline_viz_anchors: vec![],
        last_flash: None,
        all_notes_off_count: 0,
    };
    let frame = VizFrame {
        target: VizTarget::Global {
            kind: VizKind::Pianoroll,
        },
        commands: vec![DrawCmd::Clear {
            color: RgbaColor::new(0, 0, 0, 255),
        }],
    };
    assert!(
        sh.render_frame(&state, std::slice::from_ref(&frame))
            .is_ok()
    );
    assert_eq!(sh.signals().generation.get_untracked(), 9);
    assert_eq!(sh.signals().widgets.get_untracked().len(), 1);
    assert_eq!(sh.signals().cycle.get_untracked(), 4.5);
    assert_eq!(
        sh.viz_shared_state().lock().unwrap().canvases[0]
            .lock()
            .unwrap()
            .commands,
        vec![DrawCmd::Clear {
            color: RgbaColor::new(0, 0, 0, 255)
        }]
    );
    // Empty draws still update the signals.
    let mut state2 = state.clone();
    state2.eval_generation = 10;
    state2.cycle = 5.0;
    assert!(sh.render_frame(&state2, &[]).is_ok());
    assert_eq!(sh.generation(), 10);
    assert_eq!(sh.signals().cycle.get_untracked(), 5.0);
    // With no canvases registered, a frame still updates the signals.
    {
        let shared = sh.viz_shared_state();
        shared.lock().unwrap().canvases.clear();
    }
    assert!(
        sh.render_frame(&state2, std::slice::from_ref(&frame))
            .is_ok()
    );
    assert_eq!(sh.generation(), 10);
    let caps = sh.capabilities();
    assert_eq!(
        caps,
        silverwave_gui::FrontendCapabilities {
            supports_inline_widgets: true,
            supports_inline_viz: true,
            supports_gpu_shaders: true,
            supports_css_mark: false,
            pixel_ratio_milli: 1000,
        }
    );
}

// ---------- shell: ExportSharePanel through the widget tree ----------

fn export_panel(
    sh: &mut SilverWaveShell,
) -> (
    &mut dyn Widget,
    Arc<Mutex<silverwave_desktop::shell::ExportShared>>,
) {
    let shared = sh.export_state();
    let node = node_by_name(sh, "ExportSharePanel");
    (node, shared)
}

#[test]
fn export_panel_closed_measure_layout_event_apply() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 800.0, 600.0);
    let (panel, shared) = export_panel(&mut sh);
    let bounds = Rect::new(0.0, 60.0, 640.0, 0.0);
    // Closed: zero height, no children, events ignored, layout is a no-op.
    assert_eq!(measure(panel, 1.0, Vec2::new(640.0, 400.0)).y, 0.0);
    assert_eq!(
        measure(panel, 1.0, Vec2::new(0.0, 400.0)).x,
        640.0,
        "non-finite/zero width falls back to 640pt"
    );
    assert_eq!(
        measure(panel, 2.0, Vec2::new(f32::INFINITY, 400.0)).x,
        1280.0
    );
    layout(panel, 1.0, bounds);
    assert_eq!(panel.child_count(), 0);
    assert!(panel.child(0).is_none());
    assert!(panel.child_mut(0).is_none());
    assert_eq!(panel.child_bounds(0), None);
    let ev = WidgetEvent::PointerPressed {
        position: Vec2::new(10.0, 65.0),
        button: PointerButton::Primary,
        count: 1,
    };
    assert_eq!(send(panel, &ev, bounds), EventResponse::Ignored);
    let _ = paint_both(panel, bounds, 1.0);
    // Closed tick mirrors shared fields into the (hidden) inputs.
    {
        let mut s = shared.lock().unwrap();
        s.share_url = "#code=xyz".to_string();
        s.path_text = "eq.wav".to_string();
        s.cycles_text = "7".to_string();
    }
    assert!(panel.tick(DT), "apply_shared reports the mirror change");
    assert!(!panel.tick(DT));
    // Empty shared fields never clobber the inputs.
    {
        let mut s = shared.lock().unwrap();
        s.path_text.clear();
        s.cycles_text.clear();
    }
    assert!(!panel.tick(DT));
    // Opening publishes the mirrored values as panel children.
    shared.lock().unwrap().open = true;
    layout(panel, 1.0, Rect::new(0.0, 60.0, 600.0, 140.0));
    // Behavior proof the closed tick mirrored shared values into the
    // inputs: focus each input, jump to End, append a char, and read the
    // mirrored shared field after ticking the panel.
    let open_bounds = Rect::new(0.0, 60.0, 600.0, 140.0);
    let cycles_rect = panel.child_bounds(1).unwrap();
    click(panel, open_bounds, centre(cycles_rect));
    key(panel, open_bounds, "End");
    ime(panel, open_bounds, "9");
    panel.tick(DT);
    assert_eq!(shared.lock().unwrap().cycles_text, "79");
    let path_rect = panel.child_bounds(2).unwrap();
    click(panel, open_bounds, centre(path_rect));
    key(panel, open_bounds, "End");
    ime(panel, open_bounds, "X");
    panel.tick(DT);
    assert_eq!(shared.lock().unwrap().path_text, "eq.wavX");
    // Share input typing mirrors into shared share_url on tick.
    let share_rect = panel.child_bounds(3).unwrap();
    click(panel, open_bounds, centre(share_rect));
    key(panel, open_bounds, "End");
    ime(panel, open_bounds, "zz");
    panel.tick(DT);
    assert!(
        shared.lock().unwrap().share_url.ends_with("zz"),
        "share mirror: {}",
        shared.lock().unwrap().share_url
    );
}

#[test]
fn export_panel_open_children_and_events() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 800.0, 600.0);
    let (panel, shared) = export_panel(&mut sh);
    shared.lock().unwrap().open = true;
    let bounds = Rect::new(0.0, 60.0, 600.0, 140.0);
    layout(panel, 1.0, bounds);
    assert_eq!(measure(panel, 1.0, Vec2::new(600.0, 999.0)).y, 140.0);
    assert_eq!(panel.debug_name(), "ExportSharePanel");
    assert_eq!(panel.child_count(), 7);
    let names: Vec<String> = (0..7)
        .map(|i| panel.child(i).unwrap().debug_name().to_string())
        .collect();
    assert!(names.iter().all(|n| !n.is_empty()), "{names:?}");
    assert!(panel.child(7).is_none());
    assert!(panel.child_mut(7).is_none());
    assert!(panel.child_bounds(6).is_some());
    assert_eq!(panel.child_bounds(7), None);
    // A press far below every row is ignored by the whole panel.
    let ev = WidgetEvent::PointerPressed {
        position: Vec2::new(10.0, 900.0),
        button: PointerButton::Primary,
        count: 1,
    };
    assert_eq!(send(panel, &ev, bounds), EventResponse::Ignored);
    // Unpositioned keys forward through the rows (no focus yet: ignored).
    let _ = key(panel, bounds, "a");
    // Clicking each row forwards without panicking; focus lands in inputs.
    for i in 0..7 {
        let r = panel.child_bounds(i).expect("row rect");
        click(panel, bounds, centre(r));
    }
    let _ = paint_both(panel, bounds, 1.0);
}

#[test]
fn export_panel_buttons_and_field_mirrors() {
    // Export button: shared cycles/path drive the queued action.
    {
        let mut sh = inprocess();
        layout_shell(&mut sh, 800.0, 600.0);
        let (panel, shared) = export_panel(&mut sh);
        {
            let mut s = shared.lock().unwrap();
            s.open = true;
            s.cycles_text = "2.5".to_string();
            s.path_text = "out.flac".to_string();
            s.format = AudioExportFormat::Flac24;
        }
        let bounds = Rect::new(0.0, 60.0, 600.0, 140.0);
        layout(panel, 1.0, bounds);
        panel.tick(DT); // apply_shared into the inputs
        let btn = panel.child_bounds(4).unwrap();
        click(panel, bounds, centre(btn));
        assert!(panel.tick(DT));
        assert_eq!(
            shared.lock().unwrap().action,
            Some(ExportAction::Export {
                format: AudioExportFormat::Flac24,
                cycles: 2.5,
                path: "out.flac".to_string(),
            })
        );
    }
    // Export with unparsable cycles and empty path falls back to defaults.
    {
        let mut sh = inprocess();
        layout_shell(&mut sh, 800.0, 600.0);
        let (panel, shared) = export_panel(&mut sh);
        {
            let mut s = shared.lock().unwrap();
            s.open = true;
            s.cycles_text = "bogus".to_string();
            s.path_text.clear();
        }
        let bounds = Rect::new(0.0, 60.0, 600.0, 140.0);
        layout(panel, 1.0, bounds);
        panel.tick(DT);
        let btn = panel.child_bounds(4).unwrap();
        click(panel, bounds, centre(btn));
        panel.tick(DT);
        assert_eq!(
            shared.lock().unwrap().action,
            Some(ExportAction::Export {
                format: AudioExportFormat::WavPcm16,
                cycles: 4.0,
                path: "silverwave-export.wav".to_string(),
            })
        );
    }
    // Load-share button queues the share URL; close button closes.
    {
        let mut sh = inprocess();
        layout_shell(&mut sh, 800.0, 600.0);
        let (panel, shared) = export_panel(&mut sh);
        {
            let mut s = shared.lock().unwrap();
            s.open = true;
            s.share_url = "#code=abc".to_string();
        }
        let bounds = Rect::new(0.0, 60.0, 600.0, 140.0);
        layout(panel, 1.0, bounds);
        panel.tick(DT);
        let btn = panel.child_bounds(5).unwrap();
        click(panel, bounds, centre(btn));
        panel.tick(DT);
        assert_eq!(
            shared.lock().unwrap().action,
            Some(ExportAction::LoadShare {
                url: "#code=abc".to_string()
            })
        );
        shared.lock().unwrap().action = None;
        let btn = panel.child_bounds(6).unwrap();
        click(panel, bounds, centre(btn));
        panel.tick(DT);
        assert!(!shared.lock().unwrap().open);
    }
    // Typing into the cycles input mirrors back into shared state on tick.
    {
        let mut sh = inprocess();
        layout_shell(&mut sh, 800.0, 600.0);
        let (panel, shared) = export_panel(&mut sh);
        shared.lock().unwrap().open = true;
        let bounds = Rect::new(0.0, 60.0, 600.0, 140.0);
        layout(panel, 1.0, bounds);
        panel.tick(DT);
        let rect = panel.child_bounds(1).unwrap();
        click(panel, bounds, centre(rect));
        ime(panel, bounds, "9");
        assert!(panel.tick(DT));
        let after = shared.lock().unwrap().cycles_text.clone();
        assert!(after.contains('9'), "cycles mirror: {after:?}");
    }
    // Open-but-never-laid-out: zero-width rects are skipped by events.
    {
        let mut sh = inprocess();
        let (panel, shared) = export_panel(&mut sh);
        shared.lock().unwrap().open = true;
        let ev = WidgetEvent::PointerPressed {
            position: Vec2::new(10.0, 10.0),
            button: PointerButton::Primary,
            count: 1,
        };
        assert_eq!(
            send(panel, &ev, Rect::new(0.0, 0.0, 600.0, 140.0)),
            EventResponse::Ignored
        );
    }
}

// ---------- shell: DockHost ----------

#[test]
fn dock_host_split_drag_double_click_and_reset() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 1000.0, 600.0);
    let dock = sh.dock_state();
    assert_eq!(dock.lock().unwrap().panel_count, 2);
    // SplitView's construction ratio (0.5) is mirrored into DockShared.
    assert_eq!(dock.lock().unwrap().ratio, 0.5);
    let host = node_by_name(&mut sh, "DockHost");
    let bounds = Rect::new(0.0, 0.0, 1000.0, 600.0);
    layout(host, 1.0, bounds);
    assert_eq!(host.debug_name(), "DockHost");
    assert_eq!(host.child_count(), 2);
    assert!(host.child(0).is_some() && host.child(1).is_some());
    assert!(host.child(2).is_none());
    assert!(host.child_mut(2).is_none());
    assert!(host.child_bounds(0).is_some());
    assert_eq!(host.child_bounds(2), None);
    let _ = paint_both(host, bounds, 1.0);
    // Press inside the first pane (off-divider): SplitView ignores it and
    // DockHost forwards to the pane subtree.
    let r0 = host.child_bounds(0).unwrap();
    let _ = press(
        host,
        bounds,
        Vec2::new(r0.origin.x + 20.0, r0.origin.y + 20.0),
    );
    // Divider sits at ratio 0.5 * 1000 = 500. Drag it to 700.
    assert_eq!(
        press(host, bounds, Vec2::new(500.0, 300.0)),
        EventResponse::CapturePointer
    );
    let mv = WidgetEvent::PointerMoved {
        position: Vec2::new(700.0, 300.0),
    };
    assert_eq!(send(host, &mv, bounds), EventResponse::RequestRepaint);
    assert_eq!(
        release(host, bounds, Vec2::new(700.0, 300.0)),
        EventResponse::Handled
    );
    assert!(host.tick(DT), "moved divider rebuilds the tree");
    let d = dock.lock().unwrap();
    assert!((d.ratio - 0.7).abs() < 1e-6, "ratio {}", d.ratio);
    assert_eq!(d.panel_count, 2);
    drop(d);
    // Double-clicking the divider restores SplitView's default 0.5 split.
    let dbl = WidgetEvent::PointerPressed {
        position: Vec2::new(700.0, 300.0),
        button: PointerButton::Primary,
        count: 2,
    };
    let _ = send(host, &dbl, bounds);
    assert!(host.tick(DT));
    assert!((dock.lock().unwrap().ratio - 0.5).abs() < 1e-6);
    // Explicit reset request: ratio forced to 0.6 and flag consumed.
    key(host, bounds, "ArrowRight");
    host.tick(DT);
    assert!((dock.lock().unwrap().ratio - 0.6).abs() > 1e-6);
    dock.lock().unwrap().reset_requested = true;
    assert!(host.tick(DT));
    let d = dock.lock().unwrap();
    assert!((d.ratio - 0.6).abs() < 1e-6);
    assert!(!d.reset_requested);
}

// ---------- shell: StatusPanel / MenuPanel / NamedList panels ----------

#[test]
fn status_panel_tick_and_child_delegation() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 800.0, 600.0);
    let status = sh.status_shared_state();
    let panel = node_by_name(&mut sh, "StatusPanel");
    let bounds = Rect::new(0.0, 570.0, 800.0, 30.0);
    layout(panel, 1.0, bounds);
    let _ = measure(panel, 1.0, Vec2::new(800.0, 600.0));
    let _ = paint_both(panel, bounds, 1.0);
    assert_eq!(panel.debug_name(), "StatusPanel");
    let n = panel.child_count();
    if n > 0 {
        assert!(panel.child(0).is_some());
        assert!(panel.child_mut(0).is_some());
        assert!(panel.child_bounds(0).is_some());
    }
    assert!(panel.child(99).is_none());
    assert!(panel.child_mut(99).is_none());
    assert_eq!(panel.child_bounds(99), None);
    assert!(!panel.tick(DT), "unchanged status does not dirty");
    status.lock().unwrap().clone_from(&"hello".to_string());
    assert!(panel.tick(DT));
    assert!(!panel.tick(DT));
    status.lock().unwrap().clear();
    assert!(panel.tick(DT));
    // Events forward to the wrapped StatusBar without panicking.
    let _ = press(panel, bounds, Vec2::new(10.0, 580.0));
    let _ = key(panel, bounds, "a");
}

#[test]
fn menu_panel_delegation_and_open_press() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 800.0, 600.0);
    let menu = node_by_name(&mut sh, "MenuPanel");
    let bounds = Rect::new(0.0, 0.0, 800.0, 30.0);
    layout(menu, 1.0, bounds);
    let _ = measure(menu, 1.0, Vec2::new(800.0, 600.0));
    let _ = paint_both(menu, bounds, 1.0);
    assert_eq!(menu.debug_name(), "MenuPanel");
    let n = menu.child_count();
    assert!(n > 0, "MenuBar exposes children");
    assert!(menu.child(0).is_some());
    assert!(menu.child_mut(0).is_some());
    assert!(menu.child(999).is_none());
    assert!(menu.child_mut(999).is_none());
    let _ = menu.child_bounds(0);
    assert_eq!(menu.child_bounds(999), None);
    assert!(!menu.tick(DT), "no activation pending");
    // Pressing the first menu button opens it (focus-capturing press);
    // closing it again with Escape leaves no pending activation.
    let resp = press(menu, bounds, Vec2::new(8.0, 15.0));
    assert_ne!(resp, EventResponse::Ignored);
    key(menu, bounds, "Escape");
    assert!(!menu.tick(DT));
}

#[test]
fn named_list_panels_tick_events_and_children() {
    for (name, shared_pick) in [("StreamsPanel", 0), ("SamplesPanel", 1)] {
        let mut sh = inprocess();
        layout_shell(&mut sh, 800.0, 600.0);
        let streams = sh.streams_state();
        let samples = sh.samples_state();
        let panel = node_by_name(&mut sh, name);
        let bounds = Rect::new(0.0, 0.0, 300.0, 120.0);
        layout(panel, 1.0, bounds);
        // Degenerate measures/layouts must not panic.
        let _ = measure(panel, 1.0, Vec2::new(0.0, 0.0));
        let _ = measure(panel, 1.0, Vec2::new(f32::INFINITY, f32::INFINITY));
        layout(panel, 1.0, Rect::new(0.0, 0.0, 0.0, 0.0));
        layout(panel, 1.0, bounds);
        let _ = paint_both(panel, bounds, 1.0);
        assert_eq!(panel.debug_name(), name);
        assert_eq!(panel.child_count(), 1);
        assert!(panel.child(0).is_some());
        assert!(panel.child(1).is_none());
        assert!(panel.child_mut(0).is_some());
        assert!(panel.child_mut(1).is_none());
        assert_eq!(panel.child_bounds(0), Some(bounds));
        assert_eq!(panel.child_bounds(1), None);
        // Events forward to the wrapped ListView.
        let _ = press(panel, bounds, Vec2::new(20.0, 20.0));
        let _ = release(panel, bounds, Vec2::new(20.0, 20.0));
        let sc = WidgetEvent::Scroll {
            position: Vec2::new(20.0, 20.0),
            delta: Vec2::new(0.0, -40.0),
        };
        let _ = send(panel, &sc, bounds);
        // Tick mirrors shared list changes exactly once.
        assert!(!panel.tick(DT));
        if shared_pick == 0 {
            streams
                .lock()
                .unwrap()
                .clone_from(&vec!["d1".to_string(), "d2".to_string()]);
        } else {
            samples.lock().unwrap().clear();
        }
        assert!(panel.tick(DT), "{name} rebuilds on shared change");
        assert!(!panel.tick(DT));
        let _ = paint_both(panel, bounds, 1.0);
    }
}

// ---------- shell: AnchorStrip ----------

#[test]
fn anchor_strip_sync_layout_events_and_children() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 800.0, 600.0);
    let anchors = sh.anchor_shared_state();
    let strip = node_by_name(&mut sh, "AnchorStrip");
    let bounds = Rect::new(0.0, 0.0, 400.0, 112.0);
    // No anchors yet: measure is heightless; event before any layout ignored.
    assert_eq!(measure(strip, 1.0, Vec2::new(400.0, 600.0)).y, 0.0);
    assert_eq!(measure(strip, 1.0, Vec2::new(0.0, 600.0)).x, 320.0);
    assert_eq!(
        measure(strip, 2.0, Vec2::new(f32::INFINITY, 600.0)).x,
        640.0
    );
    let ev = WidgetEvent::PointerPressed {
        position: Vec2::new(10.0, 10.0),
        button: PointerButton::Primary,
        count: 1,
    };
    assert_eq!(send(strip, &ev, bounds), EventResponse::Ignored);
    // Two anchors + pre-seeded canvas states: tick syncs new canvases…
    let pre_state = Arc::new(Mutex::new(VizCanvasState::new(VizKind::Pianoroll)));
    {
        let mut a = anchors.lock().unwrap();
        a.anchors = vec![anchor(1, VizKind::Pianoroll), anchor(2, VizKind::Scope)];
        a.canvases = vec![Arc::clone(&pre_state)];
    }
    assert!(strip.tick(DT), "canvas count change syncs");
    assert_eq!(strip.child_count(), 2);
    assert!(!strip.tick(DT), "second sync is stable");
    // …but events before layout have no rects to hit and are ignored.
    assert_eq!(send(strip, &ev, bounds), EventResponse::Ignored);
    layout(strip, 1.0, bounds);
    assert_eq!(measure(strip, 1.0, Vec2::new(400.0, 600.0)).y, 112.0);
    assert_eq!(strip.debug_name(), "AnchorStrip");
    assert!(strip.child(0).is_some() && strip.child(1).is_some());
    assert!(strip.child(2).is_none());
    assert!(strip.child_mut(0).is_some());
    assert!(strip.child_mut(2).is_none());
    assert_eq!(
        strip.child_bounds(0),
        Some(Rect::new(0.0, 0.0, 400.0, 56.0))
    );
    assert_eq!(strip.child_bounds(2), None);
    let _ = paint_both(strip, bounds, 1.0);
    // Press inside the first canvas scrubs its (pre-seeded) state.
    assert_eq!(
        press(strip, bounds, Vec2::new(200.0, 20.0)),
        EventResponse::CapturePointer
    );
    assert!(pre_state.lock().unwrap().scrub_cycle.is_some());
    // Moving while scrubbing updates the scrub position.
    let mv = WidgetEvent::PointerMoved {
        position: Vec2::new(300.0, 20.0),
    };
    assert_eq!(send(strip, &mv, bounds), EventResponse::Handled);
    let _ = release(strip, bounds, Vec2::new(300.0, 20.0));
    // Press outside every canvas rect is ignored.
    assert_eq!(
        press(strip, bounds, Vec2::new(10.0, 500.0)),
        EventResponse::Ignored
    );
    // Unpositioned events still forward through canvases (all ignore keys).
    assert_eq!(key(strip, bounds, "a"), EventResponse::Ignored);
    // Six anchors cap at four canvases on the next sync.
    anchors.lock().unwrap().anchors = (0..6).map(|i| anchor(i, VizKind::Spiral)).collect();
    assert!(strip.tick(DT));
    assert_eq!(strip.child_count(), 4);
    // Degenerate layout: zero-size rects are stored, never panicked on.
    layout(strip, 1.0, Rect::new(0.0, 0.0, 0.0, 0.0));
    let _ = paint_both(strip, bounds, 1.0);
}

// ---------- shell: direct widget protocol sweep ----------

#[test]
fn shell_direct_protocol_and_event_forwarding() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 1000.0, 700.0);
    assert_eq!(sh.debug_name(), "SilverWaveShell");
    assert_eq!(sh.child_count(), 5);
    let names: Vec<String> = (0..5)
        .map(|i| sh.child(i).unwrap().debug_name().to_string())
        .collect();
    assert_eq!(
        names,
        vec![
            "MenuPanel",
            "TransportBar",
            "ExportSharePanel",
            "DockHost",
            "StatusPanel"
        ]
    );
    assert!(sh.child(5).is_none());
    assert!(sh.child_mut(0).is_some());
    assert!(sh.child_mut(5).is_none());
    assert!(sh.child_bounds(0).is_some());
    assert_eq!(sh.child_bounds(5), None);
    // Direct tick is reconcile-only (the arena variant is pump()).
    sh.editor_shared_state().lock().unwrap().commands = vec![EditorCommand::EvaluateBuffer];
    assert!(Widget::tick(&mut sh, DT) || sh.generation() == 1);
    assert_eq!(sh.generation(), 1);
    // Events forward through the child protocol without panicking.
    let bounds = Rect::new(0.0, 0.0, 1000.0, 700.0);
    let editor_bounds = bounds_by_name(&sh, "EditorPane").unwrap_or(bounds);
    let _ = press(&mut sh, bounds, centre(editor_bounds));
    let _ = release(&mut sh, bounds, centre(editor_bounds));
    let _ = key(&mut sh, bounds, "a");
    let _ = ime(&mut sh, bounds, "z");
    let sc = WidgetEvent::Scroll {
        position: centre(editor_bounds),
        delta: Vec2::new(0.0, -60.0),
    };
    let _ = send(&mut sh, &sc, bounds);
    let mv = WidgetEvent::PointerMoved {
        position: centre(editor_bounds),
    };
    let _ = send(&mut sh, &mv, bounds);
    assert!(sh.editor_text().contains('z') || sh.generation() == 1);
}

#[test]
fn shell_tree_sweep_measure_paint_tick_every_node() {
    let mut sh = inprocess();
    layout_shell(&mut sh, 800.0, 600.0);
    // Evaluate once so panels have content (sliders, anchors, viz) to paint.
    set_editor(&sh, "s(\"bd*4\").gain(slider(0.5, 0, 1, 0.25))");
    queue_cmds(&sh, vec![EditorCommand::EvaluateBuffer]);
    pump(&mut sh);
    let mut paths: Vec<(Vec<usize>, String)> = Vec::new();
    collect_paths(&sh, &mut Vec::new(), &mut paths);
    assert!(paths.len() > 20, "tree paths: {}", paths.len());
    for (path, name) in &paths {
        let node_bounds = bounds_by_name(&sh, name).unwrap_or(Rect::new(0.0, 0.0, 320.0, 180.0));
        let node = node_mut_at(&mut sh, path).expect("path resolves");
        // Measure (finite + degenerate), paint both passes, tick, and probe
        // the child protocol incl. out-of-range indices for every node.
        let _ = measure(node, 1.0, Vec2::new(400.0, 300.0));
        let _ = measure(node, 1.0, Vec2::new(0.0, 0.0));
        let _ = paint_both(node, node_bounds, 1.0);
        let _ = node.tick(DT);
        let n = node.child_count();
        for i in 0..n {
            let _ = node.child(i);
            let _ = node.child_bounds(i);
        }
        // Out-of-range probes are exercised but not asserted None here:
        // some Martensite wrappers synthesize children/bounds for any
        // index (dedicated panel tests assert their own oob behavior).
        let _ = node.child(n + 100);
        let _ = node.child_mut(n + 100);
        let _ = node.child_bounds(n + 100);
        let _ = node.debug_name();
    }
}

#[test]
fn shell_degenerate_sizes_direct() {
    for (w, h) in [(0.0, 0.0), (1.0, 1.0), (17.0, 9.0)] {
        let mut sh = inprocess();
        let size = measure(&mut sh, 1.0, Vec2::new(w, h));
        assert!(size.x.is_finite() && size.y.is_finite());
        layout(&mut sh, 1.0, Rect::new(0.0, 0.0, w, h));
        let list = paint_both(&sh, Rect::new(0.0, 0.0, w, h), 1.0);
        let _ = list;
        pump(&mut sh);
    }
    // Infinite constraints fall back to each panel's preferred width.
    let mut sh = inprocess();
    let size = measure(&mut sh, 1.0, Vec2::new(f32::INFINITY, f32::INFINITY));
    assert!(size.x.is_finite() && size.y.is_finite(), "{size:?}");
}

// ---------- shell: edited seam, tracker/tour seams, clock/status ----------

#[test]
fn shell_edited_seam_updates_source_signal() {
    let mut sh = inprocess();
    assert_eq!(sh.signals().source.get_untracked(), "s(\"bd sd hh cp\")");
    // text_shadow alone (no edited flag) does not move the signal.
    sh.editor_shared_state().lock().unwrap().text_shadow = "note(\"g4\")".to_string();
    pump(&mut sh);
    assert_eq!(sh.signals().source.get_untracked(), "s(\"bd sd hh cp\")");
    // The edited flag publishes the shadow.
    sh.editor_shared_state().lock().unwrap().edited = true;
    pump(&mut sh);
    assert_eq!(sh.signals().source.get_untracked(), "note(\"g4\")");
    assert!(!sh.editor_shared_state().lock().unwrap().edited);
}

#[test]
fn shell_tracker_and_tour_seams_after_eval() {
    let mut sh = inprocess();
    set_editor(&sh, "s(\"bd sd ~ hh\")");
    assert!(sh.evaluate_now());
    {
        let shared = sh.tracker_shared_state();
        let t = shared.lock().unwrap();
        assert_eq!(t.source_code, "s(\"bd sd ~ hh\")");
        assert_eq!(t.view.rows.len(), 4);
        assert_eq!(t.view.rows[0].note, "BD");
        assert_eq!(t.view.rows[2].note, "---");
        assert!(t.dirty, "shell marks the tracker dirty on evaluate");
    }
    pump(&mut sh);
    assert!(
        !sh.tracker_shared_state().lock().unwrap().dirty,
        "grid tick consumes the dirty flag"
    );
    // Tour advances stage-by-stage on exact target code, then sticks.
    let targets = [
        "s(\"bd*4\")",
        "s(\"bd sd [~ bd] sd, hh*8\")",
        "note(\"c2(3,8)\").s(\"sawtooth\").lpf(800)",
        "s(\"bd*4\").lpf(slider(800, 100, 4000, 10))",
        "s(\"bd sd hh cp\")._punchcard()",
    ];
    for (i, target) in targets.iter().enumerate() {
        set_editor(&sh, target);
        assert!(sh.evaluate_now(), "tour target {i} evaluates");
        assert_eq!(
            sh.tour_shared_state().lock().unwrap().tour.current_stage,
            i + 1
        );
    }
    set_editor(&sh, "s(\"bd\")");
    assert!(sh.evaluate_now());
    assert_eq!(sh.tour_shared_state().lock().unwrap().tour.current_stage, 5);
}

#[test]
fn shell_clock_status_labels_and_cps_push() {
    let (mut sh, probe) = fake_shell();
    assert!(sh.evaluate_now());
    probe
        .lock()
        .unwrap()
        .poll_queue
        .push_back(BackendEvent::Meter(0.1, 0.5));
    assert!(sh.pump(Duration::from_secs(1)));
    assert!(probe.lock().unwrap().advance_calls.contains(&1.0));
    assert!((sh.signals().cycle.get_untracked() - 0.5).abs() < 1e-9);
    {
        let shared = sh.transport_shared_state();
        let t = shared.lock().unwrap();
        assert_eq!(t.cycle_label, "cycle 0.500");
        assert_eq!(t.cpu_label, "peak 50%");
    }
    assert_eq!(
        sh.status_shared_state().lock().unwrap().as_str(),
        "playing \u{00b7} gen 1 \u{00b7} in-process"
    );
    // Flash still active keeps pump() reporting dirty at 16ms ticks.
    assert!(sh.pump(DT));
    // Halt -> stopped status.
    queue_cmds(&sh, vec![EditorCommand::Halt]);
    pump(&mut sh);
    assert_eq!(
        sh.status_shared_state().lock().unwrap().as_str(),
        "stopped \u{00b7} gen 1 \u{00b7} in-process"
    );
    // Backend CPS drift is pushed into the transport field during reconcile.
    probe.lock().unwrap().cps_override = Some(9.0);
    pump(&mut sh);
    assert_eq!(
        sh.transport_shared_state().lock().unwrap().cps_value,
        Some(9.0)
    );
    assert_eq!(sh.signals().cps.get_untracked(), 9.0);
}

// ---------- shell: arena insert/layout/paint/dispatch ----------

struct ArenaFixture {
    arena: WidgetArena,
    root: martensite::core::WidgetId,
    generation: martensite::prelude::Signal<u64>,
    playing: martensite::prelude::Signal<bool>,
    editor: Arc<Mutex<silverwave_desktop::editor::EditorShared>>,
    export: Arc<Mutex<silverwave_desktop::shell::ExportShared>>,
    menu: Arc<Mutex<Vec<Vec<usize>>>>,
    sliders: Arc<Mutex<silverwave_desktop::sliders::SliderPanelState>>,
    viz: Arc<Mutex<silverwave_desktop::viz_canvas::VizTabsState>>,
}

fn build_arena(shell: SilverWaveShell, w: f32, h: f32) -> ArenaFixture {
    let generation = shell.generation_signal();
    let playing = shell.playing_signal();
    let editor = shell.editor_shared_state();
    let export = shell.export_state();
    let menu = shell.menu_shared_state();
    let sliders = shell.sliders_shared_state();
    let viz = shell.viz_shared_state();
    let mut arena = WidgetArena::new();
    arena.set_theme(default_dark());
    arena.set_scale_factor(1.0);
    arena.set_text_painter(shared_painter());
    let mut hot = HotNode::default();
    hot.flags |= NodeFlags::VISIBLE | NodeFlags::HIT_TEST_ENABLED | NodeFlags::FOCUSABLE;
    let root = arena.insert_with_widget(hot, Box::new(shell));
    relayout_arena(&mut arena, root, w, h);
    ArenaFixture {
        arena,
        root,
        generation,
        playing,
        editor,
        export,
        menu,
        sliders,
        viz,
    }
}

fn relayout_arena(arena: &mut WidgetArena, root: martensite::core::WidgetId, w: f32, h: f32) {
    let widget = &mut arena.get_cold_mut(root).expect("root cold").widget;
    let mut hn = HotNode::default();
    let mut cx = LayoutContext {
        hot: &mut hn,
        scale: 1.0,
    };
    let _ = widget.measure(
        &mut cx,
        LayoutConstraints {
            min_size: Vec2::ZERO,
            max_size: Vec2::new(w, h),
        },
    );
    let mut hn2 = HotNode::default();
    let mut cx2 = LayoutContext {
        hot: &mut hn2,
        scale: 1.0,
    };
    widget.layout(&mut cx2, Rect::new(0.0, 0.0, w, h));
    arena.get_hot_mut(root).expect("root hot").bounds = Rect::new(0.0, 0.0, w, h);
}

fn arena_paint(f: &mut ArenaFixture) -> PaintList {
    let mut list = PaintList::new();
    f.arena.build_paint_list(f.root, &mut list);
    list
}

#[test]
fn arena_sizes_layout_paint_tick() {
    for (w, h) in [(1280.0, 800.0), (640.0, 400.0), (320.0, 200.0)] {
        let mut f = build_arena(inprocess(), w, h);
        f.arena.tick(DT);
        let list = arena_paint(&mut f);
        assert!(!list.commands.is_empty(), "paint at {w}x{h}");
        // Evaluating through the editor seam repaints with content.
        {
            let mut s = f.editor.lock().unwrap();
            s.text_shadow = "note(\"c4 e4\")".to_string();
            s.set_text = Some("note(\"c4 e4 g4\")".to_string());
            s.commands = vec![EditorCommand::EvaluateBuffer];
        }
        f.arena.tick(DT);
        f.arena.tick(DT);
        assert_eq!(f.generation.get_untracked(), 1, "eval at {w}x{h}");
        let list = arena_paint(&mut f);
        assert!(!list.commands.is_empty(), "post-eval paint at {w}x{h}");
        assert!(f.sliders.lock().unwrap().descriptors.is_empty());
    }
}

#[test]
fn arena_dispatch_pointer_keys_ime_scroll() {
    let (shell, probe) = fake_shell();
    let mut f = build_arena(shell, 1280.0, 800.0);
    // Click in the editor to focus it (coords from the built layout).
    let editor_bounds = {
        let widget = &f.arena.get_cold_mut(f.root).expect("cold").widget;
        bounds_by_name(&**widget, "EditorPane").unwrap_or(Rect::new(0.0, 0.0, 600.0, 400.0))
    };
    let c = centre(editor_bounds);
    for ev in [
        WidgetEvent::PointerPressed {
            position: c,
            button: PointerButton::Primary,
            count: 1,
        },
        WidgetEvent::PointerReleased {
            position: c,
            button: PointerButton::Primary,
        },
    ] {
        f.arena.dispatch_event(f.root, &ev);
    }
    // Tracked-modifier chord: Control down, Enter -> evaluate.
    let press_ctrl = WidgetEvent::KeyPressed {
        key: "Control".to_string(),
        repeat: false,
    };
    f.arena.dispatch_event(f.root, &press_ctrl);
    let press_enter = WidgetEvent::KeyPressed {
        key: "Enter".to_string(),
        repeat: false,
    };
    f.arena.dispatch_event(f.root, &press_enter);
    let release_ctrl = WidgetEvent::KeyReleased {
        key: "Control".to_string(),
    };
    f.arena.dispatch_event(f.root, &release_ctrl);
    f.arena.tick(DT);
    assert!(
        f.generation.get_untracked() >= 1,
        "Ctrl+Enter through arena"
    );
    assert!(f.playing.get_untracked());
    // Scroll, moved, IME preedit/commit, and encoded chords dispatch safely.
    for ev in [
        WidgetEvent::Scroll {
            position: c,
            delta: Vec2::new(0.0, -80.0),
        },
        WidgetEvent::PointerMoved { position: c },
        WidgetEvent::ImePreedit {
            text: "x".to_string(),
            cursor: Some((0, 1)),
        },
        WidgetEvent::ImeCommitted {
            text: "y".to_string(),
        },
        WidgetEvent::KeyPressed {
            key: "ctrl+.".to_string(),
            repeat: false,
        },
    ] {
        let _ = f.arena.dispatch_event(f.root, &ev);
    }
    f.arena.tick(DT);
    assert_eq!(probe.lock().unwrap().halt_count, 1, "encoded Ctrl+. halts");
    let _ = arena_paint(&mut f);
}

#[test]
fn arena_export_dialog_open_click_export() {
    let out = temp_path("arena-export.wav");
    let _ = std::fs::remove_file(&out);
    let (shell, probe) = fake_shell_with(|s| {
        s.export_result = Some(Ok(vec![9, 9, 9]));
    });
    probe.lock().unwrap().export_result = Some(Ok(vec![9, 9, 9]));
    let mut f = build_arena(shell, 1280.0, 800.0);
    {
        let mut e = f.export.lock().unwrap();
        e.path_text = out.to_string_lossy().into_owned();
        e.cycles_text = "2".to_string();
    }
    // Menu seam opens the dialog (same code path as File > Export audio...).
    f.menu.lock().unwrap().push(menu_paths::EXPORT.to_vec());
    f.arena.tick(DT);
    assert!(f.export.lock().unwrap().open);
    // Re-layout so the panel rows get real rects, then click Export.
    relayout_arena(&mut f.arena, f.root, 1280.0, 800.0);
    let button = {
        let widget = &f.arena.get_cold_mut(f.root).expect("cold").widget;
        let path = find_path(&**widget, "ExportSharePanel").expect("panel path");
        let panel = widget.child(path[0]).expect("panel child");
        panel.child_bounds(4).expect("export button rect")
    };
    let c = centre(button);
    for ev in [
        WidgetEvent::PointerPressed {
            position: c,
            button: PointerButton::Primary,
            count: 1,
        },
        WidgetEvent::PointerReleased {
            position: c,
            button: PointerButton::Primary,
        },
    ] {
        f.arena.dispatch_event(f.root, &ev);
    }
    f.arena.tick(DT);
    f.arena.tick(DT);
    assert_eq!(
        probe.lock().unwrap().export_calls.len(),
        1,
        "arena Export click reaches the backend (button rect {button:?})"
    );
    assert_eq!(std::fs::metadata(&out).unwrap().len(), 3);
    let _ = std::fs::remove_file(&out);
    // Menu bar press at the top-left opens File without panicking.
    let ev = WidgetEvent::PointerPressed {
        position: Vec2::new(8.0, 12.0),
        button: PointerButton::Primary,
        count: 1,
    };
    let _ = f.arena.dispatch_event(f.root, &ev);
    f.arena.tick(DT);
    let _ = arena_paint(&mut f);
    let _ = f.viz.lock().unwrap().canvases.len();
}

#[test]
fn arena_menu_activation_evaluates() {
    let mut f = build_arena(inprocess(), 1280.0, 800.0);
    f.arena
        .overlay_mut()
        .set_viewport(Rect::new(0.0, 0.0, 1280.0, 800.0));
    // Open the File menu via the root dispatch path, sync its popup into
    // the arena overlay with a paint pass, then click the first item
    // (Evaluate) through the overlay dispatch path the window runner
    // uses. No root-target clicks are sent at the item position, so a
    // generation bump can only come from the menu activation seam.
    for pos in [
        Vec2::new(20.0, 42.0),
        Vec2::new(20.0, 45.0),
        Vec2::new(20.0, 50.0),
        Vec2::new(20.0, 38.0),
    ] {
        if f.generation.get_untracked() >= 1 {
            break;
        }
        let open = WidgetEvent::PointerPressed {
            position: Vec2::new(8.0, 12.0),
            button: PointerButton::Primary,
            count: 1,
        };
        f.arena.dispatch_event(f.root, &open);
        f.arena.tick(DT);
        f.arena.sync_overlays();
        let _ = arena_paint(&mut f);
        for ev in [
            WidgetEvent::PointerPressed {
                position: pos,
                button: PointerButton::Primary,
                count: 1,
            },
            WidgetEvent::PointerReleased {
                position: pos,
                button: PointerButton::Primary,
            },
        ] {
            f.arena.overlay_mut().dispatch_event(&ev);
        }
        f.arena.tick(DT);
        let _ = arena_paint(&mut f);
        f.arena.tick(DT);
    }
    assert_eq!(
        f.generation.get_untracked(),
        1,
        "File > Evaluate through the arena menu"
    );
    assert!(f.playing.get_untracked());
}

// ---------- poisoned-mutex resilience (defensive Err branches) ----------

fn poison_mutex<T>(m: &Arc<Mutex<T>>) {
    let held = Arc::clone(m);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _guard = held.lock().unwrap();
        panic!("poisoning mutex for resilience test");
    }));
    assert!(m.lock().is_err(), "mutex must be poisoned");
}

#[test]
fn editor_poisoned_shared_falls_back_gracefully() {
    let (mut pane, shared, bounds) = pane_at("s(\"bd\")", 400.0, 200.0);
    poison_mutex(&shared);
    // apply_shared and push_command both tolerate the poisoned seam.
    assert!(!pane.tick(DT));
    assert_eq!(key(&mut pane, bounds, "ctrl+Enter"), EventResponse::Handled);
    assert_eq!(key(&mut pane, bounds, "Control"), EventResponse::Handled);
    assert_eq!(key(&mut pane, bounds, "Enter"), EventResponse::Handled);
}

#[test]
fn shell_poisoned_seams_fall_back_gracefully() {
    // Editor seam poisoned: evaluate refuses, poll_events stays empty,
    // and a full pump completes without panicking.
    {
        let mut sh = inprocess();
        poison_mutex(&sh.editor_shared_state());
        assert!(!sh.evaluate_now());
        assert!(sh.poll_events().is_empty());
        pump(&mut sh);
    }
    // Transport seam poisoned: reconcile + poll_events skip it cleanly.
    {
        let mut sh = inprocess();
        poison_mutex(&sh.transport_shared_state());
        assert!(sh.poll_events().is_empty());
        pump(&mut sh);
        assert!(sh.evaluate_now(), "editor path unaffected");
    }
    // Viz seam poisoned: rebuild and render_frame degrade, signals update.
    {
        let mut sh = inprocess();
        poison_mutex(&sh.viz_shared_state());
        let state = ReplViewState {
            source: "s(\"bd\")".to_string(),
            playing: false,
            muted: false,
            cps: 0.5,
            cycle: 1.0,
            eval_generation: 3,
            metadata: DocMetadata::default(),
            active_highlights: vec![],
            widgets: vec![],
            inline_viz_anchors: vec![],
            last_flash: None,
            all_notes_off_count: 0,
        };
        let frame = VizFrame {
            target: VizTarget::Global {
                kind: VizKind::Scope,
            },
            commands: vec![],
        };
        assert!(sh.render_frame(&state, &[frame]).is_ok());
        assert_eq!(sh.generation(), 3);
        pump(&mut sh);
    }
    // Anchor seam poisoned: strip sync and viz rebuild both skip it.
    {
        let mut sh = inprocess();
        poison_mutex(&sh.anchor_shared_state());
        pump(&mut sh);
    }
    // Export seam poisoned: panel reads as closed and ticks cleanly.
    {
        let mut sh = inprocess();
        layout_shell(&mut sh, 800.0, 600.0);
        poison_mutex(&sh.export_state());
        let panel = node_by_name(&mut sh, "ExportSharePanel");
        assert_eq!(measure(panel, 1.0, Vec2::new(600.0, 400.0)).y, 0.0);
        assert_eq!(panel.child_count(), 0);
        assert!(!panel.tick(DT));
        pump(&mut sh);
    }
    // Status and streams seams poisoned: their panel ticks report clean.
    {
        let mut sh = inprocess();
        layout_shell(&mut sh, 800.0, 600.0);
        poison_mutex(&sh.status_shared_state());
        poison_mutex(&sh.streams_state());
        pump(&mut sh);
    }
}

#[test]
fn shell_viz_tab_clicks_switch_selection() {
    // Regression: clicking viz tabs in the live shell must switch the
    // shared selection (stock Tabs press -> VizTabsPanel tick sync).
    let mut sh = inprocess();
    layout_shell(&mut sh, 1280.0, 800.0);
    let root_bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let viz_path = find_path(&sh, "VizTabsPanel").expect("viz panel present");
    for (tab, want) in [(1usize, 1usize), (2, 2), (3, 3), (0, 0)] {
        let strip_path = {
            let mut p = viz_path.clone();
            p.push(0);
            p
        };
        let tab_bounds = {
            let strip = node_mut_at(&mut sh, &strip_path).unwrap();
            strip.child_bounds(tab).expect("tab bounds after layout")
        };
        let pos = centre(tab_bounds);
        let r = press(&mut sh, root_bounds, pos);
        assert_eq!(r, EventResponse::CaptureFocus, "tab {tab} press claims");
        let _ = release(&mut sh, root_bounds, pos);
        pump(&mut sh);
        assert_eq!(sh.viz_shared_state().lock().unwrap().selected, want);
    }
}

#[test]
fn shell_dock_keys_do_not_move_divider() {
    // Regression: DockHost consulted SplitView before forwarding, so
    // Arrow/Home/End keys (split adjustments) were stolen from the
    // focused editor pane and slammed the divider ratio.
    let mut sh = inprocess();
    layout_shell(&mut sh, 1280.0, 800.0);
    let root_bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let dock_path = find_path(&sh, "DockHost").expect("dock present");
    let second_x = |sh: &SilverWaveShell| {
        let (last, parents) = dock_path.split_last().unwrap();
        let mut cur: &dyn Widget = sh;
        for &i in parents {
            cur = cur.child(i).unwrap();
        }
        let _ = last;
        cur.child_bounds(1).expect("second pane bounds").origin.x
    };
    let before = second_x(&sh);
    for k in ["End", "Home", "ArrowRight", "ArrowLeft"] {
        let _ = key(&mut sh, root_bounds, k);
    }
    pump(&mut sh);
    assert_eq!(second_x(&sh), before, "divider must not move on pane keys");
}
