/* ta_features: what the TA does with the inputs accucast does not model yet
 * (docs/ta-model.md, "Object List Set" and "Two volumes with intensity colour", and the
 * list continuation of TA_LIST_CONT), and the chip's ID and revision.
 *
 * Each case resets the TA (SOFTRESET bit 0), fills a parameter area and an object list
 * area (20 KB, extra blocks from +0x4000) with a pattern, sets the TA's registers itself (4 x 2 tiles: TA_GLOB_TILE_CLIP
 * 0x10003), and sends its parameters with CH2-DMA, interrupts off, register writes
 * between the pieces where the case needs them. Then it prints what the TA left:
 *
 * and the Sort-DMA cases (sd_*) first
 *   S <case> t=<cycles to the end> sdst= staw= div= nrm=<SB_ISTNRM> err=<SB_ISTERR> st=
 *   C <case> nrm=<ISTNRM's TA bits> err=<ISTERR> next=<TA_NEXT_OPB as read> isp=<TA_ISP_CURRENT>
 *   M <case> <mark> nrm= err= next= isp=     the same at a point within the case
 *   O <case> +<offset>=<word> ...            object list words not the pattern any more
 *   P <case> +<offset>=<word> ...            parameter words not the pattern any more
 *
 * (ISTNRM's TA bits: 7 opaque, 8 opaque modifier volume, 9 translucent, 10 translucent
 * modifier volume, 21 punch-through ends of list; offsets from the area's start.)
 *
 *   make -C hil/tests/ta_features
 *   hil/tools/spg_fetch.sh hil/tests/ta_features/ta_features.elf log.txt out.txt
 *   grep -a '^[HCMOPS] ' out.txt > hil/hw/ta_features.txt
 *
 * ta_features_emu.elf (make emu) prints the lines instead, for the emulator.
 */
#include <kos.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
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
#define PVR_REG(off) R32(0xA05F8000u + (off))
#define ID PVR_REG(0x000)
#define REVISION PVR_REG(0x004)
#define SOFTRESET PVR_REG(0x008)
#define TA_OL_BASE PVR_REG(0x124)
#define TA_ISP_BASE PVR_REG(0x128)
#define TA_OL_LIMIT PVR_REG(0x12C)
#define TA_ISP_LIMIT PVR_REG(0x130)
#define TA_NEXT_OPB PVR_REG(0x134)
#define TA_ISP_CURRENT PVR_REG(0x138)
#define TA_GLOB_TILE_CLIP PVR_REG(0x13C)
#define TA_ALLOC_CTRL PVR_REG(0x140)
#define TA_LIST_INIT PVR_REG(0x144)
#define TA_LIST_CONT PVR_REG(0x160)
#define TA_NEXT_OPB_INIT PVR_REG(0x164)

#define END_CH2 (1u << 19)
#define TA_ENDS 0x00200780u
#define LIMIT 400000u

/* VRAM, 32-bit area, well past KallistiOS's buffers. */
#define VR(a) R32(0xA5000000u + (a))
#define PBASE 0x700000u
#define OBASE 0x780000u
#define PWORDS 512
#define OWORDS 5120
#define FILL 0xA5A5A5A5u
#define NEXT_INIT (OBASE + 0x4000)

static char logbuf[192 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM. */
#define LIST 0xACE00000u
#define PHYS(a) ((a) & 0x1FFFFFFFu)
static uint32_t at;
static const char *cur;
/* TA_GLOB_TILE_CLIP for the next case: 4 x 2 tiles unless a case says otherwise. */
static uint32_t clip = 1u << 16 | 3u;

static uint32_t f2u(float f) {
    union { float f; uint32_t u; } v = {f};
    return v.u;
}

static void emit(const uint32_t *w, int n) {
    for(int i = 0; i < n; i++) R32(LIST + at + 4 * i) = w[i];
    at += 4 * n;
}

/* Send what is buffered, wait for the DMA's end and the TA to be done. */
static void go(void) {
    if(!at) return;
    (void)CHCR(2);
    CHCR(2) = 0;
    SAR(2) = PHYS(LIST);
    DAR(2) = 0;
    TCR(2) = at / 32;
    CHCR(2) = 1u << 12 | 2u << 8 | 1u << 7 | 4u << 4 | 1u;
    C2DSTAT = 0x10000000u;
    C2DLEN = at;
    C2DST = 1;
    for(uint32_t i = 0; i < LIMIT && !(ISTNRM & END_CH2); i++) {}
    ISTNRM = END_CH2;
    timer_spin_delay_us(300);
    at = 0;
}

static void mark(const char *what) {
    go();
    LOG("M %s %s nrm=%06lx err=%02lx next=%06lx isp=%06lx\n", cur, what, (unsigned long)(ISTNRM & TA_ENDS),
        (unsigned long)(ISTERR & 0xFF), (unsigned long)(TA_NEXT_OPB << 2), (unsigned long)TA_ISP_CURRENT);
}

static void begin(const char *name, uint32_t alloc) {
    cur = name;
    at = 0;
    SOFTRESET = 1;
    SOFTRESET = 0;
    for(int i = 0; i < PWORDS; i++) VR(PBASE + 4 * i) = FILL;
    for(int i = 0; i < OWORDS; i++) VR(OBASE + 4 * i) = FILL;
    TA_OL_BASE = OBASE;
    TA_ISP_BASE = PBASE;
    TA_OL_LIMIT = OBASE + 4 * OWORDS;
    TA_ISP_LIMIT = PBASE + 4 * PWORDS;
    TA_NEXT_OPB_INIT = NEXT_INIT;
    TA_ALLOC_CTRL = alloc;
    TA_GLOB_TILE_CLIP = clip;
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = TA_ENDS | END_CH2;
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
}

static void dump(char k, uint32_t base, int words) {
    int n = 0;
    for(int i = 0; i < words; i++) {
        uint32_t v = VR(base + 4 * i);
        if(v == FILL) continue;
        if(n % 8 == 0) LOG("%s%c %s", n ? "\n" : "", k, cur);
        LOG(" +%03x=%08lx", 4 * i, (unsigned long)v);
        n++;
    }
    if(n) LOG("\n");
}

static void finish(void) {
    go();
    LOG("C %s nrm=%06lx err=%02lx next=%06lx isp=%06lx\n", cur, (unsigned long)(ISTNRM & TA_ENDS),
        (unsigned long)(ISTERR & 0xFF), (unsigned long)(TA_NEXT_OPB << 2), (unsigned long)TA_ISP_CURRENT);
    dump('O', OBASE, OWORDS);
    dump('P', PBASE, PWORDS);
}

/* ---- parameters -------------------------------------------------------------------- */

#define ISP_W 0xE0000000u /* always, no culling */
#define TSP_W 0x2080001Bu /* ONE/ZERO, no fog, 64 x 64 */
#define TCW_W 0x0D000800u

/* Control word of a polygon global parameter: list, Strip_Len 6, obj control bits. */
enum { SHADOW = 0x80, VOL = 0x40, TEX = 0x8, OFFS = 0x4, GOUR = 0x2, UV16 = 0x1 };
static uint32_t pcw(int list, uint32_t obj, int col) {
    return 0x80000000u | (uint32_t)list << 24 | 1u << 23 | 3u << 18 | (uint32_t)col << 4 | obj;
}

static void eol(void) {
    uint32_t w[8] = {0};
    emit(w, 8);
}

/* A packed-colour, untextured, single-volume header and a triangle in tile (tx, ty). */
static void tri_at(int list, int tx, int ty, uint32_t argb) {
    uint32_t h[8] = {pcw(list, GOUR, 0), ISP_W, TSP_W, TCW_W, 0, 0, 0, 0};
    emit(h, 8);
    float x = tx * 32 + 4, y = ty * 32 + 4;
    uint32_t v0[8] = {0xE0000000u, f2u(x), f2u(y), f2u(1.0f), 0, 0, argb, 0};
    uint32_t v1[8] = {0xE0000000u, f2u(x + 16), f2u(y), f2u(1.0f), 0, 0, argb + 1, 0};
    uint32_t v2[8] = {0xF0000000u, f2u(x), f2u(y + 16), f2u(1.0f), 0, 0, argb + 2, 0};
    emit(v0, 8);
    emit(v1, 8);
    emit(v2, 8);
}

/* The same with two volumes (packed): a record of 20 words, not 15, so that it does
   not merge with tri_at's. */
static void tri2_at(int list, int tx, int ty, uint32_t argb) {
    uint32_t h[8] = {pcw(list, SHADOW | VOL | GOUR, 0), ISP_W, TSP_W, TCW_W, TSP_W, TCW_W, 0, 0};
    emit(h, 8);
    float x = tx * 32 + 4, y = ty * 32 + 4;
    uint32_t v0[8] = {0xE0000000u, f2u(x), f2u(y), f2u(1.0f), argb, argb, 0, 0};
    uint32_t v1[8] = {0xE0000000u, f2u(x + 16), f2u(y), f2u(1.0f), argb + 1, argb + 1, 0, 0};
    uint32_t v2[8] = {0xF0000000u, f2u(x), f2u(y + 16), f2u(1.0f), argb + 2, argb + 2, 0, 0};
    emit(v0, 8);
    emit(v1, 8);
    emit(v2, 8);
}

/* Object List Set: list, the word to store, the box (and group control bits). */
static void ols(int list, uint32_t ptr, int x0, int y0, int x1, int y1, uint32_t group) {
    uint32_t w[8] = {0x40000000u | (uint32_t)list << 24 | group, ptr, 0, 0, (uint32_t)x0, (uint32_t)y0, (uint32_t)x1, (uint32_t)y1};
    emit(w, 8);
}

static void user_clip(int x0, int y0, int x1, int y1) {
    uint32_t w[8] = {0x20000000u, 0, 0, 0, (uint32_t)x0, (uint32_t)y0, (uint32_t)x1, (uint32_t)y1};
    emit(w, 8);
}

/* ---- the cases --------------------------------------------------------------------- */

static void object_list_set(void) {
    begin("ols_basic", 0x101);
    ols(0, 0x80000040u, 1, 0, 2, 1, 0);
    eol();
    finish();

    begin("ols_strip", 0x101);
    ols(0, 0x7E000010u, 0, 0, 0, 0, 0);
    eol();
    finish();

    /* Two arrays whose records lie one after another (15 words each), then one not. */
    begin("ols_merge", 0x101);
    ols(0, 0x80000000u, 0, 0, 0, 0, 0);
    ols(0, 0x8000000Fu, 0, 0, 0, 0, 0);
    ols(0, 0x80000100u, 0, 0, 0, 0, 0);
    eol();
    finish();

    /* After a polygon of the TA's own: a one-triangle strip, then an array word at the
       record after it, then a strip word at the same record as the polygon's. */
    begin("ols_after_poly", 0x101);
    tri_at(0, 0, 0, 0xFF102030u);
    ols(0, 0x8000000Fu, 0, 0, 0, 0, 0);
    ols(0, 0x40000000u, 0, 0, 0, 0, 0);
    eol();
    finish();

    begin("ols_link_end", 0x101);
    ols(0, 0xE0000100u, 0, 0, 0, 0, 0);
    ols(0, 0xF0000000u, 1, 0, 1, 0, 0);
    eol();
    finish();

    begin("ols_clip", 0x101);
    ols(0, 0x80000001u, 2, 0, 10, 5, 0);
    ols(0, 0x80000002u, 3, 1, 1, 0, 0);
    ols(0, 0x80000003u, 45, 0, 45, 0, 0);
    ols(0, 0x80000004u, 0, 0xF1, 0, 0xF1, 0);
    eol();
    finish();

    /* The user clip: tile (1, 0) only; inside, then outside, then off. */
    begin("ols_user", 0x101);
    user_clip(1, 0, 1, 0);
    ols(0, 0x80000001u, 0, 0, 3, 1, 1u << 23 | 2u << 16);
    ols(0, 0x80000002u, 0, 0, 3, 1, 1u << 23 | 3u << 16);
    ols(0, 0x80000003u, 0, 0, 3, 1, 0);
    eol();
    finish();

    /* As the first parameter of the translucent list; then an opaque list. */
    begin("ols_opens_tr", 0x101);
    ols(2, 0x80000001u, 0, 0, 0, 0, 0);
    mark("before_eol");
    eol();
    mark("after_eol");
    tri_at(0, 1, 0, 0xFF000000u);
    eol();
    finish();

    /* A list whose blocks are off (TA_ALLOC_CTRL: translucent only). */
    begin("ols_list_off", 0x100);
    ols(0, 0x80000001u, 0, 0, 0, 0, 0);
    eol();
    finish();

    /* In the middle of a strip: two vertices, the set, the strip's last vertex. */
    begin("ols_mid_strip", 0x101);
    {
        uint32_t h[8] = {pcw(0, GOUR, 0), ISP_W, TSP_W, TCW_W, 0, 0, 0, 0};
        emit(h, 8);
        uint32_t v0[8] = {0xE0000000u, f2u(36), f2u(4), f2u(1.0f), 0, 0, 0xFF000001u, 0};
        uint32_t v1[8] = {0xE0000000u, f2u(52), f2u(4), f2u(1.0f), 0, 0, 0xFF000002u, 0};
        uint32_t v2[8] = {0xF0000000u, f2u(36), f2u(20), f2u(1.0f), 0, 0, 0xFF000003u, 0};
        emit(v0, 8);
        emit(v1, 8);
        ols(0, 0x80000005u, 0, 0, 0, 0, 0);
        emit(v2, 8);
    }
    eol();
    finish();

    /* Nine strip words in one tile: a block of 8 holds 7, then links. */
    begin("ols_many", 0x101);
    for(int i = 0; i < 9; i++) ols(0, 0x40000000u | (uint32_t)(i * 0x20), 0, 0, 0, 0, 0);
    eol();
    finish();
}

/* One set per case, no End Of List: where its word lands for each box. Tiles outside
   the global clip, each coordinate's range, boxes with the minimum past the maximum. */
static void ols_sweep(void) {
    static char name[32];
    static const int8_t B[][4] = {{39, 14, 39, 14}, {63, 15, 63, 15}, {40, 1, 40, 1}, {1, 0, 0, 0}, {0, 1, 0, 0},
                                  {3, 0, 2, 0}, {2, 1, 1, 1}, {3, 1, 0, 1}};
    for(int x = 0; x < 64; x++) {
        snprintf(name, sizeof name, "olsx_%d", x);
        begin(name, 0x101);
        ols(0, 0x80000000u | (uint32_t)x, x, 0, x, 0, 0);
        finish();
    }
    for(int y = 1; y < 16; y++) {
        snprintf(name, sizeof name, "olsy_%d", y);
        begin(name, 0x101);
        ols(0, 0x80000100u | (uint32_t)y, 0, y, 0, y, 0);
        finish();
    }
    for(unsigned i = 0; i < sizeof B / sizeof B[0]; i++) {
        snprintf(name, sizeof name, "olsb_%d_%d_%d_%d", B[i][0], B[i][1], B[i][2], B[i][3]);
        begin(name, 0x101);
        ols(0, 0x80000200u | i, B[i][0], B[i][1], B[i][2], B[i][3], 0);
        finish();
    }
}

static void list_continuation(void) {
    /* Opaque blocks only, 8 words: 8 tiles x 32 bytes = 0x100 a list. */
    begin("lc_basic", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    mark("first");
    TA_OL_BASE = OBASE + 0x100;
    TA_LIST_CONT = 0x80000000u;
    LOG("M %s cont_reads=%08lx\n", cur, (unsigned long)TA_LIST_CONT);
    mark("cont");
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    begin("lc_bit0", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    go();
    TA_OL_BASE = OBASE + 0x100;
    TA_LIST_CONT = 0x00000001u;
    (void)TA_LIST_CONT;
    mark("cont");
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    begin("lc_none", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    go();
    TA_OL_BASE = OBASE + 0x100;
    mark("moved");
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    begin("lc_same_base", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    go();
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    begin("lc_isp_base", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    go();
    TA_OL_BASE = OBASE + 0x100;
    TA_ISP_BASE = PBASE + 0x400;
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    mark("cont");
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    /* Two tiles of 16 words for the second list. */
    begin("lc_clip_alloc", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    go();
    TA_OL_BASE = OBASE + 0x100;
    TA_GLOB_TILE_CLIP = 0u << 16 | 1u;
    TA_ALLOC_CTRL = 0x2;
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    /* The first list left open. */
    begin("lc_open", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    mark("open");
    TA_OL_BASE = OBASE + 0x100;
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    mark("cont");
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    /* ISTERR bit 3 (the object list limit) at the init, then again at the continuation? */
    begin("lc_warn", 0x1);
    TA_OL_LIMIT = NEXT_INIT + 16;
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
    mark("init");
    ISTERR = 0xFFFFFFFFu;
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    mark("first");
    TA_OL_BASE = OBASE + 0x100;
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    mark("cont");
    ISTERR = 0xFFFFFFFFu;
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    /* Tile (0, 0) overflows its block in both lists (records of two sizes, so that none
       merge): where the second list links. */
    begin("lc_links", 0x1);
    for(int i = 0; i < 8; i++) (i & 1 ? tri2_at : tri_at)(0, 0, 0, 0xFF000100u + 0x10u * i);
    eol();
    mark("first");
    TA_OL_BASE = OBASE + 0x100;
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    for(int i = 0; i < 8; i++) (i & 1 ? tri2_at : tri_at)(0, 0, 0, 0xFF000200u + 0x10u * i);
    eol();
    finish();

    /* The opaque list again after its End Of List, neither moved nor continued. */
    begin("lc_reopen", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    mark("first");
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    /* A translucent list, continued as opaque. */
    begin("lc_other_list", 0x101);
    tri_at(2, 0, 0, 0xFF000010u);
    eol();
    go();
    TA_OL_BASE = OBASE + 0x200;
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();
}

/* Two volumes. The face colours (A, R, G, B) and per-vertex values differ everywhere. */
static const float F0[4] = {1.0f, 0.2f, 0.6f, 0.8f}, F1[4] = {0.5f, 0.9f, 0.3f, 0.1f};
static const float XS[3] = {4, 20, 4}, YS[3] = {4, 4, 20};
static const float I0[3] = {0.5f, 0.75f, 1.0f}, I1[3] = {0.25f, 0.6f, 0.125f};
static const float O0[3] = {0.75f, 0.3f, 0.0f}, O1[3] = {1.0f, 0.2f, 0.9f};

static void hdr_int2vol(uint32_t obj, int col) {
    uint32_t h[16] = {pcw(0, SHADOW | VOL | GOUR | obj, col), ISP_W, TSP_W, TCW_W, TSP_W ^ 0x00400000u, TCW_W ^ 0x00000100u, 0, 0};
    for(int i = 0; i < 4; i++) {
        h[8 + i] = f2u(F0[i]);
        h[12 + i] = f2u(F1[i]);
    }
    emit(h, col == 2 ? 16 : 8);
}

static void two_volumes(void) {
    /* Packed (vertex type 9): modelled, for comparison. */
    begin("tv_packed", 0x1);
    {
        uint32_t h[8] = {pcw(0, SHADOW | VOL | GOUR, 0), ISP_W, TSP_W, TCW_W, TSP_W ^ 0x00400000u, TCW_W ^ 0x00000100u, 0, 0};
        emit(h, 8);
        for(int k = 0; k < 3; k++) {
            uint32_t v[8] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(XS[k]), f2u(YS[k]), f2u(1.0f), 0xFF102030u + k, 0x80405060u + k, 0, 0};
            emit(v, 8);
        }
    }
    eol();
    finish();

    /* Intensity mode 1, untextured (type 10). */
    begin("tv_int", 0x1);
    hdr_int2vol(0, 2);
    for(int k = 0; k < 3; k++) {
        uint32_t v[8] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(XS[k]), f2u(YS[k]), f2u(1.0f), f2u(I0[k]), f2u(I1[k]), 0, 0};
        emit(v, 8);
    }
    eol();
    finish();

    /* Textured (type 13), with and without Offset; 16-bit UV (type 14). */
    static const struct { const char *name; uint32_t obj; } T[] = {
        {"tv_int_tex", TEX | OFFS}, {"tv_int_tex_nooff", TEX}, {"tv_int_uv16", TEX | OFFS | UV16}};
    for(int t = 0; t < 3; t++) {
        begin(T[t].name, 0x1);
        hdr_int2vol(T[t].obj, 2);
        for(int k = 0; k < 3; k++) {
            uint32_t v[16] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(XS[k]), f2u(YS[k]), f2u(1.0f),
                              0x3E000000u + k, 0x3F000000u + k, f2u(I0[k]), f2u(O0[k]),
                              0x3E100000u + k, 0x3F100000u + k, f2u(I1[k]), f2u(O1[k]), 0, 0, 0, 0};
            emit(v, 16);
        }
        eol();
        finish();
    }

    /* Intensity mode 2 after mode 1 (the face colours kept). */
    begin("tv_int_mode2", 0x1);
    hdr_int2vol(0, 2);
    for(int k = 0; k < 3; k++) {
        uint32_t v[8] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(XS[k]), f2u(YS[k]), f2u(1.0f), f2u(I0[k]), f2u(I1[k]), 0, 0};
        emit(v, 8);
    }
    hdr_int2vol(0, 3);
    for(int k = 0; k < 3; k++) {
        uint32_t v[8] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(XS[k] + 32), f2u(YS[k]), f2u(1.0f), f2u(I1[k]), f2u(I0[k]), 0, 0};
        emit(v, 8);
    }
    eol();
    finish();

    /* Floating colour with two volumes: no format in the manual. 32-byte vertices, then
       64-byte ones, untextured and textured; each followed by a packed triangle in tile
       (1, 0) to see whether the TA is still in step. */
    static const struct { const char *name; uint32_t obj; int words; } FL[] = {
        {"tv_float_v8", 0, 8}, {"tv_float_v16", 0, 16}, {"tv_float_tex_v8", TEX | OFFS, 8}, {"tv_float_tex_v16", TEX | OFFS, 16}};
    for(int t = 0; t < 4; t++) {
        begin(FL[t].name, 0x1);
        uint32_t h[8] = {pcw(0, SHADOW | VOL | GOUR | FL[t].obj, 1), ISP_W, TSP_W, TCW_W, TSP_W ^ 0x00400000u, TCW_W ^ 0x00000100u, 0, 0};
        emit(h, 8);
        for(int k = 0; k < 3; k++) {
            uint32_t v[16] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(XS[k]), f2u(YS[k]), f2u(1.0f)};
            for(int i = 4; i < 16; i++) v[i] = f2u(0.0625f * (float)(i - 3) + 0.25f * (float)k);
            emit(v, FL[t].words);
        }
        mark("after");
        tri_at(0, 1, 0, 0xFF000040u);
        eol();
        finish();
    }
}

/* The Sort-DMA words of a global parameter (6 and 7): stored or not? */
static void sort_dma_words(void) {
    begin("sd_words", 0x1);
    uint32_t h[8] = {pcw(0, GOUR, 0), ISP_W, TSP_W, TCW_W, 0x11111111u, 0x22222222u, 0x00000005u, 0x00012340u};
    emit(h, 8);
    for(int k = 0; k < 3; k++) {
        uint32_t v[8] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(XS[k]), f2u(YS[k]), f2u(1.0f), 0, 0, 0xFF000001u + k, 0};
        emit(v, 8);
    }
    eol();
    finish();
}

/* The tile entries the TA keeps back: N sets to distinct tiles (x = 0 .. N-1 of row 0,
   blocks past the clip's), no End Of List; then sets to one tile; then polygons. */
static void entry_cache(void) {
    static char name[32];
    static const int NS[] = {1, 2, 8, 15, 16, 17, 18, 24, 32};
    for(unsigned k = 0; k < sizeof NS / sizeof NS[0]; k++) {
        snprintf(name, sizeof name, "cache_%d", NS[k]);
        begin(name, 0x101);
        for(int i = 0; i < NS[k]; i++) ols(0, 0x80000300u | (uint32_t)i, i, 0, i, 0, 0);
        finish();
    }
    /* Every count from 24 to 40, more; and tiles 2, 4 and 8 apart (x then the next
       row's x, as tile indices y * 4 + x of the 4 x 2 clip, which go on past it). */
    for(int n = 24; n <= 72; n += n < 40 ? 1 : 8) {
        snprintf(name, sizeof name, "cache_%d", n);
        begin(name, 0x101);
        for(int i = 0; i < n; i++) ols(0, 0x80000300u | (uint32_t)i, i & 63, i >> 6, i & 63, i >> 6, 0);
        finish();
    }
    static const int ST[][2] = {{2, 8}, {2, 12}, {2, 16}, {2, 17}, {2, 20}, {2, 24}, {4, 8}, {4, 12}, {4, 16}, {8, 8}, {16, 4}, {16, 8}};
    for(unsigned k = 0; k < sizeof ST / sizeof ST[0]; k++) {
        int d = ST[k][0], n = ST[k][1];
        snprintf(name, sizeof name, "cache_s%d_%d", d, n);
        begin(name, 0x101);
        for(int i = 0; i < n; i++) {
            int t = i * d;
            ols(0, 0x80000300u | (uint32_t)i, t & 3, t >> 2, t & 3, t >> 2, 0);
        }
        finish();
    }
    /* Seventeen tiles, then tile 0 again, then 1. */
    begin("cache_17_again", 0x101);
    for(int i = 0; i < 17; i++) ols(0, 0x80000300u | (uint32_t)i, i, 0, i, 0, 0);
    ols(0, 0x80000400u, 0, 0, 0, 0, 0);
    ols(0, 0x80000401u, 1, 0, 1, 0, 0);
    finish();
    /* One tile: 3 entries, 7 (its block full), 9 (a link). */
    static const int ES[] = {3, 7, 9};
    for(unsigned k = 0; k < 3; k++) {
        snprintf(name, sizeof name, "cache_one_%d", ES[k]);
        begin(name, 0x101);
        for(int i = 0; i < ES[k]; i++) ols(0, 0x40000000u | (uint32_t)(i * 0x20), 0, 0, 0, 0, 0);
        finish();
    }
    /* The TA's own polygons: triangles in tiles 0 .. N-1 of a 20 x 2 clip. */
    clip = 1u << 16 | 19u;
    static const int PS[] = {1, 16, 17, 20};
    for(unsigned k = 0; k < 4; k++) {
        snprintf(name, sizeof name, "cache_poly_%d", PS[k]);
        begin(name, 0x1);
        for(int i = 0; i < PS[k]; i++) tri_at(0, i, 0, 0xFF000000u + (uint32_t)i);
        finish();
    }
    /* A one-tile polygon then the End Of List: written in which order? (the same, for the
       record) and a polygon over three tiles. */
    begin("cache_poly_wide", 0x1);
    {
        uint32_t h[8] = {pcw(0, GOUR, 0), ISP_W, TSP_W, TCW_W, 0, 0, 0, 0};
        emit(h, 8);
        uint32_t v0[8] = {0xE0000000u, f2u(4), f2u(4), f2u(1.0f), 0, 0, 0xFF000001u, 0};
        uint32_t v1[8] = {0xE0000000u, f2u(90), f2u(4), f2u(1.0f), 0, 0, 0xFF000002u, 0};
        uint32_t v2[8] = {0xF0000000u, f2u(4), f2u(20), f2u(1.0f), 0, 0, 0xFF000003u, 0};
        emit(v0, 8);
        emit(v1, 8);
        emit(v2, 8);
    }
    finish();
    clip = 1u << 16 | 3u;
}

/* What TA_LIST_CONT does that moving TA_OL_BASE alone does not. */
static void continuation_more(void) {
    /* The list left open, as lc_open, but no TA_LIST_CONT. */
    begin("lc_open_nocont", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    go();
    TA_OL_BASE = OBASE + 0x100;
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    /* TA_OL_BASE moved within a list (no End Of List between). */
    begin("lc_move_mid", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    go();
    TA_OL_BASE = OBASE + 0x100;
    tri_at(0, 1, 0, 0xFF000020u);
    tri_at(0, 0, 0, 0xFF000030u);
    eol();
    finish();

    /* The clip and block size changed after an End Of List, without TA_LIST_CONT. */
    begin("lc_clip_alloc_nocont", 0x1);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    go();
    TA_OL_BASE = OBASE + 0x100;
    TA_GLOB_TILE_CLIP = 0u << 16 | 1u;
    TA_ALLOC_CTRL = 0x2;
    tri_at(0, 1, 0, 0xFF000020u);
    eol();
    finish();

    /* An End Of List with no list open: after the init it ends the opaque list. After an
       End Of List, and after TA_LIST_CONT? */
    begin("eol_eol", 0x101);
    tri_at(2, 0, 0, 0xFF000010u);
    eol();
    mark("first");
    ISTNRM = TA_ENDS;
    eol();
    finish();

    begin("eol_cont_eol", 0x101);
    tri_at(2, 0, 0, 0xFF000010u);
    eol();
    mark("first");
    ISTNRM = TA_ENDS;
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    eol();
    finish();

    /* A strip open (two vertices) at TA_LIST_CONT, then its last vertex. */
    begin("lc_strip_open", 0x1);
    {
        uint32_t h[8] = {pcw(0, GOUR, 0), ISP_W, TSP_W, TCW_W, 0, 0, 0, 0};
        emit(h, 8);
        uint32_t v0[8] = {0xE0000000u, f2u(4), f2u(4), f2u(1.0f), 0, 0, 0xFF000001u, 0};
        uint32_t v1[8] = {0xE0000000u, f2u(20), f2u(4), f2u(1.0f), 0, 0, 0xFF000002u, 0};
        uint32_t v2[8] = {0xF0000000u, f2u(4), f2u(20), f2u(1.0f), 0, 0, 0xFF000003u, 0};
        emit(v0, 8);
        emit(v1, 8);
        go();
        TA_LIST_CONT = 0x80000000u;
        (void)TA_LIST_CONT;
        emit(v2, 8);
    }
    eol();
    finish();

    /* The same list type twice in a row with TA_LIST_CONT but the base not moved, and the
       translucent list between two opaque ones (each after an End Of List). */
    begin("lc_three", 0x101);
    tri_at(0, 0, 0, 0xFF000010u);
    eol();
    tri_at(2, 1, 0, 0xFF000020u);
    eol();
    tri_at(0, 2, 0, 0xFF000030u);
    eol();
    finish();
}

/* After ISTERR bit 4 (an illegal parameter): what is dropped, and until when. */
static void errors(void) {
    /* A set in the middle of a strip (as ols_mid_strip), then a whole triangle, the End
       Of List, another triangle and End Of List. */
    begin("err_mid_strip", 0x1);
    {
        uint32_t h[8] = {pcw(0, GOUR, 0), ISP_W, TSP_W, TCW_W, 0, 0, 0, 0};
        emit(h, 8);
        uint32_t v0[8] = {0xE0000000u, f2u(36), f2u(4), f2u(1.0f), 0, 0, 0xFF000001u, 0};
        emit(v0, 8);
        emit(v0, 8);
        ols(0, 0x80000005u, 0, 0, 0, 0, 0);
    }
    mark("set");
    tri_at(0, 1, 0, 0xFF000010u);
    mark("tri");
    eol();
    mark("eol");
    tri_at(0, 2, 0, 0xFF000020u);
    eol();
    finish();

    /* A user clip in the middle of a strip. */
    begin("err_clip_mid_strip", 0x1);
    {
        uint32_t h[8] = {pcw(0, GOUR, 0), ISP_W, TSP_W, TCW_W, 0, 0, 0, 0};
        emit(h, 8);
        uint32_t v0[8] = {0xE0000000u, f2u(36), f2u(4), f2u(1.0f), 0, 0, 0xFF000001u, 0};
        uint32_t v2[8] = {0xF0000000u, f2u(36), f2u(20), f2u(1.0f), 0, 0, 0xFF000003u, 0};
        emit(v0, 8);
        user_clip(0, 0, 3, 1);
        emit(v0, 8);
        emit(v2, 8);
    }
    eol();
    finish();

    /* A vertex with no header since the init. */
    begin("err_vertex_first", 0x1);
    {
        uint32_t v0[8] = {0xF0000000u, f2u(4), f2u(4), f2u(1.0f), 0, 0, 0xFF000001u, 0};
        emit(v0, 8);
    }
    mark("vertex");
    tri_at(0, 1, 0, 0xFF000010u);
    eol();
    finish();

    /* The reserved parameter types 3 and 6. */
    static const uint32_t RES[] = {0x60000000u, 0xC0000000u};
    for(int r = 0; r < 2; r++) {
        begin(r ? "err_type6" : "err_type3", 0x1);
        uint32_t w[8] = {RES[r], 1, 2, 3, 4, 5, 6, 7};
        emit(w, 8);
        mark("reserved");
        tri_at(0, 1, 0, 0xFF000010u);
        eol();
        finish();
    }

    /* A header for another list while the opaque list is open. */
    begin("err_other_list", 0x101);
    tri_at(0, 0, 0, 0xFF000010u);
    tri_at(2, 1, 0, 0xFF000020u);
    eol();
    finish();
}

/* ---- Sort-DMA ------------------------------------------------------------------------
   The table and the polygons in RAM through P2 at 13 MB; SB_SDBAAW is the polygons' base.
   Each case then prints
     S <case> t=<cycles to the end> sdst=<SB_SDST> staw=<SB_SDSTAW> div=<SB_SDDIV>
       nrm=<SB_ISTNRM> err=<SB_ISTERR>
   and the TA's work as the other cases do. */
#define SDSTAW R32(0xA05F6810u)
#define SDBAAW R32(0xA05F6814u)
#define SDWLT R32(0xA05F6818u)
#define SDLAS R32(0xA05F681Cu)
#define SDST R32(0xA05F6820u)
#define SDDIV R32(0xA05F6860u)
#define PMCTR1L R32(0xFF100008u)
#define PMCR1 (*(volatile uint16_t *)0xFF000084u)
#define SD_BASE 0xACD00000u
#define SD_TABLE (SD_BASE + 0x40000u)
#define END_SORT (1u << 20)

static void sd_w(uint32_t off, const uint32_t *w, int n) {
    for(int i = 0; i < n; i++) R32(SD_BASE + off + 4 * i) = w[i];
}

/* A triangle in tile (tx, ty) at `off`, its header's Sort-DMA words `size` and `next`;
   `pre` a User Tile Clip before it, `post` an End Of List after it. Returns its bytes. */
static uint32_t sd_tri(uint32_t off, int tx, int ty, uint32_t argb, uint32_t size, uint32_t next, int pre, int post) {
    uint32_t o = off;
    if(pre) {
        uint32_t c[8] = {0x20000000u, 0, 0, 0, 0, 0, 3, 1};
        sd_w(o, c, 8);
        o += 32;
    }
    uint32_t h[8] = {pcw(0, GOUR, 0), ISP_W, TSP_W, TCW_W, 0, 0, size, next};
    sd_w(o, h, 8);
    o += 32;
    float x = tx * 32 + 4, y = ty * 32 + 4;
    for(int k = 0; k < 3; k++) {
        uint32_t v[8] = {k == 2 ? 0xF0000000u : 0xE0000000u, f2u(x + (k == 1 ? 16 : 0)), f2u(y + (k == 2 ? 16 : 0)), f2u(1.0f), 0, 0, argb + k, 0};
        sd_w(o, v, 8);
        o += 32;
    }
    if(post) {
        uint32_t e[8] = {0};
        sd_w(o, e, 8);
        o += 32;
    }
    return o - off;
}

static void sd_run(uint32_t wlt, uint32_t las, int abort_after) {
    ISTNRM = 0xFFFFFFFFu & ~0xC0000000u;
    ISTERR = 0xFFFFFFFFu;
    SDSTAW = PHYS(SD_TABLE);
    SDBAAW = PHYS(SD_BASE);
    SDWLT = wlt;
    SDLAS = las;
    uint32_t t0 = PMCTR1L, t = 0, st = 0;
    SDST = 1;
    if(abort_after >= 0) {
        for(int i = 0; i < abort_after; i++) (void)SDST;
        SDST = 0;
        for(uint32_t i = 0; i < LIMIT && (st = SDST); i++) {}
        t = PMCTR1L - t0;
    } else {
        for(uint32_t i = 0; i < LIMIT; i++) {
            if(ISTNRM & (END_SORT | 1u << 28) || ISTERR & (1u << 28)) {
                t = PMCTR1L - t0;
                break;
            }
        }
    }
    timer_spin_delay_us(300);
    LOG("S %s t=%lu sdst=%lx staw=%08lx div=%lx nrm=%08lx err=%08lx st=%lx\n", cur, (unsigned long)t, (unsigned long)SDST,
        (unsigned long)SDSTAW, (unsigned long)SDDIV, (unsigned long)ISTNRM, (unsigned long)ISTERR, (unsigned long)st);
    ISTNRM = END_SORT | 1u << 28;
    ISTERR = 1u << 28;
}

static void sort_dma(void) {
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    /* A, then B (a User Tile Clip before its header), from the first table entry; an End
       Of List code; C (an End Of List after it) from the third, which ends the DMA. */
    begin("sd_basic", 0x1);
    sd_tri(0x000, 0, 0, 0xFF000010u, 4, 0x080, 0, 0);
    sd_tri(0x080, 1, 0, 0xFF000020u, 5, 0x00000001u, 1, 0);
    sd_tri(0x200, 2, 0, 0xFF000030u, 5, 0x00000002u, 0, 1);
    {
        uint32_t t[4] = {0x000, 0x00000001u, 0x200, 0x00000002u};
        for(int i = 0; i < 4; i++) R32(SD_TABLE + 4 * i) = t[i];
    }
    sd_run(1, 0, -1);
    finish();

    /* The same with 16-bit table entries and links divided by 32. */
    begin("sd_16_shift", 0x1);
    sd_tri(0x000, 0, 0, 0xFF000010u, 4, 0x080 / 32, 0, 0);
    sd_tri(0x080, 1, 0, 0xFF000020u, 5, 0x00000001u, 1, 0);
    sd_tri(0x200, 2, 0, 0xFF000030u, 5, 0x00000002u, 0, 1);
    {
        volatile uint16_t *t = (volatile uint16_t *)SD_TABLE;
        t[0] = 0x000 / 32; t[1] = 1; t[2] = 0x200 / 32; t[3] = 2;
    }
    sd_run(0, 1, -1);
    finish();

    /* An End Of DMA code first in the table. */
    begin("sd_empty", 0x1);
    R32(SD_TABLE) = 0x00000002u;
    sd_run(1, 0, -1);
    finish();

    /* No global parameter in the first 128 bytes: five vertices. */
    begin("sd_param_error", 0x1);
    for(int i = 0; i < 5; i++) {
        uint32_t v[8] = {0xE0000000u, f2u(4), f2u(4), f2u(1.0f), 0, 0, 0xFF000000u + (uint32_t)i, 0};
        sd_w(0x400 + 32 * i, v, 8);
    }
    R32(SD_TABLE) = 0x400;
    R32(SD_TABLE + 4) = 0x00000002u;
    sd_run(1, 0, -1);
    finish();

    /* Times: N triangles linked one after another (128 bytes each), all in tile 0 then the
       End Of List, from one table entry. */
    static const int NS[] = {1, 8, 64};
    static char name[32];
    for(int k = 0; k < 3; k++) {
        int n = NS[k];
        snprintf(name, sizeof name, "sd_chain_%d", n);
        begin(name, 0x1);
        for(int i = 0; i < n; i++) {
            int last = i == n - 1;
            sd_tri(0x1000 + 0xA0u * i, i & 3, 0, 0xFF000000u + (uint32_t)i * 4, last ? 5 : 4, last ? 2 : 0x1000 + 0xA0u * (i + 1), 0, last);
        }
        R32(SD_TABLE) = 0x1000;
        sd_run(1, 0, -1);
        finish();
    }
    /* The same 64, stopped after a few reads of SB_SDST. */
    begin("sd_abort", 0x1);
    for(int i = 0; i < 64; i++) {
        int last = i == 63;
        sd_tri(0x1000 + 0xA0u * i, i & 3, 0, 0xFF000000u + (uint32_t)i * 4, last ? 5 : 4, last ? 2 : 0x1000 + 0xA0u * (i + 1), 0, last);
    }
    R32(SD_TABLE) = 0x1000;
    sd_run(1, 0, 20);
    finish();
}

/* ---- the TA's input state, step by step ---------------------------------------------
   Each parameter sent by itself; after each a line
     M <case> <step> nrm= err= next= isp=
   with ISTNRM's TA bits and ISTERR cleared after they are read, so that each step shows
   what it raised. Vertex words carry markers (word i of parameter n: 0x3F00nnii, a float
   near 0.5, so tile 0) to show in the dumps which words were stored where. */
static void step(const char *what) {
    go();
    uint32_t n = ISTNRM & TA_ENDS, e = ISTERR & 0xFF;
    LOG("M %s %s nrm=%06lx err=%02lx next=%06lx isp=%06lx\n", cur, what, (unsigned long)n, (unsigned long)e,
        (unsigned long)(TA_NEXT_OPB << 2), (unsigned long)TA_ISP_CURRENT);
    ISTNRM = n;
    ISTERR = e;
}

/* A vertex parameter of `words` words with markers for parameter `n`. */
static void mk(int n, int eos, int words) {
    uint32_t w[16];
    w[0] = 0xE0000000u | (uint32_t)eos << 28;
    for(int i = 1; i < 16; i++) w[i] = 0x3F000000u | (uint32_t)n << 8 | (uint32_t)i;
    emit(w, words);
}

static void hdr(uint32_t obj, int col) {
    uint32_t h[8] = {pcw(0, obj, col), ISP_W, TSP_W, TCW_W, 0x11111111u, 0x22222222u, 0, 0};
    emit(h, 8);
}

/* A whole triangle with markers (header and three vertices), then a step. */
static void tri_steps(int n) {
    hdr(GOUR, 0);
    step("hdr");
    for(int k = 0; k < 3; k++) {
        mk(n + k, k == 2, 8);
        step(k == 2 ? "v_eos" : "v");
    }
}

static void input_state(void) {
    static char name[32];
    /* TA_LIST_CONT with a strip open, under four kinds of header: then three 32-byte
       vertices and two End Of Lists. */
    static const struct { const char *name; uint32_t obj; int col; } H[] = {
        {"cont_pack", GOUR, 0}, {"cont_tex", TEX | GOUR, 0}, {"cont_float", GOUR, 1}, {"cont_tex_off", TEX | OFFS | GOUR, 0}};
    for(int h = 0; h < 4; h++) {
        begin(H[h].name, 0x1);
        hdr(H[h].obj, H[h].col);
        step("hdr");
        int w = (H[h].obj & TEX) && H[h].col == 1 ? 16 : 8;
        mk(1, 0, w);
        step("v1");
        mk(2, 0, w);
        step("v2");
        TA_LIST_CONT = 0x80000000u;
        (void)TA_LIST_CONT;
        step("cont");
        mk(3, 0, 8);
        step("v3");
        mk(4, 0, 8);
        step("v4");
        mk(5, 1, 8);
        step("v5_eos");
        eol();
        step("eol");
        eol();
        step("eol2");
        finish();
    }
    /* After TA_LIST_CONT with no strip open: a vertex with no header. */
    begin("cont_then_vertex", 0x1);
    tri_steps(1);
    TA_LIST_CONT = 0x80000000u;
    (void)TA_LIST_CONT;
    mk(4, 0, 8);
    step("v4");
    mk(5, 1, 8);
    step("v5_eos");
    eol();
    step("eol");
    finish();

    /* An illegal parameter (a set, a user clip) mid-strip; then the strip's vertices, a
       triangle, End Of Lists, a triangle. */
    for(int k = 0; k < 2; k++) {
        begin(k ? "st_clip" : "st_set", 0x1);
        hdr(GOUR, 0);
        step("hdr");
        mk(1, 0, 8);
        step("v1");
        mk(2, 0, 8);
        step("v2");
        if(k) user_clip(0, 0, 3, 1);
        else ols(0, 0x80000005u, 0, 0, 0, 0, 0);
        step("illegal");
        mk(3, 1, 8);
        step("v3_eos");
        tri_steps(10);
        eol();
        step("eol");
        eol();
        step("eol2");
        tri_steps(20);
        eol();
        step("eol3");
        finish();
    }
    /* The same, then straight to a header; and straight to an End Of List. */
    begin("st_set_hdr", 0x1);
    hdr(GOUR, 0);
    mk(1, 0, 8);
    mk(2, 0, 8);
    ols(0, 0x80000005u, 0, 0, 0, 0, 0);
    step("illegal");
    tri_steps(10);
    eol();
    step("eol");
    finish();
    begin("st_set_eol", 0x1);
    hdr(GOUR, 0);
    mk(1, 0, 8);
    mk(2, 0, 8);
    ols(0, 0x80000005u, 0, 0, 0, 0, 0);
    step("illegal");
    eol();
    step("eol");
    tri_steps(10);
    eol();
    step("eol2");
    finish();

    /* Vertices with no header since the init (after a SOFTRESET); then a triangle. */
    begin("st_vfirst", 0x1);
    mk(1, 1, 8);
    step("v1_eos");
    mk(2, 0, 8);
    step("v2");
    mk(3, 1, 8);
    step("v3_eos");
    tri_steps(10);
    eol();
    step("eol");
    eol();
    step("eol2");
    finish();

    /* Reserved parameter types 3 and 6, before any list and after a triangle. */
    static const uint32_t RES[] = {0x60000000u, 0xC0000000u};
    for(int r = 0; r < 2; r++) {
        for(int after = 0; after < 2; after++) {
            snprintf(name, sizeof name, "st_type%d%s", r ? 6 : 3, after ? "_after" : "");
            begin(name, 0x1);
            if(after) tri_steps(1);
            uint32_t w[8] = {RES[r], 0x3F000501u, 0x3F000502u, 0x3F000503u, 4, 5, 6, 7};
            emit(w, 8);
            step("reserved");
            mk(6, 1, 8);
            step("v6_eos");
            tri_steps(10);
            eol();
            step("eol");
            eol();
            step("eol2");
            tri_steps(20);
            eol();
            step("eol3");
            finish();
        }
    }

    /* Vertices of the wrong size: 64-byte where 32-byte are due (untextured floating colour
       with two volumes), and 32-byte where 64-byte are due (textured). */
    static const struct { const char *name; uint32_t obj; int words; } W[] = {
        {"st_v64_for_32", SHADOW | VOL | GOUR, 16}, {"st_v32_for_64", SHADOW | VOL | TEX | OFFS | GOUR, 8}};
    for(int k = 0; k < 2; k++) {
        begin(W[k].name, 0x1);
        hdr(W[k].obj, 1);
        step("hdr");
        mk(1, 0, W[k].words);
        step("v1");
        mk(2, 0, W[k].words);
        step("v2");
        mk(3, 1, W[k].words);
        step("v3_eos");
        tri_steps(10);
        eol();
        step("eol");
        eol();
        step("eol2");
        finish();
    }

    /* Lists whose blocks are off: a set, and a triangle, into the opaque list when only the
       opaque modifier volume list (0x10), only the translucent (0x100), or the translucent
       and punch-through (0x10100) have blocks. */
    static const uint32_t AL[] = {0x10, 0x100, 0x10100};
    for(int a = 0; a < 3; a++) {
        snprintf(name, sizeof name, "off_set_%lx", (unsigned long)AL[a]);
        begin(name, AL[a]);
        ols(0, 0x80000001u, 1, 0, 1, 0, 0);
        step("set");
        eol();
        step("eol");
        finish();
        snprintf(name, sizeof name, "off_tri_%lx", (unsigned long)AL[a]);
        begin(name, AL[a]);
        tri_steps(1);
        eol();
        step("eol");
        finish();
    }
}

/* Sort-DMA stopped after 0 to 80 reads of SB_SDST; and what 20 reads take. */
static void sort_dma_stops(void) {
    static char name[32];
    static const int NS[] = {0, 2, 5, 10, 20, 40, 80};
    for(int k = 0; k < 7; k++) {
        snprintf(name, sizeof name, "sd_stop_%d", NS[k]);
        begin(name, 0x1);
        for(int i = 0; i < 64; i++) {
            int last = i == 63;
            sd_tri(0x1000 + 0xA0u * i, i & 3, 0, 0xFF000000u + (uint32_t)i * 4, last ? 5 : 4, last ? 2 : 0x1000 + 0xA0u * (i + 1), 0, last);
        }
        R32(SD_TABLE) = 0x1000;
        sd_run(1, 0, NS[k]);
        finish();
    }
    uint32_t t0 = PMCTR1L;
    for(int i = 0; i < 20; i++) (void)SDST;
    uint32_t t1 = PMCTR1L;
    LOG("S sd_reads20 t=%lu\n", (unsigned long)(t1 - t0));
}

int main(void) {
    pvr_init_defaults();
    pvr_wait_ready();
    pvr_scene_begin();
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_list_finish();
    pvr_scene_finish();
    pvr_wait_ready();
    pvr_wait_render_done();
    for(int i = 0; i < 3; i++) vid_waitvbl();

    LOG("H id=%08lx revision=%08lx\n", (unsigned long)ID, (unsigned long)REVISION);
    int old = irq_disable();
    static const uint32_t SAVE[] = {0x124, 0x128, 0x12C, 0x130, 0x13C, 0x140, 0x164};
    uint32_t saved[7];
    for(int i = 0; i < 7; i++) saved[i] = PVR_REG(SAVE[i]);
    object_list_set();
    ols_sweep();
    list_continuation();
    two_volumes();
    sort_dma_words();
    entry_cache();
    continuation_more();
    errors();
    sort_dma();
    input_state();
    sort_dma_stops();
    SOFTRESET = 1;
    SOFTRESET = 0;
    for(int i = 0; i < 7; i++) PVR_REG(SAVE[i]) = saved[i];
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
    (void)CHCR(2);
    CHCR(2) = 0;
    ISTNRM = TA_ENDS | END_CH2;
    ISTERR = 0xFFFFFFFFu;
    irq_restore(old);

#ifdef PRINT_LINES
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
