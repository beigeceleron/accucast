/* frame_replay: a render captured on the emulator (ACCUCAST_FRAME_DUMP: VRAM in the
 * 64-bit layout and the PVR registers at its STARTRENDER), replayed on the console and
 * timed as pvr_timing times its scenes: VRAM is written whole through the 64-bit path,
 * the registers a render reads are set from the capture (the display's and the SPG's
 * stay KOS's 640x480 RGB565), then STARTRENDER is written and the CPU's cycle counter
 * times it to each render-done bit (ISTNRM bits 0-2: video, ISP, TSP), interrupts off:
 *  - REPS times at raster line 40 and REPS at the game's own start line (GAME_LINE),
 *    display on, then the same with the display's framebuffer read off;
 *  - once at every 40th line, display on;
 *  - then with lists left out (their region-array pointers marked empty): "no_tr" (the
 *    translucent and translucent-modifier lists), "no_op" (opaque, opaque-modifier and
 *    punch-through), "none" (all): REPS at GAME_LINE, display on and off;
 *  - then each tile alone (TILES, default 1): the region array made that entry by itself,
 *    then that entry TILE_REPS times over (the tile's steady cost, the stages overlapped),
 *    display off: "T <entry> <x> <y> <reps> <video> <isp> <tsp>". A tile alone gives the
 *    ISP's and the TSP's parts apart (ISP done, TSP done);
 *  - then the frame's first k entries for every k (PREFIX, default 1): the region array
 *    ended after entry k-1, display off: "P <k> <video> <isp> <tsp>". One prefix less the
 *    one before is a tile's cost inside the frame (its caches as the frame leaves them,
 *    its overlap with the tile before).
 * The frame: on the console uploaded beforehand (dc-tool-ip -u: VRAM at 0x0C700000, the
 * registers at 0x0C6FE000; frame_replay.sh), read uncached; in the emulator's build
 * (PRINT) built in (frame.S, FRAME_VRAM and FRAME_REGS). The records go to RAM:
 *  R <name> <display 0/1> <line> <rep> <video> <isp> <tsp>    (cycles; 0: not seen)
 *  D <address> <bytes>, T done  (printed; with PRINT, for the emulator, the records too)
 */
#include <kos.h>
#include <stdio.h>
#include <stdarg.h>

#ifndef GAME_LINE
#define GAME_LINE 521
#endif
#ifndef NAME
#define NAME "frame"
#endif
#define REPS 4
#ifndef TILES
#define TILES 1
#endif
#define TILE_REPS 8
#ifndef PREFIX
#define PREFIX 1
#endif
#define SPG_STATUS (*(volatile uint32_t *)0xA05F810C)
#define FB_R_CTRL (*(volatile uint32_t *)0xA05F8044)
#define ISTNRM (*(volatile uint32_t *)0xA05F6900)
#define DONE_MASK 7u
#define PC1H (*(volatile uint32_t *)0xFF100004)
#define PC1L (*(volatile uint32_t *)0xFF100008)
#define PVR_REG(off) (*(volatile uint32_t *)(0xA05F8000u + (off)))

#ifdef PRINT
extern const uint32_t frame_vram[];
extern const uint32_t frame_regs[];
#else
/* (An ELF with the frame in it, 10 MB, does not load through dcload-ip.) */
#define frame_vram ((const volatile uint32_t *)0xAC700000)
#define frame_regs ((const volatile uint32_t *)0xAC6FE000)
#endif

static char out_mem[192 * 1024];
static int out_len;
static void outf(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int room = (int)sizeof out_mem - out_len;
    int n = vsnprintf(out_mem + out_len, room, fmt, ap);
    va_end(ap);
    if(n > 0) out_len += n < room ? n : room - 1;
}

static uint64_t now(void) {
    uint32_t h, l;
    do { h = PC1H; l = PC1L; } while(h != PC1H);
    return ((uint64_t)(h & 0xFFFF) << 32) | l;
}

static void wait_line(int line) {
    while((int)(SPG_STATUS & 0x3FF) == line) {}
    while((int)(SPG_STATUS & 0x3FF) != line) {}
}

static const char *variant = "";

static uint32_t time_one(int display, int line, int rep);
static int quiet; /* time_one's record left to the caller */
static uint32_t limit = 800000000u; /* the longest a render is waited for */
static uint32_t last_t[3];

static uint32_t time_one(int display, int line, int rep) {
    uint32_t t[3] = {0, 0, 0}, seen = 0;
    int old = irq_disable();
    uint32_t fb = FB_R_CTRL;
    if(!display) FB_R_CTRL = fb & ~1u;
    ISTNRM = DONE_MASK;
    wait_line(line);
    uint64_t t0 = now();
    PVR_REG(0x014) = 0xFFFFFFFFu; /* STARTRENDER */
    for(;;) {
        uint32_t v = ISTNRM & DONE_MASK;
        uint32_t c = (uint32_t)(now() - t0);
        for(int b = 0; b < 3; b++)
            if((v & (1u << b)) && !(seen & (1u << b))) { t[b] = c; seen |= 1u << b; }
        if(seen == DONE_MASK || (t[2] && c > t[2] + 2000000u) || c > limit) break;
    }
    ISTNRM = DONE_MASK;
    FB_R_CTRL = fb;
    irq_restore(old);
    for(int b = 0; b < 3; b++) last_t[b] = t[b];
    if(!quiet)
        outf("R %s%s %d %d %d %lu %lu %lu\n", NAME, variant, display, line, rep, (unsigned long)t[0], (unsigned long)t[1], (unsigned long)t[2]);
    return t[2];
}

/* The registers a render reads (pvr_regs.rs names): PARAM_BASE, REGION_BASE,
 * SPAN_SORT_CFG, FB_W_CTRL, FB_W_LINESTRIDE, FB_W_SOF1/2, FB_X/Y_CLIP, FPU_SHAD_SCALE,
 * FPU_CULL_VAL, FPU_PARAM_CFG, HALF_OFFSET, FPU_PERP_VAL, ISP_BACKGND_D/T, ISP_FEED_CFG,
 * FOG_COL_RAM/VERT, FOG_DENSITY, FOG_CLAMP_MAX/MIN, TEXT_CONTROL, PAL_RAM_CTRL,
 * PT_ALPHA_REF; and the fog table and the palette. */
static const uint16_t render_regs[] = {
    0x020, 0x02C, 0x030, 0x048, 0x04C, 0x060, 0x064, 0x068, 0x06C, 0x074, 0x078, 0x07C,
    0x080, 0x084, 0x088, 0x08C, 0x098, 0x0B0, 0x0B4, 0x0B8, 0x0BC, 0x0C0, 0x0E4, 0x108, 0x11C};

/* The region array on the 32-bit path (REGION_BASE), its entries 5 words (6 with the
 * punch-through list: FPU_PARAM_CFG bit 21), the last with bit 31 of its control word. */
#define MAX_REGIONS 4096
static uint32_t saved[MAX_REGIONS][6];
static int regions, words;

static volatile uint32_t *region(int i) {
    return (volatile uint32_t *)(0xA5000000u + (frame_regs[0x02C / 4] & 0x7FFFFCu) + 4u * words * i);
}

/* Lists `mask` (bit k: word k of an entry, 1 opaque .. 5 punch-through) marked empty. */
static void leave_out(uint32_t mask) {
    for(int i = 0; i < regions; i++)
        for(int k = 1; k < words; k++)
            region(i)[k] = (mask >> k & 1) ? (saved[i][k] | 0x80000000u) : saved[i][k];
}

/* Entry `e` alone in the region array, `n` times over (the last marked last). */
static void only(int e, int n) {
    for(int i = 0; i < n; i++)
        for(int k = 0; k < words; k++) {
            uint32_t w = saved[e][k];
            if(k == 0) w = (w & ~0x80000000u) | (i == n - 1 ? 0x80000000u : 0);
            region(i)[k] = w;
        }
}

static void restore(void) {
    for(int i = 0; i < regions; i++)
        for(int k = 0; k < words; k++) region(i)[k] = saved[i][k];
}

static void timed_tiles(void) {
    quiet = 1;
#ifdef PROGRESS
    printf("tiles\n");
    fflush(stdout);
#endif
    for(int e = 0; e < regions; e++) {
        uint32_t c = saved[e][0];
#ifdef PROGRESS
        if(e % 10 == 0) {
            printf("t %d\n", e);
            fflush(stdout);
        }
#endif
        for(int n = 1; n <= TILE_REPS; n += TILE_REPS - 1) {
            only(e, n);
            time_one(0, GAME_LINE, 0);
            outf("T %d %lu %lu %d %lu %lu %lu\n", e, (unsigned long)(c >> 2 & 0x3F), (unsigned long)(c >> 8 & 0x3F), n,
                 (unsigned long)last_t[0], (unsigned long)last_t[1], (unsigned long)last_t[2]);
        }
    }
    restore();
    quiet = 0;
}

static void timed_prefixes(void) {
    quiet = 1;
    /* (A prefix that never finishes is recorded with its done bits 0: 0.1 s is more than
     * any whole frame takes.) */
    limit = 20000000u;
    for(int k = 1; k <= regions; k++) {
        /* Entry k-1 the last; the one before as it was. */
        if(k > 1) region(k - 2)[0] = saved[k - 2][0] & ~0x80000000u;
        region(k - 1)[0] = saved[k - 1][0] | 0x80000000u;
#ifdef PROGRESS
        printf("p %d\n", k);
        fflush(stdout);
#endif
        time_one(0, GAME_LINE, 0);
        outf("P %d %lu %lu %lu\n", k, (unsigned long)last_t[0], (unsigned long)last_t[1], (unsigned long)last_t[2]);
    }
    restore();
    limit = 800000000u;
    quiet = 0;
}

static void timed_variant(const char *name, uint32_t mask) {
    leave_out(mask);
    variant = name;
    for(int d = 1; d >= 0; d--)
        for(int r = 0; r < REPS; r++) time_one(d, GAME_LINE, r);
}

int main(void) {
    dbglog_set_level(DBG_DEAD);
    vid_set_mode(DM_640x480, PM_RGB565);
    int old = irq_disable();
    volatile uint32_t *v = (volatile uint32_t *)0xA4000000;
    for(int i = 0; i < 8 * 1024 * 1024 / 4; i++) v[i] = frame_vram[i];
    for(unsigned i = 0; i < sizeof render_regs / sizeof *render_regs; i++)
        PVR_REG(render_regs[i]) = frame_regs[render_regs[i] / 4];
    for(int o = 0x200; o < 0x400; o += 4) PVR_REG(o) = frame_regs[o / 4];
    for(int o = 0x1000; o < 0x2000; o += 4) PVR_REG(o) = frame_regs[o / 4];
    irq_restore(old);
    outf("S %s FB_W_CTRL %08lx ISP_FEED_CFG %08lx FB_R_CTRL %08lx\n", NAME, (unsigned long)frame_regs[0x048 / 4],
         (unsigned long)frame_regs[0x098 / 4], (unsigned long)FB_R_CTRL);
    for(int d = 1; d >= 0; d--)
        for(int l = 0; l < 2; l++)
            for(int r = 0; r < REPS; r++) time_one(d, l ? GAME_LINE : 40, r);
    for(int l = 0; l < 525; l += 40) time_one(1, l, 0);
    words = (frame_regs[0x07C / 4] >> 21 & 1) ? 6 : 5;
    for(regions = 0; regions < MAX_REGIONS; regions++) {
        for(int k = 0; k < words; k++) saved[regions][k] = region(regions)[k];
        if(saved[regions][0] & 0x80000000u) { regions++; break; }
    }
    outf("S %s %d regions of %d words\n", NAME, regions, words);
    timed_variant("_no_tr", 1u << 3 | 1u << 4);
    timed_variant("_no_op", 1u << 1 | 1u << 2 | 1u << 5);
    timed_variant("_none", 0x3Eu);
    leave_out(0);
    if(TILES && regions <= MAX_REGIONS) timed_tiles();
    if(PREFIX && regions <= MAX_REGIONS) timed_prefixes();
#ifdef PRINT
    fwrite(out_mem, 1, out_len, stdout);
#endif
    dcache_wback_range((uintptr_t)out_mem, sizeof out_mem);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)out_mem & 0x1FFFFFFF) | 0x80000000), out_len);
    printf("T done\n");
    fflush(stdout);
    return 0;
}
