//! The renderer on a thread of its own, so the SH-4 need not wait for a frame.
//!
//! A render reads VRAM and the registers as they are at `STARTRENDER` and writes the
//! framebuffer's span ([`fb_span`]), nothing else. So [`Worker::render`] copies both,
//! hands the copy to the thread, and leaves the write with the console's VRAM as a
//! [`Late`] one: it lands when something first reads or writes that span (the CPU, the
//! TA, the display, the next render), waiting for the thread if it has not finished.
//! What the console sees is the same as with the render done inside the write.

use crate::render::{Renderer, Stats, fb_span};
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::{Changed, Late, Vram, spans};
use anyhow::Result;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Host time spent on renders, for measuring the emulator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Time {
    /// On the console's thread: copying VRAM for the render, and waiting for frames
    /// where they land.
    pub snapshot: Duration,
    pub wait: Duration,
    /// Frames that had to be waited for.
    pub waits: u32,
    /// On the render thread: all of it, then its preparation, upload, GPU and readback
    /// parts.
    pub busy: Duration,
    pub prep: Duration,
    pub upload: Duration,
    pub gpu: Duration,
    pub readback: Duration,
}

/// A render's work count (`crate::timing::work`), made on the render thread from its copy
/// of VRAM, for the console's thread to take when it needs the render's done time.
#[derive(Default)]
pub struct Counted {
    work: Mutex<Option<crate::timing::Work>>,
    ready: Condvar,
    /// Host time the count took, in microseconds.
    pub spent_us: std::sync::atomic::AtomicU64,
}

impl Counted {
    /// A count already made (from a save state).
    pub fn ready(w: crate::timing::Work) -> Self {
        Counted { work: Mutex::new(Some(w)), ..Default::default() }
    }

    /// The count, waiting for it, and left in place for [`Counted::take`].
    pub fn peek(&self) -> crate::timing::Work {
        let mut w = self.work.lock().unwrap();
        while w.is_none() {
            w = self.ready.wait(w).unwrap();
        }
        w.clone().unwrap()
    }

    /// The count, waiting for the render thread if it has not made it yet.
    pub fn take(&self) -> crate::timing::Work {
        let mut w = self.work.lock().unwrap();
        while w.is_none() {
            w = self.ready.wait(w).unwrap();
        }
        w.take().unwrap()
    }
}

struct Job {
    counted: Arc<Counted>,
    image: Vram,
    /// The pages of `image` that are not as the frame before left it (`None`: any).
    changed: Option<Changed>,
    regs: Box<[u8]>,
    out: Arc<Frame>,
}

/// One frame on its way: the image comes back with the framebuffer written.
struct Frame {
    done: Mutex<Option<(Vram, Result<Stats, String>)>>,
    ready: Condvar,
}

struct Shared {
    /// The last frame's image, for the next copy.
    spare: Mutex<Option<Vram>>,
    time: Mutex<Time>,
}

pub struct Worker {
    tx: Option<mpsc::Sender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
    shared: Arc<Shared>,
    /// ACCUCAST_RENDER_INLINE: every frame lands at once, as if rendered inside the
    /// write (for comparing a run with one where frames land late: they must agree).
    inline: bool,
}

impl Worker {
    /// Start the thread and its [`Renderer`]: an error if that finds no Vulkan device.
    pub fn new() -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let (up_tx, up_rx) = mpsc::channel::<Result<(), String>>();
        let shared = Arc::new(Shared { spare: Mutex::new(None), time: Mutex::new(Time::default()) });
        let sh = shared.clone();
        let thread = std::thread::Builder::new().name("pvr render".into()).spawn(move || {
            let renderer = match Renderer::new() {
                Ok(r) => r,
                Err(e) => {
                    let _ = up_tx.send(Err(format!("{e:#}")));
                    return;
                }
            };
            let _ = up_tx.send(Ok(()));
            for mut job in rx {
                let t0 = Instant::now();
                // The work count (the console's thread may be waiting for it) on a thread of
                // its own, beside the preparation: both only read the image.
                let regs = RegDump(&job.regs);
                let counted = job.counted.clone();
                let prepared = std::thread::scope(|sc| {
                    let image = &job.image;
                    sc.spawn(move || {
                        let tc = Instant::now();
                        let w = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::timing::work(image, regs))).unwrap_or_default();
                        counted.spent_us.store(tc.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
                        *counted.work.lock().unwrap() = Some(w);
                        counted.ready.notify_all();
                    });
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::prep::prepare(image, regs)))
                });
                let prep_time = t0.elapsed();
                // A panic in here would leave the console waiting for the frame for good.
                let r = match prepared {
                    Ok(p) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| renderer.render_prepared(&mut job.image, RegDump(&job.regs), p, prep_time, job.changed.as_ref()))),
                    Err(e) => Err(e),
                };
                let r = match r {
                    Ok(Ok(st)) => Ok(st),
                    Ok(Err(e)) => Err(format!("{e:#}")),
                    Err(_) => Err("the render thread panicked".into()),
                };
                if let Ok(st) = &r {
                    let mut t = sh.time.lock().unwrap();
                    t.busy += t0.elapsed();
                    t.prep += st.prep;
                    t.upload += st.upload;
                    t.gpu += st.gpu;
                    t.readback += st.readback;
                }
                *job.out.done.lock().unwrap() = Some((job.image, r));
                job.out.ready.notify_all();
            }
        })?;
        match up_rx.recv() {
            Ok(Ok(())) => Ok(Self { tx: Some(tx), thread: Some(thread), shared, inline: std::env::var_os("ACCUCAST_RENDER_INLINE").is_some() }),
            Ok(Err(e)) => anyhow::bail!("{e}"),
            Err(_) => anyhow::bail!("the render thread ended as it started"),
        }
    }

    /// A stand-in with no thread, for the moment a save state is read: the run's own
    /// worker takes its place ([`crate::system::System::load_state`]).
    pub fn none() -> Self {
        Self { tx: None, thread: None, shared: Arc::new(Shared { spare: Mutex::new(None), time: Mutex::new(Time::default()) }), inline: false }
    }

    /// `STARTRENDER` with VRAM as it is now and the PVR registers `regs`: the
    /// framebuffer write is left with `vram` as a late one. Returns where the render's
    /// work count will be.
    pub fn render(&self, vram: &mut Vram, regs: RegDump<'_>) -> Arc<Counted> {
        // The frame before this one is part of what this one reads.
        vram.settle();
        let t0 = Instant::now();
        // The last frame's image is VRAM as it was copied for that frame, with the frame
        // in it, which has landed here too: only what was written since (the frame's
        // span among it) is copied. (All 8 MB a frame was a sixth of a 60 Hz frame's
        // time on the console's thread, and three times that to hand to the GPU.)
        let changed = vram.take_changed();
        let (mut image, changed) = match self.shared.spare.lock().unwrap().take() {
            Some(image) => (image, Some(changed)),
            None => (Vram::default(), None),
        };
        match &changed {
            Some(c) => {
                let (from, to) = (vram.as_bytes(), image.as_bytes_mut());
                for (a, b) in spans(c) {
                    to[a..b].copy_from_slice(&from[a..b]);
                }
            }
            None => image.as_bytes_mut().copy_from_slice(vram.as_bytes()),
        }
        let out = Arc::new(Frame { done: Mutex::new(None), ready: Condvar::new() });
        let (a, b) = fb_span(regs);
        let counted = Arc::new(Counted::default());
        let job = Job { counted: counted.clone(), image, changed, regs: regs.0.into(), out: out.clone() };
        self.tx.as_ref().unwrap().send(job).expect("the render thread is gone");
        self.shared.time.lock().unwrap().snapshot += t0.elapsed();
        vram.defer(a, b, Box::new(Pending { out, span: (a, b), shared: self.shared.clone() }));
        if self.inline {
            vram.settle();
        }
        counted
    }

    pub fn time(&self) -> Time {
        *self.shared.time.lock().unwrap()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The thread ends when its channel does, after any frame it is on; the
        // renderer and its device go with it.
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A frame's write to the framebuffer, on its way.
struct Pending {
    out: Arc<Frame>,
    span: (usize, usize),
    shared: Arc<Shared>,
}

impl Late for Pending {
    fn land(self: Box<Self>, data: &mut [u8]) {
        let mut done = self.out.done.lock().unwrap();
        if done.is_none() {
            let t0 = Instant::now();
            while done.is_none() {
                done = self.out.ready.wait(done).unwrap();
            }
            let mut t = self.shared.time.lock().unwrap();
            t.wait += t0.elapsed();
            t.waits += 1;
        }
        let (image, r) = done.take().unwrap();
        // A failure here is the host's (the device was lost), not the console's.
        if let Err(e) = r {
            panic!("STARTRENDER: the Vulkan renderer failed: {e}");
        }
        let (a, b) = self.span;
        data[a..b].copy_from_slice(&image.as_bytes()[a..b]);
        *self.shared.spare.lock().unwrap() = Some(image);
    }
}
