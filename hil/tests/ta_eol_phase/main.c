/* ta_eol_phase: what an End Of List costs across the frame. ta_dma_time found an empty
 * list's End Of List (1x1 tiles, CH2-DMA) 184 cycles from line 100 against ~150 where the
 * earlier captures fell; ta_strip_phase found one after a header by store queue 105
 * cycles after the stores everywhere on line 100's line, bursts or not. This starts each
 * case as SPG_STATUS turns to line L, for L over the whole frame, by both paths, with and
 * without a header, to tell a cost of the picture's lines from one of the path:
 *
 *   EP <case> L=<line> a=<line turn to start> d=<CH2-DMA end> s=<stores> l=<list end>
 *      e=<line at the end>
 *
 * Times are CPU cycles (performance counter 1) from the write that starts the DMA, or
 * from the first store (a: from the poll that saw line L to it); d is 0 for stores and s
 * for DMA. Then within a line, from line
 * 100, the case sent `w` cycles after SPG_STATUS turns to it (w by 40 over two lines):
 *
 *   EO <case> w=<w> d=<..> s=<..> l=<..>
 *
 * case: <what> <path> <tiles> [off]
 *   what:  eol (the End Of List alone after the list init), hdr (an opaque header, then
 *          the End Of List)
 *   path:  dma (CH2-DMA from RAM), sq (store queues from the operand cache)
 *   tiles: the tile area (TA_GLOB_TILE_CLIP), 1x1 or 20x15
 *   off:   the display not reading the framebuffer (FB_R_CTRL bit 0 clear)
 *
 * A line `SV <SPG_LOAD> <VO_STARTY> <FB_R_SIZE> <FB_R_CTRL> <SPG_VBLANK>` first.
 *
 *   make -C hil/tests/ta_eol_phase
 *   hil/tools/spg_fetch.sh hil/tests/ta_eol_phase/ta_eol_phase.elf log.txt out.txt
 *   grep -a '^E[PO] \|^SV ' out.txt > hil/hw/ta_eol_phase.txt
 *
 * ta_eol_phase_emu.elf (make emu) prints the lines instead, for the emulator.
 */
#include <kos.h>
#include <dc/pvr.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define PMCTR1L R32(0xFF100008u)
#define PMCR1 (*(volatile uint16_t *)0xFF000084u)
#define QACR0 R32(0xFF000038u)
#define QACR1 R32(0xFF00003Cu)
#define DMAC_REG(ch, off) R32(0xFFA00000u + (ch) * 0x10u + (off))
#define SAR(ch) DMAC_REG(ch, 0x0)
#define DAR(ch) DMAC_REG(ch, 0x4)
#define TCR(ch) DMAC_REG(ch, 0x8)
#define CHCR(ch) DMAC_REG(ch, 0xC)
#define C2DSTAT R32(0xA05F6800u)
#define C2DLEN R32(0xA05F6804u)
#define C2DST R32(0xA05F6808u)
#define ISTNRM R32(0xA05F6900u)
#define ISTERR R32(0xA05F6908u)
#define FB_R_CTRL R32(0xA05F8044u)
#define FB_R_SIZE R32(0xA05F805Cu)
#define TA_LIST_INIT R32(0xA05F8144u)
#define SPG_LOAD R32(0xA05F80D8u)
#define SPG_VBLANK R32(0xA05F80CCu)
#define VO_STARTY R32(0xA05F80F0u)
#define SPG_STATUS R32(0xA05F810Cu)
#define TA_GLOB_TILE_CLIP R32(0xA05F813Cu)

#define END_CH2 (1u << 19)
#define END_OP (1u << 7)
#define LISTBITS (1u << 7 | 1u << 8 | 1u << 9 | 1u << 10 | 1u << 21)

static char logbuf[256 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM (the operand cache holds none of it). */
#define LIST 0xACE00000u
#define PHYS(a) ((a) & 0x1FFFFFFFu)
#define LIMIT 200000u /* polls: about 10 ms */
#define STEP 3

static uint32_t at;

static void put(const uint32_t *w) {
    for(int i = 0; i < 8; i++)
        R32(LIST + at + 4 * i) = w[i];
    at += 32;
}

static void build(int hdr) {
    at = 0;
    if(hdr) {
        pvr_poly_cxt_t c;
        pvr_poly_hdr_t h;
        pvr_poly_cxt_col(&c, PVR_LIST_OP_POLY);
        pvr_poly_compile(&h, &c);
        put((const uint32_t *)&h);
    }
    static const uint32_t z[8] = {0};
    put(z);
}

/* ---------------------------------------------------------------- sending, timing */

static uint32_t __attribute__((noinline)) sq_send(uint32_t src, uint32_t n, uint32_t *t0) {
    QACR0 = 4u << 2;
    QACR1 = 4u << 2;
    volatile uint32_t *q = (volatile uint32_t *)0xE0000000u;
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

static void ch2_setup(uint32_t n) {
    /* TE clears only when 0 is written after a read saw it (dma_suite). */
    (void)CHCR(2);
    CHCR(2) = 0;
    SAR(2) = PHYS(LIST);
    DAR(2) = 0;
    TCR(2) = n / 32;
    CHCR(2) = 1u << 12 | 2u << 8 | 1u << 7 | 4u << 4 | 1u;
}

static uint32_t lines;

static uint32_t line(void) { return SPG_STATUS & 0x3FF; }

/* One send of the stream (`at` bytes) by `dma` or store queue, as SPG_STATUS turns to
 * line `L` and `w` cycles more (L = ~0u: at once); the times. */
static void once(int dma, uint32_t L, uint32_t w, uint32_t *a, uint32_t *d, uint32_t *s, uint32_t *l, uint32_t *e) {
    uint32_t n = at, src = LIST - 0x20000000u;
    if(!dma) {
        /* The stream from the cache, as a program has it: read once to load it. */
        for(uint32_t i = 0; i < n; i += 32) __asm__ volatile("ocbi @%0" : : "r"(src + i) : "memory");
        for(uint32_t i = 0; i < n; i += 4) (void)R32(src + i);
    }
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = LISTBITS | END_CH2;
    uint32_t tl = PMCTR1L;
    if(L != ~0u) {
        while(line() == L) {}
        while(line() != L) {}
        tl = PMCTR1L;
        while(PMCTR1L - tl < w) {}
    }
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
    uint32_t t0;
    *d = *s = *l = 0;
    if(dma) {
        ch2_setup(n);
        C2DSTAT = 0x10000000u;
        C2DLEN = n;
        t0 = PMCTR1L;
        C2DST = 1;
    } else {
        *s = sq_send(src, n, &t0);
    }
    for(uint32_t i = 0; i < LIMIT; i++) {
        uint32_t v = ISTNRM, t = PMCTR1L - t0;
        if(dma && !*d && (v & END_CH2)) *d = t;
        if(!*l && (v & END_OP)) *l = t;
        if(*l && (!dma || *d)) break;
    }
    *a = t0 - tl;
    *e = line();
    ISTNRM = LISTBITS | END_CH2;
}

/* ---------------------------------------------------------------- cases */

static char nm[64];

static void name(int hdr, int dma, int big, int off) {
    snprintf(nm, sizeof nm, "%s %s %s%s", hdr ? "hdr" : "eol", dma ? "dma" : "sq", big ? "20x15" : "1x1",
             off ? " off" : "");
}

static void tiles(int big) {
    TA_GLOB_TILE_CLIP = big ? (14u << 16 | 19u) : 0;
}

static void sweep(int hdr, int dma, int big, int off) {
    uint32_t fb = FB_R_CTRL, a, d, s, l, e;
    build(hdr);
    tiles(big);
    name(hdr, dma, big, off);
    if(off) FB_R_CTRL = fb & ~1u;
    once(dma, ~0u, 0, &a, &d, &s, &l, &e);
    for(int pass = 0; pass < 2; pass++)
        for(uint32_t L = 0; L < lines; L += STEP) {
            once(dma, L, 0, &a, &d, &s, &l, &e);
            LOG("EP %s L=%lu a=%lu d=%lu s=%lu l=%lu e=%lu\n", nm, L, a, d, s, l, e);
        }
    if(off) FB_R_CTRL = fb;
}

static void offsets(int hdr, int dma, int big) {
    uint32_t a, d, s, l, e;
    build(hdr);
    tiles(big);
    name(hdr, dma, big, 0);
    for(uint32_t w = 0; w < 12800; w += 40) {
        once(dma, 100, w, &a, &d, &s, &l, &e);
        LOG("EO %s w=%lu d=%lu s=%lu l=%lu\n", nm, w, d, s, l);
    }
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

    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    uint32_t chcr2 = CHCR(2), clip = TA_GLOB_TILE_CLIP;
    lines = (SPG_LOAD >> 16 & 0x3FF) + 1;
    LOG("SV %08lx %08lx %08lx %08lx %08lx\n", SPG_LOAD, VO_STARTY, FB_R_SIZE, FB_R_CTRL, SPG_VBLANK);
    printf("T at sweeps\n");
    for(int dma = 1; dma >= 0; dma--)
        for(int hdr = 0; hdr < 2; hdr++)
            for(int big = 0; big < 2; big++) sweep(hdr, dma, big, 0);
    sweep(0, 1, 0, 1);
    sweep(1, 0, 0, 1);
    printf("T at offsets\n");
    offsets(0, 1, 0);
    offsets(1, 1, 0);
    offsets(0, 0, 0);
    TA_GLOB_TILE_CLIP = clip;
    CHCR(2) = chcr2;
    ISTNRM = 0xFFFFFFFFu & ~(1u << 30 | 1u << 31);
    ISTERR = 0xFFFFFFFFu;
    irq_restore(old);

#ifdef PRINT_LINES
    for(char *p = logbuf, *e; (e = strchr(p, '\n')); p = e + 1) {
        *e = 0;
        printf("%s\n", p);
    }
#else
    /* Large outputs stall dcload's console (hil/tools/spg_fetch.sh): the lines stay in
     * RAM for dc-tool-ip -d to fetch. */
    dcache_wback_range((uintptr_t)logbuf, sizeof logbuf);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)logbuf & 0x1FFFFFFF) | 0x80000000), logn);
#endif
    printf("T done\n");
    return 0;
}
