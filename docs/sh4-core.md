# SH-4 core (`accucast-core::sh4`)

Status (2026-11-29): the interpreter, caches, Store Queues, interrupt controller, TMU and
DMA controller agree with the console wherever a console suite has measured them:
instruction fuzz (~46,000 cases), FPU sweeps, `cache_suite`, `sq_suite`, `exc_suite`
(every scenario), the undefined-opcode probe `sw_alias`, and
`dma_suite`. What is still open is collected in "Open" below. Nothing is timed: every
instruction counts as one cycle.

## What exists

- `decode.rs`: pure `u16 -> Op` decoder. `defined` is the manual's instruction set,
  FPU forms included; `decode` adds what the console does with the encodings the
  manual leaves undefined (`alias`, see "Undefined opcodes"); `decode_cached` is
  `decode` by a 64K-entry table, which the interpreter uses. Operands keep the
  manual's names; displacements are pre-scaled to bytes.
- `exec.rs`: the integer instruction set, delay slots (a branch and its slot
  run as one `step`), register banking (`SR.RB`), privilege checks, address
  errors, `TRAPA`, `RTE`, slot-illegal handling, the exception entry sequence
  (`SPC`/`SSR`/`SGR`, `EXPEVT`, `TEA`, `TRA`, vector at `VBR + 0x100`) and
  `enter_interrupt` (vector `VBR + 0x600`, refused while `SR.BL` is set).
- `fpu.rs`: single and double precision arithmetic, `FMOV` in both `SZ` modes
  (including the `XD` pairs), conversions, `FIPR`, `FTRV`, `FSCA`, `FSRRA`,
  `FRCHG`, `FSCHG`, and the `SR.FD` disable exception.
- `Bus` trait: memory and instruction fetch go through it, plus a `cache_op`
  hook for `PREF`/`OCBI`/`OCBP`/`OCBWB`/`MOVCA.L`. The core checks alignment
  itself, so a bus only sees aligned accesses.
- `cache.rs`: `CacheBus`, the I- and O-caches and the Store Queues in front of
  physical memory (`PhysMem`).
- `onchip.rs`: `OnChip`, the P4 registers behind the caches: the exception registers,
  `intc.rs` (the interrupt controller), `tmu.rs` (timers), the performance counters
  (elapsed-time mode only) and `dmac.rs` (DMA controller). Other on-chip modules are
  plain storage: the serial ports (SCI, SCIF), watchdog, on-chip RTC, UBC, bus state
  controller, refresh, clock and power control; `OnChip::touched` lists what a program
  used.

Not modelled: the MMU/TLB (`LDTLB` is a privileged no-op, no translation, no TLB
exceptions), standby modes, and every cycle count (`Cpu::insns` counts retired
instructions; the machine charges one cycle each).

## Checked so far

`cargo test -p accucast-core` has the unit tests (encodings, flags, delay slots, the
manual's `DIV1` routine, `MAC`, banking, exceptions, FPU, caches, TMU, DMAC) and the
console comparisons: `tests/hw_suites.rs`, `tests/elf_suites.rs` (the console programs
run whole on the emulator), `tests/fp_sweeps.rs`, `tests/sw_alias.rs`. The tests
before the console was reachable were checked only against references:

Decoder legality was compared with GNU binutils (`sh-elf-objdump -m sh4`, from
the KOS toolchain) over all 65,536 opcodes:

```sh
cargo run -q -p accucast-core --example decode_dump > mine.txt
python3 -c "import struct; open('all.bin','wb').write(b''.join(struct.pack('<H',w) for w in range(65536)))"
sh-elf-objdump -D -b binary -m sh4 -EL all.bin > all.dis   # compare legal vs `.word`
```

The sets agree except for `LDC Rm,SGR` and `LDC.L @Rm+,SGR` (32 encodings),
which binutils accepts and the SH7750 manual leaves out. The console has both
(`sc_ldc_sgr`, 2026-11-29); `decode_dump` lists the manual's set (`defined`), and
`decode` adds them with the other undefined opcodes the console runs (below).

A differential test against GNU's SH simulator (`refsim/`, `refdiff` example,
see `refsim/README.md`) runs random integer and single-precision FPU
sequences through both, now including loads, stores, branches and delay slots
into a scratch buffer: 80,000 cases, 152 instruction families, no mismatches
(2026-11-25). Every opcode the decoder accepts also executes without an
illegal-instruction exception (`every_decoded_opcode_executes`). Neither is
hardware evidence: the simulator follows the same manual, and its FPU and
`LDC SR` are known to be unreliable.

### SingleStepTests/sh4 (Reicast's interpreter)

[SingleStepTests/sh4](https://github.com/SingleStepTests/sh4) (MIT) holds 500
tests for each of 233 encodings (with their `SZ`/`PR` variants), generated from
Reicast's interpreter, not from hardware: initial state, the opcode stream
`NOP, op, ADD R1,R1, NOP, ADD R2,R2`, and the final state plus the memory
accesses. Clone it next to the other references
(`git clone --depth 1 https://github.com/SingleStepTests/sh4 refs/SingleStepTests-sh4`)
and run `cargo run --release -p accucast-core --example sst_sh4 [--show K] [pattern]`.
The runner reads the `.json.bin` files directly. The suite assumes a core that
never checks privilege, `SR.FD` or alignment, so it runs with `Cpu::faults =
false`; its `FP1` is the register file software sees as FR and `FP0` the XF
file; it keeps reserved `FPSCR` bits 31:22 and drops `SR.RB` in user mode.
Result on 2026-11-29: **115,120 of 116,500 tests pass (98.8%)**. The 43 `DIV1 Rn,Rn`
and 200 `RTE` failures are where the console disagrees with Reicast (`DIV1` below;
`RTE`'s delay slot runs with SSR in SR on the console, "Exceptions, decode and slots").

Findings it forced (all of them now agree with QEMU as well):
- The register bank in use is `MD && RB`: in user mode R0-R7 are bank 0 whatever
  `SR.RB` says (`Cpu::set_sr`).
- `DIV1 Rn,Rn`: Reicast, the GNU simulator and the manual's pseudocode read `Rm`
  after `Rn` is shifted. **The console does not** (see "Instruction fuzz on the
  console"), so the core reads `Rm` first and fails those 43 suite tests.
- `FPSCR.DN` flushes denormal operands and results to zero in `FADD FSUB FMUL
  FDIV FSQRT FMAC`.

What still differs, none of it a known core bug:
- `SLEEP`: the suite keeps executing, the core halts. `TRAPA`: the suite treats it
  as a plain instruction (no exception entry). Suite limits, not evidence.
- `FCNVDS`/`FCNVSD` with `PR = 0`: the suite converts; the core, as the console, does
  not trap, but leaves the value (one the console writes and nobody has explained).
- `FTRC` of a large positive float: the suite gives `0x7FFFFF80` (a Reicast
  quirk), the core and, to my knowledge, the hardware saturate to `0x7FFFFFFF`.
- `FIPR`, `FTRV`, `FSCA` (and one `FADD`/`FDIV` each): last-bit and overflow
  sign differences. The core sums `FIPR` in `f64`, uses libm for `FSCA`; the
  hardware's internal precision and its sine table are exactly what only the
  console can settle.

## Open

Settled on the console since the core was written (see the sections below): delay-slot
rules and `SPC`, alignment and privilege faults, `MAC`, `DIV1`, NaN, rounding, FPU
exceptions, the interrupt controller, undefined opcodes, the DMAC. Still open:

1. **FPU numerics:** `FIPR`/`FTRV` are bit-exact since 2026-12-10 (every console sweep;
   the multipliers' carry-save tree is modelled, `fpu.rs` `dot_lost`). `FSRRA` is exact since 2026-12-09: the console's
   result for every mantissa and exponent parity, under both rounding modes, is in
   `sh4/fsrra_*.zst`.
   `FTRC` (single and double, DN on and off) matches the console in every value and
   flag since 2026-12-09, including the manual's special cases.
2. **Encodings:** the value `FCNVSD`/`FCNVDS` write with PR = 0 (they run without
   trapping, as on the console, but leave FRn/FPUL unchanged; `sw_fcnv` has four random
   states of it, `sw_fpufr`, `sw_fpudn` and `sw_fptiny` more, and no formula fits yet);
   the U flag of one `FTRV` ("FPU modes"); whether `0x0119` (sets T) clears M and Q;
   whether rounding toward zero flags overflow for an exact result less than an ulp
   past the largest finite value (accucast-core flags O wherever rounding to nearest would
   overflow; IEEE and x86 do not, so the host path leaves such results to the full path).
3. **Not measured:** FPU exceptions in double precision and for `FIPR`/`FTRV`/`FCNV*`;
   a general exception while SR.BL = 1 (a manual reset, from the manual); interrupt
   ties between equal priorities; `MMUCR.SQMD`; DMAC request sources other than auto and
   CH2, and a CH2 request longer than `DMATCR2` allows.
4. **Not built:** the MMU, the on-chip modules listed under "What exists" as storage,
   the real boot ROM (dcload and the ROM's system calls are stood in for).
5. **Time:** instruction issue, latencies, the caches and the bus are modelled from the
   console's measurements (`docs/sh4-timing.md`; `sh4/timing.rs`, `sh4/bsc.rs`). DMA
   taking the bus and the tile accelerator's own timing are not.
6. **Speed:** about 40-45 MIPS on KOS programs before the timing model, 5 to 13 with it; `examples/mips_bench.rs` measures
   the layers (docs/running-programs.md, "Next"). Items 5 and 6 together led to
   the fast core (`sh4::fast`): the console's timing measured first, then blocks decoded
   from the instruction cache, run as generated code, step for step with the interpreter.

## Caches (`accucast-core::sh4::cache`)

`CacheBus<M: PhysMem>` implements `Bus` in front of physical memory. It holds
the 8 KB direct-mapped I-cache (256 lines) and the 16 KB direct-mapped O-cache
(512 lines) as real state (tag, V, U, 32 bytes of data), and models `CCR`
(`OCE`, `WT`, `CB`, `OCI`, `ICI`, `ORA`, `OIX`, `ICE`, `IIX`), the cached and
uncached mirrors (P0/U0 and P3 write-through if `WT`, P1 write-through unless
`CB`, P2 never cached), `PREF`/`OCBI`/`OCBP`/`OCBWB`/`MOVCA.L` on cached lines,
and the P4 address and data arrays (`0xF0..`, `0xF1..`, `0xF4..`, `0xF5..`,
associative writes through address bit 3), and the Store Queues (below). The MMU and the TLB
arrays are not modelled. There is no timing.

Unit tests cover mirror visibility, write-back ordering, aliasing,
OCBI/OCBP/OCBWB, MOVCA, OCI, stale instructions, arrays, RAM mode, and the interpreter
running through the cache.

### Cache assumptions (measured on the console, 2026-11-25: see "Measured" below)

`hil/tests/cache_suite` runs 17 scenarios on the console from P2 on an
uncached stack with interrupts off, and prints `CS <id> <name>: <values>`.
`cargo run -p accucast-core --example cache_suite_model` prints the same lines from
the model, so `diff` lists every disagreement. Captured on 2026-11-25: all but
scenario 19 agree ("Measured on the console" below). What the model does, by scenario
(written before the capture, which confirmed it):

- 0 CCR: only the bits above are stored, `OCI`/`ICI` read as 0 (reserved bits
  might be writable).
- 2, 3, 4 write policy: P1 copy-back iff `CB`, P0/P3 copy-back iff `!WT`;
  write-through misses do not allocate; copy-back write misses allocate with a fill.
- 5, 6, 7 `OCBI` drops dirty data, `OCBP` writes back then invalidates,
  `OCBWB` writes back and keeps the line. `MOVCA.L` on a miss allocates
  without a fill, so the other seven words are whatever the entry held before
  (the model keeps the previous line's bytes; the hardware may differ).
- 8 index: normal index is address bits 13:5; `OIX` replaces bit 13 with
  bit 25. Tags are physical bits 28:10 in every mode.
- 9 `OCI` discards dirty lines without writing back.
- 10 O-cache address array: `tag<<10 | U<<1 | V`; a non-associative write over
  a valid dirty entry writes that line back first; an associative write only
  changes an entry whose tag matches the data's tag, and writes no data back.
- 11 data arrays are plain longword windows onto line data (no index mode).
- 12-14 I-cache: fills read memory (not the O-cache), so dirty operand data is
  invisible to instruction fetch; `ICI` and address-array writes invalidate;
  the I-cache address array holds `tag<<10 | V`.
- 16 `ORA`: half of the array (entries 256-511) is RAM reached through
  `0x7C000000-0x7FFFFFFF` (physical address bits 28:26 = 111); the other half
  is ordinary cache indexed by bits 12:5; RAM mode needs `OCE`. Scenario 16
  runs last because a wrong RAM window sends the access to the bus.
- `IIX` and `ORA`+`OIX` combinations are implemented from the manual but have
  no scenario yet.

## Holly interrupts (`accucast-core::holly`)

`Intc` holds `SB_ISTNRM`, `SB_ISTEXT`, `SB_ISTERR`, the nine `SB_IML{2,4,6}{NRM,EXT,ERR}`
masks and the PVR/G2 DMA trigger masks (`0x005F6900-0x005F6957`, wired into
`memmap::Dreamcast`). Devices call `raise_normal`/`raise_error`/`set_external`;
`Intc::pending(imask)` gives the `INTEVT` code for the CPU, which passes it to
`Cpu::enter_interrupt` (interrupts now set `Cpu::intevt`, not `expevt`).
Taken from the manual (section 2.7): write-1-to-clear on `ISTNRM`/`ISTERR`,
`ISTEXT` read-only, `ISTNRM` bits 30/31 are the OR of `ISTEXT`/`ISTERR`, level 6 over 4 over 2.
Bit numbers are named only where the manual pins them (render done 0-2, V-blank in/out 3/4,
H-blank 5, TA opaque list 7, DMA ends, external GD-ROM/AICA/modem/expansion 0-3).
KOS's V-blank, Maple and render-done handling runs on this in the console programs
(`tests/elf_suites.rs`), but no suite has measured it directly: the summary bits never
raising an interrupt on their own, levels 6/4/2 giving `INTEVT` 0x320/0x360/0x3A0 at
SH-4 priority 6/4/2, the masks keeping all 32 bits, sub-word accesses (dropped here) and
reset values (all zero here) are from the manual.

## Store Queues and the TA FIFO

`CacheBus` holds SQ0 and SQ1 (32 bytes each) at `0xE0000000-0xE3FFFFFF` and
`QACR0/1` (`0xFF000038/3C`, only bits 4:2 stored). Address bit 5 picks the
queue and bits 4:2 the word. `PREF` on that area writes the whole queue as one
32-byte burst (`PhysMem::write_line`) to external address
`QACR[4:2] << 26 | addr[25:5] << 5`; words not rewritten since the last flush
go out with their old contents. `Stats::sq_flushes` counts flushes.

`memmap::Dreamcast` captures 32-bit writes to the TA FIFO in `ta_poly` (polygon
path, `0x10000000-0x107FFFFF`, mirror `0x12000000`) and `ta_yuv` (YUV path,
`0x10800000-0x10FFFFFF`, mirror `0x12800000`), in arrival order; `accucast-pvr::system::System`
feeds the polygon path to its Tile Accelerator. Texture writes through the TA
(`0x11000000`/`0x13000000`) go to VRAM's 64-bit path, or its 32-bit path when bit 0 of
`SB_LMMODE0`/`SB_LMMODE1` is set (both 0 at boot: measured by `dma_suite`).

Measured with `hil/tests/sq_suite`: `QACR` keeps only bits 4:2, the
destination is built as above, a flush sends stale words (all four scenarios
match the model). Completion timing is not measured (the console program waits
with dummy reads of the SQ area; the model flushes instantly). Reads of the SQ area return 0, even for
words just written, in privileged and user mode (measured with `exc_suite`,
2026-11-29). Not modelled: `MMUCR.SQMD` (user-mode access) and flushes with the
MMU on.

## Instruction fuzz on the console (2026-11-25)

`hil/insn_fuzz.sh` runs the same random cases as `refdiff` on the Dreamcast
(from uncached RAM, interrupts off) and compares all 472 bytes of state with
accucast-core. About 46,000 cases ran in the last pass (single instructions and
sequences of up to 6, 165 instruction families). Every integer, memory, branch
and FPU-move case agrees; what remains is the table-driven numerics listed under
"FPU numerics still open" plus the unmodelled `FPSCR` cause/flag bits (hardware
sets cause and flag bit 2, inexact, on an inexact `FSUB`).

What the console taught the core (each has a unit test in `sh4/tests.rs`):
- **`FMOV` with `SZ=1` needs an 8-byte aligned address**; 4-aligned faults
  (write address error `0x100`).
- **A not-taken `BT/S` or `BF/S` still decodes the next instruction as a delay
  slot**: a branch or PC-relative load there raises slot-illegal (`0x1A0`).
- **`DIV1 Rn,Rn` reads `Rm` before shifting `Rn`**, against the manual's
  pseudocode, the GNU simulator and Reicast.
- **`MAC.L @Rn+,@Rn+` (and `MAC.W`) read two consecutive words**: `Rn` is read and
  incremented before `Rm`.
- **`MAC.L` with `S=1` saturates the true sum to 48 bits** (no 64-bit wrap
  first); **`MAC.W` with `S=1` leaves `MACH = 1` on saturation**.
- **Any NaN result of `FADD FSUB FMUL FDIV FSQRT FMAC FSRRA FIPR FTRV` is
  `0x7FBFFFFF`** (`0x7FF7FFFFFFFFFFFF` in double), also when an operand was a
  quiet NaN.
- **`FPSCR.RM=1` rounds toward zero** in `FADD FSUB FMUL FDIV FSQRT FMAC FLOAT
  FCNVDS` (single and double).
- **`FCNVSD`/`FCNVDS` obey `DN`** (a denormal input becomes zero) and give the
  default NaN.

FPU numerics, measured with `hil/fp_sweep.sh` (one instruction over many inputs;
`fpsweep` replays them through the core; samples in `hil/hw/fp_sweep`, checked by
`tests/fp_sweeps.rs`):
- **FPSCR cause and flags:** each arithmetic operation replaces the cause field
  (bits 16:12) with its I/U/O/Z/V exceptions and ORs them into the flags (bits
  6:2). `FSCA`, `FSRRA` and `FIPR`/`FTRV` raise inexact whenever they run (also for
  exact results). The core has all of it for `FADD FSUB FMUL FDIV FSQRT FMAC FSRRA
  FSCA FIPR FTRV FLOAT FCNVDS FCNVSD FTRC FCMP`: 0 flag mismatches in 46,016 fuzz
  cases and in every sweep.
- **NaN quiet bit is inverted:** `0x7FBFFFFF` (the default NaN) is quiet; a NaN with
  mantissa bit 22 set, such as `0x7FC00000`, is signalling and raises invalid, in
  arithmetic and in `FCMP/EQ` and `FCMP/GT`.
- **`FMAC` is fused and exact:** 0 mismatches, flags included, over 50,000 inputs.
- **`FSCA` is a measured table.** All 65,536 results are multiples of 2^-26 within
  about 8 of that of the exact sine, with no table structure to recover, so
  `sh4/fsca_sin.bin` (and `fsca_sin_rz.bin` for `RM = 1`, also the reset value)
  holds the console's output for angles 0..0x7FFF; cosine is the sine a quarter turn
  on, the second half turn is the first negated.
- **`FIPR` and `FTRV` rows** (bit-exact): each product comes from a multiplier that
  recodes one operand radix-4 Booth (FIPR FVm,FVn: FVn's element; FTRV: the matrix's) and
  sums the rows in a carry-save tree whose vectors lose their bits below column 18;
  the product is then rounded to nearest at bit 20 (`dot_lost`, `dot_product` in
  `fpu.rs`; the tree's wiring was read from two-digit probes, `hil/tools/fipr_band`).
  The products are aligned to the largest sum of input exponents, truncated toward zero
  to 27 bits below that, summed as an integer and rounded to nearest even. Correctly
  rounding the exact sum gets 93.5%.
- **`FSRRA`** is within one ulp of `1/sqrt(x)` and equals the correctly rounded value
  for about two thirds of inputs; a truncation model fits one exponent (86%) but not
  random inputs. Modelled as the rounded value.

Transport note: the cases file is read over dcload-ip. A 20,000-case run takes
about 40 seconds, but two 60,000-case runs hung at different chunks (a lost UDP
packet, not a case: the same input hung elsewhere the second time), so run
batches of about 20,000 and use different `--seed`s.

## Measured on the console (2026-11-25)

Captured on the console (`hil/hw/cache_suite.txt`,
`hil/hw/sq_suite.txt`; `crates/accucast-core/tests/hw_suites.rs` keeps the models
equal to them).

Store Queues: all four scenarios match the model exactly (QACR keeps bits 4:2,
destination `QACR[4:2]<<26 | addr[25:5]<<5`, stale words go out).

Caches, confirmed as modelled: write policy (P1 copy-back iff `CB`, write-through
misses do not allocate, P0 follows `WT`), `OCBI` discards, `OCBP` writes back and
invalidates, `OCBWB` writes back and keeps the line and does not write a line
whose U is clear, `OCI` discards dirty lines, `PREF` allocates, 16 KB direct
mapping with `OIX` using bit 25, a non-associative address-array write over a
dirty line writes it back, address and data arrays, `ORA` RAM at
`0x7C000000` (survives `OCI`), the I-cache (stale instructions until `ICI`,
fills from memory not from dirty operand data, its arrays).

Caches, learned from the hardware and now in the model:
- **`MOVCA.L` on a miss** allocates without a fill and the store is an aligned
  8-byte write: the stored word lands, the other word of its pair reads as zero
  (checked for words 0, 1, 3 and 6), the other six words keep what the line held.
- **The fill precedes the victim's write-back**: reading a mirror of a dirty
  line's physical address (bit 25 differs, same RAM) returns the old memory
  contents, then the victim is written back.
- **An associative address-array write that clears U writes the dirty line
  back** (U=0 with V=1 or V=0); one that leaves U=1 does not.

Unexplained: scenario 19 (`ocbwb_clean`) printed array bits `U=1, V=0` for a
line it had just read, after scenario 18; the same steps traced one at a time
(scenario 22) match the model, so it looks history dependent. `hw_suites.rs`
skips it.

Suite notes: a bare `(void)RD(x)` is not a load in GCC (use `TOUCH`); the
operand cache must be purged *inside* the P2 function, after its frame was
pushed, or the suite's own `OCI` discards the caller's stack; a console
program that prints a lot can lose a UDP console packet and hang, so the
suite is rerun after `accucast-hil reset` when that happens.

## FPU exceptions (measured on the console, 2026-11-29)

`exec_fpu` computes the operation's exception set before executing it (the same
`fp_status` that produces the cause and flags), then traps (`EXPEVT = 0x120`, `SPC` the
instruction or the branch for a delay slot, destination and `FPUL` not written) when:

- **an exception it raises is enabled** (I/U/O/Z/V in bits 11:7): the cause field holds
  this operation's exceptions **and the flags accumulate them too** (`sc_fe_*`: inexact
  gives `FPSCR 0x1084`, not `0x1080`);
- **it is one the console traps early**: `FADD FSUB FMUL FDIV FMAC` whenever the I, U or
  O enable is set, `FSQRT FLOAT` whenever I is, even for exact results; the cause holds
  the real exceptions, often none (`sc_fx_*`: exact operations under each enable, DN 0
  and 1; `FTRC FCMP FABS` never trap early, Z and V never cause it);
- **FPU error**: a denormal operand with `DN = 0` of `FADD FSUB FMUL FDIV FMAC FSQRT
  FSRRA FCNVSD FCNVDS` (cause E only, no flag), unless the operation is invalid or a
  division by zero, or another operand is a NaN: those win (`sw_fpudn`: a denormal and
  an sNaN give V and the default NaN, with a quiet NaN that NaN, a denormal over zero Z
  and infinity; a denormal and infinity still trap). `FCMP`, `FTRC`, `FIPR` and `FTRV`
  never raise it: they use the denormal's value (`FTRC` gives 0).

With `DN = 1` a result in the denormal range is flushed to zero and raises U and I even
when the denormal was exact (`sc_fe_underflow`; `FMAC` too, `sw_fptiny`), and `FCMP`
and `FSRRA` take a denormal operand as zero of its sign (`0x00000001 == 0x80400000`;
`FSRRA` of a negative denormal is −∞ with Z). With `DN = 0` `FMAC` writes an exact
denormal result without any flag. `FSRRA`, `FIPR` and `FTRV` are always
inexact. `SR.FD = 1` is checked first (`0x800`, `0x820` in a slot), then the FPU
exceptions; there are no illegal odd-register double forms ("FPU modes" below). Not
measured: double precision, `FIPR`/`FTRV`/`FCNV*` under the enables.

Tests: `fpu_enabled_exception_stops_the_instruction` and the others in `sh4/tests.rs`;
`tests/elf_suites.rs` `exc_suite_elf_matches_the_console` runs the whole suite.

## FPU modes (measured on the console, 2026-11-29)

`sw_fpu` (hil/exc/exc.S) runs all 4,096 `0xFnnn` opcodes with FPSCR = 0, PR, SZ and
PR | SZ from the pointer register states of `sw_alias`, recording the whole machine
(`hil/hw/exc_suite/sw_fpu.txt`, checked by `tests/sw_alias.rs`). Nothing in the FPU
space is illegal with PR = 1, against the manual's "undefined":

- **Odd register numbers in double precision** read DRn as high word FR[n], low word
  FR[n | 1] (an odd n reads FR[n] twice) and write the low word to FR[n | 1], then the
  high word to FR[n]; `FDIV` and `FSQRT` write the high word to FR[n & ~1] instead.
  With that, IEEE double arithmetic gives every `FADD FSUB FMUL FDIV FCMP FSQRT FLOAT
  FTRC FCNVSD FCNVDS` result exactly (`Cpu::dr`, `set_dr`, `set_dr_div`). `FNEG`/`FABS`
  change the sign of FR[n].
- **With PR = 1, `FMAC`, `FIPR`, `FTRV`, `FSCA` and `FSRRA` do nothing**: no register,
  no flag. `FLDI0`/`FLDI1`, `FSCHG`, `FRCHG` behave as with PR = 0.
- `FCNVSD`/`FCNVDS` with an odd register are decoded (`alias`): with PR = 1 they follow
  the rule above. With PR = 0 (any register) the console writes a value and flags
  inexact; accucast-core runs them without trapping and sets the flag, but leaves FRn/FPUL
  unchanged. `sw_fcnv` (`hil/hw/exc_suite/sw_fcnv.txt`) has them, with `FIPR` as a
  check, from four random FP states: the FRn value is nearly constant across a group
  of four registers and moves with FRn in no simple way.
- `FIPR`/`FTRV` set inexact even when the sum is exact.
- With SZ = 1 an odd register in `FMOV` is the XD pair, as modelled.
- **`0xFnmF`, beside `FMAC`, is an integer multiply-accumulate**: FRn += FR0 × FRm on
  the raw 32-bit patterns, wrapping, no FPSCR change; nothing with PR = 1, as `FMAC`
  (`FOp::Fimac`). In `sw_alias` and `sw_fpu` every FR is a multiple of 2^19, so each
  product's low 32 bits are 0 and it looked like a `NOP`; `sw_fpudn` (FR0 = 1) showed
  FRn += FRm and `sw_fimac` (`fcnv_init`'s random states, also with FR = 1 and with
  DN | RM) confirms all 1,024 runs.

Everything else agrees, except `FSRRA`'s last bit (3 values).

`sw_fpufr` runs the same sweep with FPSCR.FR = 1 (FR, FR | PR, FR | SZ, FR | PR | SZ):
everything agrees but the known `FCNV`/`FSRRA` cases. `sw_fpudn` runs it from a state of
denormals, zeros, the largest finite, infinity, quiet and signalling NaNs (`edge_init`)
with FPSCR = 0, PR, DN, DN | PR, and `sw_fptiny` from powers of two around 2^-70, so that
products and sums fall near and below the smallest normal (`tiny_init`; FPSCR = 0, DN,
RM, DN | RM). They found the FPU-error rules above and:

- **`FIPR`/`FTRV`** (`Cpu::dot_row`): with DN = 1 a denormal counts as zero for
  ∞ × 0 (V and the default NaN) but the products use its value with either DN; a row
  with a NaN gives the default NaN and flags nothing but V for an sNaN; a sum below the
  smallest normal raises U and I and is the denormal it rounds to with DN = 0
  (`0x00000208`), a zero of its sign with DN = 1, and +0 in both when it rounds to zero;
  RM = 1 truncates (`0x0d7fffff` where nearest gives `0x0d800000`). One run is not
  understood: `FTRV XMTRX,FV0` from `edge_init` (`0xF1FD`, DN 0 and 1) also raises U,
  from rows that are a quiet NaN, an sNaN, 2.0 (inexact) and an exact 0.
- **Double `FMUL`/`FDIV` near the bottom of the range** are inexact where the result is:
  an underflow to zero raises U and I (`FMUL` of 2^-1019 by itself), a quotient near
  2^-1012 sets I. accucast-core's test for inexact was a fused multiply-add residual, which
  itself underflowed; it now compares the mantissas exactly (`fpu::exact`).
- **RM = 1 in the denormal range**: 1.5 × 2^-150 truncates to 0 (`FMUL`); the
  round-to-zero step now takes the error's sign in f64.
- **Round to zero, two accucast-core bugs found by the host FPU path** (2026-11-30, from the
  x86 SSE results, not the console): a single `FADD`/`FSUB` with an operand near the
  largest float did not truncate (its two-sum overflowed in f32; now in f64), and a
  double `FMUL`/`FDIV`/`FSQRT` near the denormal range did not either (the residual
  underflowed; now taken on operands scaled to about one).
- **With PR = 1, `FMAC`, `FIPR`, `FTRV` leave a NaN in their destination as it is**
  (accucast-core replaced it with the default NaN).

## Exceptions, decode and slots (measured on the console, 2026-11-29)

From `hil/tests/exc_suite` (results in `hil/hw/exc_suite/`):

- The operand-less `0x0n..` instructions ignore bits 11:8: `0x0n08` is `CLRT`,
  `0x0n1B` `SLEEP`, `0x0n2B` `RTE` and so on for every n. Three exceptions, seen once
  the effects were recorded (`sw_sbit`, `sw_nless` from random registers with SR.S = 1):
  `0x0n48`/`0x0n58` are `CLRS`/`SETS` only for n = 0, otherwise SR.S = bit 1 of
  `Rn + R4`/`R5` (as the undefined `0x0nm8` below), and `0x0119` sets T where every
  other `0x0n19` is `DIV0U`. `CLRT SETT CLRMAC LDTLB NOP RTS` with every n agree.
- `LDC Rm,SR` and `LDC.L @Rm+,SR` in a delay slot are slot illegal (`0x1A0`).
- `RTE`'s delay slot already runs with `SSR` in `SR`, register bank included.
- Store-queue reads return 0, even for words just written.
- An exception while `SR.BL = 1` is a manual reset (from the manual; not seen yet).
- The opcode sweep (`sw_opsweep.bin`) finds only 273 opcodes illegal on the console
  (`0x0nCA/DA/EA`, `0x0n3B`-`0x0n7B`, the C/D/E codes of `0x4nm2/6/A`, `0xFFFD`); the
  6,113 others the manual leaves undefined run. What they do is in "Undefined opcodes"
  below. The sweep's FP registers are uninitialised, so 85 FPU opcodes differ by
  leftover operands, not by rule.
- Writing a TMU channel's `TCNT` while it counts does nothing: TMU2 at Pφ/4 read
  `0x7FFFFD`, `0x7FFFFB` across a write of `0xFFFFFF`, and stopped it took the write
  (`TMU_WRITE_TEST` in hil/tests/exc_suite). A watchdog "kicked" that way every 3 ms
  still fired every 1.3 s. `sh4::tmu` ignores the write; KOS stops a channel first.
- **Open:** after an unmasking `LDC`, a pending interrupt is taken before the next
  instruction; the emulator agrees in logic but reaches the timer later (one cycle per
  instruction).

## Undefined opcodes (measured on the console, 2026-11-29)

`sw_alias` (hil/exc/exc.S) runs each of the 6,113 opcodes the console executes but the
manual leaves undefined from four register states (two of pointers into a scratch area,
two random, T = 0 and 1, distinct MACH/MACL/FPUL/FP banks, FPSCR = 0) and records every
register, SR, the scratch area and any exception. The console's results are in
`hil/hw/exc_suite/sw_alias.txt` (`hil/alias_text.py` writes it from the records);
`examples/alias_match.rs` lines each opcode up with the defined instructions that give
the same four results. `decode` maps them through `sh4::alias`:

| Opcodes | On the console |
|---|---|
| 4,439 of them, among them all of `0x3nm1`, `0x3nm9`, `0x8[2367ACE]xx`, `0x0000`/`0x0001` | nothing visible: `NOP` |
| `0x2nm3`; `0x4nm1`, `0x4nm5` (m >= 3); `0x4nmB` (odd m >= 3); `0x0nm8` (m = 8, 9); `0x0nm9` (m = 5, 9, 13) | T = (Rn == Rm), as `CMP/EQ Rm,Rn` |
| `0x4nm0` (m >= 3) | `Rn += Rm`, T = (Rn == Rm) before the add |
| `0x4nm4` (m = 1, 3..15) | T = bit 31 of Rn, Rn kept |
| `0x4m36`, `0x4m3A` | SH-4A's `LDC.L @Rm+,SGR` and `LDC Rm,SGR` (`sc_ldc_sgr` reads SGR back) |
| `0x0nm3` (m = 1, 3..7), `0x4nmB` (even m >= 4) | nothing, but slot illegal in a delay slot, like the branches beside them |
| `0x0nm8` (m = 6, 7, 12..15; m = 4, 5 with n != 0, which are not `CLRS`/`SETS`) | SR.S = bit 1 of `Rn + Rm`, set or cleared (`sw_sbit`: from S = 1 and four new random states, all 768 runs) |
| `0x0119` | T = 1 (every other `0x0n19` is `DIV0U`) |
| `0xFnmF` (256) | FRn += FR0 × FRm as integers with PR = 0 ("FPU modes"); a `NOP` in sw_alias only because its FRs made every product's low word 0 |

In user mode (`sw_user`: the same list from the P0 alias of the slot with P0 pointers)
the free slots of the privileged control-register groups are illegal instructions, as
privileged instructions are: m = 5, 6, 7 of `0x0nm2` (STC), `0x4nm3` (STC.L), `0x4nm7`
(LDC.L) and `0x4nmE` (LDC), and `0x0nB8` beside `LDTLB` (`Op::PrivNop`); the SGR loads
fault too. Everything else behaves as in privileged mode.

None of them branches, and none but `0x4m36` touches memory. accucast-core now agrees with all
24,500 runs of each (`tests/sw_alias.rs`) except:

- `FCNVSD`/`FCNVDS` encodings (`0xFnAD`, `0xFnBD`) with FPSCR.PR = 0: the value they
  write ("FPU modes").
- `LDC.L @Rm+,SGR` at the odd address `0xF6466D5F` (P4) did not take an address error.
  One observation, not modelled.

## Interrupt controller (measured on the console, 2026-11-29)

`sh4/intc.rs`: `Intc` holds `IPRA/IPRB/IPRC` and a pending bit per on-chip source
(`SOURCES`: TMU0-2 `0x400/0x420/0x440`, RTC, SCI1, WDT, REF, HUDI, GPIO, DMAC (DMTE0-3,
DMAE `0x640`-`0x6C0`), SCIF,
each with its `INTEVT` and priority field). Peripherals `raise`/`clear` their source;
the machine loop calls `Cpu::poll_interrupt(&intc, irl)` between instructions, where
`irl` is the Holly pair `(priority, INTEVT)` from `Holly::pending`. A source is taken
when its priority is **greater than `SR.IMASK`** (priority 0 never; level 15 beats
`IMASK` 14 but nothing beats 15) and `SR.BL` is clear; the highest priority wins, the
IRL pins win a tie, other ties go in table order (a guess). Entry is the usual
sequence with vector `VBR + 0x600`, `INTEVT` set, `EXPEVT` untouched, `SPC` the next
instruction, `SR.IMASK` unchanged, and it wakes a sleeping core. A branch and its delay
slot are one step, so an interrupt never lands between them.

The `sc_i_*` scenarios of `exc_suite` (TMU1 as the source) agree with all of this on the
console: taken, level 15 and 0, `IMASK` equal, above and below, `SR.BL`, an unmasking
`LDC` in a delay slot, `SLEEP` wake-up and its `SPC`, an interrupt from user mode, and
the `SR` the handler sees. `sc_i_latency` is a matter of timing (on the console the
timer has already underflowed when the `LDC` unmasks) and agrees since the timing model.
The tie order between equal priorities is still a guess.

## DMA controller (measured on the console, 2026-11-29)

`sh4/dmac.rs` holds `SAR`/`DAR`/`DMATCR`/`CHCR` 0-3 and `DMAOR` (`0xFFA00000`-`0x43`);
`OnChip` moves the data through physical memory, so transfers into the TA FIFO or
texture memory take the same paths as CPU writes. `hil/tests/dma_suite` measured
(`hil/hw/dma_suite.txt`, compared by `tests/elf_suites.rs`):

- At boot (after a reset): `DMAOR = 0x8201` (DDT mode, priority CH2-0-1-3, DME);
  `CHCR1/3 = 0x5440`, `CHCR2 = 0x12C0` (KOS's PVR setting, DE off), channel 0 holding
  the ROM's last external-request transfer; `Dmac::at_boot` and `Machine::boot_dcload`
  set these. Channel 0 changes between programs (dcload or the ROM uses it), and the CH2
  registers keep what the last program left.
- Auto request (`RS` 4-6), channels 1 and 3, every unit size and address mode: `DMATCR`
  units, `SAR`/`DAR` end at start +/- count x unit (fixed stays), `DMATCR = 0`, `CHCR`
  keeps what was written plus `TE`.
- `TE` clears only when 0 is written after a read saw 1: KOS's interrupt handler writes
  `CHCR = 0` unread and its callback then sees `TE` still set. `DMAOR.AE`/`NMIF` alike.
- A unit-misaligned source sets `DMAOR.AE` (`0x8205`) and moves nothing: `DMATCR` and
  `TE` unchanged.
- The transfer-end interrupt follows `TE` and `IE` (KOS's `dma_transfer` callback runs
  once). DMAE follows `AE`.
- CH2-DMA (channel 2, `RS` 2, started by Holly's `SB_C2DST`): `SB_C2DLEN` bytes from
  `SAR2` to `SB_C2DSTAT`; after it `SB_C2DSTAT` has advanced by the length, `SB_C2DLEN`
  and `SB_C2DST` are 0, `ISTNRM` bit 19 is set, `SAR2` has advanced, `DMATCR2 = 0` and
  `CHCR2` has `TE`.

Transfers are instantaneous. The first two console runs stopped at the same place, the
dcload `printf` after a 4-byte-unit transfer on channel 1, and needed a reset; the third
run of the same scenarios, after others, went through, so the cause is not known.
