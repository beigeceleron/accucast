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

## Bit patterns (`pattern_gen.py`, `fine_gen.py`, `fine2_gen.py`)

With one operand a pattern of few set bits and the other random: a pattern in the second
vector (b) gives sharp thresholds, one in the first (a) does not, so b is the multiplier
side the hardware recodes. For b = 1 + 2^(i-23): at even i the product is rounded to
nearest at bit 20 (threshold exactly 0x80000); at odd i the threshold is 0x80000 plus a
loss that depends only on i (0x4000 at 1 and 3; 0x8000 at 5, 7, 9; 0x10000 at 11; 0x20000
at 17; nothing at 19 and 21). For b = 1 + 2^(i-23) + 2^-23 the thresholds at i = 12..16
are no longer sharp, though the extra bit alone costs nothing: the losses interact, so a
sum of per-digit losses does not model them (79% in the band, below a plain threshold).

## The tree (`pairs_gen.py`, 2026-12-10)

Two Booth digits of b among digits 0-8 (the only rows that reach below column 18), both +1
or a -2 with a +1/+2, a random: for each pair, how many half-adds its two rows go through
after they meet, with the sum and carry vectors cut at column 18 and 0x80000 added. Digits
{0,1,2}: 3, {0..5}: 2, {6,7}: 2, any of 0-5 with 6-8: 1. That reads as 3:2 counters on rows
(0,1,2), (3,4,5), (6,7,8); then (sum012, carry012, sum345) and (sum678, carry678,
carry345); then the first's pair with the second's sum, after which the three vectors and
the hot ones lose their bits below column 18. This model (`fpu.rs` `dot_lost`) matches
every label in hil/out/fipr: band1 (with its signs), fix_a/fix_b, pat2_a/b, fine, fine2,
pairs. `band1.lab` in the old scratchpad carries the signs; loaders that read only the
mantissas mislabel band1's negative half.
