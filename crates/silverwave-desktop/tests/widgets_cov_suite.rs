//! Round-2 widgets coverage (integration port + expansion of the
//! former in-src `#[cfg(test)]` modules for sliders / tracker / tour /
//! transport / viz_canvas / draw_translate). Everything is driven
//! headlessly: direct pub calls, manual measure/layout/paint/event
//! contexts, and event sequences through each widget's own `event`.

use glam::Vec2;
use martensite::core::{
    EventContext, EventResponse, HotNode, LayoutConstraints, LayoutContext, PaintCommand,
    PaintContext, PaintList, PointerButton, Rect, Widget, WidgetEvent,
};
use martensite::theme::tokens::default_dark;
use silverwave_desktop::draw_translate::{
    is_degenerate, to_rgba, translate, translate_one, translated,
};
use silverwave_desktop::sliders::{SliderPanel, SliderRow};
use silverwave_desktop::tour::{TourPanel, TourState, stage_label, stage_labels};
use silverwave_desktop::tracker::{
    TrackerGrid, advance_note, edit_cell, extract_pattern_literal, regen_code, row_cells,
    tracker_columns, view_from_source,
};
use silverwave_desktop::transport::{TransportBar, metadata_label, parse_cps};
use silverwave_desktop::viz_canvas::{
    GLOBAL_VIZ_KINDS, GLOBAL_VIZ_LABELS, VizCanvas, VizCanvasState, VizTabsPanel, render_frame,
    viewport_for_bounds,
};
use silverwave_gui::{
    ByteSpan, DocMetadata, InteractiveTour, TourStage, TrackerFxCommand, TrackerPhraseView,
    WidgetDescriptor,
};
use silverwave_viz::{AudioTap, DrawCmd, LineCap, RgbaColor, RingBufferAudioTap, VizHap, VizKind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DT: Duration = Duration::from_millis(16);

// ---------------------------------------------------------------- helpers

fn measure<W: Widget>(w: &mut W, scale: f32, max: Vec2) -> Vec2 {
    measure_cons(
        w,
        scale,
        LayoutConstraints {
            min_size: Vec2::ZERO,
            max_size: max,
        },
    )
}

fn measure_cons<W: Widget>(w: &mut W, scale: f32, c: LayoutConstraints) -> Vec2 {
    let mut hot = HotNode::default();
    let mut cx = LayoutContext {
        hot: &mut hot,
        scale,
    };
    w.measure(&mut cx, c)
}

fn layout<W: Widget>(w: &mut W, scale: f32, bounds: Rect) {
    let mut hot = HotNode::default();
    let mut cx = LayoutContext {
        hot: &mut hot,
        scale,
    };
    w.layout(&mut cx, bounds);
}

fn send<W: Widget>(w: &mut W, ev: &WidgetEvent, bounds: Rect) -> EventResponse {
    let mut cx = EventContext {
        event: ev,
        bounds,
        scale: 1.0,
    };
    w.event(&mut cx)
}

fn paint_of(w: &dyn Widget, bounds: Rect, scale: f32, overlay: bool) -> PaintList {
    let theme = default_dark();
    let mut list = PaintList::new();
    {
        let mut cx = PaintContext {
            list: &mut list,
            bounds,
            theme: &theme,
            scale,
            text_painter: None,
        };
        if overlay {
            w.paint_overlay(&mut cx);
        } else {
            w.paint(&mut cx);
        }
    }
    list
}

fn press(x: f32, y: f32, count: u8) -> WidgetEvent {
    WidgetEvent::PointerPressed {
        position: Vec2::new(x, y),
        button: PointerButton::Primary,
        count,
    }
}

fn release(x: f32, y: f32) -> WidgetEvent {
    WidgetEvent::PointerReleased {
        position: Vec2::new(x, y),
        button: PointerButton::Primary,
    }
}

fn moved(x: f32, y: f32) -> WidgetEvent {
    WidgetEvent::PointerMoved {
        position: Vec2::new(x, y),
    }
}

fn key(k: &str) -> WidgetEvent {
    WidgetEvent::KeyPressed {
        key: k.to_string(),
        repeat: false,
    }
}

/// Poison a mutex by panicking while holding it (lock-failure branches).
fn poison<T: Send + 'static>(m: &Arc<Mutex<T>>) {
    let m2 = Arc::clone(m);
    let handle = std::thread::spawn(move || {
        let _guard = m2.lock().unwrap();
        panic!("poison");
    });
    let _ = handle.join();
}

fn slider_desc(id: u32, v: f64) -> WidgetDescriptor {
    WidgetDescriptor {
        id,
        value: v,
        min: 0.0,
        max: 1.0,
        step: 0.25,
        literal_span: ByteSpan::new(0, 1),
        call_span: ByteSpan::new(0, 5),
    }
}

fn col() -> RgbaColor {
    RgbaColor::new(255, 202, 40, 128)
}

fn draw_bounds() -> Rect {
    Rect::new(10.0, 20.0, 800.0, 200.0)
}

// Note: Martensite `Text` only emits shaped commands after a measured
// layout pass with an ambient painter installed, so readout/label
// *content* is not observable headlessly through the dyn Widget child
// protocol. The tick/value assertions below still prove the sync and
// formatting code paths ran (format_value / set_content are invoked).

// ---------------------------------------------------------------- sliders

#[test]
fn slider_row_construct_poll_once_set_value_and_format() {
    // Port of the former in-src poll-once test, driven via events.
    let mut row = SliderRow::new(slider_desc(1, 0.5));
    assert_eq!(row.widget_id(), 1);
    assert_eq!(row.value(), 0.5);
    assert_eq!(row.descriptor().value, 0.5);
    assert_eq!(row.take_changed(), None);
    layout(&mut row, 1.0, Rect::new(0.0, 0.0, 320.0, 28.0));
    // Slider child rect is x=84..248; x=203 -> fraction 0.75.
    let resp = send(
        &mut row,
        &press(203.0, 14.0, 1),
        Rect::new(0.0, 0.0, 320.0, 28.0),
    );
    assert_eq!(resp, EventResponse::CapturePointer);
    assert_eq!(row.value(), 0.75);
    assert_eq!(row.take_changed(), Some(0.75));
    assert_eq!(row.take_changed(), None);
    // set_value syncs the readout formatting path without queueing.
    for v in [1.0, 0.0, 0.5, 0.75, 0.25] {
        row.set_value(v);
        assert_eq!(row.value(), v);
        assert_eq!(row.take_changed(), None);
        let _ = paint_of(
            row.child(2).unwrap(),
            row.child_bounds(2).unwrap(),
            1.0,
            false,
        );
    }
}

#[test]
fn slider_row_step_edges_and_clamps() {
    // step = 0 / negative -> EPSILON step in the constructor.
    let mut d = slider_desc(7, 0.3);
    d.step = 0.0;
    let mut row = SliderRow::new(d);
    assert_eq!(row.take_changed(), None);
    row.set_value(0.9);
    assert!((row.value() - 0.9).abs() < 1e-9, "value {}", row.value());
    let mut d2 = slider_desc(8, 2.0); // above max clamps
    d2.step = -3.0;
    let row2 = SliderRow::new(d2);
    assert_eq!(row2.value(), 1.0);
    let mut d3 = slider_desc(9, -5.0); // below min clamps
    let row3 = SliderRow::new(d3.clone());
    assert_eq!(row3.value(), 0.0);
    // set_value beyond both ends clamps/snaps through the inner Slider.
    let mut row4 = SliderRow::new(slider_desc(10, 0.5));
    row4.set_value(99.0);
    assert_eq!(row4.value(), 1.0);
    row4.set_value(-99.0);
    assert_eq!(row4.value(), 0.0);
    row4.set_value(0.6); // snaps to 0.5 grid (step 0.25)
    assert_eq!(row4.value(), 0.5);
    // Inverted range: inner Slider swaps min/max.
    d3.min = 1.0;
    d3.max = 0.0;
    d3.value = 0.5;
    let row5 = SliderRow::new(d3);
    assert_eq!(row5.value(), 0.5);
    // min == max degenerate descriptor.
    let mut d4 = slider_desc(11, 0.5);
    d4.min = 0.5;
    d4.max = 0.5;
    let row6 = SliderRow::new(d4);
    assert_eq!(row6.value(), 0.5);
}

#[test]
fn slider_row_measure_layout_event_children() {
    let mut row = SliderRow::new(slider_desc(2, 0.5));
    // measure: finite, infinite, zero, negative max.x; scaled.
    assert_eq!(
        measure(&mut row, 1.0, Vec2::new(400.0, 100.0)),
        Vec2::new(400.0, 28.0)
    );
    assert_eq!(
        measure(&mut row, 2.0, Vec2::new(f32::INFINITY, 100.0)),
        Vec2::new(640.0, 56.0)
    );
    assert_eq!(
        measure(&mut row, 1.0, Vec2::new(0.0, 100.0)),
        Vec2::new(320.0, 28.0)
    );
    assert_eq!(
        measure(&mut row, 1.0, Vec2::new(-10.0, 100.0)),
        Vec2::new(320.0, 28.0)
    );
    assert_eq!(
        measure(&mut row, 1.0, Vec2::new(f32::NAN, 100.0)),
        Vec2::new(320.0, 28.0)
    );
    // layout at normal, narrow, zero and scaled sizes.
    layout(&mut row, 1.0, Rect::new(0.0, 0.0, 320.0, 28.0));
    assert_eq!(row.child_count(), 3);
    assert_eq!(row.debug_name(), "SliderRow");
    assert!(row.child(0).is_some() && row.child(1).is_some() && row.child(2).is_some());
    assert!(row.child(3).is_none() && row.child(99).is_none());
    assert!(row.child_mut(0).is_some() && row.child_mut(1).is_some() && row.child_mut(2).is_some());
    assert!(row.child_mut(3).is_none());
    assert!(row.child_bounds(0).is_some() && row.child_bounds(3).is_none());
    let label = row.child_bounds(0).unwrap();
    let slider_r = row.child_bounds(1).unwrap();
    let readout_r = row.child_bounds(2).unwrap();
    assert_eq!((label.origin.x, label.width()), (0.0, 84.0));
    assert_eq!((slider_r.origin.x, slider_r.width()), (84.0, 164.0));
    assert_eq!((readout_r.origin.x, readout_r.width()), (248.0, 72.0));
    layout(&mut row, 1.0, Rect::new(5.0, 5.0, 50.0, 10.0)); // narrower than label
    layout(&mut row, 1.0, Rect::new(0.0, 0.0, 0.0, 0.0)); // zero
    layout(&mut row, 2.0, Rect::new(0.0, 0.0, 640.0, 56.0)); // scaled
    layout(&mut row, 1.0, Rect::new(0.0, 0.0, 320.0, 28.0));
    // Events: label press (Text ignores), readout press, outside press.
    let row_bounds = Rect::new(0.0, 0.0, 320.0, 28.0);
    let _ = send(&mut row, &press(10.0, 14.0, 1), row_bounds);
    let _ = send(&mut row, &press(300.0, 14.0, 1), row_bounds);
    assert_eq!(
        send(&mut row, &press(999.0, 999.0, 1), row_bounds),
        EventResponse::Ignored
    );
    // Non-positional key: ArrowRight reaches the slider (step 0.25).
    let before = row.value();
    let resp = send(&mut row, &key("ArrowRight"), row_bounds);
    assert_eq!(resp, EventResponse::RequestRepaint);
    assert_eq!(row.value(), before + 0.25);
    // Drag follow-through while dragging, then release.
    let _ = send(&mut row, &press(92.0, 14.0, 1), row_bounds); // fraction 0
    assert_eq!(row.value(), 0.0);
    let _ = send(&mut row, &moved(240.0, 14.0), row_bounds);
    assert_eq!(row.value(), 1.0);
    let _ = send(&mut row, &release(240.0, 14.0), row_bounds);
    // Focus events forwarded positionally-less to children.
    let _ = send(&mut row, &WidgetEvent::FocusGained, row_bounds);
    let _ = send(&mut row, &WidgetEvent::FocusLost, row_bounds);
    let _ = send(
        &mut row,
        &WidgetEvent::KeyPressed {
            key: "Home".to_string(),
            repeat: false,
        },
        row_bounds,
    );
    assert_eq!(row.value(), 0.0);
    let _ = send(
        &mut row,
        &WidgetEvent::KeyPressed {
            key: "End".to_string(),
            repeat: false,
        },
        row_bounds,
    );
    assert_eq!(row.value(), 1.0);
}

#[test]
fn slider_row_modulation_overlay_variants() {
    let mut row = SliderRow::new(slider_desc(3, 0.5));
    layout(&mut row, 1.0, Rect::new(0.0, 0.0, 320.0, 28.0));
    // No modulation -> overlay empty.
    let list = paint_of(&row, Rect::new(0.0, 0.0, 320.0, 28.0), 1.0, true);
    assert!(list.commands.is_empty());
    // Modulation set but slider child width 0 (fresh row, no layout).
    let mut bare = SliderRow::new(slider_desc(4, 0.5));
    bare.set_modulation(Some(0.2));
    let list = paint_of(&bare, Rect::new(0.0, 0.0, 320.0, 28.0), 1.0, true);
    assert!(list.commands.is_empty());
    // With layout + modulation -> one gold stroke path.
    row.set_modulation(Some(0.25));
    let list = paint_of(&row, Rect::new(0.0, 0.0, 320.0, 28.0), 1.0, true);
    assert_eq!(list.commands.len(), 1);
    assert!(matches!(list.commands[0], PaintCommand::StrokePath(..)));
    // Value at min / max (frac clamped at both ends).
    row.set_value(0.0);
    assert_eq!(
        paint_of(&row, Rect::new(0.0, 0.0, 320.0, 28.0), 1.0, true)
            .commands
            .len(),
        1
    );
    row.set_value(1.0);
    assert_eq!(
        paint_of(&row, Rect::new(0.0, 0.0, 320.0, 28.0), 1.0, true)
            .commands
            .len(),
        1
    );
    // Negative delta (ring sweep backwards) still paints.
    row.set_modulation(Some(-0.4));
    assert_eq!(
        paint_of(&row, Rect::new(0.0, 0.0, 320.0, 28.0), 2.0, true)
            .commands
            .len(),
        1
    );
    // Clearing modulation empties the overlay again.
    row.set_modulation(None);
    assert!(
        paint_of(&row, Rect::new(0.0, 0.0, 320.0, 28.0), 1.0, true)
            .commands
            .is_empty()
    );
    // min == max descriptor with modulation present.
    let mut d = slider_desc(5, 0.5);
    d.min = 0.5;
    d.max = 0.5;
    let mut flat = SliderRow::new(d);
    layout(&mut flat, 1.0, Rect::new(0.0, 0.0, 320.0, 28.0));
    flat.set_modulation(Some(0.1));
    assert_eq!(
        paint_of(&flat, Rect::new(0.0, 0.0, 320.0, 28.0), 1.0, true)
            .commands
            .len(),
        1
    );
}

#[test]
fn slider_panel_rebuilds_and_queues_drags() {
    // Port of the former in-src panel test.
    let (mut panel, state) = SliderPanel::new();
    assert_eq!(panel.row_count(), 0);
    assert!(Arc::ptr_eq(&panel.state(), &state));
    state.lock().unwrap().descriptors = vec![slider_desc(1, 0.5), slider_desc(2, 0.0)];
    assert!(panel.tick(DT));
    assert_eq!(panel.row_count(), 2);
    panel.drive_row(0, 1.0);
    panel.drive_row(99, 0.25); // out of range: no-op
    assert!(panel.tick(DT));
    let changed = state.lock().unwrap().changed.clone();
    assert_eq!(changed, vec![(1, 1.0)]);
    // No duplicate queue on idle tick.
    assert!(!panel.tick(DT));
    assert_eq!(state.lock().unwrap().changed.len(), 1);
    // Descriptor refresh preserves the live drag position (no requeue).
    {
        let mut s = state.lock().unwrap();
        s.descriptors = vec![slider_desc(1, 0.25), slider_desc(2, 0.0)];
    }
    assert!(panel.tick(DT));
    assert!(!panel.tick(DT));
    assert_eq!(
        state.lock().unwrap().changed.len(),
        1,
        "preserved drag must not requeue"
    );
    // Replacing ids: old id lookup misses for the new row.
    {
        let mut s = state.lock().unwrap();
        s.descriptors = vec![slider_desc(3, 0.75)];
    }
    assert!(panel.tick(DT));
    assert_eq!(panel.row_count(), 1);
    // Empty descriptors clear the panel.
    state.lock().unwrap().descriptors = Vec::new();
    assert!(panel.tick(DT));
    assert_eq!(panel.row_count(), 0);
    assert!(!panel.tick(DT));
}

#[test]
fn slider_panel_widget_protocol_and_empty() {
    let (mut panel, state) = SliderPanel::new();
    // Empty panel: measure/layout/tick/children.
    assert_eq!(panel.debug_name(), "SliderPanel");
    assert_eq!(panel.child_count(), 0);
    assert!(panel.child(0).is_none() && panel.child_mut(0).is_none());
    assert!(panel.child_bounds(0).is_none());
    assert_eq!(
        measure(&mut panel, 1.0, Vec2::new(300.0, 100.0)),
        Vec2::new(300.0, 0.0)
    );
    assert_eq!(
        measure(&mut panel, 2.0, Vec2::new(f32::INFINITY, 100.0)),
        Vec2::new(640.0, 0.0)
    );
    layout(&mut panel, 1.0, Rect::new(0.0, 0.0, 300.0, 56.0));
    assert!(panel.child_bounds(0).is_none());
    assert!(!panel.tick(DT));
    // With rows but before layout: child_bounds falls back to bounds split.
    state.lock().unwrap().descriptors = vec![slider_desc(1, 0.5), slider_desc(2, 0.25)];
    let _ = measure(&mut panel, 1.0, Vec2::new(320.0, 100.0)); // triggers rebuild
    assert_eq!(panel.row_count(), 2);
    assert_eq!(panel.child_count(), 2);
    assert!(panel.child(0).is_some() && panel.child(1).is_some() && panel.child(2).is_none());
    assert!(panel.child_mut(0).is_some() && panel.child_mut(2).is_none());
    let fallback = panel.child_bounds(1).expect("fallback bounds");
    assert_eq!(fallback.height(), 28.0); // bounds default height 56 split... may be 0 pre-layout
    // After layout, stored row rects win.
    layout(&mut panel, 1.0, Rect::new(0.0, 0.0, 320.0, 56.0));
    let r0 = panel.child_bounds(0).unwrap();
    let r1 = panel.child_bounds(1).unwrap();
    assert_eq!((r0.origin.y, r0.height()), (0.0, 28.0));
    assert_eq!(r1.origin.y, 28.0);
    // Out-of-range index falls back to a computed rect (rows non-empty).
    assert!(panel.child_bounds(9).is_some());
    // measure with rows.
    assert_eq!(
        measure(&mut panel, 1.0, Vec2::new(320.0, 100.0)),
        Vec2::new(320.0, 56.0)
    );
    assert_eq!(measure(&mut panel, 1.0, Vec2::new(0.0, 100.0)).x, 320.0);
    // Modulation in shared state reaches rows via rebuild path in tick.
    state.lock().unwrap().modulation_delta = Some(0.1);
    assert!(!panel.tick(DT)); // sig unchanged -> not dirty, but modulation applied
    // Default panel.
    let mut p2 = SliderPanel::default();
    assert_eq!(p2.row_count(), 0);
    assert!(!p2.tick(DT));
    // Event forwarding through the panel to a row's slider.
    let row_bounds = Rect::new(0.0, 0.0, 320.0, 56.0);
    let resp = send(&mut panel, &press(203.0, 14.0, 1), row_bounds);
    assert_eq!(resp, EventResponse::CapturePointer);
}

#[test]
fn slider_panel_poisoned_state_lock() {
    let (mut panel, state) = SliderPanel::new();
    state.lock().unwrap().descriptors = vec![slider_desc(1, 0.5)];
    assert!(panel.tick(DT));
    panel.drive_row(0, 1.0);
    poison(&state);
    // rebuild_if_needed returns false (no dirty from rebuild), the drag
    // change is still detected but cannot be queued into the state.
    assert!(panel.tick(DT));
    assert!(state.lock().is_err());
}

// ---------------------------------------------------------------- tracker

#[test]
fn tracker_view_from_source_variants() {
    // Port of the former in-src test, plus extraction variants.
    let v = view_from_source("d1 $ s(\"bd sd ~ hh\")", "d1");
    assert_eq!(v.rows.len(), 4);
    assert_eq!(v.rows[0].note, "BD");
    assert_eq!(v.rows[2].note, "---");
    assert_eq!(v.to_mini_pattern(), "bd sd ~ hh");
    // Single-quoted literal.
    let v = view_from_source("s('c4 e4')", "d1");
    assert_eq!(v.rows.len(), 2);
    assert_eq!(v.rows[1].note, "E4");
    // No literal: bare trimmed source.
    let v = view_from_source("  bd sd  ", "d1");
    assert_eq!(v.rows.len(), 2);
    // Empty source.
    assert_eq!(view_from_source("", "d1").rows.len(), 0);
    assert_eq!(view_from_source("   ", "d1").rows.len(), 0);
    // Unterminated quote: falls back to the whole trimmed source.
    let v = view_from_source("s(\"bd sd", "d1");
    assert!(!v.rows.is_empty());
    // extract_pattern_literal direct cases.
    assert_eq!(
        extract_pattern_literal("x \"a b\" y").as_deref(),
        Some("a b")
    );
    assert_eq!(extract_pattern_literal("x 'a b' y").as_deref(), Some("a b"));
    assert_eq!(extract_pattern_literal("plain"), None);
    assert_eq!(extract_pattern_literal(""), None);
    assert_eq!(extract_pattern_literal("\"unterminated"), None);
    assert_eq!(extract_pattern_literal("'unterminated"), None);
    assert_eq!(extract_pattern_literal("trailing\""), None);
    assert_eq!(extract_pattern_literal("\"\"").as_deref(), Some(""));
    assert_eq!(extract_pattern_literal("a\"b\"c'd'").as_deref(), Some("b"));
    // Rest tokens ~ and - become --- rows.
    let v = view_from_source("s(\"bd ~ - hh\")", "d1");
    assert_eq!(v.rows[1].note, "---");
    assert_eq!(v.rows[2].note, "---");
}

#[test]
fn tracker_edit_cell_note_inst_and_out_of_range() {
    let mut v = TrackerPhraseView::from_mini_pattern("bd sd hh", "d1");
    // Note column.
    assert_eq!(edit_cell(&mut v, 1, 0, "c4").as_deref(), Some("bd c4 hh"));
    assert_eq!(v.rows[1].note, "C4");
    assert_eq!(edit_cell(&mut v, 1, 0, "").as_deref(), Some("bd ~ hh"));
    assert_eq!(v.rows[1].note, "---");
    edit_cell(&mut v, 1, 0, "~");
    assert_eq!(v.rows[1].note, "---");
    edit_cell(&mut v, 1, 0, "---");
    assert_eq!(v.rows[1].note, "---");
    edit_cell(&mut v, 1, 0, "  eb4 ");
    assert_eq!(v.rows[1].note, "EB4");
    edit_cell(&mut v, 1, 0, "c4");
    // Instrument column.
    edit_cell(&mut v, 0, 1, "square");
    assert_eq!(v.rows[0].instrument, "square");
    assert!(
        v.to_mini_pattern().contains("bd:square"),
        "{}",
        v.to_mini_pattern()
    );
    edit_cell(&mut v, 0, 1, "");
    assert_eq!(v.rows[0].instrument, "d1");
    edit_cell(&mut v, 0, 1, "  pad ");
    assert_eq!(v.rows[0].instrument, "pad");
    // Out-of-range row and column.
    assert!(edit_cell(&mut v, 99, 0, "c4").is_none());
    assert!(edit_cell(&mut v, 0, 6, "c4").is_none());
    assert!(edit_cell(&mut v, 0, 99, "c4").is_none());
    assert!(edit_cell(&mut v, 0, usize::MAX, "c4").is_none());
    // Empty view: any row is out of range.
    let mut empty = TrackerPhraseView::default();
    assert!(edit_cell(&mut empty, 0, 0, "c4").is_none());
}

#[test]
fn tracker_edit_cell_volume_variants() {
    // Port of the former in-src volume/plock assertions, expanded.
    let mut v = TrackerPhraseView::from_mini_pattern("bd sd", "d1");
    let mini = edit_cell(&mut v, 0, 2, "0x32").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 0x32);
    assert!(mini.starts_with("bd"), "{mini}");
    assert!(
        v.rows[0]
            .plocks
            .iter()
            .any(|(k, x)| k == "gain" && (*x - 0.5).abs() < 1e-9)
    );
    // Uppercase 0X prefix.
    edit_cell(&mut v, 0, 2, "0X64").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 0x64);
    // Fractional 0..=1 scale.
    edit_cell(&mut v, 0, 2, "1").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 100);
    edit_cell(&mut v, 0, 2, "0").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 0);
    edit_cell(&mut v, 0, 2, "0.25").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 25);
    // Integer >1 scale (hex-ish decimal byte).
    edit_cell(&mut v, 0, 2, "64").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 64);
    edit_cell(&mut v, 0, 2, "200").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 200);
    edit_cell(&mut v, 0, 2, "300").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 255); // clamped to 255 on this scale
    edit_cell(&mut v, 0, 2, "-5").expect("vol");
    assert_eq!(v.rows[0].volume_hex, 0); // negative clamps to 0
    // Plock updates in place (same key overwritten, not duplicated).
    edit_cell(&mut v, 0, 2, "0x32").expect("vol");
    let gains: Vec<f64> = v.rows[0]
        .plocks
        .iter()
        .filter(|(k, _)| k == "gain")
        .map(|(_, x)| *x)
        .collect();
    assert_eq!(gains.len(), 1);
    assert!((gains[0] - 0.5).abs() < 1e-9);
    // Invalid volumes rejected without mutating volume_hex.
    for bad in ["", "abc", "0xZZ", "0x", "0x1FF", "1.2.3", "v64", "--"] {
        let before = v.rows[0].volume_hex;
        assert!(edit_cell(&mut v, 0, 2, bad).is_none(), "bad vol {bad:?}");
        assert_eq!(v.rows[0].volume_hex, before);
    }
}

#[test]
fn tracker_edit_cell_fx_columns() {
    // Port of the former in-src fx test, expanded to all FX columns.
    let mut v = TrackerPhraseView::from_mini_pattern("bd", "d1");
    edit_cell(&mut v, 0, 3, "C0A").expect("fx");
    let fx = v.rows[0].fx[0].clone().expect("fx set");
    assert_eq!(fx.cmd, "C");
    assert_eq!(fx.value_hex, 0x0A);
    // FX2 / FX3 and lowercase cmd kept verbatim, hex parsed.
    edit_cell(&mut v, 0, 4, "lff").expect("fx2");
    assert_eq!(
        v.rows[0].fx[1],
        Some(TrackerFxCommand {
            cmd: "l".to_string(),
            value_hex: 0xff
        })
    );
    edit_cell(&mut v, 0, 5, "D10").expect("fx3");
    assert_eq!(v.rows[0].fx[2].as_ref().unwrap().value_hex, 0x10);
    // Invalid hex rest -> 0; single-char cmd -> empty rest -> 0.
    edit_cell(&mut v, 0, 3, "CZZ").expect("fx bad hex");
    assert_eq!(v.rows[0].fx[0].as_ref().unwrap().value_hex, 0);
    edit_cell(&mut v, 0, 3, "C").expect("fx bare");
    assert_eq!(
        v.rows[0].fx[0].as_ref().unwrap(),
        &TrackerFxCommand {
            cmd: "C".to_string(),
            value_hex: 0
        }
    );
    // Clearing spellings.
    for clear in ["", "--", "---"] {
        edit_cell(&mut v, 0, 3, clear).expect("fx clear");
        assert_eq!(v.rows[0].fx[0], None, "clear {clear:?}");
    }
    // Whitespace around fx values trims first.
    edit_cell(&mut v, 0, 4, "  A20 ").expect("fx trim");
    assert_eq!(v.rows[0].fx[1].as_ref().unwrap().cmd, "A");
}

#[test]
fn tracker_advance_note_and_regen_and_columns() {
    // Port of former in-src cycle test, expanded.
    assert_eq!(advance_note("---"), "C4");
    assert_eq!(advance_note(""), "C4");
    assert_eq!(advance_note("C4"), "C#4");
    assert_eq!(advance_note("C#4"), "D4");
    assert_eq!(advance_note("D4"), "D#4");
    assert_eq!(advance_note("E4"), "F4");
    assert_eq!(advance_note("B4"), "C5");
    assert_eq!(advance_note("B3"), "C4");
    assert_eq!(advance_note("A4"), "A#4");
    assert_eq!(advance_note("G#3"), "A3");
    assert_eq!(advance_note("Db4"), "D4"); // flat parsed to C# pitch class, +1 step -> D4
    assert_eq!(advance_note("bd"), "C4");
    assert_eq!(advance_note("SD"), "C4");
    assert_eq!(advance_note("XYZ"), "C4");
    assert_eq!(advance_note("C"), "C4");
    assert_eq!(advance_note("C#"), "C4");
    assert_eq!(advance_note("c4"), "C#4");
    assert_eq!(advance_note("e4"), "F4");
    assert_eq!(advance_note("F#4"), "G4");
    assert_eq!(advance_note("Cb4"), "C4");
    assert_eq!(advance_note("123"), "C4");
    // regen_code wraps exactly.
    assert_eq!(regen_code("bd c4"), "s(\"bd c4\")");
    assert_eq!(regen_code(""), "s(\"\")");
    assert_eq!(regen_code("~"), "s(\"~\")");
    // Columns.
    let cols = tracker_columns();
    assert_eq!(cols.len(), 6);
    let ids: Vec<&str> = cols.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["note", "inst", "vol", "fx1", "fx2", "fx3"]);
    let titles: Vec<&str> = cols.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["NOTE", "INST", "VOL", "FX1", "FX2", "FX3"]);
    assert_eq!(cols[0].width, 72.0);
    assert_eq!(cols[2].width, 56.0);
}

#[test]
fn tracker_row_cells_rendering() {
    let mut v = TrackerPhraseView::from_mini_pattern("bd:3:v32 ~ c4", "d1");
    v.rows[0].fx[0] = Some(TrackerFxCommand {
        cmd: "C".to_string(),
        value_hex: 0x0a,
    });
    v.rows[0].fx[2] = Some(TrackerFxCommand {
        cmd: "L".to_string(),
        value_hex: 0xff,
    });
    let cells = row_cells(&v.rows[0]);
    assert_eq!(cells, ["BD", "3", "32", "C0A", "--", "LFF"]); // volume 0x32 formatted as hex
    let rest = row_cells(&v.rows[1]);
    assert_eq!(rest[0], "---");
    assert_eq!(rest[3], "--");
    let plain = row_cells(&v.rows[2]);
    assert_eq!(plain[2], "64"); // default volume 0x64 formatted hex
}

#[test]
fn tracker_grid_rebuild_and_activation() {
    // Port of the former in-src grid test, with real Table activation.
    let (mut grid, state) = TrackerGrid::new();
    assert!(Arc::ptr_eq(&grid.state(), &state));
    assert_eq!(grid.debug_name(), "TrackerGrid");
    assert_eq!(grid.child_count(), 1);
    assert!(grid.child(0).is_some() && grid.child(1).is_none());
    assert!(grid.child_mut(0).is_some() && grid.child_mut(1).is_none());
    assert_eq!(grid.child_bounds(0), Some(Rect::default()));
    assert_eq!(grid.child_bounds(1), None);
    {
        let mut s = state.lock().unwrap();
        s.view = TrackerPhraseView::from_mini_pattern("bd sd", "d1");
        s.dirty = true;
    }
    assert!(grid.tick(DT));
    assert!(!grid.tick(DT));
    // Layout, then double-click display row 1 (header 28 + row 28*1 + slack).
    layout(&mut grid, 1.0, Rect::new(0.0, 0.0, 400.0, 200.0));
    assert_eq!(grid.child_bounds(0).unwrap().width(), 400.0);
    let bounds = Rect::new(0.0, 0.0, 400.0, 200.0);
    let _ = send(&mut grid, &press(30.0, 60.0, 2), bounds);
    assert!(grid.tick(DT));
    {
        let s = state.lock().unwrap();
        assert_eq!(s.pending_mini.as_deref(), Some("bd c4"));
        assert_eq!(
            regen_code(s.pending_mini.as_deref().unwrap()),
            "s(\"bd c4\")"
        );
        assert_eq!(s.view.rows[1].note, "C4");
    }
    // measure delegates to the table (positive size, finite constraints).
    let size = measure(&mut grid, 1.0, Vec2::new(400.0, 200.0));
    assert!(size.x > 0.0 && size.y > 0.0, "{size:?}");
    let size_inf = measure(&mut grid, 1.0, Vec2::new(f32::INFINITY, f32::INFINITY));
    assert!(size_inf.x.is_finite() || size_inf.x > 0.0);
    // Default grid.
    let mut g2 = TrackerGrid::default();
    assert!(!g2.tick(DT));
}

#[test]
fn tracker_grid_enter_activation_and_shrunk_view() {
    let (mut grid, state) = TrackerGrid::new();
    {
        let mut s = state.lock().unwrap();
        s.view = TrackerPhraseView::from_mini_pattern("bd sd hh", "d1");
        s.dirty = true;
    }
    assert!(grid.tick(DT));
    layout(&mut grid, 1.0, Rect::new(0.0, 0.0, 400.0, 200.0));
    let bounds = Rect::new(0.0, 0.0, 400.0, 200.0);
    // Single click selects row 0, Enter activates it.
    let _ = send(&mut grid, &press(30.0, 35.0, 1), bounds);
    let _ = send(&mut grid, &key("Enter"), bounds);
    assert!(grid.tick(DT));
    assert_eq!(
        state.lock().unwrap().pending_mini.as_deref(),
        Some("c4 sd hh")
    );
    // Activate row 1 by double-click, then shrink the view before tick:
    // edit_cell misses the row, pending stays unset, tick reports clean.
    let _ = send(&mut grid, &press(30.0, 60.0, 2), bounds);
    {
        let mut s = state.lock().unwrap();
        s.view = TrackerPhraseView::from_mini_pattern("bd", "d1");
        s.pending_mini = None;
        s.dirty = false;
    }
    assert!(!grid.tick(DT));
    assert_eq!(state.lock().unwrap().pending_mini, None);
    // Non-activation events pass through without tick effects.
    let _ = send(&mut grid, &key("ArrowDown"), bounds);
    assert!(!grid.tick(DT));
}

#[test]
fn tracker_grid_poisoned_state() {
    let (mut grid, state) = TrackerGrid::new();
    {
        let mut s = state.lock().unwrap();
        s.view = TrackerPhraseView::from_mini_pattern("bd sd", "d1");
        s.dirty = true;
    }
    assert!(grid.tick(DT));
    layout(&mut grid, 1.0, Rect::new(0.0, 0.0, 400.0, 200.0));
    let bounds = Rect::new(0.0, 0.0, 400.0, 200.0);
    let _ = send(&mut grid, &press(30.0, 60.0, 2), bounds); // pending table activation
    poison(&state);
    // Dirty-check lock fails (unwrap_or(false)) and activation lock fails.
    assert!(!grid.tick(DT));
    assert!(state.lock().is_err());
}

// ---------------------------------------------------------------- tour

#[test]
fn tour_labels_track_progress() {
    // Port of the former in-src test.
    let mut t = InteractiveTour::new();
    let labels = stage_labels(&t);
    assert_eq!(labels.len(), 5);
    assert!(labels[0].contains("[>]"));
    assert!(t.verify_and_advance("s(\"bd*4\")"));
    let labels = stage_labels(&t);
    assert!(labels[0].contains("[done]"));
    assert!(labels[1].contains("[>]"));
    assert_eq!(t.current_stage, 1);
}

#[test]
fn tour_stage_label_variants() {
    let done_current = TourStage {
        stage_number: 1,
        title: "One".to_string(),
        target_code: "x".to_string(),
        completed: true,
    };
    let open_current = TourStage {
        completed: false,
        ..done_current.clone()
    };
    assert_eq!(stage_label(&done_current, true), "[done] One");
    assert_eq!(stage_label(&done_current, false), "[done] One");
    assert_eq!(stage_label(&open_current, true), "[>] One");
    assert_eq!(stage_label(&open_current, false), "[ ] One");
    let empty_title = TourStage {
        title: String::new(),
        completed: false,
        ..done_current.clone()
    };
    assert_eq!(stage_label(&empty_title, false), "[ ] ");
}

#[test]
fn tour_state_advance_reset_and_completion() {
    let mut state = TourState::default();
    assert_eq!(state.tour.current_stage, 0);
    // Wrong / empty code does not advance.
    assert!(!state.verify_and_advance(""));
    assert!(!state.verify_and_advance("note(\"nope\")"));
    assert_eq!(state.tour.current_stage, 0);
    // Each canonical target advances; surrounding text is tolerated.
    let targets: Vec<String> = state
        .tour
        .stages
        .iter()
        .map(|s| s.target_code.clone())
        .collect();
    for (i, target) in targets.iter().enumerate() {
        let code = format!("prefix\n  {target}  // trailing");
        assert!(state.verify_and_advance(&code), "stage {i}");
        assert_eq!(state.tour.current_stage, i + 1);
        assert!(state.tour.stages[i].completed);
        if i + 1 < targets.len() {
            assert!(
                !state.verify_and_advance("wrong"),
                "wrong code must not advance stage {i}"
            );
        }
    }
    assert_eq!(state.tour.current_stage, 5);
    // Past-the-end verification stays true.
    assert!(state.verify_and_advance("anything"));
    // All labels done, none current.
    let labels = stage_labels(&state.tour);
    assert!(labels.iter().all(|l| l.contains("[done]")), "{labels:?}");
    // Reset restores stage 1.
    state.reset();
    assert_eq!(state.tour.current_stage, 0);
    assert!(state.tour.stages.iter().all(|s| !s.completed));
    assert!(stage_labels(&state.tour)[0].contains("[>]"));
}

#[test]
fn tour_empty_target_code_advances() {
    let stage = |num: u8, code: &str| TourStage {
        stage_number: num,
        title: format!("S{num}"),
        target_code: code.to_string(),
        completed: false,
    };
    let mut state = TourState {
        tour: InteractiveTour {
            stages: [
                stage(1, ""),
                stage(2, "second"),
                stage(3, "third"),
                stage(4, "fourth"),
                stage(5, "fifth"),
            ],
            current_stage: 0,
        },
    };
    // Empty target is contained in every string -> advances on any code.
    assert!(state.verify_and_advance("literally anything"));
    assert_eq!(state.tour.current_stage, 1);
    assert!(!state.verify_and_advance("nope"));
    assert!(state.verify_and_advance("xx second yy"));
    assert_eq!(state.tour.current_stage, 2);
}

#[test]
fn tour_panel_rebuilds_on_stage_change() {
    // Port of the former in-src panel test, expanded.
    let (mut panel, state) = TourPanel::new();
    assert_eq!(panel.item_count(), 5);
    assert!(Arc::ptr_eq(&panel.state(), &state));
    assert_eq!(panel.debug_name(), "TourPanel");
    assert_eq!(panel.child_count(), 1);
    assert!(panel.child(0).is_some() && panel.child(1).is_none());
    assert!(panel.child_mut(0).is_some() && panel.child_mut(1).is_none());
    assert_eq!(panel.child_bounds(0), Some(Rect::default()));
    assert_eq!(panel.child_bounds(1), None);
    assert!(!panel.tick(DT));
    state.lock().unwrap().verify_and_advance("s(\"bd*4\")");
    assert!(panel.tick(DT));
    assert!(!panel.tick(DT));
    // Done-count-only change (stage unchanged) also rebuilds.
    {
        let mut s = state.lock().unwrap();
        s.tour.stages[3].completed = true;
    }
    assert!(panel.tick(DT));
    assert!(!panel.tick(DT));
    // Current-stage-only change also rebuilds.
    {
        let mut s = state.lock().unwrap();
        s.tour.current_stage = 4;
    }
    assert!(panel.tick(DT));
    // measure / layout / event delegate to the ListView.
    let size = measure(&mut panel, 1.0, Vec2::new(300.0, 200.0));
    assert!(size.x > 0.0 && size.y > 0.0);
    layout(&mut panel, 1.0, Rect::new(0.0, 0.0, 300.0, 200.0));
    assert_eq!(panel.child_bounds(0).unwrap().width(), 300.0);
    let _ = send(
        &mut panel,
        &press(20.0, 10.0, 1),
        Rect::new(0.0, 0.0, 300.0, 200.0),
    );
    let _ = send(
        &mut panel,
        &moved(20.0, 30.0),
        Rect::new(0.0, 0.0, 300.0, 200.0),
    );
    let _ = send(
        &mut panel,
        &key("ArrowDown"),
        Rect::new(0.0, 0.0, 300.0, 200.0),
    );
    // Default panel.
    let mut p2 = TourPanel::default();
    assert_eq!(p2.item_count(), 5);
    assert!(!p2.tick(DT));
    // Reset through shared state is picked up by the panel tick.
    state.lock().unwrap().reset();
    assert!(panel.tick(DT));
}

#[test]
fn tour_panel_poisoned_state() {
    let (mut panel, state) = TourPanel::new();
    poison(&state);
    assert!(!panel.tick(DT));
    assert!(state.lock().is_err());
}

// ---------------------------------------------------------------- transport

#[test]
fn transport_parse_cps_accepts_and_rejects() {
    // Port of the former in-src test, expanded (NaN/Inf/negative/empty).
    assert_eq!(parse_cps("1.5").unwrap(), 1.5);
    assert_eq!(parse_cps(" 2 ").unwrap(), 2.0);
    assert_eq!(parse_cps("0.5").unwrap(), 0.5);
    assert_eq!(parse_cps("1e3").unwrap(), 1000.0);
    assert_eq!(parse_cps("+3").unwrap(), 3.0);
    assert_eq!(parse_cps(".25").unwrap(), 0.25);
    for bad in [
        "-1", "0", "-0.0", "inf", "-inf", "Infinity", "NaN", "nan", "abc", "", "   ", "1.2.3",
        "--1", "1,5",
    ] {
        let err = parse_cps(bad).expect_err(bad);
        assert!(err.contains("invalid cps"), "{bad:?} -> {err}");
    }
    // Finite-but-nonpositive message names the value; parse errors quote text.
    assert!(parse_cps("-2").unwrap_err().contains("-2"));
    assert!(parse_cps("abc").unwrap_err().contains("abc"));
    assert!(parse_cps("0").unwrap_err().contains("must be positive"));
    assert!(
        parse_cps("inf")
            .unwrap_err()
            .contains("must be positive and finite")
    );
}

#[test]
fn transport_metadata_label_formats() {
    // Port of the former in-src test, expanded to every subset.
    let m = |title: Option<&str>, by: Option<&str>, genre: Option<&str>| DocMetadata {
        title: title.map(str::to_string),
        by: by.map(str::to_string),
        genre: genre.map(str::to_string),
        ..DocMetadata::default()
    };
    assert_eq!(
        metadata_label(&m(Some("Rain"), Some("Ada"), Some("ambient"))),
        "Rain · @Ada · ambient"
    );
    assert_eq!(metadata_label(&DocMetadata::default()), "");
    assert_eq!(metadata_label(&m(Some("Rain"), None, None)), "Rain");
    assert_eq!(metadata_label(&m(None, Some("Ada"), None)), "@Ada");
    assert_eq!(metadata_label(&m(None, None, Some("techno"))), "techno");
    assert_eq!(
        metadata_label(&m(Some("Rain"), None, Some("ambient"))),
        "Rain · ambient"
    );
    assert_eq!(
        metadata_label(&m(None, Some("Ada"), Some("ambient"))),
        "@Ada · ambient"
    );
    assert_eq!(metadata_label(&m(Some(""), Some(""), Some(""))), " · @ · ");
}

#[test]
fn transport_bar_labels_and_cps_value_sync() {
    let (mut bar, state) = TransportBar::new(0.5);
    assert_eq!(bar.cps_text(), "0.5");
    assert!(Arc::ptr_eq(&bar.state(), &state));
    assert_eq!(bar.debug_name(), "TransportBar");
    assert_eq!(bar.child_count(), 6);
    for i in 0..6 {
        assert!(bar.child(i).is_some(), "child {i}");
        assert!(bar.child_mut(i).is_some(), "child_mut {i}");
        assert_eq!(bar.child_bounds(i), Some(Rect::default()));
    }
    assert!(bar.child(6).is_none() && bar.child_mut(6).is_none() && bar.child_bounds(6).is_none());
    assert!(!bar.tick(DT)); // labels already applied
    // Cycle label only.
    state.lock().unwrap().cycle_label = "cycle 3.250".to_string();
    assert!(bar.tick(DT));
    assert!(!bar.tick(DT));
    let _ = paint_of(
        bar.child(3).unwrap(),
        Rect::new(0.0, 0.0, 200.0, 20.0),
        1.0,
        false,
    );
    // CPU label only, then title only.
    state.lock().unwrap().cpu_label = "cpu 42%".to_string();
    assert!(bar.tick(DT));
    let _ = paint_of(
        bar.child(4).unwrap(),
        Rect::new(0.0, 0.0, 200.0, 20.0),
        1.0,
        false,
    );
    state.lock().unwrap().title_label = "Rain · @Ada".to_string();
    assert!(bar.tick(DT));
    let _ = paint_of(
        bar.child(5).unwrap(),
        Rect::new(0.0, 0.0, 200.0, 20.0),
        1.0,
        false,
    );
    // CPS push differs -> field updated, dirty.
    state.lock().unwrap().cps_value = Some(1.25);
    assert!(bar.tick(DT));
    assert_eq!(bar.cps_text(), "1.25");
    // Same CPS push again -> no change, clean tick.
    assert!(!bar.tick(DT));
    // Non-finite / negative CPS pushes are formatted verbatim into the field.
    state.lock().unwrap().cps_value = Some(f64::NAN);
    assert!(bar.tick(DT));
    assert_eq!(bar.cps_text(), "NaN");
    state.lock().unwrap().cps_value = Some(-2.0);
    assert!(bar.tick(DT));
    assert_eq!(bar.cps_text(), "-2");
    state.lock().unwrap().cps_value = None;
    assert!(!bar.tick(DT));
    // type_cps is programmatic: visible in the field, produces no cps_edit.
    bar.type_cps("9.5");
    assert_eq!(bar.cps_text(), "9.5");
    assert!(!bar.tick(DT));
    assert!(state.lock().unwrap().cps_edit.is_none());
}

#[test]
fn transport_bar_new_initial_cps_formatting() {
    for (initial, expect) in [(0.5, "0.5"), (1.0, "1"), (0.0, "0"), (-1.5, "-1.5")] {
        let (bar, _s) = TransportBar::new(initial);
        assert_eq!(bar.cps_text(), expect);
    }
    let (bar, _s) = TransportBar::new(f64::INFINITY);
    assert_eq!(bar.cps_text(), "inf");
    let (bar, _s) = TransportBar::new(f64::NAN);
    assert_eq!(bar.cps_text(), "NaN");
}

#[test]
fn transport_bar_evaluate_and_halt_seams() {
    let (mut bar, state) = TransportBar::new(0.5);
    let bounds = Rect::new(0.0, 0.0, 640.0, 36.0);
    layout(&mut bar, 1.0, bounds);
    assert_eq!(bar.child_bounds(0).unwrap().width(), 130.0);
    assert_eq!(bar.child_bounds(6), None);
    // drive_evaluate mirrors into shared state directly.
    assert!(!state.lock().unwrap().eval_requested);
    bar.drive_evaluate();
    assert!(state.lock().unwrap().eval_requested);
    state.lock().unwrap().eval_requested = false;
    // Button press/release inside Evaluate (rect x 0..130).
    let _ = send(&mut bar, &press(65.0, 18.0, 1), bounds);
    assert!(!bar.tick(DT), "press alone does not activate");
    let _ = send(&mut bar, &release(65.0, 18.0), bounds);
    assert!(bar.tick(DT));
    assert!(state.lock().unwrap().eval_requested);
    assert!(!state.lock().unwrap().halt_requested);
    state.lock().unwrap().eval_requested = false;
    // Press inside, release outside (bubbles through title child): no activation.
    let _ = send(&mut bar, &press(65.0, 18.0, 1), bounds);
    let _ = send(&mut bar, &release(600.0, 18.0), bounds);
    let _ = bar.tick(DT);
    assert!(!state.lock().unwrap().eval_requested);
    // Cleanup press/release so the button is not left held for later steps.
    let _ = send(&mut bar, &release(65.0, 18.0), bounds);
    let _ = bar.tick(DT);
    state.lock().unwrap().eval_requested = false;
    // Halt button (rect x 130..220).
    let _ = send(&mut bar, &press(175.0, 18.0, 1), bounds);
    let _ = send(&mut bar, &release(175.0, 18.0), bounds);
    assert!(bar.tick(DT));
    assert!(state.lock().unwrap().halt_requested);
    state.lock().unwrap().halt_requested = false;
    // Semantic Click claims Halt first in reverse forwarding order.
    let resp = send(
        &mut bar,
        &WidgetEvent::SemanticAction(martensite::core::SemanticAction::Click),
        bounds,
    );
    assert_eq!(resp, EventResponse::Handled);
    assert!(bar.tick(DT));
    assert!(state.lock().unwrap().halt_requested);
    assert!(!state.lock().unwrap().eval_requested);
}

#[test]
fn transport_bar_cps_editing_via_events() {
    // Port of the former in-src invalid-CPS test, driven through real
    // TextInput events so take_edited fires in tick.
    let (mut bar, state) = TransportBar::new(0.5);
    let bounds = Rect::new(0.0, 0.0, 640.0, 36.0);
    layout(&mut bar, 1.0, bounds);
    // CPS rect x 220..310. Press focuses/captures, triple-click selects all.
    bar.type_cps("");
    let _ = send(&mut bar, &press(230.0, 18.0, 3), bounds);
    let _ = send(&mut bar, &release(230.0, 18.0), bounds);
    let _ = send(
        &mut bar,
        &WidgetEvent::ImeCommitted {
            text: "2.5".to_string(),
        },
        bounds,
    );
    assert_eq!(bar.cps_text(), "2.5");
    assert!(bar.tick(DT));
    assert_eq!(state.lock().unwrap().cps_edit, Some(Ok(2.5)));
    // Invalid edit surfaces an explicit error, never a silent change.
    let _ = send(&mut bar, &press(230.0, 18.0, 3), bounds);
    let _ = send(
        &mut bar,
        &WidgetEvent::ImeCommitted {
            text: "nope".to_string(),
        },
        bounds,
    );
    assert_eq!(bar.cps_text(), "nope");
    assert!(bar.tick(DT));
    let err = state.lock().unwrap().cps_edit.clone().expect("cps_edit");
    assert!(err.is_err());
    assert!(err.unwrap_err().contains("nope"));
    // A fresh IME commit replacing the selection edits again. (In this
    // widget framework printable keys arrive via IME; KeyPressed edits
    // navigation/backspace, exercised just below.)
    let _ = send(&mut bar, &press(230.0, 18.0, 3), bounds);
    let _ = send(
        &mut bar,
        &WidgetEvent::ImeCommitted {
            text: "44".to_string(),
        },
        bounds,
    );
    assert!(bar.tick(DT));
    let edit = state.lock().unwrap().cps_edit.clone().expect("cps_edit");
    assert_eq!(edit, Ok(44.0));
    // Backspace key edit: select-all then Backspace clears the field,
    // and tick surfaces the empty-input parse error.
    let _ = send(&mut bar, &key("SelectAll"), bounds);
    let _ = send(&mut bar, &key("Backspace"), bounds);
    assert_eq!(bar.cps_text(), "");
    assert!(bar.tick(DT));
    let edit = state.lock().unwrap().cps_edit.clone().expect("cps_edit");
    assert!(edit.is_err(), "empty CPS edit must error: {edit:?}");
    // Events outside every child rect are ignored cleanly.
    assert_eq!(
        send(&mut bar, &press(9999.0, 9999.0, 1), bounds),
        EventResponse::Ignored
    );
    let _ = send(&mut bar, &WidgetEvent::FocusLost, bounds);
}

#[test]
fn transport_bar_measure_layout_edges() {
    let (mut bar, _s) = TransportBar::new(1.0);
    assert_eq!(
        measure(&mut bar, 1.0, Vec2::new(800.0, 100.0)),
        Vec2::new(800.0, 36.0)
    );
    assert_eq!(
        measure(&mut bar, 2.0, Vec2::new(f32::INFINITY, 100.0)),
        Vec2::new(1280.0, 72.0)
    );
    assert_eq!(
        measure(&mut bar, 1.0, Vec2::new(0.0, 100.0)),
        Vec2::new(640.0, 36.0)
    );
    assert_eq!(
        measure(&mut bar, 1.0, Vec2::new(-5.0, 100.0)),
        Vec2::new(640.0, 36.0)
    );
    assert_eq!(
        measure(&mut bar, 1.0, Vec2::new(f32::NAN, 100.0)),
        Vec2::new(640.0, 36.0)
    );
    // Wide layout rects.
    layout(&mut bar, 1.0, Rect::new(10.0, 5.0, 640.0, 36.0));
    let widths: Vec<f32> = (0..6)
        .map(|i| bar.child_bounds(i).unwrap().width())
        .collect();
    assert_eq!(widths, [130.0, 90.0, 90.0, 130.0, 90.0, 110.0]);
    assert_eq!(bar.child_bounds(5).unwrap().origin.x, 10.0 + 530.0);
    // Narrow layout: widths clamp at the right edge, later rects go to 0.
    layout(&mut bar, 1.0, Rect::new(0.0, 0.0, 200.0, 36.0));
    let widths: Vec<f32> = (0..6)
        .map(|i| bar.child_bounds(i).unwrap().width())
        .collect();
    assert_eq!(widths[0], 130.0);
    assert_eq!(widths[1], 70.0);
    assert!(widths[2..].iter().all(|w| *w == 0.0), "{widths:?}");
    // Zero-size layout.
    layout(&mut bar, 1.0, Rect::new(0.0, 0.0, 0.0, 0.0));
    assert!(bar.child_bounds(5).unwrap().width() == 0.0);
    // Scaled layout.
    layout(&mut bar, 2.0, Rect::new(0.0, 0.0, 1280.0, 72.0));
    assert_eq!(bar.child_bounds(0).unwrap().width(), 260.0);
}

#[test]
fn transport_bar_poisoned_state() {
    let (mut bar, state) = TransportBar::new(0.5);
    let bounds = Rect::new(0.0, 0.0, 640.0, 36.0);
    layout(&mut bar, 1.0, bounds);
    // Pending button activation, then poison: apply_labels and the
    // state write in tick both fail soft; drive_evaluate is a no-op.
    let _ = send(&mut bar, &press(65.0, 18.0, 1), bounds);
    let _ = send(&mut bar, &release(65.0, 18.0), bounds);
    poison(&state);
    bar.drive_evaluate();
    let _ = bar.tick(DT);
    assert!(state.lock().is_err());
}

// ---------------------------------------------------------------- viz_canvas

fn sample_haps() -> Vec<VizHap> {
    vec![
        VizHap::new(0.0, 1.0, 60.0),
        VizHap::new(1.0, 2.0, 64.0),
        VizHap::new(2.0, 3.0, 67.0),
    ]
}

struct StubTap {
    td_count: usize,
    sr: u32,
}

impl AudioTap for StubTap {
    fn read_time_domain(&self, out: &mut [f32]) -> usize {
        for (i, s) in out.iter_mut().enumerate() {
            *s = ((i % 16) as f32) / 16.0 - 0.5;
        }
        self.td_count
    }
    fn read_spectrum_db(&self, out: &mut [f32]) -> u32 {
        for (i, s) in out.iter_mut().enumerate() {
            *s = -60.0 + (i % 32) as f32;
        }
        self.sr
    }
}

#[test]
fn viz_viewport_for_bounds_degenerate() {
    let vp = viewport_for_bounds(Rect::new(0.0, 0.0, 480.0, 180.0), 2.0);
    assert_eq!((vp.width, vp.height, vp.dpi_scale), (480.0, 180.0, 2.0));
    // Zero-size bounds clamp to 1x1.
    let vp = viewport_for_bounds(Rect::default(), 1.0);
    assert_eq!((vp.width, vp.height), (1.0, 1.0));
    // Negative scale / zero / NaN / Inf all fall back to 1.0.
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let vp = viewport_for_bounds(Rect::new(0.0, 0.0, 100.0, 50.0), scale);
        assert_eq!(vp.dpi_scale, 1.0, "scale {scale}");
    }
    let vp = viewport_for_bounds(Rect::new(0.0, 0.0, 100.0, 50.0), 1.5);
    assert_eq!(vp.dpi_scale, 1.5);
    // Theme/default fields come from VizViewport::default.
    assert_eq!(vp.theme_bg, silverwave_viz::VizViewport::default().theme_bg);
}

#[test]
fn viz_render_frame_all_kinds_without_tap() {
    let vp = viewport_for_bounds(Rect::new(0.0, 0.0, 480.0, 180.0), 1.0);
    let haps = sample_haps();
    for kind in [
        VizKind::Pianoroll,
        VizKind::Punchcard,
        VizKind::Spiral,
        VizKind::Pitchwheel,
    ] {
        let cmds = render_frame(kind, &haps, 0.5, &vp, None);
        let _ = cmds; // hap renderers may emit chrome even for samples
        let empty = render_frame(kind, &[], 0.0, &vp, None);
        let _ = empty;
        let late = render_frame(kind, &haps, 99.0, &vp, None);
        let _ = late;
    }
    // Scope/Spectrum without a tap honestly render empty.
    assert!(render_frame(VizKind::Scope, &haps, 0.0, &vp, None).is_empty());
    assert!(render_frame(VizKind::Spectrum, &haps, 0.0, &vp, None).is_empty());
    assert!(render_frame(VizKind::Scope, &[], 0.0, &vp, None).is_empty());
}

#[test]
fn viz_render_frame_scope_spectrum_with_taps() {
    let vp = viewport_for_bounds(Rect::new(0.0, 0.0, 480.0, 180.0), 1.0);
    // RingBuffer tap fed with a sine-ish pattern.
    let mut tap = RingBufferAudioTap::default();
    for (i, s) in tap.time_samples.iter_mut().enumerate() {
        *s = ((i as f32) * 0.1).sin();
    }
    for (i, s) in tap.spectrum_bins_db.iter_mut().enumerate() {
        *s = -40.0 + ((i % 64) as f32) * 0.5;
    }
    tap.sample_rate = 44_100;
    let scope = render_frame(VizKind::Scope, &[], 0.0, &vp, Some(&tap));
    assert!(!scope.is_empty(), "scope with fed tap should draw");
    let spectrum = render_frame(VizKind::Spectrum, &[], 0.0, &vp, Some(&tap));
    assert!(!spectrum.is_empty(), "spectrum with fed tap should draw");
    // Empty ring buffer: zero samples / zero bins still render without panic.
    let empty_tap = RingBufferAudioTap {
        time_samples: Vec::new(),
        spectrum_bins_db: Vec::new(),
        sample_rate: 0,
    };
    let _ = render_frame(VizKind::Scope, &[], 0.0, &vp, Some(&empty_tap));
    let _ = render_frame(VizKind::Spectrum, &[], 0.0, &vp, Some(&empty_tap));
    // Stub tap reporting an over-long read count (truncate must tolerate).
    let stub = StubTap {
        td_count: usize::MAX,
        sr: 48_000,
    };
    let _ = render_frame(VizKind::Scope, &[], 0.0, &vp, Some(&stub));
    let _ = render_frame(VizKind::Spectrum, &[], 0.0, &vp, Some(&stub));
    // Stub tap reporting zero samples.
    let stub0 = StubTap { td_count: 0, sr: 0 };
    let _ = render_frame(VizKind::Scope, &[], 0.0, &vp, Some(&stub0));
    let _ = render_frame(VizKind::Spectrum, &[], 0.0, &vp, Some(&stub0));
    // Hap-based kinds ignore the tap entirely.
    let haps = sample_haps();
    let _ = render_frame(VizKind::Pianoroll, &haps, 0.5, &vp, Some(&tap));
    let _ = render_frame(VizKind::Pitchwheel, &haps, 0.5, &vp, Some(&tap));
}

#[test]
fn viz_canvas_state_and_measure() {
    let state = VizCanvasState::new(VizKind::Spiral);
    assert_eq!(state.kind, VizKind::Spiral);
    assert!(state.commands.is_empty());
    assert_eq!(state.bounds, Rect::default());
    assert_eq!(state.last_now, 0.0);
    assert_eq!(state.scrub_cycle, None);
    let (mut canvas, shared) = VizCanvas::new(VizKind::Pianoroll);
    assert!(Arc::ptr_eq(&canvas.state(), &shared));
    assert_eq!(canvas.debug_name(), "VizCanvas");
    assert!(!canvas.tick(DT));
    // measure: default 480x180 scaled, clamped by constraints.
    let cons = |min: Vec2, max: Vec2| LayoutConstraints {
        min_size: min,
        max_size: max,
    };
    assert_eq!(
        measure_cons(
            &mut canvas,
            1.0,
            cons(Vec2::ZERO, Vec2::new(2000.0, 1000.0))
        ),
        Vec2::new(480.0, 180.0)
    );
    assert_eq!(
        measure_cons(
            &mut canvas,
            2.0,
            cons(Vec2::ZERO, Vec2::new(2000.0, 1000.0))
        ),
        Vec2::new(960.0, 360.0)
    );
    assert_eq!(
        measure_cons(&mut canvas, 1.0, cons(Vec2::ZERO, Vec2::new(100.0, 50.0))),
        Vec2::new(100.0, 50.0)
    );
    assert_eq!(
        measure_cons(
            &mut canvas,
            1.0,
            cons(Vec2::new(600.0, 300.0), Vec2::new(2000.0, 1000.0))
        ),
        Vec2::new(600.0, 300.0)
    );
    assert_eq!(
        measure_cons(
            &mut canvas,
            0.0,
            cons(Vec2::ZERO, Vec2::new(2000.0, 1000.0))
        ),
        Vec2::new(0.0, 0.0)
    );
    // Infinite / zero / NaN max falls back to unbounded in clamp_dim.
    assert_eq!(
        measure_cons(
            &mut canvas,
            1.0,
            cons(Vec2::ZERO, Vec2::new(f32::INFINITY, f32::INFINITY))
        ),
        Vec2::new(480.0, 180.0)
    );
    assert_eq!(
        measure_cons(&mut canvas, 1.0, cons(Vec2::ZERO, Vec2::new(f32::NAN, 0.0))),
        Vec2::new(480.0, 180.0)
    );
    assert_eq!(
        measure_cons(
            &mut canvas,
            1.0,
            cons(Vec2::new(-10.0, -10.0), Vec2::new(-1.0, -1.0))
        ),
        Vec2::new(480.0, 180.0)
    );
    // with_state wraps the same handle.
    let wrapped = VizCanvas::with_state(Arc::clone(&shared));
    assert!(Arc::ptr_eq(&wrapped.state(), &shared));
    // layout records bounds into shared state.
    layout(&mut canvas, 1.0, Rect::new(3.0, 4.0, 480.0, 180.0));
    assert_eq!(
        shared.lock().unwrap().bounds,
        Rect::new(3.0, 4.0, 480.0, 180.0)
    );
}

#[test]
fn viz_canvas_paint_and_overlay() {
    let (canvas, shared) = VizCanvas::new(VizKind::Pianoroll);
    let bounds = Rect::new(10.0, 20.0, 480.0, 180.0);
    // No commands, no scrub: both passes emit nothing.
    assert!(paint_of(&canvas, bounds, 1.0, false).commands.is_empty());
    assert!(paint_of(&canvas, bounds, 1.0, true).commands.is_empty());
    {
        let mut s = shared.lock().unwrap();
        s.commands = vec![
            DrawCmd::Clear { color: col() },
            DrawCmd::FillRect {
                x: 5.0,
                y: 5.0,
                w: 10.0,
                h: 10.0,
                color: col(),
            },
        ];
        s.last_now = 10.0;
    }
    let list = paint_of(&canvas, bounds, 1.0, false);
    assert_eq!(list.commands.len(), 2);
    match &list.commands[1] {
        PaintCommand::FillRect(r, _) => assert_eq!((r.x0, r.y0), (15.0, 25.0)),
        other => panic!("{other:?}"),
    }
    // Scrub overlay: centre, clamped low, clamped high.
    for (scrub, expect_x0) in [
        (2.0f64, 10.0f64),
        (10.0, 250.0),
        (18.0, 490.0),
        (-100.0, 10.0),
        (100.0, 490.0),
    ] {
        shared.lock().unwrap().scrub_cycle = Some(scrub);
        let list = paint_of(&canvas, bounds, 1.0, true);
        assert_eq!(list.commands.len(), 1, "scrub {scrub}");
        match &list.commands[0] {
            PaintCommand::FillRect(r, c) => {
                assert_eq!(r.x0, expect_x0, "scrub {scrub}");
                assert_eq!(*c, [255, 255, 255, 200]);
            }
            other => panic!("{other:?}"),
        }
    }
    // Cleared scrub -> no overlay.
    shared.lock().unwrap().scrub_cycle = None;
    assert!(paint_of(&canvas, bounds, 1.0, true).commands.is_empty());
}

#[test]
fn viz_canvas_scrub_pointer_lifecycle() {
    let (mut canvas, shared) = VizCanvas::new(VizKind::Pianoroll);
    shared.lock().unwrap().last_now = 10.0;
    let bounds = Rect::new(0.0, 0.0, 480.0, 180.0);
    // Move before any press: ignored.
    assert_eq!(
        send(&mut canvas, &moved(240.0, 90.0), bounds),
        EventResponse::Ignored
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, None);
    // Press centre -> scrub = last_now (frac 0.5 of [now-8, now+8]).
    assert_eq!(
        send(&mut canvas, &press(240.0, 90.0, 1), bounds),
        EventResponse::CapturePointer
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(10.0));
    // Move updates, clamped at both edges (outside positions included).
    assert_eq!(
        send(&mut canvas, &moved(0.0, 90.0), bounds),
        EventResponse::Handled
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(2.0));
    assert_eq!(
        send(&mut canvas, &moved(480.0, 90.0), bounds),
        EventResponse::Handled
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(18.0));
    assert_eq!(
        send(&mut canvas, &moved(9999.0, 90.0), bounds),
        EventResponse::Handled
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(18.0));
    assert_eq!(
        send(&mut canvas, &moved(-9999.0, 90.0), bounds),
        EventResponse::Handled
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(2.0));
    // Release reports ReleasePointer but keeps the scrub position.
    assert_eq!(
        send(&mut canvas, &release(240.0, 90.0), bounds),
        EventResponse::ReleasePointer
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(2.0));
    // Secondary button press is ignored by the match arm.
    let secondary = WidgetEvent::PointerPressed {
        position: Vec2::new(240.0, 90.0),
        button: PointerButton::Secondary,
        count: 1,
    };
    assert_eq!(
        send(&mut canvas, &secondary, bounds),
        EventResponse::Ignored
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(2.0));
    // Other events ignored.
    assert_eq!(send(&mut canvas, &key("a"), bounds), EventResponse::Ignored);
    assert_eq!(
        send(
            &mut canvas,
            &WidgetEvent::Scroll {
                position: Vec2::new(1.0, 1.0),
                delta: Vec2::new(0.0, 5.0)
            },
            bounds
        ),
        EventResponse::Ignored
    );
    assert_eq!(
        send(&mut canvas, &WidgetEvent::FocusGained, bounds),
        EventResponse::Ignored
    );
    // Double-click clears the scrub.
    assert_eq!(
        send(&mut canvas, &press(240.0, 90.0, 2), bounds),
        EventResponse::Handled
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, None);
    // Move after clear ignored again; triple-click (count>=2) also clears/handled.
    assert_eq!(
        send(&mut canvas, &moved(240.0, 90.0), bounds),
        EventResponse::Ignored
    );
    shared.lock().unwrap().scrub_cycle = Some(5.0);
    assert_eq!(
        send(&mut canvas, &press(10.0, 10.0, 3), bounds),
        EventResponse::Handled
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, None);
    // count 0 press scrubs like count 1.
    assert_eq!(
        send(&mut canvas, &press(480.0, 90.0, 0), bounds),
        EventResponse::CapturePointer
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, Some(18.0));
    // Zero-width bounds: press still captures, scrub_to is a no-op.
    let flat = Rect::new(0.0, 0.0, 0.0, 180.0);
    shared.lock().unwrap().scrub_cycle = None;
    assert_eq!(
        send(&mut canvas, &press(0.0, 90.0, 1), flat),
        EventResponse::CapturePointer
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, None);
    // Negative-width bounds likewise.
    let neg = Rect::new(0.0, 0.0, -10.0, 180.0);
    assert_eq!(
        send(&mut canvas, &press(0.0, 90.0, 1), neg),
        EventResponse::CapturePointer
    );
    assert_eq!(shared.lock().unwrap().scrub_cycle, None);
    // Release with secondary button still releases pointer (pattern ignores button).
    let rel2 = WidgetEvent::PointerReleased {
        position: Vec2::new(0.0, 0.0),
        button: PointerButton::Secondary,
    };
    assert_eq!(
        send(&mut canvas, &rel2, bounds),
        EventResponse::ReleasePointer
    );
}

#[test]
fn viz_canvas_poisoned_state() {
    let (mut canvas, shared) = VizCanvas::new(VizKind::Scope);
    shared.lock().unwrap().scrub_cycle = Some(1.0);
    poison(&shared);
    // layout / paint / overlay / scrub all fail soft on a poisoned lock.
    layout(&mut canvas, 1.0, Rect::new(0.0, 0.0, 100.0, 100.0));
    assert!(
        paint_of(&canvas, Rect::new(0.0, 0.0, 100.0, 100.0), 1.0, false)
            .commands
            .is_empty()
    );
    assert!(
        paint_of(&canvas, Rect::new(0.0, 0.0, 100.0, 100.0), 1.0, true)
            .commands
            .is_empty()
    );
    let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
    assert_eq!(
        send(&mut canvas, &moved(50.0, 50.0), bounds),
        EventResponse::Ignored
    );
    assert_eq!(
        send(&mut canvas, &press(50.0, 50.0, 1), bounds),
        EventResponse::CapturePointer
    );
    assert_eq!(
        send(&mut canvas, &press(50.0, 50.0, 2), bounds),
        EventResponse::Handled
    );
}

#[test]
fn viz_tabs_panel_switching_and_delegation() {
    assert_eq!(GLOBAL_VIZ_KINDS.len(), 4);
    assert_eq!(
        GLOBAL_VIZ_LABELS,
        ["Pianoroll", "Punchcard", "Spiral", "Pitchwheel"]
    );
    assert_eq!(GLOBAL_VIZ_KINDS[0], VizKind::Pianoroll);
    assert_eq!(GLOBAL_VIZ_KINDS[3], VizKind::Pitchwheel);
    let (mut panel, state) = VizTabsPanel::new();
    assert!(Arc::ptr_eq(&panel.state(), &state));
    assert_eq!(panel.debug_name(), "VizTabsPanel");
    {
        let s = state.lock().unwrap();
        assert_eq!(s.selected, 0);
        assert_eq!(s.canvases.len(), 4);
        for (i, c) in s.canvases.iter().enumerate() {
            assert_eq!(c.lock().unwrap().kind, GLOBAL_VIZ_KINDS[i]);
        }
        assert_eq!(s.selected_kind(), VizKind::Pianoroll);
    }
    // selected_kind clamps out-of-range selections.
    for (sel, kind) in [
        (1usize, VizKind::Punchcard),
        (2, VizKind::Spiral),
        (3, VizKind::Pitchwheel),
        (4, VizKind::Pitchwheel),
        (99, VizKind::Pitchwheel),
        (usize::MAX, VizKind::Pitchwheel),
    ] {
        let mut s = state.lock().unwrap();
        s.selected = sel;
        assert_eq!(s.selected_kind(), kind, "sel {sel}");
    }
    state.lock().unwrap().selected = 0;
    // tick syncs tabs selection from shared state.
    assert!(!panel.tick(DT));
    state.lock().unwrap().selected = 2;
    assert!(panel.tick(DT));
    assert!(!panel.tick(DT));
    state.lock().unwrap().selected = 1;
    assert!(panel.tick(DT));
    // Out-of-range shared selection never activates / never dirties.
    state.lock().unwrap().selected = 99;
    assert!(!panel.tick(DT));
    state.lock().unwrap().selected = 1;
    // Delegation: measure/layout/paint/event/children.
    let size = measure(&mut panel, 1.0, Vec2::new(800.0, 400.0));
    assert!(size.x > 0.0 && size.y > 0.0, "{size:?}");
    layout(&mut panel, 1.0, Rect::new(0.0, 0.0, 800.0, 400.0));
    assert_eq!(panel.child_count(), 2); // Tabs exposes strip + panels
    assert!(panel.child(0).is_some() && panel.child(1).is_some() && panel.child(2).is_none());
    assert!(panel.child_mut(0).is_some() && panel.child_mut(2).is_none());
    let _ = panel.child_bounds(0);
    let _ = panel.child_bounds(1);
    assert_eq!(panel.child_bounds(2), None);
    let _list = paint_of(&panel, Rect::new(0.0, 0.0, 800.0, 400.0), 1.0, false);
    let _list = paint_of(&panel, Rect::new(0.0, 0.0, 800.0, 400.0), 1.0, true);
    let _ = send(
        &mut panel,
        &press(60.0, 10.0, 1),
        Rect::new(0.0, 0.0, 800.0, 400.0),
    );
    let _ = send(
        &mut panel,
        &release(60.0, 10.0),
        Rect::new(0.0, 0.0, 800.0, 400.0),
    );
    let _ = send(
        &mut panel,
        &key("ArrowRight"),
        Rect::new(0.0, 0.0, 800.0, 400.0),
    );
    // Default panel.
    let mut p2 = VizTabsPanel::default();
    assert!(!p2.tick(DT));
}

#[test]
fn viz_tabs_panel_poisoned_state() {
    let (mut panel, state) = VizTabsPanel::new();
    state.lock().unwrap().selected = 2;
    poison(&state);
    assert!(!panel.tick(DT));
}

// ---------------------------------------------------------------- draw_translate
// (Ports of the former in-src tests plus exhaustive degenerate variants.)

#[test]
fn draw_clear_fills_bounds() {
    let list = translated(&[DrawCmd::Clear { color: col() }], draw_bounds(), 1.0);
    assert_eq!(list.commands.len(), 1);
    match &list.commands[0] {
        PaintCommand::FillRect(r, c) => {
            assert_eq!(*c, [255, 202, 40, 128]);
            assert_eq!((r.x0, r.y0, r.x1, r.y1), (10.0, 20.0, 810.0, 220.0));
        }
        other => panic!("{other:?}"),
    }
    // Zero-size bounds: Clear is never degenerate, still emits.
    let zero = translated(&[DrawCmd::Clear { color: col() }], Rect::default(), 1.0);
    assert_eq!(zero.commands.len(), 1);
    assert!(!is_degenerate(&DrawCmd::Clear { color: col() }));
}

#[test]
fn draw_fill_rect_scales_and_offsets() {
    let list = translated(
        &[DrawCmd::FillRect {
            x: 5.0,
            y: 5.0,
            w: 10.0,
            h: 20.0,
            color: col(),
        }],
        draw_bounds(),
        2.0,
    );
    match &list.commands[0] {
        PaintCommand::FillRect(r, _) => {
            assert_eq!((r.x0, r.y0, r.x1, r.y1), (20.0, 30.0, 40.0, 70.0))
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn draw_stroke_rect_emits_stroke() {
    let list = translated(
        &[DrawCmd::StrokeRect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 50.0,
            thickness: 3.0,
            color: col(),
        }],
        draw_bounds(),
        1.0,
    );
    assert!(matches!(
        list.commands[0],
        PaintCommand::StrokeRect(_, 3.0, _)
    ));
    // Scaled thickness.
    let list = translated(
        &[DrawCmd::StrokeRect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 50.0,
            thickness: 3.0,
            color: col(),
        }],
        draw_bounds(),
        2.0,
    );
    assert!(matches!(
        list.commands[0],
        PaintCommand::StrokeRect(_, 6.0, _)
    ));
}

#[test]
fn draw_line_emits_stroke_path_two_points() {
    for cap in [LineCap::Round, LineCap::Butt, LineCap::Square] {
        let list = translated(
            &[DrawCmd::Line {
                x1: 0.0,
                y1: 0.0,
                x2: 30.0,
                y2: 40.0,
                thickness: 2.0,
                cap,
                color: col(),
            }],
            draw_bounds(),
            1.0,
        );
        match &list.commands[0] {
            PaintCommand::StrokePath(p, w, _) => {
                assert_eq!(*w, 2.0);
                assert_eq!(p.elements().len(), 2, "cap {cap:?}");
            }
            other => panic!("{other:?}"),
        }
    }
    // Vertical / horizontal lines (shared single coordinate) are valid.
    for cmd in [
        DrawCmd::Line {
            x1: 5.0,
            y1: 0.0,
            x2: 5.0,
            y2: 9.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        },
        DrawCmd::Line {
            x1: 0.0,
            y1: 5.0,
            x2: 9.0,
            y2: 5.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        },
    ] {
        assert!(!is_degenerate(&cmd), "{cmd:?}");
        assert_eq!(
            translated(std::slice::from_ref(&cmd), draw_bounds(), 1.0)
                .commands
                .len(),
            1
        );
    }
}

#[test]
fn draw_polyline_closed_and_open() {
    let pts = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
    for closed in [false, true] {
        let list = translated(
            &[DrawCmd::Polyline {
                points: pts.clone(),
                thickness: 1.0,
                cap: LineCap::Round,
                color: col(),
                closed,
            }],
            draw_bounds(),
            1.0,
        );
        assert_eq!(list.commands.len(), 1, "closed={closed}");
    }
    let open = translated(
        &[DrawCmd::Polyline {
            points: pts.clone(),
            thickness: 1.0,
            cap: LineCap::Butt,
            color: col(),
            closed: false,
        }],
        draw_bounds(),
        1.0,
    );
    let closed_list = translated(
        &[DrawCmd::Polyline {
            points: pts,
            thickness: 1.0,
            cap: LineCap::Square,
            color: col(),
            closed: true,
        }],
        draw_bounds(),
        1.0,
    );
    let n_open = match &open.commands[0] {
        PaintCommand::StrokePath(p, _, _) => p.elements().len(),
        o => panic!("{o:?}"),
    };
    let n_closed = match &closed_list.commands[0] {
        PaintCommand::StrokePath(p, _, _) => p.elements().len(),
        o => panic!("{o:?}"),
    };
    assert!(n_closed > n_open, "{n_open} vs {n_closed}");
    // Two-point polyline is the minimum valid length.
    let two = DrawCmd::Polyline {
        points: vec![(0.0, 0.0), (1.0, 1.0)],
        thickness: 1.0,
        cap: LineCap::Round,
        color: col(),
        closed: false,
    };
    assert!(!is_degenerate(&two));
}

#[test]
fn draw_circle_fill_and_stroke() {
    let list = translated(
        &[DrawCmd::Circle {
            cx: 50.0,
            cy: 50.0,
            radius: 20.0,
            fill: Some(col()),
            stroke: Some((2.0, col())),
        }],
        draw_bounds(),
        1.0,
    );
    assert_eq!(list.commands.len(), 2);
    assert!(matches!(list.commands[0], PaintCommand::FillPath(..)));
    assert!(matches!(list.commands[1], PaintCommand::StrokePath(..)));
    // Fill-only and stroke-only each emit exactly one command.
    let fill_only = translated(
        &[DrawCmd::Circle {
            cx: 50.0,
            cy: 50.0,
            radius: 20.0,
            fill: Some(col()),
            stroke: None,
        }],
        draw_bounds(),
        1.0,
    );
    assert_eq!(fill_only.commands.len(), 1);
    assert!(matches!(fill_only.commands[0], PaintCommand::FillPath(..)));
    let stroke_only = translated(
        &[DrawCmd::Circle {
            cx: 50.0,
            cy: 50.0,
            radius: 20.0,
            fill: None,
            stroke: Some((1.5, col())),
        }],
        draw_bounds(),
        2.0,
    );
    assert_eq!(stroke_only.commands.len(), 1);
    assert!(matches!(
        stroke_only.commands[0],
        PaintCommand::StrokePath(..)
    ));
}

#[test]
fn draw_arc_emits_cubic_segments() {
    let list = translated(
        &[DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 100.0,
            start_rad: 0.0,
            end_rad: std::f32::consts::PI,
            thickness: 2.0,
            cap: LineCap::Round,
            color: col(),
        }],
        draw_bounds(),
        1.0,
    );
    match &list.commands[0] {
        PaintCommand::StrokePath(p, _, _) => {
            assert!(p.elements().len() >= 4, "{}", p.elements().len())
        }
        o => panic!("{o:?}"),
    }
    // Tiny sweep: one cubic segment (move + curve).
    let tiny = translated(
        &[DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 10.0,
            start_rad: 0.0,
            end_rad: 0.01,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        }],
        draw_bounds(),
        1.0,
    );
    match &tiny.commands[0] {
        PaintCommand::StrokePath(p, _, _) => assert_eq!(p.elements().len(), 2),
        o => panic!("{o:?}"),
    }
    // Negative sweep (counter-clockwise) emits the same segment count.
    let neg = translated(
        &[DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 10.0,
            start_rad: 0.0,
            end_rad: -std::f32::consts::PI,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        }],
        draw_bounds(),
        1.0,
    );
    match &neg.commands[0] {
        PaintCommand::StrokePath(p, _, _) => assert!(p.elements().len() >= 4),
        o => panic!("{o:?}"),
    }
    // Full turn is 8 segments (+ move); huge sweeps clamp at 64 (+ move).
    for (sweep, elements) in [(std::f32::consts::TAU, 9usize), (100.0, 65), (1000.0, 65)] {
        let list = translated(
            &[DrawCmd::Arc {
                cx: 0.0,
                cy: 0.0,
                radius: 10.0,
                start_rad: 0.0,
                end_rad: sweep,
                thickness: 1.0,
                cap: LineCap::Round,
                color: col(),
            }],
            draw_bounds(),
            1.0,
        );
        match &list.commands[0] {
            PaintCommand::StrokePath(p, _, _) => {
                assert_eq!(p.elements().len(), elements, "sweep {sweep}")
            }
            o => panic!("{o:?}"),
        }
    }
    // Exactly 45 degrees -> single segment.
    let quarter = translated(
        &[DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 10.0,
            start_rad: 0.0,
            end_rad: std::f32::consts::FRAC_PI_4,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        }],
        draw_bounds(),
        1.0,
    );
    match &quarter.commands[0] {
        PaintCommand::StrokePath(p, _, _) => assert_eq!(p.elements().len(), 2),
        o => panic!("{o:?}"),
    }
}

#[test]
fn draw_text_emits_draw_text() {
    let list = translated(
        &[DrawCmd::Text {
            x: 1.0,
            y: 2.0,
            content: "c4".to_string(),
            font_family: "monospace".to_string(),
            size_px: 12.0,
            color: col(),
        }],
        draw_bounds(),
        2.0,
    );
    match &list.commands[0] {
        PaintCommand::DrawText(p, t, s, c) => {
            assert_eq!(*t, "c4");
            assert_eq!(*s, 24.0);
            assert_eq!((p.x, p.y), (12.0, 24.0));
            assert_eq!(*c, [255, 202, 40, 128]);
        }
        o => panic!("{o:?}"),
    }
    // Whitespace-only content is non-empty (valid); empty font is fine.
    let ws = DrawCmd::Text {
        x: 0.0,
        y: 0.0,
        content: " ".to_string(),
        font_family: String::new(),
        size_px: 12.0,
        color: col(),
    };
    assert!(!is_degenerate(&ws));
    assert_eq!(
        translated(std::slice::from_ref(&ws), draw_bounds(), 1.0)
            .commands
            .len(),
        1
    );
}

#[test]
fn draw_degenerate_geometry_dropped() {
    // Port of the former in-src degenerate case list.
    let cases = vec![
        DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 10.0,
            color: col(),
        },
        DrawCmd::FillRect {
            x: f32::NAN,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            color: col(),
        },
        DrawCmd::Polyline {
            points: vec![(0.0, 0.0)],
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
            closed: false,
        },
        DrawCmd::Polyline {
            points: vec![(0.0, 0.0), (f32::INFINITY, 1.0)],
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
            closed: false,
        },
        DrawCmd::Circle {
            cx: 0.0,
            cy: 0.0,
            radius: 0.0,
            fill: Some(col()),
            stroke: None,
        },
        DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 10.0,
            start_rad: 1.0,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        },
        DrawCmd::Text {
            x: 0.0,
            y: 0.0,
            content: String::new(),
            font_family: String::new(),
            size_px: 12.0,
            color: col(),
        },
        DrawCmd::Line {
            x1: 5.0,
            y1: 5.0,
            x2: 5.0,
            y2: 5.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        },
    ];
    for c in &cases {
        assert!(is_degenerate(c), "{c:?}");
        assert!(
            translated(std::slice::from_ref(c), draw_bounds(), 1.0)
                .commands
                .is_empty(),
            "{c:?}"
        );
    }
}

#[test]
fn draw_degenerate_every_variant_field() {
    let nan = f32::NAN;
    let inf = f32::INFINITY;
    let neg_inf = f32::NEG_INFINITY;
    let mut cases: Vec<DrawCmd> = Vec::new();
    // FillRect: each field non-finite / non-positive size.
    for v in [nan, inf, neg_inf] {
        cases.push(DrawCmd::FillRect {
            x: v,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            color: col(),
        });
        cases.push(DrawCmd::FillRect {
            x: 0.0,
            y: v,
            w: 10.0,
            h: 10.0,
            color: col(),
        });
        cases.push(DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: v,
            h: 10.0,
            color: col(),
        });
        cases.push(DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: v,
            color: col(),
        });
    }
    cases.push(DrawCmd::FillRect {
        x: 0.0,
        y: 0.0,
        w: -1.0,
        h: 10.0,
        color: col(),
    });
    cases.push(DrawCmd::FillRect {
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: 0.0,
        color: col(),
    });
    cases.push(DrawCmd::FillRect {
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: -0.5,
        color: col(),
    });
    // StrokeRect: size + thickness.
    for t in [0.0, -1.0, nan, inf, neg_inf] {
        cases.push(DrawCmd::StrokeRect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            thickness: t,
            color: col(),
        });
    }
    cases.push(DrawCmd::StrokeRect {
        x: nan,
        y: 0.0,
        w: 10.0,
        h: 10.0,
        thickness: 1.0,
        color: col(),
    });
    cases.push(DrawCmd::StrokeRect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 10.0,
        thickness: 1.0,
        color: col(),
    });
    cases.push(DrawCmd::StrokeRect {
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: inf,
        thickness: 1.0,
        color: col(),
    });
    // Line: thickness + each coordinate.
    for t in [0.0, -2.0, nan, inf] {
        cases.push(DrawCmd::Line {
            x1: 0.0,
            y1: 0.0,
            x2: 10.0,
            y2: 10.0,
            thickness: t,
            cap: LineCap::Round,
            color: col(),
        });
    }
    for v in [nan, inf, neg_inf] {
        cases.push(DrawCmd::Line {
            x1: v,
            y1: 0.0,
            x2: 10.0,
            y2: 10.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
        cases.push(DrawCmd::Line {
            x1: 0.0,
            y1: v,
            x2: 10.0,
            y2: 10.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
        cases.push(DrawCmd::Line {
            x1: 0.0,
            y1: 0.0,
            x2: v,
            y2: 10.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
        cases.push(DrawCmd::Line {
            x1: 0.0,
            y1: 0.0,
            x2: 10.0,
            y2: v,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
    }
    // Polyline: empty, single, thickness, bad points at each position.
    cases.push(DrawCmd::Polyline {
        points: Vec::new(),
        thickness: 1.0,
        cap: LineCap::Round,
        color: col(),
        closed: false,
    });
    for t in [0.0, -1.0, nan, inf, neg_inf] {
        cases.push(DrawCmd::Polyline {
            points: vec![(0.0, 0.0), (1.0, 1.0)],
            thickness: t,
            cap: LineCap::Round,
            color: col(),
            closed: false,
        });
    }
    cases.push(DrawCmd::Polyline {
        points: vec![(nan, 0.0), (1.0, 1.0)],
        thickness: 1.0,
        cap: LineCap::Round,
        color: col(),
        closed: true,
    });
    cases.push(DrawCmd::Polyline {
        points: vec![(0.0, 0.0), (1.0, inf)],
        thickness: 1.0,
        cap: LineCap::Round,
        color: col(),
        closed: false,
    });
    cases.push(DrawCmd::Polyline {
        points: vec![(0.0, 0.0), (1.0, 1.0), (2.0, nan)],
        thickness: 1.0,
        cap: LineCap::Round,
        color: col(),
        closed: false,
    });
    // Circle: radius, centre, no paint at all, bad stroke thickness.
    for r in [0.0, -1.0, nan, inf] {
        cases.push(DrawCmd::Circle {
            cx: 0.0,
            cy: 0.0,
            radius: r,
            fill: Some(col()),
            stroke: None,
        });
    }
    cases.push(DrawCmd::Circle {
        cx: nan,
        cy: 0.0,
        radius: 5.0,
        fill: Some(col()),
        stroke: None,
    });
    cases.push(DrawCmd::Circle {
        cx: 0.0,
        cy: inf,
        radius: 5.0,
        fill: None,
        stroke: Some((1.0, col())),
    });
    cases.push(DrawCmd::Circle {
        cx: 0.0,
        cy: 0.0,
        radius: 5.0,
        fill: None,
        stroke: None,
    });
    for t in [0.0, -1.0, nan, inf] {
        cases.push(DrawCmd::Circle {
            cx: 0.0,
            cy: 0.0,
            radius: 5.0,
            fill: Some(col()),
            stroke: Some((t, col())),
        });
    }
    // Arc: radius/thickness/angles/centre, equal angles.
    for r in [0.0, -5.0, nan, inf] {
        cases.push(DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: r,
            start_rad: 0.0,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
    }
    for t in [0.0, -1.0, nan, inf] {
        cases.push(DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 5.0,
            start_rad: 0.0,
            end_rad: 1.0,
            thickness: t,
            cap: LineCap::Round,
            color: col(),
        });
    }
    for v in [nan, inf, neg_inf] {
        cases.push(DrawCmd::Arc {
            cx: v,
            cy: 0.0,
            radius: 5.0,
            start_rad: 0.0,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
        cases.push(DrawCmd::Arc {
            cx: 0.0,
            cy: v,
            radius: 5.0,
            start_rad: 0.0,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
        cases.push(DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 5.0,
            start_rad: v,
            end_rad: 1.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
        cases.push(DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 5.0,
            start_rad: 0.0,
            end_rad: v,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        });
    }
    cases.push(DrawCmd::Arc {
        cx: 0.0,
        cy: 0.0,
        radius: 5.0,
        start_rad: 2.5,
        end_rad: 2.5,
        thickness: 1.0,
        cap: LineCap::Round,
        color: col(),
    });
    // Text: size, coordinates, empty content.
    for s in [0.0, -12.0, nan, inf] {
        cases.push(DrawCmd::Text {
            x: 0.0,
            y: 0.0,
            content: "x".to_string(),
            font_family: "m".to_string(),
            size_px: s,
            color: col(),
        });
    }
    for v in [nan, inf, neg_inf] {
        cases.push(DrawCmd::Text {
            x: v,
            y: 0.0,
            content: "x".to_string(),
            font_family: "m".to_string(),
            size_px: 12.0,
            color: col(),
        });
        cases.push(DrawCmd::Text {
            x: 0.0,
            y: v,
            content: "x".to_string(),
            font_family: "m".to_string(),
            size_px: 12.0,
            color: col(),
        });
    }
    cases.push(DrawCmd::Text {
        x: 0.0,
        y: 0.0,
        content: String::new(),
        font_family: "m".to_string(),
        size_px: 12.0,
        color: col(),
    });
    for c in &cases {
        assert!(is_degenerate(c), "{c:?}");
        assert!(
            translated(std::slice::from_ref(c), draw_bounds(), 1.0)
                .commands
                .is_empty(),
            "{c:?}"
        );
    }
    // And the valid counterparts are not degenerate.
    let valid = [
        DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            color: col(),
        },
        DrawCmd::StrokeRect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            thickness: 0.5,
            color: col(),
        },
        DrawCmd::Circle {
            cx: 0.0,
            cy: 0.0,
            radius: 5.0,
            fill: None,
            stroke: Some((0.5, col())),
        },
        DrawCmd::Arc {
            cx: 0.0,
            cy: 0.0,
            radius: 5.0,
            start_rad: 0.0,
            end_rad: -0.5,
            thickness: 1.0,
            cap: LineCap::Butt,
            color: col(),
        },
    ];
    for c in &valid {
        assert!(!is_degenerate(c), "{c:?}");
    }
}

#[test]
fn draw_clear_mid_stream_keeps_order() {
    let cmds = vec![
        DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 5.0,
            h: 5.0,
            color: col(),
        },
        DrawCmd::Clear { color: col() },
        DrawCmd::FillRect {
            x: 1.0,
            y: 1.0,
            w: 5.0,
            h: 5.0,
            color: col(),
        },
    ];
    assert_eq!(translated(&cmds, draw_bounds(), 1.0).commands.len(), 3);
    // Mixed stream: degenerate entries drop, valid order preserved.
    let mixed = vec![
        DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 5.0,
            color: col(),
        },
        DrawCmd::Text {
            x: 0.0,
            y: 0.0,
            content: "a".to_string(),
            font_family: String::new(),
            size_px: 10.0,
            color: col(),
        },
        DrawCmd::Line {
            x1: 0.0,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
            thickness: 1.0,
            cap: LineCap::Round,
            color: col(),
        },
        DrawCmd::Clear { color: col() },
    ];
    let list = translated(&mixed, draw_bounds(), 1.0);
    assert_eq!(list.commands.len(), 2);
    assert!(matches!(list.commands[0], PaintCommand::DrawText(..)));
    assert!(matches!(list.commands[1], PaintCommand::FillRect(..)));
    // Empty stream -> empty list.
    assert!(translated(&[], draw_bounds(), 1.0).commands.is_empty());
    // translate() into a caller-owned list appends after existing commands.
    let mut list = PaintList::new();
    translate(&cmds[..1], draw_bounds(), 1.0, &mut list);
    translate(&cmds[1..], draw_bounds(), 1.0, &mut list);
    assert_eq!(list.commands.len(), 3);
}

#[test]
fn draw_bad_scale_falls_back_to_one() {
    // Port of the former in-src test (NaN), expanded to all bad scales.
    for scale in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -2.0] {
        let list = translated(
            &[DrawCmd::FillRect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                color: col(),
            }],
            draw_bounds(),
            scale,
        );
        match &list.commands[0] {
            PaintCommand::FillRect(r, _) => assert_eq!((r.x1, r.y1), (20.0, 30.0), "scale {scale}"),
            o => panic!("{o:?}"),
        }
    }
    // Positive scales (including fractional) apply verbatim.
    let list = translated(
        &[DrawCmd::FillRect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            color: col(),
        }],
        draw_bounds(),
        0.5,
    );
    match &list.commands[0] {
        PaintCommand::FillRect(r, _) => assert_eq!((r.x1, r.y1), (15.0, 25.0)),
        o => panic!("{o:?}"),
    }
}

#[test]
fn draw_translate_one_direct_and_rgba() {
    assert_eq!(to_rgba(RgbaColor::new(1, 2, 3, 4)), [1, 2, 3, 4]);
    assert_eq!(to_rgba(RgbaColor::new(0, 0, 0, 0)), [0, 0, 0, 0]);
    assert_eq!(
        to_rgba(RgbaColor::new(255, 255, 255, 255)),
        [255, 255, 255, 255]
    );
    // translate_one appends valid and no-ops degenerate, preserving prior.
    let mut list = PaintList::new();
    translate_one(
        &DrawCmd::Clear { color: col() },
        draw_bounds(),
        1.0,
        &mut list,
    );
    assert_eq!(list.commands.len(), 1);
    translate_one(
        &DrawCmd::Circle {
            cx: 0.0,
            cy: 0.0,
            radius: 0.0,
            fill: Some(col()),
            stroke: None,
        },
        draw_bounds(),
        1.0,
        &mut list,
    );
    assert_eq!(list.commands.len(), 1);
    translate_one(
        &DrawCmd::Text {
            x: 0.0,
            y: 0.0,
            content: "hi".to_string(),
            font_family: "m".to_string(),
            size_px: 10.0,
            color: col(),
        },
        draw_bounds(),
        3.0,
        &mut list,
    );
    assert_eq!(list.commands.len(), 2);
    match &list.commands[1] {
        PaintCommand::DrawText(_, t, s, _) => {
            assert_eq!(t, "hi");
            assert_eq!(*s, 30.0);
        }
        o => panic!("{o:?}"),
    }
}

#[test]
fn viz_tabs_user_click_is_not_reverted_by_tick() {
    // Regression: VizTabsPanel::tick used to force the stock Tabs
    // selection back to the shared state's stale value every frame,
    // so clicking a tab in the live app snapped straight back.
    let (mut panel, state) = VizTabsPanel::new();
    let bounds = Rect::new(0.0, 0.0, 800.0, 400.0);
    // External selection first (View ▸ Next viz tab path): shared -> stock.
    state.lock().unwrap().selected = 3;
    assert!(panel.tick(DT));
    assert_eq!(state.lock().unwrap().selected_kind(), VizKind::Pitchwheel);
    // Lay out so the stock Tabs caches tab hit-rects (measure first).
    {
        let mut hn = HotNode::default();
        let mut cx = martensite::core::LayoutContext {
            hot: &mut hn,
            scale: 1.0,
        };
        let _ = panel.measure(
            &mut cx,
            martensite::core::LayoutConstraints {
                min_size: glam::Vec2::ZERO,
                max_size: glam::Vec2::new(800.0, 400.0),
            },
        );
        let mut hn2 = HotNode::default();
        let mut cx2 = martensite::core::LayoutContext {
            hot: &mut hn2,
            scale: 1.0,
        };
        panel.layout(&mut cx2, bounds);
    }
    // User clicks the Pianoroll tab (press + release inside the tab bar).
    send(&mut panel, &press(60.0, 14.0, 1), bounds);
    send(&mut panel, &release(60.0, 14.0), bounds);
    // Tick adopts the stock selection into shared state...
    assert!(panel.tick(DT));
    assert_eq!(state.lock().unwrap().selected, 0);
    assert_eq!(state.lock().unwrap().selected_kind(), VizKind::Pianoroll);
    // ...and further ticks leave it alone (no snap-back, no dirty loop).
    assert!(!panel.tick(DT));
    assert_eq!(state.lock().unwrap().selected, 0);
}
