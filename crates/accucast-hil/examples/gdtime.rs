//! Side by side, what `hil/tests/gd_time` measured in each of its logs: a real drive, the HIL
//! console's GDemu, accucast with each drive profile.
//!
//!     cargo run --release -p accucast-hil --example gdtime -- LOG...
//!
//! A column per log, a table per section; times in milliseconds (or microseconds where
//! marked) at the console's 199.5 MHz. Last, the reads whose data differ from the first log's.

use std::collections::HashMap;

const CYC_PER_MS: f64 = 199_500.0;

#[derive(Default, Clone)]
struct Rec {
    sec: String,
    label: String,
    fad: u32,
    n: u32,
    dma: bool,
    kv: HashMap<String, String>,
    timeout: bool,
    /// PIO: each DRQ's time from the packet sent, and its bytes.
    chunks: Vec<(u64, u32)>,
    /// DMA: (time from GDST=1, SB_GDLEND).
    lend: Vec<(u64, u64)>,
    dma_end: Option<u64>,
}

impl Rec {
    fn get(&self, k: &str) -> Option<u64> {
        self.kv.get(k).and_then(|v| v.parse().ok())
    }
    fn ok(&self) -> bool {
        !self.timeout && self.kv.get("st").and_then(|s| u8::from_str_radix(s, 16).ok()).is_some_and(|s| s & 1 == 0)
    }
    /// When each DRQ came and how many sectors had come before it.
    fn arrivals(&self) -> Vec<(u64, f64)> {
        let mut before = 0.0;
        self.chunks.iter().map(|&(t, n)| { let a = (t, before); before += n as f64 / 2048.0; a }).collect()
    }
    /// Steady sectors a second from the DRQ times, from the first DRQ at or after sector
    /// `skip` to the last (data a drive offers several sectors at a time count as such).
    fn rate(&self, skip: f64) -> Option<f64> {
        let a = self.arrivals();
        let first = a.iter().find(|x| x.1 >= skip)?;
        let last = a.last()?;
        (last.0 > first.0 && last.1 > first.1).then(|| (last.1 - first.1) * CYC_PER_MS * 1000.0 / (last.0 - first.0) as f64)
    }
    /// Microseconds a sector between the first DRQ and the last.
    fn per_sector_us(&self) -> Option<f64> {
        self.rate(0.0).map(|r| 1e6 / r)
    }
}

struct Log {
    name: String,
    recs: Vec<Rec>,
    bus: Vec<(String, f64)>,
    info: Vec<String>,
}

fn parse(path: &str) -> Log {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let name = std::path::Path::new(path).file_stem().unwrap().to_string_lossy().into_owned();
    let mut log = Log { name, recs: Vec::new(), bus: Vec::new(), info: Vec::new() };
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.first() {
            Some(&"R") if w.len() >= 6 => {
                let mut r = Rec { sec: w[1].into(), label: w[2].into(), dma: w.contains(&"dma"), ..Default::default() };
                for t in &w[3..] {
                    if let Some((k, v)) = t.split_once('=') {
                        r.kv.insert(k.into(), v.into());
                    } else if *t == "timeout" {
                        r.timeout = true;
                    }
                }
                r.fad = r.get("fad").unwrap_or(0) as u32;
                r.n = r.get("n").unwrap_or(0) as u32;
                log.recs.push(r);
            }
            Some(&"C") => {
                if let Some(r) = log.recs.last_mut() {
                    for t in &w[1..] {
                        if *t == "read" {
                            break;
                        }
                        let t = t.split_once(':').map_or(*t, |x| x.0);
                        let (a, b) = t.split_once('/').unwrap_or((t, "2048"));
                        if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                            r.chunks.push((a, b));
                        }
                    }
                }
            }
            Some(&"L") => {
                if let Some(r) = log.recs.last_mut() {
                    let mut it = w[1..].iter();
                    while let Some(t) = it.next() {
                        if *t == "end" {
                            r.dma_end = it.next().and_then(|v| v.parse().ok());
                        } else if let Some((a, b)) = t.split_once(':') {
                            if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                                r.lend.push((a, b));
                            }
                        }
                    }
                }
            }
            Some(&"B") if w.len() >= 4 => {
                let n: f64 = w[2].trim_start_matches("n=").parse().unwrap_or(1.0);
                let c: f64 = w[3].trim_start_matches("cyc=").parse().unwrap_or(0.0);
                log.bus.push((w[1].into(), c / n));
            }
            Some(&"I") if line.starts_with("I disc") || line.starts_with("I section") || line.starts_with("I total") || line.starts_with("I g1regs") => {
                log.info.push(line.to_string());
            }
            _ => {}
        }
    }
    log
}

fn ms(c: u64) -> String {
    format!("{:.3}", c as f64 / CYC_PER_MS)
}

/// A table: rows in first-seen order, a cell per log.
struct Table {
    title: String,
    keys: Vec<String>,
    cells: HashMap<(String, usize), String>,
}

impl Table {
    fn new(title: &str) -> Table {
        Table { title: title.into(), keys: Vec::new(), cells: HashMap::new() }
    }
    fn put(&mut self, key: String, log: usize, v: String) {
        if !self.keys.contains(&key) {
            self.keys.push(key.clone());
        }
        self.cells.insert((key, log), v);
    }
    fn print(&self, logs: &[Log]) {
        if self.keys.is_empty() {
            return;
        }
        let kw = self.keys.iter().map(|k| k.len()).max().unwrap_or(0).max(self.title.len());
        let cw: Vec<usize> = (0..logs.len())
            .map(|i| self.keys.iter().filter_map(|k| self.cells.get(&(k.clone(), i)).map(|v| v.len())).max().unwrap_or(0).max(logs[i].name.len()))
            .collect();
        print!("\n{:kw$}", self.title);
        for (i, l) in logs.iter().enumerate() {
            print!("  {:>w$}", l.name, w = cw[i]);
        }
        println!();
        for k in &self.keys {
            print!("{k:kw$}");
            for i in 0..logs.len() {
                print!("  {:>w$}", self.cells.get(&(k.clone(), i)).map_or("-", |s| s.as_str()), w = cw[i]);
            }
            println!();
        }
    }
}

fn median(mut v: Vec<u64>) -> Option<u64> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: gdtime LOG...");
        std::process::exit(2);
    }
    let logs: Vec<Log> = paths.iter().map(|p| parse(p)).collect();
    for l in &logs {
        println!("{}:", l.name);
        for i in &l.info {
            println!("  {i}");
        }
    }

    let mut t = Table::new("bus: cycles an access");
    for (i, l) in logs.iter().enumerate() {
        for (k, v) in &l.bus {
            t.put(k.clone(), i, format!("{v:.1}"));
        }
    }
    t.print(&logs);

    // Command overhead: medians of the eight.
    let mut t = Table::new("cmd (median ms): packet / answer / done");
    for (i, l) in logs.iter().enumerate() {
        let mut by: Vec<(String, Vec<&Rec>)> = Vec::new();
        for r in l.recs.iter().filter(|r| r.sec == "cmd") {
            match by.iter_mut().find(|b| b.0 == r.label) {
                Some(b) => b.1.push(r),
                None => by.push((r.label.clone(), vec![r])),
            }
        }
        for (label, rs) in by {
            let m = |k: &str| median(rs.iter().filter_map(|r| r.get(k)).collect()).map_or("-".into(), ms);
            let ok = rs.iter().filter(|r| r.ok()).count();
            t.put(label, i, format!("{} / {} / {}{}", m("pkt"), m("first"), m("done"), if ok < rs.len() { format!(" ({} failed)", rs.len() - ok) } else { String::new() }));
        }
    }
    t.print(&logs);

    // Reads of n sectors: first data, completion, and the steady interval between sectors.
    let mut t = Table::new("size (ms): first / done / us a sector between DRQs");
    for (i, l) in logs.iter().enumerate() {
        for r in l.recs.iter().filter(|r| r.sec == "size") {
            let per = r.per_sector_us().map_or("-".into(), |u| format!("{u:.0}"));
            t.put(format!("{} n={}", r.label, r.n), i, format!("{} / {} / {per}{}", ms(r.get("first").unwrap_or(0)), ms(r.get("done").unwrap_or(0)), if r.ok() { "" } else { " FAIL" }));
        }
    }
    t.print(&logs);

    // The media rate by place: sectors a second after the first 8.
    let mut t = Table::new("rate: fad -> sectors/s (first ms)");
    for (i, l) in logs.iter().enumerate() {
        for r in l.recs.iter().filter(|r| r.sec == "rate") {
            t.put(format!("{} {:>6}", r.label, r.fad), i, match r.rate(8.0) {
                Some(s) => format!("{s:.0} ({})", ms(r.get("first").unwrap_or(0))),
                None => if r.ok() { "-".into() } else { "FAIL".into() },
            });
        }
    }
    t.print(&logs);

    // Seeks: the second read's first data, by base and distance; the reps averaged.
    let mut t = Table::new("seek: base d -> first ms");
    for (i, l) in logs.iter().enumerate() {
        let mut acc: Vec<(String, Vec<u64>)> = Vec::new();
        for r in l.recs.iter().filter(|r| r.sec == "seek") {
            let k = format!("{} {:>8}", r.kv.get("base").map_or("", |s| s), r.kv.get("d").map_or("", |s| s));
            let v = r.get("first").unwrap_or(0);
            match acc.iter_mut().find(|a| a.0 == k) {
                Some(a) => a.1.push(v),
                None => acc.push((k, vec![v])),
            }
        }
        for (k, v) in acc {
            t.put(k, i, v.iter().map(|&c| ms(c)).collect::<Vec<_>>().join(" "));
        }
    }
    t.print(&logs);

    // Rotation: a row per 16 waits, the latencies in a row.
    let mut t = Table::new("idle: step waits -> first ms, a wait a ms");
    for (i, l) in logs.iter().enumerate() {
        let mut rows: Vec<(String, Vec<String>)> = Vec::new();
        for r in l.recs.iter().filter(|r| r.sec == "idle") {
            let w = r.get("wait_ms").unwrap_or(0);
            let k = format!("{:>3} {:>2}-{:<2}ms", r.kv.get("step").map_or("", |s| s), w / 16 * 16, w / 16 * 16 + 15);
            let v = format!("{:.1}", r.get("first").unwrap_or(0) as f64 / CYC_PER_MS);
            match rows.iter_mut().find(|x| x.0 == k) {
                Some(x) => x.1.push(v),
                None => rows.push((k, vec![v])),
            }
        }
        for (k, v) in rows {
            t.put(k, i, v.join(" "));
        }
    }
    t.print(&logs);

    let mut t = Table::new("ahead: wait k -> first ms");
    for (i, l) in logs.iter().enumerate() {
        for r in l.recs.iter().filter(|r| r.sec == "ahead") {
            t.put(format!("{:>3}ms {:>3}", r.kv.get("wait_ms").map_or("", |s| s), r.kv.get("k").map_or("", |s| s)), i, ms(r.get("first").unwrap_or(0)));
        }
    }
    t.print(&logs);

    let mut t = Table::new("dma: first ms / dma ms / MB/s / samples");
    for (i, l) in logs.iter().enumerate() {
        for r in l.recs.iter().filter(|r| r.sec == "dma") {
            let first = r.get("first").unwrap_or(0);
            let v = match r.dma_end {
                Some(e) if e > first => {
                    let d = e - first;
                    format!("{} / {} / {:.2} / {}", ms(first), ms(d), (r.n as f64 * 2048.0) / (d as f64 / CYC_PER_MS * 1000.0), r.lend.len())
                }
                _ => format!("{} / - {}", ms(first), if r.ok() { "" } else { "FAIL" }),
            };
            t.put(format!("{} n={}", r.label, r.n), i, v);
        }
    }
    t.print(&logs);

    let mut t = Table::new("spin: status err / first / done ms");
    for (i, l) in logs.iter().enumerate() {
        for r in l.recs.iter().filter(|r| r.sec == "spin") {
            t.put(r.label.clone(), i, format!("{} {} / {} / {}{}", r.kv.get("st").map_or("", |s| s), r.kv.get("err").map_or("", |s| s), ms(r.get("first").unwrap_or(0)), ms(r.get("done").unwrap_or(0)), if r.timeout { " timeout" } else { "" }));
        }
    }
    t.print(&logs);

    // Data: every successful read's checksum against the first log's for the same read.
    let key = |r: &Rec| format!("{} {} {} {} {}", r.sec, r.label, r.fad, r.n, if r.dma { "dma" } else { "pio" });
    let base: HashMap<String, String> = logs[0].recs.iter().filter(|r| r.ok() && r.get("bytes").unwrap_or(0) > 0).map(|r| (key(r), r.kv["sum"].clone())).collect();
    for l in &logs[1..] {
        let (mut same, mut diff) = (0, Vec::new());
        for r in l.recs.iter().filter(|r| r.ok() && r.get("bytes").unwrap_or(0) > 0) {
            match base.get(&key(r)) {
                Some(s) if *s == r.kv["sum"] => same += 1,
                Some(_) => diff.push(key(r)),
                None => {}
            }
        }
        println!("\ndata {} vs {}: {same} reads the same, {} differ{}", l.name, logs[0].name, diff.len(),
            if diff.is_empty() { String::new() } else { format!(": {}", diff.iter().take(8).cloned().collect::<Vec<_>>().join(", ")) });
    }
}
