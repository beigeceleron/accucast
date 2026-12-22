//! When the RTL8139C ([`crate::bba`]) copies frames to and from the Broadband Adapter's packet
//! memory: one PCI bus, which its transmitter and its receiver share burst by burst.
//!
//! Fitted to `hil/tests/bba_time` (one frame at a time, and loopback) and checked against
//! `hil/tests/bba_wire` (frames arriving from the network while one is sent). With the bus
//! to itself each side is within a few tens of cycles of the console. Sharing it, they
//! take turns; a frame on the wire that runs dry (its next word is not there in time) is given
//! up and started again [`RETRY`] cycles later, with what is in the FIFO by then, until it
//! gets through. That rule is the best of a dozen tried on the loopback frames (mean error 7%
//! of a frame's time); on the network's, which it was not fitted to, the time to send one is
//! 13% off in the mean and 25% at worst (KOS's settings), where it was 27% with no sharing.

//!
//! The packet memory serves the console's side too: each use of it holds up the burst under way
//! by as much ([`Use`]; the `N` lines: a frame's copy with the CPU or G2 DMA at the memory all
//! the while, within 7% of its time; a lone read costs the chip two or three times this). The `U` lines, a
//! frame sent while the next is copied in, were not fitted: whether it runs dry is right in 156
//! of 168, the time 13% off in the mean and 1% for dcload-ip's way.

use std::collections::VecDeque;

/// From a descriptor's write reaching the chip to its first burst; from a frame's last byte
/// on the wire to TOK at Holly.
const TX_START: u64 = 60;
const TX_DONE: u64 = 114;
/// After the last burst of a received frame the bus is taken for its header and `CBR`; then
/// so long to ROK at Holly.
const RX_HEADER: u64 = 112;
const RX_DONE: u64 = 160;
/// From a frame's running dry to its next start.
const RETRY: u64 = 800;
/// A read burst's first word is in the FIFO this long after its start.
const FIRST_WORD: u64 = 96;

/// `n` bytes at 100 Mbit/s, in CPU cycles: 80 ns each, by the network chip's own crystal (the
/// CPU runs at 199.5 MHz: 15.96 cycles).
pub fn on_wire(n: usize) -> u64 {
    n as u64 * 1596 / 100
}

/// How long the chip takes to read one burst of `n` bytes: six PCI clocks (8 CPU cycles) a
/// word, and six more.
pub fn read_time(n: usize) -> u64 {
    48 * n.div_ceil(4) as u64 + 48
}

/// How long it takes to write one: four clocks a word and about five.
pub fn write_time(n: usize) -> u64 {
    32 * n.div_ceil(4) as u64 + 43
}

/// The console's use of the packet memory, or of the chip's registers.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Use {
    Read(usize),
    Write(usize),
    Register,
}

impl Use {
    /// The cycles the chip loses by it (32 bytes: a cache line or a store queue).
    fn cost(self) -> u64 {
        match self {
            Use::Read(32) => 168,
            Use::Read(4) => 62,
            Use::Read(_) => 33,
            Use::Write(32) => 148,
            Use::Write(4) => 50,
            Use::Write(_) => 27,
            Use::Register => 13,
        }
    }
}

/// What TCR and RCR allow.
#[derive(Clone, Copy)]
pub struct Limits {
    pub tx_burst: usize,
    pub rx_burst: usize,
    /// Bytes of a frame in the FIFO before its copy starts, and each time it goes on; the
    /// whole frame without one.
    pub rx_threshold: Option<usize>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Event {
    /// Descriptor `k`'s frame is all in the chip (OWN).
    Read(usize),
    /// It starts on the wire.
    Started(usize),
    /// It ran dry there after so many bytes.
    Underrun(usize, usize),
    /// It is sent (TOK).
    Sent(usize),
    /// So many more bytes of the frame arriving are in the ring.
    Copied(usize),
    /// The same, and the ring has no room for more.
    Full(usize),
    /// The frame is in the ring (ROK).
    Received,
    /// It was cut off: nothing of it is kept.
    Bad,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct Tx {
    k: usize,
    size: usize,
    threshold: usize,
    ready: u64,
    read: usize,
    start: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct Rx {
    start: u64,
    len: usize,
    copied: usize,
    /// The descriptor it comes from, in loopback.
    from: Option<usize>,
    bad: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct Pci {
    /// The bus is free from here, and who had it last.
    free: u64,
    received_last: bool,
    /// The wire is free for the next frame from here.
    wire: u64,
    tx: VecDeque<Tx>,
    rx: VecDeque<Rx>,
    /// Bytes the ring has room for behind those already on their way.
    room: usize,
    /// Bytes of the burst on its way to the ring.
    coming: usize,
    /// The ring was full: nothing is copied until [`Pci::go_on`].
    stalled: bool,
    /// The descriptor whose frame starts on the wire as soon as enough of it is read (and not
    /// when the wire is free).
    awaited: Option<usize>,
    /// G2 DMA has the packet memory until this cycle, and how much longer bursts take
    /// meanwhile, in percent.
    dma: (u64, u64),
    /// What is to come of the bursts already begun, by time.
    events: VecDeque<(u64, Event)>,
}

impl Pci {
    pub fn stalled(&self) -> bool {
        self.stalled
    }

    /// The ring has `room` bytes from where the last event left it.
    pub fn set_room(&mut self, room: usize) {
        self.room = room.saturating_sub(self.coming);
    }

    /// The overflow was acknowledged at cycle `now`.
    pub fn go_on(&mut self, now: u64) {
        self.stalled = false;
        self.free = self.free.max(now);
    }

    /// Send `size` bytes from descriptor `k`, handed over at `now`.
    pub fn transmit(&mut self, k: usize, size: usize, threshold: usize, now: u64) {
        self.tx.retain(|t| t.k != k);
        self.tx.push_back(Tx { k, size, threshold, ready: now + TX_START, read: 0, start: None });
    }

    /// A frame of `len` bytes (with its FCS) is in the FIFO from `start` on, byte by byte.
    pub fn arrive(&mut self, start: u64, len: usize, from: Option<usize>) {
        self.rx.push_back(Rx { start, len, copied: 0, from, bad: false });
    }

    /// Forget how long the bus is taken (for tests: frames that arrive all at once).
    pub fn idle(&mut self) {
        self.free = 0;
    }

    /// The console uses the packet memory at `now`: a burst under way takes longer (whether
    /// there was one).
    pub fn used(&mut self, now: u64, by: Use) -> bool {
        if self.free <= now {
            return false;
        }
        let cost = by.cost();
        self.free += cost;
        let awaited = self.awaited.filter(|&k| self.events.iter().any(|e| e.1 == Event::Started(k)));
        for e in self.events.iter_mut().filter(|e| e.0 > now) {
            e.0 += match e.1 {
                Event::Read(_) | Event::Copied(_) | Event::Received | Event::Bad => cost,
                Event::Started(k) | Event::Sent(k) if awaited == Some(k) => cost,
                _ => 0,
            };
        }
        if let Some(k) = awaited {
            self.wire += cost;
            if let Some(t) = self.tx.iter_mut().find(|t| t.k == k) {
                t.start = t.start.map(|s| s + cost);
            }
        }
        self.events.make_contiguous().sort_by_key(|e| e.0);
        true
    }

    /// G2 DMA has the packet memory until `until`, reading it (`from`) or writing.
    pub fn dma(&mut self, until: u64, from: bool) {
        self.dma = (until, if from { 180 } else { 140 });
    }

    /// When a burst begun at `at` that takes `time` with the memory to itself is over.
    fn over(&self, at: u64, time: u64) -> u64 {
        let (until, slower) = self.dma;
        if until <= at {
            return at + time;
        }
        let meanwhile = (until - at) * 100 / slower;
        if meanwhile >= time { at + time * slower / 100 } else { until + time - meanwhile }
    }

    fn push(&mut self, at: u64, e: Event) {
        let i = self.events.iter().rposition(|x| x.0 <= at).map_or(0, |i| i + 1);
        self.events.insert(i, (at, e));
    }

    /// When the frame arriving has enough for its next burst, and what is enough.
    fn rx_ready(&self, l: &Limits) -> Option<(u64, usize)> {
        let f = self.rx.front().filter(|_| !self.stalled)?;
        let left = f.len - f.copied;
        let need = l.rx_threshold.map_or(left, |t| t.min(left));
        Some((f.start + on_wire(8 + f.copied + need), need))
    }

    /// The next thing to happen, if by cycle `until`.
    pub fn next(&mut self, l: &Limits, until: u64) -> Option<(u64, Event)> {
        loop {
            let tx = self.tx.front().map(|t| t.ready);
            let rx = self.rx_ready(l);
            let ready = tx.into_iter().chain(rx.map(|r| r.0)).min();
            let grant = ready.map(|r| r.max(self.free));
            let first = self.events.front().map(|e| e.0);
            if first.is_some_and(|f| grant.is_none_or(|g| f <= g)) {
                let e = if first? <= until { self.events.pop_front() } else { None };
                if let Some((_, Event::Copied(_))) = e {
                    self.coming = 0;
                }
                return e;
            }
            let at = grant.filter(|&g| g <= until)?;
            let receive = match (tx.is_some_and(|t| t <= at), rx.is_some_and(|r| r.0 <= at)) {
                (true, true) => !self.received_last,
                (_, r) => r,
            };
            self.received_last = receive;
            if receive { self.write_burst(l, at, rx?.1) } else { self.read_burst(l, at) }
        }
    }

    /// A burst of the frame to send, from cycle `at`.
    fn read_burst(&mut self, l: &Limits, at: u64) {
        let mut t = self.tx.pop_front().unwrap();
        if let Some(start) = t.start {
            let dry = start + on_wire(8 + t.read);
            if dry < at + FIRST_WORD {
                self.push(at, Event::Underrun(t.k, t.read));
                self.cut(t.k, t.read, at);
                t.start = Some(dry + RETRY);
                self.awaited = None;
                self.push(dry + RETRY, Event::Started(t.k));
            }
        }
        let n = l.tx_burst.min(t.size - t.read);
        let end = self.over(at, read_time(n));
        let enough = t.threshold.min(t.size);
        if t.start.is_none() && t.read + n >= enough {
            // The wire has its first bytes while the burst goes on.
            let read = self.over(at, read_time(enough - t.read));
            let start = self.wire.max(read);
            self.awaited = (read > self.wire).then_some(t.k);
            t.start = Some(start);
            self.push(start, Event::Started(t.k));
        }
        t.read += n;
        self.free = end;
        if t.read < t.size {
            self.tx.push_front(t);
            return;
        }
        self.push(end, Event::Read(t.k));
        let over = t.start.unwrap_or(end) + on_wire(t.size + 12);
        self.push(over + TX_DONE, Event::Sent(t.k));
        self.wire = over + on_wire(12);
    }

    /// The frame looped back from descriptor `k` ends after `sent` bytes.
    fn cut(&mut self, k: usize, sent: usize, at: u64) {
        if let Some(f) = self.rx.iter_mut().rfind(|f| f.from == Some(k)) {
            f.len = if self.stalled { f.copied } else { sent.clamp(f.copied, f.len) };
            f.bad = true;
        }
        self.close(at);
    }

    /// If the frame arriving is all copied, it is over.
    fn close(&mut self, at: u64) {
        let Some(f) = self.rx.pop_front_if(|f| f.copied == f.len) else { return };
        if f.bad {
            // Its place in the ring is free again, if that was full.
            self.stalled = false;
            self.push(self.free.max(at), Event::Bad);
        } else {
            self.free += RX_HEADER;
            // The next frame's header is at the next word.
            self.room = self.room.saturating_sub((4 + f.len).next_multiple_of(4) - (4 + f.len));
            self.push(self.free + RX_DONE, Event::Received);
        }
    }

    /// A burst of the frame arriving, from cycle `at`, when `need` bytes of it wait at least.
    fn write_burst(&mut self, l: &Limits, at: u64, need: usize) {
        let f = &mut self.rx[0];
        let left = f.len - f.copied;
        let there = ((at - f.start) * 100 / 1596).saturating_sub(8) as usize;
        let n = there.saturating_sub(f.copied).clamp(need, left).min(l.rx_burst);
        // Whole words, but for the frame's end.
        let n = if n < left { n & !3 } else { n };
        // (The header's word goes in front.)
        let head = if f.copied == 0 { 4 } else { 0 };
        let room = self.room.saturating_sub(head);
        if n > room && f.bad {
            // Cut off already: what is left of it is not worth the wait.
            f.len = f.copied;
            self.close(at);
            return;
        }
        if n > room {
            f.copied += room;
            self.room = 0;
            self.stalled = true;
            self.push(at, Event::Full(room));
            return;
        }
        f.copied += n;
        self.room -= n + head;
        self.coming = n + head;
        self.free = self.over(at, write_time(n));
        self.push(self.free, Event::Copied(n));
        self.close(at);
    }

    /// Whether the chip has more to send or to receive, or a burst under way, at `now`: how
    /// long its bursts are.
    pub fn busy(&self, l: &Limits, now: u64) -> Option<u64> {
        if self.tx.front().is_some_and(|t| t.ready <= now) {
            Some(read_time(l.tx_burst))
        } else if self.free > now || self.rx_ready(l).is_some_and(|r| r.0 <= now) {
            Some(write_time(l.rx_burst.min(64)))
        } else {
            None
        }
    }
}
