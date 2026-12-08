TARGET = insn_fuzz.elf
OBJS = main.o tramp.o

HIL_OUT_DIR ?= $(abspath ../../out/insn_fuzz)
KOS_CFLAGS += -DHIL_OUT_DIR_RAW=$(HIL_OUT_DIR)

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
