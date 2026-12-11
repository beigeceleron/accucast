//! The TA's YUV converter against the console: `hil/tests/yuv_suite` run on the whole
//! machine with the PVR (`accucast_pvr::system::System`), its `YUV` lines compared with
//! what the console printed (`hil/hw/yuv_suite.txt`): the converted texels (a CRC per
//! macroblock and of a guard after the output), `TA_YUV_TEX_CNT` and the end interrupt
//! after each macroblock, for YUV420 and YUV422, one texture and 16x16 textures, a width
//! that is not a power of two, a base written again mid-block (which on the console
//! restarts nothing, unlike the manual says), wrapping, CH2-DMA, and the TA's and the
//! ISP/TSP's soft resets (the TA's clears the converter). The `YUVT`
//! lines (how soon the interrupt came) are timing and are not compared.
//!
//! The ELF is a build product (`make -C hil/tests/yuv_suite` with the KOS toolchain);
//! without it, or without a Vulkan device, the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_core::rtc::Rtc;
use accucast_pvr::system::System;
use std::path::Path;

fn lines(s: &str) -> Vec<String> {
    s.lines().filter(|l| l.starts_with("YUV ")).map(String::from).collect()
}

#[test]
fn yuv_suite_elf_matches_the_console() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = root.join("hil/tests/yuv_suite/yuv_suite.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        return eprintln!("skipping: {} not built (make -C hil/tests/yuv_suite)", path.display());
    };
    let Ok(sys) = System::new() else { return eprintln!("skipping: no Vulkan device") };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(sys);
    // A fixed clock, so runs repeat: 2026-11-27 00:00:00 UTC.
    m.mem().dc.rtc = Rtc::new((1_795_737_600 + accucast_core::rtc::UNIX_DELTA) as u32);
    m.boot_dcload(&elf);
    let stop = m.run(400_000_000);
    let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "yuv_suite did not exit; pc {:08x}\n{out}", m.cpu.pc);
    let console = lines(&std::fs::read_to_string(root.join("hil/hw/yuv_suite.txt")).unwrap());
    let emu = lines(&out);
    // The timing lines, for comparing by eye (`-- --nocapture`).
    for l in out.lines().filter(|l| l.starts_with("YUVT ")) {
        eprintln!("emulator {l}");
    }
    assert!(console.len() > 60);
    for (e, c) in emu.iter().zip(&console) {
        assert_eq!(e, c);
    }
    assert_eq!(emu.len(), console.len(), "{out}");
}

/// The converter beside a render (`hil/tests/yuv_render`, `hil/hw/yuv_render.txt`): the
/// emulator's timing lines, printed for comparing by eye (`-- --nocapture`); the program
/// must run to its end.
#[test]
fn yuv_render_elf_runs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = root.join("hil/tests/yuv_render/yuv_render.elf");
    let Ok(bytes) = std::fs::read(&path) else {
        return eprintln!("skipping: {} not built (make -C hil/tests/yuv_render)", path.display());
    };
    let Ok(sys) = System::new() else { return eprintln!("skipping: no Vulkan device") };
    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(sys);
    m.mem().dc.rtc = Rtc::new((1_795_737_600 + accucast_core::rtc::UNIX_DELTA) as u32);
    m.boot_dcload(&elf);
    let stop = m.run(2_000_000_000);
    let out = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "yuv_render did not exit; pc {:08x}\n{out}", m.cpu.pc);
    for l in out.lines().filter(|l| l.starts_with("YUVR contend")) {
        eprintln!("emulator {l}");
    }
    assert!(out.contains("YUVR done"), "{out}");
}
