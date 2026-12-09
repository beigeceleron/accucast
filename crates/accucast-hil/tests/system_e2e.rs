//! End to end through the CPU-side interface: for fixtures the renderer
//! reproduces exactly, program the PVR registers with plain bus writes, send
//! the display list (rebuilt from the hardware's own output, see
//! `accucast_hil::tareplay`) through the Store Queues to the TA FIFO, and start the
//! render. The TA must leave the hardware's parameter buffer and object lists
//! in VRAM, the Holly interrupt registers must show the list-end and
//! render-done events, and the frame must equal the hardware's.

use accucast_core::holly::{self, nrm};
use accucast_core::pvr_regs as r;
use accucast_core::sh4::cache::PhysMem;
use accucast_core::sh4::cache::{CacheBus, sq};
use accucast_core::sh4::{Bus, CacheOp, Cpu, sr};
use accucast_core::vram::Vram;
use accucast_hil::diff;
use accucast_hil::fb::FbLayout;
use accucast_hil::tareplay::{Report, rebuild};
use accucast_pvr::system::System;
use std::path::Path;

const P2_PVR: u32 = 0xA05F_8000;

/// Exact-rendering fixtures (see `fixtures.rs`) minus `user_clip`, whose hardware
/// lists depend on TA timing.
const FIXTURES: &[&str] = &[
    "tri_textured",
    "shading",
    "sprites",
    "culling",
    "depth_compare",
    "modvol_include",
    "modvol_exclude",
    "modvol_translucent",
    "tile_stress",
    "tr_layers",
    "tex_twiddled",
    "z_ruler",
    "z_slope",
    "fsaa",
    "rtt",
    "res_320x240",
];

/// The registers software would write for this fixture: the hardware's dump, with the
/// TA's addresses taken from the rebuilt layout (the dump holds the next frame's).
fn register_writes(rb: &accucast_hil::tareplay::Rebuilt) -> Vec<(u32, u32)> {
    let regs = rb.fx.regs();
    let mut v = Vec::new();
    for off in (0..0x2000u32).step_by(4) {
        if matches!(
            off,
            r::ID | r::REVISION | r::SOFTRESET | r::STARTRENDER | r::TA_LIST_INIT | r::TA_LIST_CONT
        ) || (r::TA_OL_POINTERS..r::PALETTE_RAM).contains(&off)
        {
            continue;
        }
        v.push((off, regs.get(off)));
    }
    for (off, val) in [
        (r::TA_ISP_BASE, rb.cfg.isp_base),
        (r::TA_OL_BASE, rb.cfg.ol_base),
        (r::TA_NEXT_OPB_INIT, rb.cfg.next_opb_init),
        (r::TA_ISP_LIMIT, 0x00FF_FFFC),
        (r::TA_OL_LIMIT, 0x00FF_FFFC),
    ] {
        v.push((off, val)); // later writes win
    }
    v
}

/// A System whose VRAM is as it was before the TA ran: all but the TA's own output.
fn prepare(rb: &accucast_hil::tareplay::Rebuilt) -> System {
    let fx = &rb.fx;
    let mut sys = System::new().expect("a Vulkan device");
    sys.dc.vram = Vram::from_dump64(&fx.vram_pre).unwrap();
    for a in (rb.isp_min..rb.last_end.max(rb.isp_min)).step_by(4) {
        sys.dc.vram.write32_32(a, 0);
    }
    for a in (rb.ol_min..rb.ol_end).step_by(4) {
        sys.dc.vram.write32_32(a, 0);
    }
    sys
}

fn run(name: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut report = Report::default();
    let rb = rebuild(name, &root, &mut report).unwrap();
    let mut bus = CacheBus::new(prepare(&rb));

    // Program the PVR the way software does: 32-bit writes to the register block.
    for (off, v) in register_writes(&rb) {
        bus.write32(P2_PVR + off, v);
    }
    bus.write32(P2_PVR + r::TA_LIST_INIT, 0x8000_0000);
    assert_eq!(
        bus.read32(P2_PVR + r::TA_NEXT_OPB),
        rb.cfg.next_opb_init >> 2,
        "{name}: TA_NEXT_OPB after list init (a word address, as the console reads it)"
    );

    // The display list goes out through Store Queue 0, 32 bytes per PREF, to 0x1000_0000.
    bus.write32(sq::QACR0, 0x10);
    assert_eq!(rb.stream.len() % 8, 0);
    for chunk in rb.stream.chunks(8) {
        // The rebuilt stream puts a user clip before every record, made up to give the
        // console's tiles; the console's own stream did not have them while the TA was
        // binning the record before (ta::Job): let the TA finish first.
        if chunk[0] >> 29 == 1 {
            let sys = &mut bus.mem;
            let t = sys.ta.as_mut().unwrap().bin_done_at(&mut sys.dc.vram);
            sys.advance(t);
        }
        for (i, w) in chunk.iter().enumerate() {
            bus.write32(sq::BASE + 4 * i as u32, *w);
        }
        bus.cache_op(CacheOp::Pref, sq::BASE);
    }

    finish(name, &rb, &mut bus);
}

/// Everything after the display list has been sent: the TA's output, the
/// interrupts, `STARTRENDER` and the frame.
fn finish(name: &str, rb: &accucast_hil::tareplay::Rebuilt, bus: &mut CacheBus<System>) {
    let fx = &rb.fx;
    let hw = Vram::from_dump64(&fx.vram_pre).unwrap();
    let regs = fx.regs();
    let (isp_cur, next_opb) = {
        let ta = bus.mem.ta.as_ref().expect("TA initialised");
        (ta.isp_cur, ta.next_opb)
    };
    assert_eq!(bus.read32(P2_PVR + r::TA_ISP_CURRENT), isp_cur);
    let mut bad = 0;
    for a in (rb.isp_min..rb.last_end.max(isp_cur)).step_by(4) {
        bad += (hw.read32_32(a) != bus.mem.dc.vram.read32_32(a)) as u32;
    }
    for a in (rb.ol_min..rb.ol_end.max(next_opb)).step_by(4) {
        bad += (hw.read32_32(a) != bus.mem.dc.vram.read32_32(a)) as u32;
    }
    assert_eq!(
        bad, 0,
        "{name}: {bad} words of TA output differ from the hardware's"
    );
    // The TA takes its time: its end-of-list interrupts are up when it is done.
    let done = bus.mem.ta_clock.done_at();
    bus.mem.advance(done);
    let istnrm = bus.mem.dc.intc.read(holly::ISTNRM);
    assert!(
        istnrm & (1 << nrm::TA_OPAQUE_LIST_DONE) != 0 || name == "tr_layers",
        "{name}: no opaque list-end interrupt, ISTNRM {istnrm:#x}"
    );

    // Interrupt path: unmask render-done at level 4 and take it after STARTRENDER.
    bus.mem.dc.intc.write(holly::ISTNRM, 0xFFFF_FFFF);
    bus.write32(0xA05F_6000 + 0x920, 1 << nrm::RENDER_DONE_TSP); // SB_IML4NRM
    assert_eq!(bus.mem.dc.intc.pending(0), None);
    bus.write32(P2_PVR + r::STARTRENDER, 1);
    assert_eq!(bus.mem.renders, 1);
    // The render takes time (accucast_pvr::timing): nothing until its done bits are due.
    assert_eq!(bus.mem.dc.intc.pending(0), None, "{name}: render done at STARTRENDER");
    let start = bus.mem.dc.now();
    while bus.mem.dc.intc.pending(0).is_none() {
        let t = bus.mem.next_event().expect("the render-done event");
        bus.mem.advance(t);
    }
    assert!(bus.mem.dc.now() - start > 100_000, "{name}: a render of {} cycles", bus.mem.dc.now() - start);
    assert_eq!(
        bus.mem.dc.intc.pending(0),
        Some(0x360),
        "{name}: render-done interrupt at level 4"
    );
    assert_eq!(bus.mem.dc.intc.pending(4), None);

    // And the frame equals the hardware's.
    let layout = FbLayout::from_write_regs(regs);
    let d = diff::diff_framebuffer(&layout, &fx.vram_post, bus.mem.dc.vram.as_bytes_mut(), 8).unwrap();
    assert!(
        d.is_identical(),
        "{name}: frame differs from the hardware's: {d}"
    );
}

#[test]
fn display_lists_through_the_store_queues_render_like_the_hardware() {
    for n in FIXTURES {
        run(n);
    }
}

/// The same, with SH-4 machine code doing the work: `hil/player/player.bin` programs the
/// registers from a table in RAM, sends the stream through Store Queue 0 with `PREF`,
/// starts the render and waits for the render-done bit, all executed by accucast-core's
/// interpreter.
#[test]
fn sh4_program_plays_display_lists() {
    let player =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/player/player.bin"))
            .expect("run hil/player/build.sh");
    let done = 0x8C00_1046u32; // `done` from build.sh
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    for name in ["tri_textured", "shading", "modvol_include", "tile_stress"] {
        let mut report = Report::default();
        let rb = rebuild(name, &root, &mut report).unwrap();
        let mut sys = prepare(&rb);
        // Program and data in system RAM (physical 0x0C00_0000 = P1 0x8C00_0000).
        for (i, b) in player.iter().enumerate() {
            sys.dc.write8(0x0C00_1000 + i as u32, *b);
        }
        let regs = register_writes(&rb); // later entries win, as for the direct writes
        sys.dc.write32(0x0C10_0000, regs.len() as u32);
        for (i, (off, v)) in regs.iter().enumerate() {
            sys.dc.write32(0x0C10_0004 + 8 * i as u32, *off);
            sys.dc.write32(0x0C10_0008 + 8 * i as u32, *v);
        }
        sys.dc.write32(0x0C20_0000, rb.stream.len() as u32 / 8);
        for (i, w) in rb.stream.iter().enumerate() {
            sys.dc.write32(0x0C20_0004 + 4 * i as u32, *w);
        }
        sys.dc.ta_poly.clear();
        let mut bus = CacheBus::new(sys);
        let mut cpu = Cpu::new();
        cpu.set_sr(sr::MD);
        cpu.pc = 0x8C00_1000;
        let mut steps = 0u64;
        while cpu.pc != done {
            // An instruction a cycle: the devices (the render-done bits) keep time with it.
            bus.mem.advance(steps);
            cpu.step(&mut bus);
            steps += 1;
            assert!(
                cpu.expevt == 0,
                "{name}: exception {:#x} at {:#x}",
                cpu.expevt,
                cpu.spc
            );
            assert!(
                steps < 20_000_000,
                "{name}: the program did not finish (pc {:#x})",
                cpu.pc
            );
        }
        assert_eq!(bus.mem.renders, 1, "{name}");
        assert!(
            bus.mem.ta_words as usize >= rb.stream.len(),
            "{name}: the stream reached the FIFO"
        );
        eprintln!("{name}: {steps} SH-4 instructions");
        // Same checks as the Rust-driven run, minus the interrupt dance (the program
        // polled ISTNRM itself).
        let fx = &rb.fx;
        let layout = FbLayout::from_write_regs(fx.regs());
        let d =
            diff::diff_framebuffer(&layout, &fx.vram_post, bus.mem.dc.vram.as_bytes_mut(), 8).unwrap();
        assert!(
            d.is_identical(),
            "{name}: frame differs from the hardware's: {d}"
        );
    }
}
