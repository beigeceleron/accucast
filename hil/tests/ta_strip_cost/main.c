/* ta_strip_cost: what a strip costs the TA, by its parts. hil/tests/ta_game_replay found
 * the model's front end fast on textured 32-byte vertices and its costs at a header, a
 * strip's end and each six-triangle part of a long strip ones the console does not pay
 * (Dead or Alive 2's strips: 4-8 vertices, 1-4 tiles). This sends k strips of one kind in
 * one CH2-DMA (the TA its bottleneck), the display off, and times the DMA's end and the
 * list's end:
 *
 *   SC f=<format> n=<vertices> s=<tiles> h=<0/1> L=<strip_len> k=<strips> d=<d1>,<d2>,<d3> l=<l1>,<l2>,<l3>
 *
 * format: u32 (untextured, packed colour, 32-byte vertices), t32 (textured, packed colour,
 * 32-byte), f64 (textured, float colour, 64-byte); n: vertices a strip (a zigzag from the
 * box's left edge to its right, top to bottom); s: the box's tiles, 1 (16 x 16 pixels in
 * one tile), 2 (48 x 16 over two tiles of a row), 4 (48 x 48 over 2 x 2 tiles), and with
 * Strip_Len 6 8 (4 x 2), 16 (4 x 4), 36 (6 x 6), 64 (8 x 8); h: a header
 * before each strip (1) or one for all (0); L: the headers' Strip_Len (2, KOS's; then 6,
 * 4 and 1 over one or two tiles, one header); k: as many as make about 1,500 lines, each
 * strip in its own place (tiles hold few entries). d: the cycle the DMA was over (ISTNRM
 * bit 19), l: the opaque list's end (bit 7), from the DMA's start; three times each.
 *
 *   make -C hil/tests/ta_strip_cost
 *   hil/tools/spg_fetch.sh hil/tests/ta_strip_cost/ta_strip_cost.elf log.txt out.txt
 *   grep -a '^SC ' out.txt > hil/hw/ta_strip_cost.txt
 *
 * ta_strip_cost_emu.elf (make emu) prints the lines instead, for the emulator.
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
#define C2DSTAT R32(0xA05F6800u)
#define C2DLEN R32(0xA05F6804u)
#define C2DST R32(0xA05F6808u)
#define ISTNRM R32(0xA05F6900u)
#define ISTERR R32(0xA05F6908u)
#define FB_R_CTRL R32(0xA05F8044u)
#define TA_LIST_INIT R32(0xA05F8144u)

#define END_CH2 (1u << 19)
#define END_OP (1u << 7)

static char logbuf[64 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM. */
#define LIST 0xACE00000u
#define PHYS(a) ((a) & 0x1FFFFFFFu)
#define REPS 3
#define LIMIT 400000u /* polls: about 20 ms */
#define LINES 1500

static pvr_ptr_t tex;
static uint32_t at;
/* The headers' Strip_Len: triangles a stored part of a strip holds. */
static int strip_len = 2;

typedef uint32_t __attribute__((may_alias)) word_t;

static void emit(const void *p, int bytes) {
    const word_t *w = p;
    for(int i = 0; i < bytes / 4; i++) R32(LIST + at + 4 * i) = w[i];
    at += bytes;
}

static void header(char f) {
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    if(f == 'u')
        pvr_poly_cxt_col(&c, PVR_LIST_OP_POLY);
    else {
        pvr_poly_cxt_txr(&c, PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565, 8, 8, tex, PVR_FILTER_NONE);
        if(f == 'f') c.fmt.color = PVR_CLRFMT_4FLOATS;
    }
    c.gen.culling = PVR_CULLING_NONE;
    c.gen.strip_len = strip_len == 6 ? PVR_STRIP_LEN_6 : strip_len == 4 ? PVR_STRIP_LEN_4 : strip_len == 1 ? PVR_STRIP_LEN_1 : PVR_STRIP_LEN_2;
    pvr_poly_compile(&h, &c);
    emit(&h, 32);
}

static void vertex(char f, int last, float x, float y) {
    union { float f; uint32_t u; } X = {x}, Y = {y}, Z = {1.0f}, H = {0.5f};
    uint32_t cmd = last ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX;
    if(f == 'f') {
        uint32_t w[16] = {cmd, X.u, Y.u, Z.u, 0, 0, 0, 0, H.u, H.u, H.u, H.u, 0, 0, 0, 0};
        emit(w, 64);
    } else {
        uint32_t w[8] = {cmd, X.u, Y.u, Z.u, 0, 0, 0xFF808080u, 0};
        emit(w, 32);
    }
}

/* Build k strips of the case; the stream's length. */
static int build(char f, int n, int s, int h, int *kp) {
    int lps = n * (f == 'f' ? 2 : 1) + h;
    int k = LINES / lps;
    at = 0;
    if(!h) header(f);
    /* The box: w x hh tiles. */
    int w = s == 1 ? 1 : s == 2 ? 2 : s == 4 ? 2 : s == 8 ? 4 : s == 16 ? 4 : s == 36 ? 6 : 8;
    int hh = s / w;
    int cols = 21 - w, rows = 16 - hh;
    for(int i = 0; i < k; i++) {
        int p = i % (cols * rows), tx = p % cols, ty = p / cols;
        float x0 = tx * 32 + 8, y0 = ty * 32 + 8;
        float x1 = x0 + (w == 1 ? 16 : 32 * (w - 1) + 16), y1 = y0 + (hh == 1 ? 16 : 32 * (hh - 1) + 16);
        if(h) header(f);
        for(int j = 0; j < n; j++)
            vertex(f, j == n - 1, j & 1 ? x1 : x0, y0 + (y1 - y0) * j / (n - 1));
    }
    uint32_t eol[8] = {0};
    emit(eol, 32);
    *kp = k;
    return at;
}

static void run(uint32_t len, uint32_t *d, uint32_t *l) {
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = END_OP | END_CH2;
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
    (void)CHCR(2);
    CHCR(2) = 0;
    SAR(2) = PHYS(LIST);
    DAR(2) = 0;
    TCR(2) = len / 32;
    CHCR(2) = 1u << 12 | 2u << 8 | 1u << 7 | 4u << 4 | 1u;
    C2DSTAT = 0x10000000u;
    C2DLEN = len;
    uint32_t t0 = PMCTR1L;
    C2DST = 1;
    *d = *l = 0;
    for(uint32_t i = 0; i < LIMIT; i++) {
        uint32_t v = ISTNRM, t = PMCTR1L - t0;
        if(!*d && (v & END_CH2)) *d = t;
        if(!*l && (v & END_OP)) *l = t;
        if(*d && *l) break;
    }
    ISTNRM = END_OP | END_CH2;
}

static void one(char f, int n, int s, int h) {
    int k;
    uint32_t len = build(f, n, s, h, &k), d[REPS], l[REPS];
    for(int r = 0; r < REPS; r++) run(len, &d[r], &l[r]);
    LOG("SC f=%c%s n=%d s=%d h=%d L=%d k=%d d=%lu,%lu,%lu l=%lu,%lu,%lu\n", f, f == 'f' ? "64" : "32", n, s, h, strip_len, k, d[0], d[1],
        d[2], l[0], l[1], l[2]);
}

static const pvr_init_params_t PARAMS = {
    .opb_sizes = { PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16 },
    .vertex_buf_size = 512 * 1024,
    .opb_overflow_count = 3
};

int main(void) {
    pvr_init(&PARAMS);
    tex = pvr_mem_malloc(8 * 8 * 2);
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
    uint32_t fb = FB_R_CTRL;
    FB_R_CTRL = fb & ~1u;
    static const char FS[] = {'u', 't', 'f'};
    static const int NS[] = {3, 4, 5, 6, 7, 8, 10, 12, 16};
    static const int SS[] = {1, 2, 4};
    for(int fi = 0; fi < 3; fi++) {
        printf("T at %c\n", FS[fi]);
        for(int h = 0; h < 2; h++)
            for(int si = 0; si < 3; si++)
                for(int ni = 0; ni < 9; ni++) one(FS[fi], NS[ni], SS[si], h);
    }
    /* Strip_Len 6 (Dead or Alive 2's) and 4, 1: one tile, one header for all. */
    static const int LS[] = {6, 4, 1};
    for(int li = 0; li < 3; li++) {
        strip_len = LS[li];
        printf("T at L=%d\n", strip_len);
        for(int fi = 0; fi < 3; fi++)
            for(int si = 0; si < 2; si++)
                for(int ni = 0; ni < 9; ni++) one(FS[fi], NS[ni], SS[si], 0);
    }
    /* Bigger boxes: Strip_Len 6, 4 and 8 vertices. */
    static const int BS[] = {8, 16, 36, 64};
    strip_len = 6;
    printf("T at big\n");
    for(int fi = 0; fi < 3; fi += 2)
        for(int bi = 0; bi < 4; bi++) {
            one(FS[fi], 4, BS[bi], 0);
            one(FS[fi], 8, BS[bi], 0);
        }
    strip_len = 2;
    FB_R_CTRL = fb;
    (void)CHCR(2);
    CHCR(2) = 0;
    ISTNRM = END_OP | END_CH2;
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
