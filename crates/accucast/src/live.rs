//! Running the console in real time: the commands the emulation thread takes, and the
//! throttle that keeps it to the wall clock.
//!
//! The machine (`Machine<System>`, which holds `Rc`s and the renderer) lives on the
//! thread that made it; others reach it only through [`Command`]s, which it takes
//! between slices. Pacing decides only when the next slice starts: the console runs the
//! same steps whatever the host's speed, pauses included, so a run with the same input
//! computes the same thing.
//!
//! The [`Throttle`] holds console time to wall time (199.5 MHz of CPU cycles a second
//! from an anchor) in slices of at most a field. Ahead of time it sleeps until about a
//! millisecond before the slice is due, then spins. Behind by more than a few fields (a
//! heavy scene on a slow host) it moves the anchor instead of racing to catch up, and
//! keeps running: [`Throttle::speed`] says how fast relative to the console.

use anyhow::Result;
use accucast_core::machine::{Machine, Stop};
use accucast_core::maple::controller::Pad;
use accucast_core::spg::CPU_HZ;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// Where a live run's sound goes as it is made: the AICA's stereo samples, 44100 a second
/// (a window's speaker takes them from here).
pub type SoundQueue = Arc<std::sync::Mutex<std::collections::VecDeque<[i16; 2]>>>;

/// What another thread asks of the emulation thread. It is taken between slices.
pub enum Command<M> {
    /// Stop running; commands are still taken.
    Pause,
    /// Run again, from the wall clock's now (the paused time is not caught up).
    Resume,
    /// End the run: the machine stops where it is, as a run that reached its budget.
    Quit,
    /// Do this with the machine (save or load a state, plug a device, take a snapshot for
    /// a debug view). It changes what the console computes only as far as the closure
    /// changes the machine. A closure that moves the console's clock (a state loaded)
    /// puts the throttle in step from there.
    With(Box<dyn FnOnce(&mut M) + Send>),
}

/// Where time comes from: the host's clock, or a test's.
pub trait Clock {
    /// Time since some fixed start.
    fn now(&self) -> Duration;
    fn sleep(&self, d: Duration);
}

/// The host's monotonic clock.
pub struct HostClock(Instant);

impl HostClock {
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Clock for HostClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// Holds console cycles to wall time.
pub struct Throttle {
    /// Wall time and cycle the console is due to be in step at.
    anchor: (Duration, u64),
    /// Cycles a slice runs: at most a field.
    pub slice: u64,
    /// How long before a slice is due sleeping stops and spinning starts.
    pub early: Duration,
    /// How far behind the wall clock the console may fall before the anchor moves.
    pub max_lag: Duration,
    /// Where the current speed measurement started, and the last speed measured.
    window: (Duration, u64),
    speed: f64,
    /// Wall time spent waiting (sleeping and spinning) since the window started, and the
    /// last host speed measured: console time per host time spent running it.
    waited: Duration,
    host_speed: f64,
}

/// A field at 59.94 Hz, in CPU cycles (rounded down: a slice is at most a field).
pub const FIELD_CYCLES: u64 = CPU_HZ * 1001 / 60000;

/// Wall time over which [`Throttle::speed`] is measured.
const SPEED_WINDOW: Duration = Duration::from_millis(500);

impl Throttle {
    /// A throttle in step at `now` with the console at `cycles`.
    pub fn new(now: Duration, cycles: u64) -> Self {
        Self {
            anchor: (now, cycles),
            slice: FIELD_CYCLES,
            early: Duration::from_millis(1),
            max_lag: Duration::from_millis(50),
            window: (now, cycles),
            speed: 1.0,
            waited: Duration::ZERO,
            host_speed: 1.0,
        }
    }

    /// When the console is due to have run to `cycles`.
    pub fn due(&self, cycles: u64) -> Duration {
        let ns = cycles.saturating_sub(self.anchor.1) as u128 * 1_000_000_000 / CPU_HZ as u128;
        self.anchor.0 + Duration::from_nanos(ns as u64)
    }

    /// In step again from `now` (after a pause, or anything else that was not running).
    pub fn restart(&mut self, now: Duration, cycles: u64) {
        self.anchor = (now, cycles);
        self.window = (now, cycles);
        self.waited = Duration::ZERO;
    }

    /// Wait until the console, now at `cycles`, is due to run on: sleep until
    /// [`Throttle::early`] before then and spin the rest. If the host has fallen more than
    /// [`Throttle::max_lag`] behind, move the anchor to now and go on at once.
    pub fn wait(&mut self, clock: &impl Clock, cycles: u64) {
        let now = clock.now();
        self.measure(now, cycles);
        let due = self.due(cycles);
        if now > due + self.max_lag {
            self.anchor = (now, cycles);
            return;
        }
        if due > now + self.early {
            clock.sleep(due - now - self.early);
        }
        let mut t = clock.now();
        while t < due {
            std::hint::spin_loop();
            t = clock.now();
        }
        self.waited += t.saturating_sub(now);
    }

    fn measure(&mut self, now: Duration, cycles: u64) {
        let wall = now.saturating_sub(self.window.0);
        if wall >= SPEED_WINDOW {
            let console = (cycles - self.window.1) as f64 / CPU_HZ as f64;
            self.speed = console / wall.as_secs_f64();
            let busy = wall.saturating_sub(self.waited).as_secs_f64().max(1e-6);
            self.host_speed = console / busy;
            self.window = (now, cycles);
            self.waited = Duration::ZERO;
        }
    }

    /// Console time run per host time spent running it (the throttle's waits left out),
    /// over the last half second or so: how fast this host could run the console, as
    /// other emulators' speed figures show it. 1.0 is just real time; above it, headroom.
    pub fn host_speed(&self) -> f64 {
        self.host_speed
    }

    /// Console time run per wall time over the last half second or so: 1.0 at full speed.
    pub fn speed(&self) -> f64 {
        self.speed
    }
}

/// What the emulation thread says about itself, for a window's title or a status line.
#[derive(Default)]
pub struct Status {
    /// [`Throttle::speed`] in thousandths.
    pub speed_permille: AtomicU32,
    /// [`Throttle::host_speed`] in thousandths.
    pub host_permille: AtomicU32,
    pub cycles: AtomicU64,
    pub paused: AtomicBool,
    /// The run has ended (its budget, a stop, or a quit).
    pub ended: AtomicBool,
    /// What the run has to tell the player, until the window takes it.
    said: std::sync::Mutex<Vec<Said>>,
}

/// Something a run tells the player.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    /// In a few words, for the menu bar.
    pub note: String,
    /// At length, for the settings window, where something there would mend it.
    pub message: Option<String>,
}

impl Status {
    pub fn say(&self, said: Said) {
        self.said.lock().unwrap_or_else(|e| e.into_inner()).push(said);
    }
    /// What was said since the last time.
    pub fn take_said(&self) -> Vec<Said> {
        std::mem::take(&mut self.said.lock().unwrap_or_else(|e| e.into_inner()))
    }
    pub fn speed(&self) -> f64 {
        self.speed_permille.load(Ordering::Relaxed) as f64 / 1000.0
    }
    /// [`Throttle::host_speed`]: what the host could run, 1.0 being real time.
    pub fn host_speed(&self) -> f64 {
        self.host_permille.load(Ordering::Relaxed) as f64 / 1000.0
    }
}

/// The console's clock, for the loop.
pub trait Cycles {
    fn cycles(&self) -> u64;
}

impl<M: accucast_core::sh4::cache::PhysMem> Cycles for Machine<M> {
    fn cycles(&self) -> u64 {
        self.cycles
    }
}

/// A run in real time: the commands, the throttle, and what is shown and read.
pub struct Live<M, C = HostClock> {
    commands: Receiver<Command<M>>,
    clock: C,
    throttle: Option<Throttle>,
    paused: bool,
    pub status: Arc<Status>,
    /// Where fields go besides any recording (a window's [`crate::present::Publisher`]).
    pub display: Option<Box<dyn accucast_core::display::Display>>,
    /// The pads the ports' controllers are driven by, A to D.
    pub pads: Option<[Pad; 4]>,
    /// Print the speed every few seconds (without a window to show it).
    pub report: bool,
    reported: Duration,
    /// Where the sound goes as it is made, if anywhere.
    pub sound: Option<SoundQueue>,
}

impl<M: Cycles> Live<M, HostClock> {
    /// A run on the host's clock, and the sender of its commands.
    pub fn new() -> (Self, Sender<Command<M>>) {
        Self::with_clock(HostClock::new())
    }
}

impl<M: Cycles, C: Clock> Live<M, C> {
    pub fn with_clock(clock: C) -> (Self, Sender<Command<M>>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let live = Self { commands: rx, clock, throttle: None, paused: false, status: Default::default(), display: None, pads: None, report: false, reported: Duration::ZERO, sound: None };
        (live, tx)
    }

    /// Take the commands waiting (and while paused, wait for more). False once told to
    /// quit, or paused with nobody left to resume.
    fn commands(&mut self, m: &mut M) -> bool {
        loop {
            let c = if self.paused {
                match self.commands.recv() {
                    Ok(c) => c,
                    Err(_) => return false,
                }
            } else {
                match self.commands.try_recv() {
                    Ok(c) => c,
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => return true,
                }
            };
            match c {
                Command::Pause => {
                    self.paused = true;
                    self.status.paused.store(true, Ordering::Relaxed);
                }
                Command::Resume => {
                    if self.paused {
                        self.paused = false;
                        self.status.paused.store(false, Ordering::Relaxed);
                        if let Some(t) = &mut self.throttle {
                            t.restart(self.clock.now(), m.cycles());
                        }
                    }
                }
                Command::Quit => return false,
                Command::With(f) => {
                    let before = m.cycles();
                    f(m);
                    if m.cycles() != before {
                        self.status.cycles.store(m.cycles(), Ordering::Relaxed);
                        if let Some(t) = &mut self.throttle {
                            t.restart(self.clock.now(), m.cycles());
                        }
                    }
                }
            }
        }
    }

    /// One slice in real time: the commands waiting, then, when the wall clock has caught
    /// up with the console, `run(m, steps)` until a slice's cycles have passed. `run`
    /// returns why it stopped ([`Stop::Limit`] when it ran its steps). `None` once told
    /// to quit; otherwise the slice's [`Stop`], [`Stop::Limit`] when it ran whole.
    pub fn slice(&mut self, m: &mut M, mut run: impl FnMut(&mut M, u64) -> Result<Stop>) -> Result<Option<Stop>> {
        if !self.commands(m) {
            return Ok(None);
        }
        let start = m.cycles();
        let t = self.throttle.get_or_insert_with(|| Throttle::new(self.clock.now(), start));
        t.wait(&self.clock, start);
        let end = start + t.slice;
        self.status.speed_permille.store((t.speed() * 1000.0).round() as u32, Ordering::Relaxed);
        self.status.host_permille.store((t.host_speed() * 1000.0).round().min(u32::MAX as f64) as u32, Ordering::Relaxed);
        if self.report {
            let now = self.clock.now();
            if now >= self.reported + Duration::from_secs(5) {
                self.reported = now;
                say!("    real time: {:.0}% of the console's speed; this host could run {:.0}%", t.speed() * 100.0, t.host_speed() * 100.0);
            }
        }
        while m.cycles() < end {
            // A step is at least half a cycle (two issue at once): this many end near the
            // slice's end rather than far past it.
            let steps = ((end - m.cycles()) / 4).max(1000);
            let stop = run(m, steps)?;
            self.status.cycles.store(m.cycles(), Ordering::Relaxed);
            if stop != Stop::Limit {
                return Ok(Some(stop));
            }
        }
        Ok(Some(Stop::Limit))
    }
}

impl<M, C> Drop for Live<M, C> {
    fn drop(&mut self) {
        self.status.ended.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Time that moves only when told: a sleep moves it by its length plus `oversleep`,
    /// and each look at it by `tick` (so a spin ends).
    struct FakeClock {
        t: Cell<Duration>,
        tick: Duration,
        oversleep: Duration,
        slept: Cell<Duration>,
        sleeps: Cell<u32>,
        looks: Cell<u32>,
    }

    impl FakeClock {
        fn new() -> Self {
            Self { t: Cell::new(Duration::ZERO), tick: Duration::from_micros(10), oversleep: Duration::from_micros(300), slept: Cell::default(), sleeps: Cell::default(), looks: Cell::default() }
        }
        fn advance(&self, d: Duration) {
            self.t.set(self.t.get() + d);
        }
    }

    impl Clock for &FakeClock {
        fn now(&self) -> Duration {
            self.looks.set(self.looks.get() + 1);
            self.advance(self.tick);
            self.t.get()
        }
        fn sleep(&self, d: Duration) {
            self.slept.set(self.slept.get() + d);
            self.sleeps.set(self.sleeps.get() + 1);
            self.advance(d + self.oversleep);
        }
    }

    /// A console whose host takes `ns_per_cycle` of wall time for each cycle it runs, on
    /// the fake clock; each step is 2 cycles.
    struct Console<'a> {
        cycles: u64,
        clock: &'a FakeClock,
        ns_per_cycle: f64,
    }

    impl Cycles for Console<'_> {
        fn cycles(&self) -> u64 {
            self.cycles
        }
    }

    fn run<'a>(m: &mut Console<'a>, steps: u64) -> Result<Stop> {
        m.cycles += 2 * steps;
        m.clock.advance(Duration::from_nanos((2.0 * steps as f64 * m.ns_per_cycle) as u64));
        Ok(Stop::Limit)
    }

    fn secs(c: u64) -> f64 {
        c as f64 / CPU_HZ as f64
    }

    /// A host 4x faster than the console: each slice starts when it is due (not before,
    /// and not later than the sleep's inaccuracy), so console time keeps to wall time;
    /// the waits are slept but for about the last millisecond, which is spun.
    #[test]
    fn a_fast_host_is_held_to_real_time() {
        let clock = FakeClock::new();
        let mut m = Console { cycles: 0, clock: &clock, ns_per_cycle: 1.25 };
        let (mut live, _tx) = Live::with_clock(&clock);
        for _ in 0..600 {
            let c = m.cycles;
            let looks = clock.looks.get();
            assert_eq!(live.slice(&mut m, run).unwrap(), Some(Stop::Limit));
            let ran = (m.cycles - c) as f64 * 1.25e-9;
            let began = clock.t.get().as_secs_f64() - ran;
            assert!(began >= secs(c) - 1e-9, "slice at {} s console started at {began} s", secs(c));
            assert!(began <= secs(c) + 0.5e-3, "slice at {} s console started late, at {began} s", secs(c));
            // Spinning: at most about a millisecond less the oversleep, in 10 us looks.
            assert!(clock.looks.get() - looks < 100, "{} looks", clock.looks.get() - looks);
        }
        let wall = clock.t.get().as_secs_f64();
        assert!((secs(m.cycles) - wall).abs() < secs(FIELD_CYCLES), "{} console in {wall} wall", secs(m.cycles));
        assert!((live.status.speed() - 1.0).abs() < 0.02, "speed {}", live.status.speed());
        // What the host could run: 4 times the console (the time it ran, not the waits).
        assert!((live.status.host_speed() - 4.0).abs() < 0.1, "host speed {}", live.status.host_speed());
        assert!(clock.sleeps.get() >= 599);
    }

    /// A host at a quarter of the console's speed: it never sleeps, runs on, reports
    /// 25%, and once the scene is light again does not race to make up the lost time.
    #[test]
    fn a_slow_host_runs_on_and_reports_its_speed() {
        let clock = FakeClock::new();
        let mut m = Console { cycles: 0, clock: &clock, ns_per_cycle: 4.0 * 1e9 / CPU_HZ as f64 };
        let (mut live, _tx) = Live::with_clock(&clock);
        for _ in 0..300 {
            live.slice(&mut m, run).unwrap();
        }
        assert_eq!(clock.sleeps.get(), 0);
        assert!((live.status.speed() - 0.25).abs() < 0.01, "speed {}", live.status.speed());
        assert!((live.status.host_speed() - 0.25).abs() < 0.01, "host speed {}", live.status.host_speed());
        // Light again (4x faster than the console): it holds to real time from where it
        // is, so the next second of wall time runs about a second of console time.
        m.ns_per_cycle = 0.25 * 1e9 / CPU_HZ as f64;
        let (c0, t0) = (m.cycles, clock.t.get());
        while clock.t.get() - t0 < Duration::from_secs(1) {
            live.slice(&mut m, run).unwrap();
        }
        let ran = secs(m.cycles - c0);
        assert!((ran - 1.0).abs() < 0.08, "ran {ran} s of console in 1 s");
        assert!((live.status.speed() - 1.0).abs() < 0.05, "speed {}", live.status.speed());
        assert!((live.status.host_speed() - 4.0).abs() < 0.2, "host speed {}", live.status.host_speed());
    }

    /// Pausing stops the console where it is; on resuming the paused time is not caught
    /// up; commands run on the emulation thread between slices; quitting ends the loop.
    #[test]
    fn commands_pause_resume_and_quit() {
        let clock = FakeClock::new();
        let mut m = Console { cycles: 0, clock: &clock, ns_per_cycle: 1.0 };
        let (mut live, tx) = Live::with_clock(&clock);
        for _ in 0..10 {
            live.slice(&mut m, run).unwrap();
        }
        tx.send(Command::Pause).unwrap();
        tx.send(Command::With(Box::new(|m: &mut Console| m.clock.advance(Duration::from_secs(30))))).unwrap();
        tx.send(Command::Resume).unwrap();
        let c0 = m.cycles;
        live.slice(&mut m, run).unwrap();
        assert!(!live.status.paused.load(Ordering::Relaxed));
        // One slice ran, at once: the 30 s are not made up.
        assert!(m.cycles - c0 < FIELD_CYCLES * 2);
        let t0 = clock.t.get();
        for _ in 0..60 {
            live.slice(&mut m, run).unwrap();
        }
        let wall = (clock.t.get() - t0).as_secs_f64();
        assert!((wall - 60.0 * secs(FIELD_CYCLES)).abs() < 0.03, "{wall}");
        tx.send(Command::Quit).unwrap();
        let c = m.cycles;
        assert_eq!(live.slice(&mut m, run).unwrap(), None);
        assert_eq!(m.cycles, c);
    }

    /// Paused with nobody left to resume: the run ends rather than waiting forever.
    #[test]
    fn paused_and_abandoned_ends() {
        let clock = FakeClock::new();
        let mut m = Console { cycles: 0, clock: &clock, ns_per_cycle: 1.0 };
        let (mut live, tx) = Live::with_clock(&clock);
        tx.send(Command::Pause).unwrap();
        drop(tx);
        assert_eq!(live.slice(&mut m, run).unwrap(), None);
    }

    /// Without anyone sending commands (a run with no window) it simply runs.
    #[test]
    fn no_commands_runs() {
        let clock = FakeClock::new();
        let mut m = Console { cycles: 0, clock: &clock, ns_per_cycle: 1.0 };
        let (mut live, tx) = Live::with_clock(&clock);
        drop(tx);
        assert_eq!(live.slice(&mut m, run).unwrap(), Some(Stop::Limit));
        assert!(m.cycles >= FIELD_CYCLES);
    }

    /// A stop other than the budget's ends the slice with it.
    #[test]
    fn a_stop_ends_the_slice() {
        let clock = FakeClock::new();
        let mut m = Console { cycles: 0, clock: &clock, ns_per_cycle: 1.0 };
        let (mut live, _tx) = Live::with_clock(&clock);
        let r = live.slice(&mut m, |m, _| {
            m.cycles += 10;
            Ok(Stop::Asleep)
        });
        assert_eq!(r.unwrap(), Some(Stop::Asleep));
        assert_eq!(m.cycles, 10);
    }

    #[test]
    fn due_is_exact_in_nanoseconds() {
        let t = Throttle::new(Duration::from_secs(2), 1000);
        assert_eq!(t.due(1000), Duration::from_secs(2));
        assert_eq!(t.due(1000 + CPU_HZ), Duration::from_secs(3));
        assert_eq!(t.due(1000 + 1995), Duration::from_secs(2) + Duration::from_nanos(10_000));
        assert_eq!(t.due(0), Duration::from_secs(2));
    }
}
