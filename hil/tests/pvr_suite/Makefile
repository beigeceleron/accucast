TARGET = pvr_suite.elf
COMMON = ../common
OBJS = main.o util.o hil_capture.o
vpath %.c $(COMMON)

HIL_OUT_DIR ?= $(abspath ../../out/pvr_suite)
KOS_CFLAGS += -I$(COMMON) -DHIL_OUT_DIR_RAW=$(HIL_OUT_DIR)

all: rm-elf $(TARGET)

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS)

rm-elf:
	-rm -f $(TARGET)

# HIL_OUT_DIR is baked in, so always rebuild the capture helper.
hil_capture.o: FORCE
FORCE:

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

.PHONY: all clean rm-elf FORCE
