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
//! `0x800` exclusive. Paths are taken inside [`Dcload::root`], which is their `/` as after
//! a `chroot` (`/..` is `/`; symbolic links on the host are followed); with no root,
//! opening fails. `utime` (KOS never calls it, and dcload-ip's own does not send the
//! times) and the GDB channel are not served.
//!
//! There are two dcloads, and KOS tells them apart ([`Kind`]). On dcload-ip a program that
//! turns networking on has KOS move its console and `/pc` from these syscalls to a socket
//! of its own to dc-tool, which is not there: it would look for it for ever. On
//! dcload-serial KOS leaves the network to the program.
//!
//! What a program had open is not in a save state: after a load its handles fail.

use crate::sh4::cache::PhysMem;
use crate::sh4::{Bus, Cpu};
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

pub const MAGIC_ADDR: u32 = 0x8C00_4004;
pub const MAGIC: u32 = 0xDEAD_BEEF;
/// What dcload has there instead for a program sent with `dc-tool -n`.
pub const NO_CONSOLE: u32 = 0xFEED_FACE;
pub const VECTOR_ADDR: u32 = 0x8C00_4008;
/// Where the vector points: inside dcload's own image, which a loaded program
/// never overwrites (programs link at `0x8C01_0000`).
pub const ENTRY: u32 = 0x8C00_4100;
/// Where READDIR leaves the entry it returns: in dcload's image, after [`ENTRY`]'s stub.
const DIRENT: u32 = 0x8C00_4200;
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
    pub const LINK: u32 = 5;
    pub const UNLINK: u32 = 6;
    pub const CHDIR: u32 = 7;
    pub const CHMOD: u32 = 8;
    pub const LSEEK: u32 = 9;
    pub const FSTAT: u32 = 10;
    pub const TIME: u32 = 11;
    pub const STAT: u32 = 12;
    pub const ASSIGNWRKMEM: u32 = 14;
    pub const EXIT: u32 = 15;
    pub const OPENDIR: u32 = 16;
    pub const CLOSEDIR: u32 = 17;
    pub const READDIR: u32 = 18;
    pub const GETHOSTINFO: u32 = 19;
    pub const GDBPACKET: u32 = 20;
    pub const REWINDDIR: u32 = 21;
}

/// Which dcload a program finds itself under. KOS asks by ASSIGNWRKMEM, which only
/// dcload-serial has a use for.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    /// dcload-ip, as on the HIL console.
    #[default]
    Ip,
    /// dcload-serial: KOS gives it 64 KB of the heap to compress in, and leaves the serial
    /// port as the loader set it ([`crate::sh4::scif::Scif::dcload_serial`]).
    Serial,
    /// dcload with no dc-tool listening (`dc-tool -n`): a program finds [`NO_CONSOLE`] and
    /// leaves the syscalls alone, so KOS's output goes down the serial port and there is
    /// no `/pc`.
    Unattended,
}

/// How much is kept of what a program wrote ([`Dcload::console`], in bytes) and of the
/// calls it made ([`Dcload::calls`]): past it the older half goes.
const KEEP_CONSOLE: usize = 16 << 20;
const KEEP_CALLS: usize = 1 << 20;
/// Lines kept for [`Dcload::take_lines`]: past it the oldest go.
const KEEP_LINES: usize = 20_000;
/// A line longer than this is cut there.
const LONG_LINE: usize = 1024;

/// Add `new` to `to`, dropping the older half once there are more than `keep`.
fn push_kept<T: Copy>(to: &mut Vec<T>, new: &[T], keep: usize) {
    to.extend_from_slice(new);
    if to.len() > keep {
        to.drain(..to.len() - keep / 2);
    }
}

/// A directory being listed.
struct Listing {
    path: PathBuf,
    entries: Vec<Entry>,
    next: usize,
}

struct Entry {
    name: String,
    dir: bool,
}

impl Listing {
    /// `.` and `..`, as a host's own listing has them, then the rest by name, so that a run
    /// repeats. A name too long for dcload's entry is left out.
    fn read(path: PathBuf) -> std::io::Result<Self> {
        let mut entries: Vec<Entry> = std::fs::read_dir(&path)?
            .flatten()
            .map(|e| Entry { name: e.file_name().to_string_lossy().into_owned(), dir: e.path().is_dir() })
            .filter(|e| e.name.len() < 256)
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries.splice(0..0, [".", ".."].map(|n| Entry { name: n.into(), dir: true }));
        Ok(Self { path, entries, next: 0 })
    }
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
    pub kind: Kind,
    /// Host directory that `/` of the program's `/pc` maps to.
    #[serde(skip)]
    pub root: Option<PathBuf>,
    /// The program's current directory, in `root` (CHDIR; KOS's paths are all from `/`).
    cwd: PathBuf,
    /// Everything written to handles 1 and 2 (the last [`KEEP_CONSOLE`] at most).
    #[serde(skip)]
    pub console: Vec<u8>,
    /// Also copy console output to the host's stdout as it arrives.
    #[serde(skip)]
    pub echo: bool,
    /// The clock at the call being served, which the machine sets: for the lines' times.
    #[serde(skip)]
    pub now: u64,
    /// The console's whole lines, each with the clock at the call that ended it, and the
    /// line still open.
    #[serde(skip)]
    lines: VecDeque<(u64, String)>,
    #[serde(skip)]
    open: Vec<u8>,
    /// What the program gave EXIT in R5. KOS puts its exit code there (`main`'s return
    /// value); programs from before it did leave whatever R5 held.
    pub exit_code: Option<u32>,
    /// The first file or directory the program tried to open whose folder is not on the
    /// host: the path it gave and the host's. Most likely `root` is not the folder it was
    /// written for.
    #[serde(skip)]
    pub lost: Option<(String, PathBuf)>,
    #[serde(skip)]
    files: HashMap<u32, File>,
    #[serde(skip)]
    dirs: HashMap<u32, Listing>,
    next_handle: u32,
    /// Syscalls served: (command, return value), for tests and tracing (the last
    /// [`KEEP_CALLS`] at most).
    #[serde(skip)]
    pub calls: Vec<(u32, u32)>,
}

impl Default for Dcload {
    fn default() -> Self {
        Self::new()
    }
}

impl Dcload {
    pub fn new() -> Self {
        Self {
            kind: Kind::Ip,
            root: None,
            cwd: PathBuf::new(),
            console: Vec::new(),
            echo: false,
            now: 0,
            lines: VecDeque::new(),
            open: Vec::new(),
            exit_code: None,
            lost: None,
            files: HashMap::new(),
            dirs: HashMap::new(),
            next_handle: 3,
            calls: Vec::new(),
        }
    }

    /// Write the magic word (as `kind` has it), the vector and the `RTS; NOP` at [`ENTRY`].
    pub fn install(kind: Kind, mem: &mut impl PhysMem) {
        let p = |a: u32| a & 0x1FFF_FFFF;
        mem.write32(p(MAGIC_ADDR), if kind == Kind::Unattended { NO_CONSOLE } else { MAGIC });
        mem.write32(p(VECTOR_ADDR), ENTRY);
        mem.write32(p(ENTRY), 0x0009_000B);
    }

    /// After a save state is loaded over `run`'s machine: what is the host's stays the
    /// run's (where `/pc` is, and what the console has said so far).
    pub fn adopt_host(&mut self, run: &mut Dcload) {
        self.root = run.root.take();
        self.echo = run.echo;
        self.console = std::mem::take(&mut run.console);
        self.lines = std::mem::take(&mut run.lines);
        self.open = std::mem::take(&mut run.open);
        self.lost = run.lost.take();
        self.calls = std::mem::take(&mut run.calls);
    }

    /// The console's lines since the last call, each with the clock when it ended; with
    /// `all`, the line still open too.
    pub fn take_lines(&mut self, all: bool) -> Vec<(u64, String)> {
        if all && !self.open.is_empty() {
            self.end_line();
        }
        std::mem::take(&mut self.lines).into()
    }

    fn end_line(&mut self) {
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.open)).into_owned();
        if self.lines.len() == KEEP_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back((self.now, line));
    }

    /// The program wrote `data` to its console.
    fn say(&mut self, data: &[u8]) {
        if self.echo {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(data);
            let _ = out.flush();
        }
        push_kept(&mut self.console, data, KEEP_CONSOLE);
        for &b in data {
            match b {
                b'\n' => self.end_line(),
                b'\r' => {}
                _ => self.open.push(b),
            }
            if self.open.len() >= LONG_LINE {
                self.end_line();
            }
        }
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
            cmd::EXIT => {
                self.exit_code = Some(a);
                (0, Outcome::Exit)
            }
            _ => (self.serve(c, a, b, d, bus), Outcome::Continue),
        };
        push_kept(&mut self.calls, &[(c, ret)], KEEP_CALLS);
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
                        self.say(&data);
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
            cmd::LINK => match (self.host_path(&read_str(bus, a)), self.host_path(&read_str(bus, b))) {
                (Some(from), Some(to)) if link(&from, &to).is_ok() => 0,
                _ => FAIL,
            },
            cmd::CHDIR => {
                let path = read_str(bus, a);
                match self.host_path(&path) {
                    Some(p) if p.is_dir() => {
                        self.cwd = self.inside(&path);
                        0
                    }
                    _ => FAIL,
                }
            }
            cmd::CHMOD => match self.host_path(&read_str(bus, a)) {
                Some(p) if chmod(&p, b).is_ok() => 0,
                _ => FAIL,
            },
            // -1 tells KOS this is dcload-ip.
            cmd::ASSIGNWRKMEM => match self.kind {
                Kind::Ip => FAIL,
                Kind::Serial | Kind::Unattended => 0,
            },
            // (Here 0 is the failure.)
            cmd::OPENDIR => self.open_dir(&read_str(bus, a)).unwrap_or(0),
            cmd::CLOSEDIR => {
                if self.dirs.remove(&a).is_some() { 0 } else { FAIL }
            }
            cmd::READDIR => {
                let Some(l) = self.dirs.get_mut(&a) else { return 0 };
                let Some(e) = l.entries.get(l.next) else { return 0 };
                l.next += 1;
                write_dirent(bus, l.next as u32, e);
                DIRENT
            }
            cmd::REWINDDIR => match self.dirs.get_mut(&a) {
                Some(l) => {
                    // (Read again, as a host's own rewinddir does.)
                    match Listing::read(l.path.clone()) {
                        Ok(again) => {
                            *l = again;
                            0
                        }
                        Err(_) => FAIL,
                    }
                }
                None => FAIL,
            },
            cmd::GDBPACKET => 0,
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

    /// Where a program path is inside the root: `..` goes up as far as the root and no
    /// further.
    fn inside(&self, path: &str) -> PathBuf {
        let mut at = if path.starts_with('/') { PathBuf::new() } else { self.cwd.clone() };
        for c in Path::new(path.trim_start_matches('/')).components() {
            match c {
                Component::Normal(n) => at.push(n),
                Component::ParentDir => {
                    at.pop();
                }
                // (A drive's name on Windows would leave the root.)
                Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            }
        }
        at
    }

    /// The host path for a program path, if there is a root.
    fn host_path(&self, path: &str) -> Option<PathBuf> {
        Some(self.root.as_ref()?.join(self.inside(path)))
    }

    /// Opening `path`, the host's `p`, failed: note it if its folder is not there.
    fn note_lost(&mut self, path: &str, p: &Path) {
        if self.lost.is_none() && p.parent().is_some_and(|d| !d.is_dir()) {
            self.lost = Some((path.into(), p.into()));
        }
    }

    fn new_handle(&mut self) -> u32 {
        self.next_handle += 1;
        self.next_handle - 1
    }

    fn open_dir(&mut self, path: &str) -> Option<u32> {
        let p = self.host_path(path)?;
        let Ok(l) = Listing::read(p.clone()) else {
            self.note_lost(path, &p);
            return None;
        };
        let h = self.new_handle();
        self.dirs.insert(h, l);
        Some(h)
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
        let Ok(f) = o.open(&p) else {
            self.note_lost(path, &p);
            return None;
        };
        let h = self.new_handle();
        self.files.insert(h, f);
        Some(h)
    }
}

/// LINK, half of KOS's rename: a hard link, or where the file system has none, a copy.
fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::hard_link(from, to).or_else(|e| match to.symlink_metadata() {
        Ok(_) => Err(e),
        Err(_) => std::fs::copy(from, to).map(|_| ()),
    })
}

fn chmod(p: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    let to = <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(mode & 0o777);
    #[cfg(not(unix))]
    let to = {
        let mut to = std::fs::metadata(p)?.permissions();
        to.set_readonly(mode & 0o200 == 0);
        to
    };
    std::fs::set_permissions(p, to)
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

/// The entry READDIR returns, at [`DIRENT`], as KOS declares it (`sys/dirent.h`): 32-bit
/// inode and offset, 16-bit record length, 8-bit type (4 a directory, 8 a file), the name.
/// `n` counts the listing's entries from 1, and stands for the inode too.
fn write_dirent(bus: &mut impl Bus, n: u32, e: &Entry) {
    let mut d = Vec::with_capacity(12 + e.name.len());
    d.extend(n.to_le_bytes());
    d.extend(n.to_le_bytes());
    d.extend((12 + e.name.len() as u16).to_le_bytes());
    d.push(if e.dir { 4 } else { 8 });
    d.extend(e.name.as_bytes());
    d.push(0);
    for (i, &v) in d.iter().enumerate() {
        bus.write8(DIRENT + i as u32, v);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::Machine;
    use crate::memmap::Dreamcast;

    /// A program's calls, made on a machine's memory; the strings it passes go to RAM.
    struct Prog {
        m: Machine<Dreamcast>,
        dir: PathBuf,
    }

    impl Prog {
        /// With `/pc` in a fresh folder of its own (`root` in it).
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("accucast-dcload-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("root/sub")).unwrap();
            let mut m = Machine::new(Dreamcast::new());
            m.dcload.root = Some(dir.join("root"));
            Self { m, dir }
        }

        fn call(&mut self, c: u32, a: u32, b: u32, d: u32) -> u32 {
            self.m.cpu.r[4..8].copy_from_slice(&[c, a, b, d]);
            self.m.dcload.call(&mut self.m.cpu, &mut self.m.bus);
            self.m.cpu.r[0]
        }

        /// `s` in RAM, at the `n`th place for one.
        fn str(&mut self, n: u32, s: &str) -> u32 {
            let at = 0x8C10_0000 + n * 0x1000;
            for (i, b) in s.bytes().chain([0]).enumerate() {
                self.m.bus.write8(at + i as u32, b);
            }
            at
        }

        fn path(&mut self, c: u32, s: &str, b: u32) -> u32 {
            let a = self.str(0, s);
            self.call(c, a, b, 0)
        }

        /// The names READDIR gives until it has no more, a directory's with a `/`.
        fn list(&mut self, h: u32) -> Vec<String> {
            let mut names = Vec::new();
            loop {
                match self.call(cmd::READDIR, h, 0, 0) {
                    0 => return names,
                    at => {
                        let name = read_str(&mut self.m.bus, at + 11);
                        names.push(if self.m.bus.read8(at + 10) == 4 { name + "/" } else { name });
                    }
                }
            }
        }
    }

    impl Drop for Prog {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn directories_are_listed() {
        let mut p = Prog::new("list");
        std::fs::write(p.dir.join("root/b.txt"), "b").unwrap();
        std::fs::write(p.dir.join("root/a.txt"), "a").unwrap();
        let h = p.path(cmd::OPENDIR, "/", 0);
        assert_ne!(h, 0);
        assert_eq!(p.list(h), ["./", "../", "a.txt", "b.txt", "sub/"]);
        assert_eq!(p.call(cmd::READDIR, h, 0, 0), 0);
        assert_eq!(p.call(cmd::REWINDDIR, h, 0, 0), 0);
        assert_eq!(p.list(h).len(), 5);
        assert_eq!(p.call(cmd::CLOSEDIR, h, 0, 0), 0);
        assert_eq!(p.call(cmd::CLOSEDIR, h, 0, 0), u32::MAX);
        assert_eq!(p.call(cmd::READDIR, h, 0, 0), 0);
        // No directory: 0, KOS's sign of failure. Its folder is there, so nothing is lost.
        assert_eq!(p.path(cmd::OPENDIR, "/a.txt", 0), 0);
        assert_eq!(p.path(cmd::OPENDIR, "/none", 0), 0);
        assert_eq!(p.m.dcload.lost, None);
    }

    /// KOS renames with LINK and UNLINK.
    #[test]
    fn files_are_linked_and_renamed() {
        let mut p = Prog::new("link");
        std::fs::write(p.dir.join("root/a"), "it").unwrap();
        std::fs::write(p.dir.join("root/there"), "other").unwrap();
        let (a, b) = (p.str(0, "/a"), p.str(1, "/sub/b"));
        assert_eq!(p.call(cmd::LINK, a, b, 0), 0);
        assert_eq!(p.call(cmd::UNLINK, a, 0, 0), 0);
        assert_eq!(std::fs::read(p.dir.join("root/sub/b")).unwrap(), b"it");
        assert!(!p.dir.join("root/a").exists());
        // Not over a file that is there, nor from one that is not.
        let there = p.str(2, "/there");
        assert_eq!(p.call(cmd::LINK, b, there, 0), u32::MAX);
        assert_eq!(std::fs::read(p.dir.join("root/there")).unwrap(), b"other");
        let new = p.str(3, "/new");
        assert_eq!(p.call(cmd::LINK, a, new, 0), u32::MAX);
        assert_eq!(p.path(cmd::CHMOD, "/there", 0o400), 0);
        assert!(std::fs::metadata(p.dir.join("root/there")).unwrap().permissions().readonly());
        assert_eq!(p.path(cmd::CHMOD, "/none", 0o600), u32::MAX);
        p.path(cmd::CHMOD, "/there", 0o600);
    }

    /// `..` stops at the root, and a relative path is from the current directory.
    #[test]
    fn paths_stay_in_the_root() {
        let mut p = Prog::new("paths");
        std::fs::write(p.dir.join("secret"), "no").unwrap();
        std::fs::write(p.dir.join("root/in"), "yes").unwrap();
        for out in ["/../secret", "/sub/../../secret", "../secret"] {
            assert_eq!(p.path(cmd::OPEN, out, 0), u32::MAX, "{out}");
        }
        for there in ["/in", "in", "/./in", "//sub/../in", "/../in"] {
            assert_ne!(p.path(cmd::OPEN, there, 0), u32::MAX, "{there}");
        }
        assert_eq!(p.path(cmd::CHDIR, "/sub", 0), 0);
        assert_eq!(p.path(cmd::OPEN, "in", 0), u32::MAX);
        assert_ne!(p.path(cmd::OPEN, "../in", 0), u32::MAX);
        assert_eq!(p.path(cmd::CHDIR, "none", 0), u32::MAX);
        assert_eq!(p.m.dcload.cwd, Path::new("sub"));
    }

    /// A file whose folder is missing is noted, the first one; a missing file is not.
    #[test]
    fn a_missing_folder_is_noted() {
        let mut p = Prog::new("lost");
        assert_eq!(p.path(cmd::OPEN, "/optional.cfg", 0), u32::MAX);
        assert_eq!(p.m.dcload.lost, None);
        assert_eq!(p.path(cmd::OPEN, "/home/me/game/a.bin", 0), u32::MAX);
        assert_eq!(p.path(cmd::OPEN, "/home/me/game/b.bin", 0), u32::MAX);
        assert_eq!(p.m.dcload.lost, Some(("/home/me/game/a.bin".into(), p.dir.join("root/home/me/game/a.bin"))));
    }

    #[test]
    fn the_two_dcloads_answer_kos_apart() {
        let mut p = Prog::new("kind");
        assert_eq!(p.call(cmd::ASSIGNWRKMEM, 0, 0, 0), u32::MAX);
        p.m.dcload.kind = Kind::Serial;
        assert_eq!(p.call(cmd::ASSIGNWRKMEM, 0, 0, 0), 0);
    }

    #[test]
    fn console_lines_have_their_times() {
        let mut p = Prog::new("lines");
        let mut write = |now: u64, s: &str| {
            let at = p.str(0, s);
            p.m.dcload.now = now;
            assert_eq!(p.call(cmd::WRITE, 1, at, s.len() as u32), s.len() as u32);
        };
        write(10, "one\r\ntw");
        write(20, "o\nthr");
        let d = &mut p.m.dcload;
        assert_eq!(d.take_lines(false), [(10, "one".to_string()), (20, "two".to_string())]);
        assert_eq!(d.take_lines(false), []);
        assert_eq!(d.take_lines(true), [(20, "thr".to_string())]);
        assert_eq!(d.console, b"one\r\ntwo\nthr");
    }

    /// What is kept has a limit, and it is the latest.
    #[test]
    fn what_is_kept_is_bounded() {
        let mut v = Vec::new();
        for i in 0..1000 {
            push_kept(&mut v, &[i], 100);
            assert!(v.len() <= 100 && v.last() == Some(&i));
        }
        let mut d = Dcload::new();
        for i in 0..KEEP_LINES + 5 {
            d.say(format!("{i}\n").as_bytes());
        }
        d.say(&[b'x'; LONG_LINE + 1]);
        let lines = d.take_lines(true);
        assert_eq!((lines.len(), lines[lines.len() - 1].1.as_str()), (KEEP_LINES, "x"));
    }

    /// A state brings back the program's side; the host's stays the run's.
    #[test]
    fn a_state_keeps_the_runs_host_side() {
        let mut p = Prog::new("state");
        p.m.dcload.kind = Kind::Serial;
        assert_eq!(p.path(cmd::CHDIR, "/sub", 0), 0);
        let saved = crate::state::to_bytes(&p.m.dcload).unwrap();
        let mut run = Dcload::new();
        run.root = Some("/elsewhere".into());
        run.say(b"said\n");
        let mut new: Dcload = crate::state::from_bytes(&saved).unwrap();
        new.adopt_host(&mut run);
        assert_eq!((new.kind, new.cwd.as_path()), (Kind::Serial, Path::new("sub")));
        assert_eq!((new.root, new.console), (Some("/elsewhere".into()), b"said\n".to_vec()));
    }

    #[test]
    fn the_exit_code_is_kept() {
        let mut p = Prog::new("exit");
        assert_eq!(p.m.dcload.exit_code, None);
        p.call(cmd::EXIT, 7, 0, 0);
        assert_eq!(p.m.dcload.exit_code, Some(7));
    }
}
