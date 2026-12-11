TARGET = pvr_timing.elf
COMMON = ../common
SUITE = ../pvr_suite
OBJS = main.o util.o hil_capture.o
vpath %.c $(COMMON) $(SUITE)

HIL_OUT_DIR ?= $(abspath ../../out/pvr_timing)
KOS_CFLAGS += -I$(COMMON) -I$(SUITE) -DHIL_OUT_DIR_RAW=$(HIL_OUT_DIR)

all: rm-elf $(TARGET) pvr_timing2.elf pvr_timing3.elf pvr_timing4.elf pvr_timing5.elf pvr_timing6.elf pvr_timing7.elf pvr_timing8.elf pvr_timing9.elf pvr_timing10.elf pvr_timing11.elf pvr_timing12.elf pvr_timing13.elf

emu: pvr_timing_emu.elf pvr_timing2_emu.elf pvr_timing3_emu.elf pvr_timing4_emu.elf pvr_timing5_emu.elf pvr_timing6_emu.elf pvr_timing7_emu.elf pvr_timing8_emu.elf pvr_timing9_emu.elf pvr_timing10_emu.elf pvr_timing11_emu.elf pvr_timing12_emu.elf pvr_timing13_emu.elf

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS) main2.o

rm-elf:
	-rm -f $(TARGET) pvr_timing2.elf

hil_capture.o: FORCE
FORCE:

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

main2.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=2 -c main.c -o main2.o

pvr_timing2.elf: main2.o util.o hil_capture.o
	kos-cc -o pvr_timing2.elf main2.o util.o hil_capture.o

pvr_timing_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -c main.c -o main_e1.o && kos-cc -o $@ main_e1.o util.o hil_capture.o

pvr_timing2_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=2 -c main.c -o main_e2.o && kos-cc -o $@ main_e2.o util.o hil_capture.o

main3.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=3 -c main.c -o main3.o

pvr_timing3.elf: main3.o util.o hil_capture.o
	kos-cc -o pvr_timing3.elf main3.o util.o hil_capture.o

pvr_timing3_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=3 -c main.c -o main_e3.o && kos-cc -o $@ main_e3.o util.o hil_capture.o

main4.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=4 -c main.c -o main4.o

pvr_timing4.elf: main4.o util.o hil_capture.o
	kos-cc -o pvr_timing4.elf main4.o util.o hil_capture.o

pvr_timing4_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=4 -c main.c -o main_e4.o && kos-cc -o $@ main_e4.o util.o hil_capture.o

main5.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=5 -c main.c -o main5.o

pvr_timing5.elf: main5.o util.o hil_capture.o
	kos-cc -o pvr_timing5.elf main5.o util.o hil_capture.o

pvr_timing5_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=5 -c main.c -o main_e5.o && kos-cc -o $@ main_e5.o util.o hil_capture.o

main6.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=6 -c main.c -o main6.o

pvr_timing6.elf: main6.o util.o hil_capture.o
	kos-cc -o pvr_timing6.elf main6.o util.o hil_capture.o

pvr_timing6_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=6 -c main.c -o main_e6.o && kos-cc -o $@ main_e6.o util.o hil_capture.o

main7.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=7 -c main.c -o main7.o

pvr_timing7.elf: main7.o util.o hil_capture.o
	kos-cc -o pvr_timing7.elf main7.o util.o hil_capture.o

pvr_timing7_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=7 -c main.c -o main_e7.o && kos-cc -o $@ main_e7.o util.o hil_capture.o

main8.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=8 -c main.c -o main8.o

pvr_timing8.elf: main8.o util.o hil_capture.o
	kos-cc -o pvr_timing8.elf main8.o util.o hil_capture.o

pvr_timing8_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=8 -c main.c -o main_e8.o && kos-cc -o $@ main_e8.o util.o hil_capture.o

.PHONY: all emu clean rm-elf FORCE

main9.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=9 -c main.c -o main9.o

pvr_timing9.elf: main9.o util.o hil_capture.o
	kos-cc -o pvr_timing9.elf main9.o util.o hil_capture.o

pvr_timing9_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=9 -c main.c -o main_e9.o && kos-cc -o $@ main_e9.o util.o hil_capture.o

main10.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=10 -c main.c -o main10.o

pvr_timing10.elf: main10.o util.o hil_capture.o
	kos-cc -o pvr_timing10.elf main10.o util.o hil_capture.o

pvr_timing10_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=10 -c main.c -o main_e10.o && kos-cc -o $@ main_e10.o util.o hil_capture.o

main11.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=11 -c main.c -o main11.o

pvr_timing11.elf: main11.o util.o hil_capture.o
	kos-cc -o pvr_timing11.elf main11.o util.o hil_capture.o

pvr_timing11_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=11 -c main.c -o main_e11.o && kos-cc -o $@ main_e11.o util.o hil_capture.o

main12.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=12 -c main.c -o main12.o

pvr_timing12.elf: main12.o util.o hil_capture.o
	kos-cc -o pvr_timing12.elf main12.o util.o hil_capture.o

pvr_timing12_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=12 -c main.c -o main_e12.o && kos-cc -o $@ main_e12.o util.o hil_capture.o

main13.o: main.c
	kos-cc $(KOS_CFLAGS) -DROUND=13 -c main.c -o main13.o

pvr_timing13.elf: main13.o util.o hil_capture.o
	kos-cc -o pvr_timing13.elf main13.o util.o hil_capture.o

pvr_timing13_emu.elf: main.c util.o hil_capture.o
	kos-cc $(KOS_CFLAGS) -DPRINT -DROUND=13 -c main.c -o main_e13.o && kos-cc -o $@ main_e13.o util.o hil_capture.o
