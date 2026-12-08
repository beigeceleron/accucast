TARGET = exc_suite.elf
OBJS = main.o

HIL_OUT_DIR ?= $(abspath ../../out/exc_suite)
KOS_CFLAGS += -DHIL_OUT_DIR_RAW=$(HIL_OUT_DIR)
# Narrow the opcode sweep: make SWEEP="-DSWEEP_FROM=0x1000u -DSWEEP_TO=0x2000u -DSWEEP_CHUNK=1u"
KOS_CFLAGS += $(SWEEP)

all: rm-elf $(TARGET)

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS)

rm-elf:
	-rm -f $(TARGET)

# HIL_OUT_DIR is baked in, so always rebuild main.o
main.o: FORCE
FORCE:

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

.PHONY: all clean rm-elf FORCE
