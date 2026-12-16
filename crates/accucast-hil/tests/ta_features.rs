//! `hil/tests/ta_features` on the emulator against the console (`hil/hw/ta_features.txt`):
//! what the TA leaves in video memory and its registers for Object List Set, two-volume
//! polygons, lists opened again and `TA_LIST_CONT`, the tile entries it holds back,
//! illegal parameters, and Sort-DMA (docs/ta-model.md, "The less used inputs on the
//! console").
//!
//! Each case's lines must be the console's, word for word, but for the cases in
//! [`NOT_MODELLED`] (which must still differ: a case that comes right is to be taken off
//! the list) and [`VARIES`] (the console's own runs differ). A Sort-DMA case's time
//! (`t=`) need only be within [`TIME_TOLERANCE`] of the console's.
//! `TA_FEATURES_PRINT=1` prints each differing case's lines.
//!
//! The ELF is a build product (`make -C hil/tests/ta_features`, whose `_emu` build prints
//! its records); without it the test is skipped with a note.

use accucast_core::elf::Elf;
use accucast_core::machine::{Machine, Stop};
use accucast_pvr::system::System;
use std::collections::BTreeMap;
use std::path::Path;

/// Cases the model does not do yet.
const NOT_MODELLED: &[&str] = &[
    "ols_basic", "ols_strip", "ols_merge", "ols_after_poly", "ols_link_end", "ols_clip", "ols_user", "ols_opens_tr",
    "ols_list_off", "ols_mid_strip", "ols_many", "lc_basic", "lc_bit0", "lc_none", "lc_same_base", "lc_isp_base",
    "lc_clip_alloc", "lc_open", "lc_warn", "lc_links", "lc_reopen", "lc_other_list", "tv_packed", "tv_int",
    "tv_int_tex", "tv_int_tex_nooff", "tv_int_uv16", "tv_int_mode2", "tv_float_v8", "tv_float_v16",
    "tv_float_tex_v8", "tv_float_tex_v16", "sd_words", "cache_one_9", "cache_poly_1", "cache_poly_16",
    "cache_poly_17", "cache_poly_20", "cache_poly_wide", "lc_open_nocont", "lc_move_mid", "lc_clip_alloc_nocont",
    "eol_eol", "eol_cont_eol", "lc_strip_open", "lc_three", "err_mid_strip", "err_clip_mid_strip", "err_vertex_first",
    "err_type3", "err_type6", "err_other_list", "sd_basic", "sd_16_shift", "sd_empty", "sd_param_error", "sd_chain_1",
    "sd_chain_8", "sd_chain_64", "sd_abort",
];

/// Cases whose result differs between the console's runs: the tile entries held back
/// past about 30 (`hil/hw/ta_features_run4.txt` against `ta_features.txt`).
const VARIES: &[&str] = &[
    "cache_31", "cache_32", "cache_33", "cache_34", "cache_35", "cache_36", "cache_37", "cache_38", "cache_39",
    "cache_40", "cache_48", "cache_56", "cache_64", "cache_72", "olsb_1_0_0_0", "olsb_3_0_2_0", "olsb_2_1_1_1",
    "olsb_3_1_0_1",
];

/// How far (percent) a Sort-DMA case's time may be from the console's.
const TIME_TOLERANCE: f64 = 15.0;

/// Case -> its lines (the `t=` of an `S` line taken out) and that time.
type Cases = BTreeMap<String, (Vec<String>, Option<u64>)>;

fn parse(text: &str) -> Cases {
    let mut cases = Cases::new();
    for l in text.lines() {
        let mut f = l.split_whitespace();
        let (Some(kind), Some(name)) = (f.next(), f.next()) else { continue };
        if !matches!(kind, "C" | "M" | "O" | "P" | "S") {
            continue;
        }
        let e = cases.entry(name.to_string()).or_default();
        if kind == "S" {
            let t = l.split_whitespace().find_map(|w| w.strip_prefix("t=")).and_then(|t| t.parse().ok());
            e.1 = t;
            e.0.push(l.split_whitespace().filter(|w| !w.starts_with("t=")).collect::<Vec<_>>().join(" "));
        } else {
            e.0.push(l.trim_end().to_string());
        }
    }
    cases
}

#[test]
fn the_tas_less_used_inputs_leave_what_the_consoles_does() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let Ok(bytes) = std::fs::read(root.join("hil/tests/ta_features/ta_features_emu.elf")) else {
        eprintln!("skipping: hil/tests/ta_features/ta_features_emu.elf not built");
        return;
    };
    let Ok(hw_text) = std::fs::read_to_string(root.join("hil/hw/ta_features.txt")) else {
        eprintln!("skipping: no console records");
        return;
    };
    let mut m = Machine::new(System::new().expect("a Vulkan device"));
    let mut f = accucast_core::sh4::fast::FastCore::new();
    f.jit = true;
    m.fast = Some(Box::new(f));
    m.boot_dcload(&Elf::parse(&bytes).unwrap());
    let stop = m.run(40_000_000_000);
    let console = String::from_utf8_lossy(&m.dcload.console).into_owned();
    assert_eq!(stop, Stop::Exit, "{}", &console[console.len().saturating_sub(2000)..]);
    let (emu, hw) = (parse(&console), parse(&hw_text));
    assert!(hw.len() > 150, "the console's records hold {} cases", hw.len());
    let print = std::env::var_os("TA_FEATURES_PRINT").is_some();
    let (mut wrong, mut now_right, mut slow) = (Vec::new(), Vec::new(), Vec::new());
    for (name, (lines, t)) in &hw {
        if VARIES.contains(&name.as_str()) {
            continue;
        }
        let empty = (Vec::new(), None);
        let (elines, et) = emu.get(name).unwrap_or(&empty);
        let same = elines == lines;
        if let (Some(t), Some(et)) = (t, et) {
            if same && (*et as f64 / *t as f64 - 1.0).abs() * 100.0 > TIME_TOLERANCE {
                slow.push(format!("{name}: {et} cycles against {t}"));
            }
        }
        match (same, NOT_MODELLED.contains(&name.as_str())) {
            (false, false) => wrong.push(name.clone()),
            (true, true) => now_right.push(name.clone()),
            _ => {}
        }
        if !same && print {
            eprintln!("== {name}\n-- emulator:\n{}\n-- console:\n{}", elines.join("\n"), lines.join("\n"));
        }
    }
    assert!(wrong.is_empty(), "cases unlike the console's: {wrong:?}");
    assert!(now_right.is_empty(), "cases now right, to take off NOT_MODELLED: {now_right:?}");
    assert!(slow.is_empty(), "Sort-DMA times: {slow:?}");
}
