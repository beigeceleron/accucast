# gd_time.elf measures the disc in the drive; gd_time_swap.elf first waits for a disc swap
# (a console booted from a CD measuring a GD-ROM).
TARGET = gd_time.elf
OBJS = main.o

all: rm-elf $(TARGET) gd_time_swap.elf

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS) swap.o

rm-elf:
	-rm -f $(TARGET) gd_time_swap.elf main.o swap.o

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

swap.o: main.c
	kos-cc -DSWAP=1 -c main.c -o swap.o

gd_time_swap.elf: swap.o
	kos-cc -o gd_time_swap.elf swap.o

.PHONY: all clean rm-elf
