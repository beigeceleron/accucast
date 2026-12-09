//! The AICA sound chip, run on the SH-4's thread or on a host thread of its own
//! ([`Aica::new`]): either way the SH-4's side talks to it by the messages below.
//!
//! The chip's state ([`Chip`]: sound RAM, the register block, and in time the sound CPU,
//! the slots, the DSP and the mixer) belongs to the `aica` thread. The SH-4's side holds
//! an [`Aica`], which talks to that thread with messages, each stamped with the CPU cycle
//! it happens at:
//!
//! - A write (registers or sound RAM, any width, or a block from a DMA or a store-queue
//!   burst) is sent and not waited for.
//! - A read is sent and waited for: the thread brings the chip to the read's cycle,
//!   having applied every earlier message, and answers.
//! - [`Aica::time`] tells the thread how far the CPU has got with nothing to send.
//!
//! The CPU's clock only goes forward and messages go in the order they were sent, so the
//! thread may run the chip up to the cycle of the last message it has, and no further: it
//! trails the CPU and never has to take anything back. What the chip does depends only on
//! the messages and their cycles, never on how the two threads were scheduled, so a run
//! is the same, cycle for cycle, as one on a single thread.
//!
//! The other direction, the chip's interrupt line to Holly (`ISTEXT` bit 1), goes through
//! [`Shared`]: after each message the thread publishes how far the chip has got, the line's
//! changes with their cycles, and how long the line cannot change without something more
//! from the CPU. The line shows in `ISTEXT` [`LINE_DELAY`] cycles after it changes in the
//! chip, so the CPU side applies a change then, and where it must know the line (it reads
//! `ISTEXT`, or could take the interrupt) it waits for the thread to reach its cycle
//! ([`Aica::sync`]): that keeps a run the same as on one thread.
//!
//! A write takes effect at the cycle the AICA takes it from the G2 bus, and a read sees
//! the chip as it is when the read gets there: [`bus`] (on the SH-4's side) works both out.

pub mod arm7;
pub mod bus;
mod chip;
pub mod dsp;
pub mod slot;

pub use chip::{ARM_PER_SAMPLE, Chip, RAM_SIZE, REG_SIZE, ReadWait, SAMPLE_Q32, Space, arm_time, pending, sample_start};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// SH-4 cycles from a change of the chip's interrupt line (MCIPD & MCIEB) to `ISTEXT`
/// showing it (`hil/tests/aica_line`: an MCIRE write cleared bit 1 207 cycles after it was
/// issued, 136 of them the write's way to the chip; `aica_bus`: about 210 for MCIEB).
pub const LINE_DELAY: u64 = 71;

/// [`Aica::save_state`]'s contents.
#[derive(serde::Serialize, serde::Deserialize)]
struct AicaState {
    sent: u64,
    reached: u64,
    bound: u64,
    log: Vec<(u64, bool)>,
    chip: Vec<u8>,
}

/// What the `aica` thread publishes for the CPU's side.
#[derive(Default)]
pub struct Shared {
    /// The cycle the chip has been brought to (all the line's changes up to it are in
    /// `log`).
    reached: AtomicU64,
    /// The first cycle after `reached` at which the line could change with nothing more
    /// from the CPU ([`Chip::line_bound`]).
    bound: AtomicU64,
    /// The line's changes not yet taken: (cycle, level).
    log: Mutex<std::collections::VecDeque<(u64, bool)>>,
    /// Messages the thread has applied, and the host time that took ([`HostTime`]).
    msgs: AtomicU64,
    busy_ns: AtomicU64,
}

/// Host time spent on the chip, for measuring the emulator (no part of the machine): the
/// CPU's side waiting in [`Aica::sync`] (how many calls, how many had to wait) and for
/// replies to reads; the thread's messages and the time it worked on them.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostTime {
    pub syncs: u64,
    pub sync_waits: u64,
    pub sync_ns: u64,
    pub replies: u64,
    pub reply_ns: u64,
    pub msgs: u64,
    pub busy_ns: u64,
}

enum Msg {
    /// The CPU has reached this cycle.
    Time(u64),
    Write { t: u64, space: Space, off: u32, size: u8, v: u32 },
    /// Bytes into sound RAM from `off` (wrapping at its size).
    Block { t: u64, off: u32, data: Box<[u8]> },
    /// A read; unless `force`d, one the chip cannot serve yet (its own DMA runs) is
    /// answered with when it would be.
    Read { t: u64, space: Space, off: u32, size: u8, force: bool },
    ReadBlock { t: u64, off: u32, len: u32 },
    /// Run a function on the chip as it is now (tests, diagnostics); answered with `Done`.
    Inspect(Box<dyn FnOnce(&mut Chip) + Send>),
    Quit,
}

enum Reply {
    Word(u32),
    /// When a read would be served.
    Wait(ReadWait),
    /// A read that is never served ([`Chip::read_starved`]).
    Never,
    Block(Vec<u8>),
    Done,
}

/// What a read gets: its value now, or when it would be served ([`Chip::read_wait`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadResult {
    Now(u32),
    Wait(ReadWait),
    /// Never served: the console locks up ([`Chip::read_starved`]).
    Never,
}

/// The SH-4 side's handle on the chip and its thread, or on the chip itself when it runs
/// on the caller's thread ([`Aica::inline`]).
pub struct Aica {
    tx: Sender<Msg>,
    rx: Receiver<Reply>,
    thread: Option<JoinHandle<()>>,
    /// The chip run on this thread: each message applied as it is sent, its reply kept
    /// for [`Aica::wait`].
    local: Option<(Box<Server>, Option<Reply>)>,
    /// The cycle of the last message sent (they go in time order).
    sent: u64,
    shared: Arc<Shared>,
    host: HostTime,
}

impl Default for Aica {
    fn default() -> Self {
        Self::new()
    }
}

impl Aica {
    /// The chip at power-on, run on the caller's thread ([`Aica::inline`]); with
    /// `ACCUCAST_AICA=thread`, on its own ([`Aica::threaded`]). The two compute the same.
    /// Inline is the faster: the chip's work is a few percent of the machine's, less than
    /// the handoffs cost a game that has the SH-4 wait for it every [`LINE_DELAY`] cycles
    /// (Soul Calibur at boot and as it loads: 200 ms stalls on a thread, none inline; its
    /// first 180 s take the same host time either way).
    pub fn new() -> Self {
        if std::env::var_os("ACCUCAST_AICA").is_some_and(|v| v == "thread") { Self::threaded() } else { Self::inline() }
    }

    /// The chip at power-on, run on the caller's thread: the same messages in the same
    /// order, so the same chip cycle for cycle, with no thread to hand each one to or to
    /// wait for. (A game that has the chip's interrupt enabled while its sound CPU runs
    /// makes the SH-4 wait for the chip every [`LINE_DELAY`] cycles: on a thread, a
    /// handoff each time.)
    pub fn inline() -> Self {
        let (tx, _) = channel::<Msg>();
        let (_, rx) = channel::<Reply>();
        let shared = Arc::new(Shared::default());
        let server = Box::new(Server::new(shared.clone()));
        Aica { tx, rx, thread: None, local: Some((server, None)), sent: 0, shared, host: HostTime::default() }
    }

    /// The chip at power-on, its thread started.
    pub fn threaded() -> Self {
        let (tx, msgs) = channel::<Msg>();
        let (replies, rx) = channel::<Reply>();
        let shared = Arc::new(Shared::default());
        let theirs = shared.clone();
        let thread = std::thread::Builder::new()
            .name("aica".into())
            .spawn(move || serve(msgs, replies, theirs))
            .expect("start the AICA thread");
        Aica { tx, rx, thread: Some(thread), local: None, sent: 0, shared, host: HostTime::default() }
    }

    fn send(&mut self, m: Msg, t: u64) {
        // Messages go in time order: one stamped earlier than the last is taken as at the
        // last (the bus can report a cycle a little before an access already sent).
        self.sent = self.sent.max(t);
        if let Some((server, reply)) = &mut self.local {
            *reply = server.apply(m);
            return;
        }
        if self.tx.send(m).is_err() {
            self.dead();
        }
    }

    fn wait(&mut self) -> Reply {
        if let Some((_, reply)) = &mut self.local {
            return reply.take().expect("a message that is answered was applied");
        }
        let t0 = std::time::Instant::now();
        let r = self.rx.recv();
        self.host.replies += 1;
        self.host.reply_ns += t0.elapsed().as_nanos() as u64;
        match r {
            Ok(r) => r,
            Err(_) => self.dead(),
        }
    }

    /// The host time spent on the chip so far ([`HostTime`]).
    pub fn host_time(&self) -> HostTime {
        HostTime { msgs: self.shared.msgs.load(Ordering::Relaxed), busy_ns: self.shared.busy_ns.load(Ordering::Relaxed), ..self.host }
    }

    /// The thread has gone: it panicked, and that panic is the error to see.
    fn dead(&mut self) -> ! {
        if let Some(h) = self.thread.take()
            && let Err(e) = h.join()
        {
            std::panic::resume_unwind(e);
        }
        panic!("the AICA thread has stopped");
    }

    /// The CPU has reached cycle `t`: the chip may run that far.
    pub fn time(&mut self, t: u64) {
        if t > self.sent {
            self.send(Msg::Time(t), t);
        }
    }

    /// The cycle of the last message sent.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Wait for the thread to bring the chip to cycle `t` (the CPU has reached it and sent
    /// everything before it): the line's changes up to `t` are then in the log.
    pub fn sync(&mut self, t: u64) {
        self.time(t);
        self.host.syncs += 1;
        if self.shared.reached.load(Ordering::Acquire) >= t {
            return;
        }
        let t0 = std::time::Instant::now();
        self.host.sync_waits += 1;
        let mut spins = 0u32;
        while self.shared.reached.load(Ordering::Acquire) < t {
            if self.thread.as_ref().is_some_and(|h| h.is_finished()) {
                self.dead();
            }
            spins += 1;
            if spins < 1 << 10 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
        self.host.sync_ns += t0.elapsed().as_nanos() as u64;
    }

    /// The cycle the chip has reached, as far as the CPU's side knows.
    pub fn reached(&self) -> u64 {
        self.shared.reached.load(Ordering::Acquire)
    }

    /// The first cycle after [`Aica::reached`] at which the line could change unasked.
    pub fn line_bound(&self) -> u64 {
        self.shared.bound.load(Ordering::Acquire)
    }

    /// The line's changes logged at cycles up to `t`, oldest first, taken from the log.
    pub fn take_line_changes(&mut self, t: u64) -> Vec<(u64, bool)> {
        let mut log = self.shared.log.lock().unwrap();
        let n = log.iter().take_while(|c| c.0 <= t).count();
        log.drain(..n).collect()
    }

    /// The cycle of the first change still in the log.
    pub fn next_line_change(&self) -> Option<u64> {
        self.shared.log.lock().unwrap().front().map(|c| c.0)
    }

    /// A write of `size` bytes (1, 2 or 4) at cycle `t`.
    pub fn write(&mut self, t: u64, space: Space, off: u32, size: u8, v: u32) {
        self.send(Msg::Write { t, space, off, size, v }, t);
    }

    /// Bytes into sound RAM from `off` at cycle `t`.
    pub fn write_block(&mut self, t: u64, off: u32, data: &[u8]) {
        self.send(Msg::Block { t, off, data: data.into() }, t);
    }

    /// A read of `size` bytes at cycle `t`, as the chip has it then, served whatever the
    /// chip is doing.
    pub fn read(&mut self, t: u64, space: Space, off: u32, size: u8) -> u32 {
        self.send(Msg::Read { t, space, off, size, force: true }, t);
        match self.wait() {
            Reply::Word(v) => v,
            _ => unreachable!("a forced read is answered with a word"),
        }
    }

    /// A read of `size` bytes at cycle `t`: the value, or when the chip would serve it.
    pub fn read_or_wait(&mut self, t: u64, space: Space, off: u32, size: u8) -> ReadResult {
        self.send(Msg::Read { t, space, off, size, force: false }, t);
        match self.wait() {
            Reply::Word(v) => ReadResult::Now(v),
            Reply::Wait(w) => ReadResult::Wait(w),
            Reply::Never => ReadResult::Never,
            _ => unreachable!("a read is answered with a word or a wait"),
        }
    }

    /// `len` bytes of sound RAM from `off` at cycle `t`.
    pub fn read_block(&mut self, t: u64, off: u32, len: u32) -> Vec<u8> {
        self.send(Msg::ReadBlock { t, off, len }, t);
        match self.wait() {
            Reply::Block(b) => b,
            _ => unreachable!("a block read is answered with bytes"),
        }
    }

    /// Start keeping the DAC's samples ([`Chip::mix`]), from the chip's next sample.
    pub fn record_audio(&mut self) {
        self.inspect(|c| c.audio = Some(Vec::new()));
    }

    /// The DAC's samples kept so far, the chip brought to CPU cycle `t` first (the
    /// machine's time: nothing will be sent before it).
    pub fn take_audio(&mut self, t: u64) -> Vec<[i16; 2]> {
        self.inspect(move |c| {
            c.run_until(t);
            c.audio.as_mut().map(std::mem::take).unwrap_or_default()
        })
    }

    /// The chip and what the CPU's side knows of it, for a save state ([`crate::state`]):
    /// every message sent so far applied first.
    pub fn save_state(&mut self) -> Vec<u8> {
        let chip = self.inspect(|c| crate::state::to_bytes(&*c).expect("the chip's state"));
        let log: Vec<(u64, bool)> = self.shared.log.lock().unwrap().iter().copied().collect();
        let s = AicaState { sent: self.sent, reached: self.reached(), bound: self.line_bound(), log, chip };
        crate::state::to_bytes(&s).expect("the AICA's state")
    }

    /// Take back what [`Aica::save_state`] gave. Samples being recorded stay where they
    /// are (the recording is the run's, not the console's).
    pub fn load_state(&mut self, b: &[u8]) -> Result<(), crate::state::Error> {
        let s: AicaState = crate::state::from_bytes(b)?;
        let chip: Chip = crate::state::from_bytes(&s.chip)?;
        self.inspect(move |c| {
            let audio = c.audio.take();
            *c = chip;
            c.audio = audio;
        });
        self.sent = s.sent;
        self.shared.reached.store(s.reached, Ordering::Release);
        self.shared.bound.store(s.bound, Ordering::Release);
        *self.shared.log.lock().unwrap() = s.log.into();
        Ok(())
    }

    /// Run `f` on the chip once every message sent so far has been applied, and return
    /// what it returns (tests and diagnostics: not part of any machine's behaviour).
    pub fn inspect<R: Send + 'static>(&mut self, f: impl FnOnce(&mut Chip) -> R + Send + 'static) -> R {
        let (rtx, rrx) = channel();
        let t = self.sent;
        self.send(
            Msg::Inspect(Box::new(move |c| {
                let _ = rtx.send(f(c));
            })),
            t,
        );
        match self.wait() {
            Reply::Done => {}
            _ => unreachable!("an inspection is answered with Done"),
        }
        rrx.recv().expect("the inspection's result")
    }
}

impl Drop for Aica {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
        if let Some(h) = self.thread.take() {
            // A panic on the thread was already reported where it happened.
            let _ = h.join();
        }
    }
}

/// The chip and what it publishes for the CPU's side: each message applied in order, the
/// chip brought to its cycle first. On the `aica` thread ([`serve`]) or the caller's
/// ([`Aica::inline`]).
struct Server {
    chip: Chip,
    shared: Arc<Shared>,
}

impl Server {
    fn new(shared: Arc<Shared>) -> Self {
        Server { chip: Chip::new(), shared }
    }

    /// Apply `m`: its reply, if it has one (`None` for [`Msg::Quit`] too).
    fn apply(&mut self, m: Msg) -> Option<Reply> {
        let chip = &mut self.chip;
        let t0 = std::time::Instant::now();
        let reply = match m {
            Msg::Time(t) => {
                chip.run_until(t);
                None
            }
            Msg::Write { t, space, off, size, v } => {
                chip.run_until(t);
                chip.write(space, off, size, v);
                None
            }
            Msg::Block { t, off, data } => {
                chip.run_until(t);
                chip.write_ram(off, &data);
                None
            }
            Msg::Read { t, space, off, size, force } => {
                chip.run_until(t);
                if !force && chip.read_starved(space) {
                    Some(Reply::Never)
                } else {
                    match chip.read_wait(space, size) {
                        Some(w) if !force => Some(Reply::Wait(w)),
                        _ => Some(Reply::Word(chip.read(space, off, size))),
                    }
                }
            }
            Msg::ReadBlock { t, off, len } => {
                chip.run_until(t);
                Some(Reply::Block(chip.read_ram(off, len)))
            }
            Msg::Inspect(f) => {
                f(chip);
                Some(Reply::Done)
            }
            Msg::Quit => return None,
        };
        let changes = chip.take_line_changes();
        if !changes.is_empty() {
            self.shared.log.lock().unwrap().extend(changes);
        }
        self.shared.bound.store(chip.line_bound(), Ordering::Release);
        self.shared.reached.store(chip.now(), Ordering::Release);
        self.shared.msgs.fetch_add(1, Ordering::Relaxed);
        self.shared.busy_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        reply
    }
}

/// The `aica` thread: applies messages in order, answering those that are answered.
fn serve(msgs: Receiver<Msg>, replies: Sender<Reply>, shared: Arc<Shared>) {
    let mut server = Server::new(shared);
    for m in msgs {
        let quit = matches!(m, Msg::Quit);
        let reply = server.apply(m);
        if quit {
            return;
        }
        if let Some(r) = reply
            && replies.send(r).is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_see_earlier_writes_and_run_on_their_own_thread() {
        let mut a = Aica::threaded();
        a.write(10, Space::Ram, 0x100, 4, 0x1234_5678);
        a.write(11, Space::Reg, 0x2000, 4, 0x0000_000F);
        assert_eq!(a.read(12, Space::Ram, 0x100, 4), 0x1234_5678);
        assert_eq!(a.read(12, Space::Ram, 0x101, 1), 0x56);
        assert_eq!(a.read(13, Space::Reg, 0x2000, 4), 0x0F);
        a.write_block(14, RAM_SIZE as u32 - 2, &[1, 2, 3, 4]);
        assert_eq!(a.read_block(15, RAM_SIZE as u32 - 2, 4), vec![1, 2, 3, 4]);
        assert_eq!(a.read(15, Space::Ram, 0, 2), 0x0403, "sound RAM wraps");
        let (name, now) = a.inspect(|c| (std::thread::current().name().map(str::to_owned), c.now()));
        assert_eq!(name.as_deref(), Some("aica"));
        assert_eq!(now, 15, "the chip has run to the last message's cycle");
        assert_ne!(std::thread::current().name(), Some("aica"));
    }

    #[test]
    fn inline_the_chip_answers_as_on_its_thread() {
        let mut a = Aica::inline();
        a.write(10, Space::Ram, 0x100, 4, 0x1234_5678);
        assert_eq!(a.read(12, Space::Ram, 0x101, 1), 0x56);
        a.write_block(14, RAM_SIZE as u32 - 2, &[1, 2, 3, 4]);
        assert_eq!(a.read_block(15, RAM_SIZE as u32 - 2, 4), vec![1, 2, 3, 4]);
        a.sync(40);
        assert_eq!(a.reached(), 40, "a sync runs the chip there at once");
        let (name, now) = a.inspect(|c| (std::thread::current().name().map(str::to_owned), c.now()));
        assert_eq!(name.as_deref(), std::thread::current().name());
        assert_eq!(now, 40);
    }

    #[test]
    fn a_panic_on_the_thread_reaches_the_caller() {
        let r = std::panic::catch_unwind(|| {
            let mut a = Aica::threaded();
            a.inspect(|_| -> () { panic!("chip fault") });
        });
        let e = r.expect_err("the panic comes back");
        let msg = e.downcast_ref::<&str>().copied().or(e.downcast_ref::<String>().map(|s| s.as_str()));
        assert_eq!(msg, Some("chip fault"));
    }
}
