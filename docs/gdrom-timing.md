# The GD-ROM drive: what is emulated, and measuring its timing

The drive (`accucast-core/src/gdrom.rs`) and its G1 DMA (`accucast-core/src/memmap.rs`) have
been checked against Sega's *GD-ROM Protocol SPI Specifications* 1.31
(`refs/docs/Cdif131e.pdf`) and the *Dreamcast Dev.Box System Architecture* manual
(`refs/docs/DreamcastDevBoxSystemArchitecture.pdf`, page numbers as printed). Below are what
they say that the emulator does not do, then the program that measures a drive's timing.

The HIL console's drive is a GDemu (an optical drive emulator), so what has been measured so
far is GDemu's. A real drive's answers and times come from running `gd_time` on a console
with one.

## The documents against the emulator

### ATA commands (SPI section 5, table 3.3)

| Code | Command | Emulated |
|---|---|---|
| `00` | NOP: aborts the command in progress | Yes, as measured on GDemu (status `0x51`, ABRT) |
| `08` | SPI soft reset: taken even while busy; resets the interface, spins the disc up; sense UNIT ATTENTION `29h` (appendix I) | No: completes after 4,000 cycles and changes nothing |
| `90` | Execute device diagnostic: the result code in the error register (`01h` normal) | No: completes, error register unchanged |
| `A0` | Packet | Yes |
| `A1` | Identify device: 80 bytes by PIO | Yes, GDemu's bytes |
| `EF` | Set features: PIO or DMA transfer mode (feature 3, mode in the sector count) | Completes, stores nothing; no timing depends on it |

### Packet commands (SPI section 8, table 6.1)

| Code | Command | Emulated |
|---|---|---|
| `00` | TEST_UNIT | Yes |
| `10` | REQ_STAT | Yes. Index (byte 4) is always 1, the retry count (byte 8) 0, the repeat count `F`. The FAD the spec gives for STANDBY/OPEN/NODISC (home, `96h`) is not used |
| `11` | REQ_MODE | Yes (GDemu's block). The CD-ROM speed (byte 2) and standby time (bytes 4-5) change nothing |
| `12` | SET_MODE | Yes, but it also overwrites the read-only bytes 10-31, which the spec excludes |
| `13` | REQ_ERROR | Bytes 4-7 (the FAD of the error) are 0. The spec says the error information is cleared when another command is issued; here it lasts until the next failure (GDemu keeps the error *register* that way; its sense block is not measured) |
| `14` | GET_TOC | Yes |
| `15` | REQ_SES | Yes |
| `16` | CD_OPEN | **No** (ILLEGAL REQUEST, unsupported command) |
| `20` | CD_PLAY | **No**: CD-DA playback (the drive's digital audio into the AICA) is not emulated at all |
| `21` | CD_SEEK (to a FAD or MSF, stop to standby, pause) | **No** |
| `22` | CD_SCAN | **No** |
| `30` | CD_READ | Yes. The expected data type (byte 1 bits 3-1) is not checked. The spec's dummy bytes for Mode 2 (28 for Form 1, 4 for Form 2) are not added (not measured either way) |
| `31` | CD_READ2 (read with a pre-read address) | **No** |
| `40` | GET_SCD (subcode: Q, raw P-W, catalogue number, ISRC; audio status) | **No** |
| `70`, `71` | The boot ROM's security commands (not in the spec) | GDemu's answers |

Drive states (SPI section 6): after a read the drive is PAUSE, as measured. The pause-to-standby
timer (REQ_MODE bytes 4-5, default 180 s), PLAY, SEEK, SCAN and OPEN are never entered, and a
disc cannot be changed while running.

### The G1 bus and its DMA (system architecture manual)

| What | Manual | Emulated |
|---|---|---|
| Cost of an access to the drive's registers (`0x005F7018`-`0x005F709C`) | Default PIO timing 42 G1 cycles, "840 nsec" (p. 313); set by `SB_G1GDRC`/`SB_G1GDWC` | 17 CPU cycles a read, Holly's register class (`sh4/bsc.rs`); not measured; the wait-state registers change nothing |
| G1 wait-state registers `SB_G1RRC`-`SB_G1GDWC`, `SB_G1CRDYC` (pp. 310-316) | ROM, flash and drive access timing, IORDY | Stored only |
| `SB_G1SYSM` (p. 316) | The system code from pin straps | Reads 0 |
| `SB_GDAPRO` (p. 317) | DMA destination protection, code `8843h` | Stored, never checked |
| `SB_GDSTAR`, `SB_GDLEN` (p. 308) | Latched at start; length in 32-byte units, a partial unit padded, 0 means 32 MB | Start address read at the end; length in bytes, 0 moves nothing |
| Destination (p. 44, p. 308) | System RAM, texture memory, wave memory | System RAM only; elsewhere the data are dropped |
| `SB_GDDIR` (p. 309) | Either direction | Reads from the drive only |
| `SB_GDSTARD`, `SB_GDLEND` (p. 318) | Count up during the transfer | Set at the end only |
| Errors (p. 46, p. 295): illegal address, overrun, ROM or flash read during the DMA (reads `00`) | `SB_ISTERR` bits 12-14, `GDEN` cleared | None raised |
| DMA rate | "max. 16.6 MB/s" (SPI 1.1) | 1.6 µs + 15.8 cycles a byte (12.6 MB/s), from GDemu (`hil/tests/gd_probe`) |
| BSY after a command | Within 400 ns (SPI 3.4) | At once |

The architecture manual's G1 timing defaults are slow (840 ns an access); the boot ROM or KOS
may set faster ones. `gd_time` prints the registers as it finds them and times register and
data-port accesses, which settles what the emulator should charge.

## `hil/tests/gd_time`: measuring a drive

One program for every drive: a real GD-ROM drive, the HIL console's GDemu, and accucast with
any `--drive` profile. It polls the drive's registers with interrupts off and times
everything with performance counter 1 (CPU cycles), and it measures whatever disc is in the
drive: it reads the TOC and works across the largest data area (a GD-ROM's high-density
area, or a CD's largest data track, whose readable end it finds by bisection).

| Section | What | For the model |
|---|---|---|
| `bus` | Cost of register reads and writes, and of the 1,024 data-port reads of a sector; the G1 timing registers | G1 PIO cost |
| `cmd` | Each non-read command eight times: A0 to packet DRQ, packet to answer, to completion | Command overhead |
| `size` | 1-64 sectors at one place, one sector per DRQ: after a far read (cold), again at once (warm), and the sectors after (next) | Fixed cost, rate, buffer hits |
| `rate` | 48 sectors at 24 places across the area (and 6 in a GD-ROM's single-density area) | Rate against position: CAV, the shape of the curve |
| `seek` | A 1-sector read at distance ±d from a base (1 to 524,288 sectors), three bases, twice | Seek time against distance and direction |
| `idle` | Read X, wait 0-63 ms, read X+1 or X+300 | Rotation period (latency is a sawtooth in the wait), readahead while idle |
| `ahead` | Read X, wait 0, 20 or 200 ms, read X+k (k up to 256) | How far ahead the drive reads into its buffer |
| `dma` | 1-64 sectors by G1 DMA, cold and warm, `SB_GDLEND` sampled as it runs | DMA rate; data arrival under DMA |
| `spin` | CD_SEEK to a place and the read after it, GET_SCD, CD_SEEK pause, CD_SEEK stop and the time to standby, the read from standby (spin-up), CD_READ2 | Seek alone, spin-up; commands accucast lacks |

Each read's data are checksummed, so the emulator's data are checked against the drive's at
the same time. A run takes about a minute of console time on a fast drive, longer where seeks
are slow.

### Running it

Build (`gd_time.elf`, and `gd_time_swap.elf`, which first waits for a disc swap):

    source kos/environ.sh && make -C accucast/hil/tests/gd_time

On accucast, a GD-ROM image and a profile (`--rom-boot`: the boot ROM's own drive code is
then in place for KOS, and the drive has the disc):

    accucast run hil/tests/gd_time/gd_time.elf --rom-boot --disc GAME.gdi --drive katana > log

On a console (dcload-ip, the disc in the drive): `hil/tools/run_probe.sh
hil/tests/gd_time/gd_time.elf log`. A console booted from a dcload-ip CD-R can measure a GD-ROM
with `gd_time_swap.elf`: it asks for the lid to be opened and the disc changed, waits for the lid
to close, and has the boot ROM re-initialise the drive (on a real drive this passes the
GD-ROM's security check) before measuring.

Reading the logs, side by side:

    cargo run --release -p accucast-hil --example gdtime -- log1 log2 ...
