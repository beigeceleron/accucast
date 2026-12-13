/* ta_clip_time: when a user clip change reaches the Tile Accelerator's binning. The TA
 * registers a large polygon in its tiles one after another (row-major), while the CPU's
 * next parameters are already being read: a header that changes the user clip mode, or
 * a user clip parameter, applies to the tiles not yet registered (pvr_suite's user_clip).
 *
 * Each case sends, by store queue from the operand cache, a user clip parameter, an
 * opaque header and one full-screen polygon; waits until `d` CPU cycles after the last
 * PREF (busy loop on performance counter 1, interrupts off); sends the change and an End
 * Of List; waits for the opaque list's end; and reads the object lists back:
 *
 *   DC <kind> <shape> [off] d=<d> g=<g1>,<g2>,<g3> n=<n1>,<n2>,<n3> f=<f1>,<f2>,<f3>
 *      m=<m1>,<m2>,<m3> [b=<bits>]
 *
 * kind:  mode  rect (0,0)-(19,14), header clip off; change: header clip outside
 *        rect  rect (19,14)-(19,14), header clip outside; change: rect (0,0)-(19,14)
 *        in    rect (3,2)-(12,9), header clip off; change: header clip inside
 * shape: quad (two-triangle strip, 0,0-640,480), tri (one triangle (0,480) (320,0)
 *        (640,480): its box is the whole screen), two (the quad's triangles as two
 *        strips), half (one triangle, box 10 x 15 tiles), six (a strip of six triangles
 *        across the screen, Strip_Len 6)
 * off:   the display not reading the framebuffer (FB_R_CTRL bit 0 clear)
 * g: the cycles from the last PREF of the polygon to the first store of the change;
 * n: tiles the polygon's records are registered in (summed); f: row-major index of the
 * first tile the first record is not in (300 if none); m: triangles registered over all
 * tiles (an array entry's count, a strip entry's mask); b (first repeat): the tiles, 15 rows of 20 bits, 5 hex digits a row.
 *
 *   DK <r> rec=<i> off=<word offset> n=<tiles> b=<bits>
 *
 * pvr_suite's user_clip scene sent by KOS (pvr_prim, interrupts on, as the suite does),
 * three times: the tiles each of its records is registered in.
 *
 *   make -C hil/tests/ta_clip_time
 *   hil/tools/spg_fetch.sh hil/tests/ta_clip_time/ta_clip_time.elf log.txt out.txt
 *   grep -a '^D[CK] ' out.txt > hil/hw/ta_clip_time.txt
 *
 * ta_clip_time_emu.elf prints the lines instead, for the emulator.
 *
 * Each case's sends start as SPG_STATUS turns to a new line from 101 to 400 (since
 * 2026-12-13: before, wherever the frame was, and the display's fetches, which hold
 * strips, fell differently).
 */
#include <kos.h>
#include <dc/pvr.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "util.h"

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define PMCTR1L R32(0xFF100008u)
#define PMCR1 (*(volatile uint16_t *)0xFF000084u)
#define QACR0 R32(0xFF000038u)
#define QACR1 R32(0xFF00003Cu)
#define ISTNRM R32(0xA05F6900u)
#define ISTERR R32(0xA05F6908u)
#define TA_OL_BASE R32(0xA05F8124u)
#define TA_GLOB_TILE_CLIP R32(0xA05F813Cu)
#define TA_ALLOC_CTRL R32(0xA05F8140u)
#define TA_LIST_INIT R32(0xA05F8144u)
#define TA_ISP_BASE R32(0xA05F8128u)
#define END_OP (1u << 7)
#define VRAM32 0xA5000000u

static char logbuf[128 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

#define REPS 3
#define LIST 0xACE00000u /* the stream, written through P2 */

static const pvr_init_params_t P_OP_TR = {
    { PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    512 * 1024, 0, 0, 0, 3, 0
};

/* ---------------------------------------------------------------- reading the lists */

/* Tiles of the screen (20 x 15), per record (by the entry's word offset): bit t. */
#define TILES 300
#define RECS 8
static uint32_t rec_off[RECS];
static uint32_t rec_bits[RECS][(TILES + 31) / 32];
static int nrec;
/* Triangles registered, over all tiles: an array entry's count, a strip entry's mask. */
static uint32_t tris;

static void read_lists(void) {
    uint32_t ol = TA_OL_BASE & 0x00FFFFFCu, alloc = TA_ALLOC_CTRL;
    static const uint32_t SZ[4] = {0, 8, 16, 32};
    uint32_t words = SZ[alloc & 3];
    nrec = 0;
    tris = 0;
    memset(rec_bits, 0, sizeof rec_bits);
    for(uint32_t t = 0; t < TILES; t++) {
        uint32_t a = ol + 4 * words * t;
        for(int i = 0; i < 64; i++) {
            uint32_t e = R32(VRAM32 + a);
            if(e >> 28 == 0xF) break;
            if(e >> 29 == 7) { a = e & 0x00FFFFFCu; continue; }
            tris += e >> 31 ? ((e >> 25) & 0xF) + 1 : (uint32_t)__builtin_popcount((e >> 25) & 0x3F);
            uint32_t off = e & 0x1FFFFF;
            int r = 0;
            while(r < nrec && rec_off[r] != off) r++;
            if(r == nrec) {
                if(nrec == RECS) break;
                rec_off[nrec++] = off;
            }
            rec_bits[r][t / 32] |= 1u << (t % 32);
            a += 4;
        }
    }
}

static int rec_n(int r) {
    int n = 0;
    for(int t = 0; t < TILES; t++) n += rec_bits[r][t / 32] >> (t % 32) & 1;
    return n;
}

static int rec_first_out(int r) {
    for(int t = 0; t < TILES; t++)
        if(!(rec_bits[r][t / 32] >> (t % 32) & 1)) return t;
    return TILES;
}

static void log_bits(const uint32_t *bits) {
    LOG(" b=");
    for(int y = 0; y < 15; y++) {
        uint32_t row = 0;
        for(int x = 0; x < 20; x++) {
            int t = y * 20 + x;
            row = row << 1 | (bits[t / 32] >> (t % 32) & 1);
        }
        LOG("%05lx%s", row, y < 14 ? "." : "");
    }
}

/* ---------------------------------------------------------------- the stream */

static void put(uint32_t at, const void *w) {
    for(int i = 0; i < 8; i++) R32(LIST + at + 4 * i) = ((const uint32_t *)w)[i];
}

static void clip_param(uint32_t at, int x0, int y0, int x1, int y1) {
    pvr_poly_hdr_t c;
    memset(&c, 0, sizeof c);
    c.cmd = PVR_CMD_USERCLIP;
    c.start_x = x0; c.start_y = y0; c.end_x = x1; c.end_y = y1;
    put(at, &c);
}

static int strip_len = PVR_STRIP_LEN_2;

static void header(uint32_t at, int mode) {
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.clip_mode = mode;
    c.gen.strip_len = strip_len;
    pvr_poly_hdr_t h;
    pvr_poly_compile(&h, &c);
    put(at, &h);
}

static void vert(uint32_t at, int last, float x, float y) {
    union { float f; uint32_t u; } X = {x}, Y = {y}, Z = {0.5f};
    uint32_t w[8] = {last ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, X.u, Y.u, Z.u, 0, 0, 0xFF808080u, 0};
    put(at, w);
}

/* Lines: [0, a) the clip, header and polygon; [a, b) the change; [b, b+32) End Of List. */
static uint32_t len_a, len_b;

static void build(const char *kind, const char *shape) {
    uint32_t at = 0;
    if(kind[0] == 'm') { clip_param(at, 0, 0, 19, 14); at += 32; header(at, PVR_USERCLIP_DISABLE); }
    else if(kind[0] == 'r') { clip_param(at, 19, 14, 19, 14); at += 32; header(at, PVR_USERCLIP_OUTSIDE); }
    else { clip_param(at, 3, 2, 12, 9); at += 32; header(at, PVR_USERCLIP_DISABLE); }
    at += 32;
    if(shape[0] == 'q') {
        vert(at, 0, 0, 480); at += 32;
        vert(at, 0, 0, 0); at += 32;
        vert(at, 0, 640, 480); at += 32;
        vert(at, 1, 640, 0); at += 32;
    } else if(shape[0] == 't' && shape[1] == 'w') {
        /* the quad's two triangles as two strips */
        vert(at, 0, 0, 480); at += 32;
        vert(at, 0, 0, 0); at += 32;
        vert(at, 1, 640, 480); at += 32;
        vert(at, 0, 0, 0); at += 32;
        vert(at, 0, 640, 480); at += 32;
        vert(at, 1, 640, 0); at += 32;
    } else if(shape[0] == 'h') {
        /* one triangle, box 10 x 15 tiles */
        vert(at, 0, 0, 480); at += 32;
        vert(at, 0, 160, 0); at += 32;
        vert(at, 1, 320, 480); at += 32;
    } else if(shape[0] == 's') {
        /* a strip of six triangles across the screen (header Strip_Len 6) */
        for(int i = 0; i < 8; i++) {
            vert(at, i == 7, (float)((i / 2) * 640 / 3), (i & 1) ? 0.0f : 480.0f);
            at += 32;
        }
    } else {
        vert(at, 0, 0, 480); at += 32;
        vert(at, 0, 320, 0); at += 32;
        vert(at, 1, 640, 480); at += 32;
    }
    len_a = at;
    if(kind[0] == 'm') header(at, PVR_USERCLIP_OUTSIDE);
    else if(kind[0] == 'r') clip_param(at, 0, 0, 19, 14);
    else header(at, PVR_USERCLIP_INSIDE);
    at += 32;
    len_b = at;
    uint32_t eol[8] = {0};
    put(at, eol);
}

static inline void sq_line(volatile uint32_t *q, const uint32_t *s) {
    q[0] = s[0]; q[1] = s[1]; q[2] = s[2]; q[3] = s[3];
    q[4] = s[4]; q[5] = s[5]; q[6] = s[6]; q[7] = s[7];
    __asm__ volatile("pref @%0" : : "r"(q) : "memory");
}

/* Send [0, a), wait until d cycles after its last PREF, send the rest; the gap. */
static uint32_t __attribute__((noinline)) send_split(uint32_t src, uint32_t d) {
    QACR0 = 4 << 2;
    QACR1 = 4 << 2;
    volatile uint32_t *q = (volatile uint32_t *)0xE0000000u;
    const uint32_t *s = (const uint32_t *)src;
    uint32_t i = 0;
    for(; i < len_a; i += 32, s += 8, q += 8) sq_line(q, s);
    uint32_t t = PMCTR1L, t1;
    while((t1 = PMCTR1L) - t < d)
        ;
    for(; i < len_b + 32; i += 32, s += 8, q += 8) sq_line(q, s);
    return t1 - t;
}

/* Every TA case starts as SPG_STATUS turns to a new line from 101 to 400, inside the
 * picture's lines (VGA 40-519), so that the display's fetches, which hold the TA's strips
 * (ta_strip_phase), meet it at the same place in a line on the console and in the
 * emulator. (Not one line: its 3,288 cases would wait a frame each.) */
#define SPG_STATUS_AT R32(0xA05F810Cu)
static void at_line(void) {
    uint32_t l;
    do l = SPG_STATUS_AT & 0x3FF; while(l < 100 || l >= 400);
    while((SPG_STATUS_AT & 0x3FF) == l) {}
}

static void ta_init(void) {
    at_line();
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = END_OP;
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
}

static void wait_op(void) {
    for(uint32_t i = 0; i < 200000u && !(ISTNRM & END_OP); i++)
        ;
    ISTNRM = END_OP;
}

#define FB_R_CTRL R32(0xA05F8044u)
static int display_off;

static void clip_case(const char *kind, const char *shape, uint32_t d) {
    uint32_t g[REPS], n[REPS], f[REPS], m[REPS];
    static uint32_t first[(TILES + 31) / 32];
    strip_len = shape[0] == 's' ? PVR_STRIP_LEN_6 : PVR_STRIP_LEN_2;
    build(kind, shape);
    uint32_t src = LIST - 0x20000000u;
    for(int r = 0; r < REPS; r++) {
        for(uint32_t i = 0; i < len_b + 32; i += 32) __asm__ volatile("ocbi @%0" : : "r"(src + i) : "memory");
        for(uint32_t i = 0; i < len_b + 32; i += 4) (void)R32(src + i);
        ta_init();
        g[r] = send_split(src, d);
        wait_op();
        read_lists();
        n[r] = 0;
        for(int i = 0; i < nrec; i++) n[r] += rec_n(i);
        f[r] = nrec ? rec_first_out(0) : 0;
        m[r] = tris;
        if(r == 0) {
            if(nrec) memcpy(first, rec_bits[0], sizeof first);
            else memset(first, 0, sizeof first);
        }
    }
    LOG("DC %s %s%s d=%lu g=%lu,%lu,%lu n=%lu,%lu,%lu f=%lu,%lu,%lu", kind, shape, display_off ? " off" : "", d, g[0], g[1], g[2], n[0], n[1], n[2],
        f[0], f[1], f[2]);
    LOG(" m=%lu,%lu,%lu", m[0], m[1], m[2]);
    if(kind[0] == 'i') log_bits(first);
    LOG("\n");
}

/* pvr_suite's draw_user_clip, as it is there. */
static void draw_user_clip(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad4(0, 0, 640, 480, 0.01f, 0xFF202020, 0xFF202060, 0xFF206020, 0xFF602020);
    pvr_poly_hdr_t clip;
    memset(&clip, 0, sizeof(clip));
    clip.cmd = PVR_CMD_USERCLIP;
    clip.start_x = 3; clip.start_y = 2; clip.end_x = 12; clip.end_y = 9;
    send_hdr(&clip);
    c.gen.clip_mode = PVR_USERCLIP_INSIDE;
    send_cxt(&c);
    tri(0, 470, 300, 0, 620, 470, 0.5f, 0xFFFF0000, 0xFF00FF00, 0xFF0000FF);
    c.gen.clip_mode = PVR_USERCLIP_OUTSIDE;
    send_cxt(&c);
    quad(100, 100, 560, 400, 0.4f, 0, 0, 0, 0, 0xFFFFFF00, 0);
    c.gen.clip_mode = PVR_USERCLIP_DISABLE;
    send_cxt(&c);
    quad(280, 200, 360, 280, 0.9f, 0, 0, 0, 0, 0xFFFFFFFF, 0);
    pvr_list_finish();
}

static void kos_case(int r) {
    pvr_wait_ready();
    pvr_scene_begin();
    draw_user_clip();
    pvr_scene_finish();
    pvr_wait_ready();
    read_lists();
    for(int i = 0; i < nrec; i++) {
        LOG("DK %d rec=%d off=%lx n=%d", r, i, rec_off[i], rec_n(i));
        log_bits(rec_bits[i]);
        LOG("\n");
    }
}

int main(void) {
    pvr_init(&P_OP_TR);
    hil_ta_set_lists(&P_OP_TR);
    pvr_set_bg_color(0, 0, 0);
    for(int r = 0; r < REPS; r++) kos_case(r);
    pvr_wait_render_done();
    for(int i = 0; i < 3; i++) vid_waitvbl();
    printf("T clip=%08lx alloc=%08lx ol=%08lx\n", TA_GLOB_TILE_CLIP, TA_ALLOC_CTRL, TA_OL_BASE);

    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    static const char *KIND[] = {"mode", "rect", "in"};
    static const char *SHAPE[] = {"quad", "tri"};
    for(int k = 0; k < 3; k++)
        for(int s = 0; s < 2; s++)
            for(uint32_t d = 0; d <= 1600; d += 20) clip_case(KIND[k], SHAPE[s], d);
    /* Is the quad's slowness the display's reads of texture memory, or its triangles? */
    static const char *MORE[] = {"quad", "tri", "two", "half", "six"};
    uint32_t fb = FB_R_CTRL;
    for(display_off = 0; display_off < 2; display_off++) {
        FB_R_CTRL = display_off ? fb & ~1u : fb;
        for(int s = 0; s < 5; s++)
            for(uint32_t d = 0; d <= 1200; d += 20) clip_case("mode", MORE[s], d);
    }
    FB_R_CTRL = fb;
    ISTNRM = 0xFFFFFFFFu & ~(1u << 30 | 1u << 31);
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
