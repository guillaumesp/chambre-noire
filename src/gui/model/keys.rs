//! What differs on the keyboard and the mouse of a Mac.
use eframe::egui::{Event, PointerButton};
use std::borrow::Cow;

/// A text that names keys, with those of this computer.
pub fn keys(text: &str) -> Cow<'_, str> {
    named(text, cfg!(target_os = "macos"))
}

fn named(text: &str, mac: bool) -> Cow<'_, str> {
    if mac { text.replace("Ctrl", "Cmd").replace("Alt", "Option").into() } else { text.into() }
}

/// A click with Ctrl held is a right click on a Mac, where the mouse may have a single button.
#[derive(Default)]
pub struct RightClick {
    held: bool,
}

impl RightClick {
    pub fn translate(&mut self, events: &mut [Event]) {
        for e in events {
            if let Event::PointerButton { button, pressed, modifiers, .. } = e
                && *button == PointerButton::Primary
            {
                // Released as it was pressed, even if Ctrl was let go of in between.
                let right = if *pressed { modifiers.ctrl } else { self.held };
                self.held = *pressed && right;
                if right {
                    *button = PointerButton::Secondary;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Modifiers, Pos2};

    #[test]
    fn a_mac_has_its_own_names() {
        assert_eq!(named("Rétablir (Ctrl+Maj+Z)", true), "Rétablir (Cmd+Maj+Z)");
        assert_eq!(named("Ctrl+C / Ctrl+V", true), "Cmd+C / Cmd+V");
        assert_eq!(named("Ou maintenez Alt en peignant", true), "Ou maintenez Option en peignant");
        assert_eq!(named("Ctrl+Maj+Z, Alt", false), "Ctrl+Maj+Z, Alt");
    }

    #[test]
    fn a_click_with_ctrl_is_a_right_click_until_released() {
        let click = |pressed, modifiers| Event::PointerButton { pos: Pos2::ZERO, button: PointerButton::Primary, pressed, modifiers };
        let mut events = [
            click(true, Modifiers::CTRL),
            click(false, Modifiers::NONE),
            click(true, Modifiers::NONE),
            click(false, Modifiers::CTRL),
            click(true, Modifiers::MAC_CMD),
        ];
        let mut r = RightClick::default();
        // One by one, as they come in different frames.
        events.iter_mut().for_each(|e| r.translate(std::slice::from_mut(e)));
        let right: Vec<bool> = events.iter().map(|e| matches!(e, Event::PointerButton { button: PointerButton::Secondary, .. })).collect();
        assert_eq!(right, [true, true, false, false, false]);
    }
}
