/* ta_array_hold: how much the display's fetches hold small array objects (single
 * triangles, sprites, modifier volume triangles) by their size. ta_small_phase found 64
 * sprites in half a tile row 8% slower with the display on, modifier volume triangles in
 * the same tiles 2%, in a whole row 8% and 5%, and objects in a tile column 13% and 11%:
 * not what holding each object's start alone gives. This sends 64 objects each in the
 * same n tiles (n = 1-20 along tile row 7, or 4-15 down tile column 3), started at every
 * 12th line of the frame (twice), and at four lines with the display off:
 *
 *   AH <type> <shape> n=<n> L=<line> s=<stores> l=<list end>
 *   AH <type> <shape> n=<n> off L=<line> s=<stores> l=<list end>
 *
 * Times are CPU cycles (performance counter 1) from the first store. A line `SV
 * <SPG_LOAD> <VO_STARTY> <FB_R_SIZE> <FB_R_CTRL> <SPG_VBLANK>` first.
 *
 * type: tri (k single triangles, 32-byte vertices, one header), spr (one sprite header, k
 * untextured sprites), spt (the same textured), mod (one volume of k modifier volume
 * triangles, om list); shape: row (tiles 0..n-1 of row 7), col (rows 0..n-1 of column 3).
 *
 *   make -C hil/tests/ta_array_hold
 *   hil/tools/spg_fetch.sh hil/tests/ta_array_hold/ta_array_hold.elf log.txt out.txt
 *   grep -a '^A[H] \|^SV ' out.txt > hil/hw/ta_array_hold.txt
 *
 * ta_array_hold_emu.elf (make emu) prints the lines instead, for the emulator.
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
#define ISTNRM R32(0xA05F6900u)
#define ISTERR R32(0xA05F6908u)
#define FB_R_CTRL R32(0xA05F8044u)
#define FB_R_SIZE R32(0xA05F805Cu)
#define TA_LIST_INIT R32(0xA05F8144u)
#define SPG_LOAD R32(0xA05F80D8u)
#define SPG_VBLANK R32(0xA05F80CCu)
#define VO_STARTY R32(0xA05F80F0u)
#define SPG_STATUS R32(0xA05F810Cu)

#define LISTBITS (1u << 7 | 1u << 8 | 1u << 9 | 1u << 10 | 1u << 21)

static char logbuf[400 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM. */
#define LIST 0xACE00000u
#define LIMIT 200000u /* polls: about 10 ms */
#define STEP 12
#define K 64

static pvr_ptr_t tex;

/* ---------------------------------------------------------------- the stream */

static uint32_t at;

/* Words of a parameter struct: read through a type that may alias its floats (with a
 * plain uint32_t pointer GCC drops the float stores as dead). */
typedef uint32_t __attribute__((may_alias)) word_t;

static void emit(const void *p, int bytes) {
    const word_t *w = p;
    for(int i = 0; i < bytes / 4; i++)
        R32(LIST + at + 4 * i) = w[i];
    at += bytes;
}

static void eol(void) {
    uint32_t z[8] = {0};
    emit(z, 32);
}

/* The object's box: n tiles of row 7 from its left, or of column 3 from its top. */
static void box(int col, int n, float *x0, float *y0, float *x1, float *y1) {
    if(col) { *x0 = 32 * 3 + 4; *x1 = *x0 + 24; *y0 = 4; *y1 = 32 * n - 4; }
    else { *x0 = 4; *x1 = 32 * n - 4; *y0 = 32 * 7 + 4; *y1 = *y0 + 24; }
}

static void tri_hdr(void) {
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_col(&c, PVR_LIST_OP_POLY);
    c.gen.culling = PVR_CULLING_NONE;
    pvr_poly_compile(&h, &c);
    emit(&h, 32);
}

static void tri(int col, int n) {
    float x0, y0, x1, y1;
    box(col, n, &x0, &y0, &x1, &y1);
    float xs[3] = {x0, x0, x1}, ys[3] = {y1, y0, y1};
    for(int j = 0; j < 3; j++) {
        pvr_vertex_t v;
        memset(&v, 0, sizeof v);
        v.flags = j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX;
        v.x = xs[j]; v.y = ys[j]; v.z = 1.0f;
        v.argb = 0xFF808080u;
        emit(&v, 32);
    }
}

static void spr_hdr(int textured) {
    pvr_sprite_cxt_t sc;
    pvr_sprite_hdr_t sh;
    if(textured)
        pvr_sprite_cxt_txr(&sc, PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565, 8, 8, tex, PVR_FILTER_NONE);
    else
        pvr_sprite_cxt_col(&sc, PVR_LIST_OP_POLY);
    sc.gen.culling = PVR_CULLING_NONE;
    pvr_sprite_compile(&sh, &sc);
    sh.argb = 0xFF808080u;
    sh.oargb = 0;
    emit(&sh, 32);
}

static void sprite(int col, int n) {
    float x0, y0, x1, y1;
    box(col, n, &x0, &y0, &x1, &y1);
    pvr_sprite_txr_t s;
    memset(&s, 0, sizeof s);
    s.flags = PVR_CMD_VERTEX_EOL;
    s.ax = x0; s.ay = y1; s.az = 1.0f;
    s.bx = x0; s.by = y0; s.bz = 1.0f;
    s.cx = x1; s.cy = y0; s.cz = 1.0f;
    s.dx = x1; s.dy = y1;
    emit(&s, 64);
}

static void mod_hdr(int mode) {
    pvr_mod_hdr_t h;
    pvr_mod_compile(&h, PVR_LIST_OP_MOD, mode, PVR_CULLING_NONE);
    emit(&h, 32);
}

static void mod_tri(int col, int n) {
    float x0, y0, x1, y1;
    box(col, n, &x0, &y0, &x1, &y1);
    pvr_modifier_vol_t m;
    memset(&m, 0, sizeof m);
    m.flags = PVR_CMD_VERTEX_EOL;
    m.ax = x0; m.ay = y1; m.az = 0.5f;
    m.bx = x0; m.by = y0; m.bz = 0.5f;
    m.cx = x1; m.cy = y1; m.cz = 0.5f;
    emit(&m, 64);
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

static uint32_t lines;

static uint32_t line(void) { return SPG_STATUS & 0x3FF; }

/* One send of the stream from line `L` (none for ~0u); the list end bit `bit`. */
static void once(const char *name, int bit, uint32_t L, int log) {
    uint32_t n = at, src = LIST - 0x20000000u;
    for(uint32_t i = 0; i < n; i += 32) __asm__ volatile("ocbi @%0" : : "r"(src + i) : "memory");
    for(uint32_t i = 0; i < n; i += 4) (void)R32(src + i);
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = LISTBITS;
    if(L != ~0u) {
        while(line() == L) {}
        while(line() != L) {}
    }
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
    uint32_t t0, s = sq_send(src, n, &t0), l = 0;
    for(uint32_t i = 0; i < LIMIT; i++) {
        uint32_t v = ISTNRM, t = PMCTR1L - t0;
        if(v >> bit & 1) { l = t; break; }
    }
    ISTNRM = LISTBITS;
    if(log) LOG("AH %s L=%lu s=%lu l=%lu\n", name, L, s, l);
}

/* The stream (built) from every 12th line, twice; then from four lines, the display off. */
static void sweep(const char *name, int bit) {
    static char nm[64];
    once(name, bit, ~0u, 0);
    for(int pass = 0; pass < 2; pass++)
        for(uint32_t L = 0; L < lines; L += STEP) once(name, bit, L, 1);
    uint32_t fb = FB_R_CTRL;
    FB_R_CTRL = fb & ~1u;
    snprintf(nm, sizeof nm, "%s off", name);
    once(nm, bit, ~0u, 0);
    for(uint32_t L = 100; L < 500; L += 100) once(nm, bit, L, 1);
    FB_R_CTRL = fb;
}

/* ---------------------------------------------------------------- cases */

static void one(const char *type, int col, int n) {
    static char nm[64];
    at = 0;
    int bit = 7;
    if(type[0] == 't') {
        tri_hdr();
        for(int i = 0; i < K; i++) tri(col, n);
    } else if(type[0] == 's') {
        spr_hdr(type[2] == 't');
        for(int i = 0; i < K; i++) sprite(col, n);
    } else {
        mod_hdr(PVR_MODIFIER_OTHER_POLY);
        for(int i = 0; i < K - 1; i++) mod_tri(col, n);
        mod_hdr(PVR_MODIFIER_INCLUDE_LAST_POLY);
        mod_tri(col, n);
        bit = 8;
    }
    eol();
    snprintf(nm, sizeof nm, "%s %s n=%d", type, col ? "col" : "row", n);
    sweep(nm, bit);
}

static const pvr_init_params_t PARAMS = {
    .opb_sizes = { PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16 },
    .vertex_buf_size = 512 * 1024,
    .opb_overflow_count = 3
};

int main(void) {
    pvr_init(&PARAMS);
    tex = pvr_mem_malloc(8 * 8 * 2);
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
    lines = (SPG_LOAD >> 16 & 0x3FF) + 1;
    LOG("SV %08lx %08lx %08lx %08lx %08lx\n", SPG_LOAD, VO_STARTY, FB_R_SIZE, FB_R_CTRL, SPG_VBLANK);
    static const char *TY[] = {"tri", "spr", "spt", "mod"};
    static const int RN[] = {1, 2, 4, 6, 8, 11, 14, 17, 20};
    static const int CN[] = {4, 8, 15};
    for(int t = 0; t < 4; t++) {
        printf("T at %s\n", TY[t]);
        for(int i = 0; i < 9; i++) one(TY[t], 0, RN[i]);
        for(int i = 0; i < 3; i++) one(TY[t], 1, CN[i]);
    }
    ISTNRM = LISTBITS;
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
