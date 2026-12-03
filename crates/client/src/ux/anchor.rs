//! The menu's own pose. While any menu surface is on screen, or a slider
//! or tool is held, the bar, sheet, and tools stay where they were when
//! they appeared, so dragging moves the screen and not the controls. A
//! recenter or location reset brings them back to the screen.

use crate::grab::Screen;

#[derive(Default)]
pub struct ChromeAnchor {
    pinned: Option<Screen>,
    relocations: u32,
}

impl ChromeAnchor {
    /// The screen the menu is laid out against this frame.
    pub fn update(&mut self, shown: bool, screen: &Screen, relocations: u32) -> Screen {
        if !shown || relocations != self.relocations {
            self.pinned = None;
            self.relocations = relocations;
        }
        if !shown {
            return *screen;
        }
        *self.pinned.get_or_insert(*screen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grab::Vec3;

    fn moved(screen: &Screen, dz: f32) -> Screen {
        let mut next = *screen;
        next.center = Vec3::new(next.center.x, next.center.y, next.center.z + dz);
        next
    }

    #[test]
    fn the_menu_holds_still_while_the_screen_moves_and_returns_on_recenter() {
        let start = crate::grab::Controls::new(16.0 / 9.0, true).screen;
        let mut anchor = ChromeAnchor::default();
        assert_eq!(anchor.update(true, &start, 0).center.z, start.center.z);
        let pushed = moved(&start, -3.0);
        assert_eq!(anchor.update(true, &pushed, 0).center.z, start.center.z, "held while shown");
        assert_eq!(anchor.update(true, &pushed, 1).center.z, pushed.center.z, "recenter re-anchors");
        let again = moved(&pushed, 1.0);
        assert_eq!(anchor.update(false, &again, 1).center.z, again.center.z, "hidden follows the screen");
        assert_eq!(anchor.update(true, &moved(&again, 2.0), 1).center.z, again.center.z + 2.0);
    }
}
