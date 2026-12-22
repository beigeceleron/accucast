# Running programs on the emulator

`accucast boot --elf prog.elf` is the way to run a program: in the window or with `--cli`,
with everything else `boot` has (recording, save states, scripted input, `--gdb`). The boot
ROM runs from reset to its first GD-ROM call (0.48 s of console time), then
`Machine::start_dcload` enters the program with the ROM's own syscalls in RAM and dcload's
calls served in Rust. The program finds dcload-serial there, not dcload-ip
(`dcload::Kind`): under dcload-ip KOS moves its console to the network once a program turns
it on, and here no dc-tool would be at the other end. The serial port is as dcload-serial
leaves it at dc-tool's default speed, 57,600 baud (KOS does not set it up then); with `-n`
KOS sets its own 115,200. Its `/pc` is the ELF's folder or
`--pc-root`. The ELF is read again at every boot. A save state from before the program was
started says so (`Machine::stop_at_gdrom`), and the program is started after the load; one
from later holds the program. What follows is `run`, the harness the tests and hardware
comparisons use.

`accucast run <elf>` (`cargo run --release -p accucast -- run <elf>`) starts a
KOS program the way `dc-tool -x` does on the console. It needs the boot ROM
image (`--bios`, by default `dc_boot.bin` in `bios/` in the current directory, then in
`$DC_BIOS_DIR`; never committed) and stops without it. The ROM is mapped at `0x0000_0000`, but its
code does not run here unless `--rom-boot` is given: then it runs from reset until
its first GD-ROM call, and the program starts from there with the ROM's own
syscalls and the disc in the drive.
`accucast boot` runs the ROM from reset on its own. Without `--rom-boot`:

- `accucast_core::elf` loads the `PT_LOAD` segments at `vaddr & 0x1FFF_FFFF`.
- `accucast_core::dcload` stands in for dcload-ip. The magic word is at `0x8C00_4004`
  and the syscall vector at `0x8C00_4008`. Console writes go to the host's
  stdout. `/pc` files go under `--pc-root DIR` and fail without it; dc-tool
  maps `/pc` to `/`, and the HIL programs write to absolute `HIL_OUT_DIR`
  paths. The CPU starts in the state dcload-ip's `go` leaves (`go.s`), with
  `CCR = 0x0808` (caches off).
- `accucast_core::bios` stands in for the boot ROM's six syscall vectors (the ROM
  itself puts its own there during boot)
  (`0x8C00_00B0`-`0x8C00_00E0`): system info, font, flash, GD-ROM (no disc),
  and the system call (reset or menu, which stops the run).
- `accucast_core::machine::Machine` steps the CPU behind the caches
  (`CacheBus`). It also handles the on-chip registers (`sh4::onchip`): the
  exception registers, the interrupt controller, the TMU, the performance
  counters, the DMA controller (`sh4::dmac`, including Holly's CH2-DMA; Holly's own
  PVR-DMA is `pvr_dma`, beside the memory map), and plain
  storage for everything else. Interrupts come from Holly's IRL lines and the
  on-chip interrupt controller. The physical memory is
  `accucast_pvr::system::System`, the memory map plus the TA and the Vulkan renderer.
  `boot_dcload` also sets the DMAC and CH2-DMA registers the way the console's
  boot ROM and dcload leave them.

When the run stops, the runner prints:
- why it stopped (exit, return to dcload, an exception dcload would catch, the
  CPU asleep with nothing to wake it, or `--max-steps`, which is for testing: without it
  a program runs until it ends);
- the last `--trace N` PCs, with symbols from the ELF;
- the first exceptions and interrupts taken;
- every on-chip register the program touched that has no behaviour yet;
- the first unmapped accesses.

## Booting as the console does, and dc-tool over the network

`accucast boot` opens the window (`accucast/src/gui`), which runs the console in real
time with the keyboard or a gamepad as port A's controller. `--cli` runs it in the
terminal alone instead, as fast as the host goes (`--realtime`: at the console's speed),
to its `--seconds`, or without them until the console stops by itself or Ctrl-C
(`--max-steps N`, for testing, stops it after N steps); so does a machine with no display to open the window on (it says
so), and `--gdb`. What the console computes is the same either way. `accucast run` and
the other subcommands never open a window. What `boot` prints in the terminal (a
program's serial output as `serial <seconds> s: ...`, what was booted, saved and loaded,
where the host's time goes) the window also shows in a window of its own: "Tools window"
in the View menu (`gui/side.rs`, `gui/tools.rs`), whose Output tab is that text. Two tabs
draw figures as they change (`perf.rs`, `gui/performance.rs`). Host performance is how
well this host emulates the console: the host-time figures above, the fast core, the
program's memory. It says first what limits the speed: the host seconds a console second
takes (one or less is real time), split into the CPU and devices and the waits for frames,
for render counts and for the sound thread; when the run is behind real time, which of
those to blame, with the figure that shows it (the GPU's own time a frame against how
often a frame is asked for, the CPU's ns a console cycle against real time's 5.01); of
the CPU and devices' time, what the emulation thread spent with work to do and no core to
do it on (its wall time less the CPU time the host says it had: the host's cores were
taken by the program's other threads or by other programs), beside how many cores the
program's threads use between them; the
split over the last minute as a graph; and the stretches the run fell behind, with their
causes. Dreamcast performance is the console's own, in console time, the same
on any host and at any speed: frames rendered a second against the video mode's fields,
the share of time the SH-4 is not asleep, its instructions a second and cache misses, how
long the PowerVR takes over a render (STARTRENDER to its end, as the render-time model
has it) and how much it is given, and the drive's commands and sectors. Its Registers tab (`regs.rs`, `gui/registers.rs`) has the SH-4's
registers, the FPU's, the exception, cache and MMU registers, Holly's interrupt registers
and the PVR's main ones: a sample four times a second while the console runs, and read
where it stands while it is paused (P), so exactly its values then. Several accucasts run side by side, window
or not; the first to start has the network's host address (below), and the others say
theirs is not reachable (`--net` gives one its own).

`accucast boot` powers the console on: the boot ROM runs from reset, boots the disc in
the drive (`--disc`, by default the dcload-ip CD dumped to `dcload-ip-cd` beside the boot ROM)
and starts dcload-ip from it, as on the HIL console. A Broadband Adapter is in the
expansion port (`accucast_core::bba`; `--no-bba` leaves it out), cabled to a small virtual
LAN on the host (`accucast/src/net.rs`): a gateway, 10.0.2.2, answers ARP and DHCP
(the console gets 10.0.2.15) and relays dcload-ip's UDP ports, 31313 and 53535, to the
same ports on a host address (`--net`, by default 127.0.0.2). So the real dc-tool
drives the emulated console, and the HIL scripts work unchanged:

    accucast boot --cli &
    dc-tool-ip -t 127.0.0.2 -x prog.elf
    DC_IP=127.0.0.2 hil/run_classified.sh prog.elf log 3000

dcload-ip, not a stand-in, then serves the program's console output and `/pc` files
through dc-tool. `DCEMU_NET_LOG=1` prints every frame the console sends. The host is
not on console time: a frame waiting for the console is held until its receive ring
has room (on a cable it would be lost), and frames follow each other at 100 Mbit/s of
console time.

## Recording the picture

`accucast boot --video boot.mp4` records what the console shows (`accucast_core::display`,
`accucast/src/video.rs`). At the end of each field the display controller's read of
the framebuffer is redone: `FB_R_SOF1`/`FB_R_SOF2`, `FB_R_SIZE`, the format in
`FB_R_CTRL` (0555, 565, 888, 0888), its place on the screen (`VO_STARTX`, `VO_STARTY`)
with pixel and line doubling, the border colour, and the two fields of an interlaced
mode woven together. By default the video holds the image (640x480 in the usual
modes); `--video-border` records the whole visible raster with the border, and
`--video-size WxH` sets the canvas each picture is centred on. Frames come at 59.94 a
second of console time, so the video plays at the console's speed however slowly the
emulator ran; ffmpeg (H.264) writes the file, which stays playable if the run is cut
off. The sound (the AICA's DAC) goes in when the run ends, as 192 kb/s AAC, or with
`--video-flac` as FLAC, lossless. The field is read whole as it ends, where the console reads it line by line as it
goes: a program changing the framebuffer mid-field can look different here.

## Scripted controller input

`--input SCRIPT` (on `boot` and `run`) plays controller input at set console times
(`accucast_core::maple::script`): a line per change, the time in console seconds (from
power-on for `boot`, from the program's start for `run`), an optional port (A-D, A
without one), then what happens:

    20    press X        # held from 20 s on
    25.5  release X
    30    tap A          # pressed for 0.1 s (tap A 0.5: half a second)
    32 B  hold START     # exactly these held on port B's pad, the rest released
    33    hold           # nothing held
    41    stick 255 128  # stick X and Y (128 centred); stick2 for the second
    43    ltrig 255      # triggers 0-255; rtrig for the right one

Buttons: A B C D X Y Z START UP DOWN LEFT RIGHT. Each change reaches its pad at the
first Maple transfer that starts at or after its time, where the console reads the
pads (once a field under KOS), so a run repeats cycle for cycle with the same script,
`--clock` and disc. With `--realtime` or the window the script and the player's input
both go to port A's pad. A program sent with dc-tool starts when dc-tool's transfer
ends, which depends on the host: give it a margin.

A time can also be `@` and the SH-4 cycle itself, which is exact (seconds are rounded
to a cycle):

    @3591699251  press START

### Scripts from play

`boot --record-input FILE` writes the controllers' input down as such a script, each
change at the cycle of the Maple transfer that first read it. A controller takes its
pad's state once as each transfer starts, so the console sees a change at that cycle
and no other; played back, the script gives every transfer what it had, and the run
repeats cycle for cycle. With the window or `--realtime` it records what the player
does. With `--input` it records that script with its times made exact.

The file's first lines are comments saying what it was recorded on, as an `accucast
boot` command: this boot's flags that the run depends on (disc, boot ROM, flash,
drive, pads, the clock's reading). Its last line says how long it ran:

    #   accucast boot --bios ... --disc ... --clock 1795737600 --input FILE --seconds S
    @3591699251 press START                 # 18.0035 s
    @3611662389 release START               # 18.1036 s
    # stopped at @4795023918: --seconds 24.0353 runs to here

- From power-on with a VMU, the card as the console found it is copied beside the
  script (`.vmu`) and named in the command. A replay in which the game saves writes
  that file: play back from a copy.
- Started later (`--load-state`, or in the window while a game runs), the console's
  state at that moment is written beside the script (`.state`), and the command starts
  from it. A save state is tied to the emulator's version; a recording from power-on
  is not.
- In the window, the Console menu has "Record input..." (from now), "Restart and
  record input..." (from power-on) and "Stop recording input".
- To play a recording: "Play input recording..." in the window's Console menu, or
  `accucast play FILE`. Either reads that `accucast boot` line and boots what it says
  (on the CPU core in use), so the file is all that needs picking; the script is the
  file picked, and the `.state` and `.vmu` files are looked for beside it if they are
  not where the line says. In the window the player's input reaches the console as
  well, so play can be taken up where the recording ends (or spoiled before it does);
  `accucast play FILE --cli` runs it to where the recording stopped. The command line
  itself still works, for other flags (`--video`, `--save-state`).
- Loading a state that was saved during the recording (quick save and load, F5 and F8)
  takes the script back to that moment and the recording goes on from there, so a
  passage can be played again until it is right. Loading any other state ends the
  recording: its script does not lead there.

The times are exact for the emulator that recorded them. After a change to the
emulator's timing the transfers fall on other cycles; each change then reaches the
first transfer at or after its time, as with a script written by hand, and the game
may go another way.

## Time

`Machine::cycles` counts CPU cycles at one per instruction. That is a
placeholder until the core is timed: real code dual-issues and stalls. The
TMU (`sh4::tmu`) counts from Pφ = CPU / 4 through its prescaler. Underflows
with `UNIE` raise TUNI0-2 in the interrupt controller. The performance
counters count CPU cycles in elapsed-time mode, which KOS uses for
`timer_ns_gettime64`. A CPU in `SLEEP` skips straight to the next timer
interrupt. So programs run at the right speed by their own clocks, though not
by the wall clock.

## Video timing and Maple

`accucast_core::spg` keeps the raster position to the video clock from `SPG_LOAD`, the
clock (`FB_R_CTRL.vclk_div`) and interlace. VBlank In and Out are raised at the start of
their lines and HBlank at its position in the line, and `SPG_STATUS` gives the count,
field, hsync, vsync and blank as the console does (`hil/tests/spg_time`, replayed by
`tests/spg_time.rs`: VGA, NTSC interlaced and 240p, PAL interlaced). `accucast_core::maple` runs the Maple DMA command table on
`SB_MDST`, or on VBlank Out with the hardware trigger. A port with nothing
plugged in times out and gets `0xFFFFFFFF`. A `MapleDevice` on a port
answers instead. `maple::controller::Controller` is the standard pad. It
answers device info, condition, reset and kill, and its state is held through
a shared `Pad` handle. `accucast run --pads N` plugs N of them into the first ports
(default 1, in port A, as on the HIL console); `--ports AC` names the ports instead.
What is plugged in is fixed for a run: there is no plugging or pulling while the console
is on. `maple::vmu::Vmu` is the Visual
Memory unit. It goes in a slot (`Maple::slots`), and the port device's replies
then report it. It provides the memory card (block read, four-phase block
write, sync, media info), the LCD image and the clock (buttons, date and time, and the
beeper's word, kept and not sounded). The window's "VMU window (A1)" in the View menu
(`gui/vmu.rs`, fed by `vmu.rs`; one for each port with a VMU in the console that runs,
naming its controller, slot and card) shows the 48x32 picture a program last sent as the
player sees it (a VMU in a controller is upside down, so programs send pictures turned
half round, and the window turns them back: the first byte's top bit, the top left dot
as sent, shows bottom right), and whether the beeper is on.
Its 128 KB card is a shared `Card`, either `Card::formatted` (the standard
file system) or loaded from an image. The HIL console has no VMU now, so by default
the slot is empty; `--vmu FILE` puts one in A1 with that card and saves it back,
`--vmu-blank` one with a fresh card (as the earlier captures, `cache_suite`'s among
them, had). The other controllers' first slots take one the same way: `--vmu B=FILE`
(C, D), once for each, and `--vmu-blank-in BC`; a port with no controller gets none.
The window's Controllers window (Controllers menu) sets each port's controller and VMU,
which take effect when the console boots again, and what drives each controller: the
keyboard (one port's) and a gamepad (any free one, none, or one by name), which take
effect at once. A light by each port's letter is on while its pad has something pressed.
Each row's "Mapping..." opens the Mapping window (`gui/bind.rs`): which key, or which of
a gamepad's buttons and axes, works each of the controller's fifteen controls, for the
keyboard or for a model of gamepad (two of a model share theirs). "Change" takes the next
key or gamepad input; one that another control had moves, and the window says so; the
window's own keys cannot be had. A gamepad's mapping has its stick's dead zone too.
All of it is kept in `settings.toml`: a `[[port]]` table for each of A to D (`controller`,
`vmu`, `vmu_card`, `keyboard`, `gamepad`, `gamepad_name`), `gamepad_in_background`,
`[keyboard]` (`a = "Z"`) and `[gamepad.<GUID>]` (`a = "button:south"`, `dead_zone`) for
mappings that are not the default; a file from before, with `pads` and `vmu`, still reads. KOS's device list is then line for line the console's. The transfer's
timing is the console's (`hil/tests/maple_time`, replayed by `tests/maple_time.rs`
within 2.4 us): frames go out at the bus rate in `SB_MSYS`, the controller answers at
its own measured pace, replies land in RAM 32 bytes at a time as they arrive, an empty
port waits out the timeout and gets 32 bytes of `0xFF`, and timeout `0xFFFF` never
ends. At the end `ISTNRM` bit 12 is raised. The controller's replies are word for word
the console's (`hil/tests/maple_info`); the VMU's are not checked (the HIL console has
none).

## Status (2026-11-29)

| Program | Result |
|---|---|
| `exc_suite` | runs to `exit`; identical to `hil/hw/exc_suite/exc_out.txt`, `sc_i_latency` included now that instructions are timed. The opcode sweep and `sw_alias` are checked separately (`tests/sw_alias.rs`) |
| `dma_suite` | runs to `exit`; identical to `hil/hw/dma_suite.txt` but for the `DMA boot` lines, which on the console carry what the previous program left |
| `vmu_rw`, `pad_read`, `clock_read` | run to `exit`; each checked line for line (below) |
| `cache_suite` | runs to `exit`; 23 of 24 lines identical to `hil/hw/cache_suite.txt`, and the odd one is scenario 19, unexplained on the console itself (docs/sh4-core.md). Its `CT` lines are the CPU cycles each scenario took: +0.5% in all against `hil/hw/cache_suite_cycles.txt` |
| `sq_suite` | runs to `exit`; identical to `hil/hw/sq_suite.txt` |
| `tri_textured` | runs to `exit` (with `--pc-root`); `vram_pre.bin` and `vram_post.bin` are byte for byte the console's fixture (`crates/accucast-hil/tests/elf_capture.rs`) |
| `pvr_suite` | runs all 80 scenes to `exit` (4 billion instructions, about 7 minutes). The TA output (parameters and object lists) matches the console in 77 of 78 fixture scenes (`crates/accucast-hil/tests/ta_kos_streams.rs`); `user_clip` is TA timing. 41 scenes' whole VRAM is byte for byte the console's. The rest differ in pixels of scenes the renderer is known not to reproduce exactly, plus `tr_layers` (the console's render was still writing when the capture dumped; render timing) and `tile_edges` (32 bytes at `0x1B6300`, unexplained, probably left from before) |

`crates/accucast-core/tests/elf_suites.rs` runs all but `tri_textured` and `pvr_suite`
as tests when the ELFs are built (`make -C hil/tests/<suite>`), in about 25 s
(`exc_suite` is most of it); `crates/accucast-hil/tests/elf_capture.rs` runs
`tri_textured`.

`vmu_rw` writes, reads back, lists and deletes a file on `/vmu/a1`.
`elf_suites.rs` checks every line and the data left in the card's blocks.
`pad_read` prints what KOS's controller driver reports.
`elf_suites.rs` holds buttons, a trigger and the stick, and checks that KOS
sees exactly that.

`accucast_core::rtc` is the AICA clock at `0x0071_0000`: seconds since 1950, counted
in machine time from the host's clock at power-on, with KOS's
unlock/low/high write sequence. `clock_read` reads it, sets it and sees
it advance; the test starts it at a fixed time. The cache suite now makes no
unmapped accesses at all.

Next:
0. Timing: `Machine` runs the measured pipeline and bus model (`docs/sh4-timing.md`),
   which costs speed: 5 to 13 MIPS for now on the reference core (`--core ref`; the
   default on an x86-64 or AArch64 host is `--core fast`, the generated-code core, which runs the
   same steps several times faster). The
   figures below are from before it. `accucast run --block-stats` says how much of a
   program's time its blocks decide. `pvr_suite` with `@time` in `scenes.txt` runs every
   scene without capturing and writes the CPU cycles of each draw to `draw_cycles.txt`
   (`@mode NN` counts another performance-counter event, `@only` keeps to the scenes
   named); the console's are in `hil/hw/pvr_draw_cycles.txt` and move with the build.
   A console that stalls after "Transferred" is still in the last program:
   `hil/tools/dcload_reboot.py`. The whole `timing_suite` needs `TIMEOUT=2400`.
1. Speed: about 40-45 MIPS on KOS programs (61 on `mips_bench`'s loop); a
   console runs ~200 million cycles a second. `cargo run --release -p accucast-core
   --example mips_bench` times the layers. Done (2026-11-29): the interrupt poll
   returns at once with nothing pending, Holly keeps its asserted levels instead
   of rescanning them, the entry-point checks sit behind one range test, the
   memory map serves aligned RAM/VRAM accesses after one decode, the
   interpreter decodes through a 64K-entry table, and `Machine::run` skips the
   syscall and interrupt checks while the CPU can take nothing: until a device's
   next event, a write to anything but RAM/VRAM (`PhysMem::io_writes`), a change
   of SR.IMASK/BL, the PC entering dcload's 64 KB, or `SLEEP` (KOS programs
   ~16 -> ~20 MIPS, with the same step and cycle counts and output). Done
   (2026-11-30): release builds use fat LTO and one codegen unit (the core's small
   helpers were calls across crates; ~10-15% on KOS programs), and the FPU has fast
   paths for the common cases (single precision, round to nearest, no exception
   enabled, normal or zero operands and result): the moves skip status work, FADD
   FSUB FMUL FMAC FCMP compute once, FIPR/FTRV form each sum once (FADD 64 -> 26 ns,
   FMAC 80 -> 28, FTRV 437 -> 215; `sh4::tests::fpu_fast_paths_match_the_slow_path`
   holds them to the full path). On x86-64, FDIV, FSQRT, double precision and
   round to zero run on the host's SSE unit with FPSCR's modes in MXCSR
   (`sh4/host_fp.rs`), kept only when the host raised nothing but inexact (FDIV 78 ->
   30 ns, double FMUL 100 -> 32, FADD with RM = 1 97 -> 33; single precision rounding
   to nearest stays in software, which is cheaper). Then, from a sampling profile
   (`PROF=<file>` on `mips_bench`; there is no `perf` here), 26-29 -> 39-46 MIPS with
   the same cache statistics, test results and SingleStepTests results:
   - `exec` handed its result (`Flow`, an enum) back through memory, written a byte at a
     time and read back whole: a store-forwarding stall on every instruction, 10% of all
     time. It is now one word, and `exec` is inlined into the step at a single place (the
     delay slot loops back to it), so each instruction ends in a jump, not a value.
   - Cache hits are inline (`CacheBus::fetch`, `read*`, `write*` to a copy-back line);
     misses and everything else stay in the out-of-line general paths.
   - `Machine::run`'s quiet loop has the step inlined, takes exceptions out of line,
     copies the exception registers to the on-chip block once instead of every step (in
     that loop only an exception or a P4 write changes them, and both end it), and the
     device clocks compare against their deadline inline.
   - The memory map decodes by the address's top byte (RAM and the TA came last in a
     chain of ranges), the user-mode address check is one test in privileged mode, the
     interpreter's loads and stores are inlined, and `Spg::line_at` remembers the current
     line (a program polling `SPG_STATUS` cost a 128-bit division per read).
   Tried and dropped: `-C target-cpu=haswell` (no change for integer code) and decoded
   instructions kept beside each I-cache line (no change: the 512 KB decode table was
   not the cost). What is left per instruction (~16 ns on the loop, ~22-25 on KOS
   programs) is spread evenly: ~8 the core, ~4 the cache model, ~4 the machine loop,
   the rest the program's own bus traffic. Going further means not paying the fetch,
   the checks and the loop per instruction: running decoded blocks, valid while their
   I-cache lines are. `pvr_suite` takes minutes, so the test replays its saved KOS streams
   through the TA instead.
2. Live input: a window or a script driving the `Pad` handle while a program
   runs (and showing the VMU's LCD).
3. The GD-ROM (a disc image behind the ROM's GD-ROM syscalls and G1 DMA),
   and the G2 DMA KOS uses for sound RAM.

Comparing a run with the fixtures: `cargo run --release -p accucast-hil --example
elf_vs_fixtures -- <dir the program wrote to>`. Add `--ta` to replay the
saved streams through the TA only, in seconds.

Everything on-chip that has no behaviour still reads back what was last
written. That covers the bus state controller, clock and power, the watchdog,
the on-chip RTC, the UBC and the serial ports.
