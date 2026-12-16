/* pvr_dma: Holly's PVR-DMA (SB_PDSTAP .. SB_PDST at 0x005F7C00, SB_PDAPRO at 0x005F7C80) as
 * the CPU sees it, CPU-triggered, interrupts off, nothing rendering (the display scans out).
 *
 * Reading SB_PDST while a copy runs slows it (SH4DER-PVR's ledger, BUS-053), so the end is
 * found without polling: start the copy, wait N CPU cycles on the performance counter
 * (on-chip, no bus traffic), read the register once; a binary search on N gives the first
 * cycle it reads done. For each copy:
 *   E <dir> <area> <len> st <cyc> ist <cyc> poll <cyc> <polls> bad <words>
 * dir 0 = system RAM to the PVR side, 1 = back; area 64 = 0x04.., 32 = 0x05.., pal =
 * palette RAM (0x005F9000); st: first N with SB_PDST bit 0 clear; ist: first N with
 * SB_ISTNRM bit 11 set; poll: cycles to SB_PDST clear read back to back, and how many
 * reads; bad: 32-bit words that differ from the pattern after the copy (checked against
 * the CPU's own reads through the same area).
 *   C <when> <stapd> <stard> <lend> <pdst> <pden> <istnrm>   the counters and status
 *   D <when> <sar0> <dar0> <tcr0> <chcr0> <dmaor>            the SH-4's DMAC channel 0
 *   A ...    an abort (SB_PDEN = 0) halfway
 *   X ...    error cases: an illegal PVR address, a RAM address outside SB_PDAPRO's range,
 *            a write without SB_PDAPRO's code, its range exactly, a copy past its end
 *   R ...    read and write times with no copy running; B: a copy before SB_PDAPRO is set
 *   L ...    palette RAM through the CPU and a copy; I: other accesses during a copy
 *   Y, Z     SB_PDST with SB_PDEN 0; the copy with the SH-4's DMAC off (DMAOR 0)
 */
#include <kos.h>
#include <dc/perfctr.h>
#include <stdio.h>
#include <string.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define PD(off) R32(0xA05F7C00u + (off))
#define STAP 0x00
#define STAR 0x04
#define LEN 0x08
#define DIR 0x0C
#define TSEL 0x10
#define EN 0x14
#define ST 0x18
#define APRO 0x80
#define STAPD 0xF0
#define STARD 0xF4
#define LEND 0xF8
#define ISTNRM R32(0xA05F6900u)
#define ISTERR R32(0xA05F6908u)
#define BIT11 (1u << 11)
#define CYC() R32(0xFF100008u)

#define RAM_SRC 0x0CC10000u          /* physical; P2 is | 0xA0000000 */
#define RAM_DST 0x0CC60000u
#define P2(a) ((a) | 0xA0000000u)
#define MAXLEN 131072u

static char out_buf[16384];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))

/* Sent in pieces: one large dcload console write stalls the link. */
static void out_flush(void) {
    for(int i = 0; i < out_len; i += 2048) {
        int n = out_len - i < 2048 ? out_len - i : 2048;
        fwrite(out_buf + i, 1, n, stdout);
        fflush(stdout);
        thd_sleep(20);
    }
    out_len = 0;
}

static uint32_t pattern(uint32_t i, uint32_t len, uint32_t dir) { return 0x9E3779B9u * (i + len + dir) ^ (i << 7); }

static void counters(const char *when) {
    printf("C %s %08lx %08lx %08lx %lu %lu %08lx\n", when, (unsigned long)PD(STAPD), (unsigned long)PD(STARD),
           (unsigned long)PD(LEND), (unsigned long)PD(ST), (unsigned long)PD(EN), (unsigned long)ISTNRM);
}

static void dmac(const char *when) {
    printf("D %s %08lx %08lx %08lx %08lx %08lx\n", when, (unsigned long)R32(0xFFA00000u), (unsigned long)R32(0xFFA00004u),
           (unsigned long)R32(0xFFA00008u), (unsigned long)R32(0xFFA0000Cu), (unsigned long)R32(0xFFA00040u));
}

/* The PVR side's address of `area` at offset `off`. */
static uint32_t pvr_addr(int area, uint32_t off) {
    return area == 64 ? 0x04000000u + off : area == 32 ? 0x05000000u + off : 0x005F9000u + off;
}

/* The registers as SH4DER-PVR writes them, then the start; returns the cycle just before
 * the start write. */
static uint32_t start(uint32_t dir, int area, uint32_t off, uint32_t len) {
    PD(EN) = 0;
    ISTNRM = BIT11;
    PD(APRO) = 0x6702007Fu;
    PD(STAP) = pvr_addr(area, off);
    PD(STAR) = dir ? RAM_DST : RAM_SRC;
    PD(LEN) = len;
    PD(DIR) = dir;
    PD(TSEL) = 0;
    PD(EN) = 1;
    uint32_t c0 = CYC();
    PD(ST) = 1;
    return c0;
}

/* Wait for the copy in progress to end (back-to-back reads), and clear its bits. */
static void settle(void) {
    uint32_t n = 0;
    while((PD(ST) & 1) && n < 50000000u) n++;
    ISTNRM = BIT11;
}

/* The first N (cycles after the start write) at which `done` reads true, by binary search. */
static uint32_t first_done(uint32_t dir, int area, uint32_t off, uint32_t len, int ist) {
    uint32_t lo = 0, hi = 4096;
    for(;;) {   /* an upper bound first */
        uint32_t c0 = start(dir, area, off, len);
        while(CYC() - c0 < hi) { }
        int done = ist ? (ISTNRM & BIT11) != 0 : (PD(ST) & 1) == 0;
        settle();
        if(done) break;
        lo = hi;
        hi *= 2;
        if(hi > 400000000u) return 0xFFFFFFFFu;
    }
    while(hi - lo > 1) {
        uint32_t mid = lo + (hi - lo) / 2;
        uint32_t c0 = start(dir, area, off, len);
        while(CYC() - c0 < mid) { }
        int done = ist ? (ISTNRM & BIT11) != 0 : (PD(ST) & 1) == 0;
        settle();
        if(done) hi = mid; else lo = mid;
    }
    return hi;
}

/* Fill the source with the pattern and the destination with something else, through
 * uncached addresses (the PVR side through the CPU's own view of `area`). */
static void prepare(uint32_t dir, int area, uint32_t off, uint32_t len) {
    volatile uint32_t *ram = (volatile uint32_t *)P2(dir ? RAM_DST : RAM_SRC);
    volatile uint32_t *pvr = (volatile uint32_t *)(0xA0000000u | pvr_addr(area, off));
    for(uint32_t i = 0; i < len / 4; i++) {
        if(dir) { pvr[i] = pattern(i, len, dir); ram[i] = 0xEEEEEEEEu; }
        else { ram[i] = pattern(i, len, dir); pvr[i] = 0xEEEEEEEEu; }
    }
}

static uint32_t wrong(uint32_t dir, int area, uint32_t off, uint32_t len) {
    volatile uint32_t *dst = dir ? (volatile uint32_t *)P2(RAM_DST) : (volatile uint32_t *)(0xA0000000u | pvr_addr(area, off));
    uint32_t bad = 0;
    for(uint32_t i = 0; i < len / 4; i++)
        if(dst[i] != pattern(i, len, dir)) bad++;
    return bad;
}

static void one(uint32_t dir, int area, uint32_t off, uint32_t len) {
    uint32_t st = first_done(dir, area, off, len, 0);
    uint32_t ist = first_done(dir, area, off, len, 1);
    prepare(dir, area, off, len);
    uint32_t c0 = start(dir, area, off, len), polls = 0;
    while((PD(ST) & 1) && polls < 50000000u) polls++;
    uint32_t c1 = CYC();
    ISTNRM = BIT11;
    printf("E %lu %d %lu st %lu ist %lu poll %lu %lu bad %lu\n", (unsigned long)dir, area, (unsigned long)len, (unsigned long)st,
           (unsigned long)ist, (unsigned long)(c1 - c0), (unsigned long)polls, (unsigned long)wrong(dir, area, off, len));
}

int main(void) {
    perf_cntr_start(PRFC1, PMCR_ELAPSED_TIME_MODE, PMCR_COUNT_CPU_CYCLES);
    int old = irq_disable();
    printf("P pdtnrm %08lx pdtext %08lx tsel %08lx en %08lx st %08lx\n", (unsigned long)R32(0xA05F6940u),
           (unsigned long)R32(0xA05F6944u), (unsigned long)PD(TSEL), (unsigned long)PD(EN), (unsigned long)PD(ST));
    counters("boot");
    dmac("boot");
    /* Read and write times with no copy running: 256 accesses in a row, cycles for all of
     * them (the loop's own cost is in each: a cached RAM word is the reference).
     *   R <what> <cycles for 256> */
    {
        static const struct { uint32_t a; const char *what; } rd[] = {
            { 0x8CE00040u, "cached-ram" }, { 0xA05F6900u, "istnrm" }, { 0xA05F7C18u, "pdst" }, { 0xA05F7CF0u, "pdstapd" },
            { 0xA05F7C14u, "pden" }, { 0xA05F7C80u, "pdapro" }, { 0xA05F8000u, "pvr-id" }, { 0xA4700000u, "vram64" },
            { 0xA5700000u, "vram32" }, { 0xA05F7418u, "gdst" },
        };
        for(unsigned k = 0; k < sizeof rd / sizeof rd[0]; k++) {
            volatile uint32_t *a = (volatile uint32_t *)rd[k].a;
            uint32_t sink = *a, c0 = CYC();
            for(int i = 0; i < 256; i++) sink += *a;
            uint32_t c1 = CYC();
            printf("R %s %lu (%08lx)\n", rd[k].what, (unsigned long)(c1 - c0), (unsigned long)sink);
        }
        /* Writes of the value already there: SB_PDSTAP, SB_PDLEN, a PVR register (FOG_COL_RAM)
         * and VRAM. */
        static const uint32_t wr[] = { 0xA05F7C00u, 0xA05F7C08u, 0xA05F80B0u, 0xA4700000u };
        static const char *wn[] = { "w-pdstap", "w-pdlen", "w-pvr", "w-vram64" };
        for(unsigned k = 0; k < 4; k++) {
            volatile uint32_t *a = (volatile uint32_t *)wr[k];
            uint32_t v = *a, c0 = CYC();
            for(int i = 0; i < 256; i++) *a = v;
            uint32_t c1 = CYC();
            printf("R %s %lu\n", wn[k], (unsigned long)(c1 - c0));
        }
    }
    /* Before anything here writes SB_PDAPRO (the run before ended in a reboot): a 1 KB copy
     * up from 0x0CC10000, with SB_ISTERR and the words that arrived. */
    {
        ISTERR = 0xFFFFFFFFu;
        prepare(0, 64, 0x600000u, 1024);
        PD(EN) = 0;
        ISTNRM = BIT11;
        PD(STAP) = pvr_addr(64, 0x600000u);
        PD(STAR) = RAM_SRC;
        PD(LEN) = 1024;
        PD(DIR) = 0;
        PD(TSEL) = 0;
        uint32_t e0 = ISTERR;
        PD(EN) = 1;
        uint32_t c0 = CYC();
        PD(ST) = 1;
        uint32_t s1 = PD(ST);
        while(CYC() - c0 < 1000000u) { }
        printf("B apro-at-boot err %08lx %08lx st %lu %lu ist %08lx bad %lu\n", (unsigned long)e0, (unsigned long)ISTERR,
               (unsigned long)s1, (unsigned long)PD(ST), (unsigned long)ISTNRM, (unsigned long)wrong(0, 64, 0x600000u, 1024));
        settle();
        ISTERR = 0xFFFFFFFFu;
    }

    /* One copy each way with the counters and DMAC channel 0 read at the start, halfway
     * and at the end. */
    for(uint32_t dir = 0; dir < 2; dir++) {
        prepare(dir, 64, 0x600000u, 32768u);
        uint32_t c0 = start(dir, 64, 0x600000u, 32768u);
        counters(dir ? "down-start" : "up-start");
        while(CYC() - c0 < 200000u) { }
        counters(dir ? "down-mid" : "up-mid");
        dmac(dir ? "down-mid" : "up-mid");
        settle();
        counters(dir ? "down-end" : "up-end");
        dmac(dir ? "down-end" : "up-end");
    }

    static const uint32_t sizes[] = { 32, 64, 1024, 4096, 32768, MAXLEN };
    for(uint32_t dir = 0; dir < 2; dir++)
        for(unsigned s = 0; s < sizeof sizes / sizeof sizes[0]; s++) {
            one(dir, 64, 0x600000u, sizes[s]);
            one(dir, 32, 0x300000u, sizes[s]);
        }
    out_flush();
    /* Palette RAM (1024 words at 0x005F9000; only the low 32 bits of each are kept, all of
     * them here) both ways. */
    for(uint32_t dir = 0; dir < 2; dir++) {
        one(dir, 0, 0, 64);
        one(dir, 0, 0, 4096);
    }
    /* The same 4 KB again, to see the spread from run to run. */
    for(int rep = 0; rep < 3; rep++) {
        one(0, 64, 0x600000u, 4096);
        one(1, 64, 0x600000u, 4096);
    }

    /* Palette RAM as the CPU and the copy see it: the first 4 words written by the CPU and
     * read back, then after a copy each way. */
    {
        volatile uint32_t *pal = (volatile uint32_t *)0xA05F9000u, *ram = (volatile uint32_t *)P2(RAM_SRC);
        for(int i = 0; i < 4; i++) pal[i] = 0x9E3779B9u * (i + 1);
        printf("L cpu %08lx %08lx %08lx %08lx\n", (unsigned long)pal[0], (unsigned long)pal[1], (unsigned long)pal[2], (unsigned long)pal[3]);
        for(int i = 0; i < 8; i++) ram[i] = 0x12345678u + 0x11111111u * i;
        start(0, 0, 0, 32);
        settle();
        printf("L up %08lx %08lx %08lx %08lx\n", (unsigned long)pal[0], (unsigned long)pal[1], (unsigned long)pal[2], (unsigned long)pal[3]);
        volatile uint32_t *got = (volatile uint32_t *)P2(RAM_DST);
        for(int i = 0; i < 8; i++) got[i] = 0xEEEEEEEEu;
        start(1, 0, 0, 32);
        settle();
        printf("L down %08lx %08lx %08lx %08lx\n", (unsigned long)got[0], (unsigned long)got[1], (unsigned long)got[2], (unsigned long)got[3]);
    }
    out_flush();

    /* Other accesses while a 32 KB copy runs: a loop of 63 reads of one kind and then one
     * read of SB_PDST, until the copy is done. The cycles, the reads of that kind, and the
     * SB_PDST reads. Kinds: 0 ISTNRM, 1 a PVR register (its ID), 2 uncached RAM, 3 VRAM by
     * the 32-bit area, 4 VRAM by the 64-bit area, 5 a cached RAM word (no bus), 6 uncached
     * RAM writes, 7 VRAM writes (64-bit area). */
    for(uint32_t dir = 0; dir < 2; dir++)
        for(int kind = 0; kind < 8; kind++) {
            static const uint32_t addr[8] = { 0xA05F6900u, 0xA05F8000u, 0xACE00000u, 0xA5700000u, 0xA4700000u, 0x8CE00040u, 0xACE00080u, 0xA4700100u };
            volatile uint32_t *a = (volatile uint32_t *)addr[kind];
            volatile uint32_t sink = *a;
            uint32_t c0 = start(dir, 64, 0x600000u, 32768u), n = 0, pd = 0;
            for(;;) {
                if(kind >= 6) for(int i = 0; i < 63; i++) *a = i;
                else for(int i = 0; i < 63; i++) sink += *a;
                n += 63;
                pd++;
                if(!(PD(ST) & 1)) break;
                if(pd > 2000000u) break;
            }
            uint32_t c1 = CYC();
            ISTNRM = BIT11;
            printf("I %lu %d cyc %lu reads %lu pd %lu\n", (unsigned long)dir, kind, (unsigned long)(c1 - c0), (unsigned long)n, (unsigned long)pd);
        }
    out_flush();

    /* SB_PDST written while SB_PDEN is 0: ignored? */
    {
        PD(EN) = 0;
        ISTNRM = BIT11;
        PD(STAP) = pvr_addr(64, 0x600000u);
        PD(STAR) = RAM_SRC;
        PD(LEN) = 1024;
        PD(DIR) = 0;
        PD(ST) = 1;
        uint32_t s1 = PD(ST), c0 = CYC();
        while(CYC() - c0 < 100000u) { }
        printf("Y st-without-en %lu %lu ist %08lx\n", (unsigned long)s1, (unsigned long)PD(ST), (unsigned long)ISTNRM);
        settle();
    }

    /* SB_PDAPRO: a write without the security code (bottom 0x40: the range would end
     * at 0x0C0FFFFF) changes nothing; then the range 0x0CC00000-0x0CCFFFFF exactly (top =
     * bottom = 0x4C) allows a copy from 0x0CC10000; then a copy from 0x0CCFFC00 of 2 KB runs
     * past its end (an overrun). Each: SB_ISTERR before the start and after, SB_PDST, the
     * counters, and the words that arrived. */
    {
        static const struct { uint32_t apro, star, len; const char *what; } cases[] = {
            { 0x00004040u, RAM_SRC, 1024, "nocode" },
            { 0x67024C4Cu, RAM_SRC, 1024, "exact" },
            { 0x67024C4Cu, 0x0CCFFC00u, 2048, "overrun" },
            { 0x67024C4Cu, 0x0CCFFFE0u, 32, "lastblock" },
        };
        for(unsigned k = 0; k < 4; k++) {
            ISTERR = 0xFFFFFFFFu;
            PD(EN) = 0;
            ISTNRM = BIT11;
            PD(APRO) = 0x6702007Fu;
            PD(APRO) = cases[k].apro;
            volatile uint32_t *src = (volatile uint32_t *)P2(cases[k].star), *dst = (volatile uint32_t *)(0xA0000000u | pvr_addr(64, 0x600000u));
            for(uint32_t i = 0; i < cases[k].len / 4; i++) { src[i] = pattern(i, cases[k].len, 0); dst[i] = 0xEEEEEEEEu; }
            PD(STAP) = pvr_addr(64, 0x600000u);
            PD(STAR) = cases[k].star;
            PD(LEN) = cases[k].len;
            PD(DIR) = 0;
            PD(TSEL) = 0;
            uint32_t e0 = ISTERR;
            PD(EN) = 1;
            uint32_t c0 = CYC();
            PD(ST) = 1;
            uint32_t s1 = PD(ST);
            while(CYC() - c0 < 1000000u) { }
            uint32_t arrived = 0;
            for(uint32_t i = 0; i < cases[k].len / 4; i++) arrived += dst[i] == pattern(i, cases[k].len, 0);
            printf("X %s err %08lx %08lx st %lu %lu ist %08lx words %lu\n", cases[k].what, (unsigned long)e0, (unsigned long)ISTERR,
                   (unsigned long)s1, (unsigned long)PD(ST), (unsigned long)ISTNRM, (unsigned long)arrived);
            counters(cases[k].what);
            settle();
        }
        PD(APRO) = 0x6702007Fu;
        ISTERR = 0xFFFFFFFFu;
    }
    out_flush();

    /* With the SH-4's DMAC off (DMAOR 0) and on again: does a copy run? */
    {
        uint32_t dmaor = R32(0xFFA00040u);
        R32(0xFFA00040u) = 0;
        uint32_t c0 = start(0, 64, 0x600000u, 1024), s1 = PD(ST);
        while(CYC() - c0 < 200000u) { }
        printf("Z dmaor-off %08lx st %lu %lu ist %08lx err %08lx\n", (unsigned long)R32(0xFFA00040u), (unsigned long)s1,
               (unsigned long)PD(ST), (unsigned long)ISTNRM, (unsigned long)ISTERR);
        counters("dmaor-off");
        PD(EN) = 0;
        settle();
        R32(0xFFA00040u) = dmaor;
        ISTERR = 0xFFFFFFFFu;
        c0 = start(0, 64, 0x600000u, 1024);
        while(CYC() - c0 < 200000u) { }
        printf("Z dmaor-back %08lx st %lu ist %08lx\n", (unsigned long)R32(0xFFA00040u), (unsigned long)PD(ST), (unsigned long)ISTNRM);
        settle();
    }
    out_flush();

    /* An abort halfway through a 32 KB copy each way: SB_PDEN = 0 written, then the cycles
     * until SB_PDST reads 0, the counters, and how many words arrived. */
    for(uint32_t dir = 0; dir < 2; dir++) {
        uint32_t full = first_done(dir, 64, 0x600000u, 32768u, 0);
        prepare(dir, 64, 0x600000u, 32768u);
        uint32_t c0 = start(dir, 64, 0x600000u, 32768u);
        while(CYC() - c0 < full / 2) { }
        PD(EN) = 0;
        uint32_t c1 = CYC(), polls = 0;
        while((PD(ST) & 1) && polls < 50000000u) polls++;
        uint32_t c2 = CYC();
        printf("A %lu at %lu stop %lu polls %lu ist %08lx bad %lu\n", (unsigned long)dir, (unsigned long)(c1 - c0),
               (unsigned long)(c2 - c1), (unsigned long)polls, (unsigned long)ISTNRM, (unsigned long)wrong(dir, 64, 0x600000u, 32768u));
        counters("abort");
        ISTNRM = BIT11;
        settle();
    }

    /* Errors: SB_ISTERR before and after the start, SB_PDST then and a while later. */
    ISTERR = 0xFFFFFFFFu;
    {
        /* An illegal PVR-side address (area 2, where nothing is). */
        prepare(0, 64, 0x600000u, 1024);
        PD(EN) = 0;
        ISTNRM = BIT11;
        PD(APRO) = 0x6702007Fu;
        PD(STAP) = 0x08000000u;   /* area 2: nothing there */
        PD(STAR) = RAM_SRC;
        PD(LEN) = 1024;
        PD(DIR) = 0;
        PD(TSEL) = 0;
        uint32_t e0 = ISTERR;
        PD(EN) = 1;
        PD(ST) = 1;
        uint32_t s1 = PD(ST), e1 = ISTERR, c0 = CYC();
        while(CYC() - c0 < 1000000u) { }
        printf("X illegal err %08lx %08lx st %lu %lu ist %08lx\n", (unsigned long)e0, (unsigned long)e1, (unsigned long)s1,
               (unsigned long)PD(ST), (unsigned long)ISTNRM);
        settle();
        ISTERR = 0xFFFFFFFFu;
    }
    {
        /* SB_PDAPRO's range 0x0C000000-0x0C0FFFFF (top 0x40, bottom 0x40: A26-A20) while the
         * RAM side is at 0x0CC10000. */
        prepare(0, 64, 0x600000u, 1024);
        PD(EN) = 0;
        ISTNRM = BIT11;
        PD(APRO) = 0x67024040u;
        PD(STAP) = pvr_addr(64, 0x600000u);
        PD(STAR) = RAM_SRC;
        PD(LEN) = 1024;
        PD(DIR) = 0;
        PD(TSEL) = 0;
        uint32_t e0 = ISTERR;
        PD(EN) = 1;
        PD(ST) = 1;
        uint32_t s1 = PD(ST), e1 = ISTERR, c0 = CYC();
        while(CYC() - c0 < 1000000u) { }
        printf("X range err %08lx %08lx st %lu %lu ist %08lx bad %lu\n", (unsigned long)e0, (unsigned long)e1,
               (unsigned long)s1, (unsigned long)PD(ST), (unsigned long)ISTNRM, (unsigned long)wrong(0, 64, 0x600000u, 1024));
        settle();
        PD(APRO) = 0x6702007Fu;
        ISTERR = 0xFFFFFFFFu;
    }
    PD(EN) = 0;
    ISTNRM = BIT11;
    irq_restore(old);
    perf_cntr_timer_enable();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
