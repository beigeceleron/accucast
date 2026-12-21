//! The Broadband Adapter (HIT-0400) in the expansion port: Sega's GAPS PCI bridge on G2
//! and, behind it, a Realtek RTL8139C network chip and 32 KB of packet memory.
//!
//! | G2 offset (`0x0100_0000 +`) | What |
//! |---|---|
//! | `1400-14FF` | GAPS bridge registers: `1400` the ID "GAPSPCI_BRIDGE_2", `1414` interrupt enable, `1418` the chip's power (`5A14A501` on), `141C` "SEGA" (read-write), `1428` the packet memory's PCI address, `142C` the window offset |
//! | `1600-16FF` | the PCI configuration space the bridge shows for the chip (Sega's `11DB:1234`, class network) |
//! | `1700-17FF` | the RTL8139C's registers |
//! | `84_0000-84_7FFF` | packet memory: the chip's receive ring and transmit buffers, by PCI address |
//! | `84_8000-84_FFFF` | a window on the packet memory from the offset in `142C` |
//!
//! Register values at power-on and as dcload-ip leaves them, the TCR's chip version
//! (RTL8139C), the PHY's registers and what an access costs were read on the console
//! (`hil/tests/bba_probe`); the RTL8139C's behaviour otherwise follows its datasheet.
//! The receive ring's empty bit (`CMD.BUFE`) is not a comparison of the read pointer
//! (`CAPR`) with the write pointer (`CBR`): on the console it stayed set whatever `CAPR`
//! was written to with the ring empty, and those writes then hid as many frames that
//! came after. The chip counts the frames in the ring: one more for each frame stored, one
//! fewer for each write to `CAPR`; the ring is empty while the count is not above zero.
//! dcload-ip relies on it: past the end of the ring it writes `CAPR = 0x7FF0` (a read
//! pointer of 0) although its next frame is wherever the last one's tail ended, and only
//! the count keeps it from reading there before a frame arrives. `CBR` counts on past the
//! ring's size (the console showed `CBR = CAPR + 0x4010`, empty); where a frame goes is
//! `CBR` modulo the ring. `CAPR` keeps its top 14 bits.
//! Auto-negotiation runs as it did on the console against its LAN's switch
//! (`hil/tests/bba_link`; [`NEGOTIATION`]). Not measured yet: how long a soft reset or a
//! transmission takes, whether a soft reset touches the PHY, and what the bridge does
//! with a PCI address outside its packet memory (here: the low 15 bits pick the byte).
//!
//! The cable is a [`Wire`]: frames the chip transmits go out through it, and frames
//! waiting on it are taken in every millisecond of console time. With no wire the cable
//! is unplugged: the link never comes up.

/// The first and last physical address the adapter answers (G2's expansion area).
pub const BASE: u32 = 0x0100_0000;
/// Its packet buffer, straight and through the window, on the G2 bus.
pub const BUFFER: std::ops::Range<u32> = BASE + 0x84_0000..BASE + 0x85_0000;
pub const END: u32 = 0x01FF_FFFF;

/// The other end of the Ethernet cable.
pub trait Wire: Send {
    /// A frame the chip has put on the cable (no preamble or FCS).
    fn send(&mut self, frame: &[u8]);
    /// The next frame on the cable for the chip, if one has arrived (no FCS).
    fn recv(&mut self) -> Option<Vec<u8>>;
    /// What the chip did with a frame from the cable, for diagnostics.
    fn note(&mut self, _what: &str, _frame: &[u8]) {}
}

const SRAM: usize = 0x8000;
const GAPS_ID: &[u8; 16] = b"GAPSPCI_BRIDGE_2";

/// RTL8139C register offsets.
pub mod reg {
    pub const IDR0: u32 = 0x00;
    pub const MAR0: u32 = 0x08;
    pub const TSD0: u32 = 0x10;
    pub const TSAD0: u32 = 0x20;
    pub const RBSTART: u32 = 0x30;
    pub const ERSR: u32 = 0x36;
    pub const CMD: u32 = 0x37;
    pub const CAPR: u32 = 0x38;
    pub const CBR: u32 = 0x3A;
    pub const IMR: u32 = 0x3C;
    pub const ISR: u32 = 0x3E;
    pub const TCR: u32 = 0x40;
    pub const RCR: u32 = 0x44;
    pub const TCTR: u32 = 0x48;
    pub const MPC: u32 = 0x4C;
    pub const CR9346: u32 = 0x50;
    pub const CONFIG1: u32 = 0x52;
    pub const MSR: u32 = 0x58;
    pub const TSAD: u32 = 0x60;
    pub const BMCR: u32 = 0x62;
    pub const BMSR: u32 = 0x64;
    pub const ANLPAR: u32 = 0x68;
    pub const ANER: u32 = 0x6A;
}

/// Interrupt status bits.
pub mod int {
    pub const ROK: u16 = 0x0001;
    pub const TOK: u16 = 0x0004;
    pub const RXOVW: u16 = 0x0010;
    pub const LINK_CHANGE: u16 = 0x0020;
}

const CMD_RESET: u8 = 0x10;
const CMD_RE: u8 = 0x08;
const CMD_TE: u8 = 0x04;
const CMD_BUFE: u8 = 0x01;
const TSD_OWN: u32 = 0x2000;
const TSD_TOK: u32 = 0x8000;
/// The RTL8139C's hardware version in TCR (bits 30-26 `11101`, 23-22 `00`).
const TCR_VERSION: u32 = 0x7400_0000;
/// BMSR with no link: 100/10 full and half duplex, can negotiate, extended registers.
const BMSR_BASE: u16 = 0x7809;
const BMSR_LINK: u16 = 0x0004;
const BMSR_AN_DONE: u16 = 0x0020;
/// What the console's link partner (its LAN's switch) advertised.
const PARTNER: u16 = 0xC5E1;

/// Auto-negotiation as the console's chip went through it with its LAN's switch, in CPU
/// cycles from the restart (`hil/tests/bba_link`, nine restarts): BMSR loses the link and
/// "done" at once; the link drops (Link Change and ISR bit 13, MSR `0C`) after 8-11
/// thousand; the partner's page arrives (ANLPAR, bit 13 again, MSR `04`) after 315-350
/// million; the link comes up (MSR `00`, Link Change) 10-23 million later, and BMSR shows
/// it 7 thousand after that, or at once when the restart reset the PHY too (BMCR bit 15,
/// as dcload-ip and KOS write `9200`; BMCR reads that bit back until the drop).
const DROP: u64 = 9_000;
const PAGE: u64 = 316_000_000;
pub const NEGOTIATION: u64 = 338_000_000;
const BMSR_LAG: u64 = 7_000;
/// ISR bit 13, raised with the link's drop and with the partner's page.
const ISR_BIT13: u16 = 0x2000;

/// Where auto-negotiation has got to.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Phy {
    /// No link (MSR `0C`).
    Down,
    /// The partner's abilities are in (MSR `04`), no link yet.
    Page,
    /// Link (MSR `00`), not yet in BMSR.
    Up,
    /// Link and auto-negotiation done in BMSR.
    Ready,
}
/// How often frames waiting on the wire are taken in: 1 ms.
const POLL: u64 = 200_000;

/// The PCI configuration space as the console showed it with dcload-ip running (after
/// dcload-ip's writes to the command, latency and BAR1 registers).
const PCI_CONFIG: [(usize, u32); 7] = [
    (0x00, 0x1234_11DB), // device 1234, vendor 11DB (Sega)
    (0x04, 0x0200_0000), // status: medium DEVSEL; command 0 until written
    (0x08, 0x0200_0010), // class 02 00 00 (Ethernet), revision 10
    (0x0C, 0x0000_0000),
    (0x10, 0x0000_0001), // BAR0: I/O space, not placed
    (0x14, 0x0000_0000), // BAR1: memory
    (0x3C, 0x2020_0100), // max latency 20, min grant 20, interrupt pin A
];

/// The bridge's registers the console showed that dcload-ip does not write.
const GAPS_REGS: [(usize, u32); 3] = [(0x10, 0x0C00_3000), (0x30, 0x0000_0010), (0x50, 0x0000_0001)];

/// RTL8139C registers `0x70-0xDB` as the console showed them: the PHY's parameters and the
/// wake-up frame registers (whatever they held at power-on: dcload-ip never writes them).
const CHIP_HIGH: [u8; 0x6C] = [
    0x04, 0x00, 0x00, 0x00, 0xc0, 0x07, 0x02, 0x00, 0xb9, 0x43, 0xf2, 0xb0, 0x43, 0xdf, 0x36, 0x8a, // 70
    0x1a, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xdf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xdf, 0xbf, 0xff, // 80
    0xef, 0xff, 0xff, 0xff, 0xfd, 0xff, 0xff, 0xdf, 0xff, 0xff, 0xff, 0xdf, 0x7f, 0xff, 0xff, 0xff, // 90
    0xff, 0xef, 0xff, 0x7f, 0xff, 0xfd, 0xff, 0xff, 0xff, 0xef, 0xff, 0x7f, 0xff, 0xff, 0x7e, 0x7f, // A0
    0xff, 0xfd, 0xff, 0xf3, 0xf7, 0xff, 0xff, 0xff, 0xff, 0xfb, 0xff, 0xff, 0xff, 0xff, 0xfd, 0xff, // B0
    0x9f, 0xdf, 0xff, 0xff, 0xfd, 0xbf, 0xff, 0xff, 0xff, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xfb, 0x7f, // C0
    0xff, 0xff, 0xdf, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // D0
];

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Bba {
    /// The cable's other end; `None` is unplugged.
    #[serde(skip)]
    pub wire: Option<Box<dyn Wire>>,
    /// The MAC address the chip loads from its EEPROM.
    pub mac: [u8; 6],
    #[serde(with = "crate::state::arr")]
    gaps: [u8; 0x100],
    #[serde(with = "crate::state::arr")]
    pci: [u8; 0x100],
    /// The chip's plain registers (the rest are fields below).
    #[serde(with = "crate::state::arr")]
    regs: [u8; 0x100],
    sram: Vec<u8>,
    window: u32,
    powered: bool,
    cmd: u8,
    isr: u16,
    imr: u16,
    capr: u16,
    cbr: u16,
    /// Frames stored less writes to `CAPR` (see the module notes).
    pending: i32,
    tsd: [u32; 4],
    /// A descriptor's transmission: (frame, when the chip has read it, when it is sent).
    tx: [Option<(Vec<u8>, u64, u64)>; 4],
    /// A descriptor written while the transmitter was off.
    tx_waiting: [bool; 4],
    /// When the transmitter is free for the next frame.
    tx_free: u64,
    tcr: u32,
    rcr: u32,
    tctr_base: u64,
    mpc: u32,
    bmcr: u16,
    phy: Phy,
    /// BMSR shows no link (a restart is under way), and the PHY reset bit reads back.
    bmsr_down: bool,
    phy_reset: bool,
    /// The next step of auto-negotiation and when, and when it was started.
    phy_next: Option<(u64, Phy)>,
    an_start: u64,
    /// The restart reset the PHY: BMSR shows the link with MSR.
    reset_lag: bool,
    poll_at: u64,
    /// A frame taken off the wire that is waiting for room in the ring.
    held: Option<Vec<u8>>,
    /// Frames taken off the wire and frames sent, for diagnostics.
    pub received: u64,
    pub sent: u64,
    pub dropped: u64,
}

impl Bba {
    pub fn new(mac: [u8; 6], wire: Option<Box<dyn Wire>>) -> Self {
        let mut b = Self {
            wire,
            mac,
            gaps: [0; 0x100],
            pci: [0; 0x100],
            regs: [0; 0x100],
            sram: vec![0; SRAM],
            window: 0,
            powered: false,
            cmd: 0,
            isr: 0,
            imr: 0,
            capr: 0xFFF0,
            cbr: 0,
            pending: 0,
            tsd: [TSD_OWN; 4],
            tx: [None, None, None, None],
            tx_waiting: [false; 4],
            tx_free: 0,
            tcr: 0,
            rcr: 0,
            tctr_base: 0,
            mpc: 0,
            bmcr: 0x3100,
            phy: Phy::Down,
            bmsr_down: false,
            phy_reset: false,
            phy_next: None,
            an_start: 0,
            reset_lag: false,
            poll_at: POLL,
            held: None,
            received: 0,
            sent: 0,
            dropped: 0,
        };
        b.gaps[..16].copy_from_slice(GAPS_ID);
        b.gaps[0x1C..0x20].copy_from_slice(b"SEGA");
        for (o, v) in GAPS_REGS {
            b.gaps[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in PCI_CONFIG {
            b.pci[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        b.power_on();
        b
    }

    /// The chip's state when the bridge powers it up: the EEPROM's MAC address, the
    /// configuration registers, everything idle.
    fn power_on(&mut self) {
        self.regs = [0; 0x100];
        self.regs[..6].copy_from_slice(&self.mac);
        self.regs[0x51] = 0x10; // CONFIG0
        self.regs[0x52] = 0x1C; // CONFIG1 (dcload-ip's writes leave BC)
        self.regs[0x59] = 0x40; // CONFIG3
        self.regs[0x5E] = 0x10; // revision
        self.regs[0x66..0x68].copy_from_slice(&0x01E1u16.to_le_bytes()); // ANAR
        self.regs[0x70..0xDC].copy_from_slice(&CHIP_HIGH);
        self.tcr = 0;
        self.rcr = 0;
        self.bmcr = 0x3100;
        self.mpc = 0;
        self.soft_reset();
        self.phy = Phy::Down;
        self.phy_next = None;
    }

    /// `CMD.RST`: transmitter and receiver off, the descriptors the host's, the receive
    /// ring empty, interrupts clear (datasheet: IDR, MAR and PCI space unchanged).
    fn soft_reset(&mut self) {
        self.cmd = 0;
        self.isr = 0;
        self.imr = 0;
        self.capr = 0xFFF0;
        self.cbr = 0;
        self.pending = 0;
        self.tsd = [TSD_OWN; 4];
        self.tx = [None, None, None, None];
        self.tx_waiting = [false; 4];
    }

    /// The interrupt line to Holly (`ISTEXT` bit 3): the chip's, if the bridge passes it.
    pub fn irq(&self) -> bool {
        self.gaps[0x14] & 1 != 0 && self.isr & self.imr != 0
    }

    pub fn next_event(&self) -> Option<u64> {
        let mut t = self.phy_next.map_or(u64::MAX, |n| n.0);
        for (_, own, ok) in self.tx.iter().flatten() {
            t = t.min(*own).min(*ok);
        }
        if self.wire.is_some() {
            t = t.min(self.poll_at);
        }
        (t != u64::MAX).then_some(t)
    }

    pub fn advance(&mut self, now: u64) {
        while let Some((t, step)) = self.phy_next.filter(|n| n.0 <= now) {
            self.phy_next = match step {
                // The drop itself (`Down` as a step).
                Phy::Down => {
                    if self.phy != Phy::Down {
                        self.isr |= int::LINK_CHANGE | ISR_BIT13;
                    }
                    self.phy = Phy::Down;
                    self.phy_reset = false;
                    // With no cable no partner answers.
                    self.wire.is_some().then_some((self.an_start + PAGE, Phy::Page))
                }
                Phy::Page => {
                    self.phy = Phy::Page;
                    self.isr |= ISR_BIT13;
                    Some((self.an_start + NEGOTIATION, Phy::Up))
                }
                Phy::Up => {
                    self.phy = Phy::Up;
                    self.isr |= int::LINK_CHANGE;
                    Some((t + if self.reset_lag { 0 } else { BMSR_LAG }, Phy::Ready))
                }
                Phy::Ready => {
                    self.phy = Phy::Ready;
                    self.bmsr_down = false;
                    None
                }
            };
        }
        for k in 0..4 {
            let Some((_, own, ok)) = &self.tx[k] else { continue };
            let (own, ok) = (*own, *ok);
            if own <= now {
                self.tsd[k] |= TSD_OWN;
                if let Some(t) = &mut self.tx[k] {
                    t.1 = u64::MAX;
                }
            }
            if ok <= now {
                let (frame, _, _) = self.tx[k].take().unwrap();
                self.tsd[k] |= TSD_TOK;
                self.isr |= int::TOK;
                self.sent += 1;
                if self.link_up()
                    && let Some(w) = &mut self.wire
                {
                    w.send(&frame);
                }
            }
        }
        // Each poll at its own time, however late the call: when the chip is next told the
        // time must not move them (the poll times followed the calls, and an extra call
        // changed when a frame arrived and so the program's path).
        while self.wire.is_some() && self.poll_at <= now {
            let t = self.poll_at;
            self.poll_at = t + POLL;
            if self.held.is_none() {
                self.held = self.wire.as_mut().and_then(|w| w.recv());
            }
            if let Some(f) = self.held.take() {
                if self.accepting() && !self.fits(f.len()) {
                    // The host is not on console time: a frame waits for room in the
                    // ring instead of being lost (a cable would drop it).
                    self.held = Some(f);
                } else {
                    // The next frame follows this one at 100 Mbit/s.
                    self.poll_at = t + wire_time(f.len());
                    self.receive(&f);
                }
            }
        }
    }

    fn sram_at(&self, pci: u32) -> usize {
        pci as usize & (SRAM - 1)
    }

    fn accepting(&self) -> bool {
        self.powered && self.link_up() && self.cmd & CMD_RE != 0
    }

    /// Whether a frame of `len` bytes (no FCS) has room in the receive ring.
    fn fits(&self, len: usize) -> bool {
        let size = len.max(60) + 4;
        let ring = 8192usize << ((self.rcr >> 11) & 3);
        let unread = (self.cbr as usize + ring - (self.capr as usize + 16) % ring) % ring;
        unread == 0 || size + 8 < ring - unread
    }

    /// A frame arriving from the cable.
    pub fn receive(&mut self, frame: &[u8]) {
        if !self.accepting() || frame.len() < 14 {
            self.dropped += 1;
            self.note("dropped: receiver off or no link", frame);
            return;
        }
        let dest = &frame[..6];
        let broadcast = dest == [0xFF; 6].as_slice();
        let multicast = !broadcast && dest[0] & 1 != 0;
        let mine = dest == &self.regs[..6];
        let hashed = multicast && {
            let bit = crc32(dest) >> 26;
            self.regs[reg::MAR0 as usize + (bit >> 3) as usize] & (1 << (bit & 7)) != 0
        };
        let accept = self.rcr & 1 != 0
            || (mine && self.rcr & 2 != 0)
            || (hashed && self.rcr & 4 != 0)
            || (broadcast && self.rcr & 8 != 0);
        if !accept {
            self.dropped += 1;
            self.note("dropped: not addressed to the chip (RCR filter)", frame);
            return;
        }
        // The wire pads a short frame to 60 bytes; the chip stores the FCS after it.
        let mut data = frame.to_vec();
        data.resize(data.len().max(60), 0);
        let fcs = crc32(&data);
        data.extend_from_slice(&fcs.to_le_bytes());
        let size = data.len();
        let ring = 8192usize << ((self.rcr >> 11) & 3);
        let read = (self.capr as usize + 16) % ring;
        let unread = (self.cbr as usize + ring - read) % ring;
        if unread != 0 && size + 8 >= ring - unread {
            self.isr |= int::RXOVW;
            self.mpc = (self.mpc + 1) & 0xFF_FFFF;
            self.dropped += 1;
            self.note("dropped: receive ring full", frame);
            return;
        }
        let status: u32 = 1
            | if broadcast { 0x2000 } else { 0 }
            | if mine { 0x4000 } else { 0 }
            | if multicast { 0x8000 } else { 0 };
        let start = u32::from_le_bytes(self.regs[0x30..0x34].try_into().unwrap());
        let wrap = self.rcr & 0x80 == 0;
        let head = (status | (size as u32) << 16).to_le_bytes();
        for (i, b) in head.iter().chain(data.iter()).enumerate() {
            let mut at = self.cbr as usize % ring + i;
            if wrap {
                at %= ring;
            }
            let o = self.sram_at(start.wrapping_add(at as u32));
            self.sram[o] = *b;
        }
        // The write position runs on past the end (it is used modulo the ring), and the
        // next frame starts where this one's tail ended.
        let end = self.cbr as usize % ring + size + 4;
        let next = (end + 3) & !3;
        self.cbr = (self.cbr as usize - self.cbr as usize % ring + next) as u16;
        self.pending += 1;
        self.isr |= int::ROK;
        self.received += 1;
        self.note("received", frame);
    }

    fn note(&mut self, what: &str, frame: &[u8]) {
        if let Some(w) = &mut self.wire {
            w.note(what, frame);
        }
    }

    fn rx_empty(&self) -> bool {
        self.pending <= 0
    }

    /// Start (or queue) the transmission of descriptor `k`.
    fn transmit(&mut self, k: usize, now: u64) {
        if self.cmd & CMD_TE == 0 {
            self.tx_waiting[k] = true;
            return;
        }
        let size = (self.tsd[k] & 0x1FFF) as usize;
        let at = u32::from_le_bytes(self.regs[0x20 + 4 * k..0x24 + 4 * k].try_into().unwrap());
        let frame: Vec<u8> = (0..size).map(|i| self.sram[self.sram_at(at.wrapping_add(i as u32))]).collect();
        // Not measured: the chip reads the frame from the bridge's memory over 33 MHz PCI
        // (about 1.5 CPU cycles a byte), then sends it at 100 Mbit/s (16 a byte, with the
        // preamble, FCS and inter-frame gap).
        let start = now.max(self.tx_free);
        let own = start + (size as u64 * 3).div_ceil(2);
        let ok = own + wire_time(size);
        self.tx_free = ok;
        self.tx[k] = Some((frame, own, ok));
    }

    // --- Register access -----------------------------------------------------------

    /// A read of `n` bytes (1, 2 or 4) at offset `off` from [`BASE`].
    pub fn read(&mut self, off: u32, n: u32, now: u64) -> u32 {
        let mut v = 0;
        for i in 0..n {
            v |= (self.read8(off + i, now) as u32) << (8 * i);
        }
        v
    }

    fn read8(&mut self, off: u32, now: u64) -> u8 {
        match off {
            0x1400..=0x15FF => {
                let o = (off & 0xFF) as usize;
                if o == 0x2C || o == 0x2D {
                    (self.window >> (8 * (o & 1))) as u8
                } else {
                    self.gaps[o]
                }
            }
            0x1600..=0x16FF => self.pci[(off & 0xFF) as usize],
            0x1700..=0x17FF => self.chip_read8(off & 0xFF, now),
            0x84_0000..=0x84_7FFF => self.sram[(off & 0x7FFF) as usize],
            0x84_8000..=0x84_FFFF => self.sram[((off & 0x7FFF) + self.window) as usize & (SRAM - 1)],
            _ => 0,
        }
    }

    fn chip_read8(&mut self, r: u32, now: u64) -> u8 {
        let b = (r & 3) * 8;
        let half = (r & 1) * 8;
        match r {
            0x10..=0x1F => (self.tsd[((r - 0x10) / 4) as usize] >> b) as u8,
            reg::CMD => self.cmd & 0x0C | if self.rx_empty() { CMD_BUFE } else { 0 },
            0x38..=0x39 => (self.capr >> half) as u8,
            0x3A..=0x3B => (self.cbr >> half) as u8,
            0x3C..=0x3D => (self.imr >> half) as u8,
            0x3E..=0x3F => (self.isr >> half) as u8,
            0x40..=0x43 => ((self.tcr | TCR_VERSION) >> b) as u8,
            0x44..=0x47 => (self.rcr >> b) as u8,
            // The timer counts the 33 MHz PCI clock.
            0x48..=0x4B => ((now.saturating_sub(self.tctr_base) / 6) as u32 >> b) as u8,
            0x4C..=0x4F => (self.mpc >> b) as u8,
            reg::MSR => match self.phy {
                Phy::Down => 0x0C,
                Phy::Page => 0x04,
                Phy::Up | Phy::Ready => 0,
            },
            0x60..=0x61 => {
                let mut s = 0u16;
                for (k, t) in self.tsd.iter().enumerate() {
                    s |= (((t >> 15) & 1) as u16) << (12 + k) | (((t >> 13) & 1) as u16) << k;
                }
                (s >> half) as u8
            }
            0x62..=0x63 => {
                // Reset and restart clear themselves; the speed bit reads 0 under
                // auto-negotiation, the duplex bit is what it settled on (console: 1100).
                let mut v = self.bmcr & !0xA300 | if self.phy_reset { 0x8000 } else { 0 };
                if self.bmcr & 0x1000 == 0 {
                    v |= self.bmcr & 0x2100;
                } else if self.phy == Phy::Ready && !self.bmsr_down {
                    v |= 0x0100;
                }
                (v >> half) as u8
            }
            0x64..=0x65 => {
                let ready = self.phy == Phy::Ready && !self.bmsr_down;
                let v = BMSR_BASE | if ready { BMSR_LINK | BMSR_AN_DONE } else { 0 };
                (v >> half) as u8
            }
            0x68..=0x69 => (if self.phy >= Phy::Page { PARTNER } else { 0 } >> half) as u8,
            0x6A..=0x6B => (if self.phy >= Phy::Page { 1u16 } else { 0 } >> half) as u8,
            _ => self.regs[r as usize],
        }
    }

    /// A write of `n` bytes (1, 2 or 4) at offset `off` from [`BASE`].
    pub fn write(&mut self, off: u32, n: u32, v: u32, now: u64) {
        match off {
            0x1400..=0x15FF => {
                for i in 0..n {
                    self.gaps_write8((off + i) & 0xFF, (v >> (8 * i)) as u8, now);
                }
            }
            0x1600..=0x16FF => {
                for i in 0..n {
                    self.pci_write8((off + i) & 0xFF, (v >> (8 * i)) as u8);
                }
            }
            0x1700..=0x17FF => self.chip_write(off & 0xFF, n, v, now),
            0x84_0000..=0x84_FFFF => {
                for i in 0..n {
                    let o = off + i;
                    let at = if o & 0x8000 != 0 { (o & 0x7FFF) + self.window } else { o & 0x7FFF };
                    self.sram[at as usize & (SRAM - 1)] = (v >> (8 * i)) as u8;
                }
            }
            _ => {}
        }
    }

    fn gaps_write8(&mut self, o: u32, b: u8, now: u64) {
        match o {
            // ID and the registers the console showed fixed.
            0x00..=0x13 | 0x30..=0x33 | 0x50..=0x53 => {}
            0x18 => {
                // The power register keeps only its low byte (console: 5A14A501 reads 1).
                let on = b & 1 != 0;
                self.gaps[0x18] = b;
                if on && !self.powered {
                    self.powered = true;
                    self.power_on();
                    self.negotiate(now, true);
                } else if !on && self.powered {
                    self.powered = false;
                    self.phy = Phy::Down;
                    self.phy_next = None;
                }
            }
            0x19..=0x1B => {}
            0x2C => self.window = (self.window & 0x7F00) | b as u32,
            0x2D => self.window = (self.window & 0xFF) | ((b as u32 & 0x7F) << 8),
            0x2E..=0x2F => {}
            _ => self.gaps[o as usize] = b,
        }
    }

    fn pci_write8(&mut self, o: u32, b: u8) {
        let p = &mut self.pci;
        match o {
            0x04 => p[4] = b & 0x57,
            0x05 => p[5] = b & 0x01,
            // Status: write 1 to clear; nothing ever latches in it here.
            0x06 | 0x07 => {}
            0x0D => p[0x0D] = b,
            // BAR1: 256 bytes of memory space.
            0x15..=0x17 => p[o as usize] = b,
            0x3C => p[0x3C] = b,
            _ => {}
        }
    }

    fn chip_write(&mut self, r: u32, n: u32, v: u32, now: u64) {
        // Byte by byte for the plain registers; the ones that act, once per access.
        let mut started = [false; 4];
        let mut capr_written = false;
        let mut i = 0;
        while i < n {
            let o = r + i;
            let b = (v >> (8 * i)) as u8;
            match o {
                0x00..=0x05 => {
                    if self.regs[reg::CR9346 as usize] & 0xC0 == 0xC0 {
                        self.regs[o as usize] = b;
                    }
                }
                0x06..=0x07 => {}
                0x10..=0x1F => {
                    let k = ((o - 0x10) / 4) as usize;
                    let sh = (o & 3) * 8;
                    // Size and early-transmit threshold are writable; a write to the
                    // descriptor hands it to the chip.
                    let keep = !(0xFFu32 << sh);
                    self.tsd[k] = (self.tsd[k] & keep) | ((b as u32) << sh & 0x003F_1FFF);
                    started[k] = true;
                }
                reg::ERSR => {}
                reg::CMD => {
                    if b & CMD_RESET != 0 {
                        self.soft_reset();
                    }
                    self.cmd = b & (CMD_RE | CMD_TE);
                    if self.cmd & CMD_TE != 0 {
                        for k in 0..4 {
                            if std::mem::take(&mut self.tx_waiting[k]) {
                                self.transmit(k, now);
                            }
                        }
                    }
                }
                0x38 => {
                    self.capr = (self.capr & 0xFF00) | (b & 0xFC) as u16;
                    capr_written = true;
                }
                0x39 => {
                    self.capr = (self.capr & 0xFF) | (b as u16) << 8;
                    capr_written = true;
                }
                0x3A..=0x3B => {}
                0x3C => self.imr = (self.imr & 0xFF00) | b as u16,
                0x3D => self.imr = (self.imr & 0xFF) | (b as u16) << 8,
                0x3E => self.isr &= !(b as u16),
                0x3F => self.isr &= !((b as u16) << 8),
                0x40..=0x43 => {
                    let sh = (o & 3) * 8;
                    // CLRABT (bit 0) is a command; the version bits are read-only.
                    let m = 0x0307_07F0u32 & (0xFF << sh);
                    self.tcr = (self.tcr & !m) | ((b as u32) << sh & m);
                }
                0x44..=0x47 => {
                    let sh = (o & 3) * 8;
                    self.rcr = (self.rcr & !(0xFF << sh)) | (b as u32) << sh;
                }
                0x48..=0x4B => self.tctr_base = now,
                0x4C..=0x4F => self.mpc = 0,
                0x51 | 0x53 | 0x58 | 0x5B | 0x5E | 0x5F => {}
                0x52 | 0x59 | 0x5A | 0xD8 => {
                    // CONFIG1, 3, 4 and 5 take writes only with the EEPROM unlocked
                    // (CONFIG4 and 5 have bits that do not need it; dcload-ip unlocks).
                    if self.regs[reg::CR9346 as usize] & 0xC0 == 0xC0 || o == 0x5A || o == 0xD8 {
                        self.regs[o as usize] = b;
                    }
                }
                0x60..=0x61 => {}
                0x62 => self.bmcr = (self.bmcr & 0xFF00) | b as u16,
                0x63 => {
                    self.bmcr = (self.bmcr & 0xFF) | (b as u16) << 8;
                    // Reset or restart auto-negotiation: the link drops, then comes back.
                    if b & 0x82 != 0 && self.powered {
                        self.negotiate(now, b & 0x80 != 0);
                    }
                }
                0x64..=0x65 | 0x68..=0x6B => {}
                _ => self.regs[o as usize] = b,
            }
            i += 1;
        }
        if capr_written {
            self.pending -= 1;
        }
        for (k, s) in started.into_iter().enumerate() {
            if s {
                self.tsd[k] &= !(TSD_OWN | TSD_TOK | 0x4000 | 0xC000_0000);
                self.tx[k] = None;
                self.transmit(k, now);
            }
        }
    }

    /// The packet memory (for tests and diagnostics).
    pub fn sram(&self) -> &[u8] {
        &self.sram
    }

    /// Whether the link is up (MSR's view: frames go and come).
    pub fn link_up(&self) -> bool {
        self.phy >= Phy::Up
    }

    /// (Re)start auto-negotiation: the link drops shortly, then comes back.
    fn negotiate(&mut self, now: u64, reset: bool) {
        self.an_start = now;
        self.bmsr_down = true;
        self.phy_reset = reset;
        self.reset_lag = reset;
        self.phy_next = Some((now + DROP, Phy::Down));
    }
}

/// A frame of `len` bytes (no FCS) on 100 Mbit/s Ethernet, in CPU cycles: 16 a byte,
/// with the padding, FCS, preamble and inter-frame gap.
fn wire_time(len: usize) -> u64 {
    (len.max(60) as u64 + 24) * 16
}

/// Ethernet's CRC-32 (reflected, polynomial EDB88320), as the FCS goes on the wire.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Loop {
        out: Arc<Mutex<Vec<Vec<u8>>>>,
        inbox: Arc<Mutex<Vec<Vec<u8>>>>,
    }
    impl Wire for Loop {
        fn send(&mut self, f: &[u8]) {
            self.out.lock().unwrap().push(f.to_vec());
        }
        fn recv(&mut self) -> Option<Vec<u8>> {
            let mut q = self.inbox.lock().unwrap();
            (!q.is_empty()).then(|| q.remove(0))
        }
    }

    const MAC: [u8; 6] = [0x00, 0xD0, 0xF1, 0x00, 0x00, 0x01];

    /// The bridge and chip set up the way dcload-ip's rtl_bb_init does, link up.
    fn ready(wire: &Loop) -> (Bba, u64) {
        let mut b = Bba::new(MAC, Some(Box::new(wire.clone())));
        let mut t = 0;
        assert_eq!(&b.read(0x1400, 4, t).to_le_bytes(), b"GAPS");
        b.write(0x1418, 4, 0x5A14_A501, t);
        assert_eq!(b.read(0x1418, 4, t), 1);
        assert_eq!(b.read(0x141C, 4, t), 0x4147_4553);
        b.write(0x1428, 4, 0x0184_0000, t);
        b.write(0x1414, 4, 1, t);
        b.write(0x1730, 4, 0x0184_0000, t);
        for k in 0..4 {
            b.write(0x1720 + 4 * k, 4, 0x0184_6000 + 0x800 * k, t);
        }
        b.write(0x1737, 1, (CMD_RE | CMD_TE) as u32, t);
        b.write(0x1744, 4, 0x4980 | 0xA, t);
        b.write(0x173E, 2, 0xFFFF, t);
        let bmcr = b.read(0x1762, 2, t);
        b.write(0x1762, 2, bmcr | 0x9200, t);
        assert_eq!(b.read(0x1764, 2, t) & 0x24, 0, "link down while negotiating");
        assert_eq!(b.read(0x1758, 1, t), 0x0C);
        b.advance(PAGE);
        assert_eq!((b.read(0x1758, 1, t), b.read(0x1768, 2, t)), (0x04, PARTNER as u32), "the partner's page");
        t += NEGOTIATION;
        b.advance(t);
        assert_eq!(b.read(0x1758, 1, t), 0, "link up in MSR");
        assert!(b.link_up());
        assert_eq!(b.read(0x1764, 2, t), 0x782D, "BMSR as on the console");
        assert_eq!(b.read(0x1762, 2, t), 0x1100, "BMCR as on the console");
        assert_eq!(b.read(0x173E, 2, t) as u16 & 0x2020, 0x2020, "Link Change and bit 13 from link up and the page");
        b.write(0x173E, 2, 0xFFFF, t);
        // A restart with the link up (no PHY reset): BMSR drops at once, the link a little
        // later (both bits), then it comes back, BMSR a little after MSR.
        b.write(0x1763, 1, 0x12, t);
        assert_eq!(b.read(0x1764, 2, t) & 0x24, 0);
        assert!(b.link_up());
        b.advance(t + DROP);
        assert_eq!((b.read(0x173E, 2, t) as u16, b.link_up()), (0x2020, false));
        b.write(0x173E, 2, 0xFFFF, t);
        b.advance(t + NEGOTIATION);
        assert_eq!(b.read(0x1764, 2, t) & 0x24, 0, "not yet in BMSR");
        t += NEGOTIATION + BMSR_LAG;
        b.advance(t);
        assert_eq!(b.read(0x1764, 2, t) & 0x24, 0x24);
        assert_eq!(b.read(0x173E, 2, t) as u16 & 0x2020, 0x2020);
        b.write(0x173E, 2, 0xFFFF, t);
        (b, t)
    }

    #[test]
    fn frames_arrive_alike_however_often_the_chip_is_told_the_time() {
        // Three frames waiting on the wire: told the time every 977 cycles or about once a
        // millisecond (POLL), the chip takes them in at the same times.
        let (wa, wb) = (Loop::default(), Loop::default());
        let ((mut a, t0), (mut b, _)) = (ready(&wa), ready(&wb));
        for k in 0..3u8 {
            let mut f = vec![0xFF; 6];
            f.extend_from_slice(&[2, 0, 0, 0, 0, k, 0x08, 0x06]);
            f.resize(42 + 20 * k as usize, k);
            wa.inbox.lock().unwrap().push(f.clone());
            wb.inbox.lock().unwrap().push(f);
        }
        let mut t = t0;
        for c in 1..=4 {
            let at = t0 + c * (POLL + 3);
            while t + 977 < at {
                t += 977;
                b.advance(t);
            }
            a.advance(at);
            b.advance(at);
            let state = |x: &mut Bba| (x.read(0x173A, 2, at), x.read(0x173E, 2, at), x.read(0x1737, 1, at));
            assert_eq!(state(&mut a), state(&mut b), "checkpoint {c}");
        }
        assert_eq!(a.read(0x173A, 2, t), 68 + 72 + 92, "all three in the ring");
    }

    #[test]
    fn identifies_as_the_console_did() {
        let b = &mut Bba::new(MAC, None);
        assert_eq!(b.read(0x1600, 4, 0), 0x1234_11DB);
        assert_eq!(b.read(0x1608, 4, 0), 0x0200_0010);
        b.write(0x1418, 4, 0x5A14_A501, 0);
        assert_eq!(b.read(0x1740, 4, 0), 0x7400_0000);
        b.write(0x1740, 4, 0x0300_0100, 0);
        assert_eq!(b.read(0x1740, 4, 0), 0x7700_0100);
        assert_eq!(b.read(0x1700, 4, 0), 0x00F1_D000);
        assert_eq!(b.read(0x1737, 1, 0), 1, "receive ring empty");
        // Unplugged: the link never comes up.
        b.write(0x1763, 1, 0x92, 0);
        b.advance(NEGOTIATION * 2);
        assert!(!b.link_up());
        assert_eq!(b.read(0x1758, 1, 0), 0x0C, "no partner: MSR as before the page");
    }

    #[test]
    fn receives_into_the_ring_and_transmits_from_the_buffers() {
        let w = Loop::default();
        let (mut b, mut t) = ready(&w);
        // A broadcast frame (ARP-sized, 42 bytes: padded to 60 plus the FCS).
        let mut f = vec![0xFF; 6];
        f.extend_from_slice(&[2, 0, 0, 0, 0, 1, 0x08, 0x06]);
        f.resize(42, 0x5A);
        w.inbox.lock().unwrap().push(f.clone());
        t += POLL;
        b.advance(t);
        assert_eq!(b.read(0x1737, 1, t) & 1, 0, "not empty");
        assert_eq!(b.read(0x173E, 2, t) as u16 & int::ROK, int::ROK);
        let head = b.read(0x84_0000, 4, t);
        assert_eq!(head, 64 << 16 | 0x2001);
        assert_eq!(&b.sram()[4..46], &f[..]);
        assert_eq!(b.read(0x173A, 2, t), 68);
        // The driver consumes it as dcload-ip does.
        b.write(0x1738, 2, 68 - 16, t);
        assert_eq!(b.read(0x1737, 1, t) & 1, 1);
        // A frame for someone else is dropped (no promiscuous mode).
        let mut other = vec![2, 0, 0, 0, 0, 9];
        other.resize(60, 0);
        b.receive(&other);
        assert_eq!(b.read(0x173A, 2, t), 68);
        // Transmit 60 bytes from descriptor 0 through the window.
        b.write(0x142C, 4, 0x8184_6000, t);
        for i in 0..15 {
            b.write(0x84_8000 + 4 * i, 4, 0x0101_0101 * i, t);
        }
        b.write(0x1710, 4, 60 | 0x2_0000, t);
        assert_eq!(b.read(0x1710, 4, t) & (TSD_OWN | TSD_TOK), 0);
        while let Some(e) = b.next_event().filter(|&e| e < t + 100_000) {
            t = e;
            b.advance(t);
        }
        assert_eq!(b.read(0x1710, 4, t), 0x0002_A03C, "TSD as on the console");
        assert_eq!(b.read(0x1760, 2, t) & 0x1001, 0x1001);
        let out = w.out.lock().unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][4..8], [1, 1, 1, 1]);
    }

    /// dcload-ip's way round the end of the ring: it writes `CAPR = 0x7FF0` after a frame
    /// that runs past the end, and must then see the ring empty until the next frame,
    /// which goes where the last one's tail ended.
    #[test]
    fn ring_end_as_dcload_ip_goes_round_it() {
        let w = Loop::default();
        let (mut b, t) = ready(&w);
        let mut cur = 0usize;
        let mut f = vec![0xFF; 6];
        f.extend_from_slice(&[2, 0, 0, 0, 0, 1, 0x08, 0x00]);
        f.resize(54, 0x11);
        let mut crossed = false;
        while !crossed {
            b.receive(&f);
            assert_eq!(b.read(0x1737, 1, t) & 1, 0, "a frame waiting");
            let head = b.read(0x84_0000 + cur as u32, 4, t);
            assert_eq!(head & 1, 1, "header at {cur}");
            cur = (cur + (head >> 16) as usize + 4 + 3) & !3;
            if cur >= 16384 {
                cur %= 16384;
                b.write(0x1738, 2, 0x7FF0, t);
                crossed = true;
            } else {
                b.write(0x1738, 2, cur as u32 - 16, t);
            }
            assert_eq!(b.read(0x1737, 1, t) & 1, 1, "empty again");
        }
        assert_ne!(cur, 0, "this frame size leaves a tail past the end");
        b.receive(&f);
        assert_eq!(b.read(0x84_0000 + cur as u32, 4, t), 64 << 16 | 0x2001, "next frame at the tail's end");
        assert_eq!(b.read(0x173A, 2, t) as usize % 16384, (cur + 68 + 3) & !3);
    }

    /// dcload-ip's main loop on a link change (rtl_bb_loop): restart with the PHY reset,
    /// wait for BMSR's link, then for the Link Change still to come, clear it. The link
    /// must then stay up, with no Link Change left to start it all again.
    #[test]
    fn dcload_ip_link_change_settles() {
        let w = Loop::default();
        let (mut b, mut t) = ready(&w);
        b.write(0x1762, 2, 0x9200, t);
        assert_eq!(b.read(0x1762, 2, t), 0x9000, "the reset bit reads back, as on the console");
        let step = |b: &mut Bba, t: &mut u64| {
            *t += 200;
            b.advance(*t);
        };
        while b.read(0x1764, 2, t) & 0x20 == 0 {
            step(&mut b, &mut t);
        }
        while b.read(0x173E, 2, t) & 0x20 == 0 {
            step(&mut b, &mut t);
        }
        b.write(0x173E, 2, 0x20, t);
        assert!(b.link_up());
        b.advance(t + 10 * NEGOTIATION);
        assert_eq!(b.read(0x173E, 2, t) & 0x20, 0, "no Link Change after it settled");
        assert_eq!(b.read(0x1762, 2, t), 0x1100);
    }

    #[test]
    fn crc_matches_ethernet() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
