//! Ctrl-C for a run with no window: the first asks the run to end where it is, so that what a
//! run does at its end is done (a VMU card and a recording saved, the report); a second one
//! ends the program at once, as it would have.

use std::sync::atomic::{AtomicBool, Ordering};

static ASKED: AtomicBool = AtomicBool::new(false);

/// Whether Ctrl-C has been pressed since [`watch`].
pub fn asked() -> bool {
    ASKED.load(Ordering::Relaxed)
}

/// From here on the first Ctrl-C only sets [`asked`].
#[cfg(unix)]
pub fn watch() {
    extern "C" fn on(_: libc::c_int) {
        ASKED.store(true, Ordering::Relaxed);
    }
    // SAFETY: the handler only stores to an atomic; SA_RESETHAND puts the default back for
    // the next one.
    unsafe {
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = on as extern "C" fn(libc::c_int) as libc::sighandler_t;
        a.sa_flags = libc::SA_RESETHAND | libc::SA_RESTART;
        libc::sigemptyset(&mut a.sa_mask);
        libc::sigaction(libc::SIGINT, &a, std::ptr::null_mut());
    }
}

#[cfg(windows)]
pub fn watch() {
    type Handler = unsafe extern "system" fn(u32) -> i32;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    }
    /// Handled (1), or left to the default, which ends the program (0).
    unsafe extern "system" fn on(event: u32) -> i32 {
        const CTRL_C: u32 = 0;
        (event == CTRL_C && !ASKED.swap(true, Ordering::Relaxed)) as i32
    }
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        SetConsoleCtrlHandler(Some(on), 1);
    }
}

#[cfg(not(any(unix, windows)))]
pub fn watch() {}
