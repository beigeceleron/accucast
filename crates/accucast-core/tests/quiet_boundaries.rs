//! What the machine does must not depend on how often the devices are told the time: a
//! deadline every 977 cycles besides the devices' own (`Dreamcast::extra_deadline`) ends
//! the fast core's quiet runs at many more places, and a program must run the same, to the
//! cycle. (The BBA took frames off the wire on the time it was called at rather than its
//! own schedule, and an extra deadline turned the 40 s dcload boot down another path;
//! `bba.rs` tests that. This is the same property for the CPU's own polling of a device.)

use accucast_core::dcload;
use accucast_core::elf::{Elf, Segment};
use accucast_core::machine::{Machine, Stop};
use accucast_core::memmap::Dreamcast;
use accucast_core::sh4::fast::FastCore;

/// Polls SPG_STATUS until its value has changed 100 times (the scanline moves), then
/// exits through dcload.
fn program() -> Elf {
    let code: [u16; 16] = [
        0xD107, // mov.l @(0x20),r1   SPG_STATUS
        0xE300, // mov #0,r3
        0x6212, // mov.l @r1,r2
        0x6012, // loop: mov.l @r1,r0
        0x3200, // cmp/eq r0,r2
        0x89FC, // bt loop
        0x6203, // mov r0,r2
        0x7301, // add #1,r3
        0x6033, // mov r3,r0
        0x8864, // cmp/eq #100,r0
        0x8BF7, // bf loop
        0xD003, // mov.l @(0x24),r0   dcload's vector
        0x6002, // mov.l @r0,r0
        0xE40F, // mov #15,r4         EXIT
        0x400B, // jsr @r0
        0x0009, // nop
    ];
    let mut data: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
    data.extend(0xA05F_810Cu32.to_le_bytes());
    data.extend(dcload::VECTOR_ADDR.to_le_bytes());
    Elf { entry: 0x8C01_0000, segments: vec![Segment { vaddr: 0x8C01_0000, memsz: data.len() as u32, data }], symbols: vec![] }
}

fn run(extra: Option<u64>) -> (Stop, u64, u64) {
    let mut m = Machine::new(Dreamcast::new());
    m.mem().extra_deadline = extra;
    m.boot_dcload(&program());
    m.fast = Some(Box::new(FastCore::new()));
    let stop = m.run(100_000_000);
    (stop, m.steps, m.cycles)
}

#[test]
fn extra_deadlines_change_nothing() {
    let (a, b) = (run(None), run(Some(977)));
    assert_eq!(a.0, Stop::Exit);
    assert_eq!(a, b, "stop, steps, cycles");
}

/// `hil/tests/aica_bus` (a build product; skipped if missing): it polls `ISTEXT` for the
/// AICA's interrupt line, so the CPU waits on the AICA's thread at every read.
#[test]
fn extra_deadlines_change_nothing_with_the_aica_line() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/tests/aica_bus/aica_bus.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built", path.display());
        return;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let run = |extra| {
        let mut m = Machine::new(Dreamcast::new());
        m.mem().extra_deadline = extra;
        m.boot_dcload(&elf);
        m.fast = Some(Box::new(FastCore::new()));
        let stop = m.run(1_000_000_000);
        (stop, m.steps, m.cycles, m.dcload.console.clone())
    };
    let (a, b) = (run(None), run(Some(977)));
    assert_eq!(a.0, Stop::Exit);
    assert_eq!((a.0, a.1, a.2), (b.0, b.1, b.2), "stop, steps, cycles");
    assert!(a.3 == b.3, "console output");
}
