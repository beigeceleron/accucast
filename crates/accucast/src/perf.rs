//! Where the host's time goes and what the machine's parts did: counters read off a running
//! machine, for the terminal's report (every few console seconds) and the window's
//! Performance tab (`gui/performance.rs`).
//!
//! [`Counters`] are totals since the run started, so what happened in an interval is the
//! difference of two. A run in real time publishes them a few times a second
//! ([`publish`]); the last few minutes' are kept, each with its number, for a reader that
//! asks for those since the last it has ([`since`]), as with [`crate::log`]. Reading them
//! does not reach the console: a run computes the same watched or not.

use accucast_core::machine::Machine;
use accucast_pvr::system::System;
use std::collections::VecDeque;
use std::sync::Mutex;

/// Host time between the counters published in a real-time run.
pub const EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// Published counters kept: five minutes of them.
pub const KEEP: usize = 1200;

/// Totals since the run started: the wall clock, the console's cycles and instructions,
/// the renderer, the CPU's side waiting on the AICA's thread and that thread's own work,
/// how the machine's loop ran, the fast core, the CPU's caches and the GD-ROM drive.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub wall: f64,
    pub cycles: u64,
    pub insns: u64,
    pub render: accucast_pvr::worker::Time,
    pub renders: u32,
    pub aica: accucast_core::aica::HostTime,
    pub quiet_runs: u64,
    pub single_steps: u64,
    /// FPSCR as they are read (the FPU's mode says which of the core's paths a game
    /// takes).
    pub fpscr: u32,
    /// What the GD-ROM drive has done.
    pub drive: accucast_core::gdrom::DriveStats,
    /// What the fast core has done (all zero on the interpreter).
    pub fast: accucast_core::sh4::fast::FastStats,
    /// The CPU's instruction and operand caches.
    pub cache: accucast_core::sh4::cache::Stats,
    /// The console's own load: cycles the CPU slept, words sent to the tile accelerator,
    /// the cycles its renders took and their tiles, and the video mode's fields a second.
    pub slept: u64,
    pub ta_words: u64,
    pub render_cycles: u64,
    pub render_tiles: u64,
    pub field_hz: f64,
    /// What the host could run just then, in a real-time run (`live::Throttle::host_speed`,
    /// 1.0 being real time); zero in a run that is not in real time.
    pub host_speed: f64,
    /// The host CPU time the thread that reads them (the emulation thread) and the whole
    /// program have had, in seconds, and the host's cores; zeros where the host is not
    /// asked ([`cpu_times`]).
    pub thread_cpu: f64,
    pub process_cpu: f64,
    pub cores: u32,
}

/// The CPU time this thread and this program have had from the host, in seconds: time on
/// a core, so a thread that is waiting, or that the host has taken its core from, gets
/// none. Zeros on a host that is not asked.
pub fn cpu_times() -> (f64, f64) {
    #[cfg(unix)]
    {
        let of = |clock| {
            let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            // SAFETY: `t` is a timespec to write to.
            if unsafe { libc::clock_gettime(clock, &mut t) } != 0 {
                return 0.0;
            }
            t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
        };
        (of(libc::CLOCK_THREAD_CPUTIME_ID), of(libc::CLOCK_PROCESS_CPUTIME_ID))
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> isize;
            fn GetCurrentProcess() -> isize;
            fn GetThreadTimes(thread: isize, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
            fn GetProcessTimes(process: isize, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        }
        // (FILETIMEs: two 32-bit halves, the low first, of a count of 100 ns; a u64 on a
        // little-endian host.)
        let of = |thread: bool| {
            let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
            // SAFETY: four FILETIMEs to write to, and this thread's or process's own handle.
            let ok = unsafe { if thread { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) } else { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } };
            if ok == 0 { 0.0 } else { (k + u) as f64 / 1e7 }
        };
        (of(true), of(false))
    }
    #[cfg(not(any(unix, windows)))]
    (0.0, 0.0)
}

impl Counters {
    /// The counters of `m`, started at `t0`, as they are now. (Reading them changes nothing
    /// of the console's.)
    pub fn now(m: &mut Machine<System>, t0: std::time::Instant) -> Self {
        let (cycles, insns, quiet_runs, single_steps, fpscr, slept) = (m.cycles, m.cpu.insns, m.quiet_runs, m.single_steps, m.cpu.fpscr, m.slept);
        let fast = m.fast.as_ref().map(|f| f.stats).unwrap_or_default();
        let cache = m.bus.stats;
        let sys = m.mem();
        let (thread_cpu, process_cpu) = cpu_times();
        let field_hz = accucast_core::display::field_rate(&|off| sys.reg(off));
        let (ta_words, render_cycles, render_tiles) = (sys.ta_words, sys.render_cycles, sys.render_tiles);
        Counters { wall: t0.elapsed().as_secs_f64(), cycles, insns, render: sys.render_time(), renders: sys.renders, aica: sys.dc.aica.host_time(), quiet_runs, single_steps, fpscr, drive: sys.dc.gdrom.stats, fast, cache, slept, ta_words, render_cycles, render_tiles, field_hz, host_speed: 0.0, thread_cpu, process_cpu, cores: std::thread::available_parallelism().map_or(0, |n| n.get() as u32) }
    }

    /// One line (two with sound) on the time since `last`.
    pub fn report(&self, last: &Counters) {
        let s = |ns: u64, was: u64| (ns - was) as f64 / 1e9;
        let wall = self.wall - last.wall;
        let cycles = (self.cycles - last.cycles) as f64;
        let (r, l) = (&self.render, &last.render);
        let d = |a: std::time::Duration, b: std::time::Duration| (a - b).as_secs_f64();
        let (snap, wait) = (d(r.snapshot, l.snapshot), d(r.wait, l.wait));
        let (a, b) = (&self.aica, &last.aica);
        let (sync, reply) = (s(a.sync_ns, b.sync_ns), s(a.reply_ns, b.reply_ns));
        let count = d(r.count_wait, l.count_wait);
        let rest = wall - snap - wait - count - sync - reply;
        say!(
            "    {wall:8.3} s host for {:5.2} s console ({:4.1}x): render {:7.3} s ({} frames: copies {:.3}, waits {:.3} for {}, {:.3} for counts; its thread {:.3} s: prep {:.3} upload {:.3} gpu {:.3} readback {:.3}; {} begun beside the frame before, {} redone, {} drawn behind it), AICA waits {:7.3} s (sync {:.3} s in {} of {}, replies {:.3} s in {}; the chip moved {} times), the rest {:7.3} s = {:.2} ns/cycle; {} quiet runs of {:.0} cycles, {} single steps, {:.2} cycles/instruction, FPSCR {:08x}; drive {} commands ({} reads of {} sectors), busy {:.0}%, {} register and {} data reads; {} blocks decoded, {} compiled",
            cycles / accucast_core::spg::CPU_HZ as f64,
            wall * accucast_core::spg::CPU_HZ as f64 / cycles.max(1.0),
            snap + wait + count,
            self.renders - last.renders,
            snap,
            wait,
            r.waits - l.waits,
            count,
            d(r.busy, l.busy),
            d(r.prep, l.prep),
            d(r.upload, l.upload),
            d(r.gpu, l.gpu),
            d(r.readback, l.readback),
            r.overlapped - l.overlapped,
            r.redone - l.redone,
            r.behind - l.behind,
            sync + reply,
            sync,
            a.sync_waits - b.sync_waits,
            a.syncs - b.syncs,
            reply,
            a.replies - b.replies,
            a.moves - b.moves,
            rest,
            rest * 1e9 / cycles.max(1.0),
            self.quiet_runs - last.quiet_runs,
            cycles / (self.quiet_runs - last.quiet_runs).max(1) as f64,
            self.single_steps - last.single_steps,
            cycles / (self.insns - last.insns).max(1) as f64,
            self.fpscr,
            self.drive.commands - last.drive.commands,
            self.drive.reads - last.drive.reads,
            self.drive.sectors - last.drive.sectors,
            (self.drive.busy - last.drive.busy) as f64 * 100.0 / cycles.max(1.0),
            self.drive.reg_reads - last.drive.reg_reads,
            self.drive.data_reads - last.drive.data_reads,
            self.fast.decoded - last.fast.decoded,
            self.fast.compiled - last.fast.compiled,
        );
        say!("    AICA chip: {:5.1} s busy on {} messages ({:.0}% of the wall clock)", s(a.busy_ns, b.busy_ns), a.msgs - b.msgs, 100.0 * s(a.busy_ns, b.busy_ns) / wall.max(1e-9));
    }
}

struct Kept {
    counters: VecDeque<Counters>,
    /// The number of the one after the last.
    next: u64,
}

static KEPT: Mutex<Kept> = Mutex::new(Kept { counters: VecDeque::new(), next: 0 });

/// Keep `c` for the window: the emulation thread's, every [`EVERY`] of a real-time run.
pub fn publish(c: Counters) {
    let mut k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if k.counters.len() == KEEP {
        k.counters.pop_front();
    }
    k.counters.push_back(c);
    k.next += 1;
}

/// Give `each` the counters published from number `from` on (the first is 0), oldest
/// first, and return the number to ask from next time.
pub fn since(from: u64, mut each: impl FnMut(&Counters)) -> u64 {
    let k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let first = k.next - k.counters.len() as u64;
    for c in k.counters.iter().skip(from.saturating_sub(first) as usize) {
        each(c);
    }
    k.next
}

#[cfg(test)]
mod tests {
    /// A thread's CPU time is its time at work: asleep it gets none, and another thread's
    /// work is the program's and not its own.
    #[test]
    #[cfg(any(unix, windows))]
    fn cpu_time_is_time_on_a_core() {
        let work = |secs: f64| {
            let t = std::time::Instant::now();
            let mut x = 1u64;
            while t.elapsed().as_secs_f64() < secs {
                x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
            }
        };
        let (t0, p0) = super::cpu_times();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (t1, p1) = super::cpu_times();
        assert!(t1 - t0 < 0.05, "asleep: {}", t1 - t0);
        work(0.3);
        let (t2, p2) = super::cpu_times();
        // (Most of it, if the host is busy with other tests.)
        assert!(t2 - t1 > 0.1 && t2 - t1 < 0.35, "at work: {}", t2 - t1);
        assert!(p2 - p1 >= (t2 - t1) * 0.99 && p1 >= p0);
        std::thread::spawn(move || work(0.3)).join().unwrap();
        let (t3, p3) = super::cpu_times();
        assert!(t3 - t2 < 0.05 && p3 - p2 > 0.1, "another's work: {} {}", t3 - t2, p3 - p2);
    }
}
