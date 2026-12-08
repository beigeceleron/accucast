//! Compile `shaders/*.comp` to SPIR-V with `glslc` (from shaderc; Vulkan 1.2 target)
//! into `OUT_DIR`, where `src/shaders.rs` includes them.

use std::path::Path;
use std::process::Command;

fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let dir = Path::new("shaders");
    println!("cargo:rerun-if-changed=shaders");
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        println!("cargo:rerun-if-changed={}", p.display());
        if p.extension().is_some_and(|x| x == "comp") {
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            // render.comp also as render_soft.spv, with the software doubles (SOFT).
            let builds: &[(&str, &[&str])] = if name == "render" { &[("render", &[]), ("render_soft", &["-DSOFT"])] } else { &[(&name, &[])] };
            for (out_name, defs) in builds {
                let spv = Path::new(&out).join(format!("{out_name}.spv"));
                let st = Command::new("glslc")
                    // No -O: spirv-opt (shaderc v2026.1) aborts on the 64-bit integer code
                    // of d64.glsl; the driver's compiler optimises anyway.
                    .args(["-fshader-stage=compute", "--target-env=vulkan1.2", "-Werror", "-I"])
                    .arg(dir)
                    .args(*defs)
                    .arg(&p)
                    .arg("-o")
                    .arg(&spv)
                    .status()
                    .expect("glslc (shaderc) is needed to build accucast-pvr's shaders");
                assert!(st.success(), "glslc failed on {}", p.display());
            }
        }
    }
}
