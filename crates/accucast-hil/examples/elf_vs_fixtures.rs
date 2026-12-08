//! Compare the files a capture program wrote on the emulator (`accucast run
//! hil/tests/pvr_suite/pvr_suite.elf --pc-root ...`) with the console's fixtures.
//!
//! `cargo run --release -p accucast-hil --example elf_vs_fixtures -- <out dir> [scene..]`
//!
//! `<out dir>` holds `<scene>.vram_pre.bin` and `<scene>.vram_post.bin` (or the
//! unprefixed names, for a single-scene program); each is compared word for word
//! with `fixtures/<scene>`. A scene's line gives the differing 32-bit words before
//! the re-render (the TA's output and anything else in VRAM) and after it (adds
//! the frame), then where the "pre" differences lie: 64 KB areas of the 32-bit
//! address space, with the TA's and the framebuffer's registers from the console's
//! dump to tell which is which.
//!
//! With `--ta`, it instead replays each scene's `<scene>.ta_stream.bin` (the
//! stream KOS sent on the emulator) through the TA model alone
//! (`tareplay::replay_stream`) and counts the differing parameter and object list
//! words: seconds instead of the program's minutes, for working on the TA.

use accucast_core::pvr_regs as r;
use accucast_core::vram::unmap32;
use accucast_hil::fixture::Fixture;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn words(b: &[u8]) -> impl Iterator<Item = u32> + '_ {
    b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()))
}

/// 32-bit addresses (of the 32-bit path) of the words that differ.
fn diffs(a: &[u8], b: &[u8]) -> Vec<u32> {
    words(a).zip(words(b)).enumerate().filter(|(_, (x, y))| x != y).map(|(i, _)| unmap32(4 * i as u32)).collect()
}

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let ta = args.iter().any(|a| a == "--ta");
    args.retain(|a| a != "--ta");
    let out = PathBuf::from(args.first().expect("usage: elf_vs_fixtures <out dir> [scene..]"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut scenes: Vec<String> = args[1..].to_vec();
    if scenes.is_empty() {
        for e in std::fs::read_dir(&root)? {
            scenes.push(e?.file_name().to_string_lossy().into_owned());
        }
        scenes.sort();
    }
    let (mut same, mut differ, mut missing) = (0, 0, 0);
    for scene in &scenes {
        if ta {
            let Ok(b) = std::fs::read(out.join(format!("{scene}.ta_stream.bin"))) else {
                missing += 1;
                continue;
            };
            let stream = words(&b).collect();
            match accucast_hil::tareplay::replay_stream(scene, &root, stream) {
                Ok(r) if r.param_diff == 0 && r.ol_diff == 0 => {
                    same += 1;
                    println!("{scene:24} TA identical");
                }
                Ok(r) => {
                    differ += 1;
                    println!("{scene:24} TA param {} ol {}", r.param_diff, r.ol_diff);
                    for d in r.diffs.iter().take(if scenes.len() == 1 { 40 } else { 4 }) {
                        println!("{:24}   {d}", "");
                    }
                }
                Err(e) => {
                    differ += 1;
                    println!("{scene:24} rebuild failed: {e}");
                }
            }
            continue;
        }
        let file = |n: &str| {
            let p = out.join(format!("{scene}.{n}"));
            if p.exists() { p } else { out.join(n) }
        };
        let (Ok(pre), Ok(post)) = (std::fs::read(file("vram_pre.bin")), std::fs::read(file("vram_post.bin"))) else {
            missing += 1;
            continue;
        };
        let fx = Fixture::load(root.join(scene))?;
        let (dpre, dpost) = (diffs(&fx.vram_pre, &pre), diffs(&fx.vram_post, &post));
        if dpre.is_empty() && dpost.is_empty() {
            same += 1;
            println!("{scene:24} identical");
            continue;
        }
        differ += 1;
        let regs = fx.regs();
        let g = |o| regs.get(o) & 0x7F_FFFC;
        println!(
            "{scene:24} pre {:6} words, post {:6}  (TA isp {:06x} ol {:06x}-{:06x}, fb {:06x}, region {:06x})",
            dpre.len(),
            dpost.len(),
            g(r::TA_ISP_BASE),
            g(r::TA_OL_BASE),
            g(r::TA_OL_LIMIT),
            g(r::FB_W_SOF1),
            g(r::REGION_BASE),
        );
        let mut areas: BTreeMap<u32, usize> = BTreeMap::new();
        for a in &dpre {
            *areas.entry(a & !0xFFFF).or_default() += 1;
        }
        let list: Vec<String> = areas.iter().take(12).map(|(a, n)| format!("{a:06x}:{n}")).collect();
        println!("{:24}   pre areas {}", "", list.join(" "));
        if let Some(&a) = dpre.first() {
            let rd = |v: &[u8], a: u32| {
                let o = accucast_core::vram::map32(a) as usize;
                u32::from_le_bytes(v[o..o + 4].try_into().unwrap())
            };
            println!("{:24}   first at {a:06x}: console {:08x} emu {:08x}", "", rd(&fx.vram_pre, a), rd(&pre, a));
        }
    }
    println!("{same} identical, {differ} differ, {missing} without output");
    Ok(())
}
