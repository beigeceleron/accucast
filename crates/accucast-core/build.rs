//! `cfg(jit)`: the host has a code generator for the block core (x86-64 and AArch64).

fn main() {
    println!("cargo::rustc-check-cfg=cfg(jit)");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if matches!(arch.as_str(), "x86_64" | "aarch64") {
        println!("cargo::rustc-cfg=jit");
    }
}
