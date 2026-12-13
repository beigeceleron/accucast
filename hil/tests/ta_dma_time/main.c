/* ta_dma_time: how long DMA and the Tile Accelerator take on the console, and what they
 * cost the CPU while they run. Every time is CPU cycles from performance counter 1,
 * interrupts off, each case three times:
 *
 *   DT <case> <args> <event>=<c1>,<c2>,<c3> ...
 *
 * The clock starts at the write that starts the work. A poll loop then reads ISTNRM
 * (or CHCR) and the counter; an event's time is the first poll that saw it.
 *
 *   ch2_tex n=<bytes>             CH2-DMA from RAM into texture memory (64-bit path):
 *                                 d = ISTNRM bit 19 (CH2-DMA end)
 *   ch2_ta <shape> k=<polys>      CH2-DMA of a whole opaque list into the TA FIFO: k strips
 *                                 of one shape after one header, then end of list:
 *                                 d = bit 19, l = bit 7 (opaque list end)
 *   sq_ta <shape> k=<polys>       the same list by store queues: s = the stores and PREFs
 *                                 alone, l = bit 7 (counted from the first store)
 *   sq_tex n=<bytes>              store queues into texture memory: s
 *   dmac n=<bytes> <cs|burst>     DMAC channel 1, RAM to RAM, 32-byte units, auto request,
 *                                 cycle steal or burst: e = CHCR1.TE
 *   cont <load> <dma>             a CPU loop alone (a) and started at once behind a DMA (b);
 *                                 load: unc (uncached RAM reads), miss (cached reads that
 *                                 miss), alu (no memory), vram (uncached texture reads);
 *                                 dma: ch2 (64 KB to texture memory), cs, burst (64 KB
 *                                 RAM to RAM); w = the DMA's own end, polled after the loop
 *
 * shape: tiny (inside one tile), row (one tile high, the screen wide), full (the whole
 * screen, a quad). The lists are never rendered.
 *
 * The TA cases (ch2_ta, sq_ta, eol) start as SPG_STATUS turns to line 100 (since
 * 2026-12-13: before, wherever the frame was, and the display's fetches fell differently).
 *
 *   make -C hil/tests/ta_dma_time
 *   hil/tools/spg_fetch.sh hil/tests/ta_dma_time/ta_dma_time.elf log.txt out.txt
 *   grep -a '^DT ' out.txt > hil/hw/ta_dma_time.txt
 *
 * ta_dma_time_emu.elf (make emu) prints the lines instead, for the emulator.
 */
#include <kos.h>
#include <dc/pvr.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define PMCTR1L R32(0xFF100008u)
#define PMCR1 (*(volatile uint16_t *)0xFF000084u)
#define DMAC_REG(ch, off) R32(0xFFA00000u + (ch) * 0x10u + (off))
#define SAR(ch) DMAC_REG(ch, 0x0)
#define DAR(ch) DMAC_REG(ch, 0x4)
#define TCR(ch) DMAC_REG(ch, 0x8)
#define CHCR(ch) DMAC_REG(ch, 0xC)
#define DMAOR R32(0xFFA00040u)
#define QACR0 R32(0xFF000038u)
#define QACR1 R32(0xFF00003Cu)
#define C2DSTAT R32(0xA05F6800u)
#define C2DLEN R32(0xA05F6804u)
#define C2DST R32(0xA05F6808u)
#define ISTNRM R32(0xA05F6900u)
#define ISTERR R32(0xA05F6908u)
#define TA_LIST_INIT R32(0xA05F8144u)
#define TA_GLOB_TILE_CLIP R32(0xA05F813Cu)
#define TE 2u

#define END_CH2 (1u << 19)
#define END_OP (1u << 7)

static char logbuf[64 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* RAM 12 MB in (clear of KOS): the DMA source, a RAM destination, the TA stream, the
 * loops' data. Written through P2, so the operand cache holds none of it. */
#define SRC 0xACC00000u
#define DST 0xACD00000u
#define LIST 0xACE00000u
#define LOAD 0x8CF00000u /* cached view of the loops' data */
#define PHYS(a) ((a) & 0x1FFFFFFFu)
#define TEX 0x11700000u  /* texture memory, 64-bit path, 7 MB in */
#define TEXP2 0xA4700000u

#define REPS 3
#define LIMIT 200000u /* polls: about 10 ms */

/* ---------------------------------------------------------------- the TA stream */

static uint32_t list_len;

static void put(uint32_t *w, uint32_t at) {
    for(int i = 0; i < 8; i++)
        R32(LIST + at + 4 * i) = w[i];
}

static void vert(uint32_t at, int last, float x, float y) {
    union { float f; uint32_t u; } X = {x}, Y = {y}, Z = {1.0f};
    uint32_t w[8] = {last ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, X.u, Y.u, Z.u, 0, 0, 0xFF808080u, 0};
    put(w, at);
}

/* One opaque header, k strips of the shape, end of list. */
static void build_list(const char *shape, int k) {
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_col(&c, PVR_LIST_OP_POLY);
    pvr_poly_compile(&h, &c);
    uint32_t at = 0;
    put((uint32_t *)&h, at);
    at += 32;
    for(int i = 0; i < k; i++) {
        float x0, y0, x1, y1;
        if(shape[0] == 't') { x0 = 40 + (i % 8); y0 = 40; x1 = x0 + 16; y1 = 56; }
        else if(shape[0] == 'r') { x0 = 0; y0 = 32 * (i % 15) + 4; x1 = 640; y1 = y0 + 24; }
        else { x0 = 0; y0 = 0; x1 = 640; y1 = 480; }
        vert(at, 0, x0, y1); at += 32;
        vert(at, 0, x0, y0); at += 32;
        vert(at, 0, x1, y1); at += 32;
        vert(at, 1, x1, y0); at += 32;
    }
    uint32_t eol[8] = {0};
    put(eol, at);
    list_len = at + 32;
}

/* Every TA case (not the texture memory ones) starts as SPG_STATUS turns to line 100,
 * inside the picture's lines (VGA 40-519), so that the display's fetches, which hold the
 * TA's strips (ta_strip_phase), meet it at the same place on the console and in the
 * emulator. */
#define SPG_STATUS_AT R32(0xA05F810Cu)
static void at_line(void) {
    while((SPG_STATUS_AT & 0x3FF) == 100) {}
    while((SPG_STATUS_AT & 0x3FF) != 100) {}
}

static void ta_init(void) {
    at_line();
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = END_OP | END_CH2;
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
}

/* ---------------------------------------------------------------- DMA starts */

static void ch2_setup(uint32_t src, uint32_t n) {
    /* TE clears only when 0 is written after a read saw it (dma_suite). */
    (void)CHCR(2);
    CHCR(2) = 0;
    SAR(2) = PHYS(src);
    DAR(2) = 0;
    TCR(2) = n / 32;
    CHCR(2) = 1u << 12 | 2u << 8 | 1u << 7 | 4u << 4 | 1u;
}

static void dmac_setup(uint32_t n) {
    CHCR(1) = 0;
    (void)CHCR(1);
    CHCR(1) = 0;
    SAR(1) = PHYS(SRC);
    DAR(1) = PHYS(DST);
    TCR(1) = n / 32;
}
#define DMAC_GO(burst) (CHCR(1) = 1u << 14 | 1u << 12 | 4u << 8 | ((burst) ? 1u << 7 : 0) | 4u << 4 | 1u)

/* Poll ISTNRM for up to two bits: the cycles to the first poll that saw each. */
static void poll2(uint32_t t0, uint32_t b1, uint32_t *t1, uint32_t b2, uint32_t *t2) {
    *t1 = *t2 = 0;
    for(uint32_t i = 0; i < LIMIT; i++) {
        uint32_t s = ISTNRM, t = PMCTR1L - t0;
        if(!*t1 && (s & b1)) *t1 = t;
        if(b2 && !*t2 && (s & b2)) *t2 = t;
        if(*t1 && (!b2 || *t2)) return;
    }
}

static uint32_t poll_te(uint32_t t0, int ch) {
    for(uint32_t i = 0; i < LIMIT; i++)
        if(CHCR(ch) & TE) return PMCTR1L - t0;
    return 0;
}

/* ---------------------------------------------------------------- cases */

static void ch2_tex(uint32_t n) {
    uint32_t d[REPS], x;
    for(int r = 0; r < REPS; r++) {
        ISTNRM = END_CH2;
        ch2_setup(SRC, n);
        C2DSTAT = TEX;
        C2DLEN = n;
        uint32_t t0 = PMCTR1L;
        C2DST = 1;
        poll2(t0, END_CH2, &d[r], 0, &x);
        ISTNRM = END_CH2;
    }
    LOG("DT ch2_tex n=%lu d=%lu,%lu,%lu\n", n, d[0], d[1], d[2]);
}

static void ch2_ta(const char *shape, int k) {
    uint32_t d[REPS], l[REPS];
    build_list(shape, k);
    for(int r = 0; r < REPS; r++) {
        ta_init();
        ch2_setup(LIST, list_len);
        C2DSTAT = 0x10000000u;
        C2DLEN = list_len;
        uint32_t t0 = PMCTR1L;
        C2DST = 1;
        poll2(t0, END_CH2, &d[r], END_OP, &l[r]);
        ISTNRM = END_CH2 | END_OP;
    }
    LOG("DT ch2_ta %s k=%d n=%lu d=%lu,%lu,%lu l=%lu,%lu,%lu err=%08lx\n", shape, k, list_len, d[0], d[1], d[2],
        l[0], l[1], l[2], ISTERR);
}

/* Store queues to `dst` (an area-4 address): n bytes from `src`, eight stores and a PREF
 * a line, as a program sends a list. Returns the cycles the loop took. */
static uint32_t __attribute__((noinline)) sq_send(uint32_t dst, uint32_t src, uint32_t n, uint32_t *t0) {
    QACR0 = ((dst >> 26) & 7) << 2;
    QACR1 = ((dst >> 26) & 7) << 2;
    volatile uint32_t *q = (volatile uint32_t *)(0xE0000000u | (dst & 0x03FFFFE0u));
    const uint32_t *s = (const uint32_t *)src;
    *t0 = PMCTR1L;
    for(uint32_t i = 0; i < n; i += 32) {
        q[0] = s[0]; q[1] = s[1]; q[2] = s[2]; q[3] = s[3];
        q[4] = s[4]; q[5] = s[5]; q[6] = s[6]; q[7] = s[7];
        __asm__ volatile("pref @%0" : : "r"(q) : "memory");
        q += 8;
        s += 8;
    }
    return PMCTR1L - *t0;
}

static void sq_ta(const char *shape, int k) {
    uint32_t s[REPS], l[REPS], x;
    build_list(shape, k);
    /* The stream from the cache, as a program has it: read once to load it. */
    uint32_t src = LIST - 0x20000000u;
    for(int r = 0; r < REPS; r++) {
        /* Lines an earlier case loaded hold an earlier list: drop them, then load. */
        for(uint32_t i = 0; i < list_len; i += 32) __asm__ volatile("ocbi @%0" : : "r"(src + i) : "memory");
        for(uint32_t i = 0; i < list_len; i += 4) (void)R32(src + i);
        ta_init();
        uint32_t t0;
        s[r] = sq_send(0x10000000u, src, list_len, &t0);
        poll2(t0, END_OP, &l[r], 0, &x);
        ISTNRM = END_OP;
    }
    LOG("DT sq_ta %s k=%d n=%lu s=%lu,%lu,%lu l=%lu,%lu,%lu err=%08lx\n", shape, k, list_len, s[0], s[1], s[2],
        l[0], l[1], l[2], ISTERR);
}

/* An empty list (end of list alone) by CH2-DMA, with the TA's tile area w x h tiles,
 * sent at once after the list init or `wait` cycles after it (busy loop). */
static void eol(int w, int h, uint32_t wait) {
    uint32_t d[REPS], l[REPS];
    uint32_t clip = TA_GLOB_TILE_CLIP;
    uint32_t z[8] = {0};
    put(z, 0);
    for(int r = 0; r < REPS; r++) {
        TA_GLOB_TILE_CLIP = (uint32_t)(h - 1) << 16 | (uint32_t)(w - 1);
        ta_init();
        uint32_t t = PMCTR1L;
        while(PMCTR1L - t < wait)
            ;
        ch2_setup(LIST, 32);
        C2DSTAT = 0x10000000u;
        C2DLEN = 32;
        uint32_t t0 = PMCTR1L;
        C2DST = 1;
        poll2(t0, END_CH2, &d[r], END_OP, &l[r]);
        ISTNRM = END_CH2 | END_OP;
    }
    TA_GLOB_TILE_CLIP = clip;
    LOG("DT eol tiles=%dx%d wait=%lu d=%lu,%lu,%lu l=%lu,%lu,%lu err=%08lx\n", w, h, wait, d[0], d[1], d[2], l[0], l[1],
        l[2], ISTERR);
}

static void sq_tex(uint32_t n) {
    uint32_t s[REPS];
    uint32_t src = SRC - 0x20000000u;
    for(int r = 0; r < REPS; r++) {
        for(uint32_t i = 0; i < n; i += 4) (void)R32(src + i);
        uint32_t t0;
        s[r] = sq_send(TEX, src, n, &t0);
        for(volatile int i = 0; i < 2000; i++)
            ;
    }
    LOG("DT sq_tex n=%lu s=%lu,%lu,%lu\n", n, s[0], s[1], s[2]);
}

static void dmac(uint32_t n, int burst) {
    uint32_t e[REPS];
    for(int r = 0; r < REPS; r++) {
        dmac_setup(n);
        uint32_t t0 = PMCTR1L;
        DMAC_GO(burst);
        e[r] = poll_te(t0, 1);
        (void)CHCR(1);
        CHCR(1) = 0;
    }
    LOG("DT dmac n=%lu %s e=%lu,%lu,%lu\n", n, burst ? "burst" : "cs", e[0], e[1], e[2]);
}

/* The CPU's loops: 128 accesses each. */
static uint32_t __attribute__((noinline)) loop_unc(uint32_t a) {
    uint32_t v = 0;
    for(int i = 0; i < 128; i++) v += R32(a + 4 * (i & 63));
    return v;
}
static uint32_t __attribute__((noinline)) loop_miss(uint32_t a) {
    uint32_t v = 0;
    for(int i = 0; i < 128; i++) v += *(volatile uint32_t *)(a + 32 * i);
    return v;
}
static uint32_t __attribute__((noinline)) loop_alu(uint32_t a) {
    uint32_t v = a;
    for(int i = 0; i < 128; i++) v = v * 3 + i;
    return v;
}

static volatile uint32_t sink;

static void cont(const char *load, const char *dma) {
    uint32_t a[REPS], b[REPS], w[REPS];
    uint32_t (*f)(uint32_t) = load[0] == 'a' ? loop_alu : load[0] == 'm' ? loop_miss : loop_unc;
    uint32_t arg = load[0] == 'v' ? TEXP2 + 0x10000u : load[0] == 'm' ? LOAD : LOAD + 0x20000000u;
    for(int r = 0; r < REPS; r++) {
        for(int pass = 0; pass < 2; pass++) {
            if(load[0] == 'm')
                for(uint32_t i = 0; i < 128 * 32; i += 32) __asm__ volatile("ocbp @%0" : : "r"(LOAD + i) : "memory");
            if(dma[0] == 'c' && dma[1] == 'h') {
                ISTNRM = END_CH2;
                ch2_setup(SRC, 0x10000);
                C2DSTAT = TEX;
                C2DLEN = 0x10000;
            } else
                dmac_setup(0x10000);
            uint32_t t0 = PMCTR1L;
            if(pass) {
                if(dma[0] == 'c' && dma[1] == 'h') C2DST = 1;
                else DMAC_GO(dma[0] == 'b');
            }
            sink = f(arg);
            uint32_t t1 = PMCTR1L;
            if(pass) {
                b[r] = t1 - t0;
                if(dma[0] == 'c' && dma[1] == 'h') {
                    uint32_t x;
                    poll2(t0, END_CH2, &w[r], 0, &x);
                    ISTNRM = END_CH2;
                } else {
                    w[r] = poll_te(t0, 1);
                    (void)CHCR(1);
                    CHCR(1) = 0;
                }
            } else
                a[r] = t1 - t0;
        }
    }
    LOG("DT cont %s %s a=%lu,%lu,%lu b=%lu,%lu,%lu w=%lu,%lu,%lu\n", load, dma, a[0], a[1], a[2], b[0], b[1], b[2],
        w[0], w[1], w[2]);
}

int main(void) {
    pvr_init_defaults();
    /* One scene through KOS, so that the TA's registers and buffers are set. */
    pvr_wait_ready();
    pvr_scene_begin();
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_list_finish();
    pvr_scene_finish();
    pvr_wait_ready();
    pvr_wait_render_done();
    for(int i = 0; i < 3; i++) vid_waitvbl();

    for(uint32_t i = 0; i < 0x10000; i += 4) {
        R32(SRC + i) = 0x5A000000u ^ (i * 0x00010203u);
        R32(DST + i) = 0;
    }
    for(uint32_t i = 0; i < 0x10000; i += 4) R32(LOAD + 0x20000000u + i) = i;

    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    uint32_t chcr2 = CHCR(2);
    printf("T at ch2\n");
    static const uint32_t NS[] = {32, 64, 128, 256, 512, 1024, 4096, 16384, 65536};
    for(unsigned i = 0; i < sizeof NS / sizeof *NS; i++) ch2_tex(NS[i]);
    static const char *SH[] = {"tiny", "row", "full"};
    static const int KS[] = {1, 4, 16, 64};
    for(int s = 0; s < 3; s++)
        for(int k = 0; k < 4; k++) ch2_ta(SH[s], KS[k]);
    printf("T at eol\n");
    printf("T clip=%08lx\n", TA_GLOB_TILE_CLIP);
    eol(20, 15, 0);
    eol(20, 15, 20000);
    eol(10, 15, 0);
    eol(20, 8, 0);
    eol(10, 8, 0);
    eol(1, 1, 0);
    eol(1, 1, 20000);
    eol(32, 15, 0);
    eol(20, 15, 0);
    printf("T at sq\n");
    for(int s = 0; s < 3; s++)
        for(int k = 0; k < 4; k++) sq_ta(SH[s], KS[k]);
    for(unsigned i = 0; i < sizeof NS / sizeof *NS; i++) sq_tex(NS[i]);
    printf("T at dmac\n");
    for(int burst = 0; burst < 2; burst++)
        for(unsigned i = 0; i < sizeof NS / sizeof *NS; i++) dmac(NS[i], burst);
    printf("T at cont\n");
    static const char *LD[] = {"alu", "unc", "miss", "vram"};
    static const char *DM[] = {"ch2", "cs", "burst"};
    for(int d = 0; d < 3; d++)
        for(int l = 0; l < 4; l++) cont(LD[l], DM[d]);
    CHCR(2) = chcr2;
    ISTNRM = 0xFFFFFFFFu & ~(1u << 30 | 1u << 31);
    ISTERR = 0xFFFFFFFFu;
    irq_restore(old);

    /* Large outputs stall dcload's console (hil/tools/spg_fetch.sh): the lines stay in
     * RAM for dc-tool-ip -d to fetch. */
#ifdef PRINT_LINES
    /* ta_dma_time_emu.elf, for the emulator: the lines on the console output. */
    for(char *p = logbuf, *e; (e = strchr(p, '\n')); p = e + 1) {
        *e = 0;
        printf("%s\n", p);
    }
#else
    dcache_wback_range((uintptr_t)logbuf, sizeof logbuf);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)logbuf & 0x1FFFFFFF) | 0x80000000), logn);
#endif
    printf("T done\n");
    return 0;
}
