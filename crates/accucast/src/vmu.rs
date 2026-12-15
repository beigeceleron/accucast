//! The VMUs' screens at a moment, for the VMU windows (`gui/vmu.rs`).
//!
//! [`of`] reads one off the machine: the picture the program last sent the VMU in a
//! controller's first slot (the one at its front, whose screen the player sees) and its
//! beeper's word, as the device holds them ([`MapleDevice::screen`]). Reading reaches
//! nothing the console computes with. The newest reading of each port is kept
//! ([`publish`]) for a reader that asks whether there is one newer than it has
//! ([`newer`]): a run with a window publishes whenever what it reads has changed
//! ([`publish_all`]), and the window asks for one while the console is paused.
//!
//! [`MapleDevice::screen`]: accucast_core::maple::MapleDevice::screen

use accucast_core::machine::Machine;
pub use accucast_core::maple::vmu::Screen;
use accucast_pvr::system::System;
use std::sync::Mutex;

/// The console's controller ports, A to D.
pub const PORTS: usize = 4;

/// A port's letter.
pub fn letter(port: usize) -> char {
    (b'A' + port as u8) as char
}

/// What the VMU in the first slot of `port`'s controller shows now; `None` with no VMU
/// there.
pub fn of(m: &mut Machine<System>, port: usize) -> Option<Screen> {
    m.mem().dc.maple.slots[port][0].as_deref()?.screen()
}

/// Each port's newest reading (a console's, with a VMU there or without) and its number
/// (0: none yet).
struct Readings([(u64, Option<Option<Screen>>); PORTS]);

impl Readings {
    const fn new() -> Self {
        Readings([(0, None); PORTS])
    }

    /// Keep `s` as `port`'s newest reading, if it is not what the newest already is.
    fn publish(&mut self, port: usize, s: Option<Screen>) {
        let l = &mut self.0[port];
        if l.1 != Some(s) {
            *l = (l.0 + 1, Some(s));
        }
    }

    /// `port`'s newest reading and its number, if it is not number `have`.
    fn newer(&self, port: usize, have: u64) -> Option<(u64, Option<Screen>)> {
        let l = self.0[port];
        l.1.filter(|_| l.0 != have).map(|s| (l.0, s))
    }
}

static LATEST: Mutex<Readings> = Mutex::new(Readings::new());

/// Keep `s` as `port`'s newest reading, if it is not what the newest already is.
pub fn publish(port: usize, s: Option<Screen>) {
    LATEST.lock().unwrap_or_else(|e| e.into_inner()).publish(port, s);
}

/// Every port's reading of `m` ([`publish`]).
pub fn publish_all(m: &mut Machine<System>) {
    for port in 0..PORTS {
        publish(port, of(m, port));
    }
}

/// `port`'s newest reading and its number, if it is not number `have`.
pub fn newer(port: usize, have: u64) -> Option<(u64, Option<Screen>)> {
    LATEST.lock().unwrap_or_else(|e| e.into_inner()).newer(port, have)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reading is new once: the same again is not, another is; and a port's readings
    /// are its own.
    #[test]
    fn a_reading_is_new_when_it_differs() {
        let screen = |b: u8, beep: u32| Some(Screen { lcd: [b; 192], beep });
        let mut r = Readings::new();
        assert_eq!(r.newer(3, 0), None);
        r.publish(3, screen(1, 0));
        let (n, s) = r.newer(3, 0).unwrap();
        assert_eq!(s, screen(1, 0));
        assert_eq!(r.newer(3, n), None);
        r.publish(3, screen(1, 0));
        assert_eq!(r.newer(3, n), None);
        r.publish(3, screen(1, 7));
        let (m, s) = r.newer(3, n).unwrap();
        assert!(m > n && s == screen(1, 7));
        r.publish(3, screen(2, 7));
        let (k, s) = r.newer(3, m).unwrap();
        assert!(k > m && s == screen(2, 7));
        // A console without a VMU there is a reading too.
        r.publish(3, None);
        assert_eq!(r.newer(3, k).map(|r| r.1), Some(None));
        // Another port's: none yet, then its own.
        assert_eq!(r.newer(2, 0), None);
        r.publish(2, screen(9, 0));
        assert_eq!(r.newer(2, 0).map(|r| r.1), Some(screen(9, 0)));
        assert_eq!(r.newer(3, k).map(|r| r.1), Some(None));
        assert_eq!((letter(0), letter(3)), ('A', 'D'));
    }

    /// The program's own readings: what is published is there to be read. (Other tests
    /// run consoles that publish too, so only that some reading is there.)
    #[test]
    fn the_programs_readings_are_kept() {
        publish(1, Some(Screen { lcd: [3; 192], beep: 0 }));
        assert!(newer(1, 0).is_some());
    }
}
