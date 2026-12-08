//! Where the interpreter's time goes: one instruction loop timed at each layer.
//!
//!   cargo run --release -p accucast-core --example mips_bench            the layers
//!   cargo run --release -p accucast-core --example mips_bench -- <elf>   a program on the machine
//!   PCHIST=1 ... -- <elf>     where it runs, CCR, instructions per step
//!   PROF=<file> ... -- <elf>  sample the host PC every millisecond (x86-64 Linux; see `prof`)
//!   TRACE=1 ...               the loop's first PCs (it must stay in the loop)
//!
//! A: `Cpu::step` on a flat RAM `Bus` (the core alone);
//! A2: through a `CacheBus` over flat memory (the cache model);
//! B: through `CacheBus<OnChip<Dreamcast>>` (plus the on-chip block and memory map);
//! B2: B with the caches off; C: `Machine::run` (B plus syscall checks, device time,
//! interrupt polling, which it skips while nothing can be taken); D: `decode` alone;
//! E: single bus accesses.
//!
//! The loop (7 instructions: two adds, a move, a store, a load, DT, BF) runs from P1;
//! dcload's CCR leaves P1 write-through, so its store reaches the memory map.

use accucast_core::elf::{Elf, Segment};
use accucast_core::machine::Machine;
use accucast_core::memmap::Dreamcast;
use accucast_core::sh4::{Bus, Cpu, decode, sr};
use std::time::Instant;

const ORG: u32 = 0x8C01_0000;

/// add #1,r1; mov r1,r3; add r3,r4; mov.l r4,@r5; mov.l @r5,r6; dt r2; bf loop,
/// with the data pointer and the count in a literal pool after the code (0x18, 0x1C).
fn program() -> Vec<u8> {
    let code: [u16; 12] = [
        0xD505, // mov.l @(20,pc),r5 -> 0x18: data pointer
        0xD206, // mov.l @(24,pc),r2 -> 0x1C: count
        0xE100, // mov #0,r1
        0x7101, // loop: add #1,r1
        0x6313, // mov r1,r3
        0x343C, // add r3,r4
        0x2542, // mov.l r4,@r5
        0x6652, // mov.l @r5,r6
        0x4210, // dt r2
        0x8BF8, // bf loop
        0x0009, 0x0009,
    ];
    let mut d: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
    assert_eq!(d.len(), 0x18);
    d.extend(0x8C02_0000u32.to_le_bytes());
    d.extend(0x7FFF_FFFFu32.to_le_bytes());
    d
}

struct Ram(Vec<u8>);
impl Bus for Ram {
    fn read8(&mut self, a: u32) -> u8 {
        self.0[(a & 0xFF_FFFF) as usize]
    }
    fn read16(&mut self, a: u32) -> u16 {
        let i = (a & 0xFF_FFFF) as usize;
        u16::from_le_bytes([self.0[i], self.0[i + 1]])
    }
    fn read32(&mut self, a: u32) -> u32 {
        let i = (a & 0xFF_FFFF) as usize;
        u32::from_le_bytes(self.0[i..i + 4].try_into().unwrap())
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.0[(a & 0xFF_FFFF) as usize] = v;
    }
    fn write16(&mut self, a: u32, v: u16) {
        let i = (a & 0xFF_FFFF) as usize;
        self.0[i..i + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn write32(&mut self, a: u32, v: u32) {
        let i = (a & 0xFF_FFFF) as usize;
        self.0[i..i + 4].copy_from_slice(&v.to_le_bytes());
    }
}

/// Flat physical memory behind a CacheBus (no on-chip block, no memory map).
struct FlatPhys(Vec<u8>);
impl accucast_core::sh4::cache::PhysMem for FlatPhys {
    fn read8(&mut self, a: u32) -> u8 {
        self.0[(a & 0xFF_FFFF) as usize]
    }
    fn read16(&mut self, a: u32) -> u16 {
        let i = (a & 0xFF_FFFF) as usize;
        u16::from_le_bytes([self.0[i], self.0[i + 1]])
    }
    fn read32(&mut self, a: u32) -> u32 {
        let i = (a & 0xFF_FFFF) as usize;
        u32::from_le_bytes(self.0[i..i + 4].try_into().unwrap())
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.0[(a & 0xFF_FFFF) as usize] = v;
    }
    fn write16(&mut self, a: u32, v: u16) {
        let i = (a & 0xFF_FFFF) as usize;
        self.0[i..i + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn write32(&mut self, a: u32, v: u32) {
        let i = (a & 0xFF_FFFF) as usize;
        self.0[i..i + 4].copy_from_slice(&v.to_le_bytes());
    }
}


/// A sampling profiler for want of `perf`: SIGPROF every millisecond of CPU time, the
/// interrupted RIP into a table, written at the end as load-relative addresses with
/// their counts (`PROF=<file>`; join it with `nm -n` or `objdump -d`).
mod prof {
    use std::sync::atomic::{AtomicUsize, Ordering};
    const N: usize = 1 << 20;
    static mut RIPS: [u64; N] = [0; N];
    static AT: AtomicUsize = AtomicUsize::new(0);
    #[repr(C)]
    struct SigAction {
        handler: usize,
        mask: [u64; 16],
        flags: i32,
        restorer: usize,
    }
    #[repr(C)]
    struct ITimerVal {
        interval: [i64; 2],
        value: [i64; 2],
    }
    unsafe extern "C" {
        fn sigaction(sig: i32, act: *const SigAction, old: *mut SigAction) -> i32;
        fn setitimer(which: i32, new: *const ITimerVal, old: *mut ITimerVal) -> i32;
    }
    extern "C" fn on_prof(_sig: i32, _info: *mut u8, uc: *mut u8) {
        // x86-64 glibc: ucontext_t.uc_mcontext.gregs[REG_RIP] is at 40 + 16 * 8.
        let rip = unsafe { *(uc.add(168) as *const u64) };
        let i = AT.fetch_add(1, Ordering::Relaxed);
        if i < N {
            unsafe { (&raw mut RIPS).cast::<u64>().add(i).write(rip) };
        }
    }
    pub fn start() {
        let act = SigAction { handler: on_prof as *const () as usize, mask: [0; 16], flags: 4 | 0x1000_0000, restorer: 0 }; // SA_SIGINFO | SA_RESTART
        let tv = ITimerVal { interval: [0, 1000], value: [0, 1000] };
        unsafe {
            assert_eq!(sigaction(27, &act, std::ptr::null_mut()), 0);
            assert_eq!(setitimer(2, &tv, std::ptr::null_mut()), 0);
        }
    }
    pub fn finish(path: &str) {
        let tv = ITimerVal { interval: [0, 0], value: [0, 0] };
        unsafe { setitimer(2, &tv, std::ptr::null_mut()) };
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let base = u64::from_str_radix(maps.split('-').next().unwrap(), 16).unwrap();
        let n = AT.load(Ordering::Relaxed).min(N);
        let mut h: std::collections::BTreeMap<u64, u64> = Default::default();
        for i in 0..n {
            *h.entry(unsafe { (&raw const RIPS).cast::<u64>().add(i).read() }.wrapping_sub(base)).or_default() += 1;
        }
        let out: String = h.iter().map(|(a, c)| format!("{a:x} {c}\n")).collect();
        std::fs::write(path, out).unwrap();
        println!("   {n} samples -> {path}");
    }
}

fn report(name: &str, insns: u64, t: Instant) {
    let s = t.elapsed().as_secs_f64();
    println!("{name:44} {:7.1} M insns/s  ({:5.1} ns each)", insns as f64 / s / 1e6, s * 1e9 / insns as f64);
}

fn main() {
    if let Some(path) = std::env::args().nth(1) {
        // A real program on the whole machine, with what its accesses did.
        let elf = Elf::parse(&std::fs::read(&path).unwrap()).unwrap();
        let mut m = Machine::new(Dreamcast::new());
        m.boot_dcload(&elf);
        if std::env::var("PCHIST").is_ok() {
            let mut h: std::collections::HashMap<u32, u64> = Default::default();
            let mut region = [0u64; 8];
            let mut ccrs: std::collections::BTreeMap<u32, u64> = Default::default();
            let mut per_step: std::collections::BTreeMap<u64, u64> = Default::default();
            for _ in 0..300_000_000u64 {
                let pc = m.cpu.pc;
                *ccrs.entry(m.bus.ccr()).or_default() += 1;
                let before = m.cpu.insns;
                region[(pc >> 29) as usize] += 1;
                if pc >> 29 == 5 {
                    *h.entry(pc & !0xFF).or_default() += 1;
                }
                let stop = m.step();
                *per_step.entry(m.cpu.insns - before).or_default() += 1;
                if stop.is_some() {
                    break;
                }
            }
            println!("instructions per step: {per_step:?}; insns {} steps {} slept {} stats {:?}", m.cpu.insns, m.steps, m.slept, m.bus.stats);
            println!("steps by area (P0..P4 = 0-3, 4, 5, 6, 7): {region:?}");
            println!("steps by CCR: {:x?}", ccrs);
            let mut v: Vec<_> = h.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1));
            for (pc, n) in v.iter().take(8) {
                let sym = elf.symbolize(*pc).map(|(s, o)| format!("{}+{o:#x}", s.name)).unwrap_or_default();
                println!("   P2 {pc:08x} {n:>10} {sym}");
            }
            return;
        }
        let prof = std::env::var("PROF").ok();
        if prof.is_some() {
            prof::start();
        }
        let t = Instant::now();
        let stop = m.run(300_000_000);
        report(&format!("{path} ({stop:?})"), m.cpu.insns, t);
        if let Some(p) = prof {
            prof::finish(&p);
        }
        println!("   {:?}", m.bus.stats);
        return;
    }
    let n: u64 = 50_000_000;
    let prog = program();

    // A: the core on flat RAM
    let mut ram = Ram(vec![0; 1 << 24]);
    ram.0[(ORG & 0xFF_FFFF) as usize..][..prog.len()].copy_from_slice(&prog);
    let mut c = Cpu::new();
    c.set_sr(sr::MD | (0xF << sr::IMASK_SHIFT));
    c.pc = ORG;
    let t = Instant::now();
    c.run(&mut ram, n);
    report("A  Cpu::step, flat RAM", c.insns, t);

    // A2: the core through a CacheBus over flat memory
    let mut flat = FlatPhys(vec![0; 1 << 24]);
    flat.0[(ORG & 0xFF_FFFF) as usize..][..prog.len()].copy_from_slice(&prog);
    let mut cb = accucast_core::sh4::cache::CacheBus::new(flat);
    cb.set_ccr(0x0909);
    let mut c = Cpu::new();
    c.set_sr(sr::MD | (0xF << sr::IMASK_SHIFT));
    c.pc = ORG;
    let t = Instant::now();
    c.run(&mut cb, n);
    report("A2 Cpu::step, CacheBus<flat memory>", c.insns, t);

    // B and C need the machine
    let elf = Elf { entry: ORG, segments: vec![Segment { vaddr: ORG, memsz: prog.len() as u32, data: prog.clone() }], symbols: vec![] };
    let mut m = Machine::new(Dreamcast::new());
    m.boot_dcload(&elf);
    m.cpu.pc = ORG; // P1: cached, as KOS code runs
    if std::env::var("TRACE").is_ok() {
        for _ in 0..40 {
            print!("{:08x} ", m.cpu.pc);
            m.cpu.step(&mut m.bus);
        }
        println!("\nsr {:08x} r2 {:08x} r5 {:08x} stats {:?}", m.cpu.sr, m.cpu.r[2], m.cpu.r[5], m.bus.stats);
        assert!(m.cpu.pc >= ORG && m.cpu.pc < ORG + 0x14, "the loop must stay in the loop");
        return;
    }
    let t = Instant::now();
    m.cpu.run(&mut m.bus, n);
    report("B  Cpu::step, CacheBus<OnChip<Dreamcast>>", m.cpu.insns, t);
    println!("   B cache stats: {:?}", m.bus.stats);

    let mut m = Machine::new(Dreamcast::new());
    m.boot_dcload(&elf);
    m.bus.set_ccr(0);
    m.cpu.pc = ORG;
    let t = Instant::now();
    m.cpu.run(&mut m.bus, n);
    report("B2 as B with the caches off (CCR = 0)", m.cpu.insns, t);

    let mut m = Machine::new(Dreamcast::new());
    m.boot_dcload(&elf);
    m.cpu.pc = ORG;
    let t = Instant::now();
    m.run(n);
    report("C  Machine::run", m.cpu.insns, t);

    // E: the bus alone: instruction fetches and data reads, flat RAM against the machine's bus
    let t = Instant::now();
    for i in 0..n {
        std::hint::black_box(ram.fetch(std::hint::black_box(ORG + ((i as u32) & 15) * 2)));
    }
    report("E1 fetch, flat RAM", n, t);
    let mut m = Machine::new(Dreamcast::new());
    m.boot_dcload(&elf);
    let t = Instant::now();
    for i in 0..n {
        std::hint::black_box(m.bus.fetch(std::hint::black_box(ORG + ((i as u32) & 15) * 2)));
    }
    report("E2 fetch, CacheBus (I-cache hit)", n, t);
    let t = Instant::now();
    for i in 0..n {
        std::hint::black_box(m.bus.read32(std::hint::black_box(0x8C02_0000 + ((i as u32) & 7) * 4)));
    }
    report("E3 read32, CacheBus (O-cache hit)", n, t);
    let t = Instant::now();
    for i in 0..n {
        std::hint::black_box(m.bus.read32(std::hint::black_box(0xAC02_0000 + ((i as u32) & 7) * 4)));
    }
    report("E4 read32, CacheBus uncached (P2 -> memory map)", n, t);

    // D: decode alone, over the loop's opcodes
    let ops = [0x7101u16, 0x6313, 0x343C, 0x2542, 0x6652, 0x4210, 0x8BF8];
    let t = Instant::now();
    for i in 0..n {
        std::hint::black_box(decode(std::hint::black_box(ops[(i % 7) as usize])));
    }
    report("D  decode() alone", n, t);
}
