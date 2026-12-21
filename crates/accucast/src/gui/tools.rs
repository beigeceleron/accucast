//! The Tools window: what there is to see of a running console besides its picture, a tab
//! each, in a window of its own beside the picture's ([`super::side`]).
//!
//! - Output ([`Output`]): what accucast says, and beside it what the console sends down
//!   its serial port.
//! - Host performance and Dreamcast performance ([`Performance`]): how well this host
//!   emulates the console, and what the console itself is doing.
//! - Registers ([`RegistersTab`]): the CPU's, the FPU's and some of the hardware's.
//!
//! Both are read every frame, shown or not, so a tab is up to date when it is turned to.

use super::output::Output;
use super::performance::Performance;
use super::registers::RegistersTab;
use super::side::Panel;
use imgui::{Condition, WindowFlags};

#[derive(Default)]
pub struct Tools {
    output: Output,
    performance: Performance,
    registers: RegistersTab,
}

impl Panel for Tools {
    fn draw(&mut self, ui: &imgui::Ui) {
        self.output.read();
        self.performance.read();
        self.registers.read();
        let flags = WindowFlags::NO_DECORATION | WindowFlags::NO_MOVE | WindowFlags::NO_SAVED_SETTINGS | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS;
        ui.window("tools").position([0.0, 0.0], Condition::Always).size(ui.io().display_size, Condition::Always).flags(flags).build(|| {
            let Some(_bar) = ui.tab_bar("tabs") else { return };
            if let Some(_tab) = ui.tab_item(tr_id!("tools.output")) {
                self.output.show(ui);
            }
            if let Some(_tab) = ui.tab_item(tr_id!("tools.host")) {
                ui.child_window("host").build(|| self.performance.show_host(ui));
            }
            if let Some(_tab) = ui.tab_item(tr_id!("tools.console")) {
                ui.child_window("console").build(|| self.performance.show_console(ui));
            }
            if let Some(_tab) = ui.tab_item(tr_id!("tools.registers")) {
                ui.child_window("registers").build(|| self.registers.show(ui));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window draws its tabs, the first one's content under them.
    #[test]
    fn the_tabs_draw() {
        let (mut ui, _) = crate::gui::ui::Ui::new(None);
        let mut tools = Tools::default();
        ui.frame_of([800.0, 600.0], [1.0, 1.0], |ui| tools.draw(ui));
        let o = ui.frame_of([800.0, 600.0], [1.0, 1.0], |ui| tools.draw(ui)).0;
        assert!(!o.draws.is_empty());
    }
}
