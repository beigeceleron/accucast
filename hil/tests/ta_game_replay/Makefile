# One ELF a recording: make PACK=<dir>/ta_N.pack [NAME=name]
# gives $(OUT)/<name>.elf (the console's) and $(OUT)/<name>_emu.elf (prints its records),
# each with the recording built in. Recordings come from a game's disc: they and the ELFs
# stay in hil/out (hil/tools/ta_game_replay.sh).
PACK ?= $(error PACK=<dir>/ta_N.pack)
NAME ?= $(basename $(notdir $(PACK)))
OUT ?= $(abspath ../../out/ta_game_replay)

include $(KOS_BASE)/Makefile.rules

DEFS = -DNAME='"$(NAME)"'
BLOBDEF = -DBLOB='"$(abspath $(PACK))"'

all: $(OUT)/$(NAME).elf $(OUT)/$(NAME)_emu.elf

$(OUT)/$(NAME)_blob.o: blob.S $(PACK)
	mkdir -p $(OUT)
	kos-cc $(KOS_CFLAGS) $(BLOBDEF) -c blob.S -o $@

$(OUT)/$(NAME).elf: main.c $(OUT)/$(NAME)_blob.o
	kos-cc $(KOS_CFLAGS) $(DEFS) -c main.c -o $(OUT)/$(NAME).o
	kos-cc -o $@ $(OUT)/$(NAME).o $(OUT)/$(NAME)_blob.o

$(OUT)/$(NAME)_emu.elf: main.c $(OUT)/$(NAME)_blob.o
	kos-cc $(KOS_CFLAGS) $(DEFS) -DPRINT_LINES -c main.c -o $(OUT)/$(NAME)_e.o
	kos-cc -o $@ $(OUT)/$(NAME)_e.o $(OUT)/$(NAME)_blob.o

.PHONY: all
