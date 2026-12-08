//! A GDB remote-protocol server for the SH-4, driving the interpreter one step at a time
//! ([`Machine::step`]): `accucast boot --gdb PORT` / `accucast run --gdb PORT`, then
//! `sh-elf-gdb -ex 'set architecture sh4' -ex 'set endian little' -ex 'target remote :PORT'`
//! (`toolchains/gdb-sim/install-gdb/bin/sh-elf-gdb`). `DCEMU_GDB_LOG=1` logs the packets.
//!
//! Supported: registers (`g`/`G`/`p`/`P`, GDB's SH-4 numbering: r0-r15, pc, pr, gbr, vbr,
//! mach, macl, sr, fpul, fpscr, fr0-fr15, ssr, spc, r0b0-r7b0, r0b1-r7b1), memory (`m`/`M`),
//! step (`s`: one machine step, so a branch and its delay slot together), continue (`c`),
//! Ctrl-C, breakpoints at an address (`Z0`/`Z1`) and write watchpoints (`Z2`: stops after
//! the step that changed the watched bytes). The target description names the architecture
//! (sh4), so a GDB built with XML support needs no `set architecture`; the one in
//! `toolchains/gdb-sim/install-gdb` has none (no expat), hence the two `set` commands.
//!
//! Memory is read without side effects: RAM, VRAM, the boot ROM and flash as the CPU sees
//! them (through the operand cache); other addresses (registers) read as an error rather
//! than disturb a device. Writes go to physical memory, behind the caches.
//!
//! The machine's own time is untouched by the debugger: a step is the same step it would be
//! without it, so a session stopped at a cycle can be repeated.

use anyhow::{Context, Result};
use accucast_core::machine::{Machine, Stop};
use accucast_core::sh4::cache::PhysMem;
use accucast_pvr::system::System;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

const NREGS: usize = 59;

/// How the session ended.
pub enum End {
    /// GDB detached: the machine runs on without it.
    Detached,
    /// GDB killed the session.
    Killed,
    /// The machine stopped on its own (a program exit, a reset, ...).
    Machine(Stop),
}

struct Watch {
    addr: u32,
    len: u32,
    old: Vec<u8>,
}

struct Session<'a> {
    m: &'a mut Machine<System>,
    s: TcpStream,
    breaks: BTreeSet<u32>,
    watches: Vec<Watch>,
    /// Bytes read from the socket but not yet used.
    pending: Vec<u8>,
}

/// Wait for GDB on `port`, then serve it until it detaches or kills the session, or the
/// machine stops.
pub fn serve(m: &mut Machine<System>, port: u16) -> Result<End> {
    let l = TcpListener::bind(("127.0.0.1", port)).with_context(|| format!("listening on port {port}"))?;
    eprintln!("waiting for GDB on 127.0.0.1:{port}: sh-elf-gdb -ex 'set architecture sh4' -ex 'set endian little' -ex 'target remote :{port}'");
    let (s, peer) = l.accept()?;
    eprintln!("GDB connected from {peer}");
    s.set_nodelay(true)?;
    let mut sess = Session { m, s, breaks: BTreeSet::new(), watches: Vec::new(), pending: Vec::new() };
    sess.run()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

fn num(s: &str) -> Option<u32> {
    u32::from_str_radix(s, 16).ok()
}

impl Session<'_> {
    fn run(&mut self) -> Result<End> {
        loop {
            let Some(p) = self.packet(true)? else { return Ok(End::Killed) };
            if p == "\x03" {
                self.send("S02")?;
                continue;
            }
            let reply = match p.as_bytes().first() {
                Some(b'?') => "S05".to_string(),
                Some(b'g') => hex(&self.regs()),
                Some(b'G') => {
                    if let Some(b) = unhex(&p[1..]) {
                        self.set_regs(&b);
                    }
                    "OK".into()
                }
                Some(b'p') => match num(&p[1..]).map(|n| n as usize).filter(|&n| n < NREGS) {
                    Some(n) => hex(&self.regs()[4 * n..4 * n + 4]),
                    None => "E01".into(),
                },
                Some(b'P') => {
                    let (n, v) = p[1..].split_once('=').unwrap_or(("", ""));
                    match (num(n).map(|n| n as usize).filter(|&n| n < NREGS), unhex(v)) {
                        (Some(n), Some(v)) if v.len() == 4 => {
                            let mut r = self.regs();
                            r[4 * n..4 * n + 4].copy_from_slice(&v);
                            self.set_regs(&r);
                            "OK".into()
                        }
                        _ => "E01".into(),
                    }
                }
                Some(b'm') => {
                    let (a, n) = p[1..].split_once(',').unwrap_or(("", ""));
                    match (num(a), num(n)) {
                        (Some(a), Some(n)) => match self.read_mem(a, n.min(0x1000)) {
                            Some(b) => hex(&b),
                            None => "E14".into(),
                        },
                        _ => "E01".into(),
                    }
                }
                Some(b'M') => {
                    let (an, data) = p[1..].split_once(':').unwrap_or(("", ""));
                    let (a, _) = an.split_once(',').unwrap_or(("", ""));
                    match (num(a), unhex(data)) {
                        (Some(a), Some(d)) => {
                            for (i, b) in d.iter().enumerate() {
                                self.m.bus.mem.write8((a + i as u32) & 0x1FFF_FFFF, *b);
                            }
                            "OK".into()
                        }
                        _ => "E01".into(),
                    }
                }
                Some(b'Z') | Some(b'z') => self.point(&p),
                Some(b's') => {
                    if let Some(a) = p.get(1..).and_then(num) {
                        self.m.cpu.pc = a;
                    }
                    match self.m.step() {
                        Some(stop) => return self.machine_stop(stop),
                        None => self.watch_hit().unwrap_or_else(|| "S05".into()),
                    }
                }
                Some(b'c') => {
                    if let Some(a) = p.get(1..).and_then(num) {
                        self.m.cpu.pc = a;
                    }
                    match self.cont()? {
                        Ok(r) => r,
                        Err(stop) => return self.machine_stop(stop),
                    }
                }
                Some(b'D') => {
                    self.send("OK")?;
                    return Ok(End::Detached);
                }
                Some(b'k') => return Ok(End::Killed),
                Some(b'H') => "OK".into(),
                Some(b'T') => "OK".into(),
                Some(b'q') => self.query(&p),
                _ => String::new(),
            };
            self.send(&reply)?;
        }
    }

    fn query(&self, p: &str) -> String {
        if p.starts_with("qSupported") {
            "PacketSize=4000;qXfer:features:read+;swbreak+;hwbreak+".into()
        } else if let Some(rest) = p.strip_prefix("qXfer:features:read:target.xml:") {
            let xml = r#"<?xml version="1.0"?><!DOCTYPE target SYSTEM "gdb-target.dtd"><target><architecture>sh4</architecture></target>"#;
            let (off, len) = rest.split_once(',').unwrap_or(("0", "0"));
            let (off, len) = (num(off).unwrap_or(0) as usize, num(len).unwrap_or(0) as usize);
            let part = xml.get(off.min(xml.len())..(off + len).min(xml.len())).unwrap_or("");
            format!("{}{part}", if off + len >= xml.len() { 'l' } else { 'm' })
        } else if p == "qAttached" {
            "1".into()
        } else if p == "qC" {
            "QC1".into()
        } else if p == "qfThreadInfo" {
            "m1".into()
        } else if p == "qsThreadInfo" {
            "l".into()
        } else {
            String::new()
        }
    }

    fn point(&mut self, p: &str) -> String {
        let set = p.starts_with('Z');
        let mut f = p[1..].split(',');
        let (kind, addr, len) = (f.next(), f.next().and_then(num), f.next().and_then(num));
        match (kind, addr) {
            (Some("0") | Some("1"), Some(a)) => {
                if set {
                    self.breaks.insert(a & 0x1FFF_FFFF);
                } else {
                    self.breaks.remove(&(a & 0x1FFF_FFFF));
                }
                "OK".into()
            }
            (Some("2"), Some(a)) => {
                let len = len.unwrap_or(4).clamp(1, 8);
                if set {
                    let old = self.read_mem(a, len).unwrap_or_default();
                    self.watches.push(Watch { addr: a, len, old });
                } else {
                    self.watches.retain(|w| w.addr != a);
                }
                "OK".into()
            }
            _ => String::new(),
        }
    }

    /// The first watchpoint whose bytes changed (its stop reply), updating all.
    fn watch_hit(&mut self) -> Option<String> {
        let mut hit = None;
        for i in 0..self.watches.len() {
            let (a, n) = (self.watches[i].addr, self.watches[i].len);
            let now = self.read_mem(a, n).unwrap_or_default();
            if now != self.watches[i].old {
                self.watches[i].old = now;
                hit.get_or_insert(format!("T05watch:{a:x};"));
            }
        }
        hit
    }

    /// Run until a breakpoint, a watchpoint, Ctrl-C or the machine stops.
    fn cont(&mut self) -> Result<std::result::Result<String, Stop>> {
        let mut first = true;
        let mut n = 0u64;
        loop {
            if !first && self.breaks.contains(&(self.m.cpu.pc & 0x1FFF_FFFF)) {
                return Ok(Ok("T05swbreak:;".into()));
            }
            first = false;
            if let Some(stop) = self.m.step() {
                return Ok(Err(stop));
            }
            if !self.watches.is_empty()
                && let Some(r) = self.watch_hit()
            {
                return Ok(Ok(r));
            }
            n += 1;
            if n.is_multiple_of(1 << 16) && self.interrupted()? {
                return Ok(Ok("S02".into()));
            }
        }
    }

    fn machine_stop(&mut self, stop: Stop) -> Result<End> {
        let msg = format!("machine stopped: {stop:x?}\n");
        self.send(&format!("O{}", hex(msg.as_bytes())))?;
        match stop {
            Stop::Exit => self.send("W00")?,
            _ => self.send("S05")?,
        }
        Ok(End::Machine(stop))
    }

    /// Whether GDB sent Ctrl-C (checked without blocking).
    fn interrupted(&mut self) -> Result<bool> {
        self.s.set_nonblocking(true)?;
        let mut b = [0u8; 256];
        let r = self.s.read(&mut b);
        self.s.set_nonblocking(false)?;
        match r {
            Ok(0) => Ok(true),
            Ok(n) => {
                self.pending.extend_from_slice(&b[..n]);
                let hit = self.pending.contains(&0x03);
                self.pending.retain(|&c| c != 0x03);
                Ok(hit)
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    fn byte(&mut self) -> Result<Option<u8>> {
        if !self.pending.is_empty() {
            return Ok(Some(self.pending.remove(0)));
        }
        let mut b = [0u8; 1];
        Ok(match self.s.read(&mut b)? {
            0 => None,
            _ => Some(b[0]),
        })
    }

    /// The next packet's contents (acknowledged), or Ctrl-C as "\x03"; None when GDB left.
    fn packet(&mut self, _wait: bool) -> Result<Option<String>> {
        loop {
            let Some(c) = self.byte()? else { return Ok(None) };
            match c {
                0x03 => return Ok(Some("\x03".into())),
                b'$' => {
                    let mut body = Vec::new();
                    loop {
                        let Some(c) = self.byte()? else { return Ok(None) };
                        if c == b'#' {
                            break;
                        }
                        body.push(c);
                    }
                    let (Some(_), Some(_)) = (self.byte()?, self.byte()?) else { return Ok(None) };
                    self.s.write_all(b"+")?;
                    // `X` (binary write) and escapes are not used: `M` is.
                    let p = String::from_utf8_lossy(&body).into_owned();
                    if std::env::var_os("DCEMU_GDB_LOG").is_some() {
                        eprintln!("gdb <- {p}");
                    }
                    return Ok(Some(p));
                }
                _ => {} // '+', '-' and noise
            }
        }
    }

    fn send(&mut self, data: &str) -> Result<()> {
        if std::env::var_os("DCEMU_GDB_LOG").is_some() {
            eprintln!("gdb -> {}", if data.len() > 120 { &data[..120] } else { data });
        }
        let sum = data.bytes().fold(0u8, |a, b| a.wrapping_add(b));
        self.s.write_all(format!("${data}#{sum:02x}").as_bytes())?;
        // Wait for the acknowledgement.
        loop {
            match self.byte()? {
                Some(b'+') | None => return Ok(()),
                Some(b'-') => self.s.write_all(format!("${data}#{sum:02x}").as_bytes())?,
                Some(c) => {
                    self.pending.insert(0, c);
                    return Ok(());
                }
            }
        }
    }

    /// GDB's registers in its order, little-endian.
    fn regs(&self) -> Vec<u8> {
        let c = &self.m.cpu;
        let bank1 = c.sr & (accucast_core::sh4::sr::MD | accucast_core::sh4::sr::RB) == accucast_core::sh4::sr::MD | accucast_core::sh4::sr::RB;
        let (b0, b1): ([u32; 8], [u32; 8]) = {
            let cur: [u32; 8] = c.r[..8].try_into().unwrap();
            if bank1 { (c.r_bank, cur) } else { (cur, c.r_bank) }
        };
        let fr = c.fp[(c.fpscr >> 21) as usize & 1];
        let mut w: Vec<u32> = c.r.to_vec();
        w.extend([c.pc, c.pr, c.gbr, c.vbr, c.mach, c.macl, c.sr, c.fpul, c.fpscr]);
        w.extend(fr);
        w.extend([c.ssr, c.spc]);
        w.extend(b0);
        w.extend(b1);
        w.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn set_regs(&mut self, b: &[u8]) {
        let w: Vec<u32> = b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
        if w.len() < 25 {
            return;
        }
        let c = &mut self.m.cpu;
        c.set_sr(w[22]);
        c.r.copy_from_slice(&w[..16]);
        (c.pc, c.pr, c.gbr, c.vbr, c.mach, c.macl, c.fpul, c.fpscr) = (w[16], w[17], w[18], w[19], w[20], w[21], w[23], w[24]);
        if w.len() >= NREGS {
            let sel = (c.fpscr >> 21) as usize & 1;
            c.fp[sel].copy_from_slice(&w[25..41]);
            (c.ssr, c.spc) = (w[41], w[42]);
            let bank1 = c.sr & (accucast_core::sh4::sr::MD | accucast_core::sh4::sr::RB) == accucast_core::sh4::sr::MD | accucast_core::sh4::sr::RB;
            let (b0, b1): ([u32; 8], [u32; 8]) = (w[43..51].try_into().unwrap(), w[51..59].try_into().unwrap());
            // The active bank is r0-r7 as given above; the other one goes to r_bank.
            c.r_bank = if bank1 { b0 } else { b1 };
        }
    }

    /// `n` bytes at `a` as the CPU would load them, where that has no side effects.
    fn read_mem(&mut self, a: u32, n: u32) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let x = a.wrapping_add(i);
            let p = x & 0x1FFF_FFFF;
            let safe = x < 0xE000_0000 && (p < 0x0022_0000 || (0x0400_0000..0x0600_0000).contains(&p) || (0x0C00_0000..0x1000_0000).contains(&p));
            if !safe {
                return if out.is_empty() { None } else { Some(out) };
            }
            let w = self.m.bus.peek32(x & !3);
            out.push((w >> (8 * (x & 3))) as u8);
        }
        Some(out)
    }
}
