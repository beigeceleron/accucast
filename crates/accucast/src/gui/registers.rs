//! The Tools window's Registers tab: the CPU's and FPU's registers and some of the
//! hardware's ([`crate::regs`]).
//!
//! While the console runs they are a sample, taken four times a second. While it is
//! paused (or has stopped) the window has them read where it stands, so they are exactly
//! the console's: the tab says which, by whether the reading's cycle still moves.

use crate::regs::{self, Registers};
use accucast_core::sh4::{fpscr, sr};
use std::time::Instant;

#[derive(Default)]
pub struct RegistersTab {
    shown: Option<Registers>,
    /// The number of the reading shown.
    have: u64,
    /// When the reading's cycle last moved.
    moved: Option<Instant>,
}

/// A name and its value in two cells of the current table row.
fn cell(ui: &imgui::Ui, name: &str, value: String) {
    ui.table_next_column();
    ui.text_disabled(name);
    ui.table_next_column();
    ui.text(value);
}

/// `names` and `values` as a table `across` pairs wide.
fn grid(ui: &imgui::Ui, id: &str, across: usize, pairs: &[(String, String)]) {
    let Some(_t) = ui.begin_table(id, across * 2) else { return };
    for row in pairs.chunks(across) {
        ui.table_next_row();
        for (name, value) in row {
            cell(ui, name, value.clone());
        }
    }
}

impl RegistersTab {
    /// Take a newer reading if there is one.
    pub fn read(&mut self) {
        if let Some((n, r)) = regs::newer(self.have) {
            if self.shown.as_ref().is_none_or(|s| s.cycles != r.cycles) {
                self.moved = Some(Instant::now());
            }
            (self.have, self.shown) = (n, Some(r));
        }
    }

    pub fn show(&mut self, ui: &imgui::Ui) {
        let Some(r) = &self.shown else {
            ui.text_disabled(tr!("common.no_console_yet"));
            return;
        };
        let hz = accucast_core::spg::CPU_HZ as f64;
        let stopped = self.moved.is_none_or(|t| t.elapsed().as_secs_f64() > 0.6);
        let seconds = format_args!("{:.4}", r.cycles as f64 / hz);
        ui.text(if r.line.1 {
            tr!("registers.at_second_field", cycle = r.cycles, seconds = seconds, step = r.steps, line = r.line.0)
        } else {
            tr!("registers.at", cycle = r.cycles, seconds = seconds, step = r.steps, line = r.line.0)
        });
        if stopped {
            ui.text_colored([0.5, 0.9, 0.5, 1.0], tr!("registers.stopped"));
        } else {
            ui.text_disabled(tr!("registers.running"));
        }
        let hex = |v: u32| format!("{v:08x}");
        let flag = |on: bool, name: &str| if on { name.to_uppercase() } else { name.to_lowercase() };

        if ui.collapsing_header(tr_id!("registers.cpu"), imgui::TreeNodeFlags::DEFAULT_OPEN) {
            let main = [("PC", r.pc), ("PR", r.pr), ("SR", r.sr), ("GBR", r.gbr), ("VBR", r.vbr), ("MACH", r.mach), ("MACL", r.macl), ("SSR", r.ssr), ("SPC", r.spc), ("SGR", r.sgr), ("DBR", r.dbr)];
            grid(ui, "main", 4, &main.map(|(n, v)| (n.to_string(), hex(v))));
            // SR's fields: a set flag in capitals.
            ui.text(format!(
                "SR: {} {} {} {} {} {} {} {}  IMASK {}{}",
                flag(r.sr & sr::MD != 0, "md"),
                flag(r.sr & sr::RB != 0, "rb"),
                flag(r.sr & sr::BL != 0, "bl"),
                flag(r.sr & sr::FD != 0, "fd"),
                flag(r.sr & sr::M != 0, "m"),
                flag(r.sr & sr::Q != 0, "q"),
                flag(r.sr & sr::S != 0, "s"),
                flag(r.sr & sr::T != 0, "t"),
                (r.sr >> sr::IMASK_SHIFT) & 0xF,
                if r.sleeping { tr!("registers.asleep") } else { "" },
            ));
            ui.spacing();
            grid(ui, "r", 4, &std::array::from_fn::<_, 16, _>(|i| (format!("R{i}"), hex(r.r[i]))));
            ui.spacing();
            grid(ui, "bank", 4, &std::array::from_fn::<_, 8, _>(|i| (format!("R{i}_BANK"), hex(r.r_bank[i]))));
        }
        if ui.collapsing_header(tr_id!("registers.fpu"), imgui::TreeNodeFlags::DEFAULT_OPEN) {
            let flags = format!(
                "{} {} {} {}",
                flag(r.fpscr & fpscr::FR != 0, "fr"),
                flag(r.fpscr & fpscr::SZ != 0, "sz"),
                flag(r.fpscr & fpscr::PR != 0, "pr"),
                flag(r.fpscr & fpscr::DN != 0, "dn"),
            );
            let rounding = if r.fpscr & fpscr::RM != 0 { tr!("registers.to_zero") } else { tr!("registers.to_nearest") };
            ui.text(tr!("registers.fpscr", value = hex(r.fpscr), flags = flags, rounding = rounding, fpul = hex(r.fpul)));
            // Each as its bits and as the single-precision number they are.
            let float = |v: u32| format!("{} {:<13e}", hex(v), f32::from_bits(v));
            grid(ui, "fr", 2, &std::array::from_fn::<_, 16, _>(|i| (format!("FR{i}"), float(r.fr[i]))));
            ui.spacing();
            grid(ui, "xf", 2, &std::array::from_fn::<_, 16, _>(|i| (format!("XF{i}"), float(r.xf[i]))));
        }
        for g in &r.groups {
            if ui.collapsing_header(g.name, imgui::TreeNodeFlags::DEFAULT_OPEN) {
                let pairs: Vec<_> = g.regs.iter().map(|&(n, v)| (n.to_string(), hex(v))).collect();
                grid(ui, g.name, 3, &pairs);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tab draws a reading, and says the console is stopped once its cycle has not
    /// moved for a while.
    #[test]
    fn the_tab_draws() {
        let (mut ui, _) = crate::gui::ui::Ui::new(None);
        let mut tab = RegistersTab::default();
        let mut drawn = |tab: &mut RegistersTab| {
            let frame = |ui: &imgui::Ui| ui.window("w").size([900.0, 1400.0], imgui::Condition::Always).build(|| tab.show(ui));
            ui.frame_of([900.0, 1400.0], [1.0, 1.0], frame).0
        };
        let none = drawn(&mut tab);
        tab.shown = Some(Registers { cycles: 5, r: [0x8c010000; 16], groups: vec![regs::Group { name: "PVR", regs: vec![("FB_R_CTRL", 0xd)] }], ..Default::default() });
        // Its cycle has just moved: running.
        tab.moved = Some(Instant::now());
        let running = drawn(&mut tab);
        assert!(running.indices.len() > none.indices.len());
        assert!(drawn(&mut tab).vertices == running.vertices);
        // Not moved since before the program started, as good as: stopped. The line saying
        // so is another than the one it replaces, whatever their wording.
        tab.moved = None;
        assert!(drawn(&mut tab).vertices != running.vertices);
    }

    /// A reading is taken once, and a newer one replaces it.
    #[test]
    fn the_newest_reading_is_taken() {
        let mut tab = RegistersTab::default();
        regs::publish(Registers { cycles: 77_001, ..Default::default() });
        tab.read();
        let have = tab.have;
        tab.read();
        assert_eq!(tab.have, have);
        regs::publish(Registers { cycles: 77_002, ..Default::default() });
        tab.read();
        assert_eq!(tab.shown.as_ref().map(|r| r.cycles), Some(77_002));
    }
}
