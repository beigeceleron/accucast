//! What the program says: to the terminal (stderr), and kept, so that the window can show
//! it too (`gui/output.rs`; a window started from a desktop has no terminal).
//!
//! [`say!`] stands where `eprintln!` would: what was booted and saved, how fast the host
//! runs it, what went wrong. What the console sends down its serial port goes through
//! [`serial`]: to the terminal among the rest, and kept as the console's own
//! ([`Source`]), so the window can show the two apart. The last [`KEEP`] lines are
//! kept, each with its number counted from the program's start, so a reader asks for the
//! lines since the last one it has ([`since`]). What other crates and programs write to
//! stderr themselves (the core's debugging prints, ffmpeg) is not here.

use std::collections::VecDeque;
use std::sync::Mutex;

/// Lines kept: the oldest go first.
pub const KEEP: usize = 20_000;

/// Whose a line is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// The emulator's own.
    Accucast,
    /// The emulated console's, sent down its serial port, or by a program started with
    /// `--elf` to dcload's console.
    Serial,
}

struct Kept {
    lines: VecDeque<(Source, String)>,
    /// The number of the line after the last.
    next: u64,
}

static KEPT: Mutex<Kept> = Mutex::new(Kept { lines: VecDeque::new(), next: 0 });

/// Print a line (or several) to stderr and keep it.
pub fn say(text: std::fmt::Arguments) {
    let text = text.to_string();
    eprintln!("{text}");
    keep(Source::Accucast, &text);
}

/// A line the console sent down its serial port, complete at `seconds` of console time:
/// to stderr as `  serial <seconds> s: <line>`, and kept as the console's.
pub fn serial(seconds: f64, line: &str) {
    eprintln!("  serial {seconds:9.4} s: {line}");
    keep(Source::Serial, &format!("{seconds:9.4} s: {line}"));
}

/// A line a program wrote to dcload's console, complete at `seconds`: kept as the console's.
/// (The program's output goes to stdout itself, as it is written.)
pub fn program(seconds: f64, line: &str) {
    keep(Source::Serial, &format!("{seconds:9.4} s: {line}"));
}

fn keep(source: Source, text: &str) {
    let mut k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    for line in text.lines() {
        if k.lines.len() == KEEP {
            k.lines.pop_front();
        }
        k.lines.push_back((source, line.to_string()));
        k.next += 1;
    }
}

/// Give `each` the lines kept from number `from` on (the first is 0), oldest first, and
/// return the number to ask from next time. Lines no longer kept are passed over.
pub fn since(from: u64, mut each: impl FnMut(Source, &str)) -> u64 {
    let k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let first = k.next - k.lines.len() as u64;
    for (source, line) in k.lines.iter().skip(from.saturating_sub(first) as usize) {
        each(*source, line);
    }
    k.next
}

/// `eprintln!`, kept for the window's text output as well ([`say`]).
macro_rules! say {
    () => { $crate::log::say(format_args!("")) };
    ($($arg:tt)*) => { $crate::log::say(format_args!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader gets each line once, in order, however often it asks. (Other tests say
    /// things too: only this test's lines are looked at.)
    #[test]
    fn lines_are_read_once_each() {
        let mine = |from: u64| {
            let mut got = Vec::new();
            let next = since(from, |s, l| got.extend(l.strip_prefix("log-test ").filter(|_| s == Source::Accucast).map(String::from)));
            (got, next)
        };
        let (_, at) = mine(0);
        keep(Source::Accucast, "log-test one\nlog-test two");
        let (got, at) = mine(at);
        assert_eq!(got, ["one", "two"]);
        keep(Source::Accucast, "log-test three");
        let (got, at) = mine(at);
        assert_eq!(got, ["three"]);
        assert_eq!(mine(at).0, Vec::<String>::new());
        // From before the oldest line kept: what is kept, and no more.
        for i in 0..KEEP + 5 {
            keep(Source::Accucast, &format!("log-test n{i}"));
        }
        let (got, _) = mine(at);
        assert!(got.len() <= KEEP && got.last().map(String::as_str) == Some(&format!("n{}", KEEP + 4)[..]));
    }

    /// A serial line is kept as the console's, with its time, in its place among the rest.
    #[test]
    fn a_serial_line_is_the_consoles() {
        let mine = |from: u64| {
            let mut got = Vec::new();
            let next = since(from, |s, l| {
                if l.contains("serial-test") {
                    got.push((s, l.to_string()));
                }
            });
            (got, next)
        };
        let (_, at) = mine(0);
        say!("serial-test booted");
        serial(12.5, "serial-test hello");
        let (got, _) = mine(at);
        assert_eq!(got, [(Source::Accucast, "serial-test booted".to_string()), (Source::Serial, "  12.5000 s: serial-test hello".to_string())]);
    }
}
