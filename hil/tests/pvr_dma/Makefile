TARGET = pvr_dma.elf
OBJS = main.o
HIL_OUT_DIR ?= $(abspath ../../out/pvr_dma)
KOS_CFLAGS += -DHIL_OUT_DIR_RAW=$(HIL_OUT_DIR)

all: rm-elf $(TARGET)

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS)

rm-elf:
	-rm -f $(TARGET) main.o

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

.PHONY: all clean rm-elf
