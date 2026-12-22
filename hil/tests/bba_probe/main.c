/* bba_probe: the Broadband Adapter (HIT-0400) as dcload-ip has left it, read only, for the
 * emulator's model: the GAPS PCI bridge registers (G2 0x01001400), the PCI configuration
 * space it shows for the network chip (0x01001600), the RTL8139C's registers (0x01001700)
 * at each width, and what each kind of access costs in CPU cycles.
 *
 * Lines:
 *   B gaps <off> <word>            32-bit reads of 0x1400-0x14FF
 *   B pci <off> <word>             32-bit reads of 0x1600-0x16FF
 *   B rtl8 <off> <16 bytes>        8-bit reads of 0x1700-0x17FF
 *   B rtl16 <off> <8 halfwords>    16-bit reads
 *   B rtl32 <off> <4 words>        32-bit reads
 *   B width <what> <8> <16> <32>   one register at each width
 *   B sram <off> <8 words>         the first words of the packet buffer (0x01840000)
 *   B time <what> <cycles per access, 64 accesses>
 *
 * Nothing is written to the bridge or the chip: dcload-ip keeps using them afterwards.
 * The MAC address appears in the rtl lines (offsets 0-5): the console's own; keep the log
 * out of the repository.
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>
#include "../common/hil_capture.h"

#define G2B(o) (*(volatile uint8_t *)(0xA1000000 + (o)))
#define G2W(o) (*(volatile uint16_t *)(0xA1000000 + (o)))
#define G2L(o) (*(volatile uint32_t *)(0xA1000000 + (o)))
#define PMCTR1H (*(volatile uint32_t *)0xFF100004)
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)

static char logbuf[32 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

static uint64_t now(void) {
    uint32_t h1, l, h2;
    do { h1 = PMCTR1H; l = PMCTR1L; h2 = PMCTR1H; } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

#define N 64
#define TIME(what, expr) do { \
        volatile uint32_t sink = 0; uint64_t s = now(); \
        for(int i = 0; i < N; i++) sink += (expr); \
        uint64_t e = now(); (void)sink; \
        LOG("B time %s %llu\n", what, (unsigned long long)((e - s) / N)); \
    } while(0)
#define TIMEW(what, stmt) do { \
        uint64_t s = now(); \
        for(int i = 0; i < N; i++) { stmt; } \
        uint64_t e = now(); \
        LOG("B time %s %llu\n", what, (unsigned long long)((e - s) / N)); \
    } while(0)

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { /* counter 1 not running: elapsed time, CPU clock */
        PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023;
    }
    for(int o = 0x1400; o < 0x1500; o += 4) LOG("B gaps %04x %08lx\n", o, (unsigned long)G2L(o));
    for(int o = 0x1600; o < 0x1700; o += 4) LOG("B pci %04x %08lx\n", o, (unsigned long)G2L(o));
    for(int o = 0x1700; o < 0x1800; o += 16) {
        LOG("B rtl8 %04x", o);
        for(int i = 0; i < 16; i++) LOG(" %02x", G2B(o + i));
        LOG("\n");
    }
    for(int o = 0x1700; o < 0x1800; o += 16) {
        LOG("B rtl16 %04x", o);
        for(int i = 0; i < 16; i += 2) LOG(" %04x", G2W(o + i));
        LOG("\n");
    }
    for(int o = 0x1700; o < 0x1800; o += 16) {
        LOG("B rtl32 %04x", o);
        for(int i = 0; i < 16; i += 4) LOG(" %08lx", (unsigned long)G2L(o + i));
        LOG("\n");
    }
    static const struct { const char *name; int off; } w[] = {
        {"gaps_id", 0x1400}, {"gaps_1410", 0x1410}, {"gaps_1414", 0x1414}, {"gaps_1418", 0x1418},
        {"gaps_141c", 0x141c}, {"gaps_1428", 0x1428}, {"gaps_142c", 0x142c}, {"pci_id", 0x1600},
        {"pci_cmd", 0x1604}, {"pci_1650", 0x1650}, {"rtl_cmd", 0x1737}, {"rtl_isr", 0x173e},
        {"rtl_tcr", 0x1740}, {"rtl_bmsr", 0x1764},
    };
    for(unsigned k = 0; k < sizeof w / sizeof w[0]; k++)
        LOG("B width %s %02x %04x %08lx\n", w[k].name, G2B(w[k].off), G2W(w[k].off & ~1),
            (unsigned long)G2L(w[k].off & ~3));
    for(int o = 0; o < 0x40; o += 32) {
        LOG("B sram %04x", o);
        for(int i = 0; i < 32; i += 4) LOG(" %08lx", (unsigned long)G2L(0x840000 + o + i));
        LOG("\n");
    }
    for(int o = 0x6000; o < 0x8000; o += 0x800) {
        LOG("B sram %04x", o);
        for(int i = 0; i < 32; i += 4) LOG(" %08lx", (unsigned long)G2L(0x840000 + o + i));
        LOG("\n");
    }
    TIME("none", 0);
    TIME("ram32", *(volatile uint32_t *)0xAC010000);
    TIME("gaps32", G2L(0x141c));
    TIME("gaps8", G2B(0x141c));
    TIME("pci32", G2L(0x1600));
    TIME("rtl8_cmd", G2B(0x1737));
    TIME("rtl16_isr", G2W(0x173e));
    TIME("rtl32_tcr", G2L(0x1740));
    TIME("rtl16_bmsr", G2W(0x1764));
    TIME("sram32", G2L(0x840000 + (i & 15) * 4));
    TIME("sram16", G2W(0x840000 + (i & 15) * 2));
    TIME("sram8", G2B(0x840000 + (i & 15)));
    TIME("window32", G2L(0x848000 + (i & 15) * 4));
    /* A word of the TX area dcload-ip does not use (its descriptors start at 0x6000 and
     * hold at most 1514 bytes each): written back with what it held. */
    {
        volatile uint32_t *p = (volatile uint32_t *)0xA1847FFC;
        uint32_t keep = *p;
        TIMEW("sram32_write", *p = i);
        LOG("B sram_write_back %08lx\n", (unsigned long)*p);
        *p = keep;
    }
    /* Through the cache (P1), as dcload-ip copies packets: a line fill (OCBI first so each
     * read misses) and a line written back (MOVCA.L then OCBWB), in the unused last 256
     * bytes of the TX area. */
    {
        uintptr_t line = 0x81847F00;
        TIMEW("line_fill", __asm__ volatile("ocbi @%0" : : "r"(line) : "memory");
              (void)*(volatile uint32_t *)line);
        TIMEW("line_writeback", __asm__ volatile("movca.l r0,@%0\n\tocbwb @%0" : : "r"(line) : "r0", "memory"));
        TIMEW("line_writeback_read", __asm__ volatile("movca.l r0,@%0\n\tocbwb @%0" : : "r"(line) : "r0", "memory");
              (void)G2L(0x841f00));
    }
    LOG("B g2fifo %08lx\n", (unsigned long)*(volatile uint32_t *)0xA05F688C);
    /* The whole packet memory, with the receive ring's pointers read just before and
     * after: what the chip leaves around its write position. */
    {
        static uint32_t mem[0x8000 / 4];
        uint16_t capr = G2W(0x1738), cbr = G2W(0x173a);
        for(int i = 0; i < 0x8000 / 4; i++) mem[i] = G2L(0x840000 + 4 * i);
        LOG("B ring capr=%04x cbr=%04x after capr=%04x cbr=%04x cmd=%02x rcr=%08lx\n", capr, cbr,
            G2W(0x1738), G2W(0x173a), G2B(0x1737), (unsigned long)G2L(0x1744));
        /* Not repeated here, because it breaks dcload-ip: writing CAPR 18 times with the
         * ring empty (any value: the read pointer, +-4, +-0x4000, 0x7ff0, 0, ...) left CMD's
         * empty bit set every time and CAPR read back without its low two bits; afterwards
         * the next frames dcload-ip received went unseen (the program hung in its next
         * syscall until enough frames had come). hil/tests/bba_time shows why: such a write raises
         * ISR bit 5, a link change to dcload-ip, which then restarts auto-negotiation; the
         * chip hides no frame. */
        irq_restore(old);
        file_t f = fs_open("/pc" HIL_OUT_DIR "/sram.bin", O_WRONLY | O_TRUNC);
        if(f >= 0) { fs_write(f, mem, sizeof mem); fs_close(f); }
        old = irq_disable();
    }
    irq_restore(old);
    char *s = logbuf;
    while(*s) {
        char *e = strchr(s, '\n');
        if(!e) break;
        *e = 0;
        printf("%s\n", s);
        s = e + 1;
    }
    printf("B done\n");
    return 0;
}
