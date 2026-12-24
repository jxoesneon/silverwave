//! `EditorPane`: wraps Martensite `TextArea` with highlight/flash/
//! diagnostic overlays and the spec §4.3 keybindings (Ctrl+Enter buffer,
//! Shift+Enter stanza, Ctrl+. halt, Ctrl+Alt+Enter mute).
//!
//! `WidgetEvent::KeyPressed` carries no modifier state in Martensite
//! 0.22 (the runner tracks mods internally but does not forward them), so
//! the pane tracks modifier presses itself and additionally accepts
//! encoded chords (`"ctrl+Enter"`, `"shift+enter"`) for headless tests.

use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, LayoutConstraints, LayoutContext, PaintContext, Rect, Widget,
    WidgetEvent,
};
use martensite::theme::{Oklab, Theme, TokenKey, wcag_contrast};
use martensite::widgets::TextArea;
use silverwave_gui::{ActiveHighlight, ByteSpan, EvalFlashEvent, SliderPatch, SpanMap, SpanMapper};
use silverwave_viz::RgbaColor;
use std::time::Duration;

/// Commands emitted by the editor pane for the shell to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorCommand {
    /// Ctrl+Enter: evaluate the whole buffer.
    EvaluateBuffer,
    /// Shift+Enter: evaluate the current stanza.
    EvaluateStanza,
    /// Evaluate an explicit byte span.
    EvaluateBlock { span: ByteSpan },
    /// Ctrl+.: halt (hush).
    Halt,
    /// Ctrl+Alt+Enter: mute preserving phase.
    ToggleMute,
}

/// Shared seam state between `EditorPane` (inside the shell's widget tree)
/// and `SilverWaveShell`. The pane's `tick` polls its `TextArea` seam into
/// this state; the shell drains it in `reconcile`.
#[derive(Debug, Default, Clone)]
pub struct EditorShared {
    /// Shadow of the editor text (updated on edit and on patch apply).
    pub text_shadow: String,
    /// Cursor byte offset at last poll (for stanza evaluation).
    pub cursor_byte: usize,
    /// Set by the pane when the `TextArea` reports an edit.
    pub edited: bool,
    /// Shell -> pane: replace the whole text.
    pub set_text: Option<String>,
    /// Shell -> pane: slider patch to apply to the editor model.
    pub apply_patch: Option<SliderPatch>,
    /// Shell -> pane: active token highlights.
    pub highlights: Vec<ActiveHighlight>,
    /// Shell -> pane: eval flash (200 ms).
    pub flash: Option<EvalFlashEvent>,
    /// Shell -> pane: diagnostic span to squiggle.
    pub diagnostic: Option<ByteSpan>,
    /// Pane -> shell: queued commands.
    pub commands: Vec<EditorCommand>,
}

/// Pure chord -> command mapping (no widget state). `key` is a logical key
/// name (`"Enter"`, `"."`, ...); modifiers come from the caller.
pub fn chord_command(key: &str, ctrl: bool, shift: bool, alt: bool) -> Option<EditorCommand> {
    let k = key.trim().to_ascii_lowercase();
    // The raw key is checked for newline aliases because `trim` above
    // would erase them.
    let is_enter =
        matches!(k.as_str(), "enter" | "return" | "\n" | "\r\n") || matches!(key, "\n" | "\r\n");
    if is_enter && ctrl && alt {
        Some(EditorCommand::ToggleMute)
    } else if is_enter && ctrl {
        Some(EditorCommand::EvaluateBuffer)
    } else if is_enter && shift && !ctrl {
        Some(EditorCommand::EvaluateStanza)
    } else if k == "." && ctrl {
        Some(EditorCommand::Halt)
    } else {
        None
    }
}

/// Parses an encoded chord like `"ctrl+shift+Enter"` into
/// `(key, ctrl, shift, alt)`. Plain keys parse with no modifiers.
pub fn parse_encoded_chord(key: &str) -> (String, bool, bool, bool) {
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let parts: Vec<&str> = key.split('+').collect();
    for p in &parts[..parts.len().saturating_sub(1)] {
        match p.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" | "option" => alt = true,
            _ => {}
        }
    }
    let bare = parts.last().copied().unwrap_or(key).to_string();
    (bare, ctrl, shift, alt)
}

fn is_modifier_key(key: &str) -> Option<&'static str> {
    match key {
        "Control" | "ControlLeft" | "ControlRight" | "ctrl" => Some("ctrl"),
        "Shift" | "ShiftLeft" | "ShiftRight" => Some("shift"),
        "Alt" | "AltLeft" | "AltRight" | "Option" => Some("alt"),
        _ => None,
    }
}

/// Byte span of the stanza (blank-line delimited block) containing
/// `byte_offset`, clamped to `text`.
pub fn stanza_span(text: &str, byte_offset: usize) -> ByteSpan {
    let off = floor_boundary(text, byte_offset.min(text.len()));
    // Line byte-ranges [start, end) excluding the trailing '\n'.
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    lines.push((start, text.len()));
    // `lines` always holds at least the final segment pushed above.
    // The cursor's line is the last line starting at or before `off`;
    // this resolves offsets on blank lines (empty ranges) and on the
    // newline terminating the previous line to that line itself.
    let mut cur = lines
        .iter()
        .rposition(|&(s, _)| off >= s)
        .unwrap_or(lines.len() - 1);
    let blank = |i: usize| text[lines[i].0..lines[i].1].trim().is_empty();
    if blank(cur) {
        // Cursor on a blank line: snap to the nearest stanza (prev, else next).
        let prev = (0..cur).rev().find(|&i| !blank(i));
        let next = (cur + 1..lines.len()).find(|&i| !blank(i));
        match prev.or(next) {
            Some(i) => cur = i,
            None => return ByteSpan::new(0, 0),
        }
    }
    let mut first = cur;
    while first > 0 && !blank(first - 1) {
        first -= 1;
    }
    let mut last = cur;
    while last + 1 < lines.len() && !blank(last + 1) {
        last += 1;
    }
    let s = lines[first].0;
    let mut e = lines[last].1;
    while e > s && text.as_bytes().get(e - 1) == Some(&b'\r') {
        e -= 1;
    }
    ByteSpan::new(s, e)
}

fn floor_boundary(text: &str, mut off: usize) -> usize {
    off = off.min(text.len());
    while off > 0 && !text.is_char_boundary(off) {
        off -= 1;
    }
    off
}

/// Applies a `SliderPatch` to `text` (byte-exact, §4.1 rule 2). Returns
/// `None` when the span is out of range or off-boundary.
pub fn apply_patch_to_text(text: &str, patch: &SliderPatch) -> Option<String> {
    let s = patch.replace_span;
    if s.start > s.end || s.end > text.len() {
        return None;
    }
    if !text.is_char_boundary(s.start) || !text.is_char_boundary(s.end) {
        return None;
    }
    let mut out = String::with_capacity(text.len() + patch.replacement_text.len());
    out.push_str(&text[..s.start]);
    out.push_str(&patch.replacement_text);
    out.push_str(&text[s.end..]);
    Some(out)
}

/// Editor pane widget (spec §4.3).
pub struct EditorPane {
    area: TextArea,
    shared: std::sync::Arc<std::sync::Mutex<EditorShared>>,
    highlights: Vec<ActiveHighlight>,
    flash: Option<EvalFlashEvent>,
    flash_applied: Option<EvalFlashEvent>,
    flash_elapsed_ms: f64,
    diagnostic: Option<ByteSpan>,
    span_map: SpanMap,
    bounds: Rect,
    ctrl_held: bool,
    shift_held: bool,
    alt_held: bool,
}

impl EditorPane {
    /// Creates a pane seeded with `initial` text and its shared seam.
    pub fn new(initial: &str) -> (Self, std::sync::Arc<std::sync::Mutex<EditorShared>>) {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(EditorShared {
            text_shadow: initial.to_string(),
            ..EditorShared::default()
        }));
        let mut pane = Self {
            area: TextArea::new().with_value(initial.to_string()),
            shared: std::sync::Arc::clone(&shared),
            highlights: Vec::new(),
            flash: None,
            flash_applied: None,
            flash_elapsed_ms: 0.0,
            diagnostic: None,
            span_map: SpanMap::new(initial),
            bounds: Rect::default(),
            ctrl_held: false,
            shift_held: false,
            alt_held: false,
        };
        // Seeding is not an edit: drop the TextArea's initial edited flag
        // so the first tick does not republish the seed as a user edit.
        let _ = pane.area.take_edited();
        (pane, shared)
    }

    /// Current editor text.
    pub fn value(&self) -> String {
        self.area.value()
    }

    /// Replaces the whole text and rebuilds the `SpanMap` (no edit flag).
    pub fn set_value(&mut self, text: &str) {
        self.area.set_value(text.to_string());
        self.span_map = SpanMap::new(text);
        // Programmatic replacement is not a user edit (see `take_edited`).
        let _ = self.area.take_edited();
    }

    /// Sets soft-wrap on the inner text area (embedding/headless driving).
    pub fn set_wrap(&mut self, wrap: bool) {
        self.area.wrap = wrap;
    }

    /// Whether soft-wrap is enabled on the inner text area.
    pub fn wrap(&self) -> bool {
        self.area.wrap
    }

    /// Drains the `TextArea` edited seam.
    pub fn take_edited(&mut self) -> Option<()> {
        self.area.take_edited()
    }

    /// Cursor byte offset derived from line/column.
    pub fn cursor_byte(&self) -> usize {
        let cur = self.area.cursor();
        let text = self.area.value();
        let mut off = 0usize;
        for (i, line) in text.lines().enumerate() {
            if i == cur.line {
                off += cur.column.min(line.len());
                break;
            }
            off += line.len() + 1;
        }
        floor_boundary(&text, off.min(text.len()))
    }

    /// Applies a slider patch to the editor model; returns new text.
    pub fn apply_slider_patch(&mut self, patch: &SliderPatch) -> Option<String> {
        let text = self.area.value();
        let new_text = apply_patch_to_text(&text, patch)?;
        self.set_value(&new_text);
        Some(new_text)
    }

    /// Sets overlays from engine state (shell calls on eval outcome).
    pub fn set_overlays(
        &mut self,
        highlights: Vec<ActiveHighlight>,
        flash: Option<EvalFlashEvent>,
        diagnostic: Option<ByteSpan>,
    ) {
        self.highlights = highlights;
        self.flash_applied = flash.clone();
        self.flash = flash;
        self.flash_elapsed_ms = 0.0;
        self.diagnostic = diagnostic;
    }

    fn push_command(&mut self, cmd: EditorCommand) {
        if let Ok(mut s) = self.shared.lock() {
            // Stanza resolves against live text at drain-instant (event time).
            let cmd = match cmd {
                EditorCommand::EvaluateStanza => {
                    let span = stanza_span(&self.area.value(), self.cursor_byte());
                    EditorCommand::EvaluateBlock { span }
                }
                other => other,
            };
            s.commands.push(cmd);
        }
    }

    fn span_rect(&self, span: ByteSpan, scale: f32) -> Option<Rect> {
        let range = self.span_map.byte_span_to_lsp_range(span)?;
        let line_h = 19.0 * scale;
        let char_w = 8.0 * scale;
        let text = self.area.value();
        let col_end = if range.end.line == range.start.line {
            range.end.character
        } else {
            text.lines()
                .nth(range.start.line as usize)
                .map(|l| l.encode_utf16().count() as u32)
                .unwrap_or(range.start.character + 1)
        };
        let w_chars = (col_end.saturating_sub(range.start.character)).max(1) as f32;
        Some(Rect::new(
            self.bounds.origin.x + range.start.character as f32 * char_w,
            self.bounds.origin.y + range.start.line as f32 * line_h,
            w_chars * char_w,
            line_h,
        ))
    }

    fn apply_shared(&mut self) -> bool {
        // Extract under the lock, apply after dropping it (no nested borrows).
        let (set_text, patch, highlights, flash, diagnostic) = {
            let Ok(mut s) = self.shared.lock() else {
                return false;
            };
            (
                s.set_text.take(),
                s.apply_patch.take(),
                s.highlights.clone(),
                s.flash.clone(),
                s.diagnostic,
            )
        };
        let mut changed = false;
        if let Some(t) = set_text {
            self.set_value(&t);
            if let Ok(mut s) = self.shared.lock() {
                s.text_shadow = t;
            }
            changed = true;
        }
        if let Some(p) = patch {
            if let Some(t) = self.apply_slider_patch(&p) {
                if let Ok(mut s) = self.shared.lock() {
                    s.text_shadow = t;
                }
                changed = true;
            }
        }
        // Overlays are persistent mirrors in shared state (shell-owned);
        // flash re-applies only when the event identity changes so its
        // 200 ms decay clock is not reset every frame.
        self.highlights = highlights;
        if flash != self.flash_applied {
            self.flash = flash.clone();
            self.flash_applied = flash;
            self.flash_elapsed_ms = 0.0;
            changed = true;
        }
        if diagnostic != self.diagnostic {
            self.diagnostic = diagnostic;
            changed = true;
        }
        changed
    }
}

impl Widget for EditorPane {
    fn measure(&mut self, cx: &mut LayoutContext, c: LayoutConstraints) -> Vec2 {
        let mine = self.area.measure(cx, c);
        Vec2::new(mine.x.max(160.0 * cx.scale), mine.y.max(120.0 * cx.scale))
    }

    fn layout(&mut self, cx: &mut LayoutContext, bounds: Rect) {
        self.bounds = bounds;
        cx.layout_child(&mut self.area, bounds);
    }

    fn paint_overlay(&self, cx: &mut PaintContext) {
        let scale = cx.scale;
        // Token highlights (native-projected, never raw CSS).
        for h in &self.highlights {
            let Some(r) = self.span_rect(h.span, scale) else {
                continue;
            };
            let kr = kurbo::Rect::new(
                f64::from(r.origin.x),
                f64::from(r.origin.y),
                f64::from(r.origin.x + r.size.x),
                f64::from(r.origin.y + r.size.y),
            );
            if let Some(bg) = h.style.native.background {
                cx.list.push_fill_rect(kr, rgba(bg));
            }
            if let Some((w, oc)) = h.style.native.outline {
                cx.list
                    .push_stroke_rect(kr, w * scale, contrast_safe_stroke(cx.theme, rgba(oc)));
            }
            if h.style.native.underline {
                let uy = r.origin.y + r.size.y - 2.0 * scale;
                let ur = kurbo::Rect::new(
                    f64::from(r.origin.x),
                    f64::from(uy),
                    f64::from(r.origin.x + r.size.x),
                    f64::from(uy + 2.0 * scale),
                );
                cx.list.push_fill_rect(ur, rgba(h.style.color));
            }
            if h.style.native.background.is_none()
                && h.style.native.outline.is_none()
                && !h.style.native.underline
            {
                // Default engine highlights carry an outline; keep a
                // visible fill fallback for bare styles.
                cx.list.push_stroke_rect(
                    kr,
                    2.0 * scale,
                    contrast_safe_stroke(cx.theme, rgba(h.style.color)),
                );
            }
        }
        // Eval flash (200 ms, alpha-decayed).
        if let Some(f) = &self.flash {
            if let Some(r) = self.span_rect(f.span, scale) {
                let dur = f.duration_ms.max(1) as f64;
                let remain = (1.0 - self.flash_elapsed_ms / dur).clamp(0.0, 1.0);
                let a = (200.0 * remain) as u8;
                if a > 0 {
                    let kr = kurbo::Rect::new(
                        f64::from(r.origin.x),
                        f64::from(r.origin.y),
                        f64::from(r.origin.x + r.size.x),
                        f64::from(r.origin.y + r.size.y),
                    );
                    cx.list.push_fill_rect(kr, [255, 202, 40, a]);
                }
            }
        }
        // Diagnostic squiggle: red zigzag under the offending span.
        if let Some(span) = self.diagnostic {
            if let Some(r) = self.span_rect(span, scale) {
                let y = r.origin.y + r.size.y;
                let mut b = martensite::core::PathBuilder::new();
                let step = 4.0 * scale;
                let mut x = r.origin.x;
                b.move_to(kurbo::Point::new(f64::from(x), f64::from(y)));
                let mut up = true;
                while x < r.origin.x + r.size.x {
                    x = (x + step).min(r.origin.x + r.size.x);
                    let yy = if up { y - 3.0 * scale } else { y };
                    b.line_to(kurbo::Point::new(f64::from(x), f64::from(yy)));
                    up = !up;
                }
                cx.list.push_stroke_path(
                    b.build(),
                    1.5 * scale,
                    contrast_safe_stroke(cx.theme, [255, 80, 80, 255]),
                );
            }
        }
    }

    fn event(&mut self, cx: &mut EventContext) -> EventResponse {
        match cx.event {
            WidgetEvent::KeyPressed { key, .. } => {
                // Encoded chords first (headless tests, palette-style keys).
                if key.contains('+') {
                    let (bare, c, s, a) = parse_encoded_chord(key);
                    if let Some(cmd) = chord_command(&bare, c, s, a) {
                        self.push_command(cmd);
                        return EventResponse::Handled;
                    }
                }
                if let Some(m) = is_modifier_key(key) {
                    match m {
                        "ctrl" => self.ctrl_held = true,
                        "shift" => self.shift_held = true,
                        _ => self.alt_held = true,
                    }
                    return EventResponse::Handled;
                }
                if let Some(cmd) =
                    chord_command(key, self.ctrl_held, self.shift_held, self.alt_held)
                {
                    self.push_command(cmd);
                    return EventResponse::Handled;
                }
                self.area.event(cx)
            }
            WidgetEvent::KeyReleased { key } => {
                match is_modifier_key(key) {
                    Some("ctrl") => self.ctrl_held = false,
                    Some("shift") => self.shift_held = false,
                    Some("alt") => self.alt_held = false,
                    _ => {}
                }
                if is_modifier_key(key).is_some() {
                    EventResponse::Handled
                } else {
                    self.area.event(cx)
                }
            }
            WidgetEvent::ImeCommitted { text } => {
                if text == "\n" || text == "\r" || text == "\r\n" {
                    if self.ctrl_held && self.alt_held {
                        self.push_command(EditorCommand::ToggleMute);
                        return EventResponse::Handled;
                    }
                    if self.ctrl_held {
                        self.push_command(EditorCommand::EvaluateBuffer);
                        return EventResponse::Handled;
                    }
                    if self.shift_held {
                        self.push_command(EditorCommand::EvaluateStanza);
                        return EventResponse::Handled;
                    }
                }
                self.area.event(cx)
            }
            _ => self.area.event(cx),
        }
    }

    fn tick(&mut self, dt: Duration) -> bool {
        let mut dirty = self.apply_shared();
        if self.take_edited().is_some() {
            if let Ok(mut s) = self.shared.lock() {
                s.text_shadow = self.area.value();
                s.cursor_byte = self.cursor_byte();
                s.edited = true;
            }
            dirty = true;
        }
        if let Some(f) = &self.flash {
            self.flash_elapsed_ms += dt.as_secs_f64() * 1000.0;
            if self.flash_elapsed_ms >= f.duration_ms as f64 {
                self.flash = None;
                if let Ok(mut s) = self.shared.lock() {
                    s.flash = None;
                }
            }
            dirty = true;
        }
        dirty
    }

    fn focused(&self) -> bool {
        Widget::focused(&self.area)
    }

    fn debug_name(&self) -> &'static str {
        "EditorPane"
    }

    fn child_count(&self) -> usize {
        1
    }

    fn child(&self, i: usize) -> Option<&dyn Widget> {
        if i == 0 { Some(&self.area) } else { None }
    }

    fn child_mut(&mut self, i: usize) -> Option<&mut dyn Widget> {
        if i == 0 { Some(&mut self.area) } else { None }
    }

    fn child_bounds(&self, i: usize) -> Option<Rect> {
        if i == 0 { Some(self.bounds) } else { None }
    }
}

fn rgba(c: RgbaColor) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

/// The editor well background a stroke sits on: the same
/// `SurfaceColor` face the inner `TextArea` paints, falling back
/// through the ladder to white (the `TextArea` face fallback when
/// the theme carries no surface tokens at all).
fn editor_background(theme: &Theme) -> Oklab {
    theme
        .color(TokenKey::SurfaceColor)
        .or_else(|| theme.color(TokenKey::InsetColor))
        .or_else(|| theme.color(TokenKey::BackgroundColor))
        .unwrap_or_else(|| Oklab::from_srgb(1.0, 1.0, 1.0))
}

/// Returns `fg` unchanged when it already clears the WCAG 1.4.11
/// non-text floor (3:1, targeted at 3.3:1 for sRGB8 quantization
/// margin) against the editor background; otherwise walks its
/// Oklab lightness away from the background (hue preserved) until
/// it clears. Keeps the engine's amber `[255,202,40]` on dark
/// wells (10.5:1) and darkens it on light wells, where the raw
/// amber is only 1.45:1 against `[245,249,254]`.
pub(crate) fn contrast_safe_stroke(theme: &Theme, fg: [u8; 4]) -> [u8; 4] {
    const TARGET: f32 = 3.3;
    let bg = editor_background(theme);
    let fg_ok = Oklab::from_srgb(
        f32::from(fg[0]) / 255.0,
        f32::from(fg[1]) / 255.0,
        f32::from(fg[2]) / 255.0,
    );
    if wcag_contrast(fg_ok, bg) >= TARGET {
        return fg;
    }
    let darken = bg.l > 0.5;
    let mut l = fg_ok.l;
    for _ in 0..24 {
        l = if darken {
            l * 0.85
        } else {
            l + (0.95 - l) * 0.3
        };
        let cand = Oklab {
            l,
            a: fg_ok.a,
            b: fg_ok.b,
            alpha: 1.0,
        };
        if wcag_contrast(cand, bg) >= TARGET {
            let mut out = cand.to_srgba8();
            out[3] = fg[3];
            return out;
        }
    }
    let mut out = Oklab {
        l: if darken { 0.12 } else { 0.95 },
        a: fg_ok.a,
        b: fg_ok.b,
        alpha: 1.0,
    }
    .to_srgba8();
    out[3] = fg[3];
    out
}
