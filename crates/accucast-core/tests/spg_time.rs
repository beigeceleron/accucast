//! `hil/tests/spg_time` replayed: every change of `SPG_STATUS` and every VBlank In/Out and
//! HBlank the console logged (`hil/hw/spg_time.txt`: VGA, NTSC interlaced, NTSC 240p and
//! PAL interlaced, each with the interrupts at several settings, and the sync widths at
//! two), against [`Spg`] with the same registers. The console's poll saw each change up to
//! a pass of its loop late; the model's phase is lined up with the console's counter
//! changes, then each logged value must be the model's within that slack, and each logged
//! interrupt one of the model's, and the other way round.

use accucast_core::spg::{Spg, SpgRegs};
use std::collections::HashMap;

/// How far (CPU cycles) a logged change may be from the model's: a pass of the probe's
/// loop (two Holly register reads, about 110 cycles) either side, and the alignment's own.
const SLACK: i64 = 200;

struct Capture {
    name: String,
    regs: SpgRegs,
    /// (cycle, SPG_STATUS, ISTNRM bits 5:3)
    recs: Vec<(i64, u32, u32)>,
    interrupts: bool,
}

fn captures() -> Vec<Capture> {
    let log = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../hil/hw/spg_time.txt")).unwrap();
    let mut modes: HashMap<String, (String, SpgRegs)> = HashMap::new();
    let mut caps: Vec<Capture> = Vec::new();
    for l in log.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        match f[0] {
            "M" => {
                let get = |k: &str| u32::from_str_radix(f.iter().find_map(|w| w.strip_prefix(k)).unwrap(), 16).unwrap();
                let r = SpgRegs {
                    hblank_int: 0,
                    vblank_int: get("vblank_int="),
                    control: get("control="),
                    load: get("load="),
                    vblank: get("vblank="),
                    fb_r_ctrl: get("fb_r_ctrl="),
                    hblank: get("hblank="),
                    width: get("width="),
                };
                modes.insert(f[1].to_string(), (f[2].to_string(), r));
            }
            "P" => {
                let (name, mut regs) = modes[f[1]].clone();
                regs.hblank_int = u32::from_str_radix(f[3], 16).unwrap();
                regs.width = u32::from_str_radix(f[4], 16).unwrap();
                let cap = f[2];
                caps.push(Capture { name: format!("{name} {cap}"), regs, recs: Vec::new(), interrupts: !matches!(cap, "e" | "f") });
            }
            "S" => {
                let c = caps.last_mut().unwrap();
                let t = c.recs.last().map_or(0, |r| r.0) + f[1].parse::<i64>().unwrap();
                c.recs.push((t, u32::from_str_radix(f[2], 16).unwrap(), u32::from_str_radix(f[3], 16).unwrap()));
            }
            _ => {}
        }
    }
    caps
}

/// The first cycle in `(lo, hi]` at which the model's count (bits 10:0) is `v`, if it
/// turns to it there.
fn turns_to(s: &Spg, lo: i64, hi: i64, v: u32) -> Option<i64> {
    let at = |t: i64| s.status(t.max(0) as u64) & 0x7FF;
    let mut t = lo;
    while t < hi {
        let n = (t + 64).min(hi);
        if at(t) != v && at(n) == v {
            let (mut a, mut b) = (t, n);
            while b - a > 1 {
                let m = (a + b) / 2;
                if at(m) == v { b = m } else { a = m }
            }
            return Some(b);
        }
        t = n;
    }
    None
}

#[test]
fn spg_time_as_on_the_console() {
    let caps = captures();
    assert_eq!(caps.len(), 24);
    let mut bad = Vec::new();
    let (mut n_st, mut n_int, mut worst) = (0, 0, 0i64);
    for c in &caps {
        let mut s = Spg::new(SpgRegs::RESET);
        s.configure(c.regs, 0);
        // A frame of the model, for finding the first logged count change in it.
        let frame = 2 * 8_000_000i64;
        let changes: Vec<(i64, u32)> =
            c.recs.windows(2).filter(|w| w[0].1 & 0x7FF != w[1].1 & 0x7FF).map(|w| (w[1].0, w[1].1 & 0x7FF)).collect();
        let (t0, v0) = changes[0];
        let first = turns_to(&s, 1, frame, v0).unwrap_or_else(|| panic!("{}: the model never shows {v0:#x}", c.name));
        // Line every change up, and take the middle of the differences.
        let shift0 = first - t0;
        let mut d: Vec<i64> = changes.iter().filter_map(|&(t, v)| turns_to(&s, t + shift0 - 3000, t + shift0 + 3000, v).map(|m| m - t)).collect();
        assert!(d.len() * 10 >= changes.len() * 9, "{}: {} of {} count changes found", c.name, d.len(), changes.len());
        d.sort_unstable();
        let shift = d[d.len() / 2];
        // Every logged value is the model's somewhere in the slack.
        for &(t, v, _) in &c.recs[1..] {
            let m = t + shift;
            let hit = (m - SLACK..=m + SLACK).step_by(4).any(|u| s.status(u.max(0) as u64) & 0x3FFF == v);
            if !hit {
                bad.push(format!("{}: {v:04x} at {t}: the model has {:04x}", c.name, s.status(m.max(0) as u64)));
            }
            n_st += 1;
        }
        if !c.interrupts {
            continue;
        }
        // The model's interrupts over the capture, and the logged ones.
        let (from, to) = (c.recs[0].0 + shift, c.recs.last().unwrap().0 + shift);
        let mut model = Vec::new();
        let mut s2 = Spg::new(SpgRegs::RESET);
        s2.configure(c.regs, 0);
        s2.advance(from.max(0) as u64);
        while (s2.next_event() as i64) <= to + 2 * SLACK {
            let t = s2.next_event();
            model.push((t as i64, s2.advance(t) >> 3 & 7));
        }
        let logged: Vec<(i64, u32)> = c.recs.iter().filter(|r| r.2 != 0).map(|r| (r.0 + shift, r.2)).collect();
        for &(t, b) in &logged {
            // Polled after the status read: up to a pass late, as well as the slack.
            match model.iter().filter(|m| m.1 & b != 0).map(|m| t - m.0).min_by_key(|e| e.abs()) {
                Some(e) if (-SLACK..=SLACK + 150).contains(&e) => worst = worst.max(e.abs()),
                e => bad.push(format!("{}: interrupt {b} at {}: the model's nearest is {e:?} away", c.name, t - shift)),
            }
            n_int += 1;
        }
        for &(t, b) in &model {
            if t < from + 2 * SLACK || t > to - 2 * SLACK {
                continue;
            }
            if !logged.iter().any(|l| l.1 & b != 0 && (l.0 - t).abs() <= SLACK + 150) {
                bad.push(format!("{}: the model raises {b} at {} which the console did not", c.name, t - shift));
            }
        }
    }
    eprintln!("{n_st} status values, {n_int} interrupts; worst interrupt {worst} cycles off");
    assert!(n_st > 10_000 && n_int > 100, "{n_st} values, {n_int} interrupts");
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad[..bad.len().min(40)].join("\n"));
}
