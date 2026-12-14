/* ta_box_cost: what the tiles of a strip's box cost the TA, by the box's size, the strip's
 * shape and where the strips lie. The earlier probes drew every object in the same tiles
 * (a full-screen quad's tile about 3.2 cycles); hil/tests/ta_strip_cost's strips, each a
 * tile on from the last, cost about 9 a tile in boxes of 36, and games' strips (each
 * somewhere else) more a tile than the model's. This sends k strips of four untextured
 * 32-byte vertices (Strip_Len 6: one part) in one CH2-DMA, the display off, from line 100,
 * and times the DMA's end and the list's end:
 *
 *   BC z=<shape> w=<tiles> h=<tiles> p=<place> k=<strips> d=<d1>,<d2>,<d3> l=<l1>,<l2>,<l3> e=<ISTERR>
 *
 * shape: q, a quad filling the box (both triangles' boxes the whole of it); z, a zigzag
 * from the box's left edge to its right, top to bottom (each triangle's box two thirds
 * of it; ta_strip_cost's); t, as q but a strip of three vertices (one triangle). w, h:
 * the box in tiles. place: s, every strip in the same tiles; m, each a tile on from the
 * last (along the row, then the next row: ta_strip_cost's); r, each a tile on along the
 * same rows; c, each a tile down the same columns. k: each case at two counts, so that
 * the difference is what the strips between cost. e: ISTERR after (an object list
 * overflow would show).
 *
 *   make -C hil/tests/ta_box_cost
 *   hil/tools/spg_fetch.sh hil/tests/ta_box_cost/ta_box_cost.elf log.txt out.txt
 *   grep -a '^BC ' out.txt > hil/hw/ta_box_cost.txt
 *
 * ta_box_cost_emu.elf (make emu) prints the lines instead, for the emulator.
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
#define SPG_STATUS R32(0xA05F810Cu)
#define TA_LIST_INIT R32(0xA05F8144u)

#define END_CH2 (1u << 19)
#define END_OP (1u << 7)

static char logbuf[96 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM. */
#define LIST 0xACE00000u
#define PHYS(a) ((a) & 0x1FFFFFFFu)
#define REPS 3
#define LIMIT 400000u /* polls: about 20 ms */

static uint32_t at;

typedef uint32_t __attribute__((may_alias)) word_t;

static void emit(const void *p, int bytes) {
    const word_t *w = p;
    for(int i = 0; i < bytes / 4; i++) R32(LIST + at + 4 * i) = w[i];
    at += bytes;
}

static void header(void) {
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_col(&c, PVR_LIST_OP_POLY);
    c.gen.culling = PVR_CULLING_NONE;
    c.gen.strip_len = PVR_STRIP_LEN_6;
    pvr_poly_compile(&h, &c);
    emit(&h, 32);
}

static void vertex(int last, float x, float y) {
    union { float f; uint32_t u; } X = {x}, Y = {y}, Z = {1.0f};
    uint32_t w[8] = {last ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, X.u, Y.u, Z.u, 0, 0, 0xFF808080u, 0};
    emit(w, 32);
}

/* Build k strips of the case; the stream's length. */
static uint32_t build(char z, int w, int h, char p, int k) {
    at = 0;
    header();
    int cols = 21 - w, rows = 16 - h;
    int fx = cols > 2 ? 2 : cols - 1, fy = rows > 2 ? 2 : rows - 1;
    for(int i = 0; i < k; i++) {
        int tx = fx, ty = fy;
        if(p == 'm') { int q = i % (cols * rows); tx = q % cols; ty = q / cols; }
        if(p == 'r') tx = i % cols;
        if(p == 'c') ty = i % rows;
        float x0 = tx * 32 + 8, y0 = ty * 32 + 8;
        float x1 = x0 + 32 * (w - 1) + 16, y1 = y0 + 32 * (h - 1) + 16;
        if(z == 'z') {
            for(int j = 0; j < 4; j++) vertex(j == 3, j & 1 ? x1 : x0, y0 + (y1 - y0) * j / 3);
        } else {
            vertex(0, x0, y0);
            vertex(0, x1, y0);
            vertex(z == 't', x0, y1);
            if(z == 'q') vertex(1, x1, y1);
        }
    }
    uint32_t eol[8] = {0};
    emit(eol, 32);
    return at;
}

static void run(uint32_t len, uint32_t *d, uint32_t *l, uint32_t *e) {
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = END_OP | END_CH2;
    while((SPG_STATUS & 0x3FF) == 100) {}
    while((SPG_STATUS & 0x3FF) != 100) {}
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
    *e |= ISTERR;
    ISTNRM = END_OP | END_CH2;
}

static void one(char z, int w, int h, char p) {
    /* About 6,000 tiles in all, so the object lists never overflow. */
    int k = 6000 / (w * h);
    if(k > 384) k = 384;
    if(k < 24) k = 24;
    for(int half = 0; half < 2; half++, k /= 2) {
        uint32_t len = build(z, w, h, p, k), d[REPS], l[REPS], e = 0;
        for(int r = 0; r < REPS; r++) run(len, &d[r], &l[r], &e);
        LOG("BC z=%c w=%d h=%d p=%c k=%d d=%lu,%lu,%lu l=%lu,%lu,%lu e=%lx\n", z, w, h, p, k, d[0], d[1], d[2], l[0], l[1], l[2], e);
    }
}

static const pvr_init_params_t PARAMS = {
    .opb_sizes = { PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16 },
    .vertex_buf_size = 512 * 1024,
    .opb_overflow_count = 3
};

int main(void) {
    pvr_init(&PARAMS);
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
    static const int BOX[][2] = {{1, 1}, {2, 1}, {4, 1}, {8, 1}, {16, 1}, {1, 2}, {1, 4}, {1, 8}, {2, 2}, {4, 2}, {2, 4},
                                 {4, 4}, {8, 4}, {4, 8}, {6, 6}, {8, 8}, {12, 8}, {16, 12}, {20, 15}};
    static const char ZS[] = {'q', 'z', 't'}, PS[] = {'s', 'm', 'r', 'c'};
    for(int zi = 0; zi < 3; zi++) {
        printf("T at %c\n", ZS[zi]);
        for(int pi = 0; pi < 4; pi++)
            for(unsigned b = 0; b < sizeof BOX / sizeof BOX[0]; b++) one(ZS[zi], BOX[b][0], BOX[b][1], PS[pi]);
    }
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
