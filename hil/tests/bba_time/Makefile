TARGET = bba_time.elf
OBJS = main.o

# make SECTIONS=KW: only those (main.c); not the letters of a C macro (EOF) in that order
ifdef SECTIONS
KOS_CFLAGS += -DSECTIONS_RAW=$(SECTIONS)
endif

all: clean $(TARGET)

include $(KOS_BASE)/Makefile.rules

clean: rm-elf
	-rm -f $(OBJS)

rm-elf:
	-rm -f $(TARGET)

$(TARGET): $(OBJS)
	kos-cc -o $(TARGET) $(OBJS)

.PHONY: all clean rm-elf
