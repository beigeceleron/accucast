TARGET = ta_small_phase.elf
OBJS = main.o

all: rm-elf $(TARGET) emu

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS) main_emu.o

rm-elf:
	-rm -f $(TARGET) ta_small_phase_emu.elf

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

# The same probe printing its lines (for the emulator; the console's dcload stalls on them).
main_emu.o: main.c
	kos-cc $(KOS_CFLAGS) -DPRINT_LINES -c main.c -o main_emu.o

emu: main_emu.o
	kos-cc -o ta_small_phase_emu.elf main_emu.o

.PHONY: all clean rm-elf emu
