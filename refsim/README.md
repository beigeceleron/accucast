# Differential test against GNU's SH simulator

`template.S` is a bare-metal program (no OS, no KOS) that loads a test case
(r0-r14, MACH, MACL, GBR, the SR flags T/S/Q/M, FPSCR, FPUL, both FP banks and
128 instruction slots), runs the slots, and dumps the same state. `run_case`
(at `0x1000`) does that once; `_start` loops over cases read from stdin for
the simulator. accucast-core runs the very same `run_case` code, so only the
instructions in the slots can differ.

```sh
refsim/build.sh                                  # template.elf, template.bin
cargo run -p accucast-core --example refdiff -- --single 60000 --seq 40000 --len 10 --seed 7
```

`refdiff` needs the simulator (`REFSIM=path/to/run`, default
`toolchains/gdb-sim/build/sim/sh/run` in `ACCUCAST_DEPS`, the folder beside the repository). To build it:

```sh
curl -LO https://ftp.gnu.org/gnu/gdb/gdb-17.2.tar.xz && tar xf gdb-17.2.tar.xz   # in an empty directory
mkdir build && cd build
../gdb-17.2/configure --target=sh-elf --disable-gdb --disable-binutils --disable-gas \
    --disable-ld --disable-gprof --disable-gdbserver --disable-gprofng --enable-sim --disable-werror
make -j8 all-sim                                 # sim/sh/run
```

Syscalls under that simulator take the number in `r4` (exit 1, read 3,
write 4), arguments in `r5`-`r7`, and `trapa #34`.

## What is covered

Random sequences of 1-12 instructions from: all integer ALU, shift, rotate,
compare, multiply (`MUL.L`, `MULS.W`, `MULU.W`, `DMULS.L`, `DMULU.L`), `DIV0S`/`DIV0U`/`DIV1`,
`MOVT`, `SETT/CLRT/SETS/CLRS/CLRMAC`, immediate forms, `LDS/STS/LDC/STC` (and
the `.L` memory forms) of MACH/MACL/GBR/FPUL/PR, `TAS.B`, every `MOV` load and
store form (`@Rm`, `@Rm+`, `@-Rn`, `@(R0,Rm)`, `@(disp,Rm)`, `@(disp,GBR)`,
`@(disp,PC)`, `MOVA`, the GBR `AND.B/OR.B/XOR.B/TST.B`), the branches `BT BF BT/S
BF/S BRA BSR BRAF BSRF JMP JSR RTS` with their delay slots (forward mostly,
sometimes backward), and single-precision `FADD FSUB FMUL FDIV FSQRT FNEG
FABS FCMP FLOAT FLDI0 FLDI1 FLDS FSTS FMOV` (register and memory forms) `FRCHG`, from
random and edge-value register states (0, 1, -1, 0x7FFFFFFF, 0x80000000,
NaN, infinity, denormals...). A 256-byte scratch buffer is part of the case
and is compared after the run along with the registers.

The generator points the registers a load, store or branch uses at the
scratch buffer or into the instruction slots, but earlier instructions may
undo that, so each candidate is first run on accucast-core with a checking bus; a
case where accucast-core faults, leaves the buffer or the slots, or runs away
(backward branches) is discarded before the simulator sees it (about 60% of
sequences). The checking bus also reloads the template for every run: a
discarded case that wrote over it once corrupted every later one.

Not yet: double precision (`FPSCR.PR/SZ`), `FMAC`, `FIPR`, `FTRV`, `FSCA`,
`FSRRA`, `FTRC`, `MAC.L/MAC.W`, `LDC/STC` of the privileged registers, `TRAPA`,
system and cache instructions, interrupts and exceptions. The simulator is
not a reference for the FPU specials or anything the console's hardware
decides (see docs/sh4-core.md).

Result on 2026-11-25: 80,000 cases (30,000 single, 50,000 sequences), 152
instruction families, 0 mismatches, the simulator never stopped on a case
accucast-core accepted.

## Findings

- **The simulator's `LDC Rm,SR` corrupts `xf1` and `xf2`** (bank 1 `fr1`, `fr2`
  read back as `0x00010000` and `0`). Found by bisecting the prologue; the
  template therefore loads the flags with `CLRS/SETS`, `DIV0S` and `SHLR`.
- **`DIV1 Rn,Rn`** (same register): the simulator follows the manual's C
  pseudocode and shifts `Rn` before reading `Rm`, giving 0. Reicast agrees.
  **The console does not**: it reads `Rm` first (`0x6E` with `T=1` gives
  `0x6F`), so accucast-core does that and the simulator comparison skips the case.
- **`MOV @Rm+,Rm`** (same register): the simulator adds the increment to the
  loaded value; QEMU, Reicast and accucast-core keep the loaded value. Excluded.
- **`MAC.L` / `MAC.W`**: the simulator implements the SH-1/SH-2 forms (a 10-bit
  `MACH` for `MAC.W` with `S = 0`, no 48-bit saturation for `MAC.L`), so it is
  no reference for the SH-4. Excluded; accucast-core follows the SH-4 manual and QEMU.
- **Delay slots**: the simulator raises an illegal-slot exception for
  `MOV.W/L @(disp,PC)` and `MOVA` in a delay slot, as QEMU does; accucast-core
  allowed them until this comparison and now raises the exception too.
- **`FTRC`** of a large positive float: the simulator returns `0x80000000`
  (the host's `cvttss2si` overflow), accucast-core saturates to `0x7FFFFFFF`. Real
  hardware saturates, to my knowledge; excluded unless `--ftrc` is given.

## Against the console

The same template runs on the Dreamcast, so the hardware can be compared with
accucast-core directly, including everything the simulator cannot judge:

```sh
hil/insn_fuzz.sh --single 20000 --seq 20000 --len 10 --seed 3
```

`refdiff --emit` writes `cases.bin` (random cases in the console's layout:
template at `0xACE00000`, case buffer `0xACE10000`, output `0xACE10400`, all
uncached), `ours.bin` (accucast-core's result for each) and `template_hw.bin`;
`hil/tests/insn_fuzz` copies the template to RAM, runs every case with
interrupts off through an assembly trampoline (`tramp.S`, which saves and
restores everything KallistiOS's C code needs) and appends the 472-byte result
to `hw.bin` after each 64-case chunk; `refdiff --compare` lists the mismatches
by instruction family. The extended set adds double precision and `FPSCR`
modes (PR, SZ, FR, RM, DN), `FIPR FTRV FSCA FSRRA FMAC FTRC`, `MAC.L/W`,
`MOV @Rm+,Rm` and `DIV1 Rn,Rn`. Cases where accucast-core sees a denormal with
`FPSCR.DN = 0` are dropped (the hardware raises an FPU error exception and
KallistiOS would not survive it); so are all cases accucast-core faults on, so a
difference in what faults is not tested here. FPSCR flag and cause bits are
compared only with `--fpscr-flags` (accucast-core does not model them yet: turning
that on shows what the hardware sets).

`cargo run -p accucast-core --example tramp_check -- hil/out/insn_fuzz` checks the
trampoline and the console runner's data path without the console: it calls
`tramp.S` the way KOS's C code would, with every register it must preserve set
to a known value, runs 300 emitted cases, and requires the registers, both FP
banks, FPSCR, GBR and MAC to come back unchanged and each result to equal
accucast-core's.

What it should settle, from docs/sh4-core.md: `DIV1 Rn,Rn`; `MAC.L/MAC.W`
saturation and MACH; `FTRC` overflow; `FIPR`/`FTRV` precision; `FSCA`/`FSRRA`
values; `FMAC` fusion; double-precision rounding and `RM = 1`; `DN` flushing;
`MOV @Rm+,Rm`; `FSQRT`/`FDIV` edge values.
