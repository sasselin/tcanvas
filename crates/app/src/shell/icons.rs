//! Icons drawn as strokes by the painter: they look the same on every system, follow the text's
//! color, and never end up in the name read by assistive tools. Designed on a 16 x 16 grid.

use egui::epaint::{CubicBezierShape, PathStroke, RectShape};
use egui::{Align2, Atom, AtomExt as _, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Plus,
    Search,
    Changes,
    Tasks,
    Link,
    Folder,
    Branch,
    Close,
    Rail,
    Fit,
    Keyboard,
    Down,
    More,
    Bell,
    Update,
    Warning,
    Check,
    Edit,
    Home,
    Up,
    Fold,
    Gear,
    /// The tiles of a project (the header's Layout button), then one per layout preset.
    Layout,
    MainStack,
    Columns,
    Rows,
    Grid,
    MainOnTop,
    /// Corners pointing in: back from full screen.
    Restore,
    /// Three nodes linked: the activity view.
    Activity,
    /// A question mark: an agent that asks (drawn on its node).
    Question,
}

impl Icon {
    pub const ALL: [Icon; 31] = [
        Icon::Plus,
        Icon::Search,
        Icon::Changes,
        Icon::Tasks,
        Icon::Link,
        Icon::Folder,
        Icon::Branch,
        Icon::Close,
        Icon::Rail,
        Icon::Fit,
        Icon::Keyboard,
        Icon::Down,
        Icon::More,
        Icon::Bell,
        Icon::Update,
        Icon::Warning,
        Icon::Check,
        Icon::Edit,
        Icon::Home,
        Icon::Up,
        Icon::Fold,
        Icon::Gear,
        Icon::Layout,
        Icon::MainStack,
        Icon::Columns,
        Icon::Rows,
        Icon::Grid,
        Icon::MainOnTop,
        Icon::Restore,
        Icon::Activity,
        Icon::Question,
    ];
}

/// Side of the grid the icons are designed on.
const GRID: f32 = 16.0;
/// Line height of the interface's font, for a size of 1.
const LINE_HEIGHT: f32 = 1.303;
/// Stroke width on that grid.
const STROKE: f32 = 1.5;

/// Maps the design grid to the screen and draws on it.
struct Pen<'a> {
    painter: &'a Painter,
    origin: Pos2,
    scale: f32,
    stroke: Stroke,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.scale
    }

    fn line(&self, points: &[(f32, f32)]) {
        self.painter.add(Shape::line(points.iter().map(|&(x, y)| self.at(x, y)).collect(), self.stroke));
    }

    fn closed(&self, points: &[(f32, f32)]) {
        self.painter.add(Shape::closed_line(points.iter().map(|&(x, y)| self.at(x, y)).collect(), self.stroke));
    }

    fn circle(&self, x: f32, y: f32, r: f32) {
        self.painter.circle_stroke(self.at(x, y), r * self.scale, self.stroke);
    }

    fn dot(&self, x: f32, y: f32, r: f32) {
        self.painter.circle_filled(self.at(x, y), r * self.scale, self.stroke.color);
    }

    fn rect(&self, x: f32, y: f32, w: f32, h: f32) {
        let rect = Rect::from_min_size(self.at(x, y), vec2(w, h) * self.scale);
        self.painter.add(RectShape::stroke(rect, CornerRadius::same((1.5 * self.scale).round() as u8), self.stroke, StrokeKind::Middle));
    }

    fn curve(&self, points: [(f32, f32); 4]) {
        let points = points.map(|(x, y)| self.at(x, y));
        self.painter.add(CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, PathStroke::from(self.stroke)));
    }
}

/// Draws `icon` centered in `rect`, as large as it fits.
pub fn paint(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    let scale = side / GRID;
    let pen = Pen { painter: p, origin: rect.center() - Vec2::splat(side / 2.0), scale, stroke: Stroke::new(STROKE * scale, color) };
    match icon {
        Icon::Plus => {
            pen.line(&[(8.0, 3.0), (8.0, 13.0)]);
            pen.line(&[(3.0, 8.0), (13.0, 8.0)]);
        }
        Icon::Search => {
            pen.circle(7.0, 7.0, 4.2);
            pen.line(&[(10.2, 10.2), (13.5, 13.5)]);
        }
        Icon::Changes => {
            pen.line(&[(8.0, 2.5), (8.0, 8.5)]);
            pen.line(&[(5.0, 5.5), (11.0, 5.5)]);
            pen.line(&[(5.0, 13.0), (11.0, 13.0)]);
        }
        Icon::Tasks => {
            pen.line(&[(2.5, 4.5), (3.8, 5.8), (6.0, 3.4)]);
            pen.line(&[(2.5, 11.0), (3.8, 12.3), (6.0, 9.9)]);
            pen.line(&[(8.5, 4.8), (13.5, 4.8)]);
            pen.line(&[(8.5, 11.3), (13.5, 11.3)]);
        }
        Icon::Link => {
            pen.line(&[(3.0, 6.0), (12.5, 6.0)]);
            pen.line(&[(10.0, 3.5), (12.5, 6.0)]);
            pen.line(&[(13.0, 10.0), (3.5, 10.0)]);
            pen.line(&[(6.0, 12.5), (3.5, 10.0)]);
        }
        Icon::Folder => pen.closed(&[(2.0, 4.2), (6.0, 4.2), (7.4, 5.8), (14.0, 5.8), (14.0, 12.8), (2.0, 12.8)]),
        Icon::Branch => {
            pen.circle(4.5, 3.5, 1.5);
            pen.circle(4.5, 12.5, 1.5);
            pen.circle(11.5, 5.5, 1.5);
            pen.line(&[(4.5, 5.0), (4.5, 11.0)]);
            pen.curve([(11.5, 7.0), (11.5, 9.5), (7.5, 9.0), (5.0, 11.0)]);
        }
        Icon::Close => {
            pen.line(&[(4.0, 4.0), (12.0, 12.0)]);
            pen.line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
        Icon::Rail => {
            pen.rect(2.0, 3.0, 12.0, 10.0);
            pen.line(&[(6.2, 3.0), (6.2, 13.0)]);
        }
        Icon::Fit => {
            pen.line(&[(2.5, 6.0), (2.5, 2.5), (6.0, 2.5)]);
            pen.line(&[(10.0, 2.5), (13.5, 2.5), (13.5, 6.0)]);
            pen.line(&[(13.5, 10.0), (13.5, 13.5), (10.0, 13.5)]);
            pen.line(&[(6.0, 13.5), (2.5, 13.5), (2.5, 10.0)]);
        }
        Icon::Restore => {
            pen.line(&[(2.5, 6.0), (6.0, 6.0), (6.0, 2.5)]);
            pen.line(&[(10.0, 2.5), (10.0, 6.0), (13.5, 6.0)]);
            pen.line(&[(13.5, 10.0), (10.0, 10.0), (10.0, 13.5)]);
            pen.line(&[(6.0, 13.5), (6.0, 10.0), (2.5, 10.0)]);
        }
        Icon::Keyboard => {
            pen.rect(1.5, 4.0, 13.0, 8.5);
            for x in [4.0, 6.7, 9.3, 12.0] {
                pen.dot(x, 7.0, STROKE / 2.0);
            }
            pen.line(&[(5.0, 10.0), (11.0, 10.0)]);
        }
        Icon::Down => pen.line(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)]),
        Icon::Fold => pen.line(&[(4.0, 10.0), (8.0, 6.0), (12.0, 10.0)]),
        Icon::More => {
            for x in [3.5, 8.0, 12.5] {
                pen.dot(x, 8.0, 1.2);
            }
        }
        Icon::Bell => {
            pen.curve([(4.0, 7.5), (4.0, 1.7), (12.0, 1.7), (12.0, 7.5)]);
            pen.line(&[(4.0, 7.5), (4.0, 11.0)]);
            pen.line(&[(12.0, 7.5), (12.0, 11.0)]);
            pen.line(&[(2.8, 11.0), (13.2, 11.0)]);
            pen.line(&[(6.8, 13.4), (9.2, 13.4)]);
        }
        Icon::Update => {
            pen.line(&[(8.0, 2.5), (8.0, 9.8)]);
            pen.line(&[(5.0, 6.8), (8.0, 9.8), (11.0, 6.8)]);
            pen.line(&[(3.0, 13.0), (13.0, 13.0)]);
        }
        Icon::Warning => {
            pen.closed(&[(8.0, 2.8), (14.0, 13.0), (2.0, 13.0)]);
            pen.line(&[(8.0, 6.4), (8.0, 9.4)]);
            pen.dot(8.0, 11.2, STROKE / 2.0);
        }
        Icon::Check => pen.line(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)]),
        Icon::Edit => pen.closed(&[(3.0, 13.0), (3.6, 10.2), (10.8, 3.0), (13.0, 5.2), (5.8, 12.4)]),
        Icon::Home => {
            pen.line(&[(2.5, 8.0), (8.0, 3.0), (13.5, 8.0)]);
            pen.line(&[(4.2, 7.0), (4.2, 13.0), (11.8, 13.0), (11.8, 7.0)]);
        }
        Icon::Up => {
            pen.line(&[(8.0, 13.0), (8.0, 3.2)]);
            pen.line(&[(4.0, 7.0), (8.0, 3.0), (12.0, 7.0)]);
        }
        Icon::Layout => {
            pen.rect(1.5, 3.0, 13.0, 10.0);
            pen.line(&[(6.5, 3.0), (6.5, 13.0)]);
            pen.line(&[(6.5, 8.0), (14.5, 8.0)]);
        }
        Icon::MainStack => {
            pen.rect(1.5, 3.0, 13.0, 10.0);
            pen.line(&[(9.3, 3.0), (9.3, 13.0)]);
            pen.line(&[(9.3, 8.0), (14.5, 8.0)]);
        }
        Icon::Columns => {
            pen.rect(1.5, 3.0, 13.0, 10.0);
            pen.line(&[(5.8, 3.0), (5.8, 13.0)]);
            pen.line(&[(10.2, 3.0), (10.2, 13.0)]);
        }
        Icon::Rows => {
            pen.rect(1.5, 3.0, 13.0, 10.0);
            pen.line(&[(1.5, 6.3), (14.5, 6.3)]);
            pen.line(&[(1.5, 9.7), (14.5, 9.7)]);
        }
        Icon::Grid => {
            pen.rect(1.5, 3.0, 13.0, 10.0);
            pen.line(&[(8.0, 3.0), (8.0, 13.0)]);
            pen.line(&[(1.5, 8.0), (14.5, 8.0)]);
        }
        Icon::MainOnTop => {
            pen.rect(1.5, 3.0, 13.0, 10.0);
            pen.line(&[(1.5, 9.2), (14.5, 9.2)]);
            pen.line(&[(8.0, 9.2), (8.0, 13.0)]);
        }
        Icon::Activity => {
            pen.line(&[(5.0, 5.0), (11.0, 7.0)]);
            pen.line(&[(5.0, 5.0), (6.5, 11.5)]);
            pen.line(&[(11.0, 7.0), (6.5, 11.5)]);
            pen.circle(4.0, 4.5, 2.0);
            pen.circle(12.0, 7.0, 1.6);
            pen.circle(6.5, 12.0, 1.6);
        }
        Icon::Question => {
            pen.line(&[(5.2, 5.6), (5.8, 3.9), (7.0, 3.0), (9.0, 3.0), (10.4, 3.9), (10.8, 5.4), (10.2, 6.8), (8.0, 8.4), (8.0, 10.2)]);
            pen.dot(8.0, 12.8, STROKE * 0.75);
        }
        Icon::Gear => {
            pen.circle(8.0, 8.0, 4.3);
            pen.circle(8.0, 8.0, 1.8);
            for k in 0..8 {
                let (sin, cos) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                pen.line(&[(8.0 + 4.3 * cos, 8.0 + 4.3 * sin), (8.0 + 6.4 * cos, 8.0 + 6.4 * sin)]);
            }
        }
    }
}

/// An icon of `size` points to put next to the text of a button or a label. In `color`, or in the
/// color of the text around it.
pub fn atom(icon: Icon, size: f32, color: Option<Color32>) -> Atom<'static> {
    // As high as a line of text, at the top: centered on the first line when the text wraps.
    let line = vec2(size, size * LINE_HEIGHT);
    Atom::paint(line, move |ui, args| paint(ui.painter(), args.rect, icon, color.unwrap_or(args.fallback_text_color))).atom_align(Align2::CENTER_TOP)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn every_icon_paints_inside_its_rect() {
        for icon in Icon::ALL {
            for rect in [Rect::from_min_size(pos2(40.0, 30.0), Vec2::splat(16.0)), Rect::from_min_size(pos2(40.0, 30.0), vec2(14.0, 22.0))] {
                let ctx = egui::Context::default();
                let mut out = ctx.run_ui(Default::default(), |ui| paint(ui.painter(), rect, icon, Color32::WHITE));
                out.textures_delta.clear();
                let drawn: Vec<Rect> = out.shapes.iter().map(|s| s.shape.visual_bounding_rect()).filter(|r| r.is_positive()).collect();
                assert!(!drawn.is_empty(), "{icon:?} paints something");
                for r in drawn {
                    assert!(rect.expand(0.01).contains_rect(r), "{icon:?}: {r:?} out of {rect:?}");
                }
            }
        }
    }
}
