/* ta_list_time: how long the Tile Accelerator takes over sprites, modifier volumes,
 * 64-byte vertices, headers alone and the lists other than the opaque one, and which
 * ISTNRM bit each list's End Of List raises. The companion of ta_dma_time, whose opaque
 * quads (sq_ta) are the baseline here.
 *
 * Each case builds one stream (all five lists have 16-word object list blocks), sends it
 * by store queue from the operand cache after a TA_LIST_INIT, as a program does, and
 * polls ISTNRM (interrupts off) for the list end bits, three times:
 *
 *   DL <case> n=<bytes> s=<s1>,<s2>,<s3> l<bit>=<c1>,<c2>,<c3> ... err=<ISTERR>
 *
 * Times are CPU cycles from performance counter 1, from the first store: s = the stores
 * and PREFs alone, l<bit> = the first poll that saw ISTNRM bit <bit> (one field for every
 * list end bit any repeat saw; 0 = not seen in that repeat).
 *
 * case:
 *   poly <list> <shape> k=<k>         one header, k quads (4-vertex strips, 32-byte vertices)
 *   v64 <list> <shape> k=<k>          the same, textured two-volume (64-byte vertices); v32m
 *                                     two-volume untextured (32-byte), f64 textured floating
 *                                     colour (64-byte)
 *   tri <list> <shape> k=<k>          k single triangles (three-vertex strips)
 *   spr <list> <shape> k=<k>          one sprite header, k sprites
 *   mod <list> <shape> k=<k> vol=<v>  modifier volume triangles; vol=1: each its own volume
 *                                     (an include-last header before each); vol=k: one
 *                                     volume (other-poly header, k-1 triangles, include-last
 *                                     header, the last)
 *   hdr <list> k=<k>                  k headers alone
 *   eol <list>                        one header and the End Of List
 *   two                               an opaque and a translucent list, 16 tiny quads each
 *   five                              all five lists, one tiny object each, in the order
 *                                     op, om, tr, tm, pt
 *   ... off                           the display not reading the framebuffer (FB_R_CTRL
 *                                     bit 0 clear)
 * list: op, om (opaque modifier volume), tr, tm (translucent modifier volume), pt
 * shape: tiny (inside one tile), row (one tile high, the screen wide), full (a quad or
 * sprite over the whole screen; a triangle (0,480) (320,0) (640,480), box the screen);
 * the same place for every object: row7 (tile row 7), half (its left 10 tiles), col
 * (tile column 3), sq2 (2 x 2 tiles), full; alt (row 7 and row 9 by turns)
 *
 *   make -C hil/tests/ta_list_time
 *   hil/tools/spg_fetch.sh hil/tests/ta_list_time/ta_list_time.elf log.txt out.txt
 *   grep -a '^DL ' out.txt > hil/hw/ta_list_time.txt
 *
 * ta_list_time_emu.elf (make emu) prints the lines instead, for the emulator.
 *
 * Each case's sends start as SPG_STATUS turns to line 100 (since 2026-12-13: before,
 * wherever the frame was, and the display's fetches, which hold strips, fell differently).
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
#define TA_LIST_INIT R32(0xA05F8144u)

/* The list end bits: opaque 7 (the manual); the others as KallistiOS numbers them. */
static const int LBIT[5] = {7, 8, 9, 10, 21};
#define LISTBITS (1u << 7 | 1u << 8 | 1u << 9 | 1u << 10 | 1u << 21)
static const char *LNAME[5] = {"op", "om", "tr", "tm", "pt"};

static char logbuf[64 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM. */
#define LIST 0xACE00000u
#define REPS 3
#define LIMIT 200000u /* polls: about 10 ms */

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
    if(!strcmp(shape, "tiny")) { *x0 = 40 + (i % 8); *y0 = 40; *x1 = *x0 + 16; *y1 = 56; }
    else if(!strcmp(shape, "row")) { *x0 = 0; *y0 = 32 * (i % 15) + 4; *x1 = 640; *y1 = *y0 + 24; }
    else if(!strcmp(shape, "row7")) { *x0 = 0; *y0 = 32 * 7 + 4; *x1 = 640; *y1 = *y0 + 24; }
    else if(!strcmp(shape, "alt")) { *x0 = 0; *y0 = 32 * (i & 1 ? 9 : 7) + 4; *x1 = 640; *y1 = *y0 + 24; }
    else if(!strcmp(shape, "half")) { *x0 = 0; *y0 = 32 * 7 + 4; *x1 = 320; *y1 = *y0 + 24; }
    else if(!strcmp(shape, "col")) { *x0 = 32 * 3 + 4; *y0 = 0; *x1 = *x0 + 24; *y1 = 480; }
    else if(!strcmp(shape, "sq2")) { *x0 = 68; *y0 = 68; *x1 = 120; *y1 = 120; }
    else { *x0 = 0; *y0 = 0; *x1 = 640; *y1 = 480; }
}

/* Vertex formats: 32-byte packed colour; v64 textured two-volume packed (64-byte);
 * v32m two-volume packed, untextured (32-byte); f64 textured floating colour (64-byte). */
enum { F_POLY, F_V64, F_V32M, F_F64 };
static const char *FNAME[] = {"poly", "v64", "v32m", "f64"};

static void poly_hdr(int list, int fmt) {
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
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

static void spr_hdr(int list) {
    pvr_sprite_cxt_t sc;
    pvr_sprite_hdr_t sh;
    pvr_sprite_cxt_col(&sc, list);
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

static void mod_hdr(int list, int mode) {
    pvr_mod_hdr_t h;
    pvr_mod_compile(&h, list, mode, PVR_CULLING_NONE);
    emit(&h, 32);
}

static void mod_tri(const char *shape, int i) {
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

/* Every TA case starts as SPG_STATUS turns to line 100, inside the picture's lines (VGA
 * 40-519), so that the display's fetches, which hold the TA's strips (ta_strip_phase),
 * meet it at the same place on the console and in the emulator. */
#define SPG_STATUS_AT R32(0xA05F810Cu)
static void at_line(void) {
    while((SPG_STATUS_AT & 0x3FF) == 100) {}
    while((SPG_STATUS_AT & 0x3FF) != 100) {}
}

/* Send the stream built (`at` bytes) REPS times; `want` the list end bits to wait for.
 * The line: the case name, then the times. */
static void run(const char *name, uint32_t want, int off) {
    uint32_t n = at, s[REPS], l[5][REPS], seen = 0;
    uint32_t src = LIST - 0x20000000u;
    uint32_t fb = FB_R_CTRL;
    if(off) FB_R_CTRL = fb & ~1u;
    for(int r = 0; r < REPS; r++) {
        /* Lines an earlier case loaded hold an earlier stream: drop them, then load. */
        for(uint32_t i = 0; i < n; i += 32) __asm__ volatile("ocbi @%0" : : "r"(src + i) : "memory");
        for(uint32_t i = 0; i < n; i += 4) (void)R32(src + i);
        ISTERR = 0xFFFFFFFFu;
        ISTNRM = LISTBITS;
        at_line();
        TA_LIST_INIT = 0x80000000u;
        (void)TA_LIST_INIT;
        uint32_t t0;
        s[r] = sq_send(src, n, &t0);
        for(int b = 0; b < 5; b++) l[b][r] = 0;
        uint32_t got = 0;
        for(uint32_t i = 0; i < LIMIT && (got & want) != want; i++) {
            uint32_t v = ISTNRM, t = PMCTR1L - t0;
            for(int b = 0; b < 5; b++)
                if(!l[b][r] && (v >> LBIT[b] & 1)) l[b][r] = t;
            got |= v & LISTBITS;
        }
        /* Bits a little later than the last wanted one. */
        for(int i = 0; i < 64; i++) {
            uint32_t v = ISTNRM, t = PMCTR1L - t0;
            for(int b = 0; b < 5; b++)
                if(!l[b][r] && (v >> LBIT[b] & 1)) l[b][r] = t;
            got |= v & LISTBITS;
        }
        seen |= got;
        ISTNRM = LISTBITS;
    }
    if(off) FB_R_CTRL = fb;
    LOG("DL %s%s n=%lu s=%lu,%lu,%lu", name, off ? " off" : "", n, s[0], s[1], s[2]);
    for(int b = 0; b < 5; b++)
        if(seen >> LBIT[b] & 1) LOG(" l%d=%lu,%lu,%lu", LBIT[b], l[b][0], l[b][1], l[b][2]);
    LOG(" err=%08lx\n", ISTERR);
}

/* ---------------------------------------------------------------- cases */

static char nm[64];

static void c_poly(int list, const char *shape, int k, int fmt, int off) {
    at = 0;
    poly_hdr(list, fmt);
    for(int i = 0; i < k; i++) quad(shape, i, fmt, 4);
    eol();
    snprintf(nm, sizeof nm, "%s %s %s k=%d", FNAME[fmt], LNAME[list], shape, k);
    run(nm, 1u << LBIT[list], off);
}

/* k single triangles (three-vertex strips): triangle array entries. */
static void c_tri(int list, const char *shape, int k, int off) {
    at = 0;
    poly_hdr(list, F_POLY);
    for(int i = 0; i < k; i++) quad(shape, i, F_POLY, 3);
    eol();
    snprintf(nm, sizeof nm, "tri %s %s k=%d", LNAME[list], shape, k);
    run(nm, 1u << LBIT[list], off);
}

static void c_spr(int list, const char *shape, int k, int off) {
    at = 0;
    spr_hdr(list);
    for(int i = 0; i < k; i++) sprite(shape, i);
    eol();
    snprintf(nm, sizeof nm, "spr %s %s k=%d", LNAME[list], shape, k);
    run(nm, 1u << LBIT[list], off);
}

static void c_mod(int list, const char *shape, int k, int vol1, int off) {
    at = 0;
    if(vol1)
        for(int i = 0; i < k; i++) {
            mod_hdr(list, PVR_MODIFIER_INCLUDE_LAST_POLY);
            mod_tri(shape, i);
        }
    else {
        mod_hdr(list, PVR_MODIFIER_OTHER_POLY);
        for(int i = 0; i < k - 1; i++) mod_tri(shape, i);
        mod_hdr(list, PVR_MODIFIER_INCLUDE_LAST_POLY);
        mod_tri(shape, k - 1);
    }
    eol();
    snprintf(nm, sizeof nm, "mod %s %s k=%d vol=%s", LNAME[list], shape, k, vol1 ? "1" : "k");
    run(nm, 1u << LBIT[list], off);
}

static void c_hdr(int list, int k) {
    at = 0;
    for(int i = 0; i < k; i++) {
        if(list == PVR_LIST_OP_MOD || list == PVR_LIST_TR_MOD) mod_hdr(list, PVR_MODIFIER_OTHER_POLY);
        else poly_hdr(list, 0);
    }
    eol();
    snprintf(nm, sizeof nm, "hdr %s k=%d", LNAME[list], k);
    run(nm, 1u << LBIT[list], 0);
}

static void c_eol(int list) {
    at = 0;
    /* A list is opened by its first header: a header with nothing after it. */
    if(list == PVR_LIST_OP_MOD || list == PVR_LIST_TR_MOD) mod_hdr(list, PVR_MODIFIER_OTHER_POLY);
    else poly_hdr(list, 0);
    eol();
    snprintf(nm, sizeof nm, "eol %s", LNAME[list]);
    run(nm, 1u << LBIT[list], 0);
}

static void c_two(void) {
    at = 0;
    poly_hdr(PVR_LIST_OP_POLY, 0);
    for(int i = 0; i < 16; i++) quad("tiny", i, 0, 4);
    eol();
    poly_hdr(PVR_LIST_TR_POLY, 0);
    for(int i = 0; i < 16; i++) quad("tiny", i, 0, 4);
    eol();
    run("two", 1u << 7 | 1u << 9, 0);
}

static void c_five(void) {
    at = 0;
    poly_hdr(PVR_LIST_OP_POLY, 0);
    quad("tiny", 0, 0, 4);
    eol();
    mod_hdr(PVR_LIST_OP_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY);
    mod_tri("tiny", 0);
    eol();
    poly_hdr(PVR_LIST_TR_POLY, 0);
    quad("tiny", 0, 0, 4);
    eol();
    mod_hdr(PVR_LIST_TR_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY);
    mod_tri("tiny", 0);
    eol();
    poly_hdr(PVR_LIST_PT_POLY, 0);
    quad("tiny", 0, 0, 4);
    eol();
    run("five", LISTBITS, 0);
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
    static const char *SH[] = {"tiny", "row", "full"};
    static const int KS[] = {1, 16, 64};
    printf("T at eol\n");
    for(int L = 0; L < 5; L++) c_eol(L);
    c_two();
    c_five();
    printf("T at hdr\n");
    for(int L = 0; L < 5; L++)
        for(int k = 0; k < 3; k++) c_hdr(L, KS[k]);
    printf("T at poly\n");
    static const int PL[] = {PVR_LIST_OP_POLY, PVR_LIST_TR_POLY, PVR_LIST_PT_POLY};
    for(int L = 0; L < 3; L++)
        for(int s = 0; s < 3; s++)
            for(int k = 0; k < 3; k++) c_poly(PL[L], SH[s], KS[k], 0, 0);
    printf("T at v64\n");
    for(int L = 0; L < 2; L++)
        for(int s = 0; s < 3; s++)
            for(int k = 0; k < 3; k++) c_poly(PL[L], SH[s], KS[k], 1, 0);
    printf("T at spr\n");
    for(int L = 0; L < 2; L++)
        for(int s = 0; s < 3; s++)
            for(int k = 0; k < 3; k++) c_spr(PL[L], SH[s], KS[k], 0);
    printf("T at mod\n");
    static const int ML[] = {PVR_LIST_OP_MOD, PVR_LIST_TR_MOD};
    for(int L = 0; L < 2; L++)
        for(int s = 0; s < 3; s++)
            for(int k = 0; k < 3; k++) {
                c_mod(ML[L], SH[s], KS[k], 1, 0);
                if(KS[k] > 1) c_mod(ML[L], SH[s], KS[k], 0, 0);
            }
    printf("T at off\n");
    for(int s = 1; s < 3; s++) {
        c_poly(PVR_LIST_OP_POLY, SH[s], 16, 0, 1);
        c_poly(PVR_LIST_OP_POLY, SH[s], 16, 1, 1);
        c_spr(PVR_LIST_OP_POLY, SH[s], 16, 1);
        c_mod(PVR_LIST_OP_MOD, SH[s], 16, 1, 1);
        c_mod(PVR_LIST_OP_MOD, SH[s], 16, 0, 1);
    }
    printf("T at shape\n");
    /* Fixed places (every object in the same tiles), display on and off. */
    static const char *FX[] = {"row7", "half", "col", "sq2", "full"};
    for(int off = 0; off < 2; off++)
        for(int s = 0; s < 5; s++) {
            c_tri(PVR_LIST_OP_POLY, FX[s], 64, off);
            c_spr(PVR_LIST_OP_POLY, FX[s], 64, off);
            c_mod(PVR_LIST_OP_MOD, FX[s], 64, 0, off);
        }
    for(int off = 0; off < 2; off++) {
        c_tri(PVR_LIST_OP_POLY, "alt", 64, off);
        c_poly(PVR_LIST_OP_POLY, "row7", 64, F_POLY, off);
        for(int f = 0; f < 4; f++) c_poly(PVR_LIST_OP_POLY, "full", 16, f, off);
        for(int f = 2; f < 4; f++) c_poly(PVR_LIST_OP_POLY, "full", 64, f, off);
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
