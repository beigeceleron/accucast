//! A stand-in for dcload-ip's resident part, so a program built for `dc-tool -x`
//! runs on the emulator the way it runs on the console: its `printf` and its
//! `/pc/...` files go to the host.
//!
//! dcload-ip (target-src/dcload/dcload-crt0.s) leaves `0xdeadbeef` at
//! `0x8C00_4004` and the address of its one syscall entry at `0x8C00_4008`; KOS
//! (kernel/arch/dreamcast/hardware/dcload_syscalls.c) checks the magic and calls
//! through the vector with the command in R4 and three arguments in R5-R7.
//! [`Dcload::install`] writes both, pointing the vector at [`ENTRY`] where an
//! `RTS; NOP` sits; the machine loop sees the PC arrive there and calls
//! [`Dcload::call`], which does the work on the host, sets R0 and returns to PR.
//!
//! [`go_state`] is the CPU state dcload-ip's `go` (target-src/dcload/go.s) leaves
//! when it jumps to a program.
//!
//! Not reproduced: on the console a syscall runs dcload-ip's own code on the CPU (its
//! network driver included), with the program's cache settings and while the timers
//! run, so it takes time (varying with the network) and leaves dcload's code and data in
//! both caches. Here it takes no time and touches no cache. Timing measurements keep
//! syscalls out of what they measure (`pvr_suite`'s `@time` writes once at the end); a
//! probe that starts right after a `printf` starts from colder caches and another timer
//! phase on the console than here.
//!
//! Open flags are translated the way dc-tool does (host-src/tool/syscalls.c):
//! bits 1:0 the access mode, `0x8` append, `0x200` create, `0x400` truncate,
//! `0x800` exclusive. Paths are taken relative to [`Dcload::root`]; with no root,
//! or a path that leaves it (`..`), opening fails. Directory listing, `link`,
//! `chdir`, `chmod` and the GDB channel are not served and return failure.

use crate::sh4::cache::PhysMem;
use crate::sh4::{Bus, Cpu};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

pub const MAGIC_ADDR: u32 = 0x8C00_4004;
pub const MAGIC: u32 = 0xDEAD_BEEF;
pub const VECTOR_ADDR: u32 = 0x8C00_4008;
/// Where the vector points: inside dcload's own image, which a loaded program
/// never overwrites (programs link at `0x8C01_0000`).
pub const ENTRY: u32 = 0x8C00_4100;
/// dcload-ip's restart address, which `go` leaves in PR: a program that returns
/// from its entry point arrives here.
pub const RESTART: u32 = 0xAC00_4000;
/// The VBR `go` sets: dcload's exception handlers.
pub const EXC_VBR: u32 = 0x8C00_F400;

/// The state `go` hands a program: stack and VBR at `0x8C00_F400`, PR at the
/// restart address, SR `0x500000F0` (privileged, bank 0, exceptions blocked,
/// interrupts masked), FPSCR `0x40000` (DN), every other register zero, and the
/// jump to the entry point through P2.
pub fn go_state(cpu: &mut Cpu, entry: u32) {
    cpu.r = [0; 16];
    cpu.r[15] = 0x8C00_F400;
    cpu.pr = RESTART;
    cpu.set_sr(0x5000_00F0);
    cpu.vbr = EXC_VBR;
    cpu.fpscr = 0x0004_0000;
    cpu.pc = entry | 0xA000_0000;
    cpu.sleeping = false;
}

/// What dcload-ip writes to `CCR` just before `go` starts a program
/// (target-src/dcload/commands.c `cmd_execute` -> disable.s `disable_cache`): both caches
/// invalidated and off. (dcload's own setup, crt0, runs with 0x0909: caches on, P1
/// write-through; that is not what a program starts with.) KOS turns them on again in
/// `arch_main` (CCR 0x0905), so only its startup before that runs uncached.
pub const CCR: u32 = 0x0808;

mod cmd {
    pub const READ: u32 = 0;
    pub const WRITE: u32 = 1;
    pub const OPEN: u32 = 2;
    pub const CLOSE: u32 = 3;
    pub const CREAT: u32 = 4;
    pub const UNLINK: u32 = 6;
    pub const LSEEK: u32 = 9;
    pub const FSTAT: u32 = 10;
    pub const TIME: u32 = 11;
    pub const STAT: u32 = 12;
    pub const ASSIGNWRKMEM: u32 = 14;
    pub const EXIT: u32 = 15;
    pub const OPENDIR: u32 = 16;
    pub const READDIR: u32 = 18;
    pub const GETHOSTINFO: u32 = 19;
    pub const GDBPACKET: u32 = 20;
}

/// What a syscall asks of the machine.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    /// `DCLOAD_EXIT`: the program is done.
    Exit,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Dcload {
    /// Host directory that `/` of the program's `/pc` maps to.
    pub root: Option<PathBuf>,
    /// Everything written to handles 1 and 2.
    pub console: Vec<u8>,
    /// Also copy console output to the host's stdout as it arrives.
    pub echo: bool,
    #[serde(skip)]
    files: HashMap<u32, File>,
    next_handle: u32,
    /// Syscalls served: (command, return value), for tests and tracing.
    pub calls: Vec<(u32, u32)>,
}

impl Default for Dcload {
    fn default() -> Self {
        Self::new()
    }
}

impl Dcload {
    pub fn new() -> Self {
        Self { root: None, console: Vec::new(), echo: false, files: HashMap::new(), next_handle: 3, calls: Vec::new() }
    }

    /// Write the magic word, the vector and the `RTS; NOP` at [`ENTRY`].
    pub fn install(mem: &mut impl PhysMem) {
        let p = |a: u32| a & 0x1FFF_FFFF;
        mem.write32(p(MAGIC_ADDR), MAGIC);
        mem.write32(p(VECTOR_ADDR), ENTRY);
        mem.write32(p(ENTRY), 0x0009_000B);
    }

    /// Whether the CPU is at the syscall entry.
    pub fn at_entry(pc: u32) -> bool {
        pc & 0x1FFF_FFFF == ENTRY & 0x1FFF_FFFF
    }

    /// Serve the syscall the CPU just called: R4 the command, R5-R7 the
    /// arguments. Sets R0 and returns to PR.
    pub fn call(&mut self, cpu: &mut Cpu, bus: &mut impl Bus) -> Outcome {
        let (c, a, b, d) = (cpu.r[4], cpu.r[5], cpu.r[6], cpu.r[7]);
        let (ret, outcome) = match c {
            cmd::EXIT => (0, Outcome::Exit),
            _ => (self.serve(c, a, b, d, bus), Outcome::Continue),
        };
        self.calls.push((c, ret));
        cpu.r[0] = ret;
        cpu.pc = cpu.pr;
        outcome
    }

    fn serve(&mut self, c: u32, a: u32, b: u32, d: u32, bus: &mut impl Bus) -> u32 {
        const FAIL: u32 = u32::MAX;
        match c {
            cmd::WRITE => {
                let data: Vec<u8> = (0..d).map(|i| bus.read8(b.wrapping_add(i))).collect();
                match a {
                    1 | 2 => {
                        if self.echo {
                            let mut out = std::io::stdout().lock();
                            let _ = out.write_all(&data);
                            let _ = out.flush();
                        }
                        self.console.extend_from_slice(&data);
                        d
                    }
                    h => match self.files.get_mut(&h).map(|f| f.write(&data)) {
                        Some(Ok(n)) => n as u32,
                        _ => FAIL,
                    },
                }
            }
            cmd::READ => {
                if a == 0 {
                    return 0; // no console input
                }
                let mut buf = vec![0u8; d as usize];
                match self.files.get_mut(&a).map(|f| f.read(&mut buf)) {
                    Some(Ok(n)) => {
                        for (i, &v) in buf[..n].iter().enumerate() {
                            bus.write8(b.wrapping_add(i as u32), v);
                        }
                        n as u32
                    }
                    _ => FAIL,
                }
            }
            cmd::OPEN => self.open(&read_str(bus, a), b).unwrap_or(FAIL),
            cmd::CREAT => self.open(&read_str(bus, a), 0x601).unwrap_or(FAIL),
            cmd::CLOSE => {
                if self.files.remove(&a).is_some() { 0 } else { FAIL }
            }
            cmd::LSEEK => {
                let pos = match d {
                    0 => SeekFrom::Start(b as u64),
                    1 => SeekFrom::Current(b as i32 as i64),
                    2 => SeekFrom::End(b as i32 as i64),
                    _ => return FAIL,
                };
                match self.files.get_mut(&a).map(|f| f.seek(pos)) {
                    Some(Ok(p)) => p as u32,
                    _ => FAIL,
                }
            }
            cmd::UNLINK => match self.host_path(&read_str(bus, a)) {
                Some(p) if std::fs::remove_file(&p).is_ok() => 0,
                _ => FAIL,
            },
            cmd::TIME => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|t| t.as_secs() as u32)
                .unwrap_or(0),
            cmd::STAT => match self.host_path(&read_str(bus, a)).and_then(|p| std::fs::metadata(p).ok()) {
                Some(m) => {
                    write_stat(bus, b, &m);
                    0
                }
                None => FAIL,
            },
            cmd::FSTAT => match self.files.get(&a).and_then(|f| f.metadata().ok()) {
                Some(m) => {
                    write_stat(bus, b, &m);
                    0
                }
                None => FAIL,
            },
            // -1 tells KOS this is dcload-ip, not dcload-serial.
            cmd::ASSIGNWRKMEM => FAIL,
            cmd::OPENDIR | cmd::READDIR | cmd::GDBPACKET => 0,
            cmd::GETHOSTINFO => {
                for p in [a, b] {
                    if p != 0 {
                        bus.write32(p, 0);
                    }
                }
                0
            }
            _ => FAIL,
        }
    }

    /// The host path for a program path, if it stays inside the root.
    fn host_path(&self, path: &str) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let rel = Path::new(path.trim_start_matches('/'));
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return None;
        }
        Some(root.join(rel))
    }

    fn open(&mut self, path: &str, flags: u32) -> Option<u32> {
        let p = self.host_path(path)?;
        let mut o = OpenOptions::new();
        match flags & 3 {
            0 => o.read(true),
            1 => o.write(true),
            _ => o.read(true).write(true),
        };
        o.append(flags & 0x8 != 0).truncate(flags & 0x400 != 0);
        if flags & 0x800 != 0 {
            o.create_new(true);
        } else {
            o.create(flags & 0x200 != 0);
        }
        let f = o.open(p).ok()?;
        let h = self.next_handle;
        self.next_handle += 1;
        self.files.insert(h, f);
        Some(h)
    }
}

fn read_str(bus: &mut impl Bus, a: u32) -> String {
    let mut s = Vec::new();
    for i in 0..4096 {
        match bus.read8(a.wrapping_add(i)) {
            0 => break,
            b => s.push(b),
        }
    }
    String::from_utf8_lossy(&s).into_owned()
}

/// dcload's `struct stat` (host-src/tool/dcload-types.h): 16-bit dev, ino,
/// 32-bit mode, 16-bit nlink, uid, gid, rdev, then 32-bit size, times, block size
/// and count; 60 bytes.
fn write_stat(bus: &mut impl Bus, at: u32, m: &std::fs::Metadata) {
    let mode: u32 = if m.is_dir() { 0o040755 } else { 0o100644 };
    let secs = |t: std::io::Result<std::time::SystemTime>| {
        t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as u32).unwrap_or(0)
    };
    let mut s = [0u8; 60];
    s[4..8].copy_from_slice(&mode.to_le_bytes());
    s[8..10].copy_from_slice(&1u16.to_le_bytes());
    s[16..20].copy_from_slice(&(m.len() as u32).to_le_bytes());
    s[20..24].copy_from_slice(&secs(m.accessed()).to_le_bytes());
    s[28..32].copy_from_slice(&secs(m.modified()).to_le_bytes());
    s[36..40].copy_from_slice(&secs(m.modified()).to_le_bytes());
    s[44..48].copy_from_slice(&4096u32.to_le_bytes());
    s[48..52].copy_from_slice(&(m.len().div_ceil(512) as u32).to_le_bytes());
    for (i, &v) in s.iter().enumerate() {
        bus.write8(at + i as u32, v);
    }
}
