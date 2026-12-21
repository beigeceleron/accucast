//! A VMU window: the screen of the VMU in a controller's first slot (the one at its
//! front), in a window of its own beside the picture's ([`super::side`]). There is one
//! for each port with a VMU in the console that runs ([`super::menu::Side::listed`]), and
//! it says which controller and slot its VMU is in and what card it has.
//!
//! It shows the 48x32 dots of the picture the program last sent, as the player sees
//! them: in a controller's slot a VMU is upside down, so programs send their pictures
//! turned half round (Shinobi's `pdLcdGetDirection`), and the window turns what was sent
//! half round again. The first byte's top bit, the top left dot as sent
//! ([`Screen::dot`]), is the bottom right dot here. Above it, where the VMU is and
//! whether its beeper is on: the VMU makes no sound here.
//!
//! What it shows is a reading the run publishes ([`crate::vmu`]), taken whenever it has
//! changed and, while the console is paused, where it stands.

use super::side::Panel;
use crate::vmu::{self, Screen};
use imgui::{Condition, WindowFlags};

pub struct VmuWindow {
    /// The port of the controller the VMU is in (0: A), in its first slot.
    port: usize,
    /// The reading shown: none yet, a console without a VMU in A1, or its screen.
    shown: Option<Option<Screen>>,
    /// The number of the reading shown.
    have: u64,
    /// The VMU's card in words ([`vmu::card`]), said after where it is.
    card: String,
}

/// The LCD's colours: its ground, and a dot that is on.
const GROUND: [f32; 4] = [0.60, 0.68, 0.58, 1.0];
const DOT: [f32; 4] = [0.08, 0.12, 0.14, 1.0];
/// The beeper's mark, on and off.
const BEEP_ON: [f32; 4] = [1.0, 0.72, 0.2, 1.0];
const BEEP_OFF: [f32; 4] = [0.35, 0.35, 0.35, 1.0];
/// Points of ground around the dots.
const EDGE: f32 = 6.0;

/// The side of a dot, in whole points, for the screen to fit in `room` with its edge.
fn dot_size(room: [f32; 2]) -> f32 {
    ((room[0] - 2.0 * EDGE) / Screen::WIDTH as f32).min((room[1] - 2.0 * EDGE) / Screen::HEIGHT as f32).floor().max(1.0)
}

impl VmuWindow {
    /// The window of the VMU in the first slot of `port`'s controller.
    pub fn new(port: usize) -> Self {
        VmuWindow { port, shown: None, have: 0, card: String::new() }
    }

    /// Take a newer reading if there is one.
    pub fn read(&mut self) {
        if let Some((n, s)) = vmu::newer(self.port, self.have) {
            (self.have, self.shown) = (n, Some(s));
            self.card = vmu::card(self.port);
        }
    }

    pub fn show(&self, ui: &imgui::Ui) {
        let place = tr!("vmu.place", port = vmu::letter(self.port));
        let screen = match &self.shown {
            None => return ui.text_disabled(tr!("common.no_console_yet")),
            Some(None) => return ui.text_disabled(tr!("vmu.none", place = place)),
            Some(Some(s)) => s,
        };
        // Where the VMU is and what card it has, then the beeper: a mark and what it was
        // last set to.
        ui.text(place);
        if !self.card.is_empty() {
            ui.same_line();
            ui.text_disabled(&self.card);
        }
        ui.same_line_with_spacing(0.0, 18.0);
        let on = screen.beeping();
        let line = ui.text_line_height();
        let at = ui.cursor_screen_pos();
        ui.get_window_draw_list().add_circle([at[0] + line / 2.0, at[1] + line / 2.0], line * 0.32, if on { BEEP_ON } else { BEEP_OFF }).filled(true).build();
        ui.set_cursor_screen_pos([at[0] + line * 1.2, at[1]]);
        if on {
            ui.text_colored(BEEP_ON, tr!("vmu.beeper_on", value = format_args!("{:04x}", screen.beep & 0xFFFF)));
        } else {
            ui.text_disabled(tr!("vmu.beeper_off"));
        }

        // The screen: as large as whole points a dot allow, in the middle of the room left.
        let (at, room) = (ui.cursor_screen_pos(), ui.content_region_avail());
        let d = dot_size(room);
        let size = [Screen::WIDTH as f32 * d + 2.0 * EDGE, Screen::HEIGHT as f32 * d + 2.0 * EDGE];
        let corner = [at[0] + ((room[0] - size[0]) / 2.0).floor().max(0.0), at[1]];
        let draw = ui.get_window_draw_list();
        draw.add_rect(corner, [corner[0] + size[0], corner[1] + size[1]], GROUND).filled(true).rounding(3.0).build();
        // A line of ground between dots once they are large enough to spare it.
        let gap = if d >= 4.0 { 1.0 } else { 0.0 };
        for y in 0..Screen::HEIGHT {
            for x in (0..Screen::WIDTH).filter(|&x| screen.dot(x, y)) {
                // Turned half round: the dot sent first is the last one here.
                let (x, y) = (Screen::WIDTH - 1 - x, Screen::HEIGHT - 1 - y);
                let p = [corner[0] + EDGE + x as f32 * d, corner[1] + EDGE + y as f32 * d];
                draw.add_rect(p, [p[0] + d - gap, p[1] + d - gap], DOT).filled(true).build();
            }
        }
        ui.dummy(size);
    }
}

impl Panel for VmuWindow {
    fn draw(&mut self, ui: &imgui::Ui) {
        self.read();
        let flags = WindowFlags::NO_DECORATION | WindowFlags::NO_MOVE | WindowFlags::NO_SAVED_SETTINGS | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS;
        ui.window("vmu").position([0.0, 0.0], Condition::Always).size(ui.io().display_size, Condition::Always).flags(flags).build(|| self.show(ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::ui::{Overlay, Ui};

    const SIZE: [f32; 2] = [432.0, 372.0];

    /// What the window draws for `shown`.
    fn drawn(ui: &mut Ui, shown: Option<Option<Screen>>) -> Overlay {
        let w = VmuWindow { shown, ..VmuWindow::new(0) };
        let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], Condition::Always).size(SIZE, Condition::Always).build(|| w.show(ui));
        ui.frame_of(SIZE, [1.0, 1.0], frame);
        let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], Condition::Always).size(SIZE, Condition::Always).build(|| w.show(ui));
        ui.frame_of(SIZE, [1.0, 1.0], frame).0
    }

    fn screen(dots: &[(usize, usize)], beep: u32) -> Screen {
        let mut lcd = [0u8; 192];
        for &(x, y) in dots {
            lcd[y * 6 + x / 8] |= 0x80 >> (x % 8);
        }
        Screen { lcd, beep }
    }

    /// A dot is drawn half round from where it was sent: the last byte's bottom bit top
    /// left, the first byte's top bit bottom right, each dot a whole number of points from
    /// the next.
    #[test]
    fn dots_are_drawn_half_round_from_where_they_were_sent() {
        let (mut ui, _) = Ui::new(None);
        let mut corners = |dots: &[(usize, usize)]| drawn(&mut ui, Some(Some(screen(dots, 0)))).vertices.iter().map(|v| v.pos.map(f32::to_bits)).collect::<Vec<_>>();
        let blank = corners(&[]);
        // What a dot adds to the picture: its square's corners.
        let mut added = |dots: &[(usize, usize)]| {
            let c: Vec<[f32; 2]> = corners(dots).into_iter().filter(|c| !blank.contains(c)).map(|c| c.map(f32::from_bits)).collect();
            assert!(!c.is_empty(), "{dots:?} drew nothing");
            let span = |k: usize| c.iter().map(|p| p[k]).fold((f32::MAX, f32::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
            (span(0), span(1))
        };
        // Named by where they show: the picture's last dot as sent shows first.
        let (first, right, down, last) = (added(&[(47, 31)]), added(&[(0, 31)]), added(&[(47, 0)]), added(&[(0, 0)]));
        // The size of a dot's square (less its line of ground) says the step.
        let d = first.0.1 - first.0.0 + 1.0;
        assert!(d >= 4.0 && d.fract() == 0.0, "{d}");
        assert_eq!((right.0.0 - first.0.0, right.1.0 - first.1.0), (47.0 * d, 0.0));
        assert_eq!((down.0.0 - first.0.0, down.1.0 - first.1.0), (0.0, 31.0 * d));
        assert_eq!((last.0.0 - first.0.0, last.1.0 - first.1.0), (47.0 * d, 31.0 * d));
        // The whole screen is in the window, the picture's first dot in its upper left.
        assert!(first.0.0 > 0.0 && first.1.0 > 0.0 && last.0.1 < SIZE[0] && last.1.1 < SIZE[1], "{first:?} {last:?}");
        // Two dots in one byte: bit 0 shows left of bit 1.
        let second = added(&[(46, 31)]);
        assert_eq!(second.0.0 - first.0.0, d);
    }

    /// The beeper's mark differs on and off, and only the first wave's bytes turn it on.
    #[test]
    fn the_beeper_shows() {
        let (mut ui, _) = Ui::new(None);
        let off = drawn(&mut ui, Some(Some(screen(&[], 0))));
        let on = drawn(&mut ui, Some(Some(screen(&[], 0x65F0))));
        let second = drawn(&mut ui, Some(Some(screen(&[], 0x65F0_0000))));
        assert!(on != off);
        assert!(second == off);
    }

    /// The window says which controller its VMU is in, with a VMU there and without.
    #[test]
    fn the_window_names_its_controller() {
        let (mut ui, _) = Ui::new(None);
        let mut of = |port: usize, shown| {
            let w = VmuWindow { shown, ..VmuWindow::new(port) };
            let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], Condition::Always).size(SIZE, Condition::Always).build(|| w.show(ui));
            ui.frame_of(SIZE, [1.0, 1.0], frame);
            let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], Condition::Always).size(SIZE, Condition::Always).build(|| w.show(ui));
            ui.frame_of(SIZE, [1.0, 1.0], frame).0
        };
        let blank = Some(Some(screen(&[], 0)));
        assert!(of(0, blank) != of(1, blank));
        assert!(of(0, Some(None)) != of(1, Some(None)));
        assert!(of(0, blank) == of(0, blank));
    }

    /// The card's name is said with a VMU there, and not without one.
    #[test]
    fn the_window_names_its_card() {
        let (mut ui, _) = Ui::new(None);
        let mut of = |card: &str, shown| {
            let w = VmuWindow { shown, card: card.into(), ..VmuWindow::new(1) };
            let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], Condition::Always).size(SIZE, Condition::Always).build(|| w.show(ui));
            ui.frame_of(SIZE, [1.0, 1.0], frame);
            let frame = |ui: &imgui::Ui| ui.window("w").position([0.0, 0.0], Condition::Always).size(SIZE, Condition::Always).build(|| w.show(ui));
            ui.frame_of(SIZE, [1.0, 1.0], frame).0
        };
        let blank = Some(Some(screen(&[], 0)));
        let (none, named) = (of("", blank), of("jgr.vmu", blank));
        // Seven letters more, two triangles each.
        assert_eq!(named.indices.len(), none.indices.len() + 7 * 6);
        assert!(of("jgr.vmu", Some(None)) == of("", Some(None)));
    }

    /// With no console, or none with a VMU, the window says so and draws no screen.
    #[test]
    fn no_screen_without_a_vmu() {
        let (mut ui, _) = Ui::new(None);
        let (none, no_vmu, blank) = (drawn(&mut ui, None), drawn(&mut ui, Some(None)), drawn(&mut ui, Some(Some(screen(&[], 0)))));
        assert!(!none.vertices.is_empty() && !no_vmu.vertices.is_empty());
        assert!(none != no_vmu && no_vmu != blank);
        // The whole window draws too (whatever reading the program has).
        let mut w = VmuWindow::new(0);
        assert!(!ui.frame_of(SIZE, [1.0, 1.0], |ui| w.draw(ui)).0.draws.is_empty());
    }

    /// The dots fit the room, a whole number of points each, never less than one.
    #[test]
    fn a_dot_is_whole_points() {
        assert_eq!(dot_size([432.0, 372.0]), 8.0);
        assert_eq!(dot_size([48.0 * 5.0 + 12.0, 1000.0]), 5.0);
        assert_eq!(dot_size([1000.0, 32.0 * 3.0 + 12.0 + 2.9]), 3.0);
        assert_eq!(dot_size([10.0, 10.0]), 1.0);
    }
}
