//! Pure `silverwave_viz::DrawCmd` -> Martensite `PaintList` translation
//! (spec §4.4). No window, no GPU: unit-tested per variant.
//!
//! Coordinates: viz commands are emitted in viewport pixels. The widget
//! sizes its `VizViewport` to its device-pixel bounds at frame time, so
//! translation here is `origin + p * scale` with `scale == 1.0` on the
//! hot path; `scale` exists for fitted/golden reuse. There is no
//! transform op in `PaintList`, so arcs are baked into cubic bezier paths
//! at emission time. Line caps: Martensite strokes are round-capped, so
//! `Butt`/`Square` fall back to round (documented in spec §4.4).
//!
//! Degenerate geometry (zero-size rects, non-finite coords, empty
//! polylines, non-positive thickness/radius) is dropped, never emitted.

use kurbo::{Point, Rect as KRect};
use martensite::core::{PaintList, PathBuilder, Rect, shape::Shape};
use silverwave_viz::{DrawCmd, RgbaColor};

/// Converts an 8-bit viz color to a Martensite `[r, g, b, a]` verbatim.
pub fn to_rgba(c: RgbaColor) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

fn all_finite(vals: &[f32]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn pt(bounds: &Rect, scale: f32, x: f32, y: f32) -> Point {
    Point::new(
        f64::from(bounds.origin.x + x * scale),
        f64::from(bounds.origin.y + y * scale),
    )
}

fn krect(bounds: &Rect, scale: f32, x: f32, y: f32, w: f32, h: f32) -> KRect {
    KRect::new(
        f64::from(bounds.origin.x + x * scale),
        f64::from(bounds.origin.y + y * scale),
        f64::from(bounds.origin.x + (x + w) * scale),
        f64::from(bounds.origin.y + (y + h) * scale),
    )
}

/// Returns `true` when `cmd` carries no drawable geometry and
/// `translate_one` would drop it (mirrors the emission guards exactly).
pub fn is_degenerate(cmd: &DrawCmd) -> bool {
    match cmd {
        DrawCmd::Clear { .. } => false,
        DrawCmd::FillRect { x, y, w, h, .. } => {
            !all_finite(&[*x, *y, *w, *h]) || *w <= 0.0 || *h <= 0.0
        }
        DrawCmd::StrokeRect {
            x,
            y,
            w,
            h,
            thickness,
            ..
        } => {
            !all_finite(&[*x, *y, *w, *h, *thickness])
                || *w <= 0.0
                || *h <= 0.0
                || *thickness <= 0.0
        }
        DrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            thickness,
            ..
        } => {
            !all_finite(&[*x1, *y1, *x2, *y2, *thickness])
                || *thickness <= 0.0
                || (*x1 == *x2 && *y1 == *y2)
        }
        DrawCmd::Polyline {
            points, thickness, ..
        } => {
            *thickness <= 0.0
                || !thickness.is_finite()
                || points.len() < 2
                || points.iter().any(|(x, y)| !x.is_finite() || !y.is_finite())
        }
        DrawCmd::Circle {
            cx,
            cy,
            radius,
            fill,
            stroke,
        } => {
            !all_finite(&[*cx, *cy, *radius])
                || *radius <= 0.0
                || (fill.is_none() && stroke.is_none())
                || stroke.is_some_and(|(t, _)| !t.is_finite() || t <= 0.0)
        }
        DrawCmd::Arc {
            cx,
            cy,
            radius,
            start_rad,
            end_rad,
            thickness,
            ..
        } => {
            !all_finite(&[*cx, *cy, *radius, *start_rad, *end_rad, *thickness])
                || *radius <= 0.0
                || *thickness <= 0.0
                || end_rad == start_rad
        }
        DrawCmd::Text {
            x,
            y,
            content,
            size_px,
            ..
        } => !all_finite(&[*x, *y, *size_px]) || *size_px <= 0.0 || content.is_empty(),
    }
}

/// Translates one `DrawCmd` into `list` (no-op when degenerate).
pub fn translate_one(cmd: &DrawCmd, bounds: Rect, scale: f32, list: &mut PaintList) {
    if is_degenerate(cmd) {
        return;
    }
    let scale = sanitize_scale(scale);
    match cmd {
        DrawCmd::Clear { color } => {
            let r = KRect::new(
                f64::from(bounds.origin.x),
                f64::from(bounds.origin.y),
                f64::from(bounds.origin.x + bounds.size.x),
                f64::from(bounds.origin.y + bounds.size.y),
            );
            list.push_fill_rect(r, to_rgba(*color));
        }
        DrawCmd::FillRect { x, y, w, h, color } => {
            list.push_fill_rect(krect(&bounds, scale, *x, *y, *w, *h), to_rgba(*color));
        }
        DrawCmd::StrokeRect {
            x,
            y,
            w,
            h,
            thickness,
            color,
        } => {
            list.push_stroke_rect(
                krect(&bounds, scale, *x, *y, *w, *h),
                thickness * scale,
                to_rgba(*color),
            );
        }
        DrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            thickness,
            color,
            ..
        } => {
            let mut b = PathBuilder::new();
            b.move_to(pt(&bounds, scale, *x1, *y1));
            b.line_to(pt(&bounds, scale, *x2, *y2));
            list.push_stroke_path(b.build(), thickness * scale, to_rgba(*color));
        }
        DrawCmd::Polyline {
            points,
            thickness,
            color,
            closed,
            ..
        } => {
            let mut b = PathBuilder::new();
            if let Some((x0, y0)) = points.first() {
                b.move_to(pt(&bounds, scale, *x0, *y0));
                for &(x, y) in &points[1..] {
                    b.line_to(pt(&bounds, scale, x, y));
                }
                if *closed {
                    b.close_path();
                }
            }
            list.push_stroke_path(b.build(), thickness * scale, to_rgba(*color));
        }
        DrawCmd::Circle {
            cx,
            cy,
            radius,
            fill,
            stroke,
        } => {
            let rect = krect(
                &bounds,
                scale,
                *cx - *radius,
                *cy - *radius,
                2.0 * *radius,
                2.0 * *radius,
            );
            if let Some(c) = fill {
                list.push_fill_shape(rect, &Shape::Ellipse, to_rgba(*c));
            }
            if let Some((t, c)) = stroke {
                list.push_stroke_shape(rect, &Shape::Ellipse, t * scale, to_rgba(*c));
            }
        }
        DrawCmd::Arc {
            cx,
            cy,
            radius,
            start_rad,
            end_rad,
            thickness,
            color,
            ..
        } => {
            let path = arc_path(&bounds, scale, *cx, *cy, *radius, *start_rad, *end_rad);
            list.push_stroke_path(path, thickness * scale, to_rgba(*color));
        }
        DrawCmd::Text {
            x,
            y,
            content,
            size_px,
            color,
            ..
        } => {
            list.push_text(
                pt(&bounds, scale, *x, *y),
                content.clone(),
                size_px * scale,
                to_rgba(*color),
            );
        }
    }
}

/// Translates a whole frame (in stream order; `Clear` does not stop later
/// commands) into `list`.
pub fn translate(cmds: &[DrawCmd], bounds: Rect, scale: f32, list: &mut PaintList) {
    for cmd in cmds {
        translate_one(cmd, bounds, scale, list);
    }
}

/// Convenience: builds a fresh `PaintList` for `cmds`.
pub fn translated(cmds: &[DrawCmd], bounds: Rect, scale: f32) -> PaintList {
    let mut list = PaintList::new();
    translate(cmds, bounds, scale, &mut list);
    list
}

/// Cubic-bezier approximation of a circular arc segment (baked transform,
/// since `PaintList` has no transform op). Splits the sweep into
/// at most 45° cubic segments.
fn arc_path(
    bounds: &Rect,
    scale: f32,
    cx: f32,
    cy: f32,
    radius: f32,
    start_rad: f32,
    end_rad: f32,
) -> kurbo::BezPath {
    let sweep = end_rad - start_rad;
    let segments = ((sweep.abs() / (core::f32::consts::PI / 4.0)).ceil() as i32).clamp(1, 64);
    let step = sweep / segments as f32;
    let on_circle =
        |a: f32| -> Point { pt(bounds, scale, cx + radius * a.cos(), cy + radius * a.sin()) };
    let mut b = PathBuilder::new();
    b.move_to(on_circle(start_rad));
    for i in 0..segments {
        let a0 = start_rad + step * i as f32;
        let a1 = a0 + step;
        // Standard kappa for the cubic control points of this segment.
        let k = (4.0 / 3.0) * (step / 4.0).tan();
        let (s0, c0) = (a0.sin(), a0.cos());
        let (s1, c1) = (a1.sin(), a1.cos());
        let p0 = on_circle(a0);
        let p3 = on_circle(a1);
        let p1 = pt(
            bounds,
            scale,
            cx + radius * (c0 - k * s0),
            cy + radius * (s0 + k * c0),
        );
        let p2 = pt(
            bounds,
            scale,
            cx + radius * (c1 + k * s1),
            cy + radius * (s1 - k * c1),
        );
        let _ = p0;
        b.curve_to(p1, p2, p3);
    }
    b.build()
}
