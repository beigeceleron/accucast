# FIPR product band probes

Tools from the 2026-12-09 search for how FIPR/FTRV's multipliers round (see
`crates/accucast-core/src/sh4/fpu.rs`, `dot_product`). Each writes
`hil/out/fp_sweep/sweep_in.bin` for `hil/fp_sweep.sh` (op 2, FIPR).

- `fipr_read_gen.py N SEED`: N products, each with an exact offset stepped through an ulp
  in 1/128s (129 rows a product); where the result turns reads the product as the adder
  receives it.
- `band_gen.py N SEED`: one row a product, its cut bits in 0x88000..0xD8000, with the
  offset placed so the result says whether the product came as cut or one unit more.
- `fix_gen.py a|b`: the same over 16,384 consecutive mantissas of one operand, the other
  fixed (8 fixed values).
- `band_search.rs`: searches truncated array and Booth multipliers against the labels
  (built as a scratch crate's bin; reads a `ma mb plus` label file).

What they found: the product is the exact one cut at bit 20, or one unit more; the unit
more is certain past 0xD0000 of the bits cut, never below 0x90000, and in between follows
a smooth S-curve (50% at 0xB0000). It is deterministic, asymmetric in the operands (swapping
them changes 22% of answers), independent of sign, product size and the other terms, and
not explained by a truncated array or radix-4 Booth multiplier or by dropped operand bits.
