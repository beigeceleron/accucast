use super::*;

/// 64 KiB of flat little-endian RAM; addresses wrap.
struct Ram(Vec<u8>);

impl Ram {
    fn new() -> Self {
        Ram(vec![0; 0x10000])
    }
    fn load(&mut self, at: u32, prog: &[u16]) {
        for (i, w) in prog.iter().enumerate() {
            self.write16(at + 2 * i as u32, *w);
        }
    }
}

impl Bus for Ram {
    fn read8(&mut self, a: u32) -> u8 {
        self.0[(a & 0xFFFF) as usize]
    }
    fn read16(&mut self, a: u32) -> u16 {
        u16::from_le_bytes([self.read8(a), self.read8(a + 1)])
    }
    fn read32(&mut self, a: u32) -> u32 {
        u32::from(self.read16(a)) | u32::from(self.read16(a + 2)) << 16
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.0[(a & 0xFFFF) as usize] = v;
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.write8(a, v as u8);
        self.write8(a + 1, (v >> 8) as u8);
    }
    fn write32(&mut self, a: u32, v: u32) {
        self.write16(a, v as u16);
        self.write16(a + 2, (v >> 16) as u16);
    }
}

const CODE: u32 = 0x1000;

/// A privileged core on bank 0 with the program loaded at `CODE`.
fn setup(prog: &[u16]) -> (Cpu, Ram) {
    let mut ram = Ram::new();
    ram.load(CODE, prog);
    let mut cpu = Cpu::new();
    cpu.set_sr(sr::MD);
    cpu.pc = CODE;
    (cpu, ram)
}

fn run(prog: &[u16], steps: u64) -> (Cpu, Ram) {
    let (mut cpu, mut ram) = setup(prog);
    for _ in 0..steps {
        cpu.step(&mut ram);
    }
    (cpu, ram)
}

#[test]
fn decode_samples() {
    assert_eq!(decode(0x0009), Op::Nop);
    assert_eq!(decode(0x000B), Op::Rts);
    assert_eq!(decode(0xE105), Op::MovI { n: 1, imm: 5 });
    assert_eq!(decode(0xE1FF), Op::MovI { n: 1, imm: -1 });
    assert_eq!(decode(0x7103), Op::AddI { n: 1, imm: 3 });
    assert_eq!(decode(0x3214), Op::Alu { op: Alu::Div1, n: 2, m: 1 });
    assert_eq!(decode(0x4128), Op::Un { op: Un::Shll16, n: 1 });
    assert_eq!(decode(0x410B), Op::Jsr { n: 1 });
    assert_eq!(decode(0xAFFF), Op::Bra { disp: -2 });
    assert_eq!(decode(0x8BFE), Op::Bf { disp: -4 });
    assert_eq!(decode(0xD203), Op::LoadPc { sz: Sz::L, n: 2, disp: 12 });
    assert_eq!(decode(0x0212), Op::StoreSys { reg: Sys::Gbr, n: 2 });
    assert_eq!(decode(0x02B2), Op::StoreSys { reg: Sys::Bank(3), n: 2 });
    assert_eq!(decode(0x4237), Op::LoadSysInc { reg: Sys::Ssr, m: 2 });
    assert_eq!(decode(0x42FE), Op::LoadSys { reg: Sys::Bank(7), m: 2 });
    assert_eq!(decode(0xF3FD), Op::Fpu { op: FOp::Fschg, n: 0, m: 0 });
    assert_eq!(decode(0xF1FD), Op::Fpu { op: FOp::Ftrv, n: 0, m: 0 });
    assert_eq!(decode(0xF2ED), Op::Fpu { op: FOp::Fipr, n: 0, m: 2 });
}

#[test]
fn decode_rejects_undefined() {
    // Opcodes the console's sweep found illegal (hil/hw/exc_suite/sw_opsweep.bin, 0x18).
    // Most other undefined encodings run on the console as some aliased instruction,
    // which accucast-core does not know yet and still treats as illegal.
    for w in [0x00CA, 0x00DA, 0x00EA, 0x003B, 0x007B, 0x40C2, 0x40C6, 0x40CA, 0xFFFD] {
        assert_eq!(decode(w), Op::Illegal, "{w:04x}");
    }
    // The operand-less ones ignore bits 11:8.
    assert_eq!(decode(0x0108), Op::Clrt);
    assert_eq!(decode(0x0F1B), Op::Sleep);
    assert_eq!(decode(0x052B), Op::Rte);
}

#[test]
fn decode_total_and_delay_slot_classes() {
    let mut legal = 0;
    for w in 0..=0xFFFFu16 {
        let op = decode(w);
        if op != Op::Illegal {
            legal += 1;
        }
        if op.has_delay_slot() {
            assert!(op.is_branch());
        }
    }
    assert!(legal > 30_000, "{legal}");
}

#[test]
fn immediate_arithmetic() {
    let (c, _) = run(&[0xE105, 0x7103, 0xE2FE, 0x321C], 4); // r1=5+3, r2=-2, add r1,r2
    assert_eq!(c.r[1], 8);
    assert_eq!(c.r[2], 6);
}

#[test]
fn addc_chain_makes_64_bit_add() {
    // (r1:r0) += (r3:r2) with r0=0xFFFFFFFF, r1=1, r2=1, r3=2.
    let (mut c, mut ram) = setup(&[0x0008, 0x302E, 0x313E]); // clrt; addc r2,r0; addc r3,r1
    c.r[0] = 0xFFFF_FFFF;
    c.r[1] = 1;
    c.r[2] = 1;
    c.r[3] = 2;
    c.run(&mut ram, 3);
    assert_eq!((c.r[1], c.r[0]), (4, 0));
}

#[test]
fn subc_negc_addv_flags() {
    let (mut c, mut ram) = setup(&[0x0008, 0x301A, 0x303F]); // clrt; subc r1,r0; addv r3,r0
    c.r[0] = 0;
    c.r[1] = 1;
    c.run(&mut ram, 2);
    assert_eq!(c.r[0], 0xFFFF_FFFF);
    assert!(c.t(), "borrow");
    c.r[0] = 0x7FFF_FFFF;
    c.r[3] = 1;
    c.run(&mut ram, 1);
    assert!(c.t(), "signed overflow");
}

#[test]
fn bra_runs_delay_slot_and_skips() {
    // 1000: bra +1 -> 1006; 1002: mov #1,r1 (slot); 1004: mov #2,r2 (skipped); 1006: mov #3,r3
    let (c, _) = run(&[0xA001, 0xE101, 0xE202, 0xE303], 2);
    assert_eq!((c.r[1], c.r[2], c.r[3]), (1, 0, 3));
}

#[test]
fn conditional_branches() {
    // bt not taken falls through; bt/s taken still runs its slot.
    let (c, _) = run(&[0x8901, 0xE101, 0xE202, 0xE303], 4);
    assert_eq!((c.r[1], c.r[2], c.r[3]), (1, 2, 3));
    let (mut c, mut ram) = setup(&[0x8D01, 0xE101, 0xE202, 0xE303]);
    c.set_t(true);
    c.step(&mut ram); // bt/s +1 and slot
    c.step(&mut ram); // lands on 1006
    assert_eq!((c.r[1], c.r[2], c.r[3]), (1, 0, 3));
}

#[test]
fn jsr_rts_round_trip() {
    // 1000: jsr @r1 ; 1002: nop ; 1004: mov #7,r2 ; ... 1010: rts ; 1012: mov #9,r3
    let (mut c, mut ram) = setup(&[0x410B, 0x0009, 0xE207]);
    ram.load(0x1010, &[0x000B, 0xE309]);
    c.r[1] = 0x1010;
    c.run(&mut ram, 2 + 2 + 1);
    assert_eq!(c.pr, 0x1004);
    assert_eq!((c.r[3], c.r[2]), (9, 7));
}

#[test]
fn pc_relative_loads() {
    // 1000: mov.l @(1,pc),r1 -> (0x1000+4)&~3 + 4 = 0x1008 ; 1002: mova @(1,pc),r0 -> 0x1008
    let (mut c, mut ram) = setup(&[0xD101, 0xC701]);
    ram.write32(0x1008, 0xDEAD_BEEF);
    c.run(&mut ram, 2);
    assert_eq!(c.r[1], 0xDEAD_BEEF);
    assert_eq!(c.r[0], 0x1004 + 4);
}

#[test]
fn memory_ops_and_sign_extension() {
    // mov.b r1,@r2 ; mov.b @r2,r3 ; mov.w r1,@-r2 ; mov.l @r4+,r5
    let (mut c, mut ram) = setup(&[0x2210, 0x6320, 0x2215, 0x6546]);
    c.r[1] = 0xFFFF_FF80;
    c.r[2] = 0x2000;
    c.r[4] = 0x3000;
    ram.write32(0x3000, 0x1234_5678);
    c.run(&mut ram, 4);
    assert_eq!(c.r[3], 0xFFFF_FF80);
    assert_eq!(c.r[2], 0x1FFE);
    assert_eq!(ram.read16(0x1FFE), 0xFF80);
    assert_eq!((c.r[5], c.r[4]), (0x1234_5678, 0x3004));
}

#[test]
fn unsigned_32_by_16_division_with_div1() {
    // The manual's 32/16 -> 16 routine: r2 / r0 -> r2.
    let mut prog = vec![0x4028, 0x0019]; // shll16 r0 ; div0u
    prog.extend(std::iter::repeat_n(0x3204, 16)); // div1 r0,r2
    prog.extend([0x4224, 0x622D]); // rotcl r2 ; extu.w r2,r2
    for (n, d) in [(1_000_000u32, 77u32), (65_535, 1), (123_456_789, 4000), (9, 3), (0, 5), (4_294_000_000, 65_535)] {
        let (mut c, mut ram) = setup(&prog);
        c.r[2] = n;
        c.r[0] = d;
        c.run(&mut ram, prog.len() as u64);
        assert_eq!(c.r[2], n / d, "{n}/{d}");
    }
}

#[test]
fn signed_division_setup_flags() {
    let (mut c, mut ram) = setup(&[0x2217]); // div0s r1,r2
    c.r[2] = 0x8000_0000;
    c.r[1] = 1;
    c.step(&mut ram);
    assert!(c.sr & sr::Q != 0 && c.sr & sr::M == 0 && c.t());
}

#[test]
fn multiplies() {
    let (mut c, mut ram) = setup(&[0x0127, 0x3215, 0x3 << 12 | 3 << 8 | 4 << 4 | 13, 0x2 << 12 | 1 << 8 | 2 << 4 | 14]);
    c.r[1] = 0xFFFF_FFFE; // -2
    c.r[2] = 3;
    c.step(&mut ram); // mul.l r2,r1
    assert_eq!(c.macl, 0xFFFF_FFFA);
    c.step(&mut ram); // dmulu.l r1,r2
    assert_eq!((c.mach, c.macl), (2, 0xFFFF_FFFA));
    c.r[3] = 0xFFFF_FFFF;
    c.r[4] = 2;
    c.step(&mut ram); // dmuls.l r4,r3
    assert_eq!((c.mach, c.macl), (0xFFFF_FFFF, 0xFFFF_FFFE));
    c.step(&mut ram); // mulu.w r2,r1
    assert_eq!(c.macl, 0xFFFE * 3);
}

#[test]
fn mac_l_accumulates_and_saturates() {
    let (mut c, mut ram) = setup(&[0x021F]); // mac.l @r1+,@r2+
    c.r[2] = 0x2000;
    c.r[1] = 0x2100;
    ram.write32(0x2000, 0xFFFF_FFFD); // -3
    ram.write32(0x2100, 7);
    c.step(&mut ram);
    assert_eq!((c.mach, c.macl), (0xFFFF_FFFF, (-21i32) as u32));
    assert_eq!((c.r[2], c.r[1]), (0x2004, 0x2104));
    // Saturation to 48 bits when S is set.
    c.sr |= sr::S;
    c.mach = 0x7FFF;
    c.macl = 0xFFFF_FFFF;
    ram.write32(0x2004, 1000);
    ram.write32(0x2104, 1000);
    c.pc = CODE;
    c.step(&mut ram);
    assert_eq!((c.mach, c.macl), (0x7FFF, 0xFFFF_FFFF));
}

#[test]
fn shifts_rotates_and_dynamic_shifts() {
    let (mut c, mut ram) = setup(&[0x4100, 0x4101, 0x4124, 0x412C, 0x412D]);
    c.r[1] = 0x8000_0001;
    c.step(&mut ram); // shll: T=1, r1 = 2
    assert!(c.t() && c.r[1] == 2);
    c.step(&mut ram); // shlr: T=0, r1 = 1
    assert!(!c.t() && c.r[1] == 1);
    c.step(&mut ram); // rotcl with T=0 -> 2
    assert_eq!(c.r[1], 2);
    c.r[2] = 0xFFFF_FFFF; // shad r2,r1 : arithmetic shift right by 1
    c.r[1] = 0x8000_0000;
    c.step(&mut ram);
    assert_eq!(c.r[1], 0xC000_0000);
    c.r[1] = 0x8000_0000;
    c.r[2] = 0xFFFF_FFE0; // shld by -32 gives 0
    c.step(&mut ram);
    assert_eq!(c.r[1], 0);
}

#[test]
fn gbr_logic_and_tas() {
    let (mut c, mut ram) = setup(&[0xCF0F, 0xCD01, 0x431B]); // or.b #0x0f,@(r0,gbr); and.b #1; tas.b @r3
    c.gbr = 0x2000;
    c.r[0] = 0x10;
    c.r[3] = 0x2100;
    ram.write8(0x2010, 0xA0);
    c.run(&mut ram, 2);
    assert_eq!(ram.read8(0x2010), 0x01);
    c.step(&mut ram);
    assert!(c.t());
    assert_eq!(ram.read8(0x2100), 0x80);
}

#[test]
fn register_banks_swap_with_rb() {
    let mut c = Cpu::new(); // RB=1
    c.r[0] = 11;
    c.set_sr(c.sr & !sr::RB);
    assert_eq!(c.r[0], 0);
    assert_eq!(c.r_bank[0], 11);
    c.r[0] = 22;
    c.set_sr(c.sr | sr::RB);
    assert_eq!(c.r[0], 11);
    assert_eq!(c.r_bank[0], 22);
}

#[test]
fn bank_register_moves() {
    let (mut c, mut ram) = setup(&[0x4A8E | 1 << 4, 0x0382 | 2 << 4]); // ldc r10,r1_bank ; stc r2_bank,r3
    c.r[10] = 0xABCD;
    c.step(&mut ram);
    assert_eq!(c.r_bank[1], 0xABCD);
    c.r_bank[2] = 0x1234;
    c.step(&mut ram);
    assert_eq!(c.r[3], 0x1234);
}

#[test]
fn trapa_and_rte() {
    let (mut c, mut ram) = setup(&[0xC305]); // trapa #5
    c.vbr = 0x4000;
    c.r[15] = 0x8000;
    ram.load(0x4100, &[0x002B, 0x0009]); // rte ; nop
    let old_sr = c.sr;
    c.step(&mut ram);
    assert_eq!(c.pc, 0x4100);
    assert_eq!(c.expevt, expevt::TRAPA);
    assert_eq!(c.tra, 20);
    assert_eq!(c.spc, CODE + 2);
    assert_eq!(c.ssr, old_sr);
    assert_eq!(c.sgr, 0x8000);
    assert!(c.sr & (sr::MD | sr::RB | sr::BL) == sr::MD | sr::RB | sr::BL);
    c.step(&mut ram); // rte and its slot
    assert_eq!(c.pc, CODE + 2);
    assert_eq!(c.sr, old_sr);
}

#[test]
fn illegal_and_privileged_faults() {
    // 0xFFFD is one of the console's illegal opcodes (0xFFFF runs there as a NOP).
    let (mut c, mut ram) = setup(&[0xFFFD]);
    c.step(&mut ram);
    assert_eq!((c.expevt, c.spc, c.pc), (expevt::ILLEGAL, CODE, 0x100));
    // User mode: LDC Rm,SR is privileged.
    let (mut c, mut ram) = setup(&[0x410E]);
    c.set_sr(0);
    c.step(&mut ram);
    assert_eq!(c.expevt, expevt::ILLEGAL);
}

#[test]
fn slot_exceptions_save_the_branch() {
    // A branch in a delay slot is a slot-illegal instruction; SPC is the outer branch.
    let (mut c, mut ram) = setup(&[0xA001, 0xA001]);
    c.step(&mut ram);
    assert_eq!((c.expevt, c.spc), (expevt::SLOT_ILLEGAL, CODE));
}

#[test]
fn alignment_errors_report_tea() {
    let (mut c, mut ram) = setup(&[0x6122]); // mov.l @r2,r1
    c.r[2] = 0x2002;
    c.step(&mut ram);
    assert_eq!((c.expevt, c.tea), (expevt::ADDR_ERR_READ, 0x2002));
    let (mut c, mut ram) = setup(&[0x2221]); // mov.w r2,@r2
    c.r[2] = 0x2001;
    c.step(&mut ram);
    assert_eq!((c.expevt, c.tea), (expevt::ADDR_ERR_WRITE, 0x2001));
}

#[test]
fn interrupts_respect_bl() {
    let mut c = Cpu::new(); // BL=1 at reset
    c.set_sr(sr::MD);
    c.pc = 0x1234;
    assert!(c.enter_interrupt(0x400));
    assert_eq!((c.spc, c.intevt, c.expevt, c.pc), (0x1234, 0x400, 0, 0x600));
    assert!(!c.enter_interrupt(0x420)); // BL now set
}

#[test]
fn exception_while_blocked_is_a_manual_reset() {
    // TRAPA #1 with SR.BL = 1: no handler runs, the CPU resets.
    let (mut c, mut ram) = setup(&[0xC301]);
    c.set_sr(sr::MD | sr::BL | sr::FD);
    c.vbr = 0x8000;
    c.fpscr = 0;
    c.step(&mut ram);
    assert_eq!((c.pc, c.expevt, c.vbr, c.fpscr), (0xA000_0000, 0x020, 0, 0x0004_0001));
    assert_eq!(c.sr, sr::MD | sr::RB | sr::BL | 0xF << sr::IMASK_SHIFT);
    assert_eq!((c.manual_resets, c.reset_cause), (1, expevt::TRAPA));
    // With BL clear the same TRAPA goes to its handler.
    let (mut c, mut ram) = setup(&[0xC301]);
    c.set_sr(sr::MD);
    c.step(&mut ram);
    assert_eq!((c.pc, c.manual_resets), (0x100, 0));
}

#[test]
fn sleep_stops_run() {
    let (mut c, mut ram) = setup(&[0x001B, 0x0009]);
    c.run(&mut ram, 100);
    assert!(c.sleeping);
    assert_eq!(c.insns, 1);
}

#[test]
fn fpu_arithmetic_and_fmov() {
    // fldi1 fr0 ; fldi1 fr1 ; fadd fr0,fr1 ; fmov.s fr1,@r4 ; fmov.s @r4,fr5
    let (mut c, mut ram) = setup(&[0xF09D, 0xF19D, 0xF100, 0xF41A, 0xF548]);
    c.r[4] = 0x2000;
    c.run(&mut ram, 5);
    assert_eq!(c.fr(1), 2.0);
    assert_eq!(ram.read32(0x2000), 2.0f32.to_bits());
    assert_eq!(c.fr(5), 2.0);
}

#[test]
fn fpu_ftrv_with_identity_scaled_by_two() {
    let (mut c, mut ram) = setup(&[0xF1FD]);
    for i in 0..4 {
        c.fp[1][i * 5] = 2.0f32.to_bits(); // XMTRX diagonal
        c.fp[0][i] = ((i + 1) as f32).to_bits();
    }
    c.step(&mut ram);
    assert_eq!((c.fr(0), c.fr(1), c.fr(2), c.fr(3)), (2.0, 4.0, 6.0, 8.0));
}

#[test]
fn fpu_fipr_and_bank_switch() {
    let (mut c, mut ram) = setup(&[0xF0ED, 0xFBFD]); // fipr fv0,fv0 ; frchg
    for (i, v) in c.fp[0][..4].iter_mut().enumerate() {
        *v = (i as f32 + 1.0).to_bits();
    }
    c.step(&mut ram);
    assert_eq!(c.fr(3), 30.0);
    c.step(&mut ram);
    assert_eq!(c.fpscr & fpscr::FR, fpscr::FR);
    assert_eq!(c.xf(3), 30.0);
}

#[test]
fn fpu_conversion_saturates() {
    let (mut c, mut ram) = setup(&[0xF23D, 0xF22D]); // ftrc fr2,fpul ; float fpul,fr2
    c.fp[0][2] = 3.0e10f32.to_bits();
    c.step(&mut ram);
    assert_eq!(c.fpul, 0x7FFF_FFFF);
    c.fpul = (-5i32) as u32;
    c.step(&mut ram);
    assert_eq!(c.fr(2), -5.0);
}

#[test]
fn fpu_disable_raises_exception() {
    let (mut c, mut ram) = setup(&[0xF09D]);
    c.set_sr(sr::MD | sr::FD);
    c.step(&mut ram);
    assert_eq!(c.expevt, expevt::FPU_DISABLED);
}

#[test]
fn sz_moves_pairs_and_xd() {
    // fschg ; fmov dr0,xd2 (n=3 odd -> XD pair, m=0) -> opcode F 3 0 C
    let (mut c, mut ram) = setup(&[0xF3FD, 0xF30C]);
    c.fp[0][0] = 0x1111_1111;
    c.fp[0][1] = 0x2222_2222;
    c.run(&mut ram, 2);
    assert_eq!((c.fp[1][2], c.fp[1][3]), (0x1111_1111, 0x2222_2222));
}

#[test]
fn mac_w_wide_and_saturating() {
    let (mut c, mut ram) = setup(&[0x421F, 0x421F]); // mac.w @r1+,@r2+ twice
    c.r[2] = 0x2000;
    c.r[1] = 0x2100;
    ram.write16(0x2000, 0xFFFE); // -2
    ram.write16(0x2100, 5);
    c.step(&mut ram);
    assert_eq!((c.mach, c.macl), (0xFFFF_FFFF, (-10i32) as u32));
    assert_eq!((c.r[2], c.r[1]), (0x2002, 0x2102));
    // With S set the result clamps to 32 bits and MACH bit 0 flags the overflow.
    c.sr |= sr::S;
    c.mach = 0;
    c.macl = 0x7FFF_FFF0;
    ram.write16(0x2002, 0x7FFF);
    ram.write16(0x2102, 0x7FFF);
    c.step(&mut ram);
    assert_eq!((c.mach, c.macl), (1, 0x7FFF_FFFF));
}

/// Every opcode the decoder accepts must execute without an illegal-instruction
/// exception under at least one FPSCR mode (some FPU forms need PR=1 or SZ=1,
/// others PR=0). Catches decoded-but-unimplemented operations.
#[test]
fn every_decoded_opcode_executes() {
    let mut illegal = Vec::new();
    let mut decoded = 0;
    for w in 0..=0xFFFFu16 {
        if decode(w) == Op::Illegal {
            continue;
        }
        decoded += 1;
        let mut ok = false;
        for fpscr in [0u32, fpscr::PR, fpscr::SZ, fpscr::PR | fpscr::SZ] {
            let (mut cpu, mut ram) = setup(&[w, 0x0009, 0x0009]);
            for (i, r) in cpu.r.iter_mut().enumerate() {
                *r = 0x2000 + 0x10 * i as u32;
            }
            cpu.fpscr = fpscr;
            cpu.step(&mut ram);
            if cpu.expevt != expevt::ILLEGAL && cpu.expevt != expevt::SLOT_ILLEGAL {
                ok = true;
                break;
            }
        }
        if !ok {
            illegal.push(w);
        }
    }
    assert!(decoded > 20_000, "decoded {decoded} opcodes");
    assert!(illegal.is_empty(), "decoded but illegal at execute: {illegal:04x?}");
}

// ---- Behaviour measured on the console (hil/insn_fuzz.sh, 2026-11-25) ----

#[test]
fn div1_same_register_reads_rm_before_the_shift() {
    // DIV1 R9,R9 with T=1, Q=M=0: (0x6E << 1 | 1) - 0x6E.
    let (mut c, mut ram) = setup(&[0x3994]);
    c.set_sr(sr::MD | sr::T);
    c.r[9] = 0x6E;
    c.step(&mut ram);
    assert_eq!(c.r[9], 0x6F);
}

#[test]
fn mac_l_same_register_reads_consecutive_words() {
    // MAC.L @R1+,@R1+: 3 * 5, and R1 moves by 8.
    let (mut c, mut ram) = setup(&[0x011F]);
    c.r[1] = 0x2000;
    ram.write32(0x2000, 3);
    ram.write32(0x2004, 5);
    c.step(&mut ram);
    assert_eq!((c.mach, c.macl, c.r[1]), (0, 15, 0x2008));
}

#[test]
fn mac_l_saturates_from_the_true_sum() {
    // S=1: 0x7FFFFFFF_FFFFFFFF + 1 must clamp to 48 bits, not wrap negative first.
    let (mut c, mut ram) = setup(&[0x011F]);
    c.set_sr(sr::MD | sr::S);
    c.r[1] = 0x2000;
    ram.write32(0x2000, 1);
    ram.write32(0x2004, 1);
    c.mach = 0x7FFF_FFFF;
    c.macl = 0xFFFF_FFFF;
    c.step(&mut ram);
    assert_eq!((c.mach, c.macl), (0x0000_7FFF, 0xFFFF_FFFF));
}

#[test]
fn mac_w_saturation_leaves_mach_one() {
    // MAC.W @R1+,@R1+ with S=1 and an overflowing sum: MACH = 1, not old MACH | 1.
    let (mut c, mut ram) = setup(&[0x411F]);
    c.set_sr(sr::MD | sr::S);
    c.r[1] = 0x2000;
    ram.write16(0x2000, 0x7FFF);
    ram.write16(0x2002, 0x7FFF);
    c.macl = 0x7FFF_0000;
    c.mach = 0x7FFE_1112;
    c.step(&mut ram);
    assert_eq!((c.mach, c.macl), (1, 0x7FFF_FFFF));
}

#[test]
fn fmov_double_needs_eight_byte_alignment() {
    // FMOV FR6,@R3 with SZ=1 is a 64-bit store: a 4-aligned address faults.
    let (mut c, mut ram) = setup(&[0xF36A]);
    c.fpscr = fpscr::SZ;
    c.r[3] = 0x2004;
    c.step(&mut ram);
    assert_eq!(c.expevt, expevt::ADDR_ERR_WRITE);
    let (mut c, mut ram) = setup(&[0xF36A]);
    c.fpscr = fpscr::SZ;
    c.r[3] = 0x2008;
    c.step(&mut ram);
    assert_ne!(c.expevt, expevt::ADDR_ERR_WRITE);
}

#[test]
fn not_taken_bf_s_still_treats_the_next_instruction_as_a_slot() {
    // bf/s with T=1 falls through, but a PC-relative load after it is slot illegal.
    let (mut c, mut ram) = setup(&[0x8F03, 0x995B]);
    c.set_sr(sr::MD | sr::T);
    c.step(&mut ram);
    assert_eq!(c.expevt, expevt::SLOT_ILLEGAL);
    // An ordinary instruction after it just runs next.
    let (mut c, mut ram) = setup(&[0x8F03, 0xE207]);
    c.set_sr(sr::MD | sr::T);
    c.step(&mut ram);
    c.step(&mut ram);
    assert_eq!(c.r[2], 7);
}

#[test]
fn fpu_nan_results_are_the_hardware_default() {
    // FMUL FR2,FR1 with a quiet NaN operand gives 0x7FBFFFFF, not the host's 0x7FC00000.
    let (mut c, mut ram) = setup(&[0xF122]);
    c.fp[0][1] = 0x7FC0_0000;
    c.fp[0][2] = 0x3F80_0000;
    c.step(&mut ram);
    assert_eq!(c.fp[0][1], 0x7FBF_FFFF);
}

#[test]
fn fpscr_rm_one_rounds_toward_zero() {
    // 1.0 / 3.0: nearest is 0x3EAAAAAB, toward zero 0x3EAAAAAA.
    for (fp, want) in [(0, 0x3EAA_AAAB), (fpscr::RM, 0x3EAA_AAAA)] {
        let (mut c, mut ram) = setup(&[0xF123]);
        c.fpscr = fp;
        c.fp[0][1] = 0x3F80_0000;
        c.fp[0][2] = 0x4040_0000;
        c.step(&mut ram);
        assert_eq!(c.fp[0][1], want);
    }
}

#[test]
fn fpscr_cause_and_flags() {
    const FDIV_1_2: u16 = 0xF123; // FDIV FR2,FR1
    let run1 = |op: u16, fr1: u32, fr2: u32, fp: u32| {
        let (mut c, mut ram) = setup(&[op]);
        c.fpscr = fp;
        c.fp[0][1] = fr1;
        c.fp[0][2] = fr2;
        c.step(&mut ram);
        c
    };
    // 1/3 is inexact: cause bit 12 and flag bit 2.
    assert_eq!(run1(FDIV_1_2, 0x3F80_0000, 0x4040_0000, 0).fpscr & 0x3_FFFF, 0x1004);
    // 1/0: divide by zero (cause 15, flag 5), result infinity.
    let c = run1(FDIV_1_2, 0x3F80_0000, 0, 0);
    assert_eq!((c.fpscr & 0x3_FFFF, c.fp[0][1]), (0x8020, 0x7F80_0000));
    // 0/0: invalid (cause 16, flag 6), default NaN.
    let c = run1(FDIV_1_2, 0, 0, 0);
    assert_eq!((c.fpscr & 0x3_FFFF, c.fp[0][1]), (0x1_0040, 0x7FBF_FFFF));
    // Overflow sets overflow and inexact.
    assert_eq!(run1(0xF122, 0x7F7F_FFFF, 0x4000_0000, 0).fpscr & 0x3_FFFF, 0x5014); // FMUL
    // The cause field is replaced by the next operation; the flags stay.
    let mut c = run1(FDIV_1_2, 0x3F80_0000, 0x4040_0000, 0);
    c.fp[0][1] = 0x3F80_0000;
    c.fp[0][2] = 0x3F80_0000;
    let mut ram = Ram::new();
    ram.load(CODE, &[FDIV_1_2]);
    c.pc = CODE;
    c.step(&mut ram);
    assert_eq!(c.fpscr & 0x3_FFFF, 0x0004);
    // A NaN with mantissa bit 22 set (0x7FC00000) is signalling on the SH-4.
    assert_eq!(run1(0xF122, 0x7FC0_0000, 0x3F80_0000, 0).fpscr & 0x3_FFFF, 0x1_0040);
    assert_eq!(run1(0xF122, 0x7FBF_FFFF, 0x3F80_0000, 0).fpscr & 0x3_FFFF, 0);
}

#[test]
fn fsca_uses_the_measured_table() {
    // FSCA FR4 (fsca fpul,dr4): sin and cos of angle 1 and of 0x8001, as measured.
    for (angle, sin, cos) in [(1u32, 0x38C9_1000u32, 0x3F80_0000u32), (0x8001, 0xB8C9_1000, 0xBF80_0000), (0x4000, 0x3F80_0000, 0), (0x8000, 0, 0xBF80_0000)] {
        let (mut c, mut ram) = setup(&[0xF4FD]);
        c.fpscr = 0;
        c.fpul = angle;
        c.step(&mut ram);
        assert_eq!((c.fp[0][4], c.fp[0][5]), (sin, cos), "angle {angle:#x}");
    }
    // With RM = 1 (also the power-on FPSCR) the fixed-point value truncates instead.
    let (mut c, mut ram) = setup(&[0xF4FD]);
    c.fpscr = fpscr::RM;
    c.fpul = 0x4000;
    c.step(&mut ram);
    assert_eq!((c.fp[0][4], c.fp[0][5]), (0x3F7F_FFFF, 0));
}

#[test]
fn user_mode_address_space() {
    // MOV.L @R1,R0 (0x6012) in user mode: U0 is fine, P1/P2/P3/P4 fault, the store queue area is fine.
    let user = |a: u32| {
        let (mut c, mut ram) = setup(&[0x6012]);
        c.set_sr(0);
        c.r[1] = a;
        c.step(&mut ram);
        (c.expevt, c.tea)
    };
    assert_ne!(user(0x2000).0, expevt::ADDR_ERR_READ);
    for a in [0x8C00_0000u32, 0xAC00_0000, 0x9C00_0000, 0xFF00_0024] {
        assert_eq!(user(a), (expevt::ADDR_ERR_READ, a));
    }
    assert_ne!(user(0xE000_0000).0, expevt::ADDR_ERR_READ);
    // A store faults as a write, OCBP and OCBWB as reads, OCBI as a write.
    let one = |op: u16, a: u32| {
        let (mut c, mut ram) = setup(&[op]);
        c.set_sr(0);
        c.r[1] = a;
        c.r[2] = a;
        c.step(&mut ram);
        c.expevt
    };
    assert_eq!(one(0x2122, 0x8C00_0000), expevt::ADDR_ERR_WRITE); // mov.l r2,@r1
    assert_eq!(one(0x0193, 0x8C00_0000), expevt::ADDR_ERR_WRITE); // ocbi @r1
    assert_eq!(one(0x01A3, 0x8C00_0000), expevt::ADDR_ERR_READ); // ocbp @r1
    assert_eq!(one(0x01B3, 0x8C00_0000), expevt::ADDR_ERR_READ); // ocbwb @r1
    assert_eq!(one(0x0183, 0x8C00_0000), expevt::ADDR_ERR_READ); // pref @r1
    // Fetching from P1 in user mode is an address error with TEA = SPC = the address.
    let (mut c, mut ram) = setup(&[0x0009]);
    c.set_sr(0);
    c.pc = 0x8C00_1000;
    c.step(&mut ram);
    assert_eq!((c.expevt, c.tea, c.spc), (expevt::ADDR_ERR_READ, 0x8C00_1000, 0x8C00_1000));
}

/// Run one FPU instruction with the given FPSCR and fr0/fr1; returns (cpu, ram).
fn fpu_one(op: u16, fpscr: u32, fr0: u32, fr1: u32) -> Cpu {
    let (mut c, mut ram) = setup(&[op]);
    c.fpscr = fpscr;
    c.fp[0][0] = fr0;
    c.fp[0][1] = fr1;
    c.step(&mut ram);
    c
}

#[test]
fn fpu_enabled_exception_stops_the_instruction() {
    // fdiv fr1,fr0 : 1.0 / 3.0 is inexact; with the I enable set it traps, destination intact.
    let c = fpu_one(0xF013, 0x80, 0x3F80_0000, 0x4040_0000);
    assert_eq!(c.expevt, expevt::FPU_EXC);
    assert_eq!(c.fp[0][0], 0x3F80_0000);
    assert_eq!(c.fpscr & 0x3F << 12, 1 << 12, "cause I only");
    assert_eq!(c.fpscr & 0x1F << 2, 1 << 2, "the flag is set too (sc_fe_inexact on the console)");
    // The same division with the enable clear completes, sets cause and flag.
    let c = fpu_one(0xF013, 0, 0x3F80_0000, 0x4040_0000);
    assert_eq!(c.expevt, 0);
    assert_eq!((c.fpscr >> 12) & 0x3F, 1);
    assert_eq!((c.fpscr >> 2) & 0x1F, 1);
}

#[test]
fn fpu_enable_masks_only_its_own_exception() {
    // Division by zero with only the invalid enable set: completes, Z flag, +infinity.
    let c = fpu_one(0xF013, 0x800, 0x3F80_0000, 0);
    assert_eq!(c.expevt, 0);
    assert_eq!(c.fp[0][0], 0x7F80_0000);
    assert_eq!((c.fpscr >> 2) & 0x1F, 8);
    // 0/0 with V enabled traps.
    let c = fpu_one(0xF013, 0x800, 0, 0);
    assert_eq!(c.expevt, expevt::FPU_EXC);
    assert_eq!((c.fpscr >> 12) & 0x3F, 16);
}

#[test]
fn fpu_error_for_a_denormal_operand_when_dn_is_clear() {
    // fadd fr1,fr0 with a denormal operand and DN = 0: FPU error, cause E, whatever the enables.
    let c = fpu_one(0xF011, 0, 0x3F80_0000, 0x0040_0000);
    assert_eq!(c.expevt, expevt::FPU_EXC);
    assert_eq!((c.fpscr >> 12) & 0x3F, 32);
    assert_eq!(c.fp[0][0], 0x3F80_0000);
    // With DN set the operand is flushed and the add completes.
    let c = fpu_one(0xF011, fpscr::DN, 0x3F80_0000, 0x0040_0000);
    assert_eq!(c.expevt, 0);
    assert_eq!(c.fp[0][0], 0x3F80_0000);
    assert_eq!((c.fpscr >> 12) & 0x3F, 0);
    // Moves do not look at the value.
    let c = fpu_one(0xF01C, 0, 0x3F80_0000, 0x0040_0000);
    assert_eq!(c.expevt, 0);
}

#[test]
fn fpu_exception_in_a_delay_slot_saves_the_branch() {
    // bra +0 ; fdiv fr1,fr0 (traps) : SPC is the BRA, the code is the general 0x120.
    let (mut c, mut ram) = setup(&[0xA000, 0xF013]);
    c.fpscr = 0x80;
    c.fp[0][0] = 0x3F80_0000;
    c.fp[0][1] = 0x4040_0000;
    let pc = c.pc;
    c.step(&mut ram);
    assert_eq!((c.expevt, c.spc), (expevt::FPU_EXC, pc));
}

#[test]
fn intc_priority_imask_and_ties() {
    use super::intc::Intc;
    let mut i = Intc::new();
    i.ipr[0] = 0x0560; // TMU0 = 0, TMU1 = 5, TMU2 = 6, RTC = 0
    i.raise(0x420);
    assert_eq!(i.poll(4, None), Some((5, 0x420)));
    assert_eq!(i.poll(5, None), None, "IMASK equal to the priority holds it back");
    i.raise(0x440);
    assert_eq!(i.poll(0, None), Some((6, 0x440)), "the higher priority wins");
    // The IRL pins win a tie, lose to a higher level.
    assert_eq!(i.poll(0, Some((6, 0x320))), Some((6, 0x320)));
    assert_eq!(i.poll(0, Some((7, 0x300))), Some((7, 0x300)));
    i.clear(0x440);
    i.ipr[0] = 0x0500 | 0x0000;
    i.raise(0x400); // TMU0 priority 0: never delivered
    i.clear(0x420);
    assert_eq!(i.poll(0, None), None);
    assert!(i.is_pending(0x400));
}

#[test]
fn poll_interrupt_respects_bl_and_wakes_sleep() {
    use super::intc::Intc;
    let (mut c, mut ram) = setup(&[0x0009, 0x0009]);
    let mut i = Intc::new();
    i.ipr[0] = 0x0500;
    i.raise(0x420);
    c.vbr = 0x1000;
    c.set_sr(sr::MD | sr::BL);
    assert!(!c.poll_interrupt(&i, None), "BL blocks it");
    c.set_sr(sr::MD);
    c.sleeping = true;
    let pc = c.pc;
    assert!(c.poll_interrupt(&i, None));
    assert_eq!((c.intevt, c.spc, c.pc, c.sleeping), (0x420, pc, 0x1600, false));
    assert_eq!(c.ssr & sr::MD, sr::MD);
    assert_ne!(c.sr & sr::BL, 0);
    c.step(&mut ram);
}

#[test]
fn decode_table_is_decode() {
    for w in 0..=0xFFFFu16 {
        assert_eq!(super::decode_cached(w), decode(w), "{w:04x}");
    }
}

/// `exec_fpu`'s fast paths against `exec_fpu_slow` on random registers drawn from the
/// values that matter (normals of every size, zeros, denormals, infinities, NaNs, the
/// edges of the ranges) under random FPSCR modes, SR.FD and `faults`. `FN=<cases>
/// FSEED=<seed>` runs a longer or different sweep (the host path was checked over 110
/// million cases this way).
#[test]
fn fpu_fast_paths_match_the_slow_path() {
    let mut seed = std::env::var("FSEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x9E37_79B9_7F4A_7C15u64);
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let edges = [
        0, 0x8000_0000, 1, 0x8000_0001, 0x007F_FFFF, 0x0080_0000, 0x8080_0000, 0x0080_0001, 0x7F7F_FFFF, 0xFF7F_FFFF,
        0x7F80_0000, 0xFF80_0000, 0x7FBF_FFFF, 0x7FC0_0000, 0xFFC0_0001, 0x3F80_0000, 0xBF80_0000, 0x3F80_0001,
        0x1F80_0000, 0x5F80_0000, 0x0C80_0000, 0x7300_0000,
    ];
    let ops = [FOp::Fadd, FOp::Fsub, FOp::Fmul, FOp::Fdiv, FOp::Fsqrt, FOp::Fmac, FOp::FcmpEq, FOp::FcmpGt, FOp::Fipr, FOp::Ftrv, FOp::Float, FOp::Ftrc, FOp::FmovRR, FOp::Fneg, FOp::Fimac, FOp::Fsca, FOp::Fsrra];
    let mut ram = Ram::new();
    let mut fast = 0;
    let mut by_op = [0u32; 64];
    for i in 0..std::env::var("FN").ok().and_then(|s| s.parse().ok()).unwrap_or(480_000) {
        let mut c = Cpu::new();
        c.set_sr(sr::MD | if rnd() % 8 == 0 { sr::FD } else { 0 });
        c.faults = rnd() % 8 != 0;
        // Mostly the fast path's own modes (FR either way), sometimes anything.
        let r = rnd();
        c.fpscr = if r % 4 == 0 {
            r as u32 & fpscr::MASK
        } else {
            (r as u32 & (fpscr::FR | fpscr::DN | fpscr::SZ | fpscr::PR | fpscr::RM)) | (r >> 32) as u32 & (0x1F << 2)
        };
        for b in 0..2 {
            for j in 0..16 {
                let r = rnd();
                c.fp[b][j] = match r % 4 {
                    0 => edges[(r >> 8) as usize % edges.len()],
                    // Normals near one, so sums cancel and round.
                    1 => 0x3F00_0000 + ((r >> 8) as u32 & 0x00FF_FFFF) | ((r >> 40) as u32 & 0x8000_0000),
                    2 => (r >> 8) as u32 & 0x80FF_FFFF | ((((r >> 33) % 254 + 1) as u32) << 23),
                    _ => (r >> 16) as u32,
                };
            }
        }
        // FLOAT's integer: small, large (inexact as a single), the edges.
        let r = rnd();
        c.fpul = match r % 4 {
            0 => (r >> 8) as u32 & 0xFFFF,
            1 => [0, 1, 0x00FF_FFFF, 0x0100_0000, 0x0100_0001, 0x7FFF_FFFF, 0x8000_0000, 0x8000_0001, 0xFFFF_FFFF][(r >> 8) as usize % 9],
            _ => (r >> 16) as u32,
        };
        let op = ops[rnd() as usize % ops.len()];
        let (n, m) = match op {
            FOp::Fipr => ((rnd() % 4) as u8, (rnd() % 4) as u8),
            FOp::Ftrv => ((rnd() % 4) as u8, 0),
            FOp::Fsca => ((rnd() % 8) as u8 * 2, 0),
            _ => ((rnd() % 16) as u8, (rnd() % 16) as u8),
        };
        let mut probe = c.clone();
        let mut a = c.clone();
        let ra = a.exec_fpu(&mut ram, op, n, m);
        let rb = c.exec_fpu_slow(&mut ram, op, n, m);
        let state = |c: &Cpu| (c.fp, c.fpscr, c.sr, c.fpul, c.fp_denormal.get());
        assert_eq!(format!("{ra:?}"), format!("{rb:?}"), "case {i} {op:?} {n} {m}");
        assert_eq!(state(&a), state(&c), "case {i} {op:?} {n} {m}: fpscr {:08x} before {:?}", c.fpscr, probe.fp);
        if matches!(op, FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt | FOp::Fmac | FOp::FcmpEq | FOp::FcmpGt | FOp::Fipr | FOp::Ftrv | FOp::Float | FOp::Ftrc | FOp::Fsca | FOp::Fsrra) && probe.fast_fpu(op, n, m) {
            by_op[op as usize] += 1;
            fast += 1;
        }
    }
    // Off x86_64 there is no host path (`host_arith`), only the soft one: ~30,000 of the default run.
    let floor = if cfg!(target_arch = "x86_64") { 100_000 } else { 20_000 };
    assert!(fast > floor, "the fast paths ran {fast} times");
    assert!(by_op[FOp::Fsca as usize] > 1000 && by_op[FOp::Fsrra as usize] > 1000, "FSCA's and FSRRA's fast paths ran {} and {} times", by_op[FOp::Fsca as usize], by_op[FOp::Fsrra as usize]);
}

