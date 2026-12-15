//! What the program says: to the terminal (stderr), and kept, so that the window can show
//! it too (`gui/output.rs`; a window started from a desktop has no terminal).
//!
//! [`say!`] stands where `eprintln!` would: the console's serial output, what was booted
//! and saved, how fast the host runs it, what went wrong. The last [`KEEP`] lines are
//! kept, each with its number counted from the program's start, so a reader asks for the
//! lines since the last one it has ([`since`]). What other crates and programs write to
//! stderr themselves (the core's debugging prints, ffmpeg) is not here.

use std::collections::VecDeque;
use std::sync::Mutex;

/// Lines kept: the oldest go first.
pub const KEEP: usize = 20_000;

struct Kept {
    lines: VecDeque<String>,
    /// The number of the line after the last.
    next: u64,
}

static KEPT: Mutex<Kept> = Mutex::new(Kept { lines: VecDeque::new(), next: 0 });

/// Print a line (or several) to stderr and keep it.
pub fn say(text: std::fmt::Arguments) {
    let text = text.to_string();
    eprintln!("{text}");
    keep(&text);
}

fn keep(text: &str) {
    let mut k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    for line in text.lines() {
        if k.lines.len() == KEEP {
            k.lines.pop_front();
        }
        k.lines.push_back(line.to_string());
        k.next += 1;
    }
}

/// Give `each` the lines kept from number `from` on (the first is 0), oldest first, and
/// return the number to ask from next time. Lines no longer kept are passed over.
pub fn since(from: u64, mut each: impl FnMut(&str)) -> u64 {
    let k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let first = k.next - k.lines.len() as u64;
    for line in k.lines.iter().skip(from.saturating_sub(first) as usize) {
        each(line);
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
            let next = since(from, |l| got.extend(l.strip_prefix("log-test ").map(String::from)));
            (got, next)
        };
        let (_, at) = mine(0);
        keep("log-test one\nlog-test two");
        let (got, at) = mine(at);
        assert_eq!(got, ["one", "two"]);
        keep("log-test three");
        let (got, at) = mine(at);
        assert_eq!(got, ["three"]);
        assert_eq!(mine(at).0, Vec::<String>::new());
        // From before the oldest line kept: what is kept, and no more.
        for i in 0..KEEP + 5 {
            keep(&format!("log-test n{i}"));
        }
        let (got, _) = mine(at);
        assert!(got.len() <= KEEP && got.last().map(String::as_str) == Some(&format!("n{}", KEEP + 4)[..]));
    }
}
