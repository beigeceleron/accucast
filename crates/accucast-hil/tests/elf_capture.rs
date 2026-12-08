//! A capture program run on the emulator instead of the console: `tri_textured.elf`
//! booted as dcload-ip starts it (`accucast_core::machine`), with KOS, the CPU's own TA
//! stream and the capture code (`hil/tests/common/hil_capture.c`) all running on the
//! model. The files it writes through `/pc` must equal the console's fixture: the
//! 8 MB VRAM before and after the re-render, so the TA's parameters and object lists
//! as well as the frame.
//!
//! The ELF is a build product (`make -C hil/tests/tri_textured` with the KOS
//! toolchain, not committed); without it the test is skipped with a note. It writes
//! to the absolute `HIL_OUT_DIR` compiled into it, which is mapped under a temporary
//! `/pc` root here.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_hil::fixture::Fixture;
use accucast_pvr::system::System;
use std::path::Path;

#[test]
fn tri_textured_elf_leaves_the_consoles_vram() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let elf_path = root.join("hil/tests/tri_textured/tri_textured.elf");
    let Ok(bytes) = std::fs::read(&elf_path) else {
        eprintln!("skipping: {} not built", elf_path.display());
        return;
    };
    let pc = std::env::temp_dir().join(format!("dc-elf-capture-{}", std::process::id()));
    let out = pc.join(root.strip_prefix("/").unwrap()).join("hil/out/tri_textured");
    std::fs::create_dir_all(&out).unwrap();

    let elf = Elf::parse(&bytes).unwrap();
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    m.dcload.root = Some(pc.clone());
    m.boot_dcload(&elf);
    let stop = m.run(300_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{console}");
    assert!(console.contains("HIL: done"), "{console}");

    let fx = Fixture::load(root.join("fixtures/tri_textured")).unwrap();
    for (name, want) in [("vram_pre.bin", &fx.vram_pre), ("vram_post.bin", &fx.vram_post)] {
        let got = std::fs::read(out.join(name)).unwrap();
        let bad = got.iter().zip(want.iter()).filter(|(a, b)| a != b).count();
        assert_eq!((got.len(), bad), (want.len(), 0), "{name}: bytes differing from the console's");
    }
    let _ = std::fs::remove_dir_all(&pc);
}
