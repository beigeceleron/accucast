//! Every fixture's hardware parameter buffer and object lists must be
//! reproduced word for word by the TA model fed with the stream rebuilt from
//! them (see `accucast_hil::tareplay`), except where the hardware's own timing
//! decides the result.

use accucast_hil::tareplay::{replay, replay_real};
use std::path::Path;

/// Fixtures whose object lists depend on TA timing, not on its logic: a user
/// tile clip parameter takes effect while the TA is still binning the
/// previous large polygon (`user_clip`), so a functional model cannot match.
const TIMING_DEPENDENT: &[&str] = &["user_clip"];

/// Fixtures whose region array the scene rewrote after the TA's frames (pvr_suite's
/// `post` hook: two entries for one tile, tiles left out), which this test reads to
/// find each tile's lists: the TA's own output is not what differs.
const REGIONS_EDITED: &[&str] = &["region_multipass"];

#[test]
fn ta_model_reproduces_hardware_lists() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut failures = Vec::new();
    for n in names.iter().filter(|n| !REGIONS_EDITED.contains(&n.as_str())) {
        let r = replay(n, &root).unwrap_or_else(|e| panic!("{n}: {e}"));
        let bad = r.param_diff + r.ol_diff;
        // A fixture captured with the TA stream log carries what the CPU really sent:
        // feeding that to the TA must reproduce the hardware's lists as well.
        if let Some(real) = replay_real(n, &root).unwrap_or_else(|e| panic!("{n}: {e}")) {
            let rbad = real.param_diff + real.ol_diff;
            if !TIMING_DEPENDENT.contains(&n.as_str()) && (rbad > 0 || real.ignored > 0) {
                failures.push(format!(
                    "{n} (real stream): param diff {}, ol diff {}, ignored {}: {:?}",
                    real.param_diff,
                    real.ol_diff,
                    real.ignored,
                    &real.diffs[..real.diffs.len().min(3)]
                ));
            }
        }
        if TIMING_DEPENDENT.contains(&n.as_str()) {
            assert!(
                bad > 0 || r.unexplained_clips == 0,
                "{n} no longer needs its timing exemption"
            );
            continue;
        }
        if bad > 0 || r.unexplained_clips > 0 || r.ignored > 0 {
            failures.push(format!(
                "{n}: param diff {}, ol diff {}, unexplained clips {}, ignored {}: {:?}",
                r.param_diff,
                r.ol_diff,
                r.unexplained_clips,
                r.ignored,
                &r.diffs[..r.diffs.len().min(3)]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The `ta_stream.bin` path (used once captures carry the CPU's real stream): a
/// fixture copied with the rebuilt stream stored as its `ta_stream.bin` must
/// replay through `replay_real` exactly like the rebuilt one.
#[test]
fn real_stream_path_replays_a_stored_stream() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let tmp = std::env::temp_dir().join(format!("ta-real-{}", std::process::id()));
    let dir = tmp.join("tri_textured");
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(root.join("tri_textured")).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), dir.join(e.file_name())).unwrap();
    }
    let mut report = accucast_hil::tareplay::Report::default();
    let rb = accucast_hil::tareplay::rebuild("tri_textured", &root, &mut report).unwrap();
    let bytes: Vec<u8> = rb.stream.iter().flat_map(|w| w.to_le_bytes()).collect();
    assert!(replay_real("tri_textured", &tmp).unwrap().is_none(), "no stream yet");
    std::fs::write(dir.join("ta_stream.bin"), bytes).unwrap();
    let r = replay_real("tri_textured", &tmp).unwrap().expect("stream found");
    assert_eq!((r.param_diff, r.ol_diff, r.ignored), (0, 0, 0));
    std::fs::remove_dir_all(&tmp).unwrap();
}
