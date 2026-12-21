//! The Tools window's two performance tabs, from the counters a real-time run publishes
//! ([`crate::perf`]):
//!
//! - Host performance: how well this host emulates the console. Its speed, where the
//!   emulation, render and sound threads' time goes, the fast core, the program's memory.
//! - Dreamcast performance: what the console itself is doing with the software it runs, in
//!   its own time: frames a second, how busy its CPU and its renderer are, its caches, its
//!   drive. These are the console's figures, the same on any host and at any speed.
//!
//! Counters are totals, so everything shown is the difference of two readings ([`Rates`]):
//! the figures over the last second or so, the graphs a reading at a time over the last
//! minute. The emulation thread's time is shown as shares of the wall clock: waiting for
//! the renderer, waiting for the sound thread, idle (ahead of real time, from the
//! throttle's two speeds) and the rest, which is the CPU and the devices.
//!
//! What keeps a run from real time is said outright ([`Rates::verdict`]): the host time a
//! console second takes, split by what it went on (a second or less of it is real time),
//! and of those parts the ones to blame, each with the figure that shows it. The split is
//! graphed over the last minute, and the stretches the run fell behind are listed with
//! their causes ([`Dip`]).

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
    /// Of the wall clock too: waiting for a render's count (apart from `render_wait`,
    /// which is the waits for frames).
    pub count_wait: f64,
    /// The host seconds a console second took, by what they went on ([`PARTS`]): the CPU
    /// and devices, waits for frames, waits for counts, waits for the sound thread. Real
    /// time is their sum at one or less.
    pub needed: [f64; 4],
    /// Of the wall clock: the emulation thread on a core (zero where the host does not
    /// say: [`perf::cpu_times`]), and of `cpu` what it was not, the host having given
    /// its core to something else. And that as host seconds a console second, a part of
    /// `needed`'s first. (The waits for the sound thread count as time on a core: they
    /// spin.)
    pub on_core: f64,
    pub off_core: f64,
    pub off_needed: f64,
    /// The cores the program's threads had between them, and the host's.
    pub cores_used: f64,
    pub cores: u32,
    /// The CPU and devices' host time per console cycle.
    pub ns_per_cycle: f64,
    /// The render thread: its share of the wall clock, frames a host second, and
    /// milliseconds a frame (all, then preparation, upload, GPU, readback).
    pub render_busy: f64,
    pub frames: f64,
    pub frame_ms: [f64; 5],
    /// Frames the console had to wait for, of those rendered.
    pub frames_waited: f64,
    /// The GPU's own time: milliseconds a frame and its share of the wall clock; and the
    /// share of frames whose work it was handed behind the frame before's.
    pub gpu_own_ms: f64,
    pub gpu_busy: f64,
    pub behind: f64,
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
    /// The console's picture: frames rendered a console second, and the video mode's
    /// fields a second.
    pub fps: f64,
    pub field_hz: f64,
    /// The share of console time the CPU was not asleep.
    pub cpu_load: f64,
    /// The console's renderer: its time a frame in console milliseconds, the share of
    /// console time it was rendering, and the tiles and tile accelerator input (in kB) a
    /// frame.
    pub render_ms: f64,
    pub render_load: f64,
    pub tiles: f64,
    pub ta_kb: f64,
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
        let count_wait = secs(r.count_wait, l.count_wait) / wall;
        let cpu = (1.0 - idle - render_wait - count_wait - sound_wait).max(0.0);
        // (A share of the wall clock, as host seconds a console second.)
        let needed = [cpu, render_wait, count_wait, sound_wait].map(|part| if speed > 0.0 { part / speed } else { 0.0 });
        let on_core = (b.thread_cpu - a.thread_cpu).max(0.0) / wall;
        let off_core = if on_core > 0.0 { (cpu + sound_wait - on_core).clamp(0.0, cpu) } else { 0.0 };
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
            count_wait,
            needed,
            on_core,
            off_core,
            off_needed: if speed > 0.0 { off_core / speed } else { 0.0 },
            cores_used: (b.process_cpu - a.process_cpu).max(0.0) / wall,
            cores: b.cores,
            ns_per_cycle: cpu * wall * 1e9 / cycles.max(1.0),
            render_busy: secs(r.busy, l.busy) / wall,
            frames: frames / wall,
            frame_ms: [ms(r.busy, l.busy), ms(r.prep, l.prep), ms(r.upload, l.upload), ms(r.gpu, l.gpu), ms(r.readback, l.readback)],
            frames_waited: share(r.waits.saturating_sub(l.waits) as f64, frames),
            gpu_own_ms: ms(r.gpu_own, l.gpu_own),
            gpu_busy: secs(r.gpu_own, l.gpu_own) / wall,
            behind: share(r.behind.saturating_sub(l.behind) as f64, frames),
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
            fps: frames / console.max(1e-9),
            field_hz: b.field_hz,
            cpu_load: 1.0 - share(b.slept.saturating_sub(a.slept) as f64, cycles).min(1.0),
            render_ms: b.render_cycles.saturating_sub(a.render_cycles) as f64 * 1e3 / accucast_core::spg::CPU_HZ as f64 / frames.max(1.0),
            render_load: share(b.render_cycles.saturating_sub(a.render_cycles) as f64, cycles),
            tiles: b.render_tiles.saturating_sub(a.render_tiles) as f64 / frames.max(1.0),
            ta_kb: b.ta_words.saturating_sub(a.ta_words) as f64 * 4.0 / 1024.0 / frames.max(1.0),
        })
    }
}

/// What [`Rates::needed`]'s parts are, and the colours they are drawn in.
const PARTS: [(fn() -> &'static str, [f32; 4]); 4] = [
    (|| tr!("host.part_cpu"), [0.36, 0.56, 0.90, 1.0]),
    (|| tr!("host.part_frames"), [0.93, 0.56, 0.22, 1.0]),
    (|| tr!("host.part_counts"), [0.90, 0.80, 0.25, 1.0]),
    (|| tr!("host.part_sound"), [0.45, 0.78, 0.45, 1.0]),
];

/// The colour of the CPU and devices' time off a core.
const OFF_CORE: [f32; 4] = [0.85, 0.36, 0.42, 1.0];

/// The host time a console cycle may take with nothing else to wait for, in ns.
const CYCLE_NS: f64 = 1e9 / accucast_core::spg::CPU_HZ as f64;

/// What a run that is behind real time is waiting on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The GPU has no time to spare: frames wait for it.
    Gpu,
    /// Frames are waited for, and preparing them (the count, the lists) is the longest
    /// part of the render threads' work.
    Preparation,
    /// Frames are waited for, with neither of those two standing out.
    RenderThreads,
    /// The console waits for a render's count, to know when the render ends.
    Count,
    /// The CPU and devices take more than real time allows.
    Cpu,
    /// The emulation thread is kept off a core: the host has more to run than cores to
    /// run it on (the program's other threads, or other programs).
    Cores,
    /// The sound thread is waited for.
    Sound,
}

/// Why a run is behind real time, if it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    /// The host seconds a console second took (not the throttle's idle time).
    pub needed: f64,
    /// What to blame, the most first; none when real time is kept.
    pub causes: Vec<Cause>,
}

/// A run counts as behind real time when a console second takes this many host seconds.
const BEHIND: f64 = 1.03;
/// A wait is named as a cause from this many host seconds a console second.
const NAMED: f64 = 0.05;

impl Rates {
    /// Whether the run is behind real time, and what on: the CPU and devices when they
    /// alone take more than real time, then the waits, the longest first, as far as the
    /// run would still be behind without those before (and as they are long enough to
    /// matter: [`NAMED`]).
    pub fn verdict(&self) -> Verdict {
        let needed: f64 = self.needed.iter().sum();
        let mut causes = Vec::new();
        if needed < BEHIND {
            return Verdict { needed, causes };
        }
        let [cpu, frames, counts, sound] = self.needed;
        if cpu >= 1.0 {
            // Its own work, unless it would keep real time were it never off a core; and
            // the time off a core beside it when that is long enough to matter.
            let off = self.off_needed >= NAMED;
            if !off || cpu - self.off_needed >= 1.0 {
                causes.push(Cause::Cpu);
            }
            if off {
                causes.push(Cause::Cores);
            }
        }
        let of_frames = if self.gpu_busy >= 0.8 {
            Cause::Gpu
        } else if self.frame_ms[1] >= self.frame_ms[3] {
            Cause::Preparation
        } else {
            Cause::RenderThreads
        };
        let mut waits = [(frames, of_frames), (counts, Cause::Count), (sound, Cause::Sound)];
        waits.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut left = needed;
        for (wait, cause) in waits {
            // (A wait under a twentieth of a second is not worth naming, unless nothing
            // else is there to name.)
            if left > 1.0 && (wait >= NAMED || causes.is_empty()) {
                causes.push(cause);
                left -= wait;
            }
        }
        Verdict { needed, causes }
    }

    /// The host seconds a console second took that are `cause`'s.
    pub fn cost(&self, cause: Cause) -> f64 {
        match cause {
            Cause::Cpu => self.needed[0] - self.off_needed,
            Cause::Cores => self.off_needed,
            Cause::Gpu | Cause::Preparation | Cause::RenderThreads => self.needed[1],
            Cause::Count => self.needed[2],
            Cause::Sound => self.needed[3],
        }
    }

    /// `cause` in words, with the figures that show it.
    pub fn describe(&self, cause: Cause) -> String {
        let [_, prep, _, gpu, _] = self.frame_ms;
        let asked = if self.fps > 0.0 { tr!("cause.asked", ms = format_args!("{:.1}", 1e3 / self.fps)) } else { tr!("cause.not_asked").into() };
        match cause {
            Cause::Gpu => tr!("cause.gpu_long", ms = format_args!("{:.1}", self.gpu_own_ms), busy = pc(self.gpu_busy), asked = asked),
            Cause::Preparation => tr!("cause.preparation_long", ms = format_args!("{prep:.1}"), asked = asked),
            Cause::RenderThreads => tr!("cause.render_threads_long", prep = format_args!("{prep:.1}"), gpu = format_args!("{gpu:.1}"), asked = asked),
            Cause::Count => tr!("cause.count_long", ms = format_args!("{prep:.1}")),
            Cause::Cpu => tr!("cause.cpu_long", ns = format_args!("{:.2}", self.ns_per_cycle), real = format_args!("{CYCLE_NS:.2}")),
            Cause::Cores => tr!("cause.cores_long", share = pc(self.off_core), used = format_args!("{:.1}", self.cores_used), cores = self.cores),
            Cause::Sound => tr!("cause.sound_long", share = pc(self.sound_wait)),
        }
    }
}

impl Cause {
    /// In a word or two.
    pub fn name(self) -> &'static str {
        match self {
            Cause::Gpu => tr!("cause.gpu"),
            Cause::Preparation => tr!("cause.preparation"),
            Cause::RenderThreads => tr!("cause.render_threads"),
            Cause::Count => tr!("cause.count"),
            Cause::Cpu => tr!("cause.cpu"),
            Cause::Cores => tr!("cause.cores"),
            Cause::Sound => tr!("cause.sound"),
        }
    }
}

/// A stretch a run was behind real time.
#[derive(Clone, Debug, PartialEq)]
pub struct Dip {
    /// The run's wall clock when it ended, and how long it was.
    pub ended: f64,
    pub secs: f64,
    /// Its speed over all of it and at its lowest reading.
    pub speed: f64,
    pub low: f64,
    /// What it was waiting on, the most to blame first, and that one in words.
    pub causes: Vec<Cause>,
    pub first: String,
}

/// Stretches shorter than this are not listed, and those listed are the last few.
const DIP_SECS: f64 = 0.7;
const DIPS: usize = 12;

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
    /// The stretches the run was behind real time, oldest first; and the one it is in:
    /// the reading it began after, and its lowest speed.
    dips: VecDeque<Dip>,
    behind: Option<(Counters, f64)>,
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
        Self { readings: VecDeque::new(), next: 0, fresh: Instant::now(), memory: None, asked: None, dips: VecDeque::new(), behind: None }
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

/// A share as a bar, what it is beside it.
fn bar(ui: &imgui::Ui, share: f64, text: String) {
    let width = ui.content_region_avail()[0];
    ProgressBar::new(share.clamp(0.0, 1.0) as f32).size([width * 0.3, 0.0]).overlay_text(format!("{:.1}%", share * 100.0)).build(ui);
    ui.same_line();
    ui.text(text);
}

/// A name and its value: a row of the current two-column table.
fn row(ui: &imgui::Ui, name: &str, value: String) {
    ui.table_next_row();
    ui.table_next_column();
    ui.text(name);
    ui.table_next_column();
    ui.text(value);
}

fn pc(share: f64) -> String {
    format!("{:.1}%", share * 100.0)
}

impl Performance {
    /// Take the readings published since the last frame. One of a new run (its counters
    /// start again) drops the old run's.
    pub fn read(&mut self) {
        let mut new = Vec::new();
        self.next = perf::since(self.next, |c| new.push(*c));
        for c in new {
            self.take(c);
        }
        while self.readings.len() > GRAPH + 1 {
            self.readings.pop_front();
        }
        // The program's memory, once a second.
        if self.asked.is_none_or(|t| t.elapsed().as_secs() >= 1) {
            self.asked = Some(Instant::now());
            self.memory = Memory::now();
        }
    }

    /// A reading, the next of the run's or the first of a new run's.
    fn take(&mut self, c: Counters) {
        if self.readings.back().is_some_and(|l| c.cycles < l.cycles || c.wall < l.wall) {
            self.readings.clear();
            self.dips.clear();
            self.behind = None;
        }
        // Behind real time since the reading before? A stretch of that begins, goes on or
        // has ended with that reading.
        if let Some(last) = self.readings.back().copied() {
            let low = Rates::between(&last, &c).filter(|r| !r.verdict().causes.is_empty()).map(|r| r.speed);
            match (low, self.behind) {
                (Some(low), None) => self.behind = Some((last, low)),
                (Some(low), Some((from, was))) => self.behind = Some((from, was.min(low))),
                (None, Some((from, low))) => {
                    self.behind = None;
                    if let Some(dip) = Self::dip(&from, &last, low) {
                        self.dips.push_back(dip);
                        if self.dips.len() > DIPS {
                            self.dips.pop_front();
                        }
                    }
                }
                (None, None) => {}
            }
        }
        self.readings.push_back(c);
        self.fresh = Instant::now();
    }

    /// The stretch from `from` to `to`, whose lowest speed was `low`, if it is long enough
    /// to list and behind real time as a whole.
    fn dip(from: &Counters, to: &Counters, low: f64) -> Option<Dip> {
        let r = Rates::between(from, to).filter(|r| r.wall >= DIP_SECS)?;
        let causes = r.verdict().causes;
        let first = r.describe(*causes.first()?);
        Some(Dip { ended: to.wall, secs: r.wall, speed: r.speed, low, causes, first })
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

    /// The last second's figures, or a line saying why there are none; and one saying they
    /// are old, if they are.
    fn figures(&self, ui: &imgui::Ui) -> Option<Rates> {
        let Some(r) = self.now() else {
            ui.text_disabled(tr!("common.no_console_yet"));
            return None;
        };
        let stale = self.fresh.elapsed().as_secs_f64();
        if stale > 1.0 {
            ui.text_disabled(tr!("host.stale", seconds = format_args!("{stale:.0}")));
        }
        Some(r)
    }

    /// A graph of the last minute, its newest figure written on it.
    fn plot(&self, ui: &imgui::Ui, label: &str, of: impl Fn(&Rates) -> f64, text: String) {
        let width = ui.content_region_avail()[0];
        let values = self.graph(of);
        // Room above the highest figure, for the words written there.
        let top = values.iter().copied().fold(0.0f32, f32::max).max(1e-6) * 1.5;
        ui.plot_lines(format!("##{label}"), &values).graph_size([width, 56.0]).scale_min(0.0).scale_max(top).overlay_text(format!("{label}: {text}")).build();
    }

    /// How well this host emulates the console.
    pub fn show_host(&mut self, ui: &imgui::Ui) {
        let Some(r) = self.figures(ui) else { return };
        if ui.collapsing_header(tr_id!("host.limits"), TreeNodeFlags::DEFAULT_OPEN) {
            self.show_limits(ui, &r);
        }
        if ui.collapsing_header(tr_id!("host.speed"), TreeNodeFlags::DEFAULT_OPEN) {
            self.plot(ui, tr!("host.real_time_kept"), |r| r.speed * 100.0, format!("{:.0}%", r.speed * 100.0));
            self.plot(ui, tr!("host.could_run"), |r| r.host_speed * 100.0, format!("{:.0}%", r.host_speed * 100.0));
        }
        if ui.collapsing_header(tr_id!("host.emulation"), TreeNodeFlags::DEFAULT_OPEN) {
            bar(ui, r.cpu, tr!("host.cpu_bar", ns = format_args!("{:.2}", r.ns_per_cycle)));
            if r.on_core > 0.0 {
                bar(ui, r.off_core, tr!("host.off_core_bar").into());
            }
            bar(ui, r.render_wait, tr!("host.part_frames").into());
            bar(ui, r.count_wait, tr!("host.part_counts").into());
            bar(ui, r.sound_wait, tr!("host.part_sound").into());
            bar(ui, r.idle, tr!("host.idle").into());
            self.plot(ui, tr!("host.cpu_plot"), |r| r.ns_per_cycle, format!("{:.2}", r.ns_per_cycle));
        }
        if ui.collapsing_header(tr_id!("host.others"), TreeNodeFlags::DEFAULT_OPEN) {
            let [all, prep, upload, gpu, readback] = r.frame_ms;
            bar(ui, r.render_busy, tr!("host.render_bar", frames = format_args!("{:.0}", r.frames), fps = format_args!("{:.1}", r.fps), waited = pc(r.frames_waited)));
            ui.text(tr!("host.frame_line", prep = format_args!("{prep:.2}"), upload = format_args!("{upload:.2}"), gpu = format_args!("{gpu:.2}"), readback = format_args!("{readback:.2}")));
            bar(ui, r.gpu_busy, tr!("host.gpu_bar", ms = format_args!("{:.2}", r.gpu_own_ms), behind = pc(r.behind)));
            self.plot(ui, tr!("host.render_plot"), |r| r.frame_ms[0], format!("{all:.2}"));
            if r.cores_used > 0.0 {
                ui.text(tr!("host.cores_line", used = format_args!("{:.1}", r.cores_used), cores = r.cores));
            }
            bar(ui, r.sound_busy, tr!("host.sound_bar", messages = count(r.sound_msgs)));
        }
        if ui.collapsing_header(tr_id!("host.fast"), TreeNodeFlags::DEFAULT_OPEN)
            && let Some(_t) = ui.begin_table("fast", 2)
        {
            let code = self.readings.back().map_or(0, |c| c.fast.code_used);
            row(ui, tr!("host.decoded"), count(r.decoded));
            row(ui, tr!("host.compiled"), count(r.compiled));
            row(ui, tr!("host.compiled_runs"), count(r.compiled_runs));
            row(ui, tr!("host.handed_back"), count(r.handed_back));
            row(ui, tr!("host.interpreted"), pc(r.interpreted));
            row(ui, tr!("host.ref_steps"), count(r.ref_steps));
            row(ui, tr!("host.code"), tr!("host.mb", n = format_args!("{:.1}", code as f64 / 1048576.0)));
            row(ui, tr!("host.quiet_runs"), tr!("host.quiet_value", runs = count(r.quiet_runs), cycles = format_args!("{:.0}", r.quiet_cycles)));
            row(ui, tr!("host.single_steps"), count(r.single_steps));
        }
        if let Some(m) = self.memory
            && ui.collapsing_header(tr_id!("host.memory"), TreeNodeFlags::DEFAULT_OPEN)
            && let Some(_t) = ui.begin_table("memory", 2)
        {
            let mb = |b: u64| tr!("host.mb", n = format_args!("{:.0}", b as f64 / 1048576.0));
            let code = self.readings.back().map_or(0, |c| c.fast.code_used);
            row(ui, tr!("host.resident"), mb(m.resident));
            row(ui, tr!("host.peak"), mb(m.peak));
            row(ui, tr!("host.code_of_it"), tr!("host.mb", n = format_args!("{:.1}", code as f64 / 1048576.0)));
        }
    }

    /// What keeps the run from real time: the verdict, the host time a console second
    /// takes by its parts (now, and over the last minute), and the stretches it fell behind.
    fn show_limits(&self, ui: &imgui::Ui, r: &Rates) {
        const WARN: [f32; 4] = [1.0, 0.62, 0.25, 1.0];
        const FINE: [f32; 4] = [0.55, 0.85, 0.55, 1.0];
        let v = r.verdict();
        if v.causes.is_empty() {
            let room = if v.needed > 0.0 { tr!("host.room", percent = format_args!("{:.0}", (1.0 / v.needed - 1.0) * 100.0)) } else { String::new() };
            ui.text_colored(FINE, tr!("host.kept", seconds = format_args!("{:.2}", v.needed), room = room));
        } else {
            ui.text_colored(WARN, tr!("host.behind", percent = format_args!("{:.0}", r.speed * 100.0), seconds = format_args!("{:.2}", v.needed)));
            for (k, c) in v.causes.iter().enumerate() {
                ui.text_wrapped(tr!("host.cause_line", n = k + 1, seconds = format_args!("{:.2}", r.cost(*c)), cause = r.describe(*c)));
            }
        }
        for (k, ((name, colour), needed)) in PARTS.iter().zip(r.needed).enumerate() {
            ui.text_colored(*colour, tr!("host.part_line", seconds = format_args!("{needed:5.2}"), name = name()));
            if k == 0 && r.on_core > 0.0 {
                ui.text_colored(OFF_CORE, tr!("host.off_core_line", seconds = format_args!("{:5.2}", r.off_needed)));
            }
        }
        // The last minute: a bar a reading, the parts one on another, against the line
        // that is real time.
        // (The CPU and devices' time off a core is drawn apart, on top of the rest of it.)
        let colours = [PARTS[0].1, OFF_CORE, PARTS[1].1, PARTS[2].1, PARTS[3].1];
        let values: Vec<[f64; 5]> = self
            .readings
            .iter()
            .zip(self.readings.iter().skip(1))
            .filter_map(|(a, b)| Rates::between(a, b))
            .map(|r| [r.needed[0] - r.off_needed, r.off_needed, r.needed[1], r.needed[2], r.needed[3]])
            .collect();
        let (width, height) = (ui.content_region_avail()[0], 96.0);
        let corner = ui.cursor_screen_pos();
        ui.dummy([width, height]);
        let draw = ui.get_window_draw_list();
        draw.add_rect(corner, [corner[0] + width, corner[1] + height], [0.12, 0.12, 0.14, 1.0]).filled(true).build();
        let top = values.iter().map(|v| v.iter().sum::<f64>()).fold(1.25, f64::max).min(4.0) * 1.1;
        let y = |secs: f64| corner[1] + height - (secs / top).min(1.0) as f32 * height;
        let step = width / GRAPH as f32;
        for (k, parts) in values.iter().enumerate() {
            // (The newest at the right edge.)
            let x = corner[0] + width - (values.len() - k) as f32 * step;
            let mut sum = 0.0;
            for (part, colour) in parts.iter().zip(colours) {
                if *part > 0.0 {
                    draw.add_rect([x, y(sum + part)], [x + step, y(sum)], colour).filled(true).build();
                }
                sum += part;
            }
        }
        draw.add_line([corner[0], y(1.0)], [corner[0] + width, y(1.0)], [1.0, 1.0, 1.0, 0.9]).build();
        draw.add_text([corner[0] + 4.0, y(1.0) - ui.text_line_height() - 1.0], [1.0, 1.0, 1.0, 0.9], tr!("host.real_time_line"));
        // The stretches behind real time, the newest first.
        let wall = self.readings.back().map_or(0.0, |c| c.wall);
        if let Some((from, low)) = &self.behind {
            ui.text_colored(WARN, tr!("host.behind_now", seconds = format_args!("{:.1}", wall - from.wall), low = format_args!("{:.0}", low * 100.0)));
        }
        if self.dips.is_empty() {
            ui.text_disabled(tr!("host.no_dips"));
        }
        for d in self.dips.iter().rev() {
            let ago = (wall - d.ended).max(0.0);
            let ago = if ago >= 60.0 { tr!("host.minutes_ago", minutes = format_args!("{:.0}", (ago / 60.0).floor()), seconds = format_args!("{:02.0}", ago % 60.0)) } else { tr!("host.seconds_ago", seconds = format_args!("{ago:.0}")) };
            let more: String = d.causes[1..].iter().map(|c| tr!("host.also", cause = c.name())).collect();
            ui.text_wrapped(tr!("host.dip", ago = ago, seconds = format_args!("{:.1}", d.secs), percent = format_args!("{:.0}", d.speed * 100.0), low = format_args!("{:.0}", d.low * 100.0), cause = d.first, more = more));
        }
    }

    /// What the console is doing with the software it runs, in its own time.
    pub fn show_console(&mut self, ui: &imgui::Ui) {
        let Some(r) = self.figures(ui) else { return };
        ui.text_disabled(tr!("dreamcast.own_figures"));
        if ui.collapsing_header(tr_id!("dreamcast.picture"), TreeNodeFlags::DEFAULT_OPEN) {
            self.plot(ui, tr!("dreamcast.fps_plot"), |r| r.fps, format!("{:.1}", r.fps));
            if let Some(_t) = ui.begin_table("picture", 2) {
                row(ui, tr!("dreamcast.video_mode"), tr!("dreamcast.fields", n = format_args!("{:.2}", r.field_hz)));
                row(ui, tr!("dreamcast.frame_every"), if r.fps > 0.0 { tr!("dreamcast.frame_every_value", fields = format_args!("{:.2}", r.field_hz / r.fps), ms = format_args!("{:.2}", 1e3 / r.fps)) } else { tr!("dreamcast.none_rendered").into() });
            }
        }
        if ui.collapsing_header(tr_id!("dreamcast.cpu"), TreeNodeFlags::DEFAULT_OPEN) {
            bar(ui, r.cpu_load, tr!("dreamcast.cpu_bar").into());
            self.plot(ui, tr!("dreamcast.cpu_plot"), |r| r.cpu_load * 100.0, format!("{:.1}", r.cpu_load * 100.0));
            if let Some(_t) = ui.begin_table("cpu", 2) {
                let fpscr = self.readings.back().map_or(0, |c| c.fpscr);
                row(ui, tr!("dreamcast.instructions"), tr!("dreamcast.million", n = format_args!("{:.1}", r.mips)));
                row(ui, tr!("dreamcast.cycles_per_instruction"), format!("{:.2}", r.cycles_per_insn));
                row(ui, "FPSCR", format!("{fpscr:08x}"));
                row(ui, tr!("dreamcast.icache"), tr!("dreamcast.icache_value", n = count(r.ic), missed = pc(r.ic_miss)));
                row(ui, tr!("dreamcast.ocache"), tr!("dreamcast.ocache_value", n = count(r.oc), missed = pc(r.oc_miss)));
            }
        }
        if ui.collapsing_header(tr_id!("dreamcast.renderer"), TreeNodeFlags::DEFAULT_OPEN) {
            bar(ui, r.render_load, tr!("dreamcast.render_bar").into());
            self.plot(ui, tr!("dreamcast.render_plot"), |r| r.render_ms, format!("{:.2}", r.render_ms));
            if let Some(_t) = ui.begin_table("pvr", 2) {
                let field = if r.field_hz > 0.0 { 1e3 / r.field_hz } else { 0.0 };
                row(ui, tr!("dreamcast.render_takes"), tr!("dreamcast.render_takes_value", ms = format_args!("{:.2}", r.render_ms), share = pc(if field > 0.0 { r.render_ms / field } else { 0.0 }), field = format_args!("{field:.2}")));
                row(ui, tr!("dreamcast.tiles"), format!("{:.0}", r.tiles));
                row(ui, tr!("dreamcast.ta_input"), tr!("dreamcast.kb", n = format_args!("{:.1}", r.ta_kb)));
            }
        }
        if ui.collapsing_header(tr_id!("dreamcast.drive"), TreeNodeFlags::DEFAULT_OPEN)
            && let Some(_t) = ui.begin_table("drive", 2)
        {
            row(ui, tr!("dreamcast.commands"), count(r.commands));
            row(ui, tr!("dreamcast.sectors"), tr!("dreamcast.sectors_value", n = count(r.sectors), kb = format_args!("{:.0}", r.sectors * 2048.0 / 1024.0)));
            row(ui, tr!("dreamcast.drive_busy"), pc(r.drive_busy));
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
        // Asleep for a fifth of its half second, rendering for a tenth, 300 tiles a frame.
        b.slept = accucast_core::spg::CPU_HZ / 10;
        b.render_cycles = accucast_core::spg::CPU_HZ / 20;
        b.render_tiles = 9000;
        b.ta_words = 30 * 256 * 10;
        b.field_hz = 60.0;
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
        // The console's own: 30 frames in its half second, each 1/600 s of rendering.
        assert!(near(r.fps, 60.0) && near(r.cpu_load, 0.8) && near(r.render_load, 0.1) && near(r.render_ms, 1e3 / 600.0));
        assert!(near(r.tiles, 300.0) && near(r.ta_kb, 10.0) && near(r.field_hz, 60.0));
        // Nothing between a reading and itself, or across a restart.
        assert_eq!(Rates::between(&a, &a), None);
        assert_eq!(Rates::between(&b, &Counters { wall: 12.0, ..Default::default() }), None);
    }

    /// A host second in which the console ran `speed` seconds, with the emulation thread
    /// waiting `frames`, `counts` and `sound` seconds for those, `fps` frames a console
    /// second rendered, each `prep` and `gpu` ms of the render threads' and `own` of the
    /// GPU's time; from wall clock `at`.
    #[allow(clippy::too_many_arguments)]
    fn stretch(at: f64, from: &Counters, speed: f64, [frames, counts, sound]: [f64; 3], fps: f64, [prep, gpu, own]: [f64; 3]) -> Counters {
        let mut c = *from;
        let n = (fps * speed).round();
        c.wall = at + 1.0;
        c.cycles += (speed * accucast_core::spg::CPU_HZ as f64) as u64;
        c.renders += n as u32;
        c.render.wait += Duration::from_secs_f64(frames);
        c.render.count_wait += Duration::from_secs_f64(counts);
        c.aica.sync_ns += (sound * 1e9) as u64;
        c.render.prep += Duration::from_secs_f64(prep * n / 1e3);
        c.render.gpu += Duration::from_secs_f64(gpu * n / 1e3);
        c.render.gpu_own += Duration::from_secs_f64(own * n / 1e3);
        c
    }

    /// What a run waits on is told from the host time a console second takes and its
    /// parts: nothing at real time, the waits before the CPU, the CPU when it alone is
    /// too slow, and for frames the GPU when it has no time to spare.
    #[test]
    fn what_a_run_behind_real_time_waits_on() {
        let a = Counters { wall: 10.0, ..Default::default() };
        let near = |x: f64, y: f64| (x - y).abs() < 1e-6;
        let of = |speed: f64, waits: [f64; 3], frame: [f64; 3]| Rates::between(&a, &stretch(10.0, &a, speed, waits, 60.0, frame)).unwrap();
        // Real time, the throttle's idle time not asked about here (no host speed given):
        // a console second took one host second, 0.2 s of it waiting for frames.
        let r = of(1.0, [0.2, 0.0, 0.0], [5.0, 10.0, 8.0]);
        assert!(near(r.needed[0], 0.8) && near(r.needed[1], 0.2) && r.verdict().causes.is_empty());
        assert!(near(r.verdict().needed, 1.0));
        // At 80%: 1.25 s a console second. The GPU, busy 0.8 * 60 * 18 ms of the second.
        let r = of(0.8, [0.4, 0.0, 0.0], [5.0, 20.0, 18.0]);
        assert!(near(r.needed.iter().sum::<f64>(), 1.25) && near(r.needed[1], 0.5) && near(r.gpu_busy, 0.864));
        assert_eq!(r.verdict().causes, [Cause::Gpu]);
        assert!(r.describe(Cause::Gpu).contains("18.0 ms") && r.describe(Cause::Gpu).contains("every 16.7 ms"), "{}", r.describe(Cause::Gpu));
        assert!(near(r.cost(Cause::Gpu), 0.5) && near(r.cost(Cause::Cpu), 0.75) && r.cost(Cause::Count) == 0.0);
        // The same waits with the GPU half idle: the preparation, when that is the longer.
        assert_eq!(of(0.8, [0.4, 0.0, 0.0], [20.0, 9.0, 8.0]).verdict().causes, [Cause::Preparation]);
        assert_eq!(of(0.8, [0.4, 0.0, 0.0], [8.0, 12.0, 8.0]).verdict().causes, [Cause::RenderThreads]);
        // Waits for the count, the longest; then those for frames, as the run would still
        // be behind without the first (1.25 - 0.375 = 0.875: not the sound's 0.0625 too).
        let r = of(0.8, [0.15, 0.3, 0.05], [20.0, 9.0, 8.0]);
        assert!(near(r.count_wait, 0.3) && near(r.needed[2], 0.375) && near(r.cpu, 0.5));
        assert_eq!(r.verdict().causes, [Cause::Count]);
        // (At half speed, 2 s a console second: without the count's 0.6 and the frames'
        // 0.5 it would be 0.9, so the sound's 0.1 is not named.)
        let r = of(0.5, [0.25, 0.3, 0.05], [20.0, 9.0, 8.0]);
        assert_eq!(r.verdict().causes, [Cause::Count, Cause::Preparation]);
        // Nothing waited for: the CPU and devices (a host second for 0.8 of the console's).
        let r = of(0.8, [0.0; 3], [5.0, 5.0, 4.0]);
        assert_eq!(r.verdict().causes, [Cause::Cpu]);
        assert!(r.describe(Cause::Cpu).contains("6.27 ns") && r.describe(Cause::Cpu).contains("real time: 5.01"), "{}", r.describe(Cause::Cpu));
        // Both: the CPU alone takes over a second (0.55 / 0.5), and the waits are named too.
        assert_eq!(of(0.5, [0.45, 0.0, 0.0], [5.0, 30.0, 28.0]).verdict().causes, [Cause::Cpu, Cause::Gpu]);
        // (And a wait of a twentieth of a second or more is, however small beside it; a
        // shorter one only with nothing else to name.)
        assert_eq!(of(0.9, [0.05, 0.0, 0.0], [5.0, 30.0, 28.0]).verdict().causes, [Cause::Cpu, Cause::Gpu]);
        assert_eq!(of(0.9, [0.03, 0.0, 0.0], [5.0, 30.0, 28.0]).verdict().causes, [Cause::Cpu]);
        assert_eq!(of(0.96, [0.03, 0.02, 0.0], [5.0, 30.0, 28.0]).verdict().causes, [Cause::Gpu]);
        // Just short of real time is not behind.
        assert!(of(0.98, [0.3, 0.0, 0.0], [5.0, 30.0, 28.0]).verdict().causes.is_empty());
    }

    /// The CPU and devices' time is split by the emulation thread's own CPU time: what
    /// it had work for and no core. Kept off a core is the cause where the thread would
    /// keep real time on one, and named beside the CPU where it would not.
    #[test]
    fn a_thread_kept_off_a_core_is_told_from_slow_code() {
        let a = Counters { wall: 10.0, thread_cpu: 3.0, process_cpu: 20.0, cores: 8, ..Default::default() };
        let near = |x: f64, y: f64| (x - y).abs() < 1e-6;
        // A host second at 80%, `on` of it on a core, `sound` waiting for the sound thread.
        let of = |on: f64, sound: f64, used: f64| {
            let mut b = stretch(10.0, &a, 0.8, [0.0, 0.0, sound], 60.0, [5.0, 5.0, 4.0]);
            (b.thread_cpu, b.process_cpu) = (a.thread_cpu + on, a.process_cpu + used);
            Rates::between(&a, &b).unwrap()
        };
        // On a core all the time: its own work.
        let r = of(1.0, 0.0, 6.5);
        assert!(near(r.on_core, 1.0) && r.off_core == 0.0 && near(r.cores_used, 6.5) && r.cores == 8);
        assert_eq!(r.verdict().causes, [Cause::Cpu]);
        assert!(near(r.cost(Cause::Cpu), 1.25));
        // Off one for 0.3 of the second (0.375 s a console second): on one it would keep
        // real time (1.25 - 0.375), so that alone is the cause.
        let r = of(0.7, 0.0, 7.9);
        assert!(near(r.off_core, 0.3) && near(r.off_needed, 0.375));
        assert_eq!(r.verdict().causes, [Cause::Cores]);
        assert!(near(r.cost(Cause::Cores), 0.375) && near(r.cost(Cause::Cpu), 0.875));
        let said = r.describe(Cause::Cores);
        assert!(said.contains("30.0% of the time") && said.contains("7.9 of the host's 8"), "{said}");
        // Off one for 0.1: it would still be behind (1.125), so both, the CPU first.
        let r = of(0.9, 0.0, 7.9);
        assert_eq!(r.verdict().causes, [Cause::Cpu, Cause::Cores]);
        // Off one too briefly to matter (0.025 s a console second): not named.
        assert_eq!(of(0.98, 0.0, 7.9).verdict().causes, [Cause::Cpu]);
        // Waits for the sound thread spin, so they are time on a core: 0.7 on one with 0.2
        // of it waiting leaves 0.5 of the CPU and devices' 0.8 on one.
        let r = of(0.7, 0.2, 7.9);
        assert!(near(r.cpu, 0.8) && near(r.off_core, 0.3), "{r:?}");
        // (Never more than the CPU and devices' own time, nor less than none.)
        assert!(near(of(0.05, 0.2, 1.0).off_core, 0.8) && of(1.2, 0.0, 1.0).off_core == 0.0);
        // A host that does not say: nothing is off a core.
        let b = stretch(10.0, &a, 0.8, [0.0; 3], 60.0, [5.0, 5.0, 4.0]);
        let r = Rates::between(&a, &b).unwrap();
        assert!(r.on_core == 0.0 && r.off_core == 0.0 && r.verdict().causes == [Cause::Cpu]);
    }

    /// Stretches behind real time are listed when they end, with how long they were,
    /// their speed and what they waited on; short ones are not, and a new run starts the
    /// list again.
    #[test]
    fn stretches_behind_real_time_are_listed() {
        let mut p = Performance::default();
        let mut c = Counters { wall: 5.0, ..Default::default() };
        let mut go = |p: &mut Performance, speed: f64, waits: [f64; 3]| {
            c = stretch(c.wall, &c, speed, waits, 60.0, [5.0, 24.0, 22.0]);
            p.take(c);
        };
        p.take(Counters { wall: 5.0, ..Default::default() });
        go(&mut p, 1.0, [0.1, 0.0, 0.0]);
        assert!(p.behind.is_none() && p.dips.is_empty());
        // Three seconds behind, the middle one the lowest: listed once real time is back.
        go(&mut p, 0.8, [0.4, 0.0, 0.0]);
        go(&mut p, 0.5, [0.7, 0.0, 0.0]);
        go(&mut p, 0.8, [0.4, 0.0, 0.0]);
        assert!(p.dips.is_empty() && p.behind.is_some_and(|(from, low)| from.wall == 6.0 && low == 0.5));
        go(&mut p, 1.0, [0.1, 0.0, 0.0]);
        assert!(p.behind.is_none());
        let d = &p.dips[0];
        assert!((d.ended, d.secs, d.low) == (9.0, 3.0, 0.5) && (d.speed - 0.7).abs() < 1e-6 && d.causes == [Cause::Gpu] && !d.first.is_empty(), "{d:?}");
        // The tab draws them.
        let (mut ui, _) = crate::gui::ui::Ui::new(None);
        let mut drawn = |p: &mut Performance| ui.frame_of([900.0, 900.0], [1.0, 1.0], |ui| ui.window("w").size([900.0, 900.0], imgui::Condition::Always).build(|| p.show_host(ui)).unwrap_or(())).0.indices.len();
        let with = drawn(&mut p);
        let dips = std::mem::take(&mut p.dips);
        // (Other words: there being none is said in their place.)
        assert_ne!(with, drawn(&mut p));
        p.dips = dips;
        // A new run: none of the old one's.
        p.take(Counters { wall: 0.5, ..Default::default() });
        assert!(p.dips.is_empty() && p.readings.len() == 1);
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
            let frame = |ui: &imgui::Ui| {
                ui.window("w").size([900.0, 900.0], imgui::Condition::Always).build(|| p.show_host(ui));
                ui.window("v").size([900.0, 900.0], imgui::Condition::Always).build(|| p.show_console(ui));
            };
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
