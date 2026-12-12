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
| `13` | REQ_ERROR | Bytes 4-7 (the FAD of the error) are 0. Another command clears the sense data, as the spec says and the GDemu does (here since 2026-12-12); the error *register* keeps its value until a command fails (GDemu) |
| `14` | GET_TOC | Yes |
| `15` | REQ_SES | Yes |
| `16` | CD_OPEN | **No** (ILLEGAL REQUEST, unsupported command) |
| `20` | CD_PLAY | **No**: CD-DA playback (the drive's digital audio into the AICA) is not emulated at all |
| `21` | CD_SEEK (to a FAD or MSF, stop to standby, pause) | Since 2026-12-12, as the GDemu answers: at once, PAUSE at the place, or STANDBY at FAD 150 on stop. A real drive's seek time is not measured: none charged |
| `22` | CD_SCAN | **No** |
| `30` | CD_READ | Yes. The expected data type (byte 1 bits 3-1) is not checked. The spec's dummy bytes for Mode 2 (28 for Form 1, 4 for Form 2) are not added (not measured either way) |
| `31` | CD_READ2 (read with a pre-read address) | **No** |
| `40` | GET_SCD (subcode: Q, raw P-W, catalogue number, ISRC; audio status) | Q only (format 1), since 2026-12-12, as the GDemu answers: 14 bytes after 25 ms, audio status `15h`, Q of the head's place. The other formats are refused |
| `70`, `71` | The boot ROM's security commands (not in the spec) | GDemu's answers |

Drive states (SPI section 6): after a read the drive is PAUSE, as measured. The pause-to-standby
timer (REQ_MODE bytes 4-5, default 180 s), PLAY, SEEK, SCAN and OPEN are never entered, and a
disc cannot be changed while running.

### The G1 bus and its DMA (system architecture manual)

| What | Manual | Emulated |
|---|---|---|
| Cost of an access to the drive's registers (`0x005F7018`-`0x005F709C`) | Default PIO timing 42 G1 cycles, "840 nsec" (p. 313); set by `SB_G1GDRC`/`SB_G1GDWC` | Measured (`gd_time`, the console's GDemu): 108.4 CPU cycles a read, byte, word or data port; back-to-back writes one per 72.6. Charged so since 2026-12-12 (`sh4/bsc.rs`); was 17 |
| G1's control registers (`0x005F7400`-`0x005F74FF`) | | Measured 60.4 cycles a read (`SB_GDST`); charged so (writes not measured) |
| G1 wait-state registers `SB_G1RRC`-`SB_G1GDWC`, `SB_G1CRDYC` (pp. 310-316) | ROM, flash and drive access timing, IORDY | Read 0 on the console, as here since 2026-12-12; what is written changes nothing here |
| `SB_G1SYSM` (p. 316) | The system code from pin straps | Reads 0 on the console, as here |
| `SB_GDAPRO` (p. 317) | DMA destination protection, code `8843h` | Reads 0 on the console, as here; never checked |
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

## What the HIL console's GDemu does (`gd_time`, 2026-12-12)

The disc is the dcload-ip CD-R: CD-ROM XA, two sessions, 300 readable sectors in each
(FAD 150-449 and 11852-12151), Mode 2 Form 1.

- **Nothing is read in the gap between sessions** (FAD 450-11851 here), not even raw: CHECK,
  sense key 5 (ILLEGAL REQUEST). The test's first run took that gap for data, as the TOC gives
  track 1 as running to track 2. A Mode 2 sector's user data read as "any type" (byte 1
  `0x20`) and as Mode 2 Form 1 (`0x28`) both work.
- **It ignores the byte count limit**: data come 8,192 bytes (four sectors) a DRQ even with a
  2,048-byte limit.
- **Reads stream, four sectors at a time.** The first piece is offered (DRQ, or by DMA the
  interrupt reason turning to 2) 133,000 cycles after the packet for one sector, 194,300 for
  two, 262,000, 322,100, 370,000, and 408,900 for six or more: for five and six it reads a
  sector or two more first. 62,700 sooner when the read starts where the last ended (it reads
  a sector ahead). Later pieces come at the drive's pace, 65,000 cycles a sector (the last
  piece 43,500 sooner), but never sooner than 21,750 a sector after the host has taken all of
  the piece before: it fills its one buffer only when it is empty. By PIO the host takes
  2.2 ms to read 8 KB (108 cycles a word), so a long read goes at the host's pace, 1,436
  sectors a second; by DMA (15.92 cycles a byte while it has data, `SB_GDLEND` counting in
  32-byte steps) 64 sectors take 20.1 ms, the drive's pace.
- **Completion at once** after the last word by PIO (within the next status read or two),
  176 cycles after the last byte by DMA. (A first version of the test computed its checksum
  before looking for completion, about 9 cycles a byte, which looked like a delay.)
- **accucast's `gdemu` profile** (since 2026-12-12) streams the same way: pieces, their
  times, the refill after the host, DMA waiting for each piece (`gdrom::Gdrom::dma_plan`), and
  `SB_GDLEND`/`SB_GDSTARD` counting while it runs. Against the console (`gd_time`, same
  disc): first data within 0.04 ms at every length, a 64-sector read in 46.49 ms by PIO
  (console 46.15) and 19.99 ms by DMA (20.09), the data the same in all 397 reads. Before, it
  offered a whole read at once after 63,000 + 65,000 cycles a sector: right to four sectors,
  21 ms to the first data of 64 (console 2 ms).
- **No seek or rotation cost**: every 1-sector read takes 0.62-0.67 ms wherever it is, and a
  wait before it changes nothing. A read of the sector after the last one read takes 0.35 ms
  (read ahead).
- **CD_SEEK works** (to a FAD, pause, stop) at once, and the drive state follows; **GET_SCD**
  answers after 25 ms; **CD_READ2 is refused**. accucast now does the first two the same way.
- **REQ_ERROR after a success** gives sense key 0: the sense data are cleared by the next
  command. accucast kept them until the next failure (fixed).
- Command overhead: TEST_UNIT completes in 10 µs, REQ_STAT has data in 13 µs, GET_TOC in
  39 µs (accucast: 20 µs for all, from its 4,000-cycle floor).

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

The program leaves its log in RAM (dcload's console stalls after a few KB of output), and
`hil/tools/gd_time.sh` fetches it. On a console (dcload-ip, the disc in the drive):

    DC_IP=... hil/tools/gd_time.sh console hil/tests/gd_time/gd_time.elf log.txt

On accucast (`run --rom-boot --dump-ram`, so the drive has the disc and KOS the boot ROM's own
drive code), from where the boot ROM is found, with a disc and a profile:

    hil/tools/gd_time.sh emu hil/tests/gd_time/gd_time.elf log.txt --disc GAME.gdi --drive katana

On accucast it takes about 2 minutes on the reference core (the default with `--trace`). The
fast core (`--trace 0`) runs this polling-heavy program at about 4 MIPS, a third of the
reference core's speed: a lead for the fast core. A console booted from a dcload-ip CD-R can measure a GD-ROM
with `gd_time_swap.elf`: it asks for the lid to be opened and the disc changed, waits for the lid
to close, and has the boot ROM re-initialise the drive (on a real drive this passes the
GD-ROM's security check) before measuring.

Reading the logs, side by side:

    cargo run --release -p accucast-hil --example gdtime -- log1 log2 ...
