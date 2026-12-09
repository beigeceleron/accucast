TARGET = ta_clip_time.elf
OBJS = main.o util.o hil_capture.o
vpath %.c ../pvr_suite ../common
# pvr_suite's helpers, with its TA stream logging (the user_clip scene's timing as there).
KOS_CFLAGS += -I../pvr_suite -I../common -DHIL_OUT_DIR_RAW=/tmp

all: rm-elf $(TARGET) emu

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS) main_emu.o

rm-elf:
	-rm -f $(TARGET) ta_clip_time_emu.elf

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

# The same probe printing its lines (for the emulator; the console's dcload stalls on them).
main_emu.o: main.c
	kos-cc $(KOS_CFLAGS) -DPRINT_LINES -c main.c -o main_emu.o

emu: main_emu.o util.o hil_capture.o
	kos-cc -o ta_clip_time_emu.elf main_emu.o util.o hil_capture.o

.PHONY: all clean rm-elf emu
