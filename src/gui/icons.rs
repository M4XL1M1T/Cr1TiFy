//! Small icons drawn with shapes, so they look the same on every system and take the
//! color of the theme. The default egui fonts have no media symbols.

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    Heart,
    Queue,
    Devices,
    Volume,
    /// The speaker with a cross: the sound is off.
    Muted,
    Back,
    Home,
    Search,
    Library,
    Settings,
    User,
    Lyrics,
    Stats,
    /// Three sliders: the equalizer.
    Equalizer,
    /// Headphones: the audio output.
    Output,
    /// Repeat with a 1 inside: the current track repeats.
    RepeatOne,
    /// A push pin: a pinned playlist.
    Pin,
    /// A window with a small one in the corner: the mini player.
    Mini,
}

/// A polygon with its corners rounded off by up to `radius`, as the points of the outline.
fn rounded(pts: &[Pos2], radius: f32) -> Vec<Pos2> {
    let n = pts.len();
    let mut out = Vec::with_capacity(n * 5);
    for i in 0..n {
        let (prev, cur, next) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
        let (to_prev, to_next) = (prev - cur, next - cur);
        let d = radius.min(to_prev.length() / 2.0).min(to_next.length() / 2.0);
        let (a, b) = (cur + to_prev.normalized() * d, cur + to_next.normalized() * d);
        // A quadratic curve from a to b that bends at the corner.
        for k in 0..=4 {
            let t = k as f32 / 4.0;
            let u = 1.0 - t;
            out.push(Pos2::new(u * u * a.x + 2.0 * u * t * cur.x + t * t * b.x, u * u * a.y + 2.0 * u * t * cur.y + t * t * b.y));
        }
    }
    out
}

/// A line through the points with its inner corners rounded off by up to `radius`.
fn rounded_line(pts: &[(f32, f32)], radius: f32) -> Vec<(f32, f32)> {
    let n = pts.len();
    let mut out = vec![pts[0]];
    for i in 1..n - 1 {
        let (prev, cur, next) = (pts[i - 1], pts[i], pts[i + 1]);
        let (v1, v2) = ((prev.0 - cur.0, prev.1 - cur.1), (next.0 - cur.0, next.1 - cur.1));
        let (l1, l2) = (v1.0.hypot(v1.1), v2.0.hypot(v2.1));
        let d = radius.min(l1 / 2.0).min(l2 / 2.0);
        let (a, b) = ((cur.0 + v1.0 / l1 * d, cur.1 + v1.1 / l1 * d), (cur.0 + v2.0 / l2 * d, cur.1 + v2.1 / l2 * d));
        for k in 0..=6 {
            let t = k as f32 / 6.0;
            let u = 1.0 - t;
            out.push((u * u * a.0 + 2.0 * u * t * cur.0 + t * t * b.0, u * u * a.1 + 2.0 * u * t * cur.1 + t * t * b.1));
        }
    }
    out.push(pts[n - 1]);
    out
}

/// Draws `icon` into `rect`. `filled` fills the shapes that have an outline and a solid form.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32, filled: bool) {
    // Lines and shapes are drawn with smooth edges (the painter blends the edge pixels), the
    // size and the middle are laid on whole pixels so that the icon does not shimmer, and lines
    // that run straight across are laid on whole pixels too, so that they stay sharp.
    let ppp = painter.pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp;
    let side = snap(rect.width().min(rect.height()));
    let rect = Rect::from_min_size(
        Pos2::new(snap(rect.center().x - side / 2.0), snap(rect.center().y - side / 2.0)),
        vec2(side, side),
    );
    let p = |x: f32, y: f32| rect.min + vec2(x * side, y * side);
    let width_px = (side * ppp * 0.09).round().max(1.0);
    let stroke = Stroke::new(width_px / ppp, color);
    let odd = width_px % 2.0 == 1.0;
    let on_line = |v: f32| if odd { ((v * ppp).floor() + 0.5) / ppp } else { snap(v) };
    let pe = |x: f32, y: f32| {
        let q = p(x, y);
        Pos2::new(snap(q.x), snap(q.y))
    };
    // A line through the points. A point next to a horizontal segment gets its y on a pixel
    // line, next to a vertical one its x; slanted lines stay where they are.
    let line = |pts: &[(f32, f32)]| {
        let eps = 1e-4;
        let n = pts.len();
        let points: Vec<Pos2> = (0..n)
            .map(|i| {
                let q = p(pts[i].0, pts[i].1);
                let neighbors = [i.checked_sub(1), (i + 1 < n).then_some(i + 1)];
                let horizontal = neighbors.iter().flatten().any(|&j| (pts[j].1 - pts[i].1).abs() < eps);
                let vertical = neighbors.iter().flatten().any(|&j| (pts[j].0 - pts[i].0).abs() < eps);
                Pos2::new(if vertical { on_line(q.x) } else { q.x }, if horizontal { on_line(q.y) } else { q.y })
            })
            .collect();
        painter.add(Shape::line(points, stroke));
    };
    // A filled shape with softly rounded corners.
    let solid = |pts: &[(f32, f32)]| {
        let outline: Vec<Pos2> = pts.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(Shape::convex_polygon(rounded(&outline, side * 0.07), color, Stroke::NONE));
    };
    let bar = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let (a, b) = (pe(x0, y0), pe(x1, y1));
        // Never thinner than one pixel.
        let b = Pos2::new(b.x.max(a.x + 1.0 / ppp), b.y.max(a.y + 1.0 / ppp));
        painter.rect_filled(Rect::from_min_max(a, b), 0.0, color);
    };
    match icon {
        Icon::Play => solid(&[(0.30, 0.18), (0.30, 0.82), (0.82, 0.50)]),
        Icon::Pause => {
            bar(0.29, 0.2, 0.43, 0.8);
            bar(0.57, 0.2, 0.71, 0.8);
        }
        Icon::Prev => {
            bar(0.22, 0.25, 0.29, 0.75);
            solid(&[(0.80, 0.22), (0.80, 0.78), (0.32, 0.50)]);
        }
        Icon::Next => {
            bar(0.71, 0.25, 0.78, 0.75);
            solid(&[(0.20, 0.22), (0.20, 0.78), (0.68, 0.50)]);
        }
        Icon::Shuffle => {
            line(&rounded_line(&[(0.10, 0.30), (0.36, 0.30), (0.62, 0.70), (0.72, 0.70)], 0.06));
            line(&rounded_line(&[(0.10, 0.70), (0.36, 0.70), (0.62, 0.30), (0.72, 0.30)], 0.06));
            solid(&[(0.70, 0.55), (0.70, 0.85), (0.91, 0.70)]);
            solid(&[(0.70, 0.15), (0.70, 0.45), (0.91, 0.30)]);
        }
        Icon::Repeat | Icon::RepeatOne => {
            line(&rounded_line(&[(0.16, 0.62), (0.16, 0.30), (0.64, 0.30)], 0.10));
            solid(&[(0.62, 0.15), (0.62, 0.45), (0.84, 0.30)]);
            line(&rounded_line(&[(0.84, 0.38), (0.84, 0.70), (0.36, 0.70)], 0.10));
            solid(&[(0.38, 0.55), (0.38, 0.85), (0.16, 0.70)]);
            if icon == Icon::RepeatOne {
                // The 1 in the middle, drawn bold.
                let bold = Stroke::new((side / 11.0).max(1.4), color);
                painter.add(Shape::line(vec![p(0.44, 0.44), p(0.52, 0.39), p(0.52, 0.61)], bold));
            }
        }
        Icon::Heart => {
            // Segments with round joints: a closed line gets spikes at the sharp tips.
            let outline = |pts: &[Pos2], stroke: Stroke| {
                for i in 0..pts.len() {
                    painter.line_segment([pts[i], pts[(i + 1) % pts.len()]], stroke);
                    painter.circle_filled(pts[i], stroke.width / 2.0, stroke.color);
                }
            };
            // The classic parametric heart, scaled into the unit square.
            let pts: Vec<Pos2> = (0..48)
                .map(|i| {
                    let t = i as f32 / 48.0 * std::f32::consts::TAU;
                    let x = 16.0 * t.sin().powi(3);
                    let y = -(13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos());
                    p(0.5 + x / 38.0, 0.46 + y / 38.0)
                })
                .collect();
            if filled {
                // Star shaped around its middle, so a triangle fan covers it.
                let mut mesh = Mesh::default();
                let center = p(0.5, 0.48);
                mesh.colored_vertex(center, color);
                for pt in &pts {
                    mesh.colored_vertex(*pt, color);
                }
                for i in 0..pts.len() as u32 {
                    mesh.add_triangle(0, 1 + i, 1 + (i + 1) % pts.len() as u32);
                }
                painter.add(Shape::mesh(mesh));
                // The outline in the same color smooths the edge of the mesh.
                outline(&pts, Stroke::new(1.2, color));
            } else {
                outline(&pts, stroke);
            }
        }
        Icon::Queue => {
            line(&[(0.12, 0.28), (0.62, 0.28)]);
            line(&[(0.12, 0.50), (0.62, 0.50)]);
            line(&[(0.12, 0.72), (0.40, 0.72)]);
            solid(&[(0.66, 0.50), (0.66, 0.86), (0.92, 0.68)]);
        }
        Icon::Devices => {
            painter.rect_stroke(
                Rect::from_min_max(pe(0.12, 0.22), pe(0.88, 0.66)),
                2.0,
                stroke,
                eframe::egui::StrokeKind::Inside,
            );
            line(&[(0.5, 0.66), (0.5, 0.82)]);
            line(&[(0.32, 0.82), (0.68, 0.82)]);
        }
        Icon::Volume => {
            solid(&[(0.10, 0.40), (0.28, 0.40), (0.50, 0.20), (0.50, 0.80), (0.28, 0.60), (0.10, 0.60)]);
            // Two waves, as arcs around the speaker.
            for radius in [0.20, 0.34] {
                let arc: Vec<(f32, f32)> = (0..=8)
                    .map(|i| {
                        let a = (-0.8 + 1.6 * i as f32 / 8.0) * 0.62;
                        (0.46 + radius * a.cos(), 0.5 + radius * a.sin() * 1.15)
                    })
                    .collect();
                line(&arc);
            }
        }
        Icon::Muted => {
            solid(&[(0.10, 0.40), (0.28, 0.40), (0.50, 0.20), (0.50, 0.80), (0.28, 0.60), (0.10, 0.60)]);
            line(&[(0.64, 0.38), (0.88, 0.62)]);
            line(&[(0.64, 0.62), (0.88, 0.38)]);
        }
        Icon::Back => {
            line(&[(0.84, 0.50), (0.16, 0.50)]);
            line(&[(0.44, 0.22), (0.16, 0.50), (0.44, 0.78)]);
        }
        Icon::Home => {
            if filled {
                solid(&[(0.10, 0.50), (0.50, 0.14), (0.90, 0.50)]);
                bar(0.22, 0.48, 0.78, 0.86);
            } else {
                line(&[(0.10, 0.50), (0.50, 0.14), (0.90, 0.50)]);
                line(&[(0.22, 0.44), (0.22, 0.86), (0.78, 0.86), (0.78, 0.44)]);
            }
        }
        Icon::Search => {
            painter.circle_stroke(p(0.44, 0.44), side * 0.26, Stroke::new(stroke.width + if filled { 1.0 } else { 0.0 }, color));
            line(&[(0.64, 0.64), (0.88, 0.88)]);
        }
        Icon::Library => {
            bar(0.16, 0.18, 0.25, 0.82);
            bar(0.37, 0.18, 0.46, 0.82);
            line(&[(0.62, 0.20), (0.86, 0.80)]);
        }
        Icon::Settings => {
            // A gear: eight teeth on a ring, and the hole in the middle.
            let mut outline = Vec::with_capacity(33);
            for i in 0..8 {
                let a = i as f32 / 8.0 * std::f32::consts::TAU;
                for (r, d) in [(0.31, -0.30), (0.43, -0.17), (0.43, 0.17), (0.31, 0.30)] {
                    outline.push(p(0.5 + r * (a + d).cos(), 0.5 + r * (a + d).sin()));
                }
            }
            outline.push(outline[0]);
            painter.add(Shape::line(outline, stroke));
            painter.circle_stroke(p(0.5, 0.5), side * 0.13, stroke);
        }
        Icon::Stats => {
            bar(0.19, 0.55, 0.31, 0.84);
            bar(0.44, 0.30, 0.56, 0.84);
            bar(0.69, 0.14, 0.81, 0.84);
        }
        Icon::Lyrics => {
            // A microphone: capsule, the arc around it and the stand.
            let capsule = Rect::from_min_max(p(0.38, 0.10), p(0.62, 0.52));
            if filled {
                painter.rect_filled(capsule, side * 0.12, color);
            } else {
                painter.rect_stroke(capsule, side * 0.12, stroke, eframe::egui::StrokeKind::Inside);
            }
            line(&[(0.26, 0.40), (0.28, 0.58), (0.38, 0.70), (0.50, 0.74), (0.62, 0.70), (0.72, 0.58), (0.74, 0.40)]);
            line(&[(0.50, 0.74), (0.50, 0.90)]);
            line(&[(0.38, 0.90), (0.62, 0.90)]);
        }
        Icon::Equalizer => {
            for (x, knob) in [(0.24, 0.62), (0.50, 0.34), (0.76, 0.52)] {
                line(&[(x, 0.14), (x, 0.86)]);
                painter.circle_filled(p(x, knob), side * 0.09, color);
            }
        }
        Icon::Output => {
            let arc: Vec<(f32, f32)> = (0..=8)
                .map(|i| {
                    let a = std::f32::consts::PI + i as f32 * std::f32::consts::PI / 8.0;
                    (0.5 + 0.34 * a.cos(), 0.58 + 0.34 * a.sin())
                })
                .collect();
            line(&arc);
            bar(0.14, 0.58, 0.28, 0.86);
            bar(0.72, 0.58, 0.86, 0.86);
        }
        Icon::Pin => {
            // Head, flange and needle of a push pin, tilted a little like the usual symbol.
            let head = [(0.38, 0.12), (0.62, 0.12), (0.60, 0.46), (0.40, 0.46)];
            if filled {
                solid(&head);
            } else {
                line(&[head[0], head[1], head[2], head[3], head[0]]);
            }
            line(&[(0.26, 0.50), (0.74, 0.50)]);
            line(&[(0.50, 0.50), (0.50, 0.90)]);
        }
        Icon::Mini => {
            line(&[(0.10, 0.20), (0.90, 0.20), (0.90, 0.80), (0.10, 0.80), (0.10, 0.20)]);
            bar(0.50, 0.46, 0.80, 0.70);
        }
        Icon::User => {
            // Head and rounded shoulders.
            painter.circle_stroke(p(0.5, 0.32), side * 0.18, stroke);
            let shoulders: Vec<(f32, f32)> = (0..=12)
                .map(|i| {
                    let a = std::f32::consts::PI + i as f32 * std::f32::consts::PI / 12.0;
                    (0.5 + 0.34 * a.cos(), 0.88 + 0.26 * a.sin())
                })
                .collect();
            line(&shoulders);
        }
    }
}
