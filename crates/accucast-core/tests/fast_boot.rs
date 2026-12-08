//! The fast core through the console's power-on: the boot
//! ROM from reset with the dcload-ip disc in the drive and the console's flash, once on
//! the interpreter and once with the fast core, ten million steps at a time, compared as
//! in `fast_elf.rs`.
//!
//! The ROM, flash and disc are the user's own dumps and not in the repository:
//! `DC_BIOS_DIR` holds `dc_boot.bin`, `dc_flash.bin` and `dcload-ip-cd/` (default
//! `../bios` beside the repository); without them the test is skipped. `FAST_BOOT_STEPS`
//! caps the run (default 400 million steps). With no renderer behind this machine (the
//! PVR's render-done interrupts are `accucast-pvr`'s), the ROM stops in a wait for its first
//! frame after about 400 million steps, and both cores wait there alike; the boot to
//! dcload-ip runs in the frontend (`accucast --core fast boot`).

use accucast_core::machine::{Machine, Stop};
use accucast_core::maple::controller::{Controller, PadState};
use accucast_core::memmap::Dreamcast;
use accucast_core::sh4::fast::FastCore;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn bios_dir() -> PathBuf {
    std::env::var("DC_BIOS_DIR").map(PathBuf::from).unwrap_or_else(|_| accucast_core::deps_dir().join("bios"))
}

fn machine(fast: bool) -> Option<Machine<Dreamcast>> {
    let dir = bios_dir();
    let rom = std::fs::read(dir.join("dc_boot.bin")).ok()?;
    let flash = std::fs::read(dir.join("dc_flash.bin")).ok()?;
    let disc = accucast_core::gdrom::Disc::load(&dir.join("dcload-ip-cd")).ok()?;
    let mut m = Machine::new(Dreamcast::new());
    let (controller, handle) = Controller::new();
    handle.set(PadState::default());
    m.mem().maple.ports[0] = Some(Box::new(controller));
    m.mem().load_rom(&rom);
    m.mem().gdrom = accucast_core::gdrom::Gdrom::new(Some(disc));
    m.mem().load_flash(&flash);
    if fast {
        let mut f = FastCore::new();
        // FAST_CORE=block: the block interpreter alone; generated code otherwise.
        f.jit = std::env::var("FAST_CORE").map_or(true, |v| v != "block");
        // (Events counted with no counter running too: the totals are compared.)
        f.always_count = true;
        m.fast = Some(Box::new(f));
    }
    Some(m)
}

#[test]
fn fast_core_boots_as_the_interpreter() {
    let (Some(mut a), Some(mut b)) = (machine(false), machine(true)) else {
        eprintln!("skipping: no boot ROM, flash or disc in {}", bios_dir().display());
        return;
    };
    let cap = std::env::var("FAST_BOOT_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(400_000_000u64);
    let (mut ta, mut tb) = (Duration::ZERO, Duration::ZERO);
    let chunk = 10_000_000;
    loop {
        let left = cap - a.steps;
        let t = Instant::now();
        let sa = a.run(chunk.min(left));
        ta += t.elapsed();
        let t = Instant::now();
        let sb = b.run(chunk.min(left));
        tb += t.elapsed();
        assert_eq!(sa, sb, "stopped differently at step {}", a.steps);
        assert_eq!(format!("{:?}", a.cpu), format!("{:?}", b.cpu), "cpu by step {}", a.steps);
        assert_eq!((a.steps, a.cycles, a.slept), (b.steps, b.cycles, b.slept), "clock by step {}", a.steps);
        assert_eq!((a.pipe.carry(), a.pipe.held(), a.pipe.fetch_state()), (b.pipe.carry(), b.pipe.held(), b.pipe.fetch_state()), "pipeline by step {}", a.steps);
        assert_eq!(a.pipe.event_totals(), b.pipe.event_totals(), "events by step {}", a.steps);
        assert_eq!(a.bus.stats, b.bus.stats, "caches by step {}", a.steps);
        assert_eq!(format!("{:?}", a.pipe.pmu), format!("{:?}", b.pipe.pmu), "counters by step {}", a.steps);
        assert!(a.bus.ic[..] == b.bus.ic[..] && a.bus.oc[..] == b.bus.oc[..], "cache contents by step {}", a.steps);
        assert!(a.bus.sq == b.bus.sq && a.bus.ccr() == b.bus.ccr(), "store queues or CCR by step {}", a.steps);
        let (mut ba, bb) = (a.bus.bsc.clone(), b.bus.bsc.clone());
        (ba.fetch, ba.fetch_target) = (bb.fetch, bb.fetch_target);
        assert_eq!(format!("{ba:?}"), format!("{bb:?}"), "bus by step {}", a.steps);
        assert!(a.mem().ram == b.mem().ram, "RAM by step {}", a.steps);
        assert!(a.mem().vram.as_bytes() == b.mem().vram.as_bytes(), "video memory by step {}", a.steps);
        if sa != Stop::Limit || a.steps >= cap {
            eprintln!(
                "boot: {} steps, {} cycles alike ({sa:?}, pc {:08x}); interpreter {:.1} s, fast core {:.1} s ({:.2}x); {:?}",
                a.steps,
                a.cycles,
                a.cpu.pc,
                ta.as_secs_f64(),
                tb.as_secs_f64(),
                ta.as_secs_f64() / tb.as_secs_f64(),
                b.fast.as_ref().unwrap().stats
            );
            break;
        }
    }
}
