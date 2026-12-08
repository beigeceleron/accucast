# exc_suite on the console (2026-11-29)

- `exc_out.txt`: `hil/exc_suite.sh`'s output for all 140 scenarios (the sweep's
  chunk lines left out). Run with the fixed harness (TMU0 stopped, full exc.bin).
- `sw_opsweep.bin`: the opcode sweep's table, 131072 bytes, index
  `opcode * 2 + in_delay_slot`, value `EXPEVT >> 4` of the first exception:
  0x16 the opcode ran (the TRAPA after it), 0x18 illegal, 0x1A slot illegal,
  0x12 FPU, 0xFE skipped (the skip list in hil/exc/exc.S, which now includes
  every 0x0n1B: the console sleeps on all of them).

- `sw_alias.txt`: what each undefined opcode the console runs did, from four register
  states (`sw_alias` in hil/exc/exc.S; `hil/alias_text.py` wrote this from the 6 MB of
  records in `hil/out/exc_suite/sw_alias.bin`). Format in hil/alias_text.py; checked by
  crates/accucast-core/tests/sw_alias.rs. That run's controls included `MOV.L @R1,R0` and
  `MOV.L R2,@R1` (`6012`, `2122`), which in the random passes read and wrote wherever R1
  pointed; alias_ops.bin now has `NOT R1,R0` and `AND R2,R1` there instead.
- The `sc_ldc_sgr` lines at the end of `exc_out.txt` are from a later run of that one
  scenario (same day).
- `sw_fpu.txt`: every 0xFnnn opcode with FPSCR = 0, PR, SZ and PR | SZ (`sw_fpu` in
  hil/exc/exc.S, written by `python3 hil/alias_text.py hil/out/exc_suite/sw_fpu.bin
  hil/hw/exc_suite/sw_fpu.txt fpu_desc`); checked by crates/accucast-core/tests/sw_alias.rs.
  Loads addressed by R0 alone read the boot ROM there (R0 is 0x40 or 0x78).
- `sw_user.txt`: sw_alias's list in user mode (P0 slot and pointers; `user_desc`).
  The first console run of it was void: RTE's delay slot, which loads R0, already runs
  in user mode, and the register table was a P2 address. The table is now given by its
  P0 alias.
- `sw_fcnv.txt`: FCNVSD, FCNVDS and FIPR with PR = 0 from four random FP states
  (`fcnv_desc`, `fcnv_init` in hil/exc/exc.S).
- Later the same day, all written by `python3 hil/alias_text.py hil/out/exc_suite/<name>.bin
  hil/hw/exc_suite/<name>.txt <descriptor>` and checked by crates/accucast-core/tests/sw_alias.rs
  (what each showed is in docs/sh4-core.md, "FPU modes" and "Undefined opcodes"):
  - `sw_sbit.txt` (`sbit_desc`): `0x0nm8`, m = 4..15, from four random register states
    (`sbit_regs`) with SR.S = 1.
  - `sw_nless.txt` (`nless_desc`): `CLRT SETT CLRMAC LDTLB CLRS SETS NOP DIV0U RTS` with
    every n, from the same states.
  - `sw_fpufr.txt` (`fpufr_desc`): every 0xFnnn opcode with FPSCR = FR, FR | PR,
    FR | SZ, FR | PR | SZ.
  - `sw_fpudn.txt` (`fpudn_desc`): every 0xFnnn opcode from denormals, zeros, infinity
    and NaNs (`edge_init`), FPSCR = 0, PR, DN, DN | PR.
  - `sw_fptiny.txt` (`fptiny_desc`): every 0xFnnn opcode from powers of two around
    2^-70 (`tiny_init`), FPSCR = 0, DN, RM, DN | RM.
  - `sw_fimac.txt` (`fimac_desc`): `0xFnmF` from `fcnv_init`'s four random FP states,
    FPSCR = 0, DN | RM, FR, 0.
