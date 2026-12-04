//! Outlined icons on a 24 dp grid, stroked with round caps so they stay
//! smooth at any texture density. Shapes match the SteamVR scene icons.

use super::canvas::Rgb;
use super::paint::Painter;

/// The five placement tools, in the order both modes draw them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolGlyph {
    Distance,
    Move,
    Height,
    Pan,
    Reset,
}

impl ToolGlyph {
    pub const ALL: [ToolGlyph; 5] = [
        ToolGlyph::Distance,
        ToolGlyph::Move,
        ToolGlyph::Height,
        ToolGlyph::Pan,
        ToolGlyph::Reset,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ToolGlyph::Distance => "Distance",
            ToolGlyph::Move => "Move",
            ToolGlyph::Height => "Height",
            ToolGlyph::Pan => "Pan",
            ToolGlyph::Reset => "Reset",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Tool(ToolGlyph),
    Back,
    Backspace,
    Check,
    Computer,
    ChevronRight,
}

const STROKE: f32 = 2.0;

struct Pen {
    x: f32,
    y: f32,
    k: f32,
    rgb: Rgb,
}

impl Pen {
    fn at(&self, px: f32, py: f32) -> (f32, f32) {
        (self.x + px * self.k, self.y + py * self.k)
    }

    fn line(&self, p: &mut Painter, points: &[(f32, f32)]) {
        let pts: Vec<(f32, f32)> = points.iter().map(|&(px, py)| self.at(px, py)).collect();
        p.polyline(&pts, STROKE * self.k, self.rgb);
    }
}

/// Draw `icon` in the `size` dp square at `(x, y)`.
pub fn draw(p: &mut Painter, icon: Icon, x: f32, y: f32, size: f32, rgb: Rgb) {
    let pen = Pen { x, y, k: size / 24.0, rgb };
    let k = pen.k;
    let w = STROKE * k;
    let at = |px: f32, py: f32| pen.at(px, py);
    let line = |p: &mut Painter, points: &[(f32, f32)]| pen.line(p, points);
    match icon {
        Icon::Tool(ToolGlyph::Distance) => {
            line(p, &[(4.0, 3.5), (20.0, 3.5)]);
            line(p, &[(4.0, 20.5), (20.0, 20.5)]);
            line(p, &[(12.0, 7.5), (12.0, 16.5)]);
            line(p, &[(8.5, 11.0), (12.0, 7.5), (15.5, 11.0)]);
            line(p, &[(8.5, 13.0), (12.0, 16.5), (15.5, 13.0)]);
        }
        Icon::Tool(ToolGlyph::Move) => {
            line(p, &[(12.0, 3.0), (12.0, 21.0)]);
            line(p, &[(3.0, 12.0), (21.0, 12.0)]);
            line(p, &[(9.0, 6.0), (12.0, 3.0), (15.0, 6.0)]);
            line(p, &[(9.0, 18.0), (12.0, 21.0), (15.0, 18.0)]);
            line(p, &[(6.0, 9.0), (3.0, 12.0), (6.0, 15.0)]);
            line(p, &[(18.0, 9.0), (21.0, 12.0), (18.0, 15.0)]);
        }
        Icon::Tool(ToolGlyph::Height) => {
            line(p, &[(12.0, 3.0), (12.0, 21.0)]);
            line(p, &[(7.5, 7.5), (12.0, 3.0), (16.5, 7.5)]);
            line(p, &[(7.5, 16.5), (12.0, 21.0), (16.5, 16.5)]);
        }
        Icon::Tool(ToolGlyph::Pan) => {
            let (cx, cy) = at(12.0, 15.0);
            p.arc(cx, cy, 9.0 * k, w, (200.0f32).to_radians(), (140.0f32).to_radians(), rgb);
            line(p, &[(1.6, 8.0), (3.5, 12.0), (7.6, 10.6)]);
            line(p, &[(22.4, 8.0), (20.5, 12.0), (16.4, 10.6)]);
            p.circle(at(12.0, 15.0).0, at(12.0, 15.0).1, 2.0 * k, rgb);
        }
        Icon::Tool(ToolGlyph::Reset) => {
            let (cx, cy) = at(12.0, 12.0);
            p.arc(cx, cy, 7.5 * k, w, (-60.0f32).to_radians(), (290.0f32).to_radians(), rgb);
            let tip = at(15.75, 5.5);
            p.triangle(tip, at(19.5, 1.8), at(20.6, 8.6), rgb);
        }
        Icon::Back => {
            line(p, &[(20.0, 12.0), (4.5, 12.0)]);
            line(p, &[(11.0, 5.0), (4.0, 12.0), (11.0, 19.0)]);
        }
        Icon::Backspace => {
            line(p, &[(8.5, 5.0), (20.5, 5.0), (20.5, 19.0), (8.5, 19.0), (3.0, 12.0), (8.5, 5.0)]);
            line(p, &[(11.5, 9.0), (17.0, 15.0)]);
            line(p, &[(17.0, 9.0), (11.5, 15.0)]);
        }
        Icon::Check => line(p, &[(5.0, 12.5), (9.5, 17.0), (19.0, 7.0)]),
        Icon::Computer => {
            let (ox, oy) = at(3.0, 4.0);
            p.outline(ox - w * 0.5, oy - w * 0.5, 18.0 * k + w, 13.0 * k + w, 2.0 * k, w, rgb);
            line(p, &[(12.0, 17.5), (12.0, 20.0)]);
            line(p, &[(8.0, 20.5), (16.0, 20.5)]);
        }
        Icon::ChevronRight => line(p, &[(9.0, 5.5), (15.5, 12.0), (9.0, 18.5)]),
    }
}
