/* ta_ol_addr: what a strip's object list entries cost the TA by where in VRAM they go.
 * hil/tests/ta_box_cost found strips cheapest all in the same tiles and dearer when each
 * lies elsewhere, more so a tile row on than a tile along the row, and less once the
 * tiles' lists have gone on into newly linked blocks (which lie side by side): the cost
 * of a write follows its address. This sets the TA's registers itself (the opaque list
 * only) and sends k strips of four untextured 32-byte vertices (Strip_Len 6: one part),
 * each w tiles of one tile row, in one CH2-DMA, the display off, from line 100:
 *
 *   OA L=<layout> q=<sequence> w=<tiles> k=<strips> d=<d1>,<d2>,<d3> l=<l1>,<l2>,<l3> e=<ISTERR>
 *
 * layout: where the parameters (TA_ISP_BASE) and the object lists (TA_OL_BASE) are, and
 * the entries a block holds (LAYOUTS below). sequence: where strip i lies.
 *   S        every strip at tile (0, 0);
 *   H<d>     along tile row 0, d tiles on each strip, 20/d places;
 *   V<m>_<n> n tile rows m apart in turn (rows 0, m, 2m, ...), and along the row w
 *            tiles on after each round, so that no tile takes more entries than its first
 *            block holds;
 *   F<m>_<n> the same at x = 0 only: 15 strips a row (a block's entries).
 * k: each case at two counts; the difference is what the strips between cost. No case
 * but S links a block.
 *
 *   make -C hil/tests/ta_ol_addr
 *   hil/tools/spg_fetch.sh hil/tests/ta_ol_addr/ta_ol_addr.elf log.txt out.txt
 *   grep -a '^OA ' out.txt > hil/hw/ta_ol_addr.txt
 *
 * ta_ol_addr_emu.elf (make emu) prints the lines instead, for the emulator.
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
#define PVR_REG(off) R32(0xA05F8000u + (off))
#define FB_R_CTRL PVR_REG(0x044)
#define SPG_STATUS PVR_REG(0x10C)
#define TA_OL_BASE PVR_REG(0x124)
#define TA_ISP_BASE PVR_REG(0x128)
#define TA_OL_LIMIT PVR_REG(0x12C)
#define TA_ISP_LIMIT PVR_REG(0x130)
#define TA_GLOB_TILE_CLIP PVR_REG(0x13C)
#define TA_ALLOC_CTRL PVR_REG(0x140)
#define TA_LIST_INIT PVR_REG(0x144)
#define TA_NEXT_OPB_INIT PVR_REG(0x164)

#define END_CH2 (1u << 19)
#define END_OP (1u << 7)

static char logbuf[192 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* The stream, written through P2 12 MB into RAM. */
#define LIST 0xACE00000u
#define PHYS(a) ((a) & 0x1FFFFFFFu)
#define REPS 3
#define LIMIT 400000u /* polls: about 20 ms */

typedef struct { char name; uint32_t isp, ol; int code; } layout_t;
/* code: TA_ALLOC_CTRL's size of the opaque list's blocks, 1 8 words, 2 16, 3 32. */
static const layout_t LAYOUTS[] = {
    {'A', 0x000000, 0x080000, 2}, /* KOS's with a 512 KB vertex buffer */
    {'B', 0x000000, 0x200000, 2},
    {'C', 0x000000, 0x400000, 2},
    {'D', 0x200000, 0x080000, 2},
    {'E', 0x000000, 0x080200, 2},
    {'F', 0x000000, 0x080000, 3},
    {'G', 0x000000, 0x080000, 1},
    {'H', 0x100000, 0x180000, 2},
    {'I', 0x000000, 0x100000, 2},
};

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

/* Sequence kind q ('S', 'H', 'V', 'F') with its numbers m, n: strip i's tile. */
static void place(char q, int m, int n, int w, int i, int *tx, int *ty) {
    *tx = *ty = 0;
    if(q == 'H') *tx = (i % (20 / m)) * m;
    if(q == 'V' || q == 'F') *ty = (i % n) * m;
    if(q == 'V') *tx = ((i / n) % (20 / w)) * w;
}

static uint32_t build(char q, int m, int n, int w, int k) {
    at = 0;
    header();
    for(int i = 0; i < k; i++) {
        int tx, ty;
        place(q, m, n, w, i, &tx, &ty);
        float x0 = tx * 32 + 8, y0 = ty * 32 + 8, x1 = x0 + 32 * (w - 1) + 16, y1 = y0 + 16;
        vertex(0, x0, y0);
        vertex(0, x1, y0);
        vertex(0, x0, y1);
        vertex(1, x1, y1);
    }
    uint32_t eol[8] = {0};
    emit(eol, 32);
    return at;
}

static void run(const layout_t *L, uint32_t len, uint32_t *d, uint32_t *l, uint32_t *e) {
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = END_OP | END_CH2;
    TA_OL_BASE = L->ol;
    TA_ISP_BASE = L->isp;
    TA_OL_LIMIT = L->ol + 0x60000;
    TA_ISP_LIMIT = L->isp + 0x80000;
    TA_NEXT_OPB_INIT = L->ol + 300 * (16u << L->code);
    TA_ALLOC_CTRL = L->code;
    TA_GLOB_TILE_CLIP = 14u << 16 | 19u;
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

static void one(const layout_t *L, char q, int m, int n, int w) {
    /* The entries a block holds before it links another. */
    int cap = (4 << L->code) - 1;
    int k = q == 'S' ? 240 : q == 'H' ? cap * (20 / m) : q == 'V' ? cap * n * (20 / w) : cap * n;
    if(q == 'H' && w > m) return;
    if(k > 240) k = 240;
    for(int half = 0; half < 2; half++, k /= 2) {
        uint32_t len = build(q, m, n, w, k), d[REPS], l[REPS], e = 0;
        for(int r = 0; r < REPS; r++) run(L, len, &d[r], &l[r], &e);
        LOG("OA L=%c q=%c%d_%d w=%d k=%d d=%lu,%lu,%lu l=%lu,%lu,%lu e=%lx\n", L->name, q, m, n, w, k, d[0], d[1], d[2], l[0], l[1], l[2], e);
    }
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

    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    uint32_t fb = FB_R_CTRL;
    static const uint32_t SAVE[] = {0x124, 0x128, 0x12C, 0x130, 0x13C, 0x140, 0x164};
    uint32_t saved[7];
    for(int i = 0; i < 7; i++) saved[i] = PVR_REG(SAVE[i]);
    FB_R_CTRL = fb & ~1u;
    static const int HS[] = {1, 2, 4, 5, 10};
    static const int VS[][2] = {{1, 2}, {2, 2}, {4, 2}, {7, 2}, {14, 2}, {1, 4}, {1, 8}, {1, 15}, {2, 7}, {4, 3}};
    static const int WS[] = {1, 2, 4};
    for(unsigned li = 0; li < sizeof LAYOUTS / sizeof LAYOUTS[0]; li++) {
        const layout_t *L = &LAYOUTS[li];
        printf("T at %c\n", L->name);
        for(int wi = 0; wi < 3; wi++) {
            int w = WS[wi];
            one(L, 'S', 0, 0, w);
            for(int i = 0; i < 5; i++) one(L, 'H', HS[i], 0, w);
            for(int i = 0; i < 10; i++) one(L, 'V', VS[i][0], VS[i][1], w);
            for(int i = 0; i < 10; i++) one(L, 'F', VS[i][0], VS[i][1], w);
        }
    }
    FB_R_CTRL = fb;
    for(int i = 0; i < 7; i++) PVR_REG(SAVE[i]) = saved[i];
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
