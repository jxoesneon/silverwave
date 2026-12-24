//! Paint-audit gate (M6): the full shell must audit with zero
//! `Warning`-severity findings in both themes at scales 1.0 and 1.5
//! (fresh fixture, exactly like `headless.rs`), plus the triggered
//! states that carry the historical live-run warnings — evaluated
//! editor highlights/flash, diagnostic squiggle, menu hover pill,
//! open menu popup, export panel, and slider rows. Mirrors the
//! `industrial_dashboard` `dump_zone_lints` pattern: build, settle
//! (tick + re-layout like the host frame loop), `build_paint_list`,
//! then `audit_paint_list` at the same scale used for painting.
//! `Info` findings never gate; all findings print on failure.

use glam::Vec2;
use martensite::access::paint_audit::{LintSeverity, PaintAuditConfig, audit_paint_list};
use martensite::core::{
    HotNode, LayoutConstraints, LayoutContext, NodeFlags, PaintList, PointerButton, Rect,
    WidgetArena, WidgetEvent,
};
use martensite::text_paint::shared_painter;
use silverwave_desktop::InProcessBackend;
use silverwave_desktop::editor::{EditorCommand, EditorShared};
use silverwave_desktop::shell::{SilverWaveShell, menu_paths, silverwave_theme};
use std::sync::{Arc, Mutex, atomic::AtomicBool};
use std::time::Duration;

struct Fx {
    arena: WidgetArena,
    root: martensite::core::WidgetId,
    editor: Arc<Mutex<EditorShared>>,
    menu: Arc<Mutex<Vec<martensite::widgets::MenuPath>>>,
    scale: f32,
    dark: bool,
}

/// Re-runs measure+layout at the fixture size (the host re-lays-out
/// every frame; the arena itself has no layout pass).
fn relayout(fx: &mut Fx) {
    let w = 1280.0 * fx.scale;
    let h = 800.0 * fx.scale;
    let widget = &mut fx.arena.get_cold_mut(fx.root).expect("root cold").widget;
    let mut hn = HotNode::default();
    let mut cx = LayoutContext {
        hot: &mut hn,
        scale: fx.scale,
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
        scale: fx.scale,
    };
    widget.layout(&mut cx2, Rect::new(0.0, 0.0, w, h));
    fx.arena.get_hot_mut(fx.root).expect("root hot").bounds = Rect::new(0.0, 0.0, w, h);
}

/// Builds the shell arena exactly like `headless.rs`'s `Fixture`
/// (1280x800 logical, shared text painter), plus the overlay
/// viewport a real host installs before any popup opens.
fn build(dark: bool, scale: f32) -> Fx {
    let mut arena = WidgetArena::new();
    arena.set_theme(silverwave_theme(dark));
    arena.set_scale_factor(scale);
    arena.set_text_painter(shared_painter());
    arena
        .overlay_mut()
        .set_viewport(Rect::new(0.0, 0.0, 1280.0 * scale, 800.0 * scale));
    let shell = SilverWaveShell::new_with_theme(
        Box::new(InProcessBackend::new()),
        Arc::new(AtomicBool::new(dark)),
    );
    let editor = shell.editor_shared_state();
    let menu = shell.menu_shared_state();
    let mut hot = HotNode::default();
    hot.flags |= NodeFlags::VISIBLE | NodeFlags::HIT_TEST_ENABLED | NodeFlags::FOCUSABLE;
    let root = arena.insert_with_widget(hot, Box::new(shell));
    let mut fx = Fx {
        arena,
        root,
        editor,
        menu,
        scale,
        dark,
    };
    relayout(&mut fx);
    fx
}

/// One host frame pair: tick (state + overlay sync), re-layout, tick.
fn settle(fx: &mut Fx) {
    fx.arena.tick(Duration::from_millis(16));
    relayout(fx);
    fx.arena.tick(Duration::from_millis(16));
}

fn evaluate(fx: &mut Fx, code: &str) {
    {
        let mut s = fx.editor.lock().unwrap();
        s.text_shadow = code.to_string();
        s.set_text = Some(code.to_string());
        s.commands = vec![EditorCommand::EvaluateBuffer];
    }
    settle(fx);
}

fn audit_zero_warnings(fx: &mut Fx, state: &str) {
    let mut list = PaintList::new();
    fx.arena.build_paint_list(fx.root, &mut list);
    let cfg = PaintAuditConfig::default().with_scale_factor(f64::from(fx.scale));
    let lints = audit_paint_list(&list, &cfg);
    let warnings: Vec<_> = lints
        .iter()
        .filter(|l| l.severity >= LintSeverity::Warning)
        .collect();
    let theme = if fx.dark { "dark" } else { "light" };
    assert!(
        warnings.is_empty(),
        "paint audit ({state}, {theme} @ {:.1}x): {} warning(s) ({} total findings):\n{}",
        fx.scale,
        warnings.len(),
        lints.len(),
        lints
            .iter()
            .map(|l| format!(
                "  [{:?}] {:?} scope={:?} measured={:?} required={:?} anchor=({:.0},{:.0}) {}",
                l.severity,
                l.kind,
                l.scope,
                l.measured,
                l.required,
                l.anchor.0,
                l.anchor.1,
                l.detail
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
    for l in &lints {
        eprintln!(
            "paint audit ({state}, {theme} @ {:.1}x) info: {:?} scope={:?} {}",
            fx.scale, l.kind, l.scope, l.detail
        );
    }
}

#[test]
fn paint_audit_fresh_zero_warnings() {
    for (dark, scale) in [(true, 1.0), (true, 1.5), (false, 1.0), (false, 1.5)] {
        let mut fx = build(dark, scale);
        fx.arena.tick(Duration::from_millis(16));
        fx.arena.tick(Duration::from_millis(16));
        audit_zero_warnings(&mut fx, "fresh");
    }
}

#[test]
fn paint_audit_evaluated_zero_warnings() {
    for (dark, scale) in [(true, 1.0), (true, 1.5), (false, 1.0), (false, 1.5)] {
        let mut fx = build(dark, scale);
        fx.arena.tick(Duration::from_millis(16));
        evaluate(&mut fx, "s(\"bd sd hh cp\")");
        audit_zero_warnings(&mut fx, "evaluated");
    }
}

#[test]
fn paint_audit_diagnostic_zero_warnings() {
    for dark in [true, false] {
        let mut fx = build(dark, 1.0);
        fx.arena.tick(Duration::from_millis(16));
        evaluate(&mut fx, "s(\"bd\"");
        audit_zero_warnings(&mut fx, "diagnostic");
    }
}

#[test]
fn paint_audit_menu_hover_zero_warnings() {
    for dark in [true, false] {
        let mut fx = build(dark, 1.0);
        fx.arena.tick(Duration::from_millis(16));
        let ev = WidgetEvent::PointerMoved {
            position: Vec2::new(24.0, 15.0),
        };
        fx.arena.dispatch_event(fx.root, &ev);
        fx.arena.tick(Duration::from_millis(16));
        audit_zero_warnings(&mut fx, "menu-hover");
    }
}

#[test]
fn paint_audit_menu_open_zero_warnings() {
    for dark in [true, false] {
        let mut fx = build(dark, 1.0);
        fx.arena.tick(Duration::from_millis(16));
        let ev = WidgetEvent::PointerPressed {
            position: Vec2::new(24.0, 15.0),
            button: PointerButton::Primary,
            count: 1,
        };
        fx.arena.dispatch_event(fx.root, &ev);
        settle(&mut fx);
        audit_zero_warnings(&mut fx, "menu-open");
    }
}

#[test]
fn paint_audit_export_open_zero_warnings() {
    for dark in [true, false] {
        let mut fx = build(dark, 1.0);
        fx.arena.tick(Duration::from_millis(16));
        fx.menu.lock().unwrap().push(menu_paths::EXPORT.to_vec());
        settle(&mut fx);
        audit_zero_warnings(&mut fx, "export-open");
    }
}

#[test]
fn paint_audit_slider_eval_zero_warnings() {
    for dark in [true, false] {
        let mut fx = build(dark, 1.0);
        fx.arena.tick(Duration::from_millis(16));
        evaluate(&mut fx, "gain(slider(0.5, 0, 1))");
        audit_zero_warnings(&mut fx, "slider-eval");
    }
}
