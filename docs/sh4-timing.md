# SH-4 timing, measured on the console

What instruction sequences cost on the Dreamcast's SH7091, from `hil/tests/timing_suite`
(1,283 scenarios, 5,132 kernels, and the interrupt, bus, video and instruction-cache
probes; captured 2026-11-30 in `hil/hw/timing_suite.txt`, which takes the console about
8 minutes: `TIMEOUT=2400`. The day's first capture, before the model asked for more, is
`hil/hw/timing_suite_2026-11-30a.txt`).
`hil/timing_compare.py <console file> <emulator file>` holds the emulator to it.
`hil/timing_suite.sh` runs it, `hil/timing_report.py [name prefix...]` prints the
per-copy costs. Exact timing comes before speed: the fast core is held to this model.

## Method

A scenario is a short instruction sequence. The harness copies it R times into a loop in
RAM and runs the loop 256 times between a start and a stop of the two performance
counters, for R and for 2R copies. The difference is 256 x R copies in steady state, with
the loop, the call and the counter overhead cancelled. Counter 1 counts cycles; counter 2
takes twelve other event modes in turn, one run each, so every kernel runs twelve times
warm. Each kernel is built with its loop at an address 0 and 2 modulo 4.

The counters (KOS's `dc/perfctr.h` has the names):
- 0x23 counts CPU cycles. With PMCR bit 8 set it counts exactly 12 per cycle.
- **0x13 counts issue cycles, not instructions**: a pair issued together counts once.
  0x14 counts the pairs. Instructions = 0x13 + 0x14.
- 0x27, 0x28, 0x29 count cycles the pipeline waited for a branch, a CPU register and
  the FPU (the multiplier's wait is counted as FPU); 0x25 and 0x24 for the operand and
  instruction cache or bus; 0x10 and 0x11 branches issued and taken.

## The two results that decide the core's design

1. **The CPU repeats itself to the cycle.** With interrupts off, every kernel that stays
   inside the CPU and its caches gave the same cycle count in all twelve runs (in the
   last capture all but two scenarios, `t_bra_far` and `t_bf_far`, the largest kernels,
   spread 4 to 18 cycles). What varies is the external bus: RAM misses and uncached accesses by a few
   cycles in 10^5 (the SDRAM refresh timer), and reads of texture memory through the
   64-bit path by 3-4%. The first capture left interrupts on between runs and showed 20
   to 190 cycles of spread on a third of the kernels: that was KOS's handlers evicting
   cache lines, not the CPU.
2. **Issue timing is a function of the instruction sequence.** No straight-line scenario
   cost a different number of cycles at the other alignment. Pairs form greedily from
   wherever the last one ended, not on 4-byte boundaries (the `p_*` bodies have three
   instructions, so their copies alternate alignment, and each costs a whole number of
   cycles). Alignment shows only after a taken branch (below).
3. **Operand values do not change the time.** FDIV, FSQRT, FMUL, FMAC, FIPR, FSCA, the
   double forms, MUL.L, DMULS.L, DIV1, SHAD and SHLD cost the same on varied operands
   (chains running off to zero, infinity and denormals) as on ones (`v_*`).

So a block of decoded instructions can carry its own cycle schedule. What is left to
compute at run time is the cache and bus, branch direction, and latencies that cross a
block boundary.

## Instructions

Cycles per instruction when repeated, and whether it issues together with a NOP. The
groups are the manual's (transcribed in `refs/sh4-sim`); the console agrees with that
table except where marked.

| Instructions | Alone | With a NOP | Notes |
|---|---|---|---|
| NOP, MOV Rm,Rn, CMP/xx, TST, CLRT, SETT (MT) | 0.5 | pairs | two MT issue together, even two that both write T |
| MOV #imm, MOVA, ADD, SUB, logic, shifts, SHAD/SHLD, EXT, SWAP, DT, MOVT, ADDC/SUBC/NEGC, DIV0/DIV1 (EX) | 1 | pairs | two EX never pair |
| Loads and stores, every addressing mode, PC and GBR relative, FMOV, FLDI, FLDS/FSTS, FABS/FNEG, LDS/STS FPUL, PREF, MOVCA.L (LS) | 1 | pairs | two LS never pair |
| BT/BF not taken | 1 | pairs | |
| OCBWB | 2 | pairs | on a clean line |
| CLRMAC, STS MACx, LDS Rm,MACL, LDC Rm,SSR/SPC/Rn_BANK, STS FPSCR (CO) | 1 | no | |
| MUL.L, MULS.W, MULU.W, DMULS.L, DMULU.L, STS PR, LDS PR, STC GBR/VBR/SR/SSR/DBR/Rm_BANK | 2 | no | |
| LDC Rm,GBR, STC SGR | 3 | no | |
| **CLRS, SETS** | **3** | no | the manual says 1; two of the three are counted as register waits |
| TST.B #imm,@(R0,GBR) | 3 | no | |
| AND.B, OR.B #imm,@(R0,GBR) | 4 | no | |
| **TAS.B** | **30.24** | no | the manual says 5: on a cached line it still goes to the bus (25 cycles counted as cache/bus wait) |
| FCMP, FLOAT, FTRC (single) | 1 | pairs | |
| FADD, FSUB, FMUL, FMAC (single) | 3 chained | pairs | one a cycle when independent |
| FIPR | 4 | pairs | chained |
| **FSCA** | **5** | pairs | the manual gives no figure |
| **FSRRA** | **6** | pairs | chained |
| FTRV | 7 | pairs | chained |
| FSQRT / FDIV (single) | 11 / 12 chained | pairs | 9 / 10 when the next does not depend on it |
| FADD, FSUB, FMUL (double) | 8 chained | pairs | 6 each when independent |
| FLOAT, FTRC, FCNVDS (double) | 2 | pairs | |
| FCMP (double) | 2 | no | |
| FSQRT / FDIV (double) | 24 / 25 | pairs | |

Group against group (`g_*`): MT pairs with everything but CO; EX, BR, LS and FE pair
with every group but their own; CO pairs with nothing. As the manual says.

## What stops a pair (`p_*`: A; B; CLRMAC, 2 cycles if A and B issue together, else 3)

- `MOV Rm,Rn` feeding the second instruction does not: `MOV; ADD`, `MOV; MOV`,
  `MOV; CMP`, a load's address or a store's data from the `MOV` all issue together.
- An EX result does: `ADD` then `MOV`, `CMP`, `TST`, a load's address, a store's data or
  address using it are all 3.
- A load's result does, and costs a further cycle: `MOV.L @R9,R1` then `ADD`, `MOV` or
  `CMP` of R1 are 4.
- T does: `CMP; BT`, `CMP; MOVT`, `CMP; ADDC`, `DT; BT`, `ADDC; BT` are 3.
  `ADD; BT` (no T written) is 2.
- Writing the same thing does not: `ADD R1,R2; MOV R3,R2` and `CMP/EQ; CMP/GT` are 2.
- CLRMAC is the wrong separator after FPU work: it waits for the FPU (`FLDI1; FADD;
  CLRMAC` is 4 where `FLDI1; FADD; STC GBR` is 3), so the FPU pairs are in `f_*` below.

## The FPU without chains (`f_*`: A; B; STC GBR,R7, which is 2 cycles alone)

Each body rewrites its destination from a constant, so no copy waits for the last.

- FMOV, FLDI, FSTS and FNEG (LS) feed an FE instruction in the same pair: `FMOV FR0,FR1;
  FCMP/EQ FR1,FR2` issue together. Two LS never pair, dependent or not.
- A loaded value is a cycle late, as in the integer unit: `FMOV.S @R9,FR1` then FCMP,
  FMOV or a store of FR1 costs one wait.
- Results of FADD, FSUB, FMUL, FMAC and FLOAT: 3 cycles to an FE or FMOV consumer, 2 to
  a store's data. FDIV 12, FSQRT 11 to an FCMP.
- The vector instructions (`l_*`: X, k one-cycle ADDs, an FCMP of the result; `h_*`: X
  then an unrelated FADD or FMOV). The FCMP's cost stays flat until k passes the
  latency: FADD and FMAC to k = 3, FDIV to 12, FSQRT to 11 (as above); FIPR to 5, FSRRA
  to 6, FSCA to 6 for its first result and 8 for its second, FTRV to 6 for FR0 and 8 for
  FR3 (it delivers its four results on successive cycles). An unrelated FADD straight
  after costs 1 more after FADD, FMAC, FDIV (0) and FSQRT (0), 2 after FIPR, 3 after
  FTRV, FSCA and FSRRA: they hold the FPU that long. The model has to turn these into
  per-stage rules; the numbers are in the capture.
- FCMP's T is 2 cycles from a BT or a MOVT (one register wait).
- `FTRC; STS FPUL,Rn` costs nothing extra, but Rn is 3 cycles from an ADD (2 waits).
  `LDS Rm,FPUL; FLOAT` and `LDS; FSTS` cost nothing extra and do not pair.
- The multiplier is the FPU's: `MUL.L` then `STS MACL` waits 2 (counted as FPU), and an
  FADD after a MUL.L waits 2 as well.

## Dependencies and latencies

- A load's result is ready one cycle late: `MOV.L @R9,R1; ADD R1,R2` is 2 cycles, and so
  is the same with one NOP between. Pointer chasing (`MOV.L @R9,R9`) is 2 per load.
  A load feeding a store's data or another load's address: 3 for the two.
- An EX result feeds the next cycle: `ADD; ADD` dependent or not is 2 for the two.
  `MOV Rm,Rn` feeding an EX in the same pair is free (`MOV R1,R2; ADD R2,R3`: 1 cycle).
  `MOV #imm` is EX: `MOV #1,R2; ADD R2,R3` is 2.
- T: `CMP; BT` not taken is 1 cycle for the pair; `TST; MOVT` 1; `SETT; ADDC` 1.
  `FCMP; BT` is 2 (1 register wait), and 2 again with a NOP between.
- An address or store data from an EX in the same pair costs nothing extra
  (`ADD #0,R9; MOV.L @R9,R1`: 1 cycle).
- Post-increment and pre-decrement: `MOV.L @R9+,R2; ADD #-4,R9` is 2.
- Multiply: `MUL.L; STS MACL,R3` is 5 for the two, and 8 with an `ADD R3,R4` after.
- FPU: `FADD` into `FADD` 4 for the two; independent `FADD`s, `FMUL`s or `FMAC`s run one a
  cycle. `FADD; FMOV` of the result 3. Integer work goes on under a divide: `FDIV` and 16
  `ADD`s take 16 cycles; `FDIV` then an unrelated `FADD` 12; a use of the quotient 13.
- `STS FPSCR,R2; LDS R2,FPSCR` is 7, and 11 with an `FADD` after it.
- `FTRC; STS FPUL,R2` is 1 cycle, but an `ADD` using R2 makes it 4.

## Branches

| Sequence | Cycles | |
|---|---|---|
| BT/BF not taken | 1, pairs | |
| BF taken, to the next instruction | 2 | |
| **BF taken over exactly one instruction** | **1 for both** | not counted as a branch at all: the skipped instruction is annulled |
| BRA, BSR, BF/S taken, with the slot | 2 | BRA; BRA: 4 |
| BT/S not taken, with the slot | 1 | |
| BRAF, BSRF with the slot | 3 | |
| JMP, JSR with the slot | 3 | by difference |
| BSR; RTS and the BRA that gets out of it (6 instructions) | 8 | |
| the loop itself: DT; BT; JMP @R12; NOP | 5 | |

Where a taken branch lands (`t_*`, `k_*`):

- The target issues two cycles after a BRA, BSR, BT, BF or their /S forms issue (three
  after BRAF, BSRF, JMP, JSR, RTS), near or 16 instructions away alike. The delay slot
  goes with the branch or in the cycle after, inside those two.
- **A target at an address 2 modulo 4 issues alone**; one at 0 modulo 4 can pair with
  the instruction after it. `BRA; NOP; (NOP;) NOP` is 3 cycles with the target at 2
  modulo 4 and 2 with it at 0 modulo 4, where the target pairs with the next `BRA`.
  From the instruction after the target on, pairing is greedy again.
- **A branch within three instructions after an access that held the pipeline fetches
  its target early**: it waited in the fetch queue while the pipeline was held, and a
  target at 2 modulo 4 that hits then has the word after it in and pairs with it, a
  cycle sooner (`hil/tests/fetch_hold`, four runs: SETT, the access, 0 to 8 ADDs, BT to
  a body at either half of a word. After a read of MMUCR or a write of PTEH, with 0 to 2
  ADDs between the target pairs, from 3 on it issues alone; it pairs too after a miss in
  the operand cache, a store miss (even 8 ADDs on) or a load through P2; after nothing,
  a hit, a load's use or the multiplier's wait it issues alone). Every probe's kernel is
  called by a JSR right after the performance counter's read: entered at a word's second
  half it is a cycle quicker than when BT or BRA from a stub enters it (`fetch_map`,
  `fetch_queue`, `fetch_phase`, `fetch_early`, `ram` lines: all exact now, 46 were a
  cycle over). Modelled for accesses to the CPU's own registers (P4 reads and writes,
  the counters' included): `Pipeline::held_ago`, `EARLY_WINDOW`. Not modelled after
  misses and P2 loads (generated code takes those holds inline); the timing suite does
  not tell either way (every hold counted: 164 kernels nearer, 165 further). The block
  cores leave the instructions in the window and the target to the interpreter.
- A BT or BF taken over exactly one instruction is not a branch: `BF; ADD`, `BF; MOV.L`,
  `BF; FDIV` cost 1 cycle for the two with nothing counted as a branch or a wait, and
  `SETT; BT; ADD; CLRT` 2. BF/S and BRA over one instruction are ordinary (2).

TRAPA into a handler and back (`e_*`, a private VBR with `RTE; NOP` at + 0x100): 14
cycles for TRAPA, the entry, RTE and the return together, whatever the alignment, plus
what the handler and the code after run. Two things wait: an RTE in the handler's first
two cycles waits out the rest of them (2 register waits), and a TRAPA in the first two
cycles after the return likewise. So `TRAPA` alone is 18 a time, and still 18 with one or
two instructions after it.

The other exceptions (`e_adv_*`; the handler is `STC SPC,R0; ADD #2,R0; LDC R0,SPC; RTE;
NOP`, stepping over the instruction): an illegal instruction or an FPU exception (FDIV
by zero, enabled) and back is 20 cycles, a TRAPA with that handler 23, a read or write
address error 24 (4 of them counted as cache wait). Eight ADDs after any of them add 7.

Others (`o_*`): MAC.L and MAC.W 2; `STC SR,R1; LDC R1,SR` 7 for the two, so LDC to SR
is 5 where the manual says 4; `STS.L PR,@-Rn` and `STC.L GBR,@-Rn` 2; `LDS.L @Rn+,MACL` 1. More rows (`r_*`): `STC.L SR/VBR,@-Rn` 2, `LDC.L @Rn+,GBR` 3,
`LDC.L @Rn+,SR` 5, `LDC Rm,VBR` 3 when an STC VBR follows, `LDS.L @Rn+,FPSCR` 3,
`LDS.L`/`STS.L` of FPUL, FPSCR and MACL 1, `XOR.B` 4, and the remaining shifts, extends
and compares as their groups say.

## Memory and the bus

With the bus controller as the boot ROM leaves it (`TSR` line: `BCR1 A3020008`,
`BCR2 0001`, `WCR1 01110111`, `WCR2 618066D8`, `WCR3 07777777`, `MCR C00A0E24`,
`RTCSR 0094`, `RTCOR 005E`, `FRQCR 0E0A`), and KOS's `CCR = 0x105`:

| Access | Cycles |
|---|---|
| Operand-cache hit | 1 (issue), result as above |
| Load miss: line fill from RAM | 16.3 (15.3 waiting) |
| Store miss with the victim's write-back | 42 |
| Load miss with a dirty victim | 42 too (`m_miss_st_same`) |
| OCBP of a dirty line, OCBWB | about 10 more than of a clean one |
| OCBI or OCBP of a line that is not there | 3 |
| Write-through store that hits (CB = 0), or misses | 10.1 when they follow each other; see below |
| MOVCA.L allocating, with the victim's write-back | 12.2 |
| PREF of an uncached line | 14.3 |
| Instruction-cache miss | 14 or 24 (row) to the first instruction, 6 more before the cache answers again: see below |
| Code with no cache (P2) | 16.13 for each 32-bit word of it, whatever the two instructions are |
| Uncached RAM read (P2), long or byte | 16.13 |
| Uncached RAM write | 10.08 |
| On-chip register read (MMUCR) | 3 |
| ITLB miss the UTLB answers | 7 more |
| TLB or cache array access | 28 apart; see "The MMU" |
| Store-queue store | 1 |
| Store-queue flush to RAM (PREF) | 12.09 |
| Holly register read (PVR ID) | 76.4 |
| Texture memory read, 32-bit path / 64-bit path | 93.2 / 98.5 (the latter varies 3-4%) |
| Texture memory write, 32-bit path | 24.0 |
| Holly system-bus register read (ISTNRM) | 18.1 |
| Flash read | 172.7 |
| AICA register, sound RAM or RTC read (G2 bus) | 250 |
| TAS.B, cached or not | 30.24 |
| Boot ROM read | 205.1 |

**RAM is four banks, each with one row open** (`m_row_*`: two uncached reads of
addresses that differ in one bit). Differing in any of bits 2 to 10 the pair costs 32.26,
in any of bits 11 to 21 it costs 52.25, and in bit 22 or 23 it is 32.33 again. So bits
23:22 choose a bank, bits 21:11 a row of 2 KB, and each bank keeps its last row open
(MCR has RAS-down mode set): a read in the open row is 16.1 and one that changes the row
26.1; writes are 10.1 and 18.1. That is what the refresh costs (it closes the rows: the
next access pays the 10), and most of why evicting a dirty line costs what it does (the
write-back and the fill are in different rows).

What waits for what (`w_*`, `c_*`, `m_miss_*`):

- **A read holds the pipeline; a write does not.** After an uncached or write-through
  store, 8 ADDs cost nothing more (10.07 for the nine) and 16 cost 18.1: the store is 3
  cycles of the pipeline's time, and the bus is busy for 10, which only the next bus
  access waits for. A load miss followed by 8 unrelated ADDs is 24.3: nothing runs under
  the fill. A PREF is a fill that does not hold the pipeline (16 ADDs after it are free;
  a load of that line waits for it). PREF of an uncached address is a read like any other
  (16.1), and a store miss lets 8 ADDs run under it.
- **A filled line is not all there at once.** The word that missed is back after 15
  cycles; another word of the line 4 bytes on, or a hit elsewhere, costs nothing extra,
  but the word 28 bytes on waits 6 more, an OCBI of the line 8 more, and neither waits
  if 8 cycles of other work come first.
- Loads and fills are 16 cycles whether one byte or a line is wanted.
- A line's write-back (OCBWB, OCBP, MOVCA.L's victim) does not hold the pipeline either:
  16 or 32 ADDs after it are free. Two follow each other 10 to 12 cycles apart, but an
  uncached read after an OCBWB waits about 30. A load miss that evicts a dirty line holds
  the pipeline only to its data, as any load miss: in a loop of them (39 cycles here) the
  rest is the next fill waiting for the write-back and changing row.
- **Who waits for a fill** (`hil/tests/miss_tails`: a miss, K NOPs, then one access, for
  K = 0 to 64; `hil/tests/mmu_timing`'s loops; `bsc.rs`, the store gate). A store miss
  holds the pipeline 2 cycles, 8 with a dirty victim. Until the fill is complete every
  store waits, to whatever line, hit or miss: to the fill's first data + 8 (a load's or a
  store's miss), + 16 behind a load's dirty victim, + 16 behind a store's (+ 17 for a store
  that itself misses there). Loads of other lines never wait; a load of the filling line
  waits for its pair of words. An on-chip register whose address has the filling line's
  place in the cache (bits 13:5; the performance counters, CCR) waits as a store does, to
  data + 7. A store miss with a dirty victim and n stores to its line run at the bus's
  42.2 cycles for n up to 3 and one cycle more for each store past that (`q_stmiss_st*`:
  that is what put the gate behind a store's dirty victim at + 16).
- OCBP or OCBWB of a line that is there and clean holds nothing, but the cache is busy for
  the next cache instruction a cycle: back to back they take 2 cycles each (`s_ocbwb`), and
  a loop `ocbwb; add; dt; bf` is 4.2 cycles a turn.
- Writes to Holly: a system-bus register (ISTNRM) 12.1; a PVR register 24, 8 of them
  holding the pipeline.

The fractions are the refresh timer taking the bus now and then; it is a counter in the
CPU, so a model can run it rather than average it. The bus sampler (`TSB` lines: 1,024
reads of one address, with the cycle counter and RTCNT read after each) shows it: reading
uncached RAM in a 30-cycle loop, every 100th read (3,000 cycles; RTCOR x 16 bus cycles is
3,008) takes 10 more, with RTCNT at 1 just after. Holly and ROM reads lose 4 to 8 cycles
to it, and not at every refresh. Texture memory has its own much larger variation, on
the 64-bit path most of all.

## The instruction cache (`TSJ` lines, the `j_*` probes)

Cold runs do not say what a miss costs: the same kernel run cold twice on the console
agrees with itself in a quarter of the cases, and differs by up to 20 cycles in the
rest. The `j_*` probes miss every time instead: two blocks of code 8 KB apart share a
cache line, each jumps to the other, and the same blocks moved two lines apart are the
base. All 19 repeat to the cycle.

- A fill starts on the bus clock two cycles after the lookup (for a jump, the cycle it
  issues in), and its first instruction issues the cycle after its data: 14 cycles
  later in an open row, 24 across rows.
- The line goes into the cache over **6 more cycles, and until then the cache answers
  for no other line**, hit or miss: a jump out of a line still filling has its target
  looked up again the cycle after, so lines that evict each other fill 34 cycles apart
  across rows and 24 within one (`j_chain`), and a target that is in the cache waits
  the same (`j_far2`). NOPs ahead of the jump run under the fill (each takes half a
  cycle off the cost), and a jump late enough to find the fill just over gets its own
  two cycles sooner (`j_pre6`). A target that is in the cache, due that same cycle
  (three after the fill is all in), waits for the fill as one due sooner does
  (`hil/tests/fetch_early`, 2026-12-17: an RTS from a body that was cold, a cycle later
  with the body's target in a word's second half, returns later on the console, where the
  emulator had it sooner; a lookup two cycles later fits as well; `target_due` in
  `timing.rs`).
- The next line in sequence starts its fill two cycles after the one before is in:
  22 cycles a line through cold code at two instructions a cycle.
- **The fetch runs two words past a taken branch's own before the branch turns it.** If
  that is in the next line and the line is not cached, it is filled for nothing: the
  cache changes, and the target waits for it (`j_at24`, `j_pre12`: four fills where two
  were needed).

Code with no cache (`u_*`, 88 kernels): one read of RAM for each 32-bit word of code,
16.13 cycles, and the pipeline issues what it has, so a divide's twelve cycles are free.
Two words are read ahead: the next once the first instruction of the word in use could
issue, the one after once its last has, and that read goes in front of an operand access
only if the bus was free for it before the access got there (`u_ld_st_stack`: it fits
between a load and the store waiting for the load's data). A taken branch throws away
what was read ahead and reads its target, even when that is the very word thrown away
(32.26 a `BRA`).

**A cold branch target after a wait** (`hil/tests/fill_after_stall`, `fill_target` and
`fetch_early`, four console runs each in `hil/hw`, 2026-12-17). When a taken branch issues
as the second of a pair whose first instruction waited for an operand (a load's use,
MUL.L's `STS MACL`'s use, two loads and the second's use, `CMP/EQ` or `TST` of a loaded
value before BRA), its target, if it misses, reaches the issue 8 cycles after its word
is in, 2 after the whole line is (`TARGET_LATE` in `timing.rs`), and the fetch runs on
from it then: `MOV.L; ADD R3,R1; BT` to a line not in the instruction cache is 36 cycles
against 32 with no wait, though the warm path is only the wait's one cycle longer. The
line itself is filled on time, and the line after it too: with both cold, a target near
the line's end costs no more after the wait than with none (`fill_target`: 58 at 28-30,
60 at 20-26, 62 at 16-18, against 58 throughout with no wait), and a load at the target
waits for its data no longer (`fetch_early`). Not when the branch issues alone: after
`STS MACL` (which waited) the BT is 38 = 37 + the wait's 1, and a branch that waits
itself (`JMP @R3` straight after loading R3; `BT` waiting for `CMP/EQ`'s T) is not late
either. BT, BRA and BT/S alike. (Modelled first, 73974c0, as the fill starting 3 cycles
later: right for a target alone in its line, 2 to 4 cycles slow when the next line is
cold too or a load is at the target.)

**The fetch runs on into the next line from the third-to-last word too**
(`hil/tests/fill_target`, four console runs in `hil/hw/fill_target*.txt`, 2026-12-17: a
BT to each place in a line, cold, warm, and with only the next line out). From a branch
in a line's last two words the fetch always reaches the next line (above). From the
word before, it does when it can be there by the cycle after the branch issues
(`AHEAD_TURN`): the fetch has reached the line by then, and there is room for the line's
first instruction (the one `FETCH_QUEUE` before it issued; for a delay slot's branch, the
slot). Straight after a fill the fetch outruns the issue: a target at 16 running `ADD;
ADD; RTS; NOP` fills the next line (58 cycles against 34), `LD; ADD; RTS` at 18 (the RTS
a cycle sooner) does not. 376 of the probe's 384 lines within a cycle of the console's
(with the late target as above); the rest are a load used at a cold target, 2 cycles
quick, not modelled. It moved the CPU's pace in the TA probes enough to put
a few cases on or off the display's bursts (their tests' lists of unmodelled cases).

## More dependencies (rounds 6 to 9)

- **A reader waits for every write under way**, not the latest issued: a slow result
  lands after a faster instruction behind it has written the same register, for integer
  registers too (`q_ld_mov_add`, `q_mull_mov`, `w_float_fldi_fmov`). Two instructions
  writing the same integer register pair as any other two.
- **An instruction writing an FP register (or FPUL) with a slow result still on its way
  waits for it**, by producer: FADD, FSUB, FMUL, FMAC, FLOAT, FTRC, FCNV 1 cycle after
  the producer's issue (so the two never share a cycle), FIPR 2, FSRRA 4, FSCA and FTRV
  5, FSQRT 10, FDIV 11; in double precision FADD, FSUB, FMUL 6, the conversions 2,
  FSQRT 23, FDIV 24. This is what an `STC` behind an FTRV seemed to be waiting for.
- A store of a result can issue sooner than a use of it: FADD 2, FIPR 3, FSRRA 5,
  FSCA 5 and 6, FTRV 5, 5, 5, 6, FSQRT 10, FDIV 11.
- A double's halves are not ready together: the high word (FRn) one cycle after the low
  (FADD 8 and 7, FLOAT 4 and 3, FDIV 25 and 24); a store of either goes by the low.
- A load, store or PREF issued in the cycle an RTE returns to, or the one after, is
  made twice: 2 cycles more, and the access counted twice. Not for on-chip registers.
- OCBI of a line still filling waits for the fill's end, and 2 cycles more if it reaches
  the cache as the last pair of words goes in (`c_ld_add8_ocbi`).

## On-chip registers

Three buses, by address (`q_ld_*`, `q_st_*`):

- The cache controller, breakpoints and performance counters (`0xFF00`, `0xFF10`,
  `0xFF20`): 2 cycles more than a cache hit, read or write.
- The bus controller and DMA (`0xFF80` to `0xFFBF`): on the bus clock, 7 or 8 cycles.
- The peripherals (`0xFFC0` to `0xFFEF`: clock, RTC, interrupt controller, timers,
  serial): on the peripheral clock, a quarter of the CPU's. A read starts at the next
  multiple of 4 cycles and holds the pipeline 18 cycles (14 for an 8 or 16-bit
  register), sampling the register 4 cycles before it ends. **A write is posted**: the
  pipeline goes on after 2 cycles, the write starts on the peripheral clock and takes 8
  or 12 cycles of bus, a second write waits only for the first to have started, any
  other bus access (RAM included) waits for the bus, and the register changes 16 cycles
  after the start.
- So a timer started by a write to TSTR starts 16 to 19 cycles later, and its first
  count is the next edge of the free-running prescaler; an edge in the very cycle the
  start arrives counts. The interrupt request reaches the CPU 2 cycles after the
  underflow.

## The MMU (`hil/tests/mmu_timing`, `hil/tests/itlb_timing`, 2026-12-16)

- **A UTLB hit costs nothing**: loads, stores, cache instructions and store-queue
  flushes through any page size take what they take in P1 (`mmu_timing`).
- **An ITLB miss the UTLB answers holds the fetch 7 cycles.** A ring of jumps through
  five to eight pages (four ITLB entries) takes 7 cycles a jump more than one through
  four; replacement is true LRU (MMUCR.LRUI as the manual has it: a ring of seven pays
  two misses more, one of eight four more, where the previous lap left them). Behind an
  instruction-cache miss the two add: the fill starts 7 cycles later. Refills do not
  step MMUCR.URC; translated data accesses do.
- **An instruction TLB miss** (no UTLB entry either) searches the UTLB just as long
  before it is raised. Through a handler of LDTLB and RTE the round trip is 73 cycles
  (the model: 70); a data TLB miss's 76 to 82, as modelled.
- **A data access the UTLB refuses** (a write to a read-only page: 0x0C0; a first write
  to a page whose dirty bit is clear: 0x080) raises its exception 4 cycles later than an
  address error does (`mmu_detail` `X` lines: 95 against 91 for the same handler; the
  address error itself, 64, as modelled). A fetch the ITLB refuses (user mode, a page
  for privileged mode only: 0x0A0) raises its exception 3 cycles later than the model's
  other fetch faults, as late as a user jump into P1's address error; when the ITLB had
  to be filled first, the refill's 7 come before it (`hil/tests/mmu_user`: 96 and 103).
- **An RTE made with SR.BL already clear** (dropping to user mode, or any RTE outside a
  handler) is not followed by the two cycles a TRAPA or faulting access waits out after
  a handler's RTE (`e_*`): on the console a TRAPA straight after one is 96 in user and
  privileged mode, translation on or off, where the emulator has 99, and a load straight
  after it is 2 cheaper there. The rule taken: the wait is the BL bit clearing, so an
  RTE issued with BL clear has none (2026-12-17; the block cores run a block ending with
  an RTE from its schedule only with BL set, the interpreter running it otherwise). Still a cycle more
  than the console on those lines (a TRAPA 97 against 96), two for a refused data
  access; an RTE returning a cycle sooner with BL clear would fit 11 of `mmu_user`'s 17
  lines exactly but put a user jump into P1 a cycle short, so it is not taken.
- **LDTLB** takes 3 cycles with nothing beside it (`ldtlb; add` loops: 3 + 1 + the loop).
- **MMU registers** cost 2 cycles more than a cache hit, as the cache controller's, and
  a write to PTEH 3.
- **The TLB and cache arrays** (`0xF0` to `0xF7`, all eight alike, read or write) are
  slow: in loops of five instructions or more an access comes every 28 cycles, or the
  loop and 13 when that is longer (a load's use one cycle after that). Modelled as
  accesses 28 cycles apart that hold the pipeline to 13 after issue. In shorter loops
  the console is faster, and not by a rule found: `ld; dt; bf` and `ld; add; dt; bf`
  run two accesses in 28 cycles, and a load whose value is used one instruction on
  (`ld; add #1; add r0; dt; bf`) one every 9. A single access timed by the performance
  counter costs 3 to 22 cycles by what follows it. Not modelled.
  `hil/tests/mmu_detail` looked closer, with code written for each case (`A` lines):
  - The access is put off. With 14 or more single-cycle instructions after it, one
    access costs 14. A register read (the performance counter, MMUCR) or RAM load 3 to
    12 instructions after it waits until about 26 cycles after the access, while one 0
    to 2 instructions after goes first and does not wait (the access then costs 3 by the
    counter); a load from RAM, or a use of the value, exactly 2 instructions after it
    makes the whole access cost 3.
  - In straight code a second access 3 to 10 instructions after the first is all but
    free (15 for both); 12 to 20 apart, 30 to 27; from 22 apart, 24 to 27.
  - In loops `acc; x1; x2; dt; bf`: 28 cycles a turn when the loop is five cycles or
    more, 14 when it is four (x2 pairs with DT), 9 for a load used two instructions on.
  - **It goes by where the access sits in its 32-bit word of code** (`hil/tests/
    array_align`, `hil/hw/array_align.txt`: the same code at every 2-byte offset of a
    line). In the word's second half, an access in straight code costs 3 cycles (6 for
    two, 4 or 12 apart) whatever follows; in its first half, 17 to 30 as above. Loops
    turn it round: a four-cycle loop is 10 a turn with the access first in its word, 23
    second; a load used two on, 3 and 22. So the access most likely holds the 32-bit
    instruction fetch, and what that costs depends on what the fetch still needs.
  - `hil/tests/fetch_queue` (`hil/hw/fetch_queue.txt`): N single-cycle instructions,
    the access, K more, the return, entered at either half of a word. In straight code
    the access is slow exactly when it sits in a word's second half, the other way
    round for the first instruction of the call (335 of 336 cases, K 2 or more); slow,
    an on-chip register read after it waits until about 25 cycles from the access (cost
    25 - K), and with 10 or more instructions between the cost levels at 10 to 18 (by
    N). Fast, it is 3, and so is any access with 0 or 1 instructions after it. A taken
    branch within 3 instructions after the access makes either 15. A stall or a load
    right after the access can make a slow one fast (`mmu_detail` `use`, `then`), and in
    loops the half that is slow depends on the body. So what decides is most likely
    whether the access meets an instruction fetch in a given cycle, which the
    emulator's fetch model does not place exactly (the gap from the access to the next
    word fetch in that model separates fast from slow only 60/40).
  - `hil/tests/fetch_map` (`hil/hw/fetch_map.txt`): what comes before the access varied
    (single-issue ADDs, dual-issue NOP+ADD pairs, a load-use stall, a MUL.L/STS MACL
    stall), entered by a call (a delayed branch) or by BT, at either half of a word.
    Single-issue code follows the half-word rule; after the multiply's stall the first
    access is the other way round, as after a branch. With pairs (two instructions a
    cycle, a word a cycle from the fetch) it is the same for every count of pairs:
    slow entered at a word's first half, and at its second half fast after a call but
    slow after BT. A call and BT differ only where the fetch cannot get ahead of issue
    (pairs, or the first two instructions after the entry), so the branch sets a fetch
    phase that lasts until the queue fills. Tried against the emulator's issue cycles and
    found not to fit: a 32-bit fetch whenever the queue has room (any size, any offset:
    129 of 140, missing every pair case entered at a word's second half by a call), a
    64-bit fetch every second cycle, and slow by issuing first or second of a pair.
  - `hil/tests/fetch_phase` (`hil/hw/fetch_phase.txt`): BT, BT/S and BRA from a stub,
    at either half of a word, all set the same phase; only the call from the timing
    routine differs (into a word's second half the access follows the steady rule from
    the first instruction, as if the fetch had a head start). `hil/tests/fetch_early`:
    what the call has is the performance counter's read just before it: a read of MMUCR
    (and its use) before BT does the same, a load-use or multiply stall does not. So the
    instruction fetch and the P4 accesses share something.
  - **With the early fetch (see the branch section) in the model, the rule in straight
    code is found** (2026-12-17, the emulator's issue cycles against fetch_queue,
    fetch_map and fetch_phase): an access is slow when it issues paired with the other
    instruction of its own 32-bit word (360 of 361 cases), fast when its pair straddles
    two words (287 of 291), and slow when it issues alone as a target at 2 modulo 4 (10
    of 10). Every "flip" above (the call's first instruction, pairs, the multiply's
    stall) is that rule once the target's pairing is right. Left: a taken branch within
    3 instructions after (15); the loops (`array_align` `L`: at 0 modulo 4 `au`, with a
    stall after the access, is fast, `an` 10 a turn, `aa` 22), which want the fetch
    cycle by cycle. Slow costs the pipeline about 13 cycles more than fast, some 18
    after the access, and a later P4 access cannot end before about 26 to 31 after it
    (`mmu_detail` `pad`).
  No rule found fits the loops and the straight code together; the model is the
  28-apart one above, which holds wherever there are 14 instructions between accesses
  and in loops of five cycles or more (what cache-flush and TLB set-up loops are).
- From P2 (where the manual has array accesses made) the uncached fetch hides all of
  it.
- KOS's `mmu_reset_itlb` steps through the ITLB address array by 0x10000, and the entry
  is in bits 9:8: it empties entry 0 four times and leaves the other three.

## Interrupts (`TSI` lines)

TMU1 counts `k` down at Pck/4 with its interrupt at level 15 while a sled of `ADD #1,R2`
runs one a cycle, so the interrupted instruction's index is the cycle the interrupt
landed on. A delay of `d` passes of a 3-cycle loop comes before the start.

- The handler's first three instructions are done a constant 18 cycles after the sled
  started plus the index (`e - i = 18` in all 80 probes that stay in warm code). The
  entry itself is that less the fixed instructions either side: the model will say.
- The index is `16k + 14 + p`, with `p` from 0 to 15 and going down by 3 for each extra
  pass of the delay loop, wrapping: **the prescaler runs free**, it is not restarted by
  TSTR, and one count is 16 CPU cycles.
- The same `k` and `d` give the same index every time.
- **An interrupt never lands inside a pair.** On sleds of `ADD; NOP` and of `NOP; ADD`
  every interrupted index is even, and on a sled of `BRA` with its slot too. On two-cycle
  instructions (STC GBR, MUL.L) and on FDIV it lands at any instruction boundary, and
  the handler is the same 18 cycles on from where the instruction began. After a load it
  is 22 (21 on `MOV.L; ADD` pairs): the handler's first instruction issues 6 cycles after
  the instruction it replaced, and no sooner than 11 after the last instruction that
  made an operand access issued (10 if that was the second of a pair).
- The issue counter counts the instructions thrown away: 2 as a rule, 1 if the next was
  a two-slot instruction or had a cycle to wait, none if it had more.
- **The cycle counter stops in SLEEP**: with `SLEEP` in place of the sled the count is
  the same 53 for every `k`. The model has the clock run 12 cycles on after the SLEEP
  and 16 before the handler, which gives the 44 the probe reads at its low end (the
  console reads 40 to 60).
- Waking from SLEEP: the handler reads TCNT1 after 0 to 15 passes of a 3-cycle delay,
  awake and asleep. The count it reads steps up at the same delays in both (2, 7 and 12
  passes: every 16 cycles) and is one higher from SLEEP, so the handler runs about one
  tick, 16 cycles, later; from SLEEP the longer delays read a tick more or less from run
  to run.

Three things went wrong on the way and are worth knowing: the interrupted index only
means cycles when the whole sled and the handler are in the I-cache beforehand (a warm-up
run that waits for the timer on cold code does not get as far as the measured run will);
with interrupts open between runs KOS's handlers evict lines; and the handler must not
share an I-cache entry with the sled in use (it cost 24 cycles when it did), so the
probe's code sits at fixed entries now.

## Video against the CPU (`TSV` lines)

300 consecutive changes of the scanline counter in `SPG_STATUS`, VGA mode: 6,339.6 CPU
cycles a line (the poll is good to about a hundred cycles, so +/- 0.3). Then the cycle
count at the start of each of 120 frames (`TSF`): 3,328,324.84 a frame, 6,339.6664 a
line, +/- 0.002. 858 dots at 133/18 CPU cycles each is 6,339.6667: **the CPU clock is
133/18 of the 27 MHz video clock, exactly**, 199.5 MHz, and the two cannot drift.
`spg::CPU_HZ` was KOS's 199,499,520 (6,339.651 a line) and is 199,500,000 now.

## Store queues

A flush (PREF) holds the pipeline 2 cycles and the bus 12 (20 across rows). A store to
the queue being flushed waits for the flush to end; a store to the other does not
(`m_sq_st_same`, `m_sq_st_other`). To the tile accelerator's input with nothing set up
to take it a flush took 1,592 cycles, which says nothing about a frame being drawn;
`pvr_suite`'s draws are the measure of that (below).

## DMA (`hil/tests/ta_dma_time`, 2026-12-09)

Three console runs, `hil/hw/ta_dma_time*.txt`; the model is `sh4::onchip` (the
transfers' times) and `Bsc::dma_begin` (the bus beside them), held to the probe by
`crates/accucast-hil/tests/ta_dma_time.rs`.

- **CH2-DMA** (RAM to Holly, KOS's and the games' way to the TA and texture memory)
  moves 32-byte lines at 8 cycles each in groups of 8 (256 bytes) with 28 cycles between
  groups: 23,600 cycles for 64 KB, about 555 MB/s. `ISTNRM` bit 19 comes up some 30
  cycles after the last line. Into the TA it goes at the TA's pace
  ([ta-model.md](ta-model.md)).
- **The DMAC's own transfers**, RAM to RAM in 32-byte units: 46 cycles a unit, and the
  RAM refresh's 16 every 3,008 (94,740 cycles for 64 KB in burst mode). Smaller units
  are not measured (the model takes 24).
- **The CPU beside them.** Code that does not leave the caches runs as fast as alone.
  An access to the bus waits for the DMA's window in progress (a CH2 group, a
  cycle-steal unit, a whole burst-mode transfer), then goes in alone, and the DMA waits
  for it: under CH2 an uncached RAM read takes 85 cycles where it took 20 and puts the
  DMA back 9; under cycle-steal DMA 67, putting it back 14; under burst DMA it waits for
  the whole transfer. A Holly register read (the probe's polls of `ISTNRM`) does not put
  CH2 back. Into the TA, where the FIFO sets the pace, nothing the CPU does moves CH2.
  The model holds these to within 10% (uncached and missing loads), 12% for texture
  memory reads under CH2 (which also wait for Holly's own writes there, not modelled).

## PVR-DMA (`hil/tests/pvr_dma`, 2026-12-15)

Holly's own copy engine between system RAM and the PVR side (texture memory by either
path, the PVR's registers and palette): `SB_PDSTAP`-`SB_PDST` at `0x005F7C00`. Not KOS's
"PVR DMA", which is CH2-DMA above. Four console runs, `hil/hw/pvr_dma*.txt`; the model is
`accucast-core/src/pvr_dma.rs` and its hooks in `memmap.rs`.

- **Time.** The end is found without polling (a wait on the performance counter, then
  one read; a binary search), since polling slows the copy. Up (RAM to the PVR side)
  64 + 210.8 cycles a 32-byte block, 30.3 MB/s; down 160 + 163.4, 39.1 MB/s. The same
  by the 64- and 32-bit paths and for the palette, within about 1% from 1 KB to 128 KB
  (a copy during the visible lines runs about 2% slower than in the vertical blank: not
  modelled). `ISTNRM` bit 11 rises as `SB_PDST` clears.
- **The CPU beside it.** Each CPU access to the PVR side while a copy runs puts the copy
  back and takes longer itself: a texture memory read 76 and 45-57 cycles, a PVR
  register read 45 and 25-30, a read of the PVR-DMA registers 26 and 20-33, a texture
  memory write 17 and 35-42 (the copy's share, then the CPU's, up and down). A loop
  polling `SB_PDST` makes a copy 40-47% longer. Accesses to RAM and to the system
  block's other registers cost it a cycle or less. With no copy running a read of these
  registers takes 57 cycles, as G1's.
- **Registers.** The counters (`SB_PDSTAPD`, `SB_PDSTARD`, `SB_PDLEND`) count the blocks;
  `SB_PDEN` stays 1; writing it 0 stops the copy once the block in flight is done, with
  no end bit. `SB_PDAPRO` takes a write only with its code `0x6702`, reads 0, and after a
  reset allows no RAM at all. An address outside the PVR areas or that range sets
  `ISTERR` bit 6 as it is written and the start is refused; a copy running past the
  range's end stops there with bit 7. The SH-4's `DMAOR` does not matter (0: it ran).
- **Not modelled yet:** the hardware trigger, the DMAC channel 0 registers a copy changes,
  the counters' one-block lead on the RAM side, the CPU's line and store-queue accesses
  and the other DMA channels during a copy (counted as word accesses), and the data's
  place during a copy (it moves at the end, or at an abort or overrun).

## Whole programs

What the model gets for programs it was not fitted to (2026-11-30):

| Program | Console | Emulator |
|---|---|---|
| `timing_suite` per-copy cycles, all kernels | | 2,540 of 2,566 the same, 2,446 in every counter; two console captures agree with each other on 2,436 of 2,464 (the rest: tile-accelerator writes with no frame open, texture memory's own variation, refresh fractions, `e_adv_trapa`) |
| `cache_suite`, 23 scenarios run from P2, cycles (`CT` lines) | 143,405 and 143,381 | 144,077: +0.5%; scenarios within -1.1% to +1.5% |
| `exc_suite` | | every line the same, `sc_i_latency` included |
| `pvr_suite`, CPU cycles in each of 237 draws (`@time`, `draw_cycles.txt`) | repeats to 0.05% (median) | total +0.6%; median error of a draw 3.3%, 1.1% for draws over 100,000 cycles; a first frame's draw up to 48% (cold code, a few thousand cycles) |

`pvr_suite` shows what is left. With counter 2 on other events (`@mode NN`) the
emulator's instruction-cache misses and operand-cache misses are within 2% of the
console's in the large draws and the issue count within 0.3%, but the console's wait
for the instruction cache is 10 to 25% more and its wait for the operand side 3 to 7%
less, and the two nearly cancel. Three builds of the same program drew `op_many` in
2.50, 3.19 and 2.70 million cycles on the console: where the linker puts functions in
the direct-mapped instruction cache decides it.

**How much of a program's time its blocks decide** (`accucast run --block-stats`,
all of `pvr_suite`: 1.29 billion instructions in 126 million blocks of 10.3): 55.1% of
the cycles awake are the blocks' own, each costed once from an empty pipeline; 45.4%
are bus holds (0.5% instruction-cache misses; the rest is operand-cache misses and
uncached writes to texture memory and the tile accelerator); exception entry is
nothing. What one block leaves in the pipeline for the next (a pair across the
boundary, a result still on its way) changes 8.9% of block runs and comes to -0.5% of
the time, 0.9% of the pipeline's. So of the cycles that are not the bus's, 99.1% are
static per block, and a block-at-a-time core that ignored the rest would be 0.5% slow.

## Not measured yet

- The table rows still unsampled (RTE and SLEEP by themselves).
- Interrupts from Holly (the IRL lines), SLEEP wake-up closer than 3 cycles, an exception
  in a delay slot (`e_adv_slot` ran, 41 cycles, but its handler is not right for a slot).
- The bus controller's SDRAM sequences in full: write-back then read, and a dirty
  victim's eviction, are not yet sums of the row costs above.
- G2 writes, register writes to Holly; DMA units under 32 bytes, CH2-DMA from
  anywhere but RAM, the other DMA request sources.
- A store sled under the interrupt probe lands 22 or 24 cycles on by phase (the model
  says 22); the probe's operand-wait and register-wait counts (45 and 14 against 35
  and 12); one pair more than the model counts after a TRAPA followed by a load.
- Which counter a cycle goes to when the instruction cache and the operand side both
  wait (the `pvr_suite` counts above).
- Whether FPU timing changes with exceptions enabled, with DN = 0 and denormal operands,
  or with PR = 1 and SZ = 1 moves.
