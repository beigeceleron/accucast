TARGET = timing_suite.elf
OBJS = main.o bodies.o special.o
HIL_OUT_DIR ?= $(abspath ../../out/timing_suite)
KOS_CFLAGS += -DHIL_OUT_DIR_RAW=$(HIL_OUT_DIR)

all: rm-elf $(TARGET)

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS)

rm-elf:
	-rm -f $(TARGET)

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

.PHONY: all clean rm-elf FORCE
# HIL_OUT_DIR is baked in, so always rebuild main.o
main.o: FORCE
FORCE:
