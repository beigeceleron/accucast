//! The cache and Store Queue models against what the console printed for the
//! same scenarios (`hil/hw/*.txt`, captured 2026-11-25 with `hil/tests/cache_suite`
//! and `hil/tests/sq_suite`). Any change to the models that moves one of these
//! lines is a disagreement with the hardware.

#[path = "../examples/cache_suite_model.rs"]
#[allow(dead_code)]
mod cache_model;
#[path = "../examples/sq_suite_model.rs"]
#[allow(dead_code)]
mod sq_model;

use std::path::Path;

fn lines(s: &str, prefix: &str) -> Vec<String> {
    s.lines().filter(|l| l.starts_with(prefix)).map(String::from).collect()
}

fn hw(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/hw").join(name)).unwrap()
}

#[test]
fn store_queue_model_matches_the_console() {
    assert_eq!(lines(&sq_model::render(), "SQ"), lines(&hw("sq_suite.txt"), "SQ"));
}

/// Scenario 19 (`ocbwb_clean`) printed a state on the console (array bits `U=1, V=0` on a
/// freshly read line) that the same steps traced one at a time (scenario 22) do not
/// reproduce; it looks history dependent and is left out until explained.
#[test]
fn cache_model_matches_the_console() {
    let model = lines(&cache_model::render(), "CS");
    let console = lines(&hw("cache_suite.txt"), "CS");
    assert_eq!(model.len(), console.len());
    for (m, c) in model.iter().zip(&console) {
        if m.starts_with("CS 19 ") {
            continue;
        }
        assert_eq!(m, c);
    }
}
