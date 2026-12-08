//! Handing finished fields from the emulation thread to whoever shows them.
//!
//! [`frames`] makes a triple buffer of [`Shown`] fields: the emulation thread's
//! [`Publisher`] (a [`Display`]) copies each field into the slot it owns and swaps it with
//! the middle one; the present thread's [`Latest`] swaps the middle one for its own when a
//! newer field is there. Neither waits for the other, a slow reader only misses fields,
//! and the slots' buffers are reused, so after the first fields of a size nothing is
//! allocated. The emulator only writes: nothing comes back to the machine.
//!
//! There is one publisher at a time. When it is dropped (its machine is gone), the
//! [`Waker`] hands out another on the same buffer, for the next machine the window boots.
//!
//! [`Fanout`] sends each field to several displays (a recording and a window), all of
//! them the same bytes.

#![cfg_attr(not(feature = "gui"), allow(dead_code))]

use accucast_core::display::{Display, Frame};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Duration;

/// One field as the display controller showed it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub frame: Frame,
    /// Fields shown before this one since the display was attached (0 for the first).
    pub field: u64,
    /// The CPU cycle the field ended at.
    pub cycle: u64,
    /// Fields per second at the time.
    pub rate: f64,
}

/// The middle slot's index, and this bit when it holds a field the reader has not taken.
const FRESH: u8 = 4;

/// No publisher's slot is free: one is publishing.
const TAKEN: u8 = 0xFF;

struct Slots {
    slot: [UnsafeCell<Shown>; 3],
    middle: AtomicU8,
    /// Fields published.
    published: AtomicU64,
    /// The reader's thread, woken when a field is published.
    reader: OnceLock<Thread>,
    /// The slot a dropped publisher owned, for the next one; [`TAKEN`] while one lives.
    spare: AtomicU8,
}

// Each slot is owned by one side at a time: the publisher's, the reader's, or the middle
// one, which only the atomic swap hands over (release by the side giving it, acquire by
// the side taking it).
unsafe impl Sync for Slots {}

/// The two ends of a new triple buffer.
pub fn frames() -> (Publisher, Latest) {
    let slots = Arc::new(Slots { slot: Default::default(), middle: AtomicU8::new(1), published: AtomicU64::new(0), reader: OnceLock::new(), spare: AtomicU8::new(TAKEN) });
    (Publisher { slots: slots.clone(), back: 0 }, Latest { slots, front: 2 })
}

/// The emulation thread's end: a [`Display`] publishing each field.
pub struct Publisher {
    slots: Arc<Slots>,
    back: u8,
}

impl Display for Publisher {
    fn field(&mut self, frame: &Frame, cycle: u64, rate: f64) {
        let field = self.slots.published.load(Ordering::Relaxed);
        // SAFETY: `back` is this side's slot until the swap below hands it over.
        let s = unsafe { &mut *self.slots.slot[self.back as usize].get() };
        s.frame.width = frame.width;
        s.frame.height = frame.height;
        s.frame.rgb.clear();
        s.frame.rgb.extend_from_slice(&frame.rgb);
        (s.field, s.cycle, s.rate) = (field, cycle, rate);
        self.back = self.slots.middle.swap(self.back | FRESH, Ordering::AcqRel) & 3;
        self.slots.published.store(field + 1, Ordering::Relaxed);
        if let Some(t) = self.slots.reader.get() {
            t.unpark();
        }
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.slots.spare.store(self.back, Ordering::Release);
    }
}

/// The present thread's end: the newest field published.
pub struct Latest {
    slots: Arc<Slots>,
    front: u8,
}

impl Latest {
    /// The newest field if one was published since the last call, else `None`.
    pub fn take(&mut self) -> Option<&Shown> {
        if self.slots.middle.load(Ordering::Acquire) & FRESH == 0 {
            return None;
        }
        self.front = self.slots.middle.swap(self.front, Ordering::AcqRel) & 3;
        Some(self.current())
    }

    /// The field taken last (an empty frame before the first).
    pub fn current(&self) -> &Shown {
        // SAFETY: `front` is this side's slot until `take` hands it back.
        unsafe { &*self.slots.slot[self.front as usize].get() }
    }

    /// Wait until a field is published or `timeout` passes (or a spurious wake-up: callers
    /// check with [`Latest::take`]). [`Latest::wake`] ends the wait early.
    pub fn wait(&self, timeout: Duration) {
        let _ = self.slots.reader.set(std::thread::current());
        if self.slots.middle.load(Ordering::Acquire) & FRESH == 0 {
            std::thread::park_timeout(timeout);
        }
    }

    /// A handle that ends the reader's [`Latest::wait`] (for news other than a field, such
    /// as a resize), once the reader has waited at least once.
    pub fn waker(&self) -> Waker {
        Waker(self.slots.clone())
    }
}

/// Ends the reader's wait ([`Latest::waker`]).
#[derive(Clone)]
pub struct Waker(Arc<Slots>);

impl Waker {
    pub fn wake(&self) {
        if let Some(t) = self.0.reader.get() {
            t.unpark();
        }
    }

    /// A publisher for the next machine, once the last one has been dropped (else `None`).
    /// Its fields carry on the numbering.
    pub fn publisher(&self) -> Option<Publisher> {
        let back = self.0.spare.swap(TAKEN, Ordering::AcqRel);
        (back != TAKEN).then(|| Publisher { slots: self.0.clone(), back })
    }
}

/// Sends each field to every display in it, in order, the same frame to each.
pub struct Fanout(pub Vec<Box<dyn Display>>);

impl Display for Fanout {
    fn field(&mut self, frame: &Frame, cycle: u64, rate: f64) {
        for d in &mut self.0 {
            d.field(frame, cycle, rate);
        }
    }
}

/// With `ACCUCAST_FRAME_LOG=DIR`, a display writing every field the scan produces to
/// `DIR/scanned.txt` (field, cycle, size, [`frame_hash`] per line), for comparing runs and
/// the window's `presented.txt` against them.
pub fn scan_log() -> anyhow::Result<Option<Box<dyn Display>>> {
    let Some(dir) = std::env::var_os("ACCUCAST_FRAME_LOG").map(std::path::PathBuf::from) else { return Ok(None) };
    std::fs::create_dir_all(&dir)?;
    let out = std::io::BufWriter::new(std::fs::File::create(dir.join("scanned.txt"))?);
    Ok(Some(Box::new(ScanLog { out, field: 0 })))
}

struct ScanLog {
    out: std::io::BufWriter<std::fs::File>,
    field: u64,
}

impl Display for ScanLog {
    fn field(&mut self, f: &Frame, cycle: u64, _rate: f64) {
        use std::io::Write;
        let _ = writeln!(self.out, "{} {cycle} {}x{} {:016x}", self.field, f.width, f.height, frame_hash(f));
        self.field += 1;
    }
}

/// FNV-1a over a frame's size and pixels: for checking that two paths saw the same field.
pub fn frame_hash(f: &Frame) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in (f.width as u64).to_le_bytes().into_iter().chain((f.height as u64).to_le_bytes()).chain(f.rgb.iter().copied()) {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01B3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn frame(w: usize, h: usize, seed: u8) -> Frame {
        Frame { width: w, height: h, rgb: (0..w * h * 3).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect() }
    }

    #[test]
    fn reader_gets_the_newest_field_once() {
        let (mut p, mut l) = frames();
        assert!(l.take().is_none());
        assert_eq!(l.current().frame, Frame::default());
        p.field(&frame(4, 3, 1), 100, 59.94);
        p.field(&frame(4, 3, 2), 200, 59.94);
        let s = l.take().unwrap();
        assert_eq!((s.field, s.cycle, &s.frame), (1, 200, &frame(4, 3, 2)));
        assert!(l.take().is_none());
        assert_eq!(l.current().frame, frame(4, 3, 2));
        // The mode changes: the next field is another size.
        p.field(&frame(2, 2, 3), 300, 50.0);
        assert_eq!(l.take().unwrap().frame, frame(2, 2, 3));
        assert_eq!(l.slots.published.load(Ordering::Relaxed), 3);
    }

    /// The slots' buffers are reused: once each has held the largest size, publishing
    /// allocates nothing.
    #[test]
    fn publishing_reuses_the_buffers() {
        let (mut p, mut l) = frames();
        let big = frame(64, 48, 0);
        for i in 0..6 {
            p.field(&big, i, 60.0);
            l.take();
        }
        let ptrs = |l: &Latest| -> Vec<(*const u8, usize)> {
            l.slots.slot.iter().map(|s| unsafe { ((*s.get()).frame.rgb.as_ptr(), (*s.get()).frame.rgb.capacity()) }).collect()
        };
        let before = ptrs(&l);
        for i in 0..30u8 {
            let f = if i % 3 == 0 { frame(32, 24, i) } else { frame(64, 48, i) };
            p.field(&f, i as u64, 60.0);
            if i % 2 == 0 {
                assert_eq!(l.take().unwrap().frame, f);
            }
        }
        assert_eq!(ptrs(&l), before);
    }

    /// The machine goes and another comes (the window boots again): the next publisher
    /// exists only once the last is dropped, and the reader gets its fields as before.
    #[test]
    fn a_new_publisher_once_the_last_is_gone() {
        let (mut p, mut l) = frames();
        let w = l.waker();
        assert!(w.publisher().is_none());
        p.field(&frame(4, 3, 1), 100, 59.94);
        assert_eq!(l.take().unwrap().frame, frame(4, 3, 1));
        p.field(&frame(4, 3, 2), 200, 59.94);
        drop(p);
        let mut q = w.publisher().unwrap();
        assert!(w.publisher().is_none());
        // The field the last machine published before it went is still there to show.
        assert_eq!(l.take().unwrap().frame, frame(4, 3, 2));
        for i in 3..10u8 {
            q.field(&frame(2, 2, i), i as u64, 59.94);
            let s = l.take().unwrap();
            assert_eq!((s.field, &s.frame), (i as u64 - 1, &frame(2, 2, i)));
        }
        drop(q);
        assert!(w.publisher().is_some());
    }

    /// A publisher on another thread, as the emulation thread is: every field the reader
    /// takes is whole (the bytes of the field it is labelled with), and they come in order.
    #[test]
    fn fields_cross_threads_whole_and_in_order() {
        let (mut p, mut l) = frames();
        let n = 2000u64;
        let t = std::thread::spawn(move || {
            for i in 0..n {
                let f = frame(16, 8, i as u8);
                p.field(&f, i * 10, 60.0);
            }
        });
        let mut last = None;
        let mut seen = 0;
        while last != Some(n - 1) {
            l.wait(Duration::from_millis(10));
            if let Some(s) = l.take() {
                assert_eq!(s.frame, frame(16, 8, s.field as u8));
                assert_eq!(s.cycle, s.field * 10);
                assert!(last.is_none_or(|f| s.field > f));
                last = Some(s.field);
                seen += 1;
            }
        }
        t.join().unwrap();
        assert!(seen >= 1);
    }

    /// What a recording gets, as `video::Recorder` would be given it.
    struct Capture(Arc<Mutex<Vec<(Frame, u64)>>>);

    impl Display for Capture {
        fn field(&mut self, frame: &Frame, cycle: u64, _rate: f64) {
            self.0.lock().unwrap().push((frame.clone(), cycle));
        }
    }

    /// A recording and a window fed through one fan-out get the same bytes for every field.
    #[test]
    fn fanout_gives_the_window_what_the_recording_gets() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let (p, mut l) = frames();
        let mut fan = Fanout(vec![Box::new(Capture(got.clone())), Box::new(p)]);
        for i in 0..20u8 {
            let f = if i < 5 { frame(8, 6, i) } else { frame(10, 4, i) };
            fan.field(&f, i as u64 * 1000, 59.94);
            let shown = l.take().unwrap();
            let (rec, cycle) = got.lock().unwrap().last().cloned().unwrap();
            assert_eq!(shown.frame, rec);
            assert_eq!(shown.cycle, cycle);
            assert_eq!(frame_hash(&shown.frame), frame_hash(&rec));
        }
        assert_eq!(got.lock().unwrap().len(), 20);
    }
}
