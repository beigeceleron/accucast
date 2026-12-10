//! Builds `src/sh4/fsrra_rn.zst` / `fsrra_rz.zst` (the console's FSRRA results) from the
//! console sweeps of every mantissa at exponents 127 and 128:
//!
//!     hil/fp_sweep.py fsrra_range 127 $((c << 20)) 1048576   (c = 0..7, then 128)
//!     hil/fp_sweep.sh   -> hil/out/fsrra/[rz_]e{127,128}_c{c}.bin   (RM = 1: patch FPSCR in sweep_in.bin)
//!
//!     cargo run --release -p accucast-core --example fsrra_table -- [rz]
//!
//! The table is one byte an input: the console's result bits less those of the correctly
//! rounded 1/sqrt ([`accucast_core::sh4::fsrra_reference`]), for exponent 127's 2^23
//! mantissas and then exponent 128's. The differences are -2..=2.

use accucast_core::sh4::fsrra_reference;

fn main() {
    let rz = std::env::args().nth(1).as_deref() == Some("rz");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../hil/out/fsrra");
    let mut table = Vec::with_capacity(1 << 24);
    for e in [127u32, 128] {
        for c in 0..8u32 {
            let path = format!("{dir}/{}e{e}_c{c}.bin", if rz { "rz_" } else { "" });
            let b = std::fs::read(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
            assert_eq!(b.len(), 8 << 20, "{path}: not a whole chunk");
            for k in 0..1u32 << 20 {
                let r = u32::from_le_bytes(b[k as usize * 8..k as usize * 8 + 4].try_into().unwrap());
                let x = e << 23 | c << 20 | k;
                let d = r as i64 - fsrra_reference(x) as i64;
                assert!((-2..=2).contains(&d), "{path}: input {x:08x} gave {r:08x}");
                table.push(d as i8 as u8);
            }
        }
    }
    let out = format!("{}/src/sh4/fsrra_{}.zst", env!("CARGO_MANIFEST_DIR"), if rz { "rz" } else { "rn" });
    let packed = zstd::bulk::compress(&table, 19).unwrap();
    std::fs::write(&out, &packed).unwrap();
    println!("{out}: {} bytes", packed.len());
}
