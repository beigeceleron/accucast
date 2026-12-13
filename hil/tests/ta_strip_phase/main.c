/* ta_strip_phase: whether the Tile Accelerator's full-screen strips slow down with the
 * beam. ta_list_time found the same strips 17% slower in some repeats than in others,
 * the same ones in every run (its program starts after a vertical blank); this starts
 * each send at a chosen scanline and sweeps that line over the whole frame.
 *
 * Each case builds one stream as ta_list_time does (all five lists 16-word blocks), sends
 * it once for warming, then for each start line L (0, STEP, 2 STEP, ... below the frame's
 * line count) loads it into the operand cache, waits for SPG_STATUS to turn to line L, and
 * sends it by store queue after a TA_LIST_INIT, polling ISTNRM for the list's end bit:
 *
 *   SP <case> L=<line> s=<stores> l=<list end> e=<line at the end>
 *
 * Then within a line: an empty list (a header, the End Of List) with the tile area 20 x
 * 15 and 1 x 1 tiles, and one full-screen quad, each sent `w` cycles after SPG_STATUS
 * turns to line 100, w from 0 to two lines by 40:
 *
 *   SO <case> w=<w> s=<stores> l=<list end>
 *
 * And the display's fetches as the CPU sees them: from the start of line 100 (64 lines)
 * and of line 10 (4 lines, in the blanking), uncached reads of one texture memory word
 * one after another; each read that takes 60 cycles more than usual (from when it
 * started, cycles from the line's start), then the usual read's time:
 *
 *   SB L=<line> t=<cycles> d=<cycles the read took>
 *   SR L=<line> usual=<cycles> first=<the first read's> logged=<reads logged>
 *
 * Times are CPU cycles (performance counter 1) from the first store. The sweep is made
 * twice. A line `SV <SPG_LOAD> <VO_STARTY> <FB_R_SIZE> <FB_R_CTRL> <SPG_VBLANK>` first.
 *
 * case:
 *   poly <shape> k=<k>   one opaque header, k quads (4-vertex strips, 32-byte vertices);
 *   v64, v32m, f64       textured two-volume (64-byte), untextured two-volume (32-byte),
 *                        textured floating colour (64-byte), as in ta_list_time
 *   tri <shape> k=<k>    k single triangles
 *   spr <shape> k=<k>    k sprites
 *   mod <shape> k=<k>    k modifier volume triangles, each its own volume (om list)
 *   ... off              the display not reading the framebuffer (FB_R_CTRL bit 0 clear)
 * shape: full (the whole screen), row (one tile row each, rows 0-14 by turns)
 *
 *   make -C hil/tests/ta_strip_phase
 *   hil/tools/spg_fetch.sh hil/tests/ta_strip_phase/ta_strip_phase.elf log.txt out.txt
 *   grep -a '^S[PVOBR] ' out.txt > hil/hw/ta_strip_phase.txt
 *
 * ta_strip_phase_emu.elf (make emu) prints the lines instead, for the emulator.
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
#define TA_GLOB_TILE_CLIP R32(0xA05F813Cu)

#define LISTBITS (1u << 7 | 1u << 8 | 1u << 9 | 1u << 10 | 1u << 21)

static char logbuf[192 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM. */
#define LIST 0xACE00000u
#define LIMIT 200000u /* polls: about 10 ms */
#define STEP 6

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

static void box(const char *shape, int i, float *x0, float *y0, float *x1, float *y1) {
    if(!strcmp(shape, "row")) { *x0 = 0; *y0 = 32 * (i % 15) + 4; *x1 = 640; *y1 = *y0 + 24; }
    else { *x0 = 0; *y0 = 0; *x1 = 640; *y1 = 480; }
}

enum { F_POLY, F_V64, F_V32M, F_F64 };
static const char *FNAME[] = {"poly", "v64", "v32m", "f64"};

static void poly_hdr(int fmt) {
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    int list = PVR_LIST_OP_POLY;
    if(fmt == F_V64)
        pvr_poly_cxt_txr_mod(&c, list, PVR_TXRFMT_RGB565, 8, 8, tex, PVR_FILTER_NONE, PVR_TXRFMT_RGB565, 8, 8, tex,
                             PVR_FILTER_NONE);
    else if(fmt == F_V32M)
        pvr_poly_cxt_col_mod(&c, list);
    else if(fmt == F_F64) {
        pvr_poly_cxt_txr(&c, list, PVR_TXRFMT_RGB565, 8, 8, tex, PVR_FILTER_NONE);
        c.fmt.color = PVR_CLRFMT_4FLOATS;
    } else
        pvr_poly_cxt_col(&c, list);
    c.gen.culling = PVR_CULLING_NONE;
    pvr_poly_compile(&h, &c);
    emit(&h, 32);
}

/* A quad (a strip of four vertices), or with nv 3 its first triangle alone. */
static void quad(const char *shape, int i, int fmt, int nv) {
    float x0, y0, x1, y1;
    box(shape, i, &x0, &y0, &x1, &y1);
    float xs[4] = {x0, x0, x1, x1}, ys[4] = {y1, y0, y1, y0};
    for(int j = 0; j < nv; j++) {
        uint32_t cmd = j == nv - 1 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX;
        if(fmt == F_F64) {
            union { float f; uint32_t u; } X = {xs[j]}, Y = {ys[j]}, Z = {1.0f}, H = {0.5f};
            uint32_t w[16] = {cmd, X.u, Y.u, Z.u, 0, 0, 0, 0, H.u, H.u, H.u, H.u, 0, 0, 0, 0};
            emit(w, 64);
        } else if(fmt == F_V32M) {
            pvr_vertex_pcm_t v;
            memset(&v, 0, sizeof v);
            v.flags = cmd; v.x = xs[j]; v.y = ys[j]; v.z = 1.0f;
            v.argb0 = v.argb1 = 0xFF808080u;
            emit(&v, 32);
        } else if(fmt == F_V64) {
            pvr_vertex_tpcm_t v;
            memset(&v, 0, sizeof v);
            v.flags = cmd; v.x = xs[j]; v.y = ys[j]; v.z = 1.0f;
            v.argb0 = v.argb1 = 0xFF808080u;
            emit(&v, 64);
        } else {
            pvr_vertex_t v;
            memset(&v, 0, sizeof v);
            v.flags = cmd; v.x = xs[j]; v.y = ys[j]; v.z = 1.0f;
            v.argb = 0xFF808080u;
            emit(&v, 32);
        }
    }
}

static void spr_hdr(void) {
    pvr_sprite_cxt_t sc;
    pvr_sprite_hdr_t sh;
    pvr_sprite_cxt_col(&sc, PVR_LIST_OP_POLY);
    sc.gen.culling = PVR_CULLING_NONE;
    pvr_sprite_compile(&sh, &sc);
    sh.argb = 0xFF808080u;
    sh.oargb = 0;
    emit(&sh, 32);
}

static void sprite(const char *shape, int i) {
    float x0, y0, x1, y1;
    box(shape, i, &x0, &y0, &x1, &y1);
    pvr_sprite_col_t s;
    memset(&s, 0, sizeof s);
    s.flags = PVR_CMD_VERTEX_EOL;
    s.ax = x0; s.ay = y1; s.az = 1.0f;
    s.bx = x0; s.by = y0; s.bz = 1.0f;
    s.cx = x1; s.cy = y0; s.cz = 1.0f;
    s.dx = x1; s.dy = y1;
    emit(&s, 64);
}

static void mod_tri(const char *shape, int i) {
    pvr_mod_hdr_t h;
    pvr_mod_compile(&h, PVR_LIST_OP_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY, PVR_CULLING_NONE);
    emit(&h, 32);
    float x0, y0, x1, y1;
    box(shape, i, &x0, &y0, &x1, &y1);
    pvr_modifier_vol_t m;
    memset(&m, 0, sizeof m);
    m.flags = PVR_CMD_VERTEX_EOL;
    m.ax = x0; m.ay = y1; m.az = 0.5f;
    m.bx = shape[0] == 'f' ? 320 : x0; m.by = y0; m.bz = 0.5f;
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

/* One send of the stream (`at` bytes) from line `L` (none for ~0u); the list end bit
 * `bit`. */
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
    uint32_t e = line();
    ISTNRM = LISTBITS;
    if(log) LOG("SP %s L=%lu s=%lu l=%lu e=%lu\n", name, L, s, l, e);
}

static void sweep(const char *name, int bit, int off) {
    uint32_t fb = FB_R_CTRL;
    if(off) FB_R_CTRL = fb & ~1u;
    once(name, bit, ~0u, 0);
    for(int pass = 0; pass < 2; pass++)
        for(uint32_t L = 0; L < lines; L += STEP) once(name, bit, L, 1);
    if(off) FB_R_CTRL = fb;
}

/* ---------------------------------------------------------------- cases */

static char nm[64];

static void c_poly(const char *shape, int k, int fmt, int off) {
    at = 0;
    poly_hdr(fmt);
    for(int i = 0; i < k; i++) quad(shape, i, fmt, 4);
    eol();
    snprintf(nm, sizeof nm, "%s %s k=%d%s", FNAME[fmt], shape, k, off ? " off" : "");
    sweep(nm, 7, off);
}

static void c_tri(const char *shape, int k, int off) {
    at = 0;
    poly_hdr(F_POLY);
    for(int i = 0; i < k; i++) quad(shape, i, F_POLY, 3);
    eol();
    snprintf(nm, sizeof nm, "tri %s k=%d%s", shape, k, off ? " off" : "");
    sweep(nm, 7, off);
}

static void c_spr(const char *shape, int k, int off) {
    at = 0;
    spr_hdr();
    for(int i = 0; i < k; i++) sprite(shape, i);
    eol();
    snprintf(nm, sizeof nm, "spr %s k=%d%s", shape, k, off ? " off" : "");
    sweep(nm, 7, off);
}

static void c_mod(const char *shape, int k, int off) {
    at = 0;
    for(int i = 0; i < k; i++) mod_tri(shape, i);
    eol();
    snprintf(nm, sizeof nm, "mod %s k=%d%s", shape, k, off ? " off" : "");
    sweep(nm, 8, off);
}

/* Within a line: the stream sent `w` cycles after SPG_STATUS turns to line 100, for w
 * from 0 to two lines by 40; with the tile area `tw` x `th` tiles. */
static void offsets(const char *name, int bit, int tw, int th) {
    uint32_t n = at, src = LIST - 0x20000000u;
    uint32_t clip = TA_GLOB_TILE_CLIP;
    TA_GLOB_TILE_CLIP = (uint32_t)(th - 1) << 16 | (uint32_t)(tw - 1);
    for(uint32_t w = 0; w < 12800; w += 40) {
        for(uint32_t i = 0; i < n; i += 32) __asm__ volatile("ocbi @%0" : : "r"(src + i) : "memory");
        for(uint32_t i = 0; i < n; i += 4) (void)R32(src + i);
        ISTERR = 0xFFFFFFFFu;
        ISTNRM = LISTBITS;
        while(line() == 100) {}
        while(line() != 100) {}
        uint32_t t = PMCTR1L;
        while(PMCTR1L - t < w) {}
        TA_LIST_INIT = 0x80000000u;
        (void)TA_LIST_INIT;
        uint32_t t0, s = sq_send(src, n, &t0), l = 0;
        for(uint32_t i = 0; i < LIMIT; i++) {
            uint32_t v = ISTNRM, tt = PMCTR1L - t0;
            if(v >> bit & 1) { l = tt; break; }
        }
        ISTNRM = LISTBITS;
        LOG("SO %s w=%lu s=%lu l=%lu\n", name, w, s, l);
    }
    TA_GLOB_TILE_CLIP = clip;
}

/* The display's fetches seen from the CPU: from the start of line `L`, uncached reads of
 * one texture memory word one after another for `n` cycles; each read that takes more
 * than `thr` cycles over the usual (the quickest of 64 before) is logged with when it started (cycles from the line's start). The
 * first line gives the usual read's time. */
static uint32_t ev[1500][2];

static void reads(uint32_t L, uint32_t n, uint32_t thr) {
    volatile uint32_t *v = (volatile uint32_t *)(0xA5000000u + 0x7F0000u);
    uint32_t got = 0, logged = 0, usual = ~0u;
    /* The usual read: the quickest of 64. */
    for(int i = 0; i < 64; i++) {
        uint32_t t = PMCTR1L;
        got += *v;
        uint32_t d = PMCTR1L - t;
        if(d < usual) usual = d;
    }
    thr += usual;
    while(line() == L) {}
    while(line() != L) {}
    uint32_t t0 = PMCTR1L, prev = t0, first = 0;
    for(;;) {
        got += *v;
        uint32_t t = PMCTR1L, d = t - prev;
        if(!first) first = d;
        if(d > thr && logged < 1500) { ev[logged][0] = prev - t0; ev[logged][1] = d; logged++; }
        prev = t;
        if(t - t0 > n) break;
    }
    for(uint32_t i = 0; i < logged; i++) LOG("SB L=%lu t=%lu d=%lu\n", L, ev[i][0], ev[i][1]);
    LOG("SR L=%lu usual=%lu first=%lu logged=%lu x=%lu\n", L, usual, first, logged, got);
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
    printf("T at poly\n");
    for(int f = 0; f < 4; f++) c_poly("full", 16, f, 0);
    c_poly("full", 16, F_POLY, 1);
    c_poly("full", 64, F_POLY, 0);
    c_poly("full", 1, F_POLY, 0);
    c_poly("row", 16, F_POLY, 0);
    printf("T at others\n");
    c_tri("full", 16, 0);
    c_spr("full", 16, 0);
    c_mod("full", 16, 0);
    c_spr("full", 16, 1);
    printf("T at reads\n");
    reads(100, 6340 * 64, 60);
    reads(10, 6340 * 4, 60);
    printf("T at offsets\n");
    /* An empty list (a header and the End Of List), 20 x 15 and 1 x 1 tiles; one
     * full-screen quad; sixteen sprites in a tile row. */
    at = 0;
    poly_hdr(F_POLY);
    eol();
    offsets("eol 20x15", 7, 20, 15);
    offsets("eol 1x1", 7, 1, 1);
    at = 0;
    poly_hdr(F_POLY);
    quad("full", 0, F_POLY, 4);
    eol();
    offsets("poly full k=1", 7, 20, 15);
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
