//! Compile the window's menu's shaders (`shaders/overlay.*`) to SPIR-V with
//! `glslc` (from shaderc, as accucast-pvr's) into `OUT_DIR`, where `gui/vulkan.rs` includes
//! them.
//!
//! For Windows with MinGW (`x86_64-pc-windows-gnu`): MinGW's C++ runtime is linked in,
//! so the .exe needs none of MinGW's DLLs. Dear ImGui's crate asks for `stdc++`, which
//! the linker would take as the DLL; a folder holding only the static library, searched
//! first, makes it the static one (`-static` in `.cargo/config.toml` does the rest).
//! The icon goes in as a resource (MinGW's `windres`): Explorer shows the .exe with it,
//! and SDL gives it to the windows.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=shaders");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        static_cxx();
        icon();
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

/// The .exe's icon, `assets/logo/painting/hedgehog-painting.ico`, as a resource linked in.
fn icon() {
    let ico = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/logo/painting/hedgehog-painting.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    let out = std::env::var("OUT_DIR").unwrap();
    let (rc, obj) = (Path::new(&out).join("icon.rc"), Path::new(&out).join("icon.o"));
    std::fs::copy(&ico, Path::new(&out).join("icon.ico")).expect("the icon is in assets/logo/painting");
    std::fs::write(&rc, "1 ICON \"icon.ico\"\n").unwrap();
    let windres = format!("{}-w64-mingw32-windres", std::env::var("CARGO_CFG_TARGET_ARCH").unwrap());
    let st = Command::new(&windres).current_dir(&out).args(["-O", "coff", "-i"]).arg(&rc).arg("-o").arg(&obj).status().unwrap_or_else(|e| panic!("{windres} (from MinGW's binutils) is needed: {e}"));
    assert!(st.success(), "{windres} failed on the icon");
    println!("cargo:rustc-link-arg-bins={}", obj.display());
}

/// MinGW's static libstdc++ alone in a folder of `OUT_DIR`, searched for libraries.
fn static_cxx() {
    let gxx = format!("{}-w64-mingw32-g++", std::env::var("CARGO_CFG_TARGET_ARCH").unwrap());
    let out = Command::new(&gxx).arg("-print-file-name=libstdc++.a").output().unwrap_or_else(|e| panic!("{gxx} (MinGW's C++ compiler) is needed: {e}"));
    let lib = String::from_utf8(out.stdout).unwrap().trim().to_string();
    assert!(Path::new(&lib).is_absolute(), "{gxx} has no libstdc++.a");
    let dir = Path::new(&std::env::var("OUT_DIR").unwrap()).join("static-cxx");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&lib, dir.join("libstdc++.a")).unwrap();
    println!("cargo:rustc-link-search=native={}", dir.display());
}
