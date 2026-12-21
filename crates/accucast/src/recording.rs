//! Controller input recordings: writing one as the console runs (`boot --record-input`, the
//! window's "Record input"), and playing one back from what its header says it was recorded
//! on (`accucast play`, "Play input recording"); and the `save` lines of an input script.

use anyhow::{Context, Result};
use accucast_core::machine::Machine;
use accucast_pvr::system::System;
use std::path::PathBuf;

use crate::console::write_state;
use crate::cli::{Cli, Cmd, boot_flags};
use crate::options::{self, Options, Vmu};

/// The `save` lines of an input script (`20.5 save boot.state`, `@4089750000 save
/// boot.state`: the console's state to a file at that console time, [`write_state`]),
/// taken out: the rest is the controller's.
/// A relative path is from the script's folder.
pub(crate) fn state_saves(text: &str, script: &std::path::Path) -> Result<(String, Vec<(u64, PathBuf)>)> {
    let (mut rest, mut saves) = (String::new(), Vec::new());
    for (i, line) in text.lines().enumerate() {
        let words: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
        if let [t, "save", file] = words[..] {
            let at = accucast_core::maple::script::time(t).map_err(|e| anyhow::anyhow!("{}:{}: {e}", script.display(), i + 1))?;
            let file = PathBuf::from(file);
            let file = if file.is_relative() { script.parent().unwrap_or(std::path::Path::new(".")).join(file) } else { file };
            saves.push((at, file));
            rest.push('\n');
        } else {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    saves.sort_by_key(|s| s.0);
    Ok((rest, saves))
}

/// The refresh timer's and the AICA's starting phases (`--refresh-phase`, `--aica-phase`),
/// for an input recording's first lines: the same for every boot of a run.
pub(crate) static PHASES: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();

/// The words of a command line written with [`shell_word`]: split at spaces, `'...'` kept
/// whole, a backslash taking the next character as it is.
fn shell_split(line: &str) -> Result<Vec<String>> {
    let (mut words, mut word, mut quoted) = (Vec::new(), None::<String>, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if !quoted => word.get_or_insert_default().push(chars.next().context("a backslash ends the line")?),
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    anyhow::ensure!(!quoted, "a quote is not closed");
    words.extend(word);
    Ok(words)
}

/// What an input recording was made on, to play it: the settings in the `accucast boot`
/// line of its header ([`record_input_to`] wrote it), on the core `core`, with the script,
/// the state it starts from and the phases as [`Options::replay`]. The script is the file
/// at `path`, wherever the header says it was; the state and the VMU's card are looked for
/// beside it when they are not where the header says (the recording's files moved together).
pub(crate) fn replay_of(path: &std::path::Path, core: &str) -> Result<Options> {
    use clap::Parser;
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let line = text
        .lines()
        .take_while(|l| l.starts_with('#'))
        .find_map(|l| l.trim_start_matches('#').trim().strip_prefix("accucast boot "))
        .with_context(|| format!("{}: no `accucast boot ...` line in its first lines says what it was recorded on (a recording by accucast has one; a script written by hand plays with `boot --input`)", path.display()))?;
    let mut words = shell_split(line).with_context(|| format!("{}: its `accucast boot` line", path.display()))?;
    // How long is not the recording's to say (`S` stands there).
    if let Some(i) = words.iter().position(|w| w == "--seconds") {
        words.drain(i..(i + 2).min(words.len()));
    }
    let cli = Cli::try_parse_from(["accucast", "boot"].into_iter().map(String::from).chain(words)).map_err(|e| anyhow::anyhow!("{}: its `accucast boot` line: {}", path.display(), e.render()))?;
    let Some(Cmd::Boot(a)) = cli.cmd else { anyhow::bail!("{}: its `accucast boot` line is not `boot`'s", path.display()) };
    let (mut o, dev, _) = boot_flags(a, core.into())?;
    anyhow::ensure!(dev.input.is_some(), "{}: its `accucast boot` line has no --input", path.display());
    // A file that is not where the header says, beside the script under its own name.
    let beside = |p: PathBuf| match (p.exists(), p.file_name().map(|n| path.with_file_name(n))) {
        (false, Some(b)) if b.exists() => b,
        _ => p,
    };
    for port in &mut o.ports {
        if let Vmu::Card(p) = &mut port.vmu {
            *p = beside(std::mem::take(p));
        }
    }
    o.replay = Some(options::Replay { input: path.to_path_buf(), state: dev.load_state.map(beside), phases: dev.phases });
    Ok(o)
}

/// Where an input recording stopped, in console seconds: its last `stopped at` line
/// ([`stop_input`] wrote it).
pub(crate) fn recording_end(path: &std::path::Path) -> Option<f64> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|l| l.strip_prefix("# stopped at @")?.split_once("--seconds ")?.1.split_whitespace().next()?.parse().ok())
}

/// The flag that plugs `o`'s controllers in: `--pads` when they are the first ports (as
/// recordings have always had it), else `--ports` and their letters.
fn pads_flag(o: &Options) -> String {
    let n = o.pads();
    if o.ports.iter().take(n).all(|p| p.pad) {
        format!("--pads {n}")
    } else {
        format!("--ports {}", (0..options::PORTS).filter(|&i| o.ports[i].pad).map(options::letter).collect::<String>())
    }
}

/// Where the copy of `port`'s VMU card goes, beside the recording at `path`: `.vmu` for
/// A's (as ever), `.b.vmu` and on for the others'.
fn vmu_copy(path: &std::path::Path, port: usize) -> PathBuf {
    match port {
        0 => path.with_extension("vmu"),
        _ => path.with_extension(format!("{}.vmu", options::letter(port).to_ascii_lowercase())),
    }
}

/// `s` as one word of a shell command.
fn shell_word(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:,@%".contains(c);
    if !s.is_empty() && s.chars().all(plain) { s.to_string() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// Start writing the controllers' input to `path` as an `--input` script
/// (`accucast_core::maple::script::Recorder`), each change at the cycle of the Maple
/// transfer that first read it. Its first lines say how to play it back: the flags of
/// this boot (`o`) that the console's run depends on. From power-on that is the clock's
/// reading and, with a VMU, its card as it is now, copied beside the script (`.vmu`);
/// later, the console's state now, written beside it (`.state`). A recording under way
/// is ended first. What was started, in a line.
pub(crate) fn record_input_to(m: &mut Machine<System>, path: &std::path::Path, o: &Options) -> Result<String> {
    use accucast_core::maple::script::Recorder;
    if let Some(note) = stop_input(m) {
        say!("{note}");
    }
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("making {}", d.display()))?;
    }
    let abs = |p: &std::path::Path| shell_word(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()).display().to_string());
    let now = m.cycles;
    let hz = accucast_core::spg::CPU_HZ as f64;
    let mut flags = format!("--bios {} --flash {}", abs(&o.bios), abs(&o.flash));
    if let Some(d) = &o.disc {
        flags += &format!(" --disc {}", abs(d));
    }
    if let Some(p) = &o.program {
        flags += &format!(" --elf {}", abs(&p.elf));
        if let Some(d) = &p.pc_root {
            flags += &format!(" --pc-root {}", abs(d));
        }
        if !p.dcload {
            flags += " --no-dcload";
        }
    }
    flags += &format!(" --drive {} {}", o.drive, pads_flag(o));
    if o.net.is_none() {
        flags += " --no-bba";
    }
    // The ports with a VMU: A's by `--vmu` and `--vmu-blank` as ever, the others' named.
    let vmus: Vec<usize> = (0..options::PORTS).filter(|&i| *o.ports[i].plugged_vmu() != Vmu::None).collect();
    let state = path.with_extension("state");
    let mut header = String::from("Controller input recorded by accucast: each change at the SH-4 cycle (@cycles, from\npower-on) of the Maple transfer that first read it.\n");
    if now == 0 {
        let d = &mut m.mem().dc;
        flags += &format!(" --clock {}", (d.rtc.count(0) as u64).wrapping_sub(accucast_core::rtc::UNIX_DELTA) & 0xFFFF_FFFF);
        let (refresh, aica) = PHASES.get().copied().unwrap_or_default();
        if refresh != 0 {
            flags += &format!(" --refresh-phase {refresh}");
        }
        if aica != 0 {
            flags += &format!(" --aica-phase {aica}");
        }
        header += "Recorded from power-on.";
        for &i in &vmus {
            // The card as the console found it: the run's own file is written back when
            // the game saves.
            let card: Option<accucast_core::maple::vmu::Card> = d.maple.slots[i][0].as_deref().and_then(|v| accucast_core::state::from_bytes(&v.save()).ok());
            let copy = vmu_copy(path, i);
            if let Some(c) = card {
                std::fs::write(&copy, &c.flash).with_context(|| format!("writing {}", copy.display()))?;
            }
            flags += &match i {
                0 => format!(" --vmu {}", abs(&copy)),
                _ => format!(" --vmu {}={}", options::letter(i), abs(&copy)),
            };
            header += &format!(" The card of the VMU in {}1 as it was then is in {}; a replay in\nwhich the game saves writes that file, so play back from a copy of it.", options::letter(i), copy.display());
        }
        header.push('\n');
    } else {
        // (The state holds the cards.)
        if vmus.contains(&0) {
            flags += " --vmu-blank";
        }
        if vmus.iter().any(|&i| i != 0) {
            flags += &format!(" --vmu-blank-in {}", vmus.iter().filter(|&&i| i != 0).map(|&i| options::letter(i)).collect::<String>());
        }
        flags += &format!(" --load-state {}", abs(&state));
        header += &format!("Recorded from @{now} ({:.4} s): the console's state then is in {}.\n", now as f64 / hz, state.display());
    }
    header += &format!("To play it back: `accucast play` and this file, or \"Play input recording\" in the window's\nConsole menu. Both boot what this line says, which plays it too (the last line here\nsays how long it ran):\n  accucast boot {flags} --input {} --seconds S\n", abs(path));
    let pads = m.mem().dc.maple.pads_seen();
    m.mem().dc.maple.record = Some(Recorder::new(path.to_path_buf(), &header, pads));
    // (With the recorder there, so that loading this state takes the recording back to
    // its start.)
    let started = if now == 0 { flush_input(m) } else { write_state(m, &state).and_then(|()| flush_input(m)) };
    if let Err(e) = started {
        m.mem().dc.maple.record = None;
        return Err(e);
    }
    Ok(format!("recording controller input to {}{}", path.display(), if now == 0 { " from power-on".to_string() } else { format!(" from {:.4} s (the state then: {})", now as f64 / hz, state.display()) }))
}

/// Write what an input recording has that its file does not.
pub(crate) fn write_input(r: &mut accucast_core::maple::script::Recorder) -> Result<()> {
    use accucast_core::maple::script::Output;
    use std::io::Write;
    match r.take_output() {
        None => Ok(()),
        Some(Output::Replace(text)) => std::fs::write(&r.path, text),
        Some(Output::Append(text)) => std::fs::OpenOptions::new().append(true).open(&r.path).and_then(|mut f| f.write_all(text.as_bytes())),
    }
    .with_context(|| format!("writing {}", r.path.display()))
}

/// Bring the file of the input recording under way (if there is one) up to date.
pub(crate) fn flush_input(m: &mut Machine<System>) -> Result<()> {
    match &mut m.mem().dc.maple.record {
        Some(r) => write_input(r),
        None => Ok(()),
    }
}

/// End the input recording under way: its file is finished with a line saying where it
/// stopped. What was written, in a line; `None` if nothing was being recorded.
pub(crate) fn stop_input(m: &mut Machine<System>) -> Option<String> {
    let now = m.cycles;
    let mut r = m.mem().dc.maple.record.take()?;
    let secs = now as f64 / accucast_core::spg::CPU_HZ as f64;
    r.note(&format!("stopped at @{now}: --seconds {:.4} runs to here", (secs * 1e4).ceil() / 1e4));
    Some(match write_input(&mut r) {
        Ok(()) => format!("controller input: {} changes recorded to {} ({secs:.4} s console)", r.events().len(), r.path.display()),
        Err(e) => format!("controller input: {e:#}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_splits_into_the_words_it_was_written_from() {
        let words = ["/d/bios/dc_boot.bin", "/discs/Dead or Alive 2 (USA)/it's.gdi", "", "a\\b", "--pads"];
        let line = words.iter().map(|w| shell_word(w)).collect::<Vec<_>>().join(" ");
        assert_eq!(shell_split(&line).unwrap(), words);
        assert_eq!(shell_split("  a\\ b   'c d'e ").unwrap(), ["a b", "c de"]);
        assert!(shell_split("'open").is_err());
    }

    /// A recording's header is all it takes to play it: the settings, the script itself
    /// and where it starts.
    /// The controllers' flag and the card copies' names, port by port.
    #[test]
    fn ports_in_a_recordings_header() {
        let mut o = Options::no_disc("ref");
        assert_eq!(pads_flag(&o), "--pads 1");
        o.ports = options::first_ports(0, Vmu::Blank);
        assert_eq!(pads_flag(&o), "--pads 0");
        o.ports = options::first_ports(3, Vmu::None);
        assert_eq!(pads_flag(&o), "--pads 3");
        o.ports[1].pad = false;
        assert_eq!(pads_flag(&o), "--ports AC");
        let p = std::path::Path::new("/r/run 1.input");
        assert_eq!((vmu_copy(p, 0), vmu_copy(p, 2)), ("/r/run 1.vmu".into(), "/r/run 1.c.vmu".into()));
        // As a header has them, they boot the same ports.
        let dir = std::env::temp_dir().join(format!("accucast-replay-ports-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("r.input");
        std::fs::write(dir.join("r.c.vmu"), b"").unwrap();
        std::fs::write(&script, format!("#   accucast boot {} --vmu /old/r.vmu --vmu C=/old/r.c.vmu --vmu-blank-in D --input /old/r.input --seconds S\n", pads_flag(&o))).unwrap();
        let got = replay_of(&script, "ref").unwrap();
        let mut want = options::first_ports(3, Vmu::Card("/old/r.vmu".into()));
        want[1].pad = false;
        // (C's card is beside the script now; D has no controller, its VMU is the flag's.)
        want[2].vmu = Vmu::Card(dir.join("r.c.vmu"));
        want[3].vmu = Vmu::Blank;
        assert_eq!(got.ports, want);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_recording_says_what_to_boot() {
        let dir = std::env::temp_dir().join(format!("accucast-replay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("run 1.input");
        // Recorded elsewhere: the state is beside the script now, the card where it was.
        std::fs::write(dir.join("run 1.state"), b"").unwrap();
        let text = "# Controller input recorded by accucast.\n\
            #   accucast boot --bios /b/dc_boot.bin --flash /b/dc_flash.bin --disc '/discs/It'\\''s a game.gdi' --drive katana --pads 2 --no-bba --clock 1795737600 --refresh-phase 7 --vmu /old/card.vmu --load-state '/old/run 1.state' --input '/old/run 1.input' --seconds S\n\
            @3591699251 press START\n\
            # stopped at @4795023918: --seconds 24.0353 runs to here\n";
        std::fs::write(&script, text).unwrap();
        let o = replay_of(&script, "block").unwrap();
        assert_eq!(o.disc.as_deref(), Some(std::path::Path::new("/discs/It's a game.gdi")));
        assert_eq!((o.drive.as_str(), o.core.as_str(), o.net, o.clock), ("katana", "block", None, Some(1795737600)));
        assert_eq!(o.ports, options::first_ports(2, Vmu::Card("/old/card.vmu".into())));
        assert_eq!(o.replay, Some(options::Replay { input: script.clone(), state: Some(dir.join("run 1.state")), phases: (7, 0) }));
        assert_eq!(recording_end(&script), Some(24.0353));
        // A script written by hand says nothing of the kind.
        std::fs::write(&script, "1 press A\n").unwrap();
        assert!(replay_of(&script, "block").is_err());
        assert_eq!(recording_end(&script), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
