//! The TA model fed the streams KallistiOS really sends, against the console's
//! parameter buffers and object lists.
//!
//! `kos_streams/<scene>.ta_stream.bin.zst` is the TA stream of each `pvr_suite`
//! scene's last frame, written by the suite's own capture code
//! (`hil/tests/common/hil_ta_log.h`) when the suite ran on the emulator
//! (`accucast run hil/tests/pvr_suite/pvr_suite.elf`, 2026-11-27). So it is KOS's
//! and the scene code's output on the modelled CPU, not a console capture. The
//! same run's framebuffers and TA output matched the fixtures (see
//! docs/running-programs.md), which supports it being the stream the console was
//! sent.
//!
//! Unlike `ta_replay.rs`, whose streams are rebuilt from the console's own
//! records, these streams carry everything KOS puts in them: real Strip_Len and
//! user clip codes, floating and intensity colours, off-screen geometry, blank
//! list headers. Every scene must reproduce the console's TA output word for word,
//! except `user_clip`, whose console result depends on TA timing (docs/ta-model.md).

use accucast_hil::tareplay::replay_stream;
use std::path::Path;

#[test]
fn kos_streams_reproduce_the_consoles_ta_output() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = here.join("../../fixtures");
    let mut checked = 0;
    let mut bad = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(here.join("tests/kos_streams")).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy();
        let scene = name.trim_end_matches(".ta_stream.bin.zst").to_string();
        if scene == "user_clip" || !fixtures.join(&scene).exists() {
            continue;
        }
        let raw = zstd::decode_all(&std::fs::read(&path).unwrap()[..]).unwrap();
        let stream = raw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        let r = replay_stream(&scene, &fixtures, stream).unwrap();
        if r.param_diff != 0 || r.ol_diff != 0 {
            bad.push(format!("{scene}: param {} ol {}\n  {}", r.param_diff, r.ol_diff, r.diffs.iter().take(6).cloned().collect::<Vec<_>>().join("\n  ")));
        }
        checked += 1;
    }
    assert!(checked >= 77, "only {checked} scenes checked");
    assert!(bad.is_empty(), "{} of {checked} scenes differ:\n{}", bad.len(), bad.join("\n"));
}
