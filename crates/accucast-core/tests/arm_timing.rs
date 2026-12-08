//! The sound CPU's instruction timing against the console: `hil/tests/arm_timing` timed
//! 38 loops (4096 times 16 copies of one instruction) on the AICA's ARM
//! (`hil/hw/arm_timing.txt`). This runs the same ARM program (`hil/tests/arm_timing/arm.bin`,
//! a build product: `make -C hil/tests/arm_timing`; missing, the test is skipped) on the
//! chip, from the release from reset to MCIPD bit 5, and compares each instruction's time
//! less the empty loop's.

use accucast_core::aica::{Chip, Space, pending};
use std::collections::BTreeMap;
use std::path::Path;

const CLOCK: f64 = 4523.410560344828 / 512.0; // SH-4 cycles an audio clock

#[test]
fn arm_timing_matches_the_console() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let Ok(bin) = std::fs::read(root.join("hil/tests/arm_timing/arm.bin")) else {
        eprintln!("skipping: hil/tests/arm_timing/arm.bin not built");
        return;
    };
    let hw = std::fs::read_to_string(root.join("hil/hw/arm_timing.txt")).unwrap();
    let mut console: BTreeMap<usize, (String, Vec<f64>)> = BTreeMap::new();
    for l in hw.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        if f.len() == 5 && f[0] == "T" {
            let e = console.entry(f[1].parse().unwrap()).or_insert((f[2].to_string(), vec![]));
            e.1.push(f[4].parse().unwrap());
        }
    }
    let mean = |v: &Vec<f64>| v.iter().sum::<f64>() / v.len() as f64;
    let mut here = BTreeMap::new();
    for &n in console.keys() {
        let mut c = Chip::new();
        c.write_ram(0, &bin);
        c.write(Space::Ram, 0x1F00, 4, n as u32);
        c.set_reg(0x28BC, 0x7FF);
        c.set_reg(0x2C00, 0);
        let t0 = c.now();
        let mut t = t0;
        while c.reg(0x28B8) & pending::SCPU == 0 {
            t += 1000;
            assert!(t - t0 < 100_000_000, "test {n} did not finish");
            c.run_until(t);
        }
        here.insert(n, (t - t0) as f64);
    }
    let base = (mean(&console[&0].1), here[&0]);
    let mut bad = vec![];
    for (n, (name, v)) in &console {
        let hw = (mean(v) - base.0) / 65536.0 / CLOCK;
        let emu = (here[n] - base.1) / 65536.0 / CLOCK;
        eprintln!("{name:12} console {hw:6.2} here {emu:6.2} clocks");
        // Data reads run up to 0.33 clocks long on the console (not modelled).
        if (hw - emu).abs() > 0.4 {
            bad.push(format!("{name}: {hw:.2} on the console, {emu:.2} here"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
