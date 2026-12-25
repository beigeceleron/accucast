# accucast

accucast is an experimental, opinionated LLE cycle-accurate Dreamcast emulator, written in Rust / Vulkan Compute Shaders, for the purposes of Dreamcast software development / testing in lieu of real hardware. Currently tuned for Apple Silicon and x64 architectures with at least AVX2 instruction sets (x64-v3). Requires a Vulkan 1.2 capable GPU or later.

If you are looking for an emulator to enjoy your games, look elsewhere: your CPU will not run this at full speed. At its current stage, this emulator is best for running homebrew benchmarks or debugging code without hardware.

## Goals
The purpose of this emulator existing is Dreamcast homebrew development assistance and testing. For enjoying your favorite Dreamcast games on the platform of your choice, I would highly recommend you to use any of the more popular options, all of which are better for that purpose.

Stated goals are the ability to run simulations of benchmarks, and games, and render them to a _saved_ video output as accurately as a Dreamcast:
1) Cycle/time-accurate SH4, AICA, MMU, WDT emulation
2) Visual/timing/logic parity with the PowerVR CLX2 Holly, using Vulkan Compute Shaders.
3) GD-ROM seek-speed and throughput emulation.
4) GDB support, video / audio output support (requires ffmpeg)

Non-stated goals (please don't ask, though feel free to fork):
1) High-level emulation of any kind
2) Resolutions or speeds that differ from the Dreamcast.
3) Full speed real-time CPU emulation unrealistic

## Requirements

- **Rust**, a recent stable release (1.88 or later), from [rustup](https://rustup.rs).
- **glslc**, the shader compiler from [shaderc](https://github.com/google/shaderc), on
  your `PATH`. It is packaged as `glslc` on Fedora, Debian and Ubuntu, and as `shaderc`
  in Homebrew.
- **A GPU and driver with Vulkan 1.2.** Rendering always goes through Vulkan.
- **For the window**: CMake and a C and C++ compiler. SDL3 and Dear ImGui
  are built from source.
- **For recording video** (optional): `ffmpeg` on your `PATH`.

To run anything you also need dumps from your own console, which are not included:

- the boot ROM, `dc_boot.bin`, and the flash, `dc_flash.bin`;
- games as disc images (`.gdi`, or DiscJuggler `.cdi` for CD games);
- dcload-ip disc image and `dc-tool-ip` (dcload-ip's host tool) is also supported

accucast looks for the dumps in a `bios/` folder in the directory you run it from,
then in the folder named by `DC_BIOS_DIR`. Or pass `--bios` and `--flash`.

## Building

```sh
cargo build --release -p accucast
```

Builds on x86-64 are tuned for x86-64-v3 (Haswell or later) by default, set in
`.cargo/config.toml`. For a build that runs on any x86-64 machine:

```sh
RUSTFLAGS="-C target-cpu=x86-64" cargo build --release -p accucast
```

### Windows

A Windows build is made on Linux with MinGW-w64 (on Fedora: `mingw64-gcc mingw64-gcc-c++
mingw64-winpthreads-static`) and Rust's `x86_64-pc-windows-gnu` target
(`rustup target add x86_64-pc-windows-gnu`):

```sh
cargo build --release --target x86_64-pc-windows-gnu -p accucast
```

The program is `target/x86_64-pc-windows-gnu/release/accucast.exe`; it needs no DLLs
beyond Windows' own, and runs under Wine. It needs 64-bit Windows 10 or later, a
processor with x86-64-v3 (unless built with the portable `RUSTFLAGS` above), and a
Vulkan 1.1 driver (`accucast.exe vk-probe` says whether it is enough).

The program is `target/release/accucast`.

### Linux packages

Each [release](https://github.com/beigeceleron/accucast/releases) has them beside the
plain archive. They need glibc 2.38 or later (Ubuntu 24.04, Debian 13), and do not
update themselves.

```sh
sudo apt install ./accucast_*_amd64.deb            # Debian, Ubuntu
sudo dnf install ./accucast-*.x86_64.rpm           # Fedora
sudo pacman -U accucast-*-x86_64.pkg.tar.zst       # Arch
```

`packaging/build.sh` makes them, with [nFPM](https://nfpm.goreleaser.com).

### In the applications menu (Linux)

```sh
assets/linux/install.sh               # or ./install.sh in a release's folder
```

The packages do this already. The script puts accucast, its menu entry and its icon in `~/.local`, for you alone;
`sudo PREFIX=/usr/local` before it, for every user. `--uninstall` takes them away.

## Running

```sh
target/release/accucast                                   # opens the window and its menu
target/release/accucast boot --disc game.gdi              # boot a disc in the window
target/release/accucast boot --elf program.elf            # run a KallistiOS program
target/release/accucast boot --disc game.gdi --cli --seconds 60 --video out.mp4
target/release/accucast play run.input                    # play input recorded from the window's Console menu
```

The one program is both: it opens the window unless `--cli` is given or there is no
display to open it on, and then runs in the terminal alone, as fast as the host goes
(`--realtime`: at the console's speed). A window and `--cli` runs can go side by side.

Recordings (`--video`, or the menu's "Record from power-on") go through ffmpeg in one of
three modes:

```sh
accucast boot --disc game.gdi --video out.mp4                          # standard: H.264, 640x480
accucast boot --disc game.gdi --video out.mkv --video-mode lossless    # every pixel and sample kept
accucast boot --disc game.gdi --video out.mp4 --video-mode direct \
    --video-codec av1 --video-scale 3 --video-quality high             # hardware encoder, 1920x1440
accucast video-probe                                                   # which hardware encoders work here
```

`direct` uses a GPU's encoder (NVENC, VAAPI, Quick Sync, AMF, VideoToolbox or Vulkan, whichever
works on the machine); `--video-scale 3` gives video sites the 1440 lines they show at 60
frames a second. `--video-audio` picks AAC, Opus, FLAC or MP3.

The window's View menu has "Tools window": a second window with tabs. Output is what the
program prints in the terminal (the console's serial output, what was booted and saved),
for when there is no terminal to read it in; Host performance shows how well this host
emulates the console (speed, the emulation, render and sound threads, the fast core, the
program's memory); Dreamcast performance shows what the console itself is doing, in its own
time (frames a second, how busy its CPU and its renderer are, its caches, its drive);
Registers shows the CPU's, the FPU's and the main hardware registers,
sampled while the console runs and exact while it is paused. "VMU window (A1)" shows the
picture a program sends to the screen of the VMU in controller A and whether its beeper
is on.

A gamepad drives the controller whichever program has the focus (the Controller menu
turns that off); the keyboard does while any of accucast's windows has it.

The window keeps what its menu last booted (disc, program, boot ROM, flash, core, controllers, VMU,
network) in `~/.config/accucast/settings.toml` and starts from it next time. `--settings PATH`
uses another file; `--no-settings` uses none. A run without the window reads only its flags.

### Running programs (.elf)

`accucast boot --elf program.elf` runs the boot ROM up to where it looks for a disc, then
starts the program as dcload would. Its output goes to the terminal. In a KallistiOS
project:

```sh
export DC_BIOS_DIR=~/dreamcast/bios
export KOS_LOADER="accucast boot --elf"      # add --cli for no window
make run
```

- `/pc` is the folder the ELF is in. `-m DIR` (or `--pc-root DIR`, or `-c DIR`) names
  another; a program that opens whole host paths needs `-m /`.
- The drive is empty unless `--disc` is given.
- With `--cli`, accucast ends when the program does, with the program's exit code (KOS
  programs built before KOS passed one on give an arbitrary number).
- `-n` starts it as `dc-tool -n` does: output goes down the serial port and there is no
  `/pc`.
- `--gdb PORT` waits for GDB at the program's entry.

In the window, "Open program (.elf)..." in the Console menu starts one, and so does dropping
the file on the window (a `.gdi` or `.cdi` dropped boots too). Settings has the program and
its `/pc` folder, and "Restart" runs the ELF as last built. The menu bar says how the program
ended; its output is in the Tools window.

### Loading programs with dcload-ip

With a dcload-ip disc image in the drive, `accucast boot` starts dcload-ip on an
emulated Broadband Adapter, reachable at 127.0.0.2. The ordinary `dc-tool-ip` then
loads programs into it as it would on a console, and shows their output:

```sh
target/release/accucast boot --disc dcload-ip.cdi --cli --realtime &
dc-tool-ip -t 127.0.0.2 -x program.elf
```

`accucast --help` and `accucast boot --help` list the options. More is in `docs/`:
[running programs](docs/running-programs.md), [development and hardware
testing](docs/development.md), and notes on how each part of the console is modelled.

## Testing

```sh
cargo test
```

runs the unit tests and the renderer's fixtures, which need nothing more. Many other
tests run small Dreamcast programs from `hil/tests/` and compare what they print with
what the same program printed on a console. The programs are built with KallistiOS
(KOS) and are not in the repository: a test whose program is not built is skipped
with a note naming the missing file, `hil/tests/<folder>/<file>`. Build it with

```sh
source ../kos/environ.sh
make -C hil/tests/<folder> <file>
```

### Installing the KOS toolchain

The tests and scripts look for the toolchain and KOS beside the repository, in the
folder that holds it (or the folder `ACCUCAST_DEPS` names):

| Path | What |
|---|---|
| `toolchains/dc/sh-elf` | the SH-4 cross-compiler (GCC 15) |
| `toolchains/dc/arm-eabi` | the AICA's ARM cross-compiler (GCC 8.5), for the sound tests |
| `toolchains/dc/bin/dc-tool-ip` | dcload-ip's host tool, for running programs on a console |
| `kos` | KallistiOS, with `kos/environ.sh` |

Building the compilers needs a C and C++ compiler, `make`, `patch`, `bzip2`,
`curl` or `wget`, `texinfo`, `git`, `python3`, and the development files of
libjpeg, libpng and libelf (on Debian and Ubuntu: `build-essential texinfo
libjpeg-dev libpng-dev libelf-dev git python3`). It downloads its sources and takes
a while. From the folder that holds the repository:

```sh
git clone https://github.com/KallistiOS/KallistiOS.git kos
cd kos/utils/kos-chain
cp Makefile.dreamcast.cfg Makefile.cfg   # then set toolchain_path to <that folder>/toolchains/dc/sh-elf
make
cp Makefile.aica.cfg Makefile.cfg        # then set toolchain_path to <that folder>/toolchains/dc/arm-eabi
make
cd ../..
cp doc/environ.sh.sample environ.sh      # then set KOS_BASE, KOS_CC_BASE, DC_ARM_BASE and DC_TOOLS_BASE
source environ.sh
make                                     # builds KOS itself
cd ..
git clone https://github.com/KallistiOS/dcload-ip.git
make -C dcload-ip install TOOLINSTALLDIR=$PWD/toolchains/dc/bin
```

`kos/utils/kos-chain/README.md` and its `doc/` folder cover other systems and
options. The console's recordings in `hil/` were made with KOS 2.3.0 (git 9926b70)
and its stable profile, GCC 15.2.0 for the SH-4 and 8.5.0 for the ARM; the timing
tests compare cycle counts, so build with the same versions.
Testing against a real console (dcload-ip on a Broadband Adapter) is described in
[docs/development.md](docs/development.md).

## Licence

MIT (`LICENSE`). Two small parts follow code under other licences, Berkeley
SoftFloat (BSD-3-Clause) and the PowerVR Series 1 simulator (MIT), and the window
builds in Dear ImGui (MIT) and SDL3 (Zlib); their notices are in
`NOTICE`, which goes with any copy of accucast, source or binary. The icon
(`assets/logo`) is not under MIT but CC BY-SA 4.0: it is adapted from
[Hedgehog2 2019.1.22](https://commons.wikimedia.org/wiki/File:Hedgehog2_2019.1.22.png)
by Sinyk.
