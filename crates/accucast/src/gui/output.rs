//! The Tools window's Output tab: what the program says ([`crate::log`]), in two lists
//! side by side. On the left what accucast itself says (what was booted, saved and loaded,
//! where the host's time goes, what went wrong); on the right what the emulated console
//! sends down its serial port, each line with the console time it was complete at.
//! (The terminal has the two together, in the order they came.) The bar between the
//! lists can be dragged.
//!
//! Each list follows its newest line until it is scrolled up, and again once it is
//! scrolled back to the end.

use crate::log::Source;
use imgui::TableFlags;

/// One of the two lists.
struct Pane {
    lines: Vec<String>,
    /// Keep the newest line in view.
    follow: bool,
}

impl Default for Pane {
    fn default() -> Self {
        Self { lines: Vec::new(), follow: true }
    }
}

#[derive(Default)]
pub struct Output {
    accucast: Pane,
    serial: Pane,
    /// The number of the next line to take from the log.
    next: u64,
}

impl Output {
    /// Take the lines said since the last frame, each into its list.
    pub fn read(&mut self) {
        let (accucast, serial) = (&mut self.accucast.lines, &mut self.serial.lines);
        self.next = crate::log::since(self.next, |source, l| {
            match source {
                Source::Accucast => &mut *accucast,
                Source::Serial => &mut *serial,
            }
            .push(l.to_string())
        });
        for lines in [accucast, serial] {
            if let Some(over) = lines.len().checked_sub(crate::log::KEEP) {
                lines.drain(..over);
            }
        }
    }

    /// The two lists as they are, filling what is left of the window they are drawn in.
    pub fn show(&mut self, ui: &imgui::Ui) {
        let flags = TableFlags::RESIZABLE | TableFlags::BORDERS_INNER_V | TableFlags::SIZING_STRETCH_SAME | TableFlags::NO_SAVED_SETTINGS;
        let Some(_t) = ui.begin_table_with_flags("output", 2, flags) else { return };
        ui.table_next_column();
        ui.child_window("accucast").build(|| self.accucast.show(ui, tr!("output.accucast")));
        ui.table_next_column();
        ui.child_window("serial").build(|| self.serial.show(ui, tr!("output.serial")));
    }
}

impl Pane {
    /// The list under its name, filling the (child) window it is drawn in.
    fn show(&mut self, ui: &imgui::Ui, name: &str) {
        ui.text(name);
        ui.same_line();
        ui.text_disabled(tr!("output.lines", count = self.lines.len()));
        ui.checkbox(tr!("output.follow"), &mut self.follow);
        ui.same_line();
        if ui.button(tr!("output.clear")) {
            self.lines.clear();
        }
        ui.same_line();
        if ui.button(tr!("output.copy_all")) {
            ui.set_clipboard_text(self.lines.join("\n"));
        }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::ui::Ui;

    fn output(accucast: &[&str], serial: &[&str]) -> Output {
        let pane = |lines: &[&str]| Pane { lines: lines.iter().map(|l| l.to_string()).collect(), follow: true };
        Output { accucast: pane(accucast), serial: pane(serial), next: 0 }
    }

    /// A line in either list is a line drawn: its letters, two triangles each.
    #[test]
    fn lines_are_drawn() {
        let (mut ui, _) = Ui::new(None);
        let mut drawn = |accucast: &[&str], serial: &[&str]| {
            let mut o = output(accucast, serial);
            let frame = |ui: &imgui::Ui| ui.window("w").size([800.0, 600.0], imgui::Condition::Always).build(|| o.show(ui));
            ui.frame_of([800.0, 600.0], [1.0, 1.0], frame);
            let frame = |ui: &imgui::Ui| ui.window("w").size([800.0, 600.0], imgui::Condition::Always).build(|| o.show(ui));
            ui.frame_of([800.0, 600.0], [1.0, 1.0], frame).0.indices.len()
        };
        let none = drawn(&[], &[]);
        assert_eq!(drawn(&["abcdefgh"], &[]), none + 8 * 6);
        assert_eq!(drawn(&[], &["abcdefgh"]), none + 8 * 6);
        assert_eq!(drawn(&["abcdefgh"], &["abcd"]), none + 12 * 6);
        // Thousands of lines cost no more than the ones in view.
        let many: Vec<&str> = std::iter::repeat_n("abcdefgh", 5000).collect();
        assert!(drawn(&many, &many) < none + 2 * 100 * 8 * 6);
    }

    /// The two lists are side by side: the console's line is drawn in the right half,
    /// accucast's in the left, at the same height.
    #[test]
    fn the_lists_are_side_by_side() {
        let (mut ui, _) = Ui::new(None);
        let mut corners = |accucast: &[&str], serial: &[&str]| {
            let mut o = output(accucast, serial);
            let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], imgui::Condition::Always).size([800.0, 600.0], imgui::Condition::Always).build(|| o.show(ui));
            ui.frame_of([800.0, 600.0], [1.0, 1.0], frame);
            let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], imgui::Condition::Always).size([800.0, 600.0], imgui::Condition::Always).build(|| o.show(ui));
            ui.frame_of([800.0, 600.0], [1.0, 1.0], frame).0.vertices.iter().map(|v| v.pos.map(f32::to_bits)).collect::<Vec<_>>()
        };
        // What a line adds to the picture: the corners that are not there without it (its
        // letters, and its list's count of lines).
        let none = corners(&[], &[]);
        let mut added = |accucast: &[&str], serial: &[&str]| corners(accucast, serial).into_iter().filter(|c| !none.contains(c)).map(|c| c.map(f32::from_bits)).collect::<Vec<_>>();
        let (left, right) = (added(&["abcdefgh"], &[]), added(&[], &["abcdefgh"]));
        assert!(left.len() >= 8 * 4 && right.len() >= 8 * 4);
        let span = |c: &[[f32; 2]], k: usize| c.iter().map(|p| p[k]).fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
        // (The window is 800 across: each list has a half, less the window's edge.)
        assert!(span(&left, 0).1 < 390.0 && span(&right, 0).0 > 390.0, "{:?} {:?}", span(&left, 0), span(&right, 0));
        assert_eq!(span(&left, 1), span(&right, 1));
    }

    /// What is said reaches accucast's list once, and what the console sent the other.
    /// (Other tests say things too.)
    #[test]
    fn what_is_said_is_read_once() {
        let mut o = Output::default();
        o.read();
        say!("output-test a line");
        crate::log::serial(1.0, "output-test from the console");
        o.read();
        o.read();
        let count = |p: &Pane, what: &str| p.lines.iter().filter(|l| l.contains(what)).count();
        assert_eq!((count(&o.accucast, "output-test a line"), count(&o.serial, "output-test a line")), (1, 0));
        assert_eq!((count(&o.accucast, "output-test from"), count(&o.serial, "output-test from")), (0, 1));
        assert_eq!(o.serial.lines.iter().find(|l| l.contains("output-test from")).map(String::as_str), Some("   1.0000 s: output-test from the console"));
    }
}
