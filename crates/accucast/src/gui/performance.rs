//! The Tools window's Performance tab: where the host's time goes and what the machine's
//! parts are doing, from the counters a real-time run publishes ([`crate::perf`]).
//!
//! Counters are totals, so everything shown is the difference of two readings ([`Rates`]):
//! the figures over the last second or so, the graphs a reading at a time over the last
//! minute. The emulation thread's time is shown as shares of the wall clock: waiting for
//! the renderer, waiting for the sound thread, idle (ahead of real time, from the
//! throttle's two speeds) and the rest, which is the CPU and the devices.

use crate::perf::{self, Counters};
use imgui::{ProgressBar, TreeNodeFlags};
use std::collections::VecDeque;
use std::time::Instant;

/// Readings a graph shows: a minute of them.
const GRAPH: usize = 240;
/// Readings the figures are taken over: a second.
const WINDOW: usize = (1000 / perf::EVERY.as_millis()) as usize;

/// What happened between two readings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rates {
    /// Host and console seconds between them.
    pub wall: f64,
    pub console: f64,
    /// Console time per host time, and what the host could run (1.0: real time).
    pub speed: f64,
    pub host_speed: f64,
    /// The emulation thread's wall time, as shares: waiting for renders, waiting for the
    /// sound thread, idle, and the CPU and devices.
    pub render_wait: f64,
    pub sound_wait: f64,
    pub idle: f64,
    pub cpu: f64,
    /// The CPU and devices' host time per console cycle.
    pub ns_per_cycle: f64,
    /// The render thread: its share of the wall clock, frames a host second, and
    /// milliseconds a frame (all, then preparation, upload, GPU, readback).
    pub render_busy: f64,
    pub frames: f64,
    pub frame_ms: [f64; 5],
    /// Frames the console had to wait for, of those rendered.
    pub frames_waited: f64,
    /// The sound thread: its share of the wall clock, and messages a host second.
    pub sound_busy: f64,
    pub sound_msgs: f64,
    /// The CPU: millions of instructions a console second, cycles an instruction, quiet
    /// runs and single steps a console second, and a quiet run's cycles.
    pub mips: f64,
    pub cycles_per_insn: f64,
    pub quiet_runs: f64,
    pub quiet_cycles: f64,
    pub single_steps: f64,
    /// The fast core, a host second: blocks decoded and compiled, block runs in generated
    /// code and those handed back, interpreter steps; and the share of blocks'
    /// instructions the block interpreter ran.
    pub decoded: f64,
    pub compiled: f64,
    pub compiled_runs: f64,
    pub handed_back: f64,
    pub ref_steps: f64,
    pub interpreted: f64,
    /// The caches: accesses a console second and the share that missed.
    pub ic: f64,
    pub ic_miss: f64,
    pub oc: f64,
    pub oc_miss: f64,
    /// The drive: commands and sectors a console second, and its busy share of console
    /// time.
    pub commands: f64,
    pub sectors: f64,
    pub drive_busy: f64,
}

impl Rates {
    /// From `a` to the later `b`; `None` if no host time passed, or they are of two runs.
    pub fn between(a: &Counters, b: &Counters) -> Option<Rates> {
        let wall = b.wall - a.wall;
        if wall <= 0.0 || b.cycles < a.cycles {
            return None;
        }
        let cycles = (b.cycles - a.cycles) as f64;
        let console = cycles / accucast_core::spg::CPU_HZ as f64;
        let per = |n: u64, was: u64, over: f64| n.saturating_sub(was) as f64 / over.max(1e-9);
        let secs = |n: std::time::Duration, was: std::time::Duration| n.saturating_sub(was).as_secs_f64();
        let ns = |n: u64, was: u64| n.saturating_sub(was) as f64 / 1e9;
        let share = |part: f64, of: f64| if of > 0.0 { part / of } else { 0.0 };
        let (r, l) = (&b.render, &a.render);
        let speed = console / wall;
        // The throttle's waits: what the host could run and did not have to.
        let idle = if b.host_speed > 0.0 { (1.0 - speed / b.host_speed).clamp(0.0, 1.0) } else { 0.0 };
        let render_wait = (secs(r.snapshot, l.snapshot) + secs(r.wait, l.wait)) / wall;
        let sound_wait = (ns(b.aica.sync_ns, a.aica.sync_ns) + ns(b.aica.reply_ns, a.aica.reply_ns)) / wall;
        let cpu = (1.0 - idle - render_wait - sound_wait).max(0.0);
        let frames = (b.renders.saturating_sub(a.renders)) as f64;
        let ms = |n, was| secs(n, was) * 1e3 / frames.max(1.0);
        let insns = b.insns.saturating_sub(a.insns) as f64;
        let quiet = b.quiet_runs.saturating_sub(a.quiet_runs) as f64;
        let (f, g) = (&b.fast, &a.fast);
        let (c, d) = (&b.cache, &a.cache);
        let ic_miss = c.ic_fills.saturating_sub(d.ic_fills) as f64;
        let ic = c.ic_hits.saturating_sub(d.ic_hits) as f64 + ic_miss;
        let oc_miss = (c.oc_load_misses.saturating_sub(d.oc_load_misses) + c.oc_store_misses.saturating_sub(d.oc_store_misses)) as f64;
        let oc = c.oc_hits.saturating_sub(d.oc_hits) as f64 + oc_miss;
        Some(Rates {
            wall,
            console,
            speed,
            host_speed: b.host_speed,
            render_wait,
            sound_wait,
            idle,
            cpu,
            ns_per_cycle: cpu * wall * 1e9 / cycles.max(1.0),
            render_busy: secs(r.busy, l.busy) / wall,
            frames: frames / wall,
            frame_ms: [ms(r.busy, l.busy), ms(r.prep, l.prep), ms(r.upload, l.upload), ms(r.gpu, l.gpu), ms(r.readback, l.readback)],
            frames_waited: share(r.waits.saturating_sub(l.waits) as f64, frames),
            sound_busy: ns(b.aica.busy_ns, a.aica.busy_ns) / wall,
            sound_msgs: per(b.aica.msgs, a.aica.msgs, wall),
            mips: insns / console.max(1e-9) / 1e6,
            cycles_per_insn: cycles / insns.max(1.0),
            quiet_runs: quiet / console.max(1e-9),
            quiet_cycles: cycles / quiet.max(1.0),
            single_steps: per(b.single_steps, a.single_steps, console),
            decoded: per(f.decoded, g.decoded, wall),
            compiled: per(f.compiled, g.compiled, wall),
            compiled_runs: per(f.compiled_runs, g.compiled_runs, wall),
            handed_back: per(f.handed_back, g.handed_back, wall),
            ref_steps: per(f.steps_ref, g.steps_ref, wall),
            interpreted: share(f.interpreted.saturating_sub(g.interpreted) as f64, f.instructions.saturating_sub(g.instructions) as f64),
            ic: ic / console.max(1e-9),
            ic_miss: share(ic_miss, ic),
            oc: oc / console.max(1e-9),
            oc_miss: share(oc_miss, oc),
            commands: per(b.drive.commands, a.drive.commands, console),
            sectors: per(b.drive.sectors, a.drive.sectors, console),
            drive_busy: share(b.drive.busy.saturating_sub(a.drive.busy) as f64, cycles),
        })
    }
}

pub struct Performance {
    /// The run's readings, oldest first: enough for the graphs.
    readings: VecDeque<Counters>,
    /// The number of the next to take.
    next: u64,
    /// When one last came.
    fresh: Instant,
    /// The program's memory, and when it was last asked for.
    memory: Option<Memory>,
    asked: Option<Instant>,
}

/// The program's own memory on the host, in bytes: what is resident now, and the most
/// that has been.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Memory {
    pub resident: u64,
    pub peak: u64,
}

impl Memory {
    /// From the host. Linux says in `/proc/self/status`; other hosts are not asked yet.
    fn now() -> Option<Memory> {
        Self::parse(&std::fs::read_to_string("/proc/self/status").ok()?)
    }

    /// `VmRSS` and `VmHWM` of a `/proc/<pid>/status`, which gives them in kB.
    fn parse(status: &str) -> Option<Memory> {
        let kb = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok());
        Some(Memory { resident: kb("VmRSS:")? * 1024, peak: kb("VmHWM:")? * 1024 })
    }
}

impl Default for Performance {
    fn default() -> Self {
        Self { readings: VecDeque::new(), next: 0, fresh: Instant::now(), memory: None, asked: None }
    }
}

/// A count a second, short: `12.3 M`, `45.6 k`, `789`.
fn count(n: f64) -> String {
    match n {
        n if n >= 1e6 => format!("{:.1} M", n / 1e6),
        n if n >= 1e4 => format!("{:.1} k", n / 1e3),
        n => format!("{n:.0}"),
    }
}

impl Performance {
    /// Take the readings published since the last frame. One of a new run (its counters
    /// start again) drops the old run's.
    pub fn read(&mut self) {
        let (readings, fresh) = (&mut self.readings, &mut self.fresh);
        self.next = perf::since(self.next, |c| {
            if readings.back().is_some_and(|l| c.cycles < l.cycles || c.wall < l.wall) {
                readings.clear();
            }
            readings.push_back(*c);
            *fresh = Instant::now();
        });
        while self.readings.len() > GRAPH + 1 {
            self.readings.pop_front();
        }
        // The program's memory, once a second.
        if self.asked.is_none_or(|t| t.elapsed().as_secs() >= 1) {
            self.asked = Some(Instant::now());
            self.memory = Memory::now();
        }
    }

    /// The last second or so.
    fn now(&self) -> Option<Rates> {
        let last = self.readings.back()?;
        let from = self.readings.len().checked_sub(1 + WINDOW).unwrap_or(0);
        Rates::between(self.readings.get(from)?, last).filter(|_| self.readings.len() > 1)
    }

    /// One figure of each pair of readings, oldest first.
    fn graph(&self, of: impl Fn(&Rates) -> f64) -> Vec<f32> {
        self.readings.iter().zip(self.readings.iter().skip(1)).filter_map(|(a, b)| Rates::between(a, b)).map(|r| of(&r) as f32).collect()
    }

    pub fn show(&mut self, ui: &imgui::Ui) {
        let Some(r) = self.now() else {
            ui.text_disabled("No console is running in real time yet.");
            return;
        };
        let stale = self.fresh.elapsed().as_secs_f64();
        if stale > 1.0 {
            ui.text_disabled(format!("No new figures for {stale:.0} s (the console is paused or has stopped): the last are shown."));
        }
        let width = ui.content_region_avail()[0];
        let plot = |label: &str, values: &[f32], text: String| {
            ui.plot_lines(format!("##{label}"), values).graph_size([width, 56.0]).scale_min(0.0).overlay_text(format!("{label}: {text}")).build();
        };
        // A share as a bar, what it is beside it.
        let bar = |share: f64, text: String| {
            ProgressBar::new(share.clamp(0.0, 1.0) as f32).size([width * 0.3, 0.0]).overlay_text(format!("{:.1}%", share * 100.0)).build(ui);
            ui.same_line();
            ui.text(text);
        };
        let row = |name: &str, value: String| {
            ui.table_next_row();
            ui.table_next_column();
            ui.text(name);
            ui.table_next_column();
            ui.text(value);
        };
        let pc = |s: f64| format!("{:.1}%", s * 100.0);

        if ui.collapsing_header("Speed", TreeNodeFlags::DEFAULT_OPEN) {
            plot("real time kept", &self.graph(|r| r.speed * 100.0), format!("{:.0}%", r.speed * 100.0));
            plot("this host could run", &self.graph(|r| r.host_speed * 100.0), format!("{:.0}%", r.host_speed * 100.0));
        }
        if ui.collapsing_header("Emulation thread (share of the wall clock)", TreeNodeFlags::DEFAULT_OPEN) {
            bar(r.cpu, format!("CPU and devices: {:.2} ns a console cycle", r.ns_per_cycle));
            bar(r.render_wait, "waiting for renders".into());
            bar(r.sound_wait, "waiting for the sound thread".into());
            bar(r.idle, "idle, ahead of real time".into());
            plot("CPU and devices, ns a console cycle", &self.graph(|r| r.ns_per_cycle), format!("{:.2}", r.ns_per_cycle));
        }
        if ui.collapsing_header("Other threads", TreeNodeFlags::DEFAULT_OPEN) {
            let [all, prep, upload, gpu, readback] = r.frame_ms;
            bar(r.render_busy, format!("render thread: {:.0} frames a second, {} of them waited for", r.frames, pc(r.frames_waited)));
            ui.text(format!("a frame: {all:.2} ms = preparation {prep:.2} + upload {upload:.2} + GPU {gpu:.2} + readback {readback:.2}"));
            plot("render thread, ms a frame", &self.graph(|r| r.frame_ms[0]), format!("{all:.2}"));
            bar(r.sound_busy, format!("sound thread: {} messages a second", count(r.sound_msgs)));
        }
        if ui.collapsing_header("CPU", TreeNodeFlags::DEFAULT_OPEN)
            && let Some(_t) = ui.begin_table("cpu", 2)
        {
            let fpscr = self.readings.back().map_or(0, |c| c.fpscr);
            row("instructions a console second", format!("{:.1} million", r.mips));
            row("cycles an instruction", format!("{:.2}", r.cycles_per_insn));
            row("quiet runs a console second", format!("{}, of {:.0} cycles", count(r.quiet_runs), r.quiet_cycles));
            row("single steps a console second", count(r.single_steps));
            row("FPSCR", format!("{fpscr:08x}"));
            row("instruction cache", format!("{} fetches a console second, {} missed", count(r.ic), pc(r.ic_miss)));
            row("operand cache", format!("{} accesses a console second, {} missed", count(r.oc), pc(r.oc_miss)));
        }
        if ui.collapsing_header("Fast core (a host second)", TreeNodeFlags::DEFAULT_OPEN)
            && let Some(_t) = ui.begin_table("fast", 2)
        {
            let code = self.readings.back().map_or(0, |c| c.fast.code_used);
            row("blocks decoded", count(r.decoded));
            row("blocks compiled", count(r.compiled));
            row("block runs entered in generated code", count(r.compiled_runs));
            row("of them handed back to the block interpreter", count(r.handed_back));
            row("instructions the block interpreter ran", pc(r.interpreted));
            row("steps left to the interpreter", count(r.ref_steps));
            row("generated code", format!("{:.1} MB", code as f64 / 1048576.0));
        }
        if let Some(m) = self.memory
            && ui.collapsing_header("Host memory (this program)", TreeNodeFlags::DEFAULT_OPEN)
            && let Some(_t) = ui.begin_table("memory", 2)
        {
            let mb = |b: u64| format!("{:.0} MB", b as f64 / 1048576.0);
            let code = self.readings.back().map_or(0, |c| c.fast.code_used);
            row("resident", mb(m.resident));
            row("the most it has been", mb(m.peak));
            row("of it, generated code", format!("{:.1} MB", code as f64 / 1048576.0));
        }
        if ui.collapsing_header("GD-ROM drive", TreeNodeFlags::DEFAULT_OPEN)
            && let Some(_t) = ui.begin_table("drive", 2)
        {
            row("commands a console second", count(r.commands));
            row("sectors a console second", count(r.sectors));
            row("busy", pc(r.drive_busy));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A second of host time in which the console ran half a second, the host could have
    /// run two, and the renderer and the sound thread were each waited on for a tenth.
    fn second() -> (Counters, Counters) {
        let a = Counters { wall: 10.0, cycles: 1_000_000, ..Default::default() };
        let mut b = Counters { wall: 11.0, cycles: 1_000_000 + accucast_core::spg::CPU_HZ / 2, insns: 50_000_000, renders: 30, host_speed: 2.0, ..Default::default() };
        b.render.wait = Duration::from_millis(100);
        b.render.waits = 3;
        b.render.busy = Duration::from_millis(300);
        b.render.gpu = Duration::from_millis(150);
        b.aica.sync_ns = 100_000_000;
        b.aica.busy_ns = 250_000_000;
        b.cache.ic_hits = 900;
        b.cache.ic_fills = 100;
        b.drive.busy = accucast_core::spg::CPU_HZ / 8;
        (a, b)
    }

    #[test]
    fn rates_are_differences() {
        let (a, b) = second();
        let r = Rates::between(&a, &b).unwrap();
        let near = |x: f64, y: f64| (x - y).abs() < 1e-9;
        assert!(near(r.speed, 0.5) && near(r.console, 0.5));
        // Half speed where two were possible: three quarters idle, a tenth each waiting,
        // the last twentieth the CPU's.
        assert!(near(r.idle, 0.75) && near(r.render_wait, 0.1) && near(r.sound_wait, 0.1) && near(r.cpu, 0.05));
        assert!(near(r.ns_per_cycle, 0.05e9 / (accucast_core::spg::CPU_HZ / 2) as f64));
        assert!(near(r.frames, 30.0) && near(r.frame_ms[0], 10.0) && near(r.frame_ms[3], 5.0) && near(r.frames_waited, 0.1));
        assert!(near(r.render_busy, 0.3) && near(r.sound_busy, 0.25));
        assert!(near(r.mips, 100.0) && near(r.ic_miss, 0.1) && near(r.ic, 2000.0) && near(r.drive_busy, 0.25));
        // Nothing between a reading and itself, or across a restart.
        assert_eq!(Rates::between(&a, &a), None);
        assert_eq!(Rates::between(&b, &Counters { wall: 12.0, ..Default::default() }), None);
    }

    #[test]
    fn memory_is_read_from_the_hosts_status() {
        let status = "Name:\taccucast\nVmPeak:\t 9000000 kB\nVmHWM:\t  812340 kB\nVmRSS:\t  700000 kB\nThreads:\t9\n";
        assert_eq!(Memory::parse(status), Some(Memory { resident: 700000 * 1024, peak: 812340 * 1024 }));
        assert_eq!(Memory::parse("Name:\tx\n"), None);
    }

    /// The tab draws with no readings, with one run's, and drops them for a new run's.
    #[test]
    fn the_tab_draws() {
        let (mut ui, _) = crate::gui::ui::Ui::new(None);
        let mut p = Performance::default();
        let mut drawn = |p: &mut Performance| {
            let frame = |ui: &imgui::Ui| ui.window("w").size([900.0, 900.0], imgui::Condition::Always).build(|| p.show(ui));
            ui.frame_of([900.0, 900.0], [1.0, 1.0], frame).0.indices.len()
        };
        let none = drawn(&mut p);
        let (a, b) = second();
        p.readings.extend([a, b]);
        assert!(drawn(&mut p) > none);
        assert_eq!(p.graph(|r| r.speed), [0.5]);
        // A new run: its first reading is behind the last.
        p.next = perf::since(u64::MAX, |_| {});
        perf::publish(Counters { wall: 0.1, cycles: 5, ..Default::default() });
        p.read();
        assert!(p.readings.len() == 1 || p.readings.iter().all(|c| c.wall < 10.0));
    }
}
