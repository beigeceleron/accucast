TARGET = maple_time.elf
OBJS = main.o

all: rm-elf $(TARGET) maple_time_vmu.elf maple_time_two.elf

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS) main_vmu.o main_two.o

rm-elf:
	-rm -f $(TARGET) maple_time_vmu.elf maple_time_two.elf

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

main_vmu.o: main.c cases_vmu.h
	kos-cc $(KOS_CFLAGS) -DVMU_CASES -c main.c -o main_vmu.o

maple_time_vmu.elf: main_vmu.o
	kos-cc -o maple_time_vmu.elf main_vmu.o

main_two.o: main.c cases_two.h
	kos-cc $(KOS_CFLAGS) -DTWO_CASES -c main.c -o main_two.o

maple_time_two.elf: main_two.o
	kos-cc -o maple_time_two.elf main_two.o

.PHONY: all clean rm-elf
