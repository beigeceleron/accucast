//! With the `gui` feature: compile the menu's shaders (`shaders/overlay.*`) to SPIR-V with
//! `glslc` (from shaderc, as accucast-pvr's) into `OUT_DIR`, where `gui/vulkan.rs` includes
//! them.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=shaders");
    if std::env::var_os("CARGO_FEATURE_GUI").is_none() {
        return;
    }
    let out = std::env::var("OUT_DIR").unwrap();
    for name in ["overlay.vert", "overlay.frag"] {
        let src = Path::new("shaders").join(name);
        println!("cargo:rerun-if-changed={}", src.display());
        let st = Command::new("glslc")
            .args(["--target-env=vulkan1.1", "-Werror", "-O"])
            .arg(&src)
            .arg("-o")
            .arg(Path::new(&out).join(format!("{name}.spv")))
            .status()
            .expect("glslc (shaderc) is needed to build the window's shaders");
        assert!(st.success(), "glslc failed on {}", src.display());
    }
}
