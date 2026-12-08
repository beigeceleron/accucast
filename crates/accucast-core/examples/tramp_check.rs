//! Checks `hil/tests/insn_fuzz/tramp.S` on accucast-core before it ever runs on the
//! console: assembles it next to the hardware template, calls it as
//! KallistiOS's C code would, with every register it must preserve set to a
//! known value, runs real random cases through `run_case`, and requires that
//! r8-r15, GBR, FPSCR, FPUL, MACH/MACL, PR and both FP banks come back
//! unchanged and that the case's result is what `refdiff --emit` computed.
//!
//!   cargo run -p accucast-core --example tramp_check -- hil/out/insn_fuzz   (a directory `refdiff --emit` filled)

use accucast_core::sh4::{Bus, Cpu, sr};
use std::path::PathBuf;
use std::process::Command;

const CASE_BYTES: usize = 728;
const OUT_BYTES: usize = 472;
const MASK: u32 = 0x00FF_FFFF;
const SENTINEL: u32 = 0xFFFF_FFF0;

struct Ram(Vec<u8>);
impl Bus for Ram {
    fn read8(&mut self, a: u32) -> u8 {
        self.0[(a & MASK) as usize]
    }
    fn read16(&mut self, a: u32) -> u16 {
        u16::from_le_bytes([self.read8(a), self.read8(a + 1)])
    }
    fn read32(&mut self, a: u32) -> u32 {
        u32::from(self.read16(a)) | u32::from(self.read16(a + 2)) << 16
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.0[(a & MASK) as usize] = v;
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

fn main() {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("directory with cases.bin and ours.bin"),
    );
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tc = std::env::var("TOOLCHAIN").unwrap_or_else(|_| {
        accucast_core::deps_dir().join("toolchains/dc/sh-elf/bin").to_string_lossy().into_owned()
    });
    let tmp = std::env::temp_dir().join(format!("tramp-check-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    // tramp.S plus the data symbol the C program provides.
    std::fs::write(tmp.join("save.S"), "    .comm _hil_save, 256, 32\n").unwrap();
    let elf = tmp.join("t.elf");
    let st = Command::new(format!("{tc}/sh-elf-gcc"))
        .args([
            "-ml",
            "-m4-single-only",
            "-nostdlib",
            "-nostartfiles",
            "-Wl,-Ttext=0x8C002000",
            "-Wl,-e,_hil_call_case",
            "-o",
        ])
        .arg(&elf)
        .arg(root.join("hil/tests/insn_fuzz/tramp.S"))
        .arg(tmp.join("save.S"))
        .status()
        .unwrap();
    assert!(st.success());
    let bin = tmp.join("t.bin");
    assert!(
        Command::new(format!("{tc}/sh-elf-objcopy"))
            .args(["-j", ".text", "-O", "binary"])
            .arg(&elf)
            .arg(&bin)
            .status()
            .unwrap()
            .success()
    );
    let tramp = std::fs::read(&bin).unwrap();
    let nm = Command::new(format!("{tc}/sh-elf-nm"))
        .arg(&elf)
        .output()
        .unwrap();
    let nm = String::from_utf8(nm.stdout).unwrap();
    let sym = |n: &str| {
        u32::from_str_radix(
            nm.lines()
                .find(|l| l.ends_with(&format!(" {n}")))
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap(),
            16,
        )
        .unwrap()
    };
    let call = sym("_hil_call_case");
    let save = sym("_hil_save");
    println!(
        "tramp at {call:#x}, hil_save at {save:#x}, {} bytes",
        tramp.len()
    );

    let template = std::fs::read(root.join("refsim/template_hw.bin")).expect("refsim/build.sh hw");
    let cases = std::fs::read(dir.join("cases.bin")).unwrap();
    let ours = std::fs::read(dir.join("ours.bin")).unwrap();
    let n = (cases.len() / CASE_BYTES).min(300);
    let mut ram = Ram(vec![0; 0x100_0000]);
    let put = |ram: &mut Ram, a: u32, b: &[u8]| {
        ram.0[(a & MASK) as usize..][..b.len()].copy_from_slice(b)
    };
    put(&mut ram, call, &tramp);
    let mut bad = 0;
    for i in 0..n {
        put(&mut ram, 0xACE0_0000, &template);
        put(
            &mut ram,
            0xACE1_0000,
            &cases[i * CASE_BYTES..(i + 1) * CASE_BYTES],
        );
        let mut cpu = Cpu::new();
        cpu.set_sr(sr::MD);
        // The C world: callee-saved registers, FP banks and system registers with known values.
        for k in 8..15 {
            cpu.r[k] = 0x1111_0000 + k as u32;
        }
        cpu.r[15] = 0x8CFF_F000;
        cpu.gbr = 0xABCD_0001;
        cpu.mach = 0x1357_9BDF;
        cpu.macl = 0x2468_ACE0;
        cpu.fpul = 0x3F00_0001;
        cpu.fpscr = 0x0004_0001; // what KOS leaves: DN, round to zero
        for b in 0..2 {
            for k in 0..16 {
                cpu.fp[b][k] = 0x4000_0000 + (b as u32) * 0x100 + k as u32;
            }
        }
        cpu.pr = SENTINEL;
        cpu.r[4] = 0xACE0_0000;
        cpu.pc = call;
        let before = cpu.clone();
        let mut steps = 0;
        while cpu.pc != SENTINEL {
            cpu.step(&mut ram);
            steps += 1;
            assert!(
                cpu.expevt == 0 && steps < 100_000,
                "case {i}: exception {:#x} / {steps} steps",
                cpu.expevt
            );
        }
        let mut errs = Vec::new();
        for k in 8..16 {
            if cpu.r[k] != before.r[k] {
                errs.push(format!("r{k}"));
            }
        }
        if cpu.gbr != before.gbr {
            errs.push("gbr".into());
        }
        if cpu.fpscr != before.fpscr {
            errs.push(format!("fpscr {:#x}", cpu.fpscr));
        }
        if cpu.fpul != before.fpul {
            errs.push("fpul".into());
        }
        if (cpu.mach, cpu.macl) != (before.mach, before.macl) {
            errs.push("mac".into());
        }
        if cpu.fp != before.fp {
            errs.push("fp banks".into());
        }
        let out: Vec<u8> = (0..OUT_BYTES as u32)
            .map(|k| ram.read8(0xACE1_0400 + k))
            .collect();
        if out != ours[i * OUT_BYTES..(i + 1) * OUT_BYTES] {
            errs.push("case result differs from refdiff's".into());
        }
        if !errs.is_empty() {
            bad += 1;
            println!("case {i}: {errs:?}");
        }
    }
    println!("{n} cases through the trampoline, {bad} with a problem");
    std::fs::remove_dir_all(&tmp).ok();
    assert_eq!(bad, 0);
}
