//! The console the window runs: booted, booted again with other [`Options`], paused, or
//! stopped.
//!
//! Each boot is a new machine on a new emulation thread with its own [`Live`]; the window's
//! pad and picture carry over. Booting again first ends the run there is (a quit, as when
//! the window closes: the machine stops where it is, a recording is finished, a VMU card
//! is saved) and waits for its thread, so two machines never run at once and the next
//! one gets the picture's publisher back ([`crate::present::Waker::publisher`]).

use crate::live::{Command, Cycles, Live, Status};
use crate::options::Options;
use crate::present::{Publisher, Waker};
use accucast_core::maple::controller::Pad;
use anyhow::{Result, anyhow};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

/// What the emulation thread does with a boot's options: make the machine and run it with
/// the [`Live`] given, until it ends or is told to quit.
pub type Start<M> = Arc<dyn Fn(&Options, Live<M>) -> Result<()> + Send + Sync>;

/// How the console is, for the menu and the title.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing booted yet.
    Idle,
    /// `speed`: console time per wall time (1.0 when it keeps up); `host`: console time per
    /// host time spent running it (`live::Throttle::host_speed`: above 1.0, headroom).
    Running { paused: bool, speed: f64, host: f64 },
    /// The run ended by itself (its `--seconds`, or the machine stopping).
    Ended,
    /// The run failed (a boot ROM or disc that could not be read, ...): why.
    Failed(String),
}

impl State {
    pub fn running(&self) -> bool {
        matches!(self, State::Running { .. })
    }
}

/// One boot and its thread.
struct Run<M> {
    options: Options,
    commands: Sender<Command<M>>,
    status: Arc<Status>,
    thread: Option<JoinHandle<Result<()>>>,
    /// How it ended, once its thread has been joined.
    ended: Option<std::result::Result<(), String>>,
}

pub struct Session<M> {
    start: Start<M>,
    pads: [Pad; 4],
    /// The picture's publisher until the first boot takes it; then where the next comes from.
    first: Option<Publisher>,
    publishers: Waker,
    run: Option<Run<M>>,
    /// Where each run's sound goes (the window's speaker), if anywhere.
    pub sound: Option<crate::live::SoundQueue>,
}

impl<M: Cycles + 'static> Session<M> {
    pub fn new(start: Start<M>, pads: [Pad; 4], first: Publisher, publishers: Waker) -> Self {
        Self { start, pads, first: Some(first), publishers, run: None, sound: None }
    }

    /// Boot the console with `options`, ending the run there is first.
    pub fn boot(&mut self, options: Options) -> Result<()> {
        self.stop();
        let publisher = self.first.take().or_else(|| self.publishers.publisher()).ok_or_else(|| anyhow!("the last console still holds the picture"))?;
        let (mut live, commands) = Live::new();
        live.pads = Some(self.pads.clone());
        live.display = Some(Box::new(publisher));
        if let Some(q) = &self.sound {
            // (Nothing of the last run's left to play.)
            q.lock().unwrap().clear();
            live.sound = Some(q.clone());
        }
        let status = live.status.clone();
        let (start, o) = (self.start.clone(), options.clone());
        let thread = std::thread::Builder::new().name("emulation".into()).spawn(move || start(&o, live))?;
        self.run = Some(Run { options, commands, status, thread: Some(thread), ended: None });
        Ok(())
    }

    /// End the run there is, if it is still going, and wait for its thread. Its result, if
    /// it was still to be had.
    pub fn stop(&mut self) -> Option<Result<()>> {
        let r = self.run.as_mut()?;
        let _ = r.commands.send(Command::Quit);
        self.poll(true)
    }

    /// If the run has ended (or, with `wait`, once it has), join its thread and return its
    /// result: once, the first time it is seen.
    pub fn poll(&mut self, wait: bool) -> Option<Result<()>> {
        let r = self.run.as_mut()?;
        let t = r.thread.take_if(|t| wait || t.is_finished())?;
        let result = t.join().map_err(|_| anyhow!("the emulation thread panicked")).and_then(|r| r);
        r.ended = Some(result.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
        Some(result)
    }

    /// Pause or resume the run (between slices; pacing only, nothing it computes changes).
    pub fn pause(&self, pause: bool) {
        if let Some(r) = &self.run {
            let _ = r.commands.send(if pause { Command::Pause } else { Command::Resume });
        }
    }

    /// Do `f` with the machine on the emulation thread, between slices (nothing if no
    /// run is going).
    pub fn with(&self, f: impl FnOnce(&mut M) + Send + 'static) {
        if let Some(r) = &self.run {
            let _ = r.commands.send(Command::With(Box::new(f)));
        }
    }

    pub fn state(&self) -> State {
        match &self.run {
            None => State::Idle,
            Some(Run { ended: Some(Ok(())), .. }) => State::Ended,
            Some(Run { ended: Some(Err(e)), .. }) => State::Failed(e.clone()),
            Some(Run { status, .. }) => State::Running { paused: status.paused.load(Ordering::Relaxed), speed: status.speed(), host: status.host_speed() },
        }
    }

    /// What the run has told the player since the last time ([`crate::live::Said`]).
    pub fn take_said(&self) -> Vec<crate::live::Said> {
        self.run.as_ref().map(|r| r.status.take_said()).unwrap_or_default()
    }

    /// What the console was last booted with.
    pub fn options(&self) -> Option<&Options> {
        self.run.as_ref().map(|r| &r.options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present;
    use accucast_core::display::Frame;
    use accucast_core::machine::Stop;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct Console {
        cycles: u64,
    }

    impl Cycles for Console {
        fn cycles(&self) -> u64 {
            self.cycles
        }
    }

    /// A start that records what it was booted with, shows a field the size of its pads
    /// count, and runs until told to quit; with no pads it fails at once.
    fn start(booted: Arc<Mutex<Vec<Options>>>) -> Start<Console> {
        Arc::new(move |o: &Options, mut live: Live<Console>| {
            booted.lock().unwrap().push(o.clone());
            anyhow::ensure!(o.pads() > 0, "no pads");
            let mut m = Console { cycles: 0 };
            let mut d = live.display.take().unwrap();
            d.field(&Frame { width: o.pads(), height: 1, rgb: vec![0; o.pads() * 3] }, 0, 59.94);
            while live.slice(&mut m, |m, steps| {
                m.cycles += 2 * steps;
                Ok(Stop::Limit)
            })?
            .is_some()
            {}
            Ok(())
        })
    }

    fn wait_for(mut what: impl FnMut() -> bool) {
        let t = Instant::now();
        while !what() {
            assert!(t.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::yield_now();
        }
    }

    /// Booting again ends the first run, joins it, and starts the second with the new
    /// options and the picture; pausing and stopping reach the run there is.
    #[test]
    fn boot_again_pause_and_stop() {
        let booted = Arc::new(Mutex::new(Vec::new()));
        let (publisher, mut latest) = present::frames();
        let waker = latest.waker();
        let mut s = Session::new(start(booted.clone()), Default::default(), publisher, waker);
        assert_eq!(s.state(), State::Idle);
        assert!(s.options().is_none());
        let mut a = Options::no_disc("ref");
        a.ports = crate::options::first_ports(1, crate::options::Vmu::None);
        s.boot(a.clone()).unwrap();
        wait_for(|| latest.take().is_some());
        assert_eq!(latest.current().frame.width, 1);
        assert!(s.state().running());
        s.pause(true);
        wait_for(|| matches!(s.state(), State::Running { paused: true, .. }));
        let mut b = a.clone();
        b.ports = crate::options::first_ports(2, crate::options::Vmu::None);
        b.core = "fast".into();
        s.boot(b.clone()).unwrap();
        wait_for(|| latest.take().is_some());
        assert_eq!(latest.current().frame.width, 2);
        assert_eq!(*booted.lock().unwrap(), [a, b.clone()]);
        assert_eq!(s.options(), Some(&b));
        assert!(matches!(s.state(), State::Running { paused: false, .. }));
        assert!(s.stop().unwrap().is_ok());
        assert_eq!(s.state(), State::Ended);
        // Stopped once: nothing more to stop.
        assert!(s.stop().is_none());
    }

    /// A boot that fails leaves the session failed, with the reason, and the next boot
    /// still gets the picture.
    #[test]
    fn a_failed_boot_says_why() {
        let booted = Arc::new(Mutex::new(Vec::new()));
        let (publisher, mut latest) = present::frames();
        let waker = latest.waker();
        let mut s = Session::new(start(booted), Default::default(), publisher, waker);
        let mut o = Options::no_disc("ref");
        o.ports = crate::options::first_ports(0, crate::options::Vmu::None);
        s.boot(o.clone()).unwrap();
        let mut r = None;
        wait_for(|| {
            r = s.poll(false);
            r.is_some()
        });
        assert_eq!(format!("{:#}", r.unwrap().unwrap_err()), "no pads");
        assert_eq!(s.state(), State::Failed("no pads".into()));
        assert!(s.poll(false).is_none());
        o.ports = crate::options::first_ports(3, crate::options::Vmu::None);
        s.boot(o).unwrap();
        wait_for(|| latest.take().is_some());
        assert_eq!(latest.current().frame.width, 3);
        assert!(s.stop().unwrap().is_ok());
    }
}
