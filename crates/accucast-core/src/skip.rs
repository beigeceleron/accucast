//! Moving a waiting loop on whole: many passes of a loop that waits (on a counter an
//! interrupt handler moves, say) made at once, the machine left as the passes would have
//! left it, instead of each pass being run.
//!
//! Between two device events nothing but the CPU changes what the CPU sees: a quiet run
//! ends at the next event, so no DMA or interrupt can land inside one. A loop that only
//! reads and writes what its cache holds (no fill, no write to memory, nothing outside it)
//! keeps the bus out of it too, with its refresh, which is caught up only at the next
//! access to the bus. So if one pass of such a loop takes the CPU's state (its registers,
//! the pipeline's and the bus's times and counts, the operand cache's words) to itself plus
//! a fixed step in every number, `n` passes take it to itself plus `n` steps, as long as
//! every branch in the loop goes the way it went.
//!
//! A quiet run stops where the PC is in one stretch of code at a few device events in a
//! row ([`crate::sh4::fast::Spin`]). From there the machine runs passes on the interpreter
//! (each from the PC it stopped at back to it), as a quiet run would have run them, and
//! takes the state after each: as bytes ([`crate::state::to_bytes_nums`], so that no field
//! is ever left out) with where the numbers are in them, and the operand cache's words.
//! Two passes that went the same way and moved every number by the same amount make a
//! [`Loop`]. Anything else (a fill, a write to memory, a number that moved unevenly, a
//! byte of the state's shape that changed) and the stretch is left alone.
//!
//! [`Mode::Check`] then works out the state some passes later from the two, runs the
//! passes, and stops the emulator with what differs if they leave anything else.

use crate::machine::{Machine, Stop, low};
use crate::sh4::Cpu;
use crate::sh4::bsc::Bsc;
use crate::sh4::cache::{PhysMem, Stats};
use crate::sh4::fast::{GATE, Quiet};
use crate::sh4::timing::Pipeline;
use crate::state::{self, Num};

/// What the machine does with waiting loops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Nothing: quiet runs do not stop for them.
    #[default]
    Off,
    /// Find them and count them.
    Find,
    /// Find them, work out the state some passes on, run the passes, and panic with what
    /// differs if that is not where they end.
    Check,
}

/// Why a stretch was not taken for a loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    /// The PC did not come back to where it started within [`MAX_PASS`] steps, or two
    /// passes went different ways.
    Pass = 0,
    /// A pass used the bus: a cache fill, a write to memory, an uncached or P4 access, a
    /// fetch from a line the instruction cache does not hold, or a change to that cache.
    Bus,
    /// A byte of the state that is not a number (a flag, an `Option`'s tag, a float)
    /// changed.
    Shape,
    /// A number moved by different amounts in the two passes.
    Uneven,
    /// The operand cache's lines changed, or one of its words moved unevenly.
    Cache,
    /// Translation is on, or the pipeline keeps block statistics.
    Mode,
}

pub const NO_NAMES: [&str; 6] = ["pass", "bus", "shape", "uneven", "cache", "mode"];

/// The longest pass looked for, in steps.
pub const MAX_PASS: usize = 512;

/// Passes run at most in one check.
const CHECK_MAX: u64 = 4096;

#[derive(Clone, Copy, Debug, Default)]
pub struct SkipStats {
    /// Quiet runs stopped for a loop.
    pub spins: u64,
    /// Loops found.
    pub loops: u64,
    /// Stretches not taken, by [`No`].
    pub no: [u64; 6],
    /// Looks cut short by what ends a quiet run (an event, a write outside memory, SR).
    pub ended: u64,
    /// Steps run while looking.
    pub steps: u64,
    /// Checks made, the passes they ran, and those where the loop was left before the end.
    pub checks: u64,
    pub checked_passes: u64,
    pub check_exits: u64,
    /// Host time spent looking and checking, in nanoseconds.
    pub host_ns: u64,
}

/// The machine's waiting-loop state ([`Machine::skip`]).
#[derive(Default)]
pub struct Skip {
    pub mode: Mode,
    /// Say on stderr what is found and why a stretch is left, once for each.
    pub log: bool,
    pub stats: SkipStats,
    /// Stretches left alone ([`crate::sh4::fast::Spin::ignore`]), the oldest replaced.
    pub ignore: [u32; 8],
    next: usize,
    snaps: [Snap; 3],
    pred: Snap,
    traces: [Vec<u32>; 2],
    logged: std::collections::HashSet<(u32, u8)>,
}

impl Skip {
    pub fn on(&self) -> bool {
        self.mode != Mode::Off
    }

    fn leave(&mut self, pc: u32) {
        let at = pc & !63;
        if !self.ignore.contains(&at) {
            self.ignore[self.next] = at;
            self.next = (self.next + 1) % self.ignore.len();
        }
    }
}

/// The CPU's state at a step boundary: [`Machine::snap`].
#[derive(Default, Clone)]
struct Snap {
    bytes: Vec<u8>,
    nums: Vec<Num>,
    /// The operand cache's data, a word at a time, and each line's key, tag, valid and
    /// dirty bits.
    oc: Vec<u32>,
    heads: Vec<(u32, u32, bool, bool)>,
    stats: Stats,
    ic: (u64, u64),
}

/// A loop: where its passes start, their steps and cycles, and what one adds to each
/// number of the state that moves (by its index in [`Snap::nums`]) and each word of the
/// operand cache that does.
#[derive(Clone, Debug)]
pub struct Loop {
    pub pc: u32,
    pub steps: u64,
    pub cycles: u64,
    nums: Vec<(usize, u64)>,
    words: Vec<(usize, u32)>,
}

/// How a look ended early.
enum Why {
    No(No),
    /// A pass went another way than the first ([`Machine::pass`] with `follow`).
    Left,
    /// What ends a quiet run came, and the machine's stop if it stops.
    End(Option<Stop>),
}

/// The quiet run the passes are steps of, and the steps taken.
struct Walk {
    q: Quiet,
    used: u64,
}

fn get(b: &[u8], n: Num) -> u64 {
    let mut w = [0; 8];
    w[..n.width as usize].copy_from_slice(&b[n.at as usize..][..n.width as usize]);
    u64::from_le_bytes(w)
}

fn put(b: &mut [u8], n: Num, v: u64) {
    b[n.at as usize..][..n.width as usize].copy_from_slice(&v.to_le_bytes()[..n.width as usize]);
}

fn mask(n: Num) -> u64 {
    if n.width >= 8 { u64::MAX } else { (1 << (8 * n.width)) - 1 }
}

/// What every number moved by between `a` and `b` and between `b` and `c`, if by the same.
fn measure(pc: u32, steps: u64, [a, b, c]: &[Snap; 3]) -> Result<Loop, (No, usize)> {
    let (x, y) = (&a.stats, &c.stats);
    let quiet = |s: &Stats| (s.ic_fills, s.oc_fills, s.oc_load_misses, s.oc_store_misses, s.oc_writebacks, s.sq_flushes, s.uncached, s.p4, s.write_through);
    if quiet(x) != quiet(y) || a.ic != c.ic {
        return Err((No::Bus, 0));
    }
    if a.nums != b.nums || b.nums != c.nums || a.bytes.len() != b.bytes.len() || b.bytes.len() != c.bytes.len() {
        return Err((No::Shape, 0));
    }
    let mut from = 0;
    let mut nums = Vec::new();
    for (i, &n) in a.nums.iter().enumerate() {
        let gap = from..n.at as usize;
        if a.bytes[gap.clone()] != b.bytes[gap.clone()] || b.bytes[gap.clone()] != c.bytes[gap] {
            return Err((No::Shape, i));
        }
        from = n.at as usize + n.width as usize;
        let (va, vb, vc) = (get(&a.bytes, n), get(&b.bytes, n), get(&c.bytes, n));
        let (d1, d2) = (vb.wrapping_sub(va) & mask(n), vc.wrapping_sub(vb) & mask(n));
        if d1 != d2 {
            return Err((No::Uneven, i));
        }
        if d1 != 0 {
            nums.push((i, d1));
        }
    }
    if a.bytes[from..] != b.bytes[from..] || b.bytes[from..] != c.bytes[from..] {
        return Err((No::Shape, a.nums.len()));
    }
    if a.heads != b.heads || b.heads != c.heads {
        return Err((No::Cache, 0));
    }
    let mut words = Vec::new();
    for (i, ((&wa, &wb), &wc)) in a.oc.iter().zip(&b.oc).zip(&c.oc).enumerate() {
        let (d1, d2) = (wb.wrapping_sub(wa), wc.wrapping_sub(wb));
        if d1 != d2 {
            return Err((No::Cache, i));
        }
        if d1 != 0 {
            words.push((i, d1));
        }
    }
    let cycles = cycles_of(c) - cycles_of(b);
    Ok(Loop { pc, steps, cycles, nums, words })
}

/// [`Machine::cycles`] in a snapshot: the sixth item written ([`Machine::snap`]), the
/// second-to-last number.
fn cycles_of(s: &Snap) -> u64 {
    get(&s.bytes, s.nums[s.nums.len() - 2])
}

/// `base` moved on by `n` passes of `l`, into `out`.
fn extrapolate(base: &Snap, l: &Loop, n: u64, out: &mut Snap) {
    out.clone_from(base);
    for &(i, d) in &l.nums {
        let num = base.nums[i];
        put(&mut out.bytes, num, get(&base.bytes, num).wrapping_add(d.wrapping_mul(n)) & mask(num));
    }
    for &(i, d) in &l.words {
        out.oc[i] = base.oc[i].wrapping_add(d.wrapping_mul(n as u32));
    }
}

/// The name of the field at byte `at` of a snapshot ([`state::to_bytes_nums_paths`]).
fn field(paths: &[(usize, String)], at: usize) -> &str {
    paths.iter().rev().find(|(o, _)| *o <= at).map_or("?", |(_, p)| p.as_str())
}

impl<M: PhysMem> Machine<M> {
    /// What is in a snapshot, in order.
    fn snap_parts(&self) -> impl serde::Serialize + '_ {
        (&self.cpu, &self.pipe, &self.bus.bsc, &self.bus.stats, self.steps, self.cycles, self.slept)
    }

    /// The CPU's state now ([`Snap`]): the pipeline's event counts folded into its totals
    /// and its fetch record put oldest first, which changes nothing it does.
    fn snap(&mut self, s: &mut Snap) {
        self.pipe.fold_events();
        let f = self.pipe.fetch_state();
        self.pipe.set_fetch_state(&f);
        state::to_bytes_nums(&self.snap_parts(), &mut s.bytes, &mut s.nums).expect("the CPU's state is written");
        s.oc.clear();
        s.heads.clear();
        for l in self.bus.oc.iter() {
            s.heads.push((l.key, l.tag, l.valid, l.dirty));
            s.oc.extend(l.data.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())));
        }
        s.stats = self.bus.stats;
        s.ic = (self.bus.ic_gen, self.bus.ic_epoch);
    }

    /// Make `s` the CPU's state (the operand cache's words in `words` only).
    #[allow(dead_code)]
    fn restore(&mut self, s: &Snap, words: &[(usize, u32)]) {
        let (cpu, pipe, bsc, stats, steps, cycles, slept): (Cpu, Pipeline, Bsc, Stats, u64, u64, u64) = state::from_bytes(&s.bytes).expect("the CPU's state is read back");
        self.cpu = cpu;
        self.pipe.adopt(pipe);
        (self.bus.bsc, self.bus.stats) = (bsc, stats);
        (self.steps, self.cycles, self.slept) = (steps, cycles, slept);
        for &(i, _) in words {
            self.bus.oc[i / 8].data[i % 8 * 4..][..4].copy_from_slice(&s.oc[i].to_le_bytes());
        }
    }

    /// One step as a quiet run makes it on the interpreter, or what ended the run.
    fn walk_step(&mut self, w: &mut Walk) -> Result<(), Why> {
        let q = &w.q;
        if w.used >= q.max || self.cycles >= q.until || (q.watch_low && low(self.cpu.pc)) || self.cpu.sleeping {
            return Err(Why::End(None));
        }
        self.bus.mem.set_now(self.cycles);
        let (pc, resets) = (self.cpu.pc, self.cpu.manual_resets);
        self.cpu.step_timed(&mut self.bus, &mut self.pipe);
        self.cycles = self.pipe.now();
        self.steps += 1;
        w.used += 1;
        if self.cpu.manual_resets != resets {
            return Err(Why::End(Some(Stop::ManualReset { cause: self.cpu.reset_cause, pc })));
        }
        if self.bus.mem.io_writes() != q.io {
            if let Some(r) = self.bus.mem.take_cpu_writes() {
                (self.cpu.tea, self.cpu.tra, self.cpu.expevt, self.cpu.intevt) = (r.tea, r.tra, r.expevt, r.intevt);
            }
            if let Some(what) = self.bus.mem.locked_up() {
                return Err(Why::End(Some(Stop::LockedUp(what))));
            }
            return Err(Why::End(None));
        }
        if self.cpu.sr & GATE != q.gate {
            return Err(Why::End(None));
        }
        Ok(())
    }

    /// Steps until the PC is back at `pc`, their PCs into trace `t`; with `follow`, only
    /// while they are trace 0's.
    fn pass(&mut self, w: &mut Walk, pc: u32, t: usize, follow: bool) -> Result<(), Why> {
        let mut tr = std::mem::take(&mut self.skip.traces[t]);
        tr.clear();
        let r = loop {
            if tr.len() >= MAX_PASS {
                break Err(Why::No(No::Pass));
            }
            if follow && self.skip.traces[0].get(tr.len()) != Some(&self.cpu.pc) {
                break Err(Why::Left);
            }
            tr.push(self.cpu.pc);
            if let Err(e) = self.walk_step(w) {
                break Err(e);
            }
            if self.cpu.pc == pc {
                break Ok(());
            }
        };
        self.skip.traces[t] = tr;
        r
    }

    fn take_snap(&mut self, i: usize) {
        let mut s = std::mem::take(&mut self.skip.snaps[i]);
        self.snap(&mut s);
        self.skip.snaps[i] = s;
    }

    /// Look for a loop from the PC: a pass to settle, then two to measure.
    fn find(&mut self, w: &mut Walk) -> Result<Loop, Why> {
        let pc = self.cpu.pc;
        self.pass(w, pc, 0, false)?;
        self.take_snap(0);
        self.pass(w, pc, 0, false)?;
        self.take_snap(1);
        self.pass(w, pc, 1, false)?;
        self.take_snap(2);
        if self.skip.traces[0] != self.skip.traces[1] {
            return Err(Why::No(No::Pass));
        }
        // Fetches go to the bus but for those the instruction cache has the line for (and
        // count no fill or miss then).
        if self.skip.traces[0].iter().any(|&a| self.bus.ic_line(a).is_none() || self.bus.ic_line(a.wrapping_add(2)).is_none()) {
            return Err(Why::No(No::Bus));
        }
        let steps = self.skip.traces[0].len() as u64;
        measure(pc, steps, &self.skip.snaps).map_err(|(no, i)| {
            if self.skip.log && self.skip.logged.insert((pc, no as u8)) {
                let s = &self.skip.snaps[0];
                let what = match no {
                    No::Shape | No::Uneven => {
                        let at = s.nums.get(i).map_or(s.bytes.len(), |n| n.at as usize);
                        let (_, paths) = state::to_bytes_nums_paths(&self.snap_parts()).unwrap();
                        field(&paths, at).to_string()
                    }
                    No::Cache => format!("word {i}"),
                    _ => String::new(),
                };
                eprintln!("skip: {pc:08x} not a loop ({}{}{what})", NO_NAMES[no as usize], if what.is_empty() { "" } else { ": " });
            }
            Why::No(no)
        })
    }

    /// Run `n` passes of `l` (fewer if one goes another way), from its PC, and compare
    /// where they end with what [`extrapolate`] says.
    fn check(&mut self, w: &mut Walk, l: &Loop) -> Result<(), Why> {
        let room = w.q.until.saturating_sub(self.cycles) / l.cycles.max(1);
        let n = room.saturating_sub(1).min(w.q.max.saturating_sub(w.used) / l.steps.max(1)).min(CHECK_MAX);
        if n == 0 {
            return Ok(());
        }
        let mut pred = std::mem::take(&mut self.skip.pred);
        extrapolate(&self.skip.snaps[2], l, n, &mut pred);
        self.skip.stats.checks += 1;
        for _ in 0..n {
            match self.pass(w, l.pc, 1, true) {
                Ok(()) if self.skip.traces[1].len() == self.skip.traces[0].len() => {}
                Ok(()) | Err(Why::Left) => {
                    self.skip.stats.check_exits += 1;
                    self.skip.pred = pred;
                    return Ok(());
                }
                Err(e) => {
                    self.skip.pred = pred;
                    return Err(e);
                }
            }
            self.skip.stats.checked_passes += 1;
        }
        self.take_snap(0);
        let got = &self.skip.snaps[0];
        if got.bytes != pred.bytes || got.oc != pred.oc || got.nums != pred.nums {
            let (_, paths) = state::to_bytes_nums_paths(&self.snap_parts()).unwrap();
            let mut diffs = Vec::new();
            for &num in &got.nums {
                let (a, b) = (get(&pred.bytes, num), get(&got.bytes, num));
                if a != b && diffs.len() < 20 {
                    diffs.push(format!("  {}: predicted {a:#x}, ran to {b:#x}", field(&paths, num.at as usize)));
                }
            }
            for (i, (a, b)) in pred.oc.iter().zip(&got.oc).enumerate() {
                if a != b && diffs.len() < 40 {
                    diffs.push(format!("  operand cache word {i}: predicted {a:#x}, ran to {b:#x}"));
                }
            }
            panic!("skip check: {n} passes of the loop at {:08x} ({} steps, {} cycles each) did not end where predicted:\n{}", l.pc, l.steps, l.cycles, diffs.join("\n"));
        }
        self.skip.pred = pred;
        Ok(())
    }

    /// A quiet run stopped for a loop ([`crate::sh4::fast::Spin`]): look for one here, at
    /// most `left` steps. The steps taken, and the machine's stop if one came.
    pub(crate) fn at_spin(&mut self, left: u64) -> (u64, Option<Stop>) {
        let t0 = std::time::Instant::now();
        self.skip.stats.spins += 1;
        let Some(q) = self.quiet_limits(left) else { return (0, None) };
        let pc = self.cpu.pc;
        if self.pipe.tracks_blocks() || self.bus.translating() {
            self.skip.stats.no[No::Mode as usize] += 1;
            self.skip.leave(pc);
            return (0, None);
        }
        let mut w = Walk { q, used: 0 };
        let r = self.find(&mut w).and_then(|l| {
            self.skip.stats.loops += 1;
            if self.skip.log && self.skip.logged.insert((pc, 255)) {
                let words: Vec<String> = l.words.iter().map(|&(i, d)| format!("{i}:{d:+}", d = d as i32)).collect();
                eprintln!("skip: loop at {pc:08x}: {} steps, {} cycles a pass; {} numbers move; cache words {}", l.steps, l.cycles, l.nums.len(), words.join(" "));
            }
            if self.skip.mode == Mode::Check { self.check(&mut w, &l) } else { Ok(()) }
        });
        let stop = match r {
            Ok(()) => None,
            Err(Why::No(no)) => {
                self.skip.stats.no[no as usize] += 1;
                self.skip.leave(pc);
                None
            }
            Err(Why::Left) => unreachable!("only a check follows a pass"),
            Err(Why::End(s)) => {
                self.skip.stats.ended += 1;
                s
            }
        };
        self.skip.stats.steps += w.used;
        self.skip.stats.host_ns += t0.elapsed().as_nanos() as u64;
        (w.used, stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elf::{Elf, Segment};
    use crate::memmap::Dreamcast;

    /// A program at `0x8C01_0000` (entered in P2, as dcload does: it jumps to P1 first)
    /// that adds 1 to the word at `0x8C02_0000` and 3 to R1 each pass of a loop, which
    /// ends after `passes` passes (`None`: never).
    fn program(passes: Option<u8>) -> Machine<Dreamcast> {
        let (count, branch) = match passes {
            Some(n) => (0xE300 | n as u16, [0x4310, 0x8BF9, 0x0009]), // mov #n,r3; dt r3; bf loop; nop
            None => (0x0009, [0x0009, 0xAFF9, 0x0009]),                // nop; bra loop; nop
        };
        let code: [u16; 16] = [
            0xD007, 0x402B, 0x0009, 0x0009, // mov.l @(go),r0; jmp @r0; nop
            0xD206, count,                  // go: mov.l @(word),r2
            0x6022, 0x7001, 0x2202, 0x71FD, // loop: mov.l @r2,r0; add #1,r0; mov.l r0,@r2; add #-3,r1
            branch[0], branch[1], branch[2],
            0xAFFE, 0x0009, 0x0009, // bra .; nop
        ];
        let mut data: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        data.extend([0x8C01_0008u32, 0x8C02_0000].iter().flat_map(|w| w.to_le_bytes()));
        let elf = Elf { entry: 0x8C01_0000, segments: vec![Segment { vaddr: 0x8C01_0000, memsz: data.len() as u32, data }], symbols: vec![] };
        let mut m = Machine::new(Dreamcast::new());
        m.boot_dcload(&elf);
        // Both caches on (dcload leaves them off), P1 copy-back.
        m.bus.set_ccr(0x0105);
        // Into the loop, its lines in the caches.
        assert_eq!(m.run(60), Stop::Limit);
        m
    }

    fn walk(m: &mut Machine<Dreamcast>) -> Walk {
        Walk { q: m.quiet_limits(1 << 30).expect("nothing to take"), used: 0 }
    }

    #[test]
    fn a_loop_is_found_and_its_passes_end_where_predicted() {
        let mut m = program(None);
        m.skip.mode = Mode::Check;
        let (_, stop) = m.at_spin(1 << 30);
        assert_eq!(stop, None);
        let s = m.skip.stats;
        // (As many passes as end before the next device event.)
        assert_eq!((s.loops, s.checks, s.check_exits), (1, 1, 0), "{s:?}");
        assert!(s.checked_passes > 1000, "{s:?}");
    }

    #[test]
    fn a_check_stops_where_the_loop_ends() {
        let mut m = program(Some(120));
        m.skip.mode = Mode::Check;
        m.at_spin(1 << 30);
        let s = m.skip.stats;
        assert_eq!((s.loops, s.checks, s.check_exits), (1, 1, 1), "{s:?}");
        assert!(s.checked_passes < 120, "{s:?}");
    }

    #[test]
    fn a_loop_moved_on_is_the_loop_run() {
        let n = 1000;
        let mut ran = program(None);
        let mut moved = program(None);
        for (run, m) in [(true, &mut ran), (false, &mut moved)] {
            let mut w = walk(m);
            let l = m.find(&mut w).ok().expect("a loop");
            assert_eq!((l.steps, l.words.len()), (6, 1), "{l:?}");
            if run {
                for _ in 0..n {
                    m.pass(&mut w, l.pc, 1, true).ok().unwrap();
                }
                m.take_snap(0);
            } else {
                let mut to = Snap::default();
                extrapolate(&m.skip.snaps[2], &l, n, &mut to);
                m.restore(&to, &l.words);
            }
        }
        assert_eq!(ran.bus.peek32(0x8C02_0000), moved.bus.peek32(0x8C02_0000));
        // Both run on alike: the devices are told the time at the next step.
        assert_eq!(ran.run(100), moved.run(100));
        let (a, paths) = state::to_bytes_with_paths(&ran).unwrap();
        let b = state::to_bytes(&moved).unwrap();
        if let Some(i) = a.iter().zip(&b).position(|(x, y)| x != y) {
            panic!("the states differ first at {} (byte {i})", field(&paths, i));
        }
        assert_eq!(a.len(), b.len());
    }

    #[test]
    fn a_loop_fetching_from_p2_is_left_alone() {
        // The same loop entered in P2: its fetches go to the bus.
        let mut m = program(None);
        m.cpu.pc |= 0x2000_0000;
        m.skip.mode = Mode::Find;
        m.at_spin(1 << 30);
        assert_eq!(m.skip.stats.no[No::Bus as usize], 1, "{:?}", m.skip.stats);
    }
}
