//! The text output window: what the program says ([`crate::log`]), as the terminal shows
//! it. The console's serial output is among it (`  serial <seconds> s: ...`), with what
//! was booted, saved and loaded and where the host's time goes.
//!
//! It follows the newest line until the list is scrolled up, and again once it is
//! scrolled back to the end.

use super::side::Panel;
use imgui::Condition;

pub struct Output {
    lines: Vec<String>,
    /// The number of the next line to take from the log.
    next: u64,
    /// Keep the newest line in view.
    follow: bool,
}

impl Default for Output {
    fn default() -> Self {
        Self { lines: Vec::new(), next: 0, follow: true }
    }
}

impl Output {
    /// Take the lines said since the last frame.
    fn read(&mut self) {
        let lines = &mut self.lines;
        self.next = crate::log::since(self.next, |l| lines.push(l.to_string()));
        if let Some(over) = self.lines.len().checked_sub(crate::log::KEEP) {
            self.lines.drain(..over);
        }
    }
}

impl Panel for Output {
    fn draw(&mut self, ui: &imgui::Ui) {
        self.read();
        self.show(ui);
    }
}

impl Output {
    /// The list as it is, filling the window.
    fn show(&mut self, ui: &imgui::Ui) {
        let flags = imgui::WindowFlags::NO_DECORATION | imgui::WindowFlags::NO_MOVE | imgui::WindowFlags::NO_SAVED_SETTINGS | imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS;
        ui.window("output").position([0.0, 0.0], Condition::Always).size(ui.io().display_size, Condition::Always).flags(flags).build(|| {
            ui.checkbox("Follow", &mut self.follow);
            ui.same_line();
            if ui.button("Clear") {
                self.lines.clear();
            }
            ui.same_line();
            if ui.button("Copy all") {
                ui.set_clipboard_text(self.lines.join("\n"));
            }
            ui.same_line();
            ui.text_disabled(format!("{} lines", self.lines.len()));
            ui.separator();
            ui.child_window("lines").horizontal_scrollbar(true).build(|| {
                // Only the lines in view are drawn.
                let mut clip = imgui::ListClipper::new(self.lines.len() as i32).begin(ui);
                while clip.step() {
                    for i in clip.display_start()..clip.display_end() {
                        ui.text(&self.lines[i as usize]);
                    }
                }
                // The wheel takes the list off the end, and brings it back to it.
                let wheel = if ui.is_window_hovered() { ui.io().mouse_wheel } else { 0.0 };
                if wheel > 0.0 {
                    self.follow = false;
                } else if wheel < 0.0 && ui.scroll_y() >= ui.scroll_max_y() {
                    self.follow = true;
                }
                if self.follow {
                    ui.set_scroll_y(ui.scroll_max_y());
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::ui::Ui;

    /// A line in the list is a line drawn: its letters, two triangles each.
    #[test]
    fn lines_are_drawn() {
        let (mut ui, _) = Ui::new(None);
        let mut drawn = |lines: &[&str]| {
            let mut o = Output { lines: lines.iter().map(|l| l.to_string()).collect(), next: 0, follow: true };
            ui.frame_of([800.0, 600.0], [1.0, 1.0], |ui| o.show(ui));
            ui.frame_of([800.0, 600.0], [1.0, 1.0], |ui| o.show(ui)).0.indices.len()
        };
        let (none, one) = (drawn(&[]), drawn(&["abcdefgh"]));
        assert_eq!(one, none + 8 * 6);
        // Thousands of lines cost no more than the ones in view.
        let many: Vec<&str> = std::iter::repeat_n("abcdefgh", 5000).collect();
        assert!(drawn(&many) < none + 100 * 8 * 6);
    }

    /// What is said reaches the list once. (Other tests say things too.)
    #[test]
    fn what_is_said_is_read_once() {
        let mut o = Output::default();
        o.read();
        say!("output-test a line");
        o.read();
        o.read();
        assert_eq!(o.lines.iter().filter(|l| *l == "output-test a line").count(), 1);
    }
}
