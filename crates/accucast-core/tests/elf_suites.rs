//! The console programs themselves, run on the whole machine: the KOS ELFs in
//! `hil/tests/*` booted as dcload-ip would start them (`accucast_core::machine`), their
//! console output compared with what the console printed (`hil/hw/*.txt`).
//!
//! Unlike `hw_suites.rs`, which replays each suite's scenarios on a hand-built
//! model, this runs KOS's startup, its threads, timers, the SPG and the Maple
//! bus, and the compiled scenario code.
//!
//! The ELFs are build products (`make -C hil/tests/<suite>` with the KOS
//! toolchain) and are not committed; a missing one skips its test with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_core::maple::controller::{Controller, PadState, button};
use accucast_core::maple::vmu::{Card, CardRef, Vmu};
use accucast_core::memmap::Dreamcast;
use accucast_core::rtc::Rtc;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn lines(s: &str, prefix: &str) -> Vec<String> {
    s.lines().filter(|l| l.starts_with(prefix)).map(String::from).collect()
}

/// Console output of `hil/tests/<suite>/<suite>.elf`, or `None` if it is not built.
fn run(suite: &str) -> Option<String> {
    run_with(suite, PadState::default()).map(|(out, _)| out)
}

/// The same, with the console's Maple setup: a controller in port A, held as
/// `pad` throughout, and a VMU with a freshly formatted card in its first slot.
/// Also returns the card.
fn run_with(suite: &str, pad: PadState) -> Option<(String, CardRef)> {
    let path = root().join("hil/tests").join(suite).join(format!("{suite}.elf"));
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/{suite})", path.display());
        return None;
    };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    let (controller, handle) = Controller::new();
    handle.set(pad);
    m.mem().maple.ports[0] = Some(Box::new(controller));
    let (vmu, card) = Vmu::new(Card::formatted([0x20, 0x26, 0x11, 0x27, 0, 0, 0, 4]));
    m.mem().maple.slots[0][0] = Some(Box::new(vmu));
    // A fixed clock, so runs are repeatable: 2026-11-27 00:00:00 UTC.
    m.mem().rtc = Rtc::new((1_795_737_600 + accucast_core::rtc::UNIX_DELTA) as u32);
    m.boot_dcload(&elf);
    let stop = m.run(200_000_000);
    assert_eq!(stop, Stop::Exit, "{suite} did not exit; pc {:08x}", m.cpu.pc);
    Some((String::from_utf8_lossy(&m.dcload.console).into_owned(), card))
}

fn hw(name: &str) -> String {
    std::fs::read_to_string(root().join("hil/hw").join(name)).unwrap()
}

/// The DMA controller and CH2-DMA (hil/tests/dma_suite). The `DMA boot` lines are
/// left out: the CH2 registers keep whatever the previous program left, so they change
/// from run to run on the console (`Dmac::at_boot` has the values after a reset).
#[test]
fn dma_suite_elf_matches_the_console() {
    let Some(out) = run("dma_suite") else { return };
    let keep = |v: Vec<String>| v.into_iter().filter(|l| !l.starts_with("DMA boot")).collect::<Vec<_>>();
    let emu = keep(lines(&out, "DMA "));
    let console = keep(lines(&hw("dma_suite.txt"), "DMA "));
    assert!(console.len() > 40);
    for (e, c) in emu.iter().zip(&console) {
        assert_eq!(e, c);
    }
    assert_eq!(emu.len(), console.len(), "{out}");
}

#[test]
fn sq_suite_elf_matches_the_console() {
    let Some(out) = run("sq_suite") else { return };
    assert_eq!(lines(&out, "SQ "), lines(&hw("sq_suite.txt"), "SQ "));
}

/// Scenario 19 is left out as in `hw_suites.rs` (unexplained on the console).
#[test]
fn cache_suite_elf_matches_the_console() {
    let Some(out) = run("cache_suite") else { return };
    // The line KOS printed for the console's controller (hil/suite-run.log).
    assert!(out.contains("  A0: Dreamcast Controller           (01000000: Controller)\n  A1: Visual Memory                  (0e000000: Clock, LCD, MemoryCard)\n"), "{out}");
    let emu = lines(&out, "CS ");
    let console = lines(&hw("cache_suite.txt"), "CS ");
    assert_eq!(emu.len(), console.len(), "{out}");
    for (e, c) in emu.iter().zip(&console) {
        if !e.starts_with("CS 19 ") {
            assert_eq!(e, c);
        }
    }
}

/// KOS's controller driver against the pad model: `hil/tests/pad_read` prints
/// what `maple_dev_status` reports while the pad is held.
#[test]
fn pad_read_sees_the_held_controller() {
    let pad = PadState { buttons: button::A | button::START, rtrig: 0x40, ltrig: 0xFF, joy: (0, 0xFF), joy2: (0x80, 0x80) };
    let Some((out, _)) = run_with("pad_read", pad) else { return };
    let got = lines(&out, "PAD ");
    assert_eq!(got[0], "PAD port=0 unit=0 caps=fe060f00 name=Dreamcast Controller");
    assert_eq!(got.len(), 4, "{out}");
    for (i, l) in got[1..].iter().enumerate() {
        assert_eq!(*l, format!("PAD {i} buttons=0000000c ltrig=255 rtrig=64 joy=-128,127 joy2=0,0"));
    }
}

/// KOS's VMU file system on the VMU model: `hil/tests/vmu_rw` writes a 600-byte
/// file to /vmu/a1, reads it back, lists the card and deletes the file.
#[test]
fn vmu_rw_writes_reads_and_deletes_a_file() {
    let Some((out, card)) = run_with("vmu_rw", PadState::default()) else { return };
    let got = lines(&out, "VMU ");
    let want = [
        "VMU unit=A1 name=Visual Memory funcs=0e000000 fd0=403f7e7e",
        "VMU free=200",
        "VMU wrote=600",
        "VMU free=198",
        "VMU read=600 match=1",
        "VMU dir . -1",
        "VMU dir .. -1",
        "VMU dir EMUTEST 1024",
        "VMU unlink=0",
        "VMU free=200",
    ];
    assert_eq!(got, want, "{out}");
    let c = card.borrow();
    assert!(c.dirty);
    // The two data blocks KOS used still hold the file (unlink only frees them):
    // it allocates from the top of the user area down.
    let pattern: Vec<u8> = (0..512).map(|i| b'a' + (i % 26) as u8).collect();
    assert_eq!(&c.flash[199 * 512..200 * 512], &pattern[..]);
}

/// The AICA clock through KOS: `hil/tests/clock_read` reads it, sets it, and
/// sees it advance with machine time.
#[test]
fn clock_read_sees_the_rtc() {
    let Some((out, _)) = run_with("clock_read", PadState::default()) else { return };
    let got = lines(&out, "RTC ");
    assert_eq!(got.len(), 3, "{out}");
    // KOS read the clock at boot, a fraction of a second before main.
    assert_eq!(got[0], "RTC start=1795737600 boot=1795737600");
    assert_eq!(got[1], "RTC set rv=0 now=1000000000");
    assert_eq!(got[2], "RTC later=1000000002 delta=2");
}

/// Scenarios where accucast-core and the console still disagree, with the reason. Every
/// other scenario's lines must match `hil/hw/exc_suite/exc_out.txt` exactly.
/// None now: `sc_i_latency` (TMU1 has already underflowed when the LDC unmasks) was the
/// last, and the timing model gets it.
const EXC_KNOWN: &[(&str, &str)] = &[];

/// `hil/tests/exc_suite` run on the emulator, every scenario but the opcode sweep,
/// against the console's output (2026-11-29). The program reads `exc.bin` and
/// `exc.list` from the directory baked in at build time, through dcload's `/pc`;
/// the test gives dcload a private root holding them there.
#[test]
fn exc_suite_elf_matches_the_console() {
    let path = root().join("hil/tests/exc_suite/exc_suite.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipping: {} not built (make -C hil/tests/exc_suite)", path.display());
        return;
    };
    let exc = root().join("hil/exc");
    let out_dir = root().join("hil/out/exc_suite").canonicalize().unwrap_or_else(|_| {
        std::fs::create_dir_all(root().join("hil/out/exc_suite")).unwrap();
        root().join("hil/out/exc_suite").canonicalize().unwrap()
    });
    let tmp = std::env::temp_dir().join(format!("exc_suite_test_{}", std::process::id()));
    let dir = tmp.join(out_dir.strip_prefix("/").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(exc.join("exc.bin"), dir.join("exc.bin")).unwrap();
    let list: String = std::fs::read_to_string(exc.join("exc.list"))
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with("sw_"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(dir.join("exc.list"), list).unwrap();

    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(Dreamcast::new());
    m.dcload.root = Some(tmp.clone());
    m.boot_dcload(&elf);
    let stop = m.run(400_000_000);
    assert_eq!(stop, Stop::Exit, "exc_suite did not exit; pc {:08x}", m.cpu.pc);
    let emu = std::fs::read_to_string(dir.join("exc_out.txt")).unwrap();
    std::fs::remove_dir_all(&tmp).ok();

    let scenario = |l: &str| l.split_whitespace().nth(1).unwrap_or("").to_string();
    let keep = |l: &&str| l.starts_with("EX ") && !EXC_KNOWN.iter().any(|(n, _)| scenario(l) == *n);
    let console = hw("exc_suite/exc_out.txt");
    let hw_lines: Vec<&str> = console.lines().filter(keep).filter(|l| !l.starts_with("EX sw_")).collect();
    let emu_lines: Vec<&str> = emu.lines().filter(keep).collect();
    assert!(hw_lines.len() > 300, "{} console lines", hw_lines.len());
    for (h, e) in hw_lines.iter().zip(&emu_lines) {
        assert_eq!(h, e, "first difference");
    }
    assert_eq!(hw_lines.len(), emu_lines.len());
}
