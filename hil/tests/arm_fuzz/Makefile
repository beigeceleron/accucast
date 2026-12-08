TARGET = arm_fuzz.elf
OBJS = main.o
HIL_OUT_DIR ?= $(abspath ../../out/arm_fuzz)
KOS_CFLAGS += -DHIL_OUT_DIR_RAW=$(HIL_OUT_DIR) $(OBSERVE)

all: rm-elf $(TARGET)

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS)

rm-elf:
	-rm -f $(TARGET) main.o

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

.PHONY: all clean rm-elf
