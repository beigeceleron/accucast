TARGET = arm_contend.elf
KOS_CFLAGS += $(OBSERVE)
OBJS = main.o
ARM_PREFIX ?= $(abspath ../../../../toolchains/dc/arm-eabi/bin)/arm-eabi-

all: rm-elf $(TARGET)

include $(KOS_BASE)/Makefile.rules

arm.bin: arm.S
	$(ARM_PREFIX)gcc -mcpu=arm7di -marm -nostdlib -Wl,-Ttext=0 -Wl,-e,_start -o arm.elf arm.S
	$(ARM_PREFIX)objcopy -O binary arm.elf arm.bin

main.o: arm.bin

clean: rm-elf
	-rm -f $(OBJS) arm.elf arm.bin

rm-elf:
	-rm -f $(TARGET) main.o

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

.PHONY: all clean rm-elf
