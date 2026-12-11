/* pvr_timing: how long the PowerVR2 takes to render, one cost at a time (PLAN.md steps
 * 2.5-2.6). Each scene is submitted through KOS for a few frames (hil_render_frames),
 * then STARTRENDER is written again and the CPU's cycle counter times it to each of
 * the three render-done bits (ISTNRM bits 0-2: video, ISP, TSP), with interrupts off:
 *  - REPS times starting at raster line LINE0 with the display on, and REPS with the
 *    display's framebuffer read off (FB_R_CTRL bit 0 clear);
 *  - for the scenes marked so, once at every 20th raster line, display on and off.
 * The records go to RAM (dcload output stalls), fetched with dc-tool-ip -d:
 *  S <scene> <description>
 *  R <scene> <display 0/1> <line> <rep> <video> <isp> <tsp>    (cycles; 0: not seen)
 *  M <scene> maxline <n> frame <cycles> lines100 <cycles> field <seen> <two rasters' bits> ...
 *    (round 13: the raster of the scene's video mode as measured, and its registers)
 *  D <address> <bytes>, T done  (printed; built with PRINT, for the emulator, the records too)
 */
#include <kos.h>
#include <stdio.h>
#include <stdarg.h>
#include "util.h"
#include "hil_capture.h"

#define REPS 4
#define LINE0 40
#define SPG_STATUS (*(volatile uint32_t *)0xA05F810C)
#define FB_R_CTRL (*(volatile uint32_t *)0xA05F8044)
#define ISTNRM (*(volatile uint32_t *)0xA05F6900)
#define DONE_MASK 7u
#define PC1H (*(volatile uint32_t *)0xFF100004)
#define PC1L (*(volatile uint32_t *)0xFF100008)

static char out_mem[256 * 1024];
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

/* Wait (interrupts off) until the raster is at line `line` (SPG_STATUS bits 9:0). */
static void wait_line(int line) {
    while((int)(SPG_STATUS & 0x3FF) == line) {}
    while((int)(SPG_STATUS & 0x3FF) != line) {}
}

static void time_one(const char *name, int display, int line, int rep) {
    uint32_t t[3] = {0, 0, 0}, seen = 0;
    int old = irq_disable();
    uint32_t fb = FB_R_CTRL;
    if(!display) FB_R_CTRL = fb & ~1u;
    ISTNRM = DONE_MASK;
    wait_line(line);
    uint64_t t0 = now();
    PVR_REG_W(0x014, 0xFFFFFFFFu); /* STARTRENDER */
    for(;;) {
        uint32_t v = ISTNRM & DONE_MASK;
        uint32_t c = (uint32_t)(now() - t0);
        for(int b = 0; b < 3; b++)
            if((v & (1u << b)) && !(seen & (1u << b))) { t[b] = c; seen |= 1u << b; }
        if(seen == DONE_MASK || (t[2] && c > t[2] + 2000000u) || c > 800000000u) break;
    }
    ISTNRM = DONE_MASK;
    FB_R_CTRL = fb;
    irq_restore(old);
    outf("R %s %d %d %d %lu %lu %lu\n", name, display, line, rep, (unsigned long)t[0], (unsigned long)t[1], (unsigned long)t[2]);
}

/* ---- scenes ---- */
static int arg; /* the scene's parameter */
static pvr_ptr_t tex;
static int tex_fmt, tex_w, tex_filter;

static const pvr_init_params_t P_OP_TR = {
    { PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_0 }, 1024 * 1024, 0, 0, 0, 3, 0 };
static const pvr_init_params_t P_ALL = {
    { PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16 }, 1024 * 1024, 0, 0, 0, 3, 0 };
static const pvr_init_params_t P_BIG_TR = {
    { PVR_BINSIZE_32, PVR_BINSIZE_0, PVR_BINSIZE_32, PVR_BINSIZE_0, PVR_BINSIZE_0 }, 1024 * 1024, 0, 0, 0, 3, 0 };
static const pvr_init_params_t P_BIG = {
    { PVR_BINSIZE_32, PVR_BINSIZE_0, PVR_BINSIZE_0, PVR_BINSIZE_0, PVR_BINSIZE_0 }, 1024 * 1024, 0, 0, 0, 3, 0 };

static void no_setup(void) {}
static void draw_empty(void) {}

static uint32_t col(int i) { return 0xFF000000u | ((uint32_t)(0x203040 + 0x1F2D3B * i) & 0xFFFFFF); }

/* arg full-screen opaque quads, back to front (each nearer than the last). */
static void draw_op_layers(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    for(int i = 0; i < arg; i++) quad(0, 0, 640, 480, 1.0f + i, 0, 0, 0, 0, col(i), 0);
    pvr_list_finish();
}
/* The same, front to back (each further: hidden by the first). */
static void draw_op_layers_ftb(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    for(int i = 0; i < arg; i++) quad(0, 0, 640, 480, 100.0f - i, 0, 0, 0, 0, col(i), 0);
    pvr_list_finish();
}
/* A grid of arg x arg pixel opaque quads over the screen. */
static void draw_op_grid(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    int i = 0;
    for(int y = 0; y < 480; y += arg)
        for(int x = 0; x < 640; x += arg) quad(x, y, x + arg, y + arg, 1.0f, 0, 0, 0, 0, col(i++), 0);
    pvr_list_finish();
}
/* One opaque quad arg pixels square at the top left (the rest background). */
static void draw_op_square(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, arg, arg, 1.0f, 0, 0, 0, 0, col(1), 0);
    pvr_list_finish();
}
/* An opaque backdrop and arg full-screen translucent quads (autosort). */
static void draw_tr_layers(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 1.0f, 0, 0, 0, 0, col(0), 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    pvr_poly_cxt_t t = cx_col(PVR_LIST_TR_POLY);
    send_cxt(&t);
    for(int i = 0; i < arg; i++) quad(0, 0, 640, 480, 2.0f + i, 0, 0, 0, 0, (col(i + 1) & 0xFFFFFF) | 0x80000000u, 0);
    pvr_list_finish();
}
/* An opaque backdrop and arg full-screen punch-through quads (textured with a cutout). */
static void setup_pt(void) { tex = tex16(64, 64, 1, pat_1555_cutout); }
static void draw_pt_layers(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 1.0f, 0, 0, 0, 0, col(0), 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_PT_POLY);
    pvr_poly_cxt_t t = cx_txr(PVR_LIST_PT_POLY, PVR_TXRFMT_ARGB1555 | PVR_TXRFMT_TWIDDLED, 64, 64, tex, PVR_FILTER_NONE);
    send_cxt(&t);
    for(int i = 0; i < arg; i++) quad(0, 0, 640, 480, 2.0f + i, 0, 0, 10, 7.5f, 0xFFFFFFFF, 0);
    pvr_list_finish();
}
/* One full-screen opaque textured quad, the texture 1:1 (tex_w pixels repeated). */
static void setup_tex(void) {
    switch(arg) {
    case 0: tex = tex16(256, 256, 1, pat_565_grid); tex_fmt = PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED; tex_w = 256; break;
    case 1: tex = tex16(256, 256, 0, pat_565_grid); tex_fmt = PVR_TXRFMT_RGB565 | PVR_TXRFMT_NONTWIDDLED; tex_w = 256; break;
    case 2: tex = tex16(256, 256, 1, pat_4444_gradient); tex_fmt = PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED; tex_w = 256; break;
    case 3: tex = texpal(256, 256, 8); tex_fmt = PVR_TXRFMT_PAL8BPP | PVR_TXRFMT_8BPP_PAL(0); tex_w = 256; break;
    case 4: tex = texpal(256, 256, 4); tex_fmt = PVR_TXRFMT_PAL4BPP | PVR_TXRFMT_4BPP_PAL(0); tex_w = 256; break;
    case 5: tex = texvq(256, 256, 0); tex_fmt = PVR_TXRFMT_RGB565 | PVR_TXRFMT_VQ_ENABLE | PVR_TXRFMT_TWIDDLED; tex_w = 256; break;
    case 6: tex = tex16(8, 8, 1, pat_565_grid); tex_fmt = PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED; tex_w = 8; break;
    }
    if(arg == 3 || arg == 4) {
        pvr_set_pal_format(PVR_PAL_RGB565);
        for(int i = 0; i < 256; i++) pvr_set_pal_entry(i, (uint32_t)(i * 0x0101) & 0xFFFF);
    }
}
static void draw_tex(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t t = cx_txr(PVR_LIST_OP_POLY, tex_fmt, tex_w, tex_w, tex, tex_filter);
    send_cxt(&t);
    quad(0, 0, 640, 480, 1.0f, 0, 0, 640.0f / tex_w, 480.0f / tex_w, 0xFFFFFFFF, 0);
    pvr_list_finish();
}
static void draw_tex_bilinear(void) { tex_filter = PVR_FILTER_BILINEAR; draw_tex(); tex_filter = PVR_FILTER_NONE; }

/* One translucent quad arg pixels square at the top left over the opaque backdrop. */
static void draw_tr_square(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 1.0f, 0, 0, 0, 0, col(0), 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    pvr_poly_cxt_t t = cx_col(PVR_LIST_TR_POLY);
    send_cxt(&t);
    quad(0, 0, arg, arg, 2.0f, 0, 0, 0, 0, 0x80FFFFFFu, 0);
    pvr_list_finish();
}
/* arg 1x1-pixel opaque quads in every tile (spread over it), and nothing else: list
   entries with almost no coverage. */
static void draw_op_dots(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    int step = arg == 1 ? 32 : arg == 4 ? 16 : 8; /* 1, 4 or 16 a tile */
    int i = 0;
    for(int y = 0; y < 480; y += step)
        for(int x = 0; x < 640; x += step) quad(x + 3, y + 3, x + 4, y + 4, 1.0f, 0, 0, 0, 0, col(i++), 0);
    pvr_list_finish();
}
/* One opaque textured quad arg pixels square at the top left, 256x256 565 twiddled 1:1. */
static void setup_tex_square(void) { tex = tex16(256, 256, 1, pat_565_grid); }
static void draw_tex_square(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t t = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256, tex, PVR_FILTER_NONE);
    send_cxt(&t);
    quad(0, 0, arg, arg, 1.0f, 0, 0, arg / 256.0f, arg / 256.0f, 0xFFFFFFFF, 0);
    pvr_list_finish();
}
/* Full-screen, a 565 twiddled texture arg pixels square, repeated 1:1 (point; arg >= 1024
   means 1024 with bilinear). */
static void setup_tex_size(void) { int w = arg & 2047; if(w > 1024) w = 1024; tex = tex16(w, w, 1, pat_565_grid); }
static void draw_tex_size(void) {
    int w = arg & 2047, bil = arg >= 4096;
    if(w > 1024) w = 1024;
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t t = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, w, w, tex, bil ? PVR_FILTER_BILINEAR : PVR_FILTER_NONE);
    send_cxt(&t);
    quad(0, 0, 640, 480, 1.0f, 0, 0, 640.0f / w, 480.0f / w, 0xFFFFFFFF, 0);
    pvr_list_finish();
}
/* An opaque backdrop and arg full-screen punch-through quads with no cut-out (all alpha). */
static uint16_t pat_1555_solid(int x, int y, int w, int h) { (void)x; (void)y; (void)w; (void)h; return 0xFC00 | 0x1F; }
static void setup_pt_solid(void) { tex = tex16(64, 64, 1, pat_1555_solid); }

/* Round 3: n quads (1, 4 or 16) of size x size pixels in every tile, each one pixel into
   its cell (cells of 32, 16 or 8), touching no tile edge; list = opaque or translucent
   (over an opaque backdrop), tri: each quad a lone triangle (its lower-left half) instead,
   tex: textured (256x256 565 twiddled, 1:1). */
static int cell_n, cell_s, cell_list, cell_tri, cell_tex;
static void draw_cells(void) {
    int step = cell_n == 1 ? 32 : cell_n == 4 ? 16 : 8;
    if(cell_list == PVR_LIST_TR_POLY) {
        pvr_list_begin(PVR_LIST_OP_POLY);
        pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
        send_cxt(&c);
        quad(0, 0, 640, 480, 1.0f, 0, 0, 0, 0, col(0), 0);
        pvr_list_finish();
    }
    pvr_list_begin(cell_list);
    pvr_poly_cxt_t c = cell_tex ? cx_txr(cell_list, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256, tex, PVR_FILTER_NONE) : cx_col(cell_list);
    send_cxt(&c);
    int i = 0;
    uint32_t a = cell_list == PVR_LIST_TR_POLY ? 0x80000000u : 0xFF000000u;
    for(int y = 0; y < 480; y += step)
        for(int x = 0; x < 640; x += step) {
            float x0 = x + 1, y0 = y + 1, x1 = x0 + cell_s, y1 = y0 + cell_s;
            uint32_t k = (col(i++) & 0xFFFFFF) | a;
            float u0 = (x0) / 256.0f, v0 = y0 / 256.0f, u1 = x1 / 256.0f, v1 = y1 / 256.0f;
            if(cell_tri) {
                vtx(PVR_CMD_VERTEX, x0, y1, 2.0f, u0, v1, k, 0);
                vtx(PVR_CMD_VERTEX, x0, y0, 2.0f, u0, v0, k, 0);
                vtx(PVR_CMD_VERTEX_EOL, x1, y1, 2.0f, u1, v1, k, 0);
            }
            else
                quad(x0, y0, x1, y1, 2.0f, u0, v0, u1, v1, k, 0);
        }
    pvr_list_finish();
}
/* Each cell's quad as two lone triangles, A (x0,y1 x0,y0 x1,y1) and B (x0,y0 x1,y1 x1,y0),
 * by arg's mode (bits 16-18): 0 strips of two (as cells), 1 A then B each cell, 2 every A
 * then every B, 3 B alone, 4 A twice each cell. n a tile, size: arg's low bits as CELLS. */
static void pair_tri(int b, float x0, float y0, float x1, float y1, uint32_t k) {
    if(b) {
        vtx(PVR_CMD_VERTEX, x1, y0, 2.0f, 0, 0, k, 0);
        vtx(PVR_CMD_VERTEX, x1, y1, 2.0f, 0, 0, k, 0);
        vtx(PVR_CMD_VERTEX_EOL, x0, y0, 2.0f, 0, 0, k, 0);
    }
    else {
        vtx(PVR_CMD_VERTEX, x0, y1, 2.0f, 0, 0, k, 0);
        vtx(PVR_CMD_VERTEX, x0, y0, 2.0f, 0, 0, k, 0);
        vtx(PVR_CMD_VERTEX_EOL, x1, y1, 2.0f, 0, 0, k, 0);
    }
}
static void draw_pairs(void) {
    int n = arg & 0xFF, sz = (arg >> 8) & 0xFF, mode = (arg >> 16) & 7;
    int step = n == 1 ? 32 : n == 4 ? 16 : 8;
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    for(int pass = 0; pass < (mode == 2 ? 2 : 1); pass++) {
        int i = 0;
        for(int y = 0; y < 480; y += step)
            for(int x = 0; x < 640; x += step) {
                float x0 = x + 1, y0 = y + 1, x1 = x0 + sz, y1 = y0 + sz;
                uint32_t k = (col(i++) & 0xFFFFFF) | 0xFF000000u;
                switch(mode) {
                case 0: quad(x0, y0, x1, y1, 2.0f, 0, 0, 0, 0, k, 0); break;
                case 1: pair_tri(0, x0, y0, x1, y1, k); pair_tri(1, x0, y0, x1, y1, k); break;
                case 2: pair_tri(pass, x0, y0, x1, y1, k); break;
                case 3: pair_tri(1, x0, y0, x1, y1, k); break;
                case 4: pair_tri(0, x0, y0, x1, y1, k); pair_tri(0, x0, y0, x1, y1, k); break;
                }
            }
    }
    pvr_list_finish();
}
#define PAIRS(n, s, mode) ((n) | (s) << 8 | (mode) << 16)
/* Round 11 (arg: sx | sy << 5 | size << 10 | mode << 16; cells every sx by sy pixels):
 * 0 A each cell, 1 A in even cells and B in odd, 2 A and then B moved right by size (apart),
 * 3 A and B (a quad's halves) each cell, 4 B each cell. */
static void draw_apart(void) {
    int sx = arg & 31, sy = (arg >> 5) & 31, sz = (arg >> 10) & 31, mode = (arg >> 16) & 7;
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    int i = 0;
    for(int y = 0; y < 480; y += sy)
        for(int x = 0; x < 640; x += sx) {
            float x0 = x + 1, y0 = y + 1, x1 = x0 + sz, y1 = y0 + sz;
            uint32_t k = (col(i) & 0xFFFFFF) | 0xFF000000u;
            switch(mode) {
            case 0: pair_tri(0, x0, y0, x1, y1, k); break;
            case 1: pair_tri(((x / sx) + (y / sy)) & 1, x0, y0, x1, y1, k); break;
            case 2: pair_tri(0, x0, y0, x1, y1, k); pair_tri(1, x0 + sz, y0, x1 + sz, y1, k); break;
            case 3: pair_tri(0, x0, y0, x1, y1, k); pair_tri(1, x0, y0, x1, y1, k); break;
            case 4: pair_tri(1, x0, y0, x1, y1, k); break;
            }
            i++;
        }
    pvr_list_finish();
}
#define APART(sx, sy, s, mode) ((sx) | (sy) << 5 | (s) << 10 | (mode) << 16)
/* Round 12 (arg: step | size << 6 | off << 12): opaque quads every step pixels, size square,
 * starting off pixels in (size = step: the screen tiled, no background between). */
static void draw_grid2(void) {
    int step = arg & 63, sz = (arg >> 6) & 63, off = (arg >> 12) & 63;
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    int i = 0;
    for(int y = -step; y < 480; y += step)
        for(int x = -step; x < 640; x += step) {
            float x0 = x + off, y0 = y + off;
            if(x0 + sz <= 0 || y0 + sz <= 0) continue;
            quad(x0, y0, x0 + sz, y0 + sz, 1.0f, 0, 0, 0, 0, col(i++), 0);
        }
    pvr_list_finish();
}
#define GRID2(step, s, off) ((step) | (s) << 6 | (off) << 12)
/* arg encodes n, size, list, tri, tex: n | size << 8 | tr << 16 | tri << 17 | tex << 18. */
static void setup_cells(void) {
    cell_n = arg & 0xFF; cell_s = (arg >> 8) & 0xFF;
    cell_list = (arg >> 16) & 1 ? PVR_LIST_TR_POLY : PVR_LIST_OP_POLY;
    cell_tri = (arg >> 17) & 1; cell_tex = (arg >> 18) & 1;
    if(cell_tex) tex = tex16(256, 256, 1, pat_565_grid);
}
#define CELLS(n, s, tr, tri, tex) ((n) | (s) << 8 | (tr) << 16 | (tri) << 17 | (tex) << 18)
/* A grid of 32x32 opaque quads offset by arg pixels (each over parts of up to four tiles). */
static void draw_op_grid_off(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    int i = 0;
    for(int y = arg; y < 480; y += 32)
        for(int x = arg; x < 640; x += 32) quad(x, y, x + 32 > 640 ? 640 : x + 32, y + 32 > 480 ? 480 : y + 32, 1.0f, 0, 0, 0, 0, col(i++), 0);
    pvr_list_finish();
}
/* Full-screen, 256x256 565 twiddled, the texture scaled: arg & 15 texels a pixel (1, 2 or
   4: minified), arg & 16 bilinear. */
static void setup_tex256(void) { tex = tex16(256, 256, 1, pat_565_grid); }
static void draw_tex_min(void) {
    float k = (float)(arg & 15);
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t t = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256, tex, arg & 16 ? PVR_FILTER_BILINEAR : PVR_FILTER_NONE);
    send_cxt(&t);
    quad(0, 0, 640, 480, 1.0f, 0, 0, k * 640.0f / 256, k * 480.0f / 256, 0xFFFFFFFF, 0);
    pvr_list_finish();
}

/* Round 4: the same pattern in every tile: n rectangles w x h, the first at (x, y) in
   the tile, each next dx, dy further on and nearer (larger z); opaque, or translucent
   over an opaque backdrop. */
typedef struct { int n, x, y, w, h, dx, dy, tr; } pat_t;
static const pat_t pats[] = {
    /* 0-7: one quad 30 high, width 1 2 3 4 6 8 16 30 */
    {1, 1, 1, 1, 30, 0, 0, 0}, {1, 1, 1, 2, 30, 0, 0, 0}, {1, 1, 1, 3, 30, 0, 0, 0}, {1, 1, 1, 4, 30, 0, 0, 0},
    {1, 1, 1, 6, 30, 0, 0, 0}, {1, 1, 1, 8, 30, 0, 0, 0}, {1, 1, 1, 16, 30, 0, 0, 0}, {1, 1, 1, 30, 30, 0, 0, 0},
    /* 8-12: one quad 30 wide, height 1 2 4 8 16 */
    {1, 1, 1, 30, 1, 0, 0, 0}, {1, 1, 1, 30, 2, 0, 0, 0}, {1, 1, 1, 30, 4, 0, 0, 0}, {1, 1, 1, 30, 8, 0, 0, 0},
    {1, 1, 1, 30, 16, 0, 0, 0},
    /* 13-15: 1x1 quads along row 1, 4 apart: 2 4 8 */
    {2, 1, 1, 1, 1, 4, 0, 0}, {4, 1, 1, 1, 1, 4, 0, 0}, {8, 1, 1, 1, 1, 4, 0, 0},
    /* 16-17: 1x1 along row 1, 2 apart: 8 15 */
    {8, 1, 1, 1, 1, 2, 0, 0}, {15, 1, 1, 1, 1, 2, 0, 0},
    /* 18-20: 1x1 down column 1, 4 apart: 2 4 8 */
    {2, 1, 1, 1, 1, 0, 4, 0}, {4, 1, 1, 1, 1, 0, 4, 0}, {8, 1, 1, 1, 1, 0, 4, 0},
    /* 21-23: 30x30 at (1,1) stacked: 2 4 8 */
    {2, 1, 1, 30, 30, 0, 0, 0}, {4, 1, 1, 30, 30, 0, 0, 0}, {8, 1, 1, 30, 30, 0, 0, 0},
    /* 24-25: full-width strips (32 x h at row 1): h 1 16 */
    {1, 0, 1, 32, 1, 0, 0, 0}, {1, 0, 1, 32, 16, 0, 0, 0},
    /* 26-29: translucent, one quad 30 high: width 1 4 16 30 */
    {1, 1, 1, 1, 30, 0, 0, 1}, {1, 1, 1, 4, 30, 0, 0, 1}, {1, 1, 1, 16, 30, 0, 0, 1}, {1, 1, 1, 30, 30, 0, 0, 1},
    /* 30-31: translucent 30x30 stacked: 2 4 */
    {2, 1, 1, 30, 30, 0, 0, 1}, {4, 1, 1, 30, 30, 0, 0, 1},
    /* 32-33: 1x1 down column 1, 1 apart (adjacent rows): 8 30 */
    {8, 1, 1, 1, 1, 0, 1, 0}, {30, 1, 1, 1, 1, 0, 1, 0},
};
static void draw_pat(void) {
    const pat_t *q = &pats[arg];
    pvr_list_t l = q->tr ? PVR_LIST_TR_POLY : PVR_LIST_OP_POLY;
    if(q->tr) {
        pvr_list_begin(PVR_LIST_OP_POLY);
        pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
        send_cxt(&c);
        quad(0, 0, 640, 480, 1.0f, 0, 0, 0, 0, col(0), 0);
        pvr_list_finish();
    }
    pvr_list_begin(l);
    pvr_poly_cxt_t c = cx_col(l);
    send_cxt(&c);
    int i = 0;
    for(int ty = 0; ty < 480; ty += 32)
        for(int tx = 0; tx < 640; tx += 32)
            for(int k = 0; k < q->n; k++) {
                float x0 = tx + q->x + k * q->dx, y0 = ty + q->y + k * q->dy;
                uint32_t a = q->tr ? 0x80000000u : 0xFF000000u;
                quad(x0, y0, x0 + q->w, y0 + q->h, 2.0f + k, 0, 0, 0, 0, (col(i++) & 0xFFFFFF) | a, 0);
            }
    pvr_list_finish();
}

/* Round 5: gfxtests' userclip scene: 128 translucent 16x16 sprites in four rings (radii
   200, 170, 140, 110 about the centre, 32 each), flat shaded, a 16x16 ARGB4444 texture
   bilinear, user clip INSIDE with the whole screen as the clip (arg bit 0: no clip; bit
   1: no texture; bit 2: one sprite in every tile, at (8, 8), instead of the rings). */
static void setup_sprites(void) { tex = tex16(16, 16, 1, pat_4444_gradient); }
static void sprite(float x, float y) {
    vtx(PVR_CMD_VERTEX, x, y + 16, 0.5f, 0, 1, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX, x, y, 0.5f, 0, 0, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX, x + 16, y + 16, 0.5f, 1, 1, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX_EOL, x + 16, y, 0.5f, 1, 0, 0xFFFFFFFF, 0);
}
static void draw_sprites(void) {
    int noclip = arg & 1, notex = arg & 2, grid = arg & 4;
    pvr_list_begin(PVR_LIST_TR_POLY);
    struct { uint32_t cmd, pad[3], minx, miny, maxx, maxy; } clip = { PVR_CMD_USERCLIP, {0, 0, 0}, 0, 0, 640 / 32 - 1, 480 / 32 - 1 };
    pvr_prim(&clip, sizeof clip);
    pvr_poly_cxt_t c;
    if(notex) pvr_poly_cxt_col(&c, PVR_LIST_TR_POLY);
    else pvr_poly_cxt_txr(&c, PVR_LIST_TR_POLY, PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED, 16, 16, tex, PVR_FILTER_BILINEAR);
    c.gen.shading = PVR_SHADE_FLAT;
    c.gen.clip_mode = noclip ? PVR_USERCLIP_DISABLE : PVR_USERCLIP_INSIDE;
    c.blend.src = PVR_BLEND_SRCALPHA;
    c.blend.dst = PVR_BLEND_INVSRCALPHA;
    send_cxt(&c);
    if(grid) {
        for(int y = 0; y < 480; y += 32)
            for(int x = 0; x < 640; x += 32) sprite(x + 8, y + 8);
    }
    else {
        static const float radius[4] = {200, 170, 140, 110};
        for(int r = 0; r < 4; r++)
            for(int i = 0; i < 32; i++) {
                float a = 0.5f + i * 2 * F_PI / 32;
                sprite(320 + fsin(a) * radius[r], 240 + fcos(a) * radius[r]);
            }
    }
    pvr_list_finish();
}

/* Round 6: a full-screen quad with a 256x256 texture at k = (arg & 511) / 64 texels a
   pixel (k < 1: magnified), bilinear if arg bit 9, translucent (alpha 0x80) over an
   untextured opaque backdrop if bit 10; the format in bits 11-13: 0 565 twiddled,
   1 565 non-twiddled, 2 4444, 3 8-bit palette, 4 4-bit palette, 5 VQ (setup_tex's), 6 565
   twiddled with mipmaps. */
#define MAG(s, bil, tr, fmt) ((s) | (bil) << 9 | (tr) << 10 | (fmt) << 11)
/* Round 7's: with a mipmap D adjust (pvr_mip_bias_t, 0 for KOS's default) in bits 14-17. */
#define MAGB(s, bil, fmt, bias) (MAG(s, bil, 0, fmt) | (bias) << 14)
/* A 256x256 VQ texture with mipmaps: the codebook (256 entries of 2x2 565 texels), then
   each level's indices from 1x1 up (1, 1, 4, 16, ... bytes), random (fmt 7). */
static int idx_mode; /* round 8: the indices random (0), in runs of 64 (1), all 0 (2) */
static uint8_t vq_index(int i) { return idx_mode == 0 ? (uint8_t)rng() : idx_mode == 1 ? (uint8_t)(i >> 6) : 0; }
static pvr_ptr_t texvqmip(void) {
    int n = 2048 + 1 + (65536 - 1) / 3 + 1;
    uint8_t *buf = malloc(n + 32);
    for(int i = 0; i < 2048; i += 2) { uint16_t c = (uint16_t)(rng() & 0xFFFF); buf[i] = c & 0xFF; buf[i + 1] = c >> 8; }
    for(int i = 2048; i < n; i++) buf[i] = vq_index(i - 2048);
    pvr_ptr_t p = pvr_mem_malloc((n + 31) & ~31);
    pvr_txr_load(buf, p, (n + 31) & ~31);
    free(buf);
    return p;
}
static void setup_mag(void) {
    int a = arg, fmt = arg >> 11 & 7;
    if(fmt == 6) {
        tex = texmip565(256);
        tex_fmt = PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED;
    }
    else if(fmt == 7) {
        tex = texvqmip();
        tex_fmt = PVR_TXRFMT_RGB565 | PVR_TXRFMT_VQ_ENABLE | PVR_TXRFMT_TWIDDLED;
    }
    else {
        arg = (int[]){0, 1, 2, 3, 4, 5}[fmt];
        setup_tex();
        arg = a;
    }
}
static void draw_mag(void) {
    int s64 = arg & 511, bil = arg >> 9 & 1, tr = arg >> 10 & 1, fmt = arg >> 11 & 7;
    float k = s64 / 64.0f;
    if(tr) {
        pvr_list_begin(PVR_LIST_OP_POLY);
        pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
        send_cxt(&c);
        quad(0, 0, 640, 480, 1.0f, 0, 0, 0, 0, col(0), 0);
        pvr_list_finish();
    }
    pvr_list_t l = tr ? PVR_LIST_TR_POLY : PVR_LIST_OP_POLY;
    pvr_list_begin(l);
    pvr_poly_cxt_t t = cx_txr(l, tex_fmt, 256, 256, tex, bil ? PVR_FILTER_BILINEAR : PVR_FILTER_NONE);
    if(fmt >= 6) t.txr.mipmap = PVR_MIPMAP_ENABLE;
    if(arg >> 14 & 15) t.txr.mipmap_bias = arg >> 14 & 15;
    send_cxt(&t);
    quad(0, 0, 640, 480, 2.0f, 0, 0, k * 640.0f / 256, k * 480.0f / 256, tr ? 0x80FFFFFFu : 0xFFFFFFFFu, 0);
    pvr_list_finish();
}

/* Round 8: MAG's fields, and the geometry in bits 14-15 (0 one full-screen quad, 1 a
   quad rotated 30 degrees over the screen, 2 8x8 quads, 3 32x32 quads, all with the same
   mapping) and VQ's indices in bits 16-17 (idx_mode). */
#define MAG8(s, bil, fmt, geo, idx) (MAG(s, bil, 0, fmt) | (geo) << 14 | (idx) << 16)
/* A 256x256 VQ texture without mipmaps: the codebook, then 128x128 indices (fmt 5 here). */
static pvr_ptr_t texvq8(void) {
    int n = 2048 + 128 * 128;
    uint8_t *buf = malloc(n);
    for(int i = 0; i < 2048; i += 2) { uint16_t c = (uint16_t)(rng() & 0xFFFF); buf[i] = c & 0xFF; buf[i + 1] = c >> 8; }
    for(int i = 2048; i < n; i++) buf[i] = vq_index(i - 2048);
    pvr_ptr_t p = pvr_mem_malloc(n);
    pvr_txr_load(buf, p, n);
    free(buf);
    return p;
}
static void setup_mag8(void) {
    int a = arg, fmt = arg >> 11 & 7;
    idx_mode = arg >> 16 & 3;
    arg &= 0x3FFF;
    if(fmt == 5) {
        tex = texvq8();
        tex_fmt = PVR_TXRFMT_RGB565 | PVR_TXRFMT_VQ_ENABLE | PVR_TXRFMT_TWIDDLED;
    }
    else setup_mag();
    arg = a;
}
static void draw_mag8(void) {
    int s64 = arg & 511, bil = arg >> 9 & 1, fmt = arg >> 11 & 7, geo = arg >> 14 & 3;
    float k = s64 / 64.0f / 256.0f;
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t t = cx_txr(PVR_LIST_OP_POLY, tex_fmt, 256, 256, tex, bil ? PVR_FILTER_BILINEAR : PVR_FILTER_NONE);
    if(fmt >= 6) t.txr.mipmap = PVR_MIPMAP_ENABLE;
    send_cxt(&t);
    if(geo == 1) {
        /* A 900-pixel square about the screen's middle, turned 30 degrees; u, v along its sides. */
        float c = 0.8660254f, s = 0.5f, h = 450.0f;
        float lx[4] = {-h, -h, h, h}, ly[4] = {h, -h, h, -h};
        for(int i = 0; i < 4; i++)
            vtx(i == 3 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, 320.0f + lx[i] * c - ly[i] * s, 240.0f + lx[i] * s + ly[i] * c, 2.0f,
                k * (lx[i] + h), k * (ly[i] + h), 0xFFFFFFFFu, 0);
    }
    else if(geo >= 2) {
        int g = geo == 2 ? 8 : 32;
        for(int y = 0; y < 480; y += g)
            for(int x = 0; x < 640; x += g) quad(x, y, x + g, y + g, 2.0f, k * x, k * y, k * (x + g), k * (y + g), 0xFFFFFFFFu, 0);
    }
    else quad(0, 0, 640, 480, 2.0f, 0, 0, k * 640.0f, k * 480.0f, 0xFFFFFFFFu, 0);
    pvr_list_finish();
}

typedef struct {
    const char *name, *desc;
    int dm, pm;
    const pvr_init_params_t *params;
    void (*setup)(void), (*draw)(void);
    int arg, sweep;
    int tv; /* round 13: the display's timing after the scene is set up (tv_apply) */
} scene_t;

#ifndef ROUND
#define ROUND 1
#endif
#if ROUND == 1
static const scene_t scenes[] = {
    {"empty", "no polygons, 640x480 565", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 1},
    {"empty_320", "no polygons, 320x240 565", DM_320x240, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 0},
    {"empty_888", "no polygons, 640x480 888", DM_640x480, PM_RGB888, &P_OP_TR, no_setup, draw_empty, 0, 0},
    {"empty_0888", "no polygons, 640x480 0888", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_empty, 0, 0},
    {"op_layers_1", "1 full-screen opaque quad", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 1, 1},
    {"op_layers_2", "2 full-screen opaque quads, back to front", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 2, 0},
    {"op_layers_4", "4, back to front", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 4, 0},
    {"op_layers_8", "8, back to front", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 8, 0},
    {"op_layers_16", "16, back to front", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 16, 0},
    {"op_ftb_4", "4 full-screen opaque quads, front to back", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers_ftb, 4, 0},
    {"op_ftb_16", "16, front to back", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers_ftb, 16, 0},
    {"op_1_888", "1 full-screen opaque quad, 888", DM_640x480, PM_RGB888, &P_OP_TR, no_setup, draw_op_layers, 1, 0},
    {"op_1_0888", "1 full-screen opaque quad, 0888", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_op_layers, 1, 0},
    {"op_1_320", "1 full-screen opaque quad, 320x240", DM_320x240, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 1, 0},
    {"op_grid_32", "opaque 32x32 quads over the screen", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_grid, 32, 0},
    {"op_grid_16", "opaque 16x16 quads over the screen", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_grid, 16, 0},
    {"op_grid_8", "opaque 8x8 quads over the screen", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_op_grid, 8, 0},
    {"op_square_32", "one opaque 32x32 quad, top left", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_square, 32, 0},
    {"op_square_128", "one opaque 128x128 quad, top left", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_square, 128, 0},
    {"op_square_320", "one opaque 320x320 quad, top left", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_square, 320, 0},
    {"tr_layers_1", "opaque backdrop + 1 full-screen translucent quad", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_layers, 1, 0},
    {"tr_layers_2", "+ 2 translucent", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_layers, 2, 0},
    {"tr_layers_4", "+ 4 translucent", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_layers, 4, 0},
    {"tr_layers_8", "+ 8 translucent", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_layers, 8, 0},
    {"pt_layers_1", "opaque backdrop + 1 full-screen punch-through quad", DM_640x480, PM_RGB565, &P_ALL, setup_pt, draw_pt_layers, 1, 0},
    {"pt_layers_2", "+ 2 punch-through", DM_640x480, PM_RGB565, &P_ALL, setup_pt, draw_pt_layers, 2, 0},
    {"pt_layers_4", "+ 4 punch-through", DM_640x480, PM_RGB565, &P_ALL, setup_pt, draw_pt_layers, 4, 0},
    {"tex_565_tw", "full-screen opaque, 256x256 565 twiddled, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex, 0, 0},
    {"tex_565_lin", "565 non-twiddled, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex, 1, 0},
    {"tex_4444", "4444 twiddled, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex, 2, 0},
    {"tex_pal8", "8bpp palette, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex, 3, 0},
    {"tex_pal4", "4bpp palette, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex, 4, 0},
    {"tex_vq", "VQ 565, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex, 5, 0},
    {"tex_8x8", "8x8 565 twiddled repeated, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex, 6, 0},
    {"tex_565_bil", "256x256 565 twiddled, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex_bilinear, 0, 0},
    {"tex_8x8_bil", "8x8 565 twiddled repeated, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex, draw_tex_bilinear, 6, 0},
};
#elif ROUND == 2
static const scene_t scenes[] = {
    {"empty", "no polygons, 640x480 565 (as run 1)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 0},
    {"empty_888", "no polygons, 640x480 888, start-line sweep", DM_640x480, PM_RGB888, &P_OP_TR, no_setup, draw_empty, 0, 1},
    {"tr_square_32", "opaque backdrop + 1 translucent 32x32 quad (one tile)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_square, 32, 0},
    {"tr_square_64", "+ translucent 64x64 (4 tiles)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_square, 64, 0},
    {"tr_square_160", "+ translucent 160x160 (25 tiles)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_square, 160, 0},
    {"tr_square_320", "+ translucent 320x320 (100 tiles)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_square, 320, 0},
    {"tr_square_8", "+ translucent 8x8 (part of one tile)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_square, 8, 0},
    {"tr_layers_1_888", "opaque backdrop + 1 full-screen translucent, 888", DM_640x480, PM_RGB888, &P_OP_TR, no_setup, draw_tr_layers, 1, 0},
    {"tr_layers_2_888", "+ 2 translucent, 888", DM_640x480, PM_RGB888, &P_OP_TR, no_setup, draw_tr_layers, 2, 0},
    {"tr_layers_1_320", "opaque backdrop + 1 full-screen translucent, 320x240", DM_320x240, PM_RGB565, &P_OP_TR, no_setup, draw_tr_layers, 1, 0},
    {"op_layers_12", "12 full-screen opaque quads, back to front", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 12, 0},
    {"op_layers_24", "24, back to front", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 24, 0},
    {"op_layers_32", "32, back to front", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers, 32, 0},
    {"op_ftb_32", "32, front to back", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_layers_ftb, 32, 0},
    {"op_dots_1", "a 1x1 opaque quad in every tile", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_dots, 1, 0},
    {"op_dots_4", "four 1x1 opaque quads in every tile", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_dots, 4, 0},
    {"op_dots_16", "sixteen 1x1 opaque quads in every tile", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_op_dots, 16, 0},
    {"op_grid_8", "opaque 8x8 quads over the screen (as run 1)", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_op_grid, 8, 0},
    {"tex_square_32", "one textured 32x32 quad (565 tw 256, 1:1), top left", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_square, draw_tex_square, 32, 0},
    {"tex_square_128", "textured 128x128", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_square, draw_tex_square, 128, 0},
    {"tex_square_256", "textured 256x256", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_square, draw_tex_square, 256, 0},
    {"tex_size_16", "full-screen, 16x16 565 tw texture repeated 1:1, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 16, 0},
    {"tex_size_32", "32x32", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 32, 0},
    {"tex_size_64", "64x64", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 64, 0},
    {"tex_size_128", "128x128", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 128, 0},
    {"tex_size_256", "256x256, start-line sweep", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 256, 1},
    {"tex_size_512", "512x512", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 512, 0},
    {"tex_size_1024", "1024x1024", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 1024, 0},
    {"tex_size_32_bil", "32x32, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 32, 0},
    {"tex_size_64_bil", "64x64, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 64, 0},
    {"tex_size_1024_bil", "1024x1024, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 1024, 0},
    {"pt_layers_1", "opaque backdrop + 1 punch-through (cut-out, as run 1)", DM_640x480, PM_RGB565, &P_ALL, setup_pt, draw_pt_layers, 1, 0},
    {"pt_layers_3", "+ 3 punch-through", DM_640x480, PM_RGB565, &P_ALL, setup_pt, draw_pt_layers, 3, 0},
    {"pt_solid_1", "opaque backdrop + 1 punch-through, no cut-out", DM_640x480, PM_RGB565, &P_ALL, setup_pt_solid, draw_pt_layers, 1, 0},
    {"pt_solid_2", "+ 2 punch-through, no cut-out", DM_640x480, PM_RGB565, &P_ALL, setup_pt_solid, draw_pt_layers, 2, 0},
    {"pt_solid_4", "+ 4 punch-through, no cut-out", DM_640x480, PM_RGB565, &P_ALL, setup_pt_solid, draw_pt_layers, 4, 0},
};
#elif ROUND == 3
static const scene_t scenes[] = {
    {"empty", "no polygons (as run 1)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 0},
    {"cells_16x1", "opaque 1x1 quads, 16 a tile, off the tile edges", DM_640x480, PM_RGB565, &P_BIG, setup_cells, draw_cells, CELLS(16, 1, 0, 0, 0), 0},
    {"cells_16x3", "opaque 3x3, 16 a tile", DM_640x480, PM_RGB565, &P_BIG, setup_cells, draw_cells, CELLS(16, 3, 0, 0, 0), 0},
    {"cells_16x6", "opaque 6x6, 16 a tile", DM_640x480, PM_RGB565, &P_BIG, setup_cells, draw_cells, CELLS(16, 6, 0, 0, 0), 0},
    {"cells_4x1", "opaque 1x1, 4 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(4, 1, 0, 0, 0), 0},
    {"cells_4x6", "opaque 6x6, 4 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(4, 6, 0, 0, 0), 0},
    {"cells_4x14", "opaque 14x14, 4 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(4, 14, 0, 0, 0), 0},
    {"cells_1x1", "opaque 1x1, 1 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(1, 1, 0, 0, 0), 0},
    {"cells_1x14", "opaque 14x14, 1 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(1, 14, 0, 0, 0), 0},
    {"cells_1x30", "opaque 30x30, 1 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(1, 30, 0, 0, 0), 0},
    {"tris_16x6", "opaque lone triangles (half of 6x6), 16 a tile", DM_640x480, PM_RGB565, &P_BIG, setup_cells, draw_cells, CELLS(16, 6, 0, 1, 0), 0},
    {"tris_4x14", "opaque lone triangles (half of 14x14), 4 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(4, 14, 0, 1, 0), 0},
    {"tr_cells_16x6", "translucent 6x6 quads, 16 a tile, over an opaque backdrop", DM_640x480, PM_RGB565, &P_BIG_TR, setup_cells, draw_cells, CELLS(16, 6, 1, 0, 0), 0},
    {"tr_cells_4x14", "translucent 14x14, 4 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(4, 14, 1, 0, 0), 0},
    {"tr_cells_1x30", "translucent 30x30, 1 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(1, 30, 1, 0, 0), 0},
    {"tr_cells_16x1", "translucent 1x1, 16 a tile", DM_640x480, PM_RGB565, &P_BIG_TR, setup_cells, draw_cells, CELLS(16, 1, 1, 0, 0), 0},
    {"tex_cells_4x14", "textured 14x14 (565 tw 256, 1:1), 4 a tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_cells, draw_cells, CELLS(4, 14, 0, 0, 1), 0},
    {"tex_cells_16x6", "textured 6x6, 16 a tile", DM_640x480, PM_RGB565, &P_BIG, setup_cells, draw_cells, CELLS(16, 6, 0, 0, 1), 0},
    {"op_grid_32_off16", "32x32 opaque quads offset 16 (each over parts of 4 tiles)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_grid_off, 16, 0},
    {"op_grid_32_off1", "32x32 opaque quads offset 1", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_grid_off, 1, 0},
    {"op_grid_32_off0", "32x32 opaque quads on the tiles (as run 1's op_grid_32)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_grid_off, 0, 0},
    {"tex_min_2", "full-screen 256x256 565 tw, 2 texels a pixel, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex256, draw_tex_min, 2, 0},
    {"tex_min_4", "4 texels a pixel, point", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex256, draw_tex_min, 4, 0},
    {"tex_min_1_bil", "1:1, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex256, draw_tex_min, 16 + 1, 0},
    {"tex_min_2_bil", "2 texels a pixel, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex256, draw_tex_min, 16 + 2, 0},
    {"tex_size_8_bil", "full-screen 8x8 repeated 1:1, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 8, 0},
    {"tex_size_16_bil", "16x16, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 16, 0},
    {"tex_size_32_bil", "32x32, bilinear (as run 2)", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 32, 0},
    {"tex_size_128_bil", "128x128, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 128, 0},
    {"tex_size_256_bil", "256x256, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 256, 0},
    {"tex_size_512_bil", "512x512, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_size, draw_tex_size, 4096 + 512, 0},
};
#elif ROUND == 4
static const scene_t scenes[] = {
    {"empty", "no polygons (as run 1)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 0},
    {"pat_w1", "round 4 pattern 0 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 0, 0},
    {"pat_w2", "round 4 pattern 1 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 1, 0},
    {"pat_w3", "round 4 pattern 2 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 2, 0},
    {"pat_w4", "round 4 pattern 3 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 3, 0},
    {"pat_w6", "round 4 pattern 4 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 4, 0},
    {"pat_w8", "round 4 pattern 5 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 5, 0},
    {"pat_w16", "round 4 pattern 6 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 6, 0},
    {"pat_w30", "round 4 pattern 7 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 7, 0},
    {"pat_h1", "round 4 pattern 8 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 8, 0},
    {"pat_h2", "round 4 pattern 9 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 9, 0},
    {"pat_h4", "round 4 pattern 10 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 10, 0},
    {"pat_h8", "round 4 pattern 11 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 11, 0},
    {"pat_h16", "round 4 pattern 12 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 12, 0},
    {"pat_row4_2", "round 4 pattern 13 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 13, 0},
    {"pat_row4_4", "round 4 pattern 14 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 14, 0},
    {"pat_row4_8", "round 4 pattern 15 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_BIG_TR, no_setup, draw_pat, 15, 0},
    {"pat_row2_8", "round 4 pattern 16 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_BIG_TR, no_setup, draw_pat, 16, 0},
    {"pat_row2_15", "round 4 pattern 17 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_BIG_TR, no_setup, draw_pat, 17, 0},
    {"pat_col4_2", "round 4 pattern 18 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 18, 0},
    {"pat_col4_4", "round 4 pattern 19 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 19, 0},
    {"pat_col4_8", "round 4 pattern 20 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_BIG_TR, no_setup, draw_pat, 20, 0},
    {"pat_stack_2", "round 4 pattern 21 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 21, 0},
    {"pat_stack_4", "round 4 pattern 22 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 22, 0},
    {"pat_stack_8", "round 4 pattern 23 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_BIG_TR, no_setup, draw_pat, 23, 0},
    {"pat_strip_1", "round 4 pattern 24 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 24, 0},
    {"pat_strip_16", "round 4 pattern 25 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 25, 0},
    {"pat_tr_w1", "round 4 pattern 26 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 26, 0},
    {"pat_tr_w4", "round 4 pattern 27 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 27, 0},
    {"pat_tr_w16", "round 4 pattern 28 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 28, 0},
    {"pat_tr_w30", "round 4 pattern 29 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 29, 0},
    {"pat_tr_stack_2", "round 4 pattern 30 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 30, 0},
    {"pat_tr_stack_4", "round 4 pattern 31 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_pat, 31, 0},
    {"pat_col1_8", "round 4 pattern 32 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_BIG_TR, no_setup, draw_pat, 32, 0},
    {"pat_col1_30", "round 4 pattern 33 (pats[] in main.c)", DM_640x480, PM_RGB565, &P_BIG_TR, no_setup, draw_pat, 33, 0},
};
#elif ROUND == 5
static const scene_t scenes[] = {
    {"empty", "no polygons (as run 1), start-line sweep", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 1},
    {"ring", "userclip's scene: 128 translucent textured sprites in rings, user clip, sweep", DM_640x480, PM_RGB565, &P_OP_TR, setup_sprites, draw_sprites, 0, 1},
    {"ring_noclip", "the same without the user clip", DM_640x480, PM_RGB565, &P_OP_TR, setup_sprites, draw_sprites, 1, 0},
    {"ring_notex", "the same untextured", DM_640x480, PM_RGB565, &P_OP_TR, setup_sprites, draw_sprites, 2, 0},
    {"sprite_grid", "one such sprite in every tile at (8, 8)", DM_640x480, PM_RGB565, &P_OP_TR, setup_sprites, draw_sprites, 4, 1},
    {"sprite_grid_notex", "one untextured sprite in every tile", DM_640x480, PM_RGB565, &P_OP_TR, setup_sprites, draw_sprites, 6, 0},
    {"sprite_grid_noclip", "one textured sprite in every tile, no user clip", DM_640x480, PM_RGB565, &P_OP_TR, setup_sprites, draw_sprites, 5, 0},
};
#elif ROUND == 6
#define M6(name, desc, a) {name, desc, DM_640x480, PM_RGB565, &P_OP_TR, setup_mag, draw_mag, a, 0}
static const scene_t scenes[] = {
    {"empty", "no polygons (as run 1)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 0},
    M6("mag_p_64", "full-screen 565 tw 256x256, 1 texel a pixel, point", MAG(64, 0, 0, 0)),
    M6("mag_p_32", "1/2 texel a pixel (2x magnified), point", MAG(32, 0, 0, 0)),
    M6("mag_p_16", "1/4, point", MAG(16, 0, 0, 0)),
    M6("mag_p_8", "1/8, point", MAG(8, 0, 0, 0)),
    M6("mag_p_4", "1/16, point", MAG(4, 0, 0, 0)),
    M6("mag_p_2", "1/32, point", MAG(2, 0, 0, 0)),
    M6("mag_b_64", "1 texel a pixel, bilinear", MAG(64, 1, 0, 0)),
    M6("mag_b_32", "1/2, bilinear", MAG(32, 1, 0, 0)),
    M6("mag_b_16", "1/4, bilinear", MAG(16, 1, 0, 0)),
    M6("mag_b_8", "1/8, bilinear", MAG(8, 1, 0, 0)),
    M6("mag_b_4", "1/16, bilinear", MAG(4, 1, 0, 0)),
    M6("mag_b_2", "1/32, bilinear", MAG(2, 1, 0, 0)),
    M6("lin_b_64", "565 non-twiddled, 1 texel a pixel, bilinear", MAG(64, 1, 0, 1)),
    M6("lin_b_16", "565 non-twiddled, 1/4, bilinear", MAG(16, 1, 0, 1)),
    M6("argb4444_b_64", "4444, 1, bilinear", MAG(64, 1, 0, 2)),
    M6("argb4444_b_16", "4444, 1/4, bilinear", MAG(16, 1, 0, 2)),
    M6("pal8_b_64", "8-bit palette, 1, bilinear", MAG(64, 1, 0, 3)),
    M6("pal8_b_16", "8-bit palette, 1/4, bilinear", MAG(16, 1, 0, 3)),
    M6("pal4_b_64", "4-bit palette, 1, bilinear", MAG(64, 1, 0, 4)),
    M6("pal4_b_16", "4-bit palette, 1/4, bilinear", MAG(16, 1, 0, 4)),
    M6("vq_b_64", "VQ, 1, bilinear", MAG(64, 1, 0, 5)),
    M6("vq_b_16", "VQ, 1/4, bilinear", MAG(16, 1, 0, 5)),
    M6("mip_b_16", "565 tw with mipmaps, 1/4, bilinear", MAG(16, 1, 0, 6)),
    M6("mip_b_64", "with mipmaps, 1, bilinear", MAG(64, 1, 0, 6)),
    M6("mip_b_128", "with mipmaps, 2 (a level down), bilinear", MAG(128, 1, 0, 6)),
    M6("mip_b_256", "with mipmaps, 4 (two levels down), bilinear", MAG(256, 1, 0, 6)),
    M6("mip_p_128", "with mipmaps, 2, point", MAG(128, 0, 0, 6)),
    M6("tr_b_64", "translucent 565 tw over a backdrop, 1, bilinear", MAG(64, 1, 1, 0)),
    M6("tr_b_16", "translucent, 1/4, bilinear", MAG(16, 1, 1, 0)),
    M6("tr_b_4", "translucent, 1/16, bilinear", MAG(4, 1, 1, 0)),
    M6("tr_p_16", "translucent, 1/4, point", MAG(16, 0, 1, 0)),
};
#elif ROUND == 7
#define M6(name, desc, a) {name, desc, DM_640x480, PM_RGB565, &P_OP_TR, setup_mag, draw_mag, a, 0}
static const scene_t scenes[] = {
    {"empty", "no polygons (as run 1)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_empty, 0, 0},
    M6("vqmip_b_32", "VQ 256x256 with mipmaps, 1/2 texel a pixel, bilinear", MAG(32, 1, 0, 7)),
    M6("vqmip_b_64", "VQ mipmaps, 1", MAG(64, 1, 0, 7)),
    M6("vqmip_b_90", "VQ mipmaps, 1.41", MAG(90, 1, 0, 7)),
    M6("vqmip_b_128", "VQ mipmaps, 2", MAG(128, 1, 0, 7)),
    M6("vqmip_b_181", "VQ mipmaps, 2.83", MAG(181, 1, 0, 7)),
    M6("vqmip_b_256", "VQ mipmaps, 4", MAG(256, 1, 0, 7)),
    M6("vqmip_b_362", "VQ mipmaps, 5.66", MAG(362, 1, 0, 7)),
    M6("vqmip_b_511", "VQ mipmaps, 8", MAG(511, 1, 0, 7)),
    M6("vqmip_p_181", "VQ mipmaps, 2.83, point", MAG(181, 0, 0, 7)),
    M6("vq_b_128", "VQ no mipmaps, 2, bilinear", MAG(128, 1, 0, 5)),
    M6("vq_b_256", "VQ no mipmaps, 4, bilinear", MAG(256, 1, 0, 5)),
    M6("vq_p_128", "VQ no mipmaps, 2, point", MAG(128, 0, 0, 5)),
    M6("vq_p_32", "VQ no mipmaps, 1/2, point", MAG(32, 0, 0, 5)),
    M6("mip_b_90", "565 tw mipmaps, 1.41, bilinear", MAG(90, 1, 0, 6)),
    M6("mip_b_181", "565 mipmaps, 2.83", MAG(181, 1, 0, 6)),
    M6("mip_b_362", "565 mipmaps, 5.66", MAG(362, 1, 0, 6)),
    M6("mip_b_32", "565 mipmaps, 1/2", MAG(32, 1, 0, 6)),
    M6("mip_b_128_d2", "565 mipmaps, 2, D adjust 2.0", MAGB(128, 1, 6, PVR_MIPBIAS_2_00)),
    M6("mip_b_128_d05", "565 mipmaps, 2, D adjust 0.5", MAGB(128, 1, 6, PVR_MIPBIAS_0_50)),
    M6("vqmip_b_181_d2", "VQ mipmaps, 2.83, D adjust 2.0", MAGB(181, 1, 7, PVR_MIPBIAS_2_00)),
    M6("min_b_181", "565 no mipmaps, 2.83, bilinear", MAG(181, 1, 0, 0)),
    M6("min_b_362", "565 no mipmaps, 5.66, bilinear", MAG(362, 1, 0, 0)),
    M6("pal8_b_128", "8-bit palette no mipmaps, 2, bilinear", MAG(128, 1, 0, 3)),
    M6("pal4_b_128", "4-bit palette no mipmaps, 2, bilinear", MAG(128, 1, 0, 4)),
    M6("trvqmip_b_181", "translucent VQ mipmaps, 2.83", MAG(181, 1, 1, 7)),
};
#elif ROUND == 8
#define M8(name, desc, a) {name, desc, DM_640x480, PM_RGB565, &P_BIG, setup_mag8, draw_mag8, a, 0}
static const scene_t scenes[] = {
    {"empty", "no polygons (as run 1)", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_empty, 0, 0},
    M8("vqmip_b_90", "VQ mipmaps, 1.41 texels a pixel, bilinear, random indices (as round 7)", MAG8(90, 1, 7, 0, 0)),
    M8("vqmipC_b_90", "the same, indices in runs of 64", MAG8(90, 1, 7, 0, 1)),
    M8("vqmipZ_b_90", "the same, indices all 0", MAG8(90, 1, 7, 0, 2)),
    M8("vqmipC_b_128", "VQ mipmaps, 2, runs of 64", MAG8(128, 1, 7, 0, 1)),
    M8("vqmipZ_b_128", "VQ mipmaps, 2, all 0", MAG8(128, 1, 7, 0, 2)),
    M8("vqR_b_64", "VQ no mipmaps, 1, random indices", MAG8(64, 1, 5, 0, 0)),
    M8("vqC_b_64", "VQ no mipmaps, 1, runs of 64", MAG8(64, 1, 5, 0, 1)),
    M8("vqZ_b_64", "VQ no mipmaps, 1, all 0", MAG8(64, 1, 5, 0, 2)),
    M8("mip_b_128", "565 tw mipmaps, 2 (a level down, 1 there), full screen (as round 6)", MAG8(128, 1, 6, 0, 0)),
    M8("mip_b_128_rot", "the same turned 30 degrees", MAG8(128, 1, 6, 1, 0)),
    M8("mip_b_128_g8", "the same as 8x8 quads", MAG8(128, 1, 6, 2, 0)),
    M8("mip_b_128_g32", "the same as 32x32 quads", MAG8(128, 1, 6, 3, 0)),
    M8("mag_b_64", "565 tw no mipmaps, 1, full screen (as round 6)", MAG8(64, 1, 0, 0, 0)),
    M8("mag_b_64_rot", "the same turned 30 degrees", MAG8(64, 1, 0, 1, 0)),
    M8("mag_b_64_g8", "the same as 8x8 quads", MAG8(64, 1, 0, 2, 0)),
    M8("mag_b_64_g32", "the same as 32x32 quads", MAG8(64, 1, 0, 3, 0)),
    M8("vqmipC_b_90_rot", "VQ mipmaps 1.41, runs of 64, turned", MAG8(90, 1, 7, 1, 1)),
    M8("vqmipC_b_90_g8", "VQ mipmaps 1.41, runs of 64, 8x8 quads", MAG8(90, 1, 7, 2, 1)),
    M8("mag_b_32_g8", "565 tw 1/2 a texel a pixel, 8x8 quads", MAG8(32, 1, 0, 2, 0)),
    M8("mag_p_64_g8", "565 tw 1, point, 8x8 quads", MAG8(64, 0, 0, 2, 0)),
};
#elif ROUND == 9
/* Round 3 had 16 opaque 3x3 quads a tile dearer than 6x6 and lone triangles far cheaper:
 * every size, quads and triangles, 16 and 4 a tile. */
#define C9(name, desc, a) {name, desc, DM_640x480, PM_RGB565, &P_BIG, setup_cells, draw_cells, a, 0}
static const scene_t scenes[] = {
    {"empty", "no polygons", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_empty, 0, 0},
    C9("cells_16x1", "16 opaque 1x1 quads a tile", CELLS(16, 1, 0, 0, 0)),
    C9("cells_16x2", "16 opaque 2x2 quads a tile", CELLS(16, 2, 0, 0, 0)),
    C9("cells_16x3", "16 opaque 3x3 quads a tile", CELLS(16, 3, 0, 0, 0)),
    C9("cells_16x4", "16 opaque 4x4 quads a tile", CELLS(16, 4, 0, 0, 0)),
    C9("cells_16x5", "16 opaque 5x5 quads a tile", CELLS(16, 5, 0, 0, 0)),
    C9("cells_16x6", "16 opaque 6x6 quads a tile", CELLS(16, 6, 0, 0, 0)),
    C9("cells_16x7", "16 opaque 7x7 quads a tile", CELLS(16, 7, 0, 0, 0)),
    C9("tris_16x2", "16 opaque lone triangles (half 2x2) a tile", CELLS(16, 2, 0, 1, 0)),
    C9("tris_16x3", "16 opaque lone triangles (half 3x3) a tile", CELLS(16, 3, 0, 1, 0)),
    C9("tris_16x4", "16 opaque lone triangles (half 4x4) a tile", CELLS(16, 4, 0, 1, 0)),
    C9("tris_16x5", "16 opaque lone triangles (half 5x5) a tile", CELLS(16, 5, 0, 1, 0)),
    C9("tris_16x6", "16 opaque lone triangles (half 6x6) a tile", CELLS(16, 6, 0, 1, 0)),
    C9("tris_16x7", "16 opaque lone triangles (half 7x7) a tile", CELLS(16, 7, 0, 1, 0)),
    C9("cells_4x2", "4 opaque 2x2 quads a tile", CELLS(4, 2, 0, 0, 0)),
    C9("cells_4x3", "4 opaque 3x3 quads a tile", CELLS(4, 3, 0, 0, 0)),
    C9("cells_4x4", "4 opaque 4x4 quads a tile", CELLS(4, 4, 0, 0, 0)),
    C9("cells_4x6", "4 opaque 6x6 quads a tile", CELLS(4, 6, 0, 0, 0)),
    C9("cells_4x8", "4 opaque 8x8 quads a tile", CELLS(4, 8, 0, 0, 0)),
    C9("cells_4x10", "4 opaque 10x10 quads a tile", CELLS(4, 10, 0, 0, 0)),
    C9("cells_4x12", "4 opaque 12x12 quads a tile", CELLS(4, 12, 0, 0, 0)),
    C9("cells_4x15", "4 opaque 15x15 quads a tile", CELLS(4, 15, 0, 0, 0)),
    C9("tris_4x3", "4 opaque lone triangles (half 3x3) a tile", CELLS(4, 3, 0, 1, 0)),
    C9("tris_4x6", "4 opaque lone triangles (half 6x6) a tile", CELLS(4, 6, 0, 1, 0)),
    C9("tris_4x12", "4 opaque lone triangles (half 12x12) a tile", CELLS(4, 12, 0, 1, 0)),
};
#elif ROUND == 10
/* Round 9: 16 small quads a tile cost the ISP more than their two triangles drawn apart.
 * Whether consecutive triangles over the same pixels stall it (pairs in five orders). */
#define P10(name, desc, a) {name, desc, DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_pairs, a, 0}
static const scene_t scenes[] = {
    {"empty", "no polygons", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_empty, 0, 0},
    P10("quad_16x2", "quad: 16 cells a tile, 2x2", PAIRS(16, 2, 0)),
    P10("AB_16x2", "AB: 16 cells a tile, 2x2", PAIRS(16, 2, 1)),
    P10("allA_allB_16x2", "allA_allB: 16 cells a tile, 2x2", PAIRS(16, 2, 2)),
    P10("B_16x2", "B: 16 cells a tile, 2x2", PAIRS(16, 2, 3)),
    P10("AA_16x2", "AA: 16 cells a tile, 2x2", PAIRS(16, 2, 4)),
    P10("quad_16x3", "quad: 16 cells a tile, 3x3", PAIRS(16, 3, 0)),
    P10("AB_16x3", "AB: 16 cells a tile, 3x3", PAIRS(16, 3, 1)),
    P10("allA_allB_16x3", "allA_allB: 16 cells a tile, 3x3", PAIRS(16, 3, 2)),
    P10("B_16x3", "B: 16 cells a tile, 3x3", PAIRS(16, 3, 3)),
    P10("AA_16x3", "AA: 16 cells a tile, 3x3", PAIRS(16, 3, 4)),
    P10("quad_16x4", "quad: 16 cells a tile, 4x4", PAIRS(16, 4, 0)),
    P10("AB_16x4", "AB: 16 cells a tile, 4x4", PAIRS(16, 4, 1)),
    P10("allA_allB_16x4", "allA_allB: 16 cells a tile, 4x4", PAIRS(16, 4, 2)),
    P10("B_16x4", "B: 16 cells a tile, 4x4", PAIRS(16, 4, 3)),
    P10("AA_16x4", "AA: 16 cells a tile, 4x4", PAIRS(16, 4, 4)),
    P10("quad_16x5", "quad: 16 cells a tile, 5x5", PAIRS(16, 5, 0)),
    P10("AB_16x5", "AB: 16 cells a tile, 5x5", PAIRS(16, 5, 1)),
    P10("allA_allB_16x5", "allA_allB: 16 cells a tile, 5x5", PAIRS(16, 5, 2)),
    P10("B_16x5", "B: 16 cells a tile, 5x5", PAIRS(16, 5, 3)),
    P10("AA_16x5", "AA: 16 cells a tile, 5x5", PAIRS(16, 5, 4)),
    P10("quad_16x7", "quad: 16 cells a tile, 7x7", PAIRS(16, 7, 0)),
    P10("AB_16x7", "AB: 16 cells a tile, 7x7", PAIRS(16, 7, 1)),
    P10("allA_allB_16x7", "allA_allB: 16 cells a tile, 7x7", PAIRS(16, 7, 2)),
    P10("B_16x7", "B: 16 cells a tile, 7x7", PAIRS(16, 7, 3)),
    P10("AA_16x7", "AA: 16 cells a tile, 7x7", PAIRS(16, 7, 4)),
    P10("quad_4x3", "quad: 4 cells a tile, 3x3", PAIRS(4, 3, 0)),
    P10("AB_4x3", "AB: 4 cells a tile, 3x3", PAIRS(4, 3, 1)),
    P10("allA_allB_4x3", "allA_allB: 4 cells a tile, 3x3", PAIRS(4, 3, 2)),
    P10("B_4x3", "B: 4 cells a tile, 3x3", PAIRS(4, 3, 3)),
    P10("AA_4x3", "AA: 4 cells a tile, 3x3", PAIRS(4, 3, 4)),
    P10("quad_4x6", "quad: 4 cells a tile, 6x6", PAIRS(4, 6, 0)),
    P10("AB_4x6", "AB: 4 cells a tile, 6x6", PAIRS(4, 6, 1)),
    P10("allA_allB_4x6", "allA_allB: 4 cells a tile, 6x6", PAIRS(4, 6, 2)),
    P10("B_4x6", "B: 4 cells a tile, 6x6", PAIRS(4, 6, 3)),
    P10("AA_4x6", "AA: 4 cells a tile, 6x6", PAIRS(4, 6, 4)),
    P10("quad_4x12", "quad: 4 cells a tile, 12x12", PAIRS(4, 12, 0)),
    P10("AB_4x12", "AB: 4 cells a tile, 12x12", PAIRS(4, 12, 1)),
    P10("allA_allB_4x12", "allA_allB: 4 cells a tile, 12x12", PAIRS(4, 12, 2)),
    P10("B_4x12", "B: 4 cells a tile, 12x12", PAIRS(4, 12, 3)),
    P10("AA_4x12", "AA: 4 cells a tile, 12x12", PAIRS(4, 12, 4)),
};
#elif ROUND == 11
/* Round 10: a quad's two halves cost more together than apart (16 a tile), in any order.
 * Whether by touching or by the count a tile (A and B apart; A/B alternating; 32 a tile). */
#define A11(name, desc, a) {name, desc, DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_apart, a, 0}
static const scene_t scenes[] = {
    {"empty", "no polygons", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_empty, 0, 0},
    A11("A_16x2", "A each 8x8 cell, 2", APART(8, 8, 2, 0)),
    A11("AB_16x2", "A and B each 8x8 cell, 2", APART(8, 8, 2, 3)),
    A11("mix_16x2", "A or B alternating, 8x8 cells, 2", APART(8, 8, 2, 1)),
    A11("apart_16x2", "A, and B moved right 2, each 8x8 cell", APART(8, 8, 2, 2)),
    A11("A_32x2", "A each 8x4 cell (32 a tile), 2", APART(8, 4, 2, 0)),
    A11("B_32x2", "B each 8x4 cell (32 a tile), 2", APART(8, 4, 2, 4)),
    A11("mix_32x2", "A or B alternating, 8x4 cells, 2", APART(8, 4, 2, 1)),
    A11("A_64x2", "A each 4x4 cell (64 a tile), 2", APART(4, 4, 2, 0)),
    A11("A_8x2", "A each 8x16 cell (8 a tile), 2", APART(8, 16, 2, 0)),
    A11("AB_8x2", "A and B each 8x16 cell (8 a tile), 2", APART(8, 16, 2, 3)),
    A11("A_16x3", "A each 8x8 cell, 3", APART(8, 8, 3, 0)),
    A11("AB_16x3", "A and B each 8x8 cell, 3", APART(8, 8, 3, 3)),
    A11("mix_16x3", "A or B alternating, 8x8 cells, 3", APART(8, 8, 3, 1)),
    A11("apart_16x3", "A, and B moved right 3, each 8x8 cell", APART(8, 8, 3, 2)),
    A11("A_32x3", "A each 8x4 cell (32 a tile), 3", APART(8, 4, 3, 0)),
    A11("B_32x3", "B each 8x4 cell (32 a tile), 3", APART(8, 4, 3, 4)),
    A11("mix_32x3", "A or B alternating, 8x4 cells, 3", APART(8, 4, 3, 1)),
    A11("A_64x3", "A each 4x4 cell (64 a tile), 3", APART(4, 4, 3, 0)),
    A11("A_8x3", "A each 8x16 cell (8 a tile), 3", APART(8, 16, 3, 0)),
    A11("AB_8x3", "A and B each 8x16 cell (8 a tile), 3", APART(8, 16, 3, 3)),
    A11("A_16x5", "A each 8x8 cell, 5", APART(8, 8, 5, 0)),
    A11("AB_16x5", "A and B each 8x8 cell, 5", APART(8, 8, 5, 3)),
    A11("mix_16x5", "A or B alternating, 8x8 cells, 5", APART(8, 8, 5, 1)),
    A11("apart_16x5", "A, and B moved right 5, 16x8 cells (8 a tile)", APART(16, 8, 5, 2)),
    A11("AB_8wx5", "A and B each 16x8 cell (8 a tile), 5", APART(16, 8, 5, 3)),
    A11("A_16x7", "A each 8x8 cell, 7", APART(8, 8, 7, 0)),
    A11("AB_16x7", "A and B each 8x8 cell, 7", APART(8, 8, 7, 3)),
    A11("mix_16x7", "A or B alternating, 8x8 cells, 7", APART(8, 8, 7, 1)),
    A11("apart_16x7", "A, and B moved right 7, 16x8 cells (8 a tile)", APART(16, 8, 7, 2)),
    A11("AB_8wx7", "A and B each 16x8 cell (8 a tile), 7", APART(16, 8, 7, 3)),
};
#elif ROUND == 12
/* Rounds 9-11: small opaque triangles cost by their number a tile, yet op_grid_8 (16
 * 8x8 quads a tile, tiled, aligned) little. Tiled or with background between, aligned
 * or not. */
#define G12(name, desc, a) {name, desc, DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_grid2, a, 0}
static const scene_t scenes[] = {
    {"empty", "no polygons", DM_640x480, PM_RGB565, &P_BIG, no_setup, draw_empty, 0, 0},
    G12("g8_s8_o0", "quads every 8, 8 square, 0 in", GRID2(8, 8, 0)),
    G12("g8_s8_o1", "quads every 8, 8 square, 1 in", GRID2(8, 8, 1)),
    G12("g8_s8_o2", "quads every 8, 8 square, 2 in", GRID2(8, 8, 2)),
    G12("g8_s8_o4", "quads every 8, 8 square, 4 in", GRID2(8, 8, 4)),
    G12("g8_s7_o0", "quads every 8, 7 square, 0 in", GRID2(8, 7, 0)),
    G12("g8_s7_o1", "quads every 8, 7 square, 1 in", GRID2(8, 7, 1)),
    G12("g8_s6_o0", "quads every 8, 6 square, 0 in", GRID2(8, 6, 0)),
    G12("g8_s6_o1", "quads every 8, 6 square, 1 in", GRID2(8, 6, 1)),
    G12("g8_s6_o2", "quads every 8, 6 square, 2 in", GRID2(8, 6, 2)),
    G12("g8_s4_o0", "quads every 8, 4 square, 0 in", GRID2(8, 4, 0)),
    G12("g8_s4_o2", "quads every 8, 4 square, 2 in", GRID2(8, 4, 2)),
    G12("g8_s4_o4", "quads every 8, 4 square, 4 in", GRID2(8, 4, 4)),
    G12("g8_s2_o0", "quads every 8, 2 square, 0 in", GRID2(8, 2, 0)),
    G12("g8_s2_o1", "quads every 8, 2 square, 1 in", GRID2(8, 2, 1)),
    G12("g8_s2_o3", "quads every 8, 2 square, 3 in", GRID2(8, 2, 3)),
    G12("g16_s16_o0", "quads every 16, 16 square, 0 in", GRID2(16, 16, 0)),
    G12("g16_s16_o4", "quads every 16, 16 square, 4 in", GRID2(16, 16, 4)),
    G12("g16_s16_o8", "quads every 16, 16 square, 8 in", GRID2(16, 16, 8)),
    G12("g16_s15_o0", "quads every 16, 15 square, 0 in", GRID2(16, 15, 0)),
    G12("g16_s15_o1", "quads every 16, 15 square, 1 in", GRID2(16, 15, 1)),
    G12("g16_s12_o0", "quads every 16, 12 square, 0 in", GRID2(16, 12, 0)),
    G12("g16_s12_o2", "quads every 16, 12 square, 2 in", GRID2(16, 12, 2)),
    G12("g16_s8_o0", "quads every 16, 8 square, 0 in", GRID2(16, 8, 0)),
    G12("g16_s8_o4", "quads every 16, 8 square, 4 in", GRID2(16, 8, 4)),
    G12("g16_s8_o8", "quads every 16, 8 square, 8 in", GRID2(16, 8, 8)),
};
#elif ROUND == 13
/* The display's reads in other video modes: the console is on a VGA cable, so KOS sets
 * VGA timing whatever the mode asked for; tv_apply writes a TV mode's display registers
 * after the scene is set up (the render itself as VGA's). Each scene swept over the
 * start lines, display on and off; an M record gives the mode's raster as measured. */
#define V13(name, desc, dm, pm, setup, draw, tv) {name, desc, dm, pm, &P_OP_TR, setup, draw, 0, 1, tv}
static const scene_t scenes[] = {
    V13("empty", "no polygons, VGA 640x480 (as run 1)", DM_640x480, PM_RGB565, no_setup, draw_empty, 0),
    V13("empty_ntsc_il", "no polygons, NTSC 640x480 interlaced", DM_640x480, PM_RGB565, no_setup, draw_empty, 1),
    V13("empty_pal_il", "no polygons, PAL 640x480 interlaced", DM_640x480, PM_RGB565, no_setup, draw_empty, 2),
    V13("empty_320_vga", "no polygons, VGA 320x240 (lines doubled)", DM_320x240, PM_RGB565, no_setup, draw_empty, 0),
    V13("empty_320_ntsc", "no polygons, NTSC 320x240", DM_320x240, PM_RGB565, no_setup, draw_empty, 3),
    V13("empty_320_pal", "no polygons, PAL 320x240", DM_320x240, PM_RGB565, no_setup, draw_empty, 4),
    V13("empty_0888", "no polygons, VGA 640x480 0888", DM_640x480, PM_RGB0888, no_setup, draw_empty, 0),
    V13("empty_0888_ntsc_il", "no polygons, NTSC 640x480 interlaced 0888", DM_640x480, PM_RGB0888, no_setup, draw_empty, 1),
    V13("empty_0888_pal_il", "no polygons, PAL 640x480 interlaced 0888", DM_640x480, PM_RGB0888, no_setup, draw_empty, 2),
    V13("tex_565_tw", "full-screen opaque, 256x256 565 twiddled, point, VGA", DM_640x480, PM_RGB565, setup_tex, draw_tex, 0),
    V13("tex_ntsc_il", "the same, NTSC interlaced", DM_640x480, PM_RGB565, setup_tex, draw_tex, 1),
    V13("tex_pal_il", "the same, PAL interlaced", DM_640x480, PM_RGB565, setup_tex, draw_tex, 2),
    V13("tex_320_vga", "the same, VGA 320x240", DM_320x240, PM_RGB565, setup_tex, draw_tex, 0),
    V13("tex_320_ntsc", "the same, NTSC 320x240", DM_320x240, PM_RGB565, setup_tex, draw_tex, 3),
};
#endif
#define NSCENE (int)(sizeof scenes / sizeof *scenes)

/* A TV mode's display registers (KOS's vid_builtin values, written as vid_set_mode_ex
 * does for a cable that is not VGA): 1 NTSC 640x480 interlaced, 2 PAL 640x480
 * interlaced, 3 NTSC 320x240, 4 PAL 320x240. The picture on the VGA monitor is lost
 * until the next vid_set_mode. */
static void tv_apply(int tv, int pm) {
    static const struct { int il, pal, scan, clk, bx, by, i1, i2, hb1, hb2, vb1, vb2; } T[] = {
        {0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0},
        {1, 0, 524, 857, 164, 18, 21, 260, 126, 837, 36, 516},
        {1, 1, 624, 863, 174, 45, 21, 260, 141, 843, 44, 620},
        {0, 0, 262, 857, 164, 24, 21, 260, 141, 843, 24, 263},
        {0, 1, 312, 863, 174, 45, 21, 260, 141, 843, 44, 620},
    };
    if(tv <= 0 || tv > 4) return;
    int bpp = pm == PM_RGB0888 ? 4 : pm == PM_RGB888 ? 3 : 2;
    uint32_t w = vid_mode->width, h = vid_mode->height, words = w * bpp / 4;
    int old = irq_disable();
    /* No VGA clock (bit 23), no line doubling (bit 1). */
    PVR_REG_W(0x044, PVR_REG_R(0x044) & ~((1u << 23) | 2u));
    if(T[tv].il) {
        PVR_REG_W(0x05C, (words - 1) | ((words + 1) << 20) | ((h / 2 - 1) << 10));
        PVR_REG_W(0x054, PVR_REG_R(0x050) + w * bpp);
    }
    else
        PVR_REG_W(0x05C, (words - 1) | (1u << 20) | ((h - 1) << 10));
    PVR_REG_W(0x0CC, (uint32_t)T[tv].i1 << 16 | T[tv].i2);
    PVR_REG_W(0x0D0, 0x100u | (T[tv].il ? 0x10u | (T[tv].pal ? 0x80u : 0x40u) : 0));
    PVR_REG_W(0x0D4, (uint32_t)T[tv].hb1 << 16 | T[tv].hb2);
    PVR_REG_W(0x0DC, (uint32_t)T[tv].vb1 << 16 | T[tv].vb2);
    PVR_REG_W(0x0D8, (uint32_t)T[tv].scan << 16 | T[tv].clk);
    PVR_REG_W(0x0EC, T[tv].bx);
    PVR_REG_W(0x0F0, (uint32_t)(T[tv].by + T[tv].pal) << 16 | T[tv].by);
    irq_restore(old);
}

/* The raster as it runs: the highest line SPG_STATUS shows, the cycles from one line 0
 * to the next and across 100 lines, and whether the field bit (10) was seen set. */
static int raster(const char *name) {
    int old = irq_disable();
    wait_line(0);
    uint64_t t0 = now();
    int max = 0, field = 0;
    for(;;) {
        uint32_t st = SPG_STATUS;
        int l = st & 0x3FF;
        if(l > max) max = l;
        field |= (st >> 10) & 1;
        if(l == 0 && max > 100) break;
    }
    uint64_t t1 = now();
    wait_line(20);
    uint64_t a = now();
    wait_line(120);
    uint64_t b = now();
    /* A second pass: the field bit over the next two rasters. */
    int f2 = 0;
    for(int k = 0; k < 2; k++) {
        wait_line(5);
        f2 = f2 * 2 + ((SPG_STATUS >> 10) & 1);
    }
    irq_restore(old);
    outf("M %s maxline %d frame %lu lines100 %lu field %d %d FB_R_CTRL %08lx FB_R_SIZE %08lx SPG_CONTROL %08lx SPG_LOAD %08lx SPG_VBLANK %08lx\n", name, max,
         (unsigned long)(t1 - t0), (unsigned long)(b - a), field, f2, (unsigned long)PVR_REG_R(0x044), (unsigned long)PVR_REG_R(0x05C),
         (unsigned long)PVR_REG_R(0x0D0), (unsigned long)PVR_REG_R(0x0D8), (unsigned long)PVR_REG_R(0x0DC));
    return max;
}

int main(void) {
    hil_quiet = 1;
    dbglog_set_level(DBG_DEAD);
    for(int i = 0; i < NSCENE; i++) {
        const scene_t *s = &scenes[i];
        arg = s->arg;
        vid_set_mode(s->dm, s->pm);
        if(pvr_init(s->params) < 0) { outf("E %s pvr_init\n", s->name); continue; }
        hil_ta_set_lists(s->params);
        pvr_set_bg_color(0.1f, 0.2f, 0.3f);
        s->setup();
        hil_render_frames(s->draw, 3);
        outf("S %s %s\n", s->name, s->desc);
        int lines = 525;
#if ROUND == 13
        tv_apply(s->tv, s->pm);
        /* (A few rasters for the new timing to take; then what it is.) */
        for(int k = 0; k < 6; k++) wait_line(10);
        lines = raster(s->name);
#endif
        for(int d = 1; d >= 0; d--)
            for(int r = 0; r < REPS; r++) time_one(s->name, d, LINE0, r);
        if(s->sweep)
            for(int d = 1; d >= 0; d--)
                for(int l = 0; l < lines; l += 20) time_one(s->name, d, l, 0);
        pvr_shutdown();
    }
    vid_set_mode(DM_640x480, PM_RGB565);
#ifdef PRINT
    /* The emulator's build: the records printed (dcload output does not stall there). */
    fwrite(out_mem, 1, out_len, stdout);
#endif
    dcache_wback_range((uintptr_t)out_mem, sizeof out_mem);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)out_mem & 0x1FFFFFFF) | 0x80000000), out_len);
    printf("T done\n");
    fflush(stdout);
    return 0;
}
