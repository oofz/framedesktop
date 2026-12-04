//! The menu bar under the screen and the placement tools above it.

use super::icons::ToolGlyph;
use super::m3;
use super::paint::Painter;
use crate::settings::ClientSettings;
use crate::ui::{Hit, LayoutTool, MenuItem, UiModel};

pub use super::toolstrip::{indicator_origin, TOOLS_REST};

/// Title and optional value for a bar item.
pub fn bar_caption(item: MenuItem, settings: &ClientSettings, vr_label: &str) -> (String, String) {
    match item {
        MenuItem::Quality => ("Quality".to_string(), super::sheet::quality_name(settings.preset).to_string()),
        MenuItem::LaunchSteamVr => (short_vr(vr_label), String::new()),
        MenuItem::Stats => ("Stats".to_string(), if settings.show_stats { "On" } else { "Off" }.to_string()),
        other => (other.label().to_string(), String::new()),
    }
}

pub fn short_vr(label: &str) -> String {
    match label {
        "Launching SteamVR..." => "Launching".to_string(),
        "Returning to desktop..." => "Returning".to_string(),
        "Return to VR" => "Return".to_string(),
        "Launch SteamVR" => "SteamVR".to_string(),
        "In VR" => "In VR".to_string(),
        other => other.chars().take(10).collect(),
    }
}

pub fn render_bar(p: &mut Painter, model: &UiModel, settings: &ClientSettings, vr_label: &str) {
    let built: Vec<(String, String, bool)> = MenuItem::ALL
        .iter()
        .map(|item| {
            let (title, detail) = bar_caption(*item, settings, vr_label);
            (title, detail, *item == MenuItem::LaunchSteamVr)
        })
        .collect();
    let entries: Vec<super::barstrip::Entry> = built
        .iter()
        .map(|(title, detail, accent)| super::barstrip::Entry { title, detail, accent: *accent })
        .collect();
    let hot = match model.hovered {
        Some(Hit::Bar { index, .. }) => Some(index),
        _ => None,
    };
    let selected = if model.settings_open { None } else { Some(model.selected_item().index()) };
    super::barstrip::render(p, &entries, hot, selected, model.pressed);
}

/// Placement tool row: the tool being held, the one under the ray, and
/// whether the trigger is down on that one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ToolIcons {
    pub active: Option<LayoutTool>,
    pub hovered: Option<LayoutTool>,
    pub pressed: bool,
}

impl ToolIcons {
    /// Hover and pressed only while no tool is held; a held tool is active.
    pub fn new(held: Option<LayoutTool>, under_ray: Option<LayoutTool>, trigger: bool) -> Self {
        let hovered = under_ray.filter(|_| held.is_none());
        Self { active: held, hovered, pressed: hovered.is_some() && trigger }
    }
}

pub fn render_bar_hint(p: &mut Painter, alpha: f32) {
    super::barstrip::render_hint(p, alpha);
}

pub fn render_tools(p: &mut Painter, tools: ToolIcons) {
    super::toolstrip::render(
        p,
        super::toolstrip::Tools {
            active: tools.active.map(glyph),
            hovered: tools.hovered.map(glyph),
            pressed: tools.pressed,
        },
    );
}

pub fn render_tools_hint(p: &mut Painter, alpha: f32) {
    super::toolstrip::render_hint(p, alpha);
}

fn glyph(tool: LayoutTool) -> ToolGlyph {
    match tool {
        LayoutTool::Distance => ToolGlyph::Distance,
        LayoutTool::Move => ToolGlyph::Move,
        LayoutTool::Height => ToolGlyph::Height,
        LayoutTool::Pan => ToolGlyph::Pan,
        LayoutTool::Reset => ToolGlyph::Reset,
    }
}
