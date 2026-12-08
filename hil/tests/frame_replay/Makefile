# One ELF a frame: make FRAME=<dir>/frame_N [NAME=name] [GAME_LINE=line]
# gives $(OUT)/<name>.elf (the console's: the frame uploaded first, frame_replay.sh) and
# $(OUT)/<name>_emu.elf (the frame built in; prints its records).
# The frames come from a game's disc: they and the ELFs stay in hil/out.
FRAME ?= $(error FRAME=<dir>/frame_N)
NAME ?= $(notdir $(FRAME))
GAME_LINE ?= 521
OUT ?= $(abspath ../../out/frame_replay)

include $(KOS_BASE)/Makefile.rules

# EXTRA: more defines (-DPROGRESS: a line printed before each prefix render; without it
# the prefixes of Jet Grind Radio's heavy frames hang the probe, not understood).
EXTRA ?=
DEFS = -DNAME='"$(NAME)"' -DGAME_LINE=$(GAME_LINE) $(EXTRA)
FRAMEDEFS = -DFRAME_VRAM='"$(abspath $(FRAME)).vram"' -DFRAME_REGS='"$(abspath $(FRAME)).regs"'

all: $(OUT)/$(NAME).elf $(OUT)/$(NAME)_emu.elf

$(OUT)/$(NAME).elf: main.c
	mkdir -p $(OUT)
	kos-cc $(KOS_CFLAGS) $(DEFS) -c main.c -o $(OUT)/$(NAME).o
	kos-cc -o $@ $(OUT)/$(NAME).o

$(OUT)/$(NAME)_emu.elf: main.c frame.S
	mkdir -p $(OUT)
	kos-cc $(KOS_CFLAGS) $(DEFS) -DPRINT -c main.c -o $(OUT)/$(NAME)_e.o
	kos-cc $(KOS_CFLAGS) $(FRAMEDEFS) -c frame.S -o $(OUT)/$(NAME)_frame.o
	kos-cc -o $@ $(OUT)/$(NAME)_e.o $(OUT)/$(NAME)_frame.o

.PHONY: all
