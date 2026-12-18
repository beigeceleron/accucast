//! The renderer on threads of its own, so the SH-4 need not wait for a frame.
//!
//! A render reads VRAM and the registers as they are at `STARTRENDER` and writes the
//! framebuffer's bytes ([`fb_bytes`]), nothing else. So [`Worker::render`] copies both,
//! hands the copy on, and leaves the write with the console's VRAM as a [`Late`] one: it
//! lands when something first reads or writes those bytes (the CPU, the TA, the display),
//! waiting for the render if it has not finished. What the console sees is the same as
//! with the render done inside the write.
//!
//! Two threads take a frame in turn: the first counts its work and prepares it (the
//! CPU's part), the second has the GPU draw it. The GPU's part is the longer, and the
//! next frame's `STARTRENDER` need not wait for it: with the frame before still on its
//! way, the copy of VRAM is made without that frame's bytes (its hole,
//! [`Vram::set_hole`]) and the first thread works from it beside the GPU. Nothing it
//! does reads a framebuffer but by accident of where a program put its lists, and a read
//! of the hole is noted: what was made of the copy is then thrown away and made again
//! once the frame is in it, as it always is by the time the GPU draws. So a frame is what
//! it would be with each render run to its end before the next begins
//! (`ACCUCAST_RENDER_OVERLAP=0`, which must agree with it), and only one frame before
//! the newest is ever waited for at a `STARTRENDER`.

use crate::prep::Prepared;
use crate::render::{Renderer, Stats, fb_bytes};
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::{Changed, Late, Span, VRAM_SIZE, Vram, spans};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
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
    /// On the console's thread: waiting for a render's count, where the console had to
    /// know when the render ends before the count was made.
    pub count_wait: Duration,
    /// On the GPU's thread: all of it, then its upload, GPU and readback parts; and the
    /// preparation, on the thread before it.
    pub busy: Duration,
    pub prep: Duration,
    pub upload: Duration,
    pub gpu: Duration,
    pub readback: Duration,
    /// The GPU's own time over the frames' work (its timestamps): `gpu` is the wall
    /// clock's, from when the work was the GPU's to do.
    pub gpu_own: Duration,
    /// Frames started with the one before still on its way, and those of them whose
    /// count or preparation read that frame's bytes and was made again.
    pub overlapped: u32,
    pub redone: u32,
    /// Frames whose work went to the GPU behind the frame before's, that one still
    /// being drawn.
    pub behind: u32,
}

/// A render's work count (`crate::timing::work`), made on the render thread from its copy
/// of VRAM, for the console's thread to take when it needs the render's done time.
#[derive(Default)]
pub struct Counted {
    work: Mutex<Option<crate::timing::Work>>,
    ready: Condvar,
    /// Whether the count has been put there.
    made: AtomicBool,
    /// Host time the count took, in microseconds.
    pub spent_us: std::sync::atomic::AtomicU64,
}

impl Counted {
    /// A count already made (from a save state).
    pub fn ready(w: crate::timing::Work) -> Self {
        Counted { work: Mutex::new(Some(w)), made: AtomicBool::new(true), ..Default::default() }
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

    fn put(&self, w: crate::timing::Work) {
        *self.work.lock().unwrap() = Some(w);
        self.made.store(true, Relaxed);
        self.ready.notify_all();
    }
}

struct Job {
    counted: Arc<Counted>,
    /// VRAM at the frame's `STARTRENDER`, but for its hole.
    image: Vram,
    /// The pages of VRAM written since the `STARTRENDER` before this one, other than by
    /// frames landing: what the device's copy, which has its own frames in it, lacks.
    changed: Changed,
    regs: Box<[u8]>,
    out: Arc<Frame>,
}

/// A frame from the first thread to the second: prepared (`None`: to be, when the image
/// is whole; a panic in it is passed on), and how long that took.
struct Readied<P> {
    job: Job,
    prepared: Option<std::thread::Result<P>>,
    prep_time: Duration,
}

/// What the two threads do with a frame's image: the renderer's count, preparation and
/// drawing ([`Rendered`]); the tests have a stand-in, to try the rest without a GPU.
pub(crate) trait Frames: 'static {
    type Prepared: Send + 'static;
    /// What draws, made on the second thread and kept there.
    type Drawer;
    fn count(image: &Vram, regs: RegDump<'_>) -> crate::timing::Work;
    fn prepare(image: &Vram, regs: RegDump<'_>) -> Self::Prepared;
    /// A preparation that is not to be drawn.
    fn discard(p: Self::Prepared);
    fn drawer() -> Result<Self::Drawer>;
    /// [`Renderer::fill_hole`].
    fn fill_hole(d: &Self::Drawer, image: &mut Vram) -> Result<()>;
    /// A frame between `begin` and `end`.
    type Flight;
    /// [`Renderer::begin`].
    fn begin(d: &Self::Drawer, image: &Vram, regs: RegDump<'_>, p: Self::Prepared, prep_time: Duration, changed: &Changed, ahead: Option<&Self::Flight>) -> Result<Result<Self::Flight, Self::Prepared>>;
    /// [`Renderer::wait`].
    fn wait(d: &Self::Drawer, f: &Self::Flight, timeout: Duration) -> Result<bool>;
    /// [`Renderer::end`].
    fn end(d: &Self::Drawer, f: Self::Flight, image: &mut Vram, regs: RegDump<'_>) -> Result<Stats>;
}

struct Rendered;

impl Frames for Rendered {
    type Prepared = Prepared;
    type Drawer = Renderer;
    fn count(image: &Vram, regs: RegDump<'_>) -> crate::timing::Work {
        crate::timing::work(image, regs)
    }
    fn prepare(image: &Vram, regs: RegDump<'_>) -> Prepared {
        crate::prep::prepare(image, regs)
    }
    fn discard(p: Prepared) {
        crate::prep::recycle(p);
    }
    fn drawer() -> Result<Renderer> {
        Renderer::new()
    }
    fn fill_hole(d: &Renderer, image: &mut Vram) -> Result<()> {
        d.fill_hole(image)
    }
    type Flight = crate::render::Flight;
    fn begin(d: &Renderer, image: &Vram, regs: RegDump<'_>, p: Prepared, prep_time: Duration, changed: &Changed, ahead: Option<&Self::Flight>) -> Result<Result<Self::Flight, Prepared>> {
        d.begin(image, regs, p, prep_time, Some(changed), ahead)
    }
    fn wait(d: &Renderer, f: &Self::Flight, timeout: Duration) -> Result<bool> {
        d.wait(f, timeout)
    }
    fn end(d: &Renderer, f: Self::Flight, image: &mut Vram, regs: RegDump<'_>) -> Result<Stats> {
        d.end(f, image, regs)
    }
}

/// A frame the second thread has taken.
struct Taken {
    job: Job,
    at: Instant,
    overlapped: bool,
    redone: bool,
    /// Begun behind the frame before it.
    behind: bool,
}

/// Whether none of the pages `changed` marks reaches into `hole`'s stretch of VRAM:
/// then a copy of those pages from an image with that hole takes nothing of the hole.
pub fn clear_of(hole: &Span, changed: &Changed) -> bool {
    spans(changed).all(|(from, to)| to <= hole.start || from >= hole.end)
}

/// How long the second thread waits for the GPU between looks for the next frame.
const LOOK: Duration = Duration::from_micros(100);

/// What a panic in `f` would be, as the error it is to the console: one let through
/// would leave it waiting for the frame for good.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err("the render thread panicked".into()),
    }
}

/// One frame on its way: the image comes back with the framebuffer written.
struct Frame {
    done: Mutex<Option<(Vram, Result<Stats, String>)>>,
    ready: Condvar,
}

struct Shared {
    /// Images not in use, each VRAM as it was copied for the frame of that number with
    /// the frame in it.
    spare: Mutex<Vec<(Vram, u64)>>,
    time: Mutex<Time>,
}

/// What the console's thread keeps from `STARTRENDER` to `STARTRENDER`.
#[derive(Default)]
struct Console {
    /// The frames started so far, and what was written between the last few (each the
    /// pages written since the frame before it started).
    frames: u64,
    log: std::collections::VecDeque<(u64, Changed)>,
    /// The newest frame.
    last: Option<Arc<Frame>>,
}

/// The `STARTRENDER`s whose changes are kept: an image that sat out more than these is
/// copied whole.
const LOG: usize = 8;

pub struct Worker {
    tx: Option<mpsc::Sender<Job>>,
    threads: Vec<std::thread::JoinHandle<()>>,
    shared: Arc<Shared>,
    console: Mutex<Console>,
    /// ACCUCAST_RENDER_INLINE: every frame lands at once, as if rendered inside the
    /// write (for comparing a run with one where frames land late: they must agree).
    inline: bool,
    /// Not ACCUCAST_RENDER_OVERLAP=0: a frame may start with the one before on its way.
    overlap: bool,
}

/// A frame's count and its preparation, side by side (both only read the image): the
/// count is put where the console's thread takes it (which may be waiting for it),
/// unless a read has met the image's hole by then.
fn ready<F: Frames>(image: &Vram, regs: RegDump<'_>, counted: &Counted, count: bool) -> std::thread::Result<F::Prepared> {
    std::thread::scope(|sc| {
        if count {
            sc.spawn(move || {
                let tc = Instant::now();
                let w = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| F::count(image, regs)));
                if !image.missed() {
                    counted.spent_us.store(tc.elapsed().as_micros() as u64, Relaxed);
                    counted.put(w.unwrap_or_default());
                }
            });
        }
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| F::prepare(image, regs)))
    })
}

impl Worker {
    /// Start the threads and the [`Renderer`]: an error if that finds no Vulkan device.
    pub fn new() -> Result<Self> {
        let env_off = |name: &str| std::env::var(name).is_ok_and(|v| v == "0");
        Self::start::<Rendered>(std::env::var_os("ACCUCAST_RENDER_INLINE").is_some(), !env_off("ACCUCAST_RENDER_OVERLAP"))
    }

    fn start<F: Frames>(inline: bool, overlap: bool) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let (next_tx, next_rx) = mpsc::channel::<Readied<F::Prepared>>();
        let (up_tx, up_rx) = mpsc::channel::<Result<(), String>>();
        let shared = Arc::new(Shared { spare: Mutex::new(Vec::new()), time: Mutex::new(Time::default()) });
        // The CPU's part of a frame: its count and its preparation, from the image as it
        // came (the frame before may still be missing from it).
        let first = std::thread::Builder::new().name("pvr prep".into()).spawn(move || {
            for job in rx {
                let t0 = Instant::now();
                let p = ready::<F>(&job.image, RegDump(&job.regs), &job.counted, true);
                // (What read the hole is not this frame's: the next thread makes it again.)
                let prepared = if job.image.missed() {
                    if let Ok(p) = p {
                        F::discard(p);
                    }
                    None
                } else {
                    Some(p)
                };
                if next_tx.send(Readied { job, prepared, prep_time: t0.elapsed() }).is_err() {
                    break;
                }
            }
        })?;
        let sh = shared.clone();
        let second = std::thread::Builder::new().name("pvr render".into()).spawn(move || {
            let drawer = match F::drawer() {
                Ok(r) => r,
                Err(e) => {
                    let _ = up_tx.send(Err(format!("{e:#}")));
                    return;
                }
            };
            let _ = up_tx.send(Ok(()));
            // A frame's end: to the console, with the time it took (from the end of the
            // frame before, when it was begun behind that one).
            let mut ended = Instant::now();
            let mut hand = |t: Taken, r: Result<Stats, String>| {
                let Taken { job, at, overlapped, redone, behind } = t;
                // (Nor waiting for a count that a failure kept from being made.)
                if !job.counted.made.load(Relaxed) {
                    job.counted.put(Default::default());
                }
                let now = Instant::now();
                if let Ok(st) = &r {
                    let mut t = sh.time.lock().unwrap();
                    t.busy += now - at.max(ended);
                    t.prep += st.prep;
                    t.upload += st.upload;
                    t.gpu += st.gpu;
                    t.readback += st.readback;
                    t.gpu_own += st.gpu_busy;
                    t.overlapped += overlapped as u32;
                    t.redone += redone as u32;
                    t.behind += behind as u32;
                }
                ended = now;
                *job.out.done.lock().unwrap() = Some((job.image, r));
                job.out.ready.notify_all();
            };
            // A frame with none on its way ahead of it, begun: its image is made whole
            // first (the frame before is done), and what was made of it with the hole
            // read is made again.
            let start = |r: Readied<F::Prepared>| -> (Taken, Result<F::Flight, String>) {
                let Readied { mut job, prepared, prep_time } = r;
                let at = Instant::now();
                let (overlapped, redone) = (job.image.hole().is_some(), prepared.is_none());
                let flight = guarded(|| {
                    F::fill_hole(&drawer, &mut job.image)?;
                    let regs = RegDump(&job.regs);
                    let (p, prep_time) = match prepared {
                        Some(p) => (p, prep_time),
                        None => {
                            let t = Instant::now();
                            let p = ready::<F>(&job.image, regs, &job.counted, !job.counted.made.load(Relaxed));
                            (p, t.elapsed())
                        }
                    };
                    let p = p.map_err(|_| anyhow::anyhow!("the preparation panicked"))?;
                    match F::begin(&drawer, &job.image, regs, p, prep_time, &job.changed, None)? {
                        Ok(f) => Ok(f),
                        Err(_) => anyhow::bail!("a frame behind no other was not begun"),
                    }
                });
                (Taken { job, at, overlapped, redone, behind: false }, flight)
            };
            // A frame begun behind `ahead`, the one before it, which is still on its
            // way: if it is ready for that (prepared, with nothing made of the hole),
            // brings no page that reaches into the hole (the device's copy has the
            // frame ahead there, the image does not yet), and the drawer takes it.
            // Otherwise it comes back, to be begun when that frame has ended.
            let follow = |r: Readied<F::Prepared>, ahead: &F::Flight| -> Result<(Taken, Result<F::Flight, String>), Readied<F::Prepared>> {
                let clear = r.job.image.hole().is_some_and(|hole| clear_of(&hole, &r.job.changed));
                let Readied { job, prepared: Some(Ok(p)), prep_time } = r else { return Err(r) };
                if !clear {
                    return Err(Readied { job, prepared: Some(Ok(p)), prep_time });
                }
                let at = Instant::now();
                match guarded(|| F::begin(&drawer, &job.image, RegDump(&job.regs), p, prep_time, &job.changed, Some(ahead))) {
                    Ok(Ok(f)) => Ok((Taken { job, at, overlapped: true, redone: false, behind: true }, Ok(f))),
                    Ok(Err(p)) => Err(Readied { job, prepared: Some(Ok(p)), prep_time }),
                    Err(e) => Ok((Taken { job, at, overlapped: true, redone: false, behind: true }, Err(e))),
                }
            };
            // The frame on its way, if any; one that came and could not be begun behind
            // it; and whether more may come.
            let mut flying: Option<(Taken, F::Flight)> = None;
            let mut held = None;
            let mut more = true;
            loop {
                let Some((mut taken, flight)) = flying.take() else {
                    let Some(r) = held.take().or_else(|| next_rx.recv().ok()) else { break };
                    match start(r) {
                        (t, Ok(f)) => flying = Some((t, f)),
                        (t, Err(e)) => hand(t, Err(e)),
                    }
                    continue;
                };
                // Wait for it, looking for the next frame meanwhile: that one's work
                // goes to the GPU behind this one's, so that it has no wait between them.
                let mut next = None;
                let waited = loop {
                    let look = more && next.is_none() && held.is_none();
                    match guarded(|| F::wait(&drawer, &flight, if look { LOOK } else { Duration::MAX })) {
                        Ok(false) => {}
                        other => break other.map(|_| ()),
                    }
                    match next_rx.try_recv() {
                        Ok(r) => match follow(r, &flight) {
                            Ok(n) => next = Some(n),
                            Err(r) => held = Some(r),
                        },
                        Err(mpsc::TryRecvError::Empty) => {}
                        Err(mpsc::TryRecvError::Disconnected) => more = false,
                    }
                };
                let r = waited.and_then(|()| guarded(|| F::end(&drawer, flight, &mut taken.job.image, RegDump(&taken.job.regs))));
                hand(taken, r);
                match next {
                    // The frame behind it is the one on its way now: its image is
                    // made whole, as the drawer's `end` expects it.
                    Some((mut t, Ok(f))) => match guarded(|| F::fill_hole(&drawer, &mut t.job.image)) {
                        Ok(()) => flying = Some((t, f)),
                        Err(e) => {
                            let _ = guarded(|| F::end(&drawer, f, &mut t.job.image, RegDump(&t.job.regs)));
                            hand(t, Err(e));
                        }
                    },
                    Some((t, Err(e))) => hand(t, Err(e)),
                    None => {}
                }
            }
        })?;
        match up_rx.recv() {
            Ok(Ok(())) => Ok(Self { tx: Some(tx), threads: vec![first, second], shared, console: Mutex::default(), inline, overlap }),
            Ok(Err(e)) => anyhow::bail!("{e}"),
            Err(_) => anyhow::bail!("the render thread ended as it started"),
        }
    }

    /// A stand-in with no thread, for the moment a save state is read: the run's own
    /// worker takes its place ([`crate::system::System::load_state`]).
    pub fn none() -> Self {
        Self { tx: None, threads: Vec::new(), shared: Arc::new(Shared { spare: Mutex::new(Vec::new()), time: Mutex::new(Time::default()) }), console: Mutex::default(), inline: false, overlap: false }
    }

    /// `STARTRENDER` with VRAM as it is now and the PVR registers `regs`: the
    /// framebuffer write is left with `vram` as a late one. Returns where the render's
    /// work count will be.
    pub fn render(&self, vram: &mut Vram, regs: RegDump<'_>) -> Arc<Counted> {
        let mut con = self.console.lock().unwrap();
        // The frame before this one is part of what this one reads, and may still be on
        // its way: then it is what the copy lacks (no frame before that one may be). It
        // lands here first if it is done already, if it could be anywhere in VRAM, or if
        // frames are not to overlap.
        vram.settle_but_last();
        let on_its_way = self.overlap
            && !self.inline
            && vram.last_late().is_some_and(|span| span != Span::all(0, VRAM_SIZE))
            && con.last.as_ref().is_some_and(|frame| frame.done.lock().unwrap().is_none());
        if !on_its_way {
            vram.settle();
        }
        let hole = vram.last_late();
        let t0 = Instant::now();
        // An image not in use is VRAM as it was copied for an earlier frame, with that
        // frame in it, which has landed here too: only what was written since (the
        // frame's bytes among it) is copied. (All 8 MB a frame was a sixth of a 60 Hz
        // frame's time on the console's thread, and three times that to hand to the GPU.)
        let (written, changed) = vram.take_changes();
        con.frames += 1;
        let number = con.frames;
        con.log.push_back((number, changed));
        if con.log.len() > LOG {
            con.log.pop_front();
        }
        // (What is copied of the hole is not the frame's bytes, nor looked at before
        // they are put there.)
        let from = vram.bytes_but_late();
        let copy = |to: &mut [u8], a: usize, b: usize| to[a..b].copy_from_slice(&from[a..b]);
        let spare = {
            // (The one copied last has the least to copy.)
            let mut spare = self.shared.spare.lock().unwrap();
            (0..spare.len()).max_by_key(|&i| spare[i].1).map(|i| spare.swap_remove(i))
        };
        let mut image = match spare {
            Some((mut image, of)) if of + 1 >= con.log[0].0 => {
                let mut stale: Changed = [0; _];
                for (_, c) in con.log.iter().filter(|(n, _)| *n > of) {
                    for (s, c) in stale.iter_mut().zip(c) {
                        *s |= c;
                    }
                }
                let to = image.as_bytes_mut();
                for (a, b) in spans(&stale) {
                    copy(to, a, b);
                }
                image
            }
            other => {
                let mut image = other.map_or_else(Vram::default, |(image, _)| image);
                copy(image.as_bytes_mut(), 0, VRAM_SIZE);
                image
            }
        };
        image.set_hole(hole);
        let out = Arc::new(Frame { done: Mutex::new(None), ready: Condvar::new() });
        let counted = Arc::new(Counted::default());
        let job = Job { counted: counted.clone(), image, changed: written, regs: regs.0.into(), out: out.clone() };
        self.tx.as_ref().unwrap().send(job).expect("the render thread is gone");
        self.shared.time.lock().unwrap().snapshot += t0.elapsed();
        vram.defer(fb_bytes(regs), Box::new(Pending { out: out.clone(), span: fb_bytes(regs), number, shared: self.shared.clone() }));
        con.last = Some(out);
        if self.inline {
            vram.settle();
        }
        counted
    }

    /// The console's thread waited `d` for a render's count.
    pub fn waited_for_count(&self, d: Duration) {
        self.shared.time.lock().unwrap().count_wait += d;
    }

    pub fn time(&self) -> Time {
        *self.shared.time.lock().unwrap()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The threads end when their channels do, the first's and then the second's,
        // after any frame they are on; the renderer and its device go with them.
        self.tx = None;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// A frame's write to the framebuffer, on its way.
struct Pending {
    out: Arc<Frame>,
    span: Span,
    /// Which frame it is ([`Console::frames`] when it started).
    number: u64,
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
        self.span.copy(image.bytes_but_late(), data);
        self.shared.spare.lock().unwrap().push((image, self.number));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use accucast_core::pvr_regs as r;

    /// A stand-in for the renderer that keeps what the worker relies on: a count and a
    /// preparation that read the image (a few words where `PARAM_BASE` says), and a
    /// drawer with a device copy of VRAM kept up to date from the pages it is told have
    /// changed, which draws a frame that turns on every byte of that copy, the registers
    /// and the preparation, taking a while over it.
    struct Fake;

    struct Device {
        vram: std::cell::RefCell<Vec<u8>>,
        kept: std::cell::Cell<bool>,
        last: std::cell::Cell<Option<Span>>,
        /// When what has been begun will have been drawn.
        free: std::cell::Cell<Instant>,
    }

    /// A frame begun: its preparation, when it will have been drawn, whether its work
    /// was all handed over at once (as another's can then be behind it), and the pages
    /// it brought behind the frame before.
    struct Flying {
        p: [u32; 4],
        until: Instant,
        open: bool,
        staged: Option<Vec<(usize, Vec<u8>)>>,
    }

    fn words(image: &Vram, regs: RegDump<'_>) -> [u32; 4] {
        std::array::from_fn(|k| image.read32_64(regs.get(r::PARAM_BASE) + 4 * k as u32))
    }

    fn mix(h: &mut u64, x: u64) {
        *h = (*h ^ x).wrapping_mul(0x100_0000_01B3);
    }

    impl Frames for Fake {
        type Prepared = [u32; 4];
        type Drawer = Device;
        type Flight = Flying;
        fn count(image: &Vram, regs: RegDump<'_>) -> crate::timing::Work {
            crate::timing::Work { display_line: words(image, regs)[3], ..Default::default() }
        }
        fn prepare(image: &Vram, regs: RegDump<'_>) -> [u32; 4] {
            words(image, regs)
        }
        fn discard(_: [u32; 4]) {}
        fn drawer() -> Result<Device> {
            Ok(Device { vram: vec![0; VRAM_SIZE].into(), kept: false.into(), last: None.into(), free: Instant::now().into() })
        }
        fn fill_hole(d: &Device, image: &mut Vram) -> Result<()> {
            let Some(hole) = image.hole() else { return Ok(()) };
            anyhow::ensure!(d.last.get() == Some(hole), "the hole is not the last frame's");
            hole.copy(&d.vram.borrow(), image.as_bytes_mut());
            image.set_hole(None);
            Ok(())
        }
        fn begin(d: &Device, image: &Vram, regs: RegDump<'_>, p: [u32; 4], _: Duration, changed: &Changed, ahead: Option<&Flying>) -> Result<Result<Flying, [u32; 4]>> {
            let mut h = 0xCBF2_9CE4_8422_2325u64;
            p.into_iter().chain([regs.get(r::FB_W_SOF1), regs.get(r::FB_Y_CLIP)]).for_each(|w| mix(&mut h, w as u64));
            // (Some frames' work is not all handed over at once: none is begun behind
            // those, nor they behind any.)
            let open = (h >> 20) % 4 != 0;
            let bytes = image.bytes_but_late();
            let staged = match ahead {
                Some(a) if open && a.open => Some(spans(changed).map(|(a, b)| (a, bytes[a..b].to_vec())).collect()),
                Some(_) => return Ok(Err(p)),
                None => {
                    anyhow::ensure!(image.hole().is_none(), "the image has a hole");
                    let mut device = d.vram.borrow_mut();
                    if d.kept.replace(false) {
                        for (a, b) in spans(changed) {
                            device[a..b].copy_from_slice(&bytes[a..b]);
                        }
                    } else {
                        device.copy_from_slice(bytes);
                    }
                    None
                }
            };
            // (Longer than the console's thread takes to its next step and than `end`
            // takes over the frame before, some of the time; and after the frame ahead.)
            let until = d.free.get().max(Instant::now()) + Duration::from_micros(h % 12000);
            d.free.set(until);
            Ok(Ok(Flying { p, until, open, staged }))
        }
        fn wait(_: &Device, f: &Flying, timeout: Duration) -> Result<bool> {
            let left = f.until.saturating_duration_since(Instant::now());
            std::thread::sleep(left.min(timeout));
            Ok(left <= timeout)
        }
        fn end(d: &Device, f: Flying, image: &mut Vram, regs: RegDump<'_>) -> Result<Stats> {
            anyhow::ensure!(image.hole().is_none(), "the image has a hole");
            anyhow::ensure!(Instant::now() >= f.until, "ended before it was drawn");
            let mut device = d.vram.borrow_mut();
            let image = image.as_bytes_mut();
            // (What it brought behind the frame before goes in after that frame.)
            for (a, bytes) in f.staged.iter().flatten() {
                device[*a..*a + bytes.len()].copy_from_slice(bytes);
            }
            // (The device's copy is the image: what it was told has changed is all that has.)
            anyhow::ensure!(*device == *image, "the device's copy of VRAM is not the image");
            let mut h = 0xCBF2_9CE4_8422_2325u64;
            device.chunks_exact(8).for_each(|c| mix(&mut h, u64::from_le_bytes(c.try_into().unwrap())));
            f.p.into_iter().chain([regs.get(r::FB_W_SOF1), regs.get(r::FB_Y_CLIP)]).for_each(|w| mix(&mut h, w as u64));
            let span = fb_bytes(regs);
            for o in (span.start..span.end).step_by(4).filter(|&o| span.meets(o, 4)) {
                device[o..o + 4].copy_from_slice(&((h >> 16) as u32 ^ o as u32).to_le_bytes());
            }
            image[span.start..span.end].copy_from_slice(&device[span.start..span.end]);
            d.kept.set(true);
            d.last.set(Some(span));
            Ok(Stats::default())
        }
    }

    /// A render of `rows` rows at `base` (32-bit path: bank 0 below 4 MB), with its
    /// parameters at `params` (64-bit layout).
    fn regs(base: u32, rows: u32, params: u32) -> Vec<u8> {
        let mut regs = vec![0u8; r::PVR_REG_DUMP_SIZE];
        let mut set = |o: u32, v: u32| regs[o as usize..o as usize + 4].copy_from_slice(&v.to_le_bytes());
        set(r::FB_W_CTRL, 1);
        set(r::FB_W_SOF1, base);
        set(r::FB_W_LINESTRIDE, 640 * 2 / 8);
        set(r::FB_X_CLIP, 639 << 16);
        set(r::FB_Y_CLIP, (rows - 1) << 16);
        set(r::PARAM_BASE, params);
        regs
    }

    /// Frames started with the one before still on its way leave VRAM, at every read and
    /// at the end, as frames each drawn inside its `STARTRENDER` do: a console's writes,
    /// reads and renders in any order, to the two framebuffers a game flips between (the
    /// same stretch of VRAM, a bank each), to one of them over and over, and elsewhere;
    /// with the parameters now and then where the frame before was drawn.
    #[test]
    fn frames_begun_beside_the_one_before_are_the_same_frames() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        // (Drawn inside the write, then begun beside the frame before.)
        let mut sides: Vec<(Worker, Vram)> = [(true, false), (false, true)].map(|(inline, overlap)| (Worker::start::<Fake>(inline, overlap).unwrap(), Vram::new())).into();
        // The framebuffers: two that share a stretch (a bank each), one apart, one on
        // the 64-bit path. Their spans, as the worker has them.
        let bases = [0x20_0000, 0x60_0000, 0x10_0000, 0x0130_0000];
        let span_of = |k: usize, rows: u32| fb_bytes(RegDump(&regs(bases[k], rows, 0)));
        assert_eq!((span_of(0, 480), span_of(1, 480)), (Span::lane(0x40_0000, 0x52_C000, 0), Span::lane(0x40_0000, 0x52_C000, 1)));
        assert_eq!(span_of(3, 8).lane, None);
        let mut last = 0;
        for step in 0..600 {
            let op = next(10);
            // Somewhere in a framebuffer, in the parameters, or anywhere.
            let place = |next: &mut dyn FnMut(u64) -> u64| match next(4) {
                0 => 0x40_0000 + next(0x12_C000) as usize,
                1 => 0x20_0000 + next(0x4_0000) as usize,
                2 => 0x70_0000 + next(0x1000) as usize,
                _ => next(VRAM_SIZE as u64 - 64) as usize,
            };
            match op {
                0..=3 => {
                    // The console writes.
                    // (Half of the writes within a word: one beside a frame on its way,
                    // in the other bank's words, does not wait for it.)
                    let (o, n, v) = if next(2) == 0 { (place(&mut next) & !3, 1 + next(4) as usize, next(256) as u8) } else { (place(&mut next), 1 + next(48) as usize, next(256) as u8) };
                    for (_, vram) in &mut sides {
                        vram.at(o, n).iter_mut().enumerate().for_each(|(i, b)| *b = v.wrapping_add(i as u8));
                    }
                }
                4..=5 => {
                    // It reads: the same bytes either way.
                    let (o, n) = (place(&mut next) & !3, 4 << next(3));
                    let read: Vec<Vec<u8>> = sides.iter_mut().map(|(_, vram)| vram.peek(o, n).to_vec()).collect();
                    assert_eq!(read[0], read[1], "step {step}: {n} bytes at {o:#x}");
                }
                _ => {
                    // A render: mostly to the other framebuffer of the pair, its
                    // parameters mostly clear of every framebuffer.
                    let k = match next(8) {
                        0 => 2,
                        1 => 3,
                        2 => last,
                        _ => (last == 0) as usize,
                    };
                    last = if k < 2 { k } else { last };
                    let params = match next(6) {
                        0 => 0x40_0000 + (next(0x12_0000) as u32 & !3),
                        _ => 0x70_0000 + (next(0x400) as u32 & !3),
                    };
                    let regs = regs(bases[k], [480, 240, 8][next(3) as usize], params);
                    let counts: Vec<u32> = sides.iter_mut().map(|(worker, vram)| worker.render(vram, RegDump(&regs)).take().display_line).collect();
                    assert_eq!(counts[0], counts[1], "step {step}: the count");
                }
            }
        }
        let (overlapped, redone, behind) = (sides[1].0.time().overlapped, sides[1].0.time().redone, sides[1].0.time().behind);
        for (_, vram) in &mut sides {
            vram.settle();
        }
        assert!(sides[0].1.as_bytes() == sides[1].1.as_bytes(), "VRAM at the end");
        // (Both ways were tried: frames begun beside the one before, some of them made
        // again; and none where frames are drawn inside their writes.)
        assert!(overlapped > 20 && redone > 0 && redone < overlapped, "{overlapped} beside the one before, {redone} made again");
        // (And frames handed over behind the one before, though not all of them.)
        assert!(behind > 10 && behind < overlapped, "{behind} of {overlapped} behind the one before");
        assert_eq!(sides[0].0.time().overlapped, 0);
    }
}
