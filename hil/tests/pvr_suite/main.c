/* PVR fixture suite.
 *
 * Each scene is rendered by KOS for a few frames, then captured by
 * hil_capture_scene() into "<scene>.{pvr_regs,vram_pre,vram_post}.bin".
 * Every scene is self-contained: it sets the video mode, initialises the
 * PVR with its own parameters, uploads its own textures, and shuts the PVR
 * down afterwards.
 */
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <math.h>
#include "hil_capture.h"
#include "util.h"

typedef struct {
    const char *name;
    const char *desc;
    int dm;
    vid_pixel_mode_t pm;
    const pvr_init_params_t *params;
    void (*setup)(void);
    void (*draw)(void);
    int rtt;
    /* Run after KOS's frames, before the capture's re-render (0: none). */
    void (*post)(void);
} scene_t;

/* ---- init parameter sets -------------------------------------------- */

static const pvr_init_params_t P_OP_TR = {
    { PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    512 * 1024, 0, 0, 0, 3, 0
};
static const pvr_init_params_t P_ALL = {
    { PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16 },
    512 * 1024, 0, 0, 0, 3, 0
};
static const pvr_init_params_t P_PRESORT = {
    { PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    512 * 1024, 0, 0, 1, 3, 0
};
static const pvr_init_params_t P_SMALL_BINS = {
    { PVR_BINSIZE_8, PVR_BINSIZE_0, PVR_BINSIZE_8, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    512 * 1024, 0, 0, 0, 6, 0
};
static const pvr_init_params_t P_BIG_BINS = {
    { PVR_BINSIZE_32, PVR_BINSIZE_0, PVR_BINSIZE_32, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    512 * 1024, 0, 0, 0, 3, 0
};
static const pvr_init_params_t P_Z_BIG = {
    { PVR_BINSIZE_32, PVR_BINSIZE_0, PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    1024 * 1024, 0, 0, 0, 6, 0
};
static const pvr_init_params_t P_FSAA = {
    { PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_16, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    512 * 1024, 0, 1, 0, 3, 0
};

static void no_setup(void) {}

/* ===================================================================== */
/* Geometry / ISP                                                        */
/* ===================================================================== */

static void draw_shading(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    for(int mode = 0; mode < 2; mode++) {
        c.gen.shading = mode ? PVR_SHADE_FLAT : PVR_SHADE_GOURAUD;
        send_cxt(&c);
        float ox = mode ? 330.0f : 10.0f;
        for(int i = 0; i < 4; i++) {
            float y = 20.0f + i * 115.0f;
            tri(ox, y + 100, ox + 150, y, ox + 300, y + 100, 0.5f,
                0xFFFF0000, 0xFF00FF00, 0xFF0000FF);
            /* strip of 4 triangles: flat takes the colour of each tri's last vertex */
            if(i == 3) {
                vtx(PVR_CMD_VERTEX, ox, y + 100, 0.6f, 0, 0, 0xFFFFFFFF, 0);
                vtx(PVR_CMD_VERTEX, ox + 50, y + 20, 0.6f, 0, 0, 0xFFFF00FF, 0);
                vtx(PVR_CMD_VERTEX, ox + 100, y + 100, 0.6f, 0, 0, 0xFF00FFFF, 0);
                vtx(PVR_CMD_VERTEX, ox + 150, y + 20, 0.6f, 0, 0, 0xFFFFFF00, 0);
                vtx(PVR_CMD_VERTEX, ox + 200, y + 100, 0.6f, 0, 0, 0xFF808080, 0);
                vtx(PVR_CMD_VERTEX_EOL, ox + 250, y + 20, 0.6f, 0, 0, 0xFF000000, 0);
            }
            else {
                /* extreme colour ranges to probe interpolation precision */
                uint32_t a = i == 0 ? 0xFF000000 : i == 1 ? 0xFF010101 : 0xFFFEFEFE;
                uint32_t b = i == 0 ? 0xFFFFFFFF : i == 1 ? 0xFF020202 : 0xFFFFFFFF;
                quad4(ox + 200, y + 10, ox + 310, y + 105, 0.7f, a, b, b, a);
            }
        }
    }
    pvr_list_finish();
}

static void draw_subpixel(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    /* tiny triangles at every 1/16-pixel offset, three sizes */
    for(int s = 0; s < 3; s++) {
        float size = s == 0 ? 3.0f : s == 1 ? 1.0f : 0.5f;
        for(int i = 0; i < 16; i++) {
            float fx = i / 16.0f, fy = (15 - i) / 16.0f;
            float x = 20.0f + i * 38.0f + fx, y = 20.0f + s * 24.0f + fy;
            tri(x, y + size, x + size * 0.5f, y, x + size, y + size, 0.5f,
                0, 0, 0xFFFFFF00);
        }
    }
    /* fan sharing a fractional centre: fill convention, no cracks/overlap */
    float cx = 200.37f, cy = 300.61f;
    for(int i = 0; i < 32; i++) {
        float a0 = i * 2.0f * F_PI / 32.0f, a1 = (i + 1) * 2.0f * F_PI / 32.0f;
        uint32_t col = (i & 1) ? 0xFFFF4040 : 0xFF40A0FF;
        tri(cx, cy, cx + 120.0f * fcos(a0), cy + 120.0f * fsin(a0),
            cx + 120.0f * fcos(a1), cy + 120.0f * fsin(a1), 0.5f, 0, 0, col);
    }
    /* slivers */
    for(int i = 0; i < 8; i++) {
        float w = 0.1f + i * 0.1f;
        float x = 360.0f + i * 32.0f + i * 0.13f;
        tri(x, 90, x + w, 90, x + 20.0f, 470, 0.5f, 0, 0, 0xFF00FF00);
    }
    /* edges exactly on integer and half-integer coordinates */
    for(int i = 0; i < 4; i++) {
        float o = i * 0.25f;
        float x = 360.0f + i * 70.0f + o, y = 60.0f + o;
        quad(x, y, x + 9.0f, y + 9.0f, 0.6f, 0, 0, 0, 0, 0xFFFF00FF, 0);
        tri(x, y + 20.0f, x + 10.0f, y + 20.0f, x, y + 30.0f, 0.6f, 0, 0, 0xFF00FFFF);
        tri(x + 10.0f, y + 20.0f, x + 10.0f, y + 30.0f, x, y + 30.0f, 0.6f, 0, 0, 0xFFFF8000);
    }
    pvr_list_finish();
}

static void draw_tile_edges(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    for(int ty = 0; ty < 15; ty++)
        for(int tx = 0; tx < 20; tx++) {
            float o = ((tx + ty) % 4) * 0.5f - 0.5f; /* -0.5, 0, 0.5, 1.0 */
            float x0 = tx * 32.0f + o, y0 = ty * 32.0f + o;
            uint32_t col = 0xFF000000 | ((tx * 12) << 16) | ((ty * 16) << 8) | (((tx + ty) & 1) ? 0xFF : 0x40);
            quad(x0, y0, x0 + 32.0f, y0 + 32.0f, 0.3f, 0, 0, 0, 0, col, 0);
        }
    /* triangles centred on tile corners */
    for(int i = 1; i < 6; i++) {
        float x = i * 96.0f, y = i * 64.0f + 32.0f;
        tri(x - 20, y + 20, x, y - 20, x + 20, y + 20, 0.6f, 0, 0, 0xFFFFFFFF);
    }
    pvr_list_finish();
}

static void draw_strips(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    static const pvr_strip_len_t lens[4] = {
        PVR_STRIP_LEN_1, PVR_STRIP_LEN_2, PVR_STRIP_LEN_4, PVR_STRIP_LEN_6
    };
    for(int s = 0; s < 4; s++) {
        c.gen.strip_len = lens[s];
        send_cxt(&c);
        float y = 20.0f + s * 115.0f;
        int n = 24;
        for(int i = 0; i < n; i++) {
            float x = 10.0f + i * 26.5f;
            float yy = (i & 1) ? y : y + 100.0f;
            uint32_t col = 0xFF000000 | ((i * 10) << 16) | ((255 - i * 10) << 8) | (s * 60);
            vtx(i == n - 1 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, x, yy,
                0.3f + 0.02f * i, 0, 0, col, 0);
        }
    }
    pvr_list_finish();
}

static void draw_depth_compare(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    for(int m = 0; m < 8; m++) {
        float x = 8.0f + m * 78.0f;
        /* reference quad at z = 0.5 */
        c.depth.comparison = PVR_DEPTHCMP_GREATER;
        c.depth.write = true;
        send_cxt(&c);
        quad(x, 20, x + 70, 300, 0.5f, 0, 0, 0, 0, 0xFF2040A0, 0);
        /* test quad: z sweeps 0.3 (top) .. 0.7 (bottom), crossing 0.5 */
        c.depth.comparison = (pvr_depthcmp_mode_t)m;
        send_cxt(&c);
        vtx(PVR_CMD_VERTEX, x + 10, 290, 0.7f, 0, 0, 0xFFFFA000, 0);
        vtx(PVR_CMD_VERTEX, x + 10, 30, 0.3f, 0, 0, 0xFFFFA000, 0);
        vtx(PVR_CMD_VERTEX, x + 60, 290, 0.7f, 0, 0, 0xFF00FF80, 0);
        vtx(PVR_CMD_VERTEX_EOL, x + 60, 30, 0.3f, 0, 0, 0xFF00FF80, 0);
        /* exactly-equal z probe */
        quad(x + 20, 140, x + 50, 160, 0.5f, 0, 0, 0, 0, 0xFFFFFFFF, 0);
    }
    /* depth-write disabled: the far quad drawn later must show through */
    c.depth.comparison = PVR_DEPTHCMP_GREATER;
    c.depth.write = false;
    send_cxt(&c);
    quad(40, 330, 300, 460, 0.9f, 0, 0, 0, 0, 0xFFFF0000, 0);
    c.depth.write = true;
    send_cxt(&c);
    quad(160, 360, 420, 470, 0.6f, 0, 0, 0, 0, 0xFF00FF00, 0);
    quad(340, 330, 600, 460, 0.9f, 0, 0, 0, 0, 0xFFFF0000, 0);
    quad(460, 360, 630, 470, 0.6f, 0, 0, 0, 0, 0xFF00FF00, 0);
    pvr_list_finish();
}

static void setup_culling(void) {
    PVR_REG_W(0x078, f2u(2.0f)); /* FPU_CULL_VAL */
}

static void draw_culling(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    for(int m = 0; m < 4; m++) {
        c.gen.culling = (pvr_cull_mode_t)m;
        send_cxt(&c);
        float x = 10.0f + m * 158.0f;
        /* clockwise on screen */
        tri(x, 150, x + 70, 20, x + 140, 150, 0.5f, 0xFFFF0000, 0xFFFF0000, 0xFFFF8080);
        /* counter-clockwise on screen */
        tri(x, 180, x + 140, 180, x + 70, 310, 0.5f, 0xFF00FF00, 0xFF00FF00, 0xFF80FF80);
        /* tiny triangles with areas around FPU_CULL_VAL, both windings */
        for(int i = 0; i < 8; i++) {
            float s = 0.75f + i * 0.5f;
            float tx = x + 10 + i * 16.0f;
            tri(tx, 340 + s, tx + s * 0.5f, 340, tx + s, 340 + s, 0.5f, 0, 0, 0xFFFFFF00);
            tri(tx, 380, tx + s, 380, tx + s * 0.5f, 380 + s, 0.5f, 0, 0, 0xFF00FFFF);
        }
    }
    pvr_list_finish();
}

static void draw_z_extremes(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    static const float zs[][2] = {
        { 1.0f, 1.0f },                 /* equal: submission order decides */
        { 1.0f, 1.0000001f },           /* 1 ulp apart */
        { 0.5f, 0.50000006f },
        { 1e-6f, 2e-6f },
        { 1e-30f, 1e-29f },
        { 1e6f, 1.0000001e6f },
        { 1e30f, 2e30f },
        { 3.0e-39f, 6.0e-39f },          /* denormals */
        { 0.0f, 1e-20f },
        { -1.0f, 0.5f },                 /* negative 1/w */
    };
    for(int i = 0; i < 10; i++) {
        float x = 10.0f + (i % 5) * 126.0f, y = 20.0f + (i / 5) * 230.0f;
        quad(x, y, x + 80, y + 150, zs[i][0], 0, 0, 0, 0, 0xFFFF2020, 0);
        quad(x + 40, y + 50, x + 120, y + 200, zs[i][1], 0, 0, 0, 0, 0xFF20FF20, 0);
        quad(x + 20, y + 100, x + 100, y + 220, zs[i][0], 0, 0, 0, 0, 0xFF2020FF, 0);
    }
    pvr_list_finish();
}

static void draw_guard_band(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    tri(-5000, 470, 320, -8000, 7000, 400, 0.2f, 0xFF400000, 0xFF004000, 0xFF000040);
    tri(-100, -100, 200, -50, -50, 250, 0.4f, 0xFFFF0000, 0xFFFFFF00, 0xFFFFFFFF);
    tri(700, 200, 500, 600, 800, 700, 0.4f, 0xFF00FF00, 0xFF00FFFF, 0xFFFFFFFF);
    tri(-1e5f, 240, 320, 230, 320, 250, 0.5f, 0xFFFF00FF, 0xFF00FFFF, 0xFFFFFF00);
    /* completely off-screen, must not affect anything */
    tri(-500, -500, -400, -500, -450, -400, 0.9f, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF);
    tri(700, 500, 900, 500, 800, 900, 0.9f, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF);
    /* exact screen rectangle */
    quad(0, 0, 640, 480, 0.1f, 0, 0, 0, 0, 0xFF101010, 0);
    pvr_list_finish();
}

static void draw_op_many(void) {
    rng_seed(1234);
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    for(int i = 0; i < 3000; i++) {
        float x = frand(-10, 650), y = frand(-10, 490), s = frand(2, 24);
        tri(x, y + s, x + frand(-s, s), y - s, x + s, y + frand(-s, s), frand(0.01f, 1.0f),
            0xFF000000 | rng(), 0xFF000000 | rng(), 0xFF000000 | rng());
    }
    pvr_list_finish();
}

static void draw_tile_stress(void) {
    rng_seed(99);
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    for(int i = 0; i < 400; i++) {
        float x = frand(300, 340), y = frand(220, 260);
        tri(x - 30, y + 30, x, y - 30, x + 30, y + 30, frand(0.01f, 1.0f),
            0xFF000000 | rng(), 0xFF000000 | rng(), 0xFF000000 | rng());
    }
    pvr_list_finish();
}

/* ===================================================================== */
/* Textures / TSP                                                        */
/* ===================================================================== */

static pvr_ptr_t T[16];

static void setup_tex_nontwiddled(void) {
    T[0] = tex16(64, 64, 0, pat_1555_cutout);
    T[1] = tex16(64, 64, 0, pat_565_checker);
    T[2] = tex16(64, 64, 0, pat_4444_gradient);
    T[3] = texyuv(64, 64);
    /* strided: 96 pixels wide in a 128-wide UV space (TEXT_CONTROL stride) */
    T[4] = tex16(96, 64, 0, pat_565_grid);
    pvr_txr_set_stride(96);
    /* non-square, non-twiddled */
    T[5] = tex16(128, 32, 0, pat_565_checker);
}

static void draw_tex_nontwiddled(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.01f, 40);
    static const int fmts[4] = { PVR_TXRFMT_ARGB1555, PVR_TXRFMT_RGB565, PVR_TXRFMT_ARGB4444,
                                 PVR_TXRFMT_YUV422 };
    pvr_poly_cxt_t c;
    for(int i = 0; i < 4; i++) {
        c = cx_txr(PVR_LIST_OP_POLY, fmts[i] | PVR_TXRFMT_NONTWIDDLED, 64, 64, T[i], PVR_FILTER_NEAREST);
        c.txr.env = PVR_TXRENV_REPLACE;
        send_cxt(&c);
        float x = 10.0f + i * 155.0f;
        quad(x, 10, x + 128, 138, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    }
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_NONTWIDDLED | PVR_TXRFMT_X32_STRIDE,
               128, 64, T[4], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    quad(10, 300, 202, 428, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_NONTWIDDLED, 128, 32, T[5],
               PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    quad(230, 300, 630, 400, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    pvr_list_finish();

    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int i = 0; i < 4; i++) {
        c = cx_txr(PVR_LIST_TR_POLY, fmts[i] | PVR_TXRFMT_NONTWIDDLED, 64, 64, T[i], PVR_FILTER_NEAREST);
        c.txr.env = PVR_TXRENV_REPLACE;
        send_cxt(&c);
        float x = 10.0f + i * 155.0f;
        quad(x, 150, x + 128, 278, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    }
    pvr_list_finish();
}

static const struct { int w, h; } tw_sizes[] = {
    { 8, 8 }, { 64, 64 }, { 256, 256 }, { 64, 16 }, { 16, 64 }, { 128, 8 }, { 8, 128 }, { 1024, 8 }
};

static void setup_tex_twiddled(void) {
    T[0] = tex16(64, 64, 1, pat_1555_cutout);
    T[1] = tex16(64, 64, 1, pat_565_checker);
    T[2] = tex16(64, 64, 1, pat_4444_gradient);
    for(int i = 0; i < 8; i++)
        T[3 + i] = tex16(tw_sizes[i].w, tw_sizes[i].h, 1, pat_565_checker);
}

static void draw_tex_twiddled(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.01f, 40);
    static const int fmts[3] = { PVR_TXRFMT_ARGB1555, PVR_TXRFMT_RGB565, PVR_TXRFMT_ARGB4444 };
    pvr_poly_cxt_t c;
    for(int i = 0; i < 3; i++) {
        c = cx_txr(PVR_LIST_OP_POLY, fmts[i] | PVR_TXRFMT_TWIDDLED, 64, 64, T[i], PVR_FILTER_NEAREST);
        c.txr.env = PVR_TXRENV_REPLACE;
        send_cxt(&c);
        float x = 10.0f + i * 140.0f;
        quad(x, 10, x + 128, 138, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    }
    for(int i = 0; i < 8; i++) {
        c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED,
                   tw_sizes[i].w, tw_sizes[i].h, T[3 + i], PVR_FILTER_NEAREST);
        c.txr.env = PVR_TXRENV_REPLACE;
        send_cxt(&c);
        float x = 10.0f + (i % 4) * 157.0f, y = 290.0f + (i / 4) * 95.0f;
        quad(x, y, x + 150, y + 88, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    }
    pvr_list_finish();

    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int i = 0; i < 3; i++) {
        c = cx_txr(PVR_LIST_TR_POLY, fmts[i] | PVR_TXRFMT_TWIDDLED, 64, 64, T[i], PVR_FILTER_NEAREST);
        c.txr.env = PVR_TXRENV_REPLACE;
        send_cxt(&c);
        float x = 10.0f + i * 140.0f;
        quad(x, 150, x + 128, 278, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    }
    pvr_list_finish();
}

static void setup_tex_vq(void) {
    T[0] = texvq(64, 64, 0);
    T[1] = texvq(128, 32, 0);
    T[2] = texvq(64, 64, 1);
    T[3] = texvq(256, 256, 0);
}

static void draw_tex_vq(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.01f, 40);
    pvr_poly_cxt_t c;
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED | PVR_TXRFMT_VQ_ENABLE,
               64, 64, T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    quad(10, 10, 266, 266, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED | PVR_TXRFMT_VQ_ENABLE,
               128, 32, T[1], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    quad(10, 290, 394, 386, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED | PVR_TXRFMT_VQ_ENABLE,
               256, 256, T[3], PVR_FILTER_BILINEAR);
    c.txr.env = PVR_TXRENV_MODULATE;
    send_cxt(&c);
    vtx(PVR_CMD_VERTEX, 420, 470, 1.0f, 0, 2, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX, 480, 290, 0.2f, 0, 0, 0xFFFF8080, 0);
    vtx(PVR_CMD_VERTEX, 630, 470, 1.0f, 2, 2, 0xFF8080FF, 0);
    vtx(PVR_CMD_VERTEX_EOL, 600, 290, 0.2f, 2, 0, 0xFF80FF80, 0);
    pvr_list_finish();

    pvr_list_begin(PVR_LIST_TR_POLY);
    c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED | PVR_TXRFMT_VQ_ENABLE,
               64, 64, T[2], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    quad(290, 10, 546, 266, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    pvr_list_finish();
}

static pvr_palfmt_t pal_fmt;

static void fill_palette(pvr_palfmt_t fmt) {
    pvr_set_pal_format(fmt);
    for(int i = 0; i < 1024; i++) {
        uint32_t r = (i * 37) & 255, g = (i * 11 + 64) & 255, b = (i * 5 + (i >> 4) * 40) & 255;
        uint32_t a = (i & 15) * 17;
        uint32_t v;
        switch(fmt) {
            case PVR_PAL_ARGB1555: v = ((a >= 128) << 15) | ((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3); break;
            case PVR_PAL_RGB565:   v = ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3); break;
            case PVR_PAL_ARGB4444: v = ((a >> 4) << 12) | ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4); break;
            default:               v = (a << 24) | (r << 16) | (g << 8) | b; break;
        }
        pvr_set_pal_entry(i, v);
    }
}

static void setup_pal(void) {
    fill_palette(pal_fmt);
    T[0] = texpal(64, 64, 8);
    T[1] = texpal(64, 64, 4);
    T[2] = texpal(32, 128, 4);
    T[3] = texpal(128, 16, 8);
}
static void setup_pal_argb8888(void) { pal_fmt = PVR_PAL_ARGB8888; setup_pal(); }
static void setup_pal_argb1555(void) { pal_fmt = PVR_PAL_ARGB1555; setup_pal(); }
static void setup_pal_rgb565(void)   { pal_fmt = PVR_PAL_RGB565;   setup_pal(); }
static void setup_pal_argb4444(void) { pal_fmt = PVR_PAL_ARGB4444; setup_pal(); }

static void draw_pal(void) {
    draw_backdrop(0.01f, 40);
    pvr_poly_cxt_t c;
    for(int list = 0; list < 2; list++) {
        pvr_list_t l = list ? PVR_LIST_TR_POLY : PVR_LIST_OP_POLY;
        if(list) {
            pvr_list_finish();
            pvr_list_begin(PVR_LIST_TR_POLY);
        }
        float y = list ? 250.0f : 10.0f;
        for(int bank = 0; bank < 2; bank++) {
            c = cx_txr(l, PVR_TXRFMT_PAL8BPP | PVR_TXRFMT_8BPP_PAL(bank * 2), 64, 64, T[0], PVR_FILTER_NEAREST);
            c.txr.env = PVR_TXRENV_REPLACE;
            send_cxt(&c);
            quad(10 + bank * 110, y, 110 + bank * 110, y + 100, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
        }
        for(int bank = 0; bank < 3; bank++) {
            static const int banks[3] = { 0, 5, 63 };
            c = cx_txr(l, PVR_TXRFMT_PAL4BPP | PVR_TXRFMT_4BPP_PAL(banks[bank]), 64, 64, T[1], PVR_FILTER_NEAREST);
            c.txr.env = PVR_TXRENV_REPLACE;
            send_cxt(&c);
            quad(230 + bank * 110, y, 330 + bank * 110, y + 100, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
        }
        c = cx_txr(l, PVR_TXRFMT_PAL4BPP | PVR_TXRFMT_4BPP_PAL(17), 32, 128, T[2], PVR_FILTER_BILINEAR);
        c.txr.env = PVR_TXRENV_MODULATE;
        send_cxt(&c);
        quad(570, y, 630, y + 220, 0.5f, 0, 0, 1, 1, 0xFFFFC080, 0);
        c = cx_txr(l, PVR_TXRFMT_PAL8BPP | PVR_TXRFMT_8BPP_PAL(3), 128, 16, T[3], PVR_FILTER_BILINEAR);
        c.txr.env = PVR_TXRENV_MODULATE;
        send_cxt(&c);
        quad(10, y + 120, 550, y + 220, 0.5f, 0, 0, 1, 1, 0xFF80C0FF, 0);
    }
    pvr_list_finish();
}
static void draw_pal_wrap(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_pal();
}

static void setup_tex_filter(void) {
    T[0] = tex16(8, 8, 1, pat_565_checker);
    T[1] = tex16(8, 8, 1, pat_4444_gradient);
    T[2] = tex16(256, 256, 1, pat_565_grid);
    T[3] = tex16(64, 64, 0, pat_565_checker);
}

static void draw_tex_filter(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.01f, 40);
    pvr_poly_cxt_t c;
    /* magnification: 8x8 -> 200x200 */
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 8, 8, T[0], PVR_FILTER_BILINEAR);
    send_cxt(&c);
    quad(10, 10, 210, 210, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    /* wrap-around seams with repeat */
    quad(220, 10, 420, 210, 0.5f, -0.5f, -0.5f, 1.5f, 1.5f, 0xFFFFFFFF, 0);
    /* minification without mipmaps: 256 -> 100 */
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256, T[2], PVR_FILTER_BILINEAR);
    send_cxt(&c);
    quad(430, 10, 530, 110, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256, T[2], PVR_FILTER_NEAREST);
    send_cxt(&c);
    quad(540, 10, 640, 110, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    /* bilinear on a non-twiddled texture, rotated */
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_NONTWIDDLED, 64, 64, T[3], PVR_FILTER_BILINEAR);
    send_cxt(&c);
    vtx(PVR_CMD_VERTEX, 470, 250, 0.5f, 0, 1, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX, 540, 130, 0.5f, 0, 0, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX, 560, 300, 0.5f, 1, 1, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX_EOL, 630, 180, 0.5f, 1, 0, 0xFFFFFFFF, 0);
    pvr_list_finish();

    pvr_list_begin(PVR_LIST_TR_POLY);
    /* bilinear alpha interpolation */
    c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED, 8, 8, T[1], PVR_FILTER_BILINEAR);
    send_cxt(&c);
    quad(10, 230, 310, 470, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED, 8, 8, T[1], PVR_FILTER_NEAREST);
    send_cxt(&c);
    quad(320, 320, 460, 470, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    pvr_list_finish();
}

static void setup_uv_modes(void) {
    T[0] = tex16(32, 32, 1, pat_565_checker);
}

static void draw_uv_modes(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 32, 32,
                              T[0], PVR_FILTER_NEAREST);
    for(int clamp = 0; clamp < 4; clamp++)
        for(int flip = 0; flip < 4; flip++) {
            c.txr.uv_clamp = (pvr_uv_clamp_t)clamp;
            c.txr.uv_flip = (pvr_uv_flip_t)flip;
            send_cxt(&c);
            float x = 10.0f + flip * 157.0f, y = 5.0f + clamp * 119.0f;
            quad(x, y, x + 150, y + 112, 0.5f, -1.25f, -0.75f, 2.25f, 1.75f, 0xFFFFFFFF, 0);
        }
    pvr_list_finish();
}

static void setup_mipmap(void) {
    T[0] = texmip565(64);
    T[1] = texmip565(256);
}

static void plane(float x, float w, pvr_poly_cxt_t *c, float urep) {
    send_cxt(c);
    /* receding floor: far edge at top (z = 0.04), near edge at bottom (z = 1) */
    vtx(PVR_CMD_VERTEX, x, 470, 1.0f, 0, 8.0f, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX, x + w * 0.4f, 20, 0.04f, 0, 0, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX, x + w, 470, 1.0f, urep, 8.0f, 0xFFFFFFFF, 0);
    vtx(PVR_CMD_VERTEX_EOL, x + w * 0.6f, 20, 0.04f, urep, 0, 0xFFFFFFFF, 0);
}

static void draw_mipmap(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c;
    static const struct { pvr_filter_mode_t f; int mip; pvr_mip_bias_t bias; int big; } v[] = {
        { PVR_FILTER_NEAREST, 0, PVR_MIPBIAS_NORMAL, 0 },
        { PVR_FILTER_NEAREST, 1, PVR_MIPBIAS_NORMAL, 0 },
        { PVR_FILTER_BILINEAR, 1, PVR_MIPBIAS_NORMAL, 0 },
        { PVR_FILTER_TRILINEAR1, 1, PVR_MIPBIAS_NORMAL, 0 },
        { PVR_FILTER_BILINEAR, 1, PVR_MIPBIAS_0_25, 1 },
        { PVR_FILTER_BILINEAR, 1, PVR_MIPBIAS_2_00, 1 },
        { PVR_FILTER_BILINEAR, 1, PVR_MIPBIAS_3_75, 1 },
    };
    for(int i = 0; i < 7; i++) {
        int sz = v[i].big ? 256 : 64;
        c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, sz, sz,
                   v[i].big ? T[1] : T[0], v[i].f);
        c.txr.mipmap = v[i].mip;
        c.txr.mipmap_bias = v[i].bias;
        c.txr.env = PVR_TXRENV_REPLACE;
        plane(5.0f + i * 90.0f, 88.0f, &c, 2.0f);
    }
    pvr_list_finish();
}


/* ---- mip LOD probes ---------------------------------------------------- */
/* Each cell is one textured quad (two triangles) with the tinted 256x256 mip
   chain, point sampled, REPLACE: the colour of a pixel names its mip level.
   UVs and z are read back from the parameter buffer, so cells are random. */

static void setup_mip_probe(void) { T[0] = texmip565(256); }

static void mip_cell(float x, float y, float s, const float z[4], float u0, float v0,
                     float j11, float j12, float j21, float j22) {
    /* corners: bl, tl, br, tr (strip order); UV is an affine map of the
       cell-local position, so the triangles only differ through z */
    static const float cx[4] = { 0, 0, 1, 1 }, cy[4] = { 1, 0, 1, 0 };
    for(int i = 0; i < 4; i++) {
        float dx = cx[i] * s, dy = cy[i] * s;
        float u = u0 + (j11 * dx + j12 * dy) / 256.0f;
        float v = v0 + (j21 * dx + j22 * dy) / 256.0f;
        vtx(i == 3 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, x + dx, y + dy, z[i], u, v, 0xFFFFFFFF, 0);
    }
}

static void mip_cxt(void) {
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                              T[0], PVR_FILTER_NEAREST);
    c.txr.mipmap = 1;
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
}

/* random Jacobian: log-uniform scale 0.3..40 texels/px, random rotation and
   anisotropy (each axis scaled independently), occasional shear */
static void rand_jacobian(float *j) {
    float sx = expf(frand(-1.2f, 3.7f)), sy = expf(frand(-1.2f, 3.7f));
    float a = frand(0.0f, 2.0f * F_PI), sh = (rng() & 3) == 0 ? frand(-1.0f, 1.0f) : 0.0f;
    float ca = fcos(a), sa = fsin(a);
    j[0] = sx * ca; j[1] = sx * (sh * ca - sa);
    j[2] = sy * sa; j[3] = sy * (sh * sa + ca);
}

static void draw_mip_affine(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    mip_cxt();
    rng_seed(0x4D495041);
    static const float zs[4] = { 0.25f, 0.5f, 1.0f, 2.0f };
    for(int cy = 0; cy < 8; cy++)
        for(int cxi = 0; cxi < 12; cxi++) {
            float j[4];
            rand_jacobian(j);
            float zc = zs[rng() & 3];
            float z[4] = { zc, zc, zc, zc };
            mip_cell(8.0f + cxi * 52.0f, 8.0f + cy * 58.0f, 48.0f, z, frand(0, 1), frand(0, 1),
                     j[0], j[1], j[2], j[3]);
        }
    pvr_list_finish();
}

static void draw_mip_persp(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    mip_cxt();
    rng_seed(0x4D495050);
    for(int cy = 0; cy < 4; cy++)
        for(int cxi = 0; cxi < 6; cxi++) {
            float j[4];
            rand_jacobian(j);
            float z[4];
            for(int i = 0; i < 4; i++)
                z[i] = expf(frand(-1.6f, 0.4f));
            mip_cell(6.0f + cxi * 105.0f, 6.0f + cy * 117.0f, 100.0f, z, frand(0, 1), frand(0, 1),
                     j[0] * 0.3f, j[1] * 0.3f, j[2] * 0.3f, j[3] * 0.3f);
        }
    pvr_list_finish();
}

/* ===================================================================== */

/* ---- bump-map probe ----------------------------------------------------- */
/* 16x16 bump texture: S = elevation sweeps along x, R = rotation along y.
   Top row: OP, REPLACE, so the framebuffer shows the bump texel's RGB.
   Bottom row: TR, REPLACE, blend ZERO / INV_SRC_ALPHA over white, so the
   framebuffer shows 255*(1-alpha). Panels use raw K1,K2,K3,Q offset colours. */

static void setup_bump_probe(void) {
    uint16_t buf[16 * 16];
    for(int y = 0; y < 16; y++)
        for(int x = 0; x < 16; x++)
            buf[twiddle_index(x, y, 16, 16)] = (uint16_t)(((x * 17) << 8) | (y * 17));
    T[0] = pvr_mem_malloc(sizeof(buf));
    pvr_txr_load(buf, T[0], sizeof(buf));
}

static void draw_bump_probe(void) {
    static const uint32_t K[4] = { 0x80000000, 0x00FF0000, 0x0000FF00, 0x4060A040 };
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 0.01f, 0, 0, 0, 0, 0xFFFFFFFF, 0);
    for(int i = 0; i < 4; i++) {
        c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_BUMP | PVR_TXRFMT_TWIDDLED, 16, 16, T[0], PVR_FILTER_NEAREST);
        c.gen.specular = true;
        c.txr.env = PVR_TXRENV_REPLACE;
        send_cxt(&c);
        float x = 16.0f + i * 156.0f;
        quad(x, 16, x + 128, 144, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, K[i]);
    }
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int i = 0; i < 4; i++) {
        c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_BUMP | PVR_TXRFMT_TWIDDLED, 16, 16, T[0], PVR_FILTER_NEAREST);
        c.gen.specular = true;
        c.txr.env = PVR_TXRENV_REPLACE;
        c.txr.alpha = PVR_TXRALPHA_ENABLE; /* 0 = use texture alpha (cx_txr sets 1, "ignore", for TR) */
        c.blend.src = PVR_BLEND_ZERO;
        c.blend.dst = PVR_BLEND_INVSRCALPHA;
        send_cxt(&c);
        float x = 16.0f + i * 156.0f;
        quad(x, 176, x + 128, 304, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, K[i]);
    }
    pvr_list_finish();
}

/* ===================================================================== */

/* ---- bump trig tables ----------------------------------------------------- */
/* 256x16 bump texture: rows 0..7 S = x, R = 0; rows 8..15 S = 0, R = x.
   Each panel (512x64, 2x4 px per texel) is TR, REPLACE, ZERO/INV_SRC_ALPHA
   over white, so the framebuffer shows 255*(1 - bump intensity). */

static void setup_bump_tables(void) {
    uint16_t *buf = malloc(256 * 16 * 2);
    for(int y = 0; y < 16; y++)
        for(int x = 0; x < 256; x++)
            buf[twiddle_index(x, y, 256, 16)] = (uint16_t)(y < 8 ? (x << 8) : x);
    T[0] = pvr_mem_malloc(256 * 16 * 2);
    pvr_txr_load(buf, T[0], 256 * 16 * 2);
    free(buf);
}

static void draw_bump_tables(void) {
    static const uint32_t K[6] = { 0x00FF0000, 0x0000FF00, 0x80808000, 0x0000FF40, 0xFF000000, 0x40404080 };
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 0.01f, 0, 0, 0, 0, 0xFFFFFFFF, 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int i = 0; i < 6; i++) {
        c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_BUMP | PVR_TXRFMT_TWIDDLED, 256, 16, T[0], PVR_FILTER_NEAREST);
        c.gen.specular = true;
        c.txr.env = PVR_TXRENV_REPLACE;
        c.txr.alpha = PVR_TXRALPHA_ENABLE;
        c.blend.src = PVR_BLEND_ZERO;
        c.blend.dst = PVR_BLEND_INVSRCALPHA;
        send_cxt(&c);
        float y = 8.0f + i * 78.0f;
        quad(64, y, 576, y + 64, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, K[i]);
    }
    pvr_list_finish();
}

/* ===================================================================== */

/* ---- bump datapath probe -------------------------------------------------- */
/* 256x16 bump texture. Rows 0..3: S = x with R = 0x00, 0x80, 0x40, 0x20.
   Rows 4..15: R = x with S = BT_S[row - 4]. 14 panels (512x32, 2x2 px per
   texel) into a 32-bit framebuffer over white, intensity I in alpha:
   mode A, ZERO / INV_SRC_ALPHA, shows 255*(1 - I) (one to one except I =
   254, 255); mode B, SRC_ALPHA / ZERO, shows 255*I (except I = 0, 1).
   After US 6,819,319 FIG. 3: I = clamp(K1 + K2 sin S +- K3 cos S |cos(R-Q)|),
   an unsigned cosine with a sign bit choosing add or subtract. */

static const uint8_t BT_S[12] = { 0, 1, 16, 32, 64, 96, 128, 160, 192, 224, 254, 255 };

static void setup_bump_trig(void) {
    static const uint8_t R4[4] = { 0x00, 0x80, 0x40, 0x20 };
    uint16_t *buf = malloc(256 * 16 * 2);
    for(int y = 0; y < 16; y++)
        for(int x = 0; x < 256; x++)
            buf[twiddle_index(x, y, 256, 16)] = (uint16_t)(y < 4 ? ((x << 8) | R4[y]) : ((BT_S[y - 4] << 8) | x));
    T[0] = pvr_mem_malloc(256 * 16 * 2);
    pvr_txr_load(buf, T[0], 256 * 16 * 2);
    free(buf);
}

static void draw_bump_trig(void) {
    /* K1 K2 K3 Q (offset colour ARGB), and the readout mode. */
    static const struct { uint32_t k; int b; } P[14] = {
        { 0x00FF0000, 0 }, { 0x00FF0000, 1 }, { 0x00800000, 0 }, { 0x004D0000, 0 },
        { 0x0000FF00, 0 }, { 0x0000FF00, 1 }, { 0x80007F00, 0 }, { 0x80007F40, 0 },
        { 0x80006493, 0 }, { 0x40404000, 0 }, { 0xFF00FF00, 1 }, { 0x0000FF80, 0 },
        { 0xC8C8C800, 1 }, { 0x8000FF00, 0 },
    };
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 0.01f, 0, 0, 0, 0, 0xFFFFFFFF, 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int i = 0; i < 14; i++) {
        c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_BUMP | PVR_TXRFMT_TWIDDLED, 256, 16, T[0], PVR_FILTER_NEAREST);
        c.gen.specular = true;
        c.txr.env = PVR_TXRENV_REPLACE;
        c.txr.alpha = PVR_TXRALPHA_ENABLE;
        c.blend.src = P[i].b ? PVR_BLEND_SRCALPHA : PVR_BLEND_ZERO;
        c.blend.dst = P[i].b ? PVR_BLEND_ZERO : PVR_BLEND_INVSRCALPHA;
        send_cxt(&c);
        float y = 8.0f + i * 33.0f;
        quad(64, y, 576, y + 32, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, P[i].k);
    }
    pvr_list_finish();
}

/* ===================================================================== */

/* ---- UV precision probe ----------------------------------------------------- */
/* 256x256 RGB565 texture whose texels encode their own coordinates
   (texel (x, y) of a w x h texture holds x*h + y: for 256x256,
   r5 = u>>3, g6 = (u&7)<<3 | v>>5, b5 = v&31), point sampled, REPLACE, into
   an undithered 32-bit framebuffer: every pixel names the texel the hardware
   chose. 48 random triangles (one per 80x80 cell), magnified 2..8 px per
   texel, half affine and half perspective. */

static uint16_t pat_uvcode(int x, int y, int w, int h) {
    (void)w;
    return (uint16_t)(x * h + y);
}

static void setup_uv_probe(void) { T[0] = tex16(256, 256, 1, pat_uvcode); }

static uint16_t pat_uvparity(int x, int y, int w, int h) {
    (void)w; (void)h;
    return (uint16_t)(((x & 1) ? 0xF800 : 0) | ((y & 1) ? 0x07E0 : 0));
}

static void setup_uv_bilinear(void) { T[0] = tex16(256, 256, 1, pat_uvparity); }

static int uv_probe_filter = PVR_FILTER_NEAREST;

static void draw_uv_tris(void);

static void draw_uv_probe(void) {
    uv_probe_filter = PVR_FILTER_NEAREST;
    draw_uv_tris();
}

/* Same triangles, bilinear over a parity texture: R = 255*ax/32 and
   G = 255*ay/32 expose the hardware's 5-bit texel fractions per pixel. */
static void draw_uv_bilinear(void) {
    uv_probe_filter = PVR_FILTER_BILINEAR;
    draw_uv_tris();
}

static void draw_uv_tris(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                              T[0], uv_probe_filter);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    rng_seed(0x55565052);
    for(int cy = 0; cy < 6; cy++)
        for(int cxi = 0; cxi < 8; cxi++) {
            float x0 = cxi * 80.0f, y0 = cy * 80.0f;
            int persp = (cy * 8 + cxi) & 1;
            float vx[3], vy[3], vz[3], vu[3], vv[3];
            float mag = frand(2.0f, 8.0f), ang = frand(0, 2.0f * F_PI);
            float u0 = frand(0.1f, 0.6f), v0 = frand(0.1f, 0.6f);
            for(int k = 0; k < 3; k++) {
                vx[k] = x0 + frand(2.0f, 78.0f);
                vy[k] = y0 + frand(2.0f, 78.0f);
                vz[k] = persp ? frand(0.2f, 1.0f) : 0.5f;
                float lx = vx[k] - x0, ly = vy[k] - y0;
                vu[k] = u0 + (fcos(ang) * lx - fsin(ang) * ly) / mag / 256.0f;
                vv[k] = v0 + (fsin(ang) * lx + fcos(ang) * ly) / mag / 256.0f;
            }
            for(int k = 0; k < 3; k++)
                vtx(k == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], vz[k], vu[k], vv[k], 0xFFFFFFFF, 0);
        }
    pvr_list_finish();
}

/* ---- Designed UV setup probe ------------------------------------------- */
/* uv_probe's random triangles put only a few samples close to a texel
   boundary. Here u and v are exact affine functions of screen position,
     u*256 = au*X + bu*Y + cu,   v*256 = av*X + bv*Y + cv,
   with slopes in {0, +-1/4, +-1/2, +-1} and the constants chosen so that
   texel boundaries pass exactly through pixel centres (offset by a known
   delta in some cells). On a boundary sample the texel the hardware picks
   is the sign of its rounding error there, so most pixels are decisive.
   Vertex values are exact in f32; z is constant per triangle (powers of two
   and not); vertex order and winding are random. */

static const float UVG_SLOPES[7] = { 0.0f, 0.25f, 0.5f, 1.0f, -0.25f, -0.5f, -1.0f };
static const float UVG_Z[8] = { 1.0f, 0.5f, 0.75f, 0.6f, 0.3f, 2.0f, 0.9f, 0.125f };

static float uvg_delta(int i, int salt) {
    int k = (i + salt) % 8;
    static const float d[8] = { 0.0f, 0.0f, 0.0f, 0.0f,
                                1.0f / 512, -1.0f / 512, 1.0f / 64, -1.0f / 64 };
    return d[k];
}

/* Pick a slope pair with |a|+|b| in (0, 1.5] and the texel offset at the
   cell origin, then return the constant term so the texel coordinate of the
   sample at pixel (x, y) is a*x + b*y + n + delta. */
static void uvg_axis(float x0, float y0, const float *vx, const float *vy, float delta,
                     float *a, float *b, float *c) {
    do {
        *a = UVG_SLOPES[rng() % 7];
        *b = UVG_SLOPES[rng() % 7];
    } while((*a == 0.0f && *b == 0.0f) || fabsf(*a) + fabsf(*b) > 1.5f);
    float lo = 1e9f, hi = -1e9f;
    for(int k = 0; k < 3; k++) {
        float t = *a * (vx[k] - x0) + *b * (vy[k] - y0);
        if(t < lo) lo = t;
        if(t > hi) hi = t;
    }
    /* integer n so the vertex texel coordinates span [8, 248] */
    int room = (int)(240.0f - (hi - lo));
    float base = 8.0f + (float)(room > 0 ? (int)(rng() % (uint32_t)room) : 0) - floorf(lo);
    float n = base - (*a * x0 + *b * y0);
    *c = n - (*a + *b) * 0.5f + delta;
}

static void draw_uv_grid(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                              T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    rng_seed(0x55564744);
    for(int i = 0; i < 48; i++) {
        float x0 = (i % 8) * 80.0f, y0 = (i / 8) * 80.0f;
        float vx[3], vy[3];
        float area;
        do {
            for(int k = 0; k < 3; k++) {
                vx[k] = x0 + 4.0f + (float)(rng() % 289) * 0.25f;
                vy[k] = y0 + 4.0f + (float)(rng() % 289) * 0.25f;
            }
            area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
        } while(fabsf(area) < 1200.0f);
        float au, bu, cu, av, bv, cv;
        uvg_axis(x0, y0, vx, vy, uvg_delta(i, 0), &au, &bu, &cu);
        uvg_axis(x0, y0, vx, vy, uvg_delta(i, 3), &av, &bv, &cv);
        float z = UVG_Z[i % 8];
        int perm = rng() % 6;
        static const int P[6][3] = { {0,1,2}, {1,2,0}, {2,0,1}, {0,2,1}, {2,1,0}, {1,0,2} };
        for(int j = 0; j < 3; j++) {
            int k = P[perm][j];
            float u = (au * vx[k] + bu * vy[k] + cu) / 256.0f;
            float v = (av * vx[k] + bv * vy[k] + cv) / 256.0f;
            vtx(j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], z, u, v, 0xFFFFFFFF, 0);
        }
    }
    pvr_list_finish();
}

/* ---- UV ladder: one rounding source at a time ---------------------------- */
/* Right triangles with dyadic UV slopes (as uv_grid, texel boundaries on
   pixel centres), each row adding one possible error source:
     row 0: legs 16/32/64 (area reciprocal exact), z = 1
     row 1: legs 20..60, not powers of two (inexact 1/area), z = 1
     row 2: power-of-two legs, z = 0.5      row 3: power-of-two legs, z = 0.75
     row 4: power-of-two legs, z = 0.6      row 5: power-of-two legs, z = 1,
            vertices on a 1/16-pixel grid
   Odd columns reverse the winding; the start vertex rotates with the
   column. */

static void draw_uv_ladder(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                              T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    rng_seed(0x55564C44);
    static const float POW2[8] = { 16, 32, 64, 32, 16, 64, 32, 64 };
    static const float ODD[8] = { 24, 40, 48, 56, 20, 36, 60, 44 };
    static const float ZROW[6] = { 1.0f, 1.0f, 0.5f, 0.75f, 0.6f, 1.0f };
    for(int i = 0; i < 48; i++) {
        int row = i / 8, col = i % 8;
        float x0 = col * 80.0f, y0 = row * 80.0f;
        float L = row == 1 ? ODD[col] : POW2[col];
        float q = row == 5 ? 0.0625f : 0.25f;
        float bx = x0 + 6.0f + (float)(rng() % 8) * q, by = y0 + 6.0f + (float)(rng() % 8) * q;
        /* the right angle sits at a different corner per column */
        float sx = (col & 2) ? -1.0f : 1.0f, sy = (col & 4) ? -1.0f : 1.0f;
        if(sx < 0) bx += L;
        if(sy < 0) by += L;
        float vx[3] = { bx, bx + sx * L, bx }, vy[3] = { by, by, by + sy * L };
        float au, bu, cu, av, bv, cv;
        uvg_axis(x0, y0, vx, vy, 0.0f, &au, &bu, &cu);
        uvg_axis(x0, y0, vx, vy, 0.0f, &av, &bv, &cv);
        float z = ZROW[row];
        int rot = col % 3, rev = col & 1;
        for(int j = 0; j < 3; j++) {
            int k = (rot + (rev ? 3 - j : j)) % 3;
            float u = (au * vx[k] + bu * vy[k] + cu) / 256.0f;
            float v = (av * vx[k] + bv * vy[k] + cv) / 256.0f;
            vtx(j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], z, u, v, 0xFFFFFFFF, 0);
        }
    }
    pvr_list_finish();
}

/* ---- UV ruler: error magnitude, not just sign --------------------------- */
/* uv_grid and uv_ladder put samples exactly on texel boundaries, which gives
   the sign of the hardware's coordinate error. Here each coordinate is
     u*256 = (s + e)*X + t*Y + const      (ruler along x)
     v*256 = t'*X + (s' + e')*Y + const   (ruler along y)
   with s, t in {-1, 0, 1}-ish integer steps and e = +-2^-12, so every sample
   sits e*(X - Xc) + phi texels from a boundary: a slow ramp through zero at
   the triangle's centre. The column (row) where the chosen texel flips
   measures the error to about 2^-12 texel. phi adds a known offset in some
   cells. All vertex values are exact in f32. Cells vary z, winding, area
   (right triangles with power-of-two legs in the first two rows) and
   distance from the screen origin. */

static float ruler_axis(float x0, float y0, const float *vx, const float *vy, int along_y, float es,
                        float *a, float *b, float *c) {
    static const float S[2] = { 1.0f, -1.0f };
    static const float T[3] = { 0.0f, 1.0f, -1.0f };
    float s = S[rng() % 2], t = T[rng() % 3];
    float e = ((rng() & 1) ? 1.0f / 4096 : -1.0f / 4096) * es;
    static const float PHI[6] = { 0, 0, 0, 1.0f / 1024, -1.0f / 1024, 1.0f / 512 };
    float phi = PHI[rng() % 6];
    /* centre of the ramp: the vertex centroid, on the quarter-pixel grid */
    float cx = floorf((vx[0] + vx[1] + vx[2]) * (4.0f / 3.0f)) * 0.25f;
    float cy = floorf((vy[0] + vy[1] + vy[2]) * (4.0f / 3.0f)) * 0.25f;
    if(!along_y) { *a = s + e; *b = t; }
    else { *a = t; *b = s + e; }
    float lo = 1e9f, hi = -1e9f;
    for(int k = 0; k < 3; k++) {
        float q = *a * (vx[k] - x0) + *b * (vy[k] - y0);
        if(q < lo) lo = q;
        if(q > hi) hi = q;
    }
    int room = (int)(240.0f - (hi - lo));
    float base = 8.0f + (float)(room > 0 ? (int)(rng() % (uint32_t)room) : 0) - floorf(lo);
    float n = base - (s * (along_y ? y0 : x0) + t * (along_y ? x0 : y0));
    /* integer part aligned to pixel centres, ramp through zero at (cx, cy) */
    *c = n - (s + t) * 0.5f - e * (along_y ? cy : cx) + phi;
    (void)y0;
    return e;
}

static void draw_uv_ruler(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                              T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    rng_seed(0x55565255);
    static const float Z[8] = { 1.0f, 0.5f, 0.75f, 0.6f, 1.0f, 0.9f, 2.0f, 0.3f };
    static const float LEG[4] = { 32, 64, 64, 32 };
    for(int i = 0; i < 48; i++) {
        float x0 = (i % 8) * 80.0f, y0 = (i / 8) * 80.0f;
        float vx[3], vy[3];
        if(i < 16) {
            /* power-of-two right triangles: exact 1/area */
            float L = LEG[i % 4];
            float bx = x0 + 6.0f + (float)(rng() % 8) * 0.25f, by = y0 + 6.0f + (float)(rng() % 8) * 0.25f;
            float sx = (i & 4) ? -1.0f : 1.0f, sy = (i & 8) ? -1.0f : 1.0f;
            if(sx < 0) bx += L;
            if(sy < 0) by += L;
            vx[0] = bx; vy[0] = by; vx[1] = bx + sx * L; vy[1] = by; vx[2] = bx; vy[2] = by + sy * L;
        }
        else {
            float area;
            do {
                for(int k = 0; k < 3; k++) {
                    vx[k] = x0 + 4.0f + (float)(rng() % 289) * 0.25f;
                    vy[k] = y0 + 4.0f + (float)(rng() % 289) * 0.25f;
                }
                area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
            } while(fabsf(area) < 1500.0f);
        }
        float au, bu, cu, av, bv, cv;
        ruler_axis(x0, y0, vx, vy, 0, 1.0f, &au, &bu, &cu);
        ruler_axis(x0, y0, vx, vy, 1, 1.0f, &av, &bv, &cv);
        float z = Z[i % 8];
        int perm = rng() % 6;
        static const int P[6][3] = { {0,1,2}, {1,2,0}, {2,0,1}, {0,2,1}, {2,1,0}, {1,0,2} };
        for(int j = 0; j < 3; j++) {
            int k = P[perm][j];
            float u = (au * vx[k] + bu * vy[k] + cu) / 256.0f;
            float v = (av * vx[k] + bv * vy[k] + cv) / 256.0f;
            vtx(j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], z, u, v, 0xFFFFFFFF, 0);
        }
    }
    pvr_list_finish();
}

/* Ruler cell geometry shared by uv_ruler-style probes: a right triangle
   with power-of-two legs for i < 16, else a random one of area >= 1500,
   inside the 80x80 cell at (x0, y0). */
static void ruler_tri(int i, float x0, float y0, float *vx, float *vy) {
    static const float LEG[4] = { 32, 64, 64, 32 };
    if(i < 16) {
        float L = LEG[i % 4];
        float bx = x0 + 6.0f + (float)(rng() % 8) * 0.25f, by = y0 + 6.0f + (float)(rng() % 8) * 0.25f;
        float sx = (i & 4) ? -1.0f : 1.0f, sy = (i & 8) ? -1.0f : 1.0f;
        if(sx < 0) bx += L;
        if(sy < 0) by += L;
        vx[0] = bx; vy[0] = by; vx[1] = bx + sx * L; vy[1] = by; vx[2] = bx; vy[2] = by + sy * L;
        return;
    }
    float area;
    do {
        for(int k = 0; k < 3; k++) {
            vx[k] = x0 + 4.0f + (float)(rng() % 289) * 0.25f;
            vy[k] = y0 + 4.0f + (float)(rng() % 289) * 0.25f;
        }
        area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
    } while(fabsf(area) < 1500.0f);
}

/* ---- UV perspective ruler ----------------------------------------------- */
/* uv_grid, uv_ladder and uv_ruler hold z constant over each triangle. Here
   z varies per vertex (far/near ratio 1.25, 2, 4 or 8 per column; depth
   scale 1 down to 2^-9 per row) and each coordinate is a texel boundary
   plus a small ramp: u_k = (n + phi + e*(x_k - cx))/256 (v_k likewise
   along y), so after the perspective divide every pixel lies within a few
   hundredths of a texel of boundary n and the flip column (row) measures
   the divide's error. Rows 4-5 add whole repeats K (|K| <= 31) so the u*z
   and v*z planes carry large coefficients. */
static void persp_axis(const float *vx, const float *vy, int along_y, float K, float *out) {
    static const float E[4] = { 1.0f / 4096, -1.0f / 4096, 1.0f / 1024, -1.0f / 1024 };
    static const float PHI[6] = { 0, 0, 0, 1.0f / 1024, -1.0f / 1024, 1.0f / 512 };
    float n = (float)(8 + rng() % 240), e = E[rng() % 4], phi = PHI[rng() % 6];
    const float *p = along_y ? vy : vx;
    float ctr = floorf((p[0] + p[1] + p[2]) * (4.0f / 3.0f)) * 0.25f;
    for(int k = 0; k < 3; k++)
        out[k] = (n + phi + e * (p[k] - ctr)) / 256.0f + K;
}

static void draw_uv_persp(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                              T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    rng_seed(0x55565053);
    static const float RATIO[4] = { 1.25f, 2.0f, 4.0f, 8.0f };
    static const float ZS[6] = { 1.0f, 0.5f, 0.0625f, 0.25f, 1.0f / 128, 1.0f / 512 };
    static const float KR[8] = { 1, -1, 3, -4, 7, 15, -16, 31 };
    for(int i = 0; i < 48; i++) {
        int row = i / 8;
        float x0 = (i % 8) * 80.0f, y0 = row * 80.0f;
        float vx[3], vy[3], vz[3], vu[3], vv[3];
        ruler_tri((i % 8) < 2 ? (i & 15) : 16, x0, y0, vx, vy);
        float zs = ZS[row], ratio = RATIO[i % 4];
        int far = rng() % 3;
        for(int k = 0; k < 3; k++) {
            int r = (k - far + 3) % 3;
            vz[k] = zs * (r == 0 ? 1.0f : r == 1 ? ratio : 1.0f + (ratio - 1.0f) * frand(0.0f, 1.0f));
        }
        persp_axis(vx, vy, 0, row >= 4 ? KR[rng() % 8] : 0.0f, vu);
        persp_axis(vx, vy, 1, row >= 4 ? KR[rng() % 8] : 0.0f, vv);
        int perm = rng() % 6;
        static const int P[6][3] = { {0,1,2}, {1,2,0}, {2,0,1}, {0,2,1}, {2,1,0}, {1,0,2} };
        for(int j = 0; j < 3; j++) {
            int k = P[perm][j];
            vtx(j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], vz[k], vu[k], vv[k], 0xFFFFFFFF, 0);
        }
    }
    pvr_list_finish();
}

/* ---- UV wrap: texture sizes and large coordinates ----------------------- */
/* uv_ruler cells (constant z, slopes of whole texels +-e per pixel) over
   twelve coordinate-coded textures from 8x8 to 1024x64 / 8x512, with whole
   repeats K added to u and v (|K| up to 8191), so the texel index comes
   from large and negative coordinates. The ramp e grows with the vertex
   u's own f32 spacing so the samples still straddle a boundary. */
static const int UVW_SZ[12][2] = { {8,8}, {16,16}, {32,32}, {64,64}, {128,128}, {256,256},
                                   {1024,64}, {64,1024}, {512,8}, {8,512}, {256,32}, {32,256} };

static void setup_uv_wrap(void) {
    for(int j = 0; j < 12; j++)
        T[j] = tex16(UVW_SZ[j][0], UVW_SZ[j][1], 1, pat_uvcode);
}

/* Ramp scale for repeat K on a size-texel axis: at least eight f32 steps
   of the vertex coordinate (up to |K| + 256/size), in texels, per 2^-12 of
   ramp. */
static float wrap_es(float K, int size) {
    int ex;
    frexpf(fabsf(K) + 256.0f / (float)size, &ex);
    float step = ldexpf(1.0f, ex - 24) * (float)size, es = 1.0f;
    while(es / 4096.0f < step * 8.0f) es *= 2.0f;
    return es;
}

static void draw_uv_wrap(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    rng_seed(0x55565752);
    static const float Z[8] = { 1.0f, 0.5f, 0.75f, 0.6f, 1.0f, 0.9f, 2.0f, 0.3f };
    static const float KW[16] = { 0, 1, -1, 2, -3, 5, -9, 17, -33, 65, -129, 257, -1000, 1000, 4097, -8191 };
    for(int i = 0; i < 48; i++) {
        int j = i % 12, w = UVW_SZ[j][0], h = UVW_SZ[j][1];
        pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, w, h,
                                  T[j], PVR_FILTER_NEAREST);
        c.txr.env = PVR_TXRENV_REPLACE;
        send_cxt(&c);
        float x0 = (i % 8) * 80.0f, y0 = (i / 8) * 80.0f;
        float vx[3], vy[3];
        ruler_tri(i, x0, y0, vx, vy);
        float ku = KW[rng() % 16], kv = KW[rng() % 16];
        float au, bu, cu, av, bv, cv;
        ruler_axis(x0, y0, vx, vy, 0, wrap_es(ku, w), &au, &bu, &cu);
        ruler_axis(x0, y0, vx, vy, 1, wrap_es(kv, h), &av, &bv, &cv);
        float z = Z[i % 8];
        int perm = rng() % 6;
        static const int P[6][3] = { {0,1,2}, {1,2,0}, {2,0,1}, {0,2,1}, {2,1,0}, {1,0,2} };
        for(int jj = 0; jj < 3; jj++) {
            int k = P[perm][jj];
            float u = (au * vx[k] + bu * vy[k] + cu) / (float)w + ku;
            float v = (av * vx[k] + bv * vy[k] + cv) / (float)h + kv;
            vtx(jj == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], z, u, v, 0xFFFFFFFF, 0);
        }
    }
    pvr_list_finish();
}

/* ---- UV stage probes: the per-pixel reciprocal and plane evaluation ---- */
/* Both read a 16-bit mantissa through the 1024-texel axis of a 1024x64
   coordinate-coded texture: with u in [64, 128) one texel is 2^-17 of the
   value. 60 strips of 512x8 px, one quad each (area 4096, so the setup
   divides exactly). */

static void setup_uv_stage(void) { T[0] = tex16(1024, 64, 1, pat_uvcode); }

static void stage_strip(float xl, float y, const float z[2], float u[4]) {
    /* vertices (xl,y) (xl+512,y) (xl,y+8) (xl+512,y+8); u in that order */
    for(int k = 0; k < 4; k++)
        vtx(k == 3 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, xl + (k & 1) * 512.0f, y + (k >> 1) * 8.0f,
            z[k & 1], u[k], 0.51f, 0xFFFFFFFF, 0);
}

/* uv_recip: u/w constant 128 (vertices u = 128, z = 1 on the left and
   u = 64, z = 2 on the right, all exact), so u = 128 * (1/(1/w)) and the
   texel is twice the reciprocal's mantissa. 1/w runs 1..2 along x, 64
   mantissa steps per pixel; strip j starts j/64 px further right, so the
   strips together visit 60 of every 64 mantissas. */
static void draw_uv_recip(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 1024, 64, T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    static const float z[2] = { 1.0f, 2.0f };
    for(int j = 0; j < 60; j++) {
        float u[4] = { 128.0f, 64.0f, 128.0f, 64.0f };
        stage_strip(64.0f + j / 64.0f, j * 8.0f, z, u);
    }
    pvr_list_finish();
}

/* uv_recip_hi: the mantissas uv_recip does not visit. Strip k starts J[k]/64
   px right of 64, J = 60..63 (the mantissas whose low six bits are 60..63,
   including the top one, 65535) and 0, 17, 31 again as a check; strip k is at
   row 8k. Otherwise as uv_recip. */
static const int RECIP_HI_J[7] = { 60, 61, 62, 63, 0, 17, 31 };
static void draw_uv_recip_hi(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 1024, 64, T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    static const float z[2] = { 1.0f, 2.0f };
    for(int k = 0; k < 7; k++) {
        float u[4] = { 128.0f, 64.0f, 128.0f, 64.0f };
        stage_strip(64.0f + RECIP_HI_J[k] / 64.0f, k * 8.0f, z, u);
    }
    pvr_list_finish();
}

/* uv_prod: u/w constant N (a random 16-bit mantissa in [128, 256), vertices
   u = N at z = 1 and N/2 at z = 2, so the plane is exactly N: the strip is
   4096 px^2, a power of two), 1/w sweeping 1..2 as in uv_recip. The texel is
   the product N * (1/(1/w)) mod 1 in 2^-10 steps: the multiply stage's cut. */
static void draw_uv_prod(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 1024, 64, T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    static const float z[2] = { 1.0f, 2.0f };
    rng_seed(0x70726F64);
    for(int j = 0; j < 60; j++) {
        double n = ldexp((double)(0x8000 | (rng() & 0x7FFF)), -8);   /* 128 .. 256 */
        if(j == 0) n = 128.0 + ldexp(1.0, -8);
        if(j == 1) n = 255.0 + 255.0 / 256.0;
        float u[4] = { (float)n, (float)(n / 2), (float)n, (float)(n / 2) };
        stage_strip(64.0f, j * 8.0f, z, u);
    }
    pvr_list_finish();
}

/* uv_eval: 1/w = 1 (so the reciprocal is the constant one step below 1)
   and u = c + a*x + b*y with 16-bit a (units of 2^-23), b (2^-20) and c
   (2^-9, plus a quarter step), every vertex u exact in f32. Strips 30..59
   are negative. The texel gives the mantissa of a*x + b*y + c per pixel. */
static void draw_uv_eval(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 1024, 64, T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    rng_seed(0x55564556);
    static const float z[2] = { 1.0f, 1.0f };
    for(int j = 0; j < 60; j++) {
        double a = ldexp((double)(0x8000 | (rng() & 0x7FFF)), -23) * ((rng() & 1) ? 1 : -1);
        double b = ldexp((double)(0x8000 | (rng() & 0x7FFF)), -20) * ((rng() & 1) ? 1 : -1);
        if(j % 10 == 0) b = 0;   /* x only */
        if(j % 10 == 1) a = ldexp(1.0, -8) * ((j & 2) ? 1 : -1);   /* a power of two */
        double x0 = 64.0, y0 = j * 8.0;
        /* u at the strip's centre: 96 +- 16, on the 2^-9 grid plus 2^-11 */
        double uc = 80.0 + ldexp((double)(rng() & 0x3FFF), -9) + ldexp(1.0, -11);
        double c0 = uc - a * (x0 + 256.0) - b * (y0 + 4.0);
        c0 = ldexp(floor(ldexp(c0, 9)), -9) + ldexp(1.0, -11);
        double sg = j >= 30 ? -1.0 : 1.0;
        float u[4];
        for(int k = 0; k < 4; k++)
            u[k] = (float)(sg * (c0 + a * (x0 + (k & 1) * 512.0) + b * (y0 + (k >> 1) * 8.0)));
        stage_strip((float)x0, (float)y0, z, u);
    }
    pvr_list_finish();
}

/* ---- Texture/shading combine probe ------------------------------------------ */
/* A 16x16 ARGB4444 texture whose texel (x, y) has alpha x and R = G = B = y
   (both 0..15), point sampled at 4x4 px per texel into a 32-bit framebuffer
   over white. 64 panels of 64x64 px, panel index = base*32 + env*8 + k*2 +
   readout: two flat base colours (A5 C8 5A 33 and FF FF 80 01 as A R G B),
   the four texture/shading instructions, k = texture alpha used (bit 0) and
   vertex alpha used (bit 1), and readout 0 = the colour (ONE / ZERO) or
   1 = the alpha (ZERO / INV_SRC_ALPHA: 255 - alpha). */

static void setup_env_stage(void) {
    uint16_t buf[256];
    for(int y = 0; y < 16; y++)
        for(int x = 0; x < 16; x++)
            buf[twiddle_index(x, y, 16, 16)] = (uint16_t)((x << 12) | (y << 8) | (y << 4) | y);
    T[0] = pvr_mem_malloc(sizeof(buf));
    pvr_txr_load(buf, T[0], sizeof(buf));
}

static void draw_env_stage(void) {
    static const uint32_t BASE[2] = { 0xA5C85A33, 0xFFFF8001 };
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 0.01f, 0, 0, 0, 0, 0xFFFFFFFF, 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int i = 0; i < 64; i++) {
        int readout = i & 1, k = (i >> 1) & 3, env = (i >> 3) & 3, base = i >> 5;
        c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED, 16, 16, T[0], PVR_FILTER_NEAREST);
        c.txr.env = (pvr_txr_shading_mode_t)env;
        c.txr.alpha = (k & 1) != 0;
        c.gen.alpha = (k & 2) != 0;
        c.blend.src = readout ? PVR_BLEND_ZERO : PVR_BLEND_ONE;
        c.blend.dst = readout ? PVR_BLEND_INVSRCALPHA : PVR_BLEND_ZERO;
        send_cxt(&c);
        float x = (i % 10) * 64.0f, y = (i / 10) * 64.0f;
        quad(x, y, x + 64, y + 64, 0.5f, 0, 0, 1, 1, BASE[base], 0);
    }
    pvr_list_finish();
}

/* ---- YUV conversion probe --------------------------------------------------- */
/* A 512x256 non-twiddled YUV422 texture drawn 1:1 into a 32-bit framebuffer:
   the pixel pair at (2k, y) has U = k, V = y, with Y = 128 on the even
   pixel and Y = 200 on the odd one. Every (U, V) pair goes through the
   converter at two luma values. */

static void setup_yuv_stage(void) {
    uint8_t *buf = malloc(512 * 256 * 2);
    for(int y = 0; y < 256; y++)
        for(int x = 0; x < 512; x += 2) {
            uint8_t *px = buf + (y * 512 + x) * 2;
            px[0] = (uint8_t)(x / 2);   /* U  */
            px[1] = 128;                /* Y0 */
            px[2] = (uint8_t)y;         /* V  */
            px[3] = 200;                /* Y1 */
        }
    T[0] = pvr_mem_malloc(512 * 256 * 2);
    pvr_txr_load(buf, T[0], 512 * 256 * 2);
    free(buf);
}

static void draw_yuv_stage(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_YUV422 | PVR_TXRFMT_NONTWIDDLED, 512, 256, T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    quad(64, 16, 576, 272, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    pvr_list_finish();
}

/* ---- Mip stage probe: level and trilinear weights -------------------------- */
/* Three ways of looking at the same D, in a 32-bit framebuffer:
     type 0: bilinear with mips over a level-coded chain (the level of size
             2^l is the solid colour R5 = 3l, G6 = 7l, B5 = 31 - 3l): the level;
     type 1: trilinear pass A over an all-white chain: 255 * weight A;
     type 2: trilinear pass B over the white chain: 255 * weight B.
   Top half, the per-pixel part: 30 strips of 512x8 px as in uv_recip (1/w
   runs 1..2 along x, strip p of a type starts p/8 px further right), u/w
   constant and v = 0, so the texel derivatives are du/dx alone and
   D = (U/2) / (1/w)^2 with U = 64 (24 strips: D from 32 to 8) or 96 (6).
   Bottom half, the per-polygon part: 8x4 px cells at 1/w = 1 with affine
   UVs. Per type 1024 cells with u = s*x, v = s*y texels and
   s = 2^(i/256 - 1) (D = s over four octaves), then 128 cells with the UV
   axes rotated by i/128 of a right angle at s = 3 (the length estimate). */

static void setup_mip_stage(void) {
    uint16_t code[9], white[9];
    for(int l = 0; l <= 8; l++) {
        code[l] = (uint16_t)(((l * 3) << 11) | ((l * 7) << 5) | (31 - l * 3));
        white[l] = 0xFFFF;
    }
    T[0] = texmip565_solid(256, code);
    T[1] = texmip565_solid(256, white);
}

static void mip_stage_cxt(int type) {
    static const pvr_filter_mode_t F[3] = { PVR_FILTER_BILINEAR, PVR_FILTER_TRILINEAR1, PVR_FILTER_TRILINEAR2 };
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256, T[type ? 1 : 0], F[type]);
    c.txr.mipmap = 1;
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
}

static void draw_mip_stage(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    /* per-pixel part */
    for(int j = 0; j < 30; j++) {
        int type = j % 3, k = j / 3;                 /* k 0..7: phase k/8, U = 64; k 8, 9: U = 96, phase 0 and 1/2 */
        float xl = 64.0f + (k < 8 ? k / 8.0f : (k - 8) * 0.5f), U = k < 8 ? 64.0f : 96.0f, y = j * 8.0f;
        mip_stage_cxt(type);
        for(int q = 0; q < 4; q++)
            vtx(q == 3 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, xl + (q & 1) * 512.0f, y + (q >> 1) * 8.0f,
                (q & 1) ? 2.0f : 1.0f, (q & 1) ? U / 2.0f : U, 0.0f, 0xFFFFFFFF, 0);
    }
    /* per-polygon part */
    for(int type = 0; type < 3; type++) {
        mip_stage_cxt(type);
        for(int i = 0; i < 1152; i++) {
            float x0 = 64.0f + (i % 64) * 8.0f, y0 = 240.0f + (type * 18 + i / 64) * 4.0f;
            float s, cs = 1.0f, sn = 0.0f;
            if(i < 1024) {
                s = powf(2.0f, i / 256.0f - 1.0f);
            } else {
                float th = (i - 1024) / 128.0f * (F_PI / 2.0f);
                s = 3.0f; cs = cosf(th); sn = sinf(th);
            }
            for(int q = 0; q < 4; q++) {
                float dx = (q & 1) * 8.0f, dy = (q >> 1) * 4.0f;
                float u = 0.25f + s * (cs * dx - sn * dy) / 256.0f, v = 0.25f + s * (sn * dx + cs * dy) / 256.0f;
                vtx(q == 3 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, x0 + dx, y0 + dy, 1.0f, u, v, 0xFFFFFFFF, 0);
            }
        }
    }
    pvr_list_finish();
}

/* ---- UV big: strips, screen-sized and off-screen triangles, sprites ---- */
/* y 4-156: two 8-vertex strips (six 250-px triangles each, both ends off
   screen) with uv_grid-style dyadic slopes, texel boundaries on pixel
   centres. y 162-318: three triangles tiling the band, vertices up to
   1800 px off screen, perspective (z 0.2..1 per vertex), each coordinate a
   texel boundary plus a ramp of 2^-14 (u) / 2^-10 (v) texel per pixel.
   y 330-450: four 120x120 sprites (16-bit UVs, exact) with slopes
   +-1, 1/2 and 1/4 texel per pixel, boundaries on pixel centres. */
static void draw_uv_big(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                              T[0], PVR_FILTER_NEAREST);
    c.txr.env = PVR_TXRENV_REPLACE;
    send_cxt(&c);
    /* texel coordinate = a*X + b*Y + n - (a+b)/2 + delta */
    static const float SU[2][3] = { { 1.0f, 0.25f, 0.0f }, { -1.0f, 0.5f, 1.0f / 512 } };
    static const float SV[2][3] = { { -0.5f, 1.0f, 0.0f }, { 0.25f, -1.0f, -1.0f / 512 } };
    static const float SZ[2] = { 0.5f, 0.3f };
    for(int s = 0; s < 2; s++) {
        float yt = 4.0f + 80.0f * s, yb = 76.0f + 80.0f * s;
        float cu = 100.0f - (SU[s][0] + SU[s][1]) * 0.5f + SU[s][2];
        float cv = 60.0f - (SV[s][0] + SV[s][1]) * 0.5f + SV[s][2];
        for(int k = 0; k < 8; k++) {
            float x = -300.0f + 190.0f * k, y = (k & 1) ? yb : yt;
            float u = (SU[s][0] * x + SU[s][1] * y + cu) / 256.0f;
            float v = (SV[s][0] * x + SV[s][1] * y + cv) / 256.0f;
            vtx(k == 7 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, x, y, SZ[s], u, v, 0xFFFFFFFF, 0);
        }
    }
    {
        static const float PX[5] = { -1500.0f, 2100.0f, 320.0f, -1500.0f, 2100.0f };
        static const float PY[5] = { 162.0f, 162.0f, 318.0f, 318.0f, 318.0f };
        static const float PZ[5] = { 0.2f, 1.0f, 0.5f, 0.9f, 0.3f };
        static const int TRI[3][3] = { {0, 1, 2}, {0, 2, 3}, {1, 4, 2} };
        for(int t = 0; t < 3; t++)
            for(int j = 0; j < 3; j++) {
                int k = TRI[t][j];
                float u = (137.0f + (PX[k] - 320.0f) / 16384.0f) / 256.0f;
                float v = (91.0f + (PY[k] - 240.0f) / 1024.0f) / 256.0f;
                vtx(j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, PX[k], PY[k], PZ[k], u, v, 0xFFFFFFFF, 0);
            }
    }
    pvr_sprite_cxt_t sc;
    pvr_sprite_hdr_t sh;
    pvr_sprite_cxt_txr(&sc, PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256,
                       T[0], PVR_FILTER_NEAREST);
    sc.gen.culling = PVR_CULLING_NONE;
    sc.txr.env = PVR_TXRENV_REPLACE;
    pvr_sprite_compile(&sh, &sc);
    sh.argb = 0xFFFFFFFF;
    sh.oargb = 0;
    send_hdr(&sh);
    /* texel coordinate = s*(X - x0 - 0.5) + n: values at the edges have at
       most 8 significant bits, so the 16-bit UVs are exact */
    static const float SS[4][4] = { { 1.0f, 8, 0.5f, 4 }, { -1.0f, 127, 1.0f, 8 },
                                    { 0.5f, 4, -1.0f, 127 }, { 0.25f, 2, 0.25f, 2 } };
    static const float SPZ[4] = { 0.5f, 0.75f, 0.3f, 1.0f };
    for(int k = 0; k < 4; k++) {
        float x0 = 20.0f + 160.0f * k, y0 = 330.0f, x1 = x0 + 120.0f, y1 = y0 + 120.0f;
        float u0 = (SS[k][1] - SS[k][0] * 0.5f) / 256.0f, u1 = (SS[k][1] + SS[k][0] * 119.5f) / 256.0f;
        float v0 = (SS[k][3] - SS[k][2] * 0.5f) / 256.0f, v1 = (SS[k][3] + SS[k][2] * 119.5f) / 256.0f;
        pvr_sprite_txr_t t;
        memset(&t, 0, sizeof(t));
        t.flags = PVR_CMD_VERTEX_EOL;
        t.ax = x0; t.ay = y1; t.az = SPZ[k];
        t.bx = x0; t.by = y0; t.bz = SPZ[k];
        t.cx = x1; t.cy = y0; t.cz = SPZ[k];
        t.dx = x1; t.dy = y1;
        t.auv = PVR_PACK_16BIT_UV(u0, v1);
        t.buv = PVR_PACK_16BIT_UV(u0, v0);
        t.cuv = PVR_PACK_16BIT_UV(u1, v0);
        pvr_prim(&t, sizeof(t));
    }
    pvr_list_finish();
}

/* ---- ISP depth probe ---------------------------------------------------- */
/* The background plane depth (ISP_BACKGND_D, set exactly through
   pvr_set_zclip) is the reference: each flat triangle is drawn only where
   its ISP depth is > (GREATER) or >= (GEQUAL) ZP_REF.
   Rows 0-1: constant z = ZP_REF + k ulps, k in -1..2, both modes.
   Rows 2-5: ramps z = ZP_REF + ulp*(ax*(X-Xc) + ay*(Y-Yc)) crossing the
   reference inside the cell; vertex offsets are multiples of the ramp's
   granularity so every vertex z is exact. */

#define ZP_REF 0.75f /* 0x3F400000: low four bits clear, exact in ISP_BACKGND_D */
#define ZP_ULP (1.0f / 16777216.0f)

static void setup_z_probe(void) { pvr_set_zclip(ZP_REF); }

static float zp_bits(float z, int k) {
    union { float f; int32_t i; } x = { .f = z };
    x.i += k;
    return x.f;
}

static void draw_z_probe(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    rng_seed(0x5A50524F);
    static const int P[6][3] = { {0,1,2}, {1,2,0}, {2,0,1}, {0,2,1}, {2,1,0}, {1,0,2} };
    static const float RAMP[8][2] = { {1, 0}, {0, 1}, {0.25f, 0}, {0, 0.25f},
                                      {4, 0}, {1, 1}, {-1, 0.5f}, {0.0625f, 0} };
    for(int i = 0; i < 48; i++) {
        float x0 = (i % 8) * 80.0f, y0 = (i / 8) * 80.0f;
        pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
        c.gen.shading = PVR_SHADE_FLAT;
        c.depth.comparison = (i & 1) ? PVR_DEPTHCMP_GEQUAL : PVR_DEPTHCMP_GREATER;
        send_cxt(&c);
        uint32_t col = 0xFF000000 | ((40 + (i * 37) % 200) << 16) | ((60 + (i * 91) % 190) << 8) |
                       (200 - (i * 53) % 150);
        float vx[3], vy[3], vz[3];
        if(i < 16) {
            float area;
            do {
                for(int k = 0; k < 3; k++) {
                    vx[k] = x0 + 4.0f + (float)(rng() % 289) * 0.25f;
                    vy[k] = y0 + 4.0f + (float)(rng() % 289) * 0.25f;
                }
                area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
            } while(fabsf(area) < 1200.0f);
            float z = zp_bits(ZP_REF, ((i >> 1) & 3) - 1);
            vz[0] = vz[1] = vz[2] = z;
        }
        else {
            const float *r = RAMP[i % 8];
            /* granularity g: offsets that keep ax*dx + ay*dy integral */
            float g = 1.0f;
            if(r[0] != 0.0f && fabsf(r[0]) < 1.0f) g = fmaxf(g, 1.0f / fabsf(r[0]));
            if(r[1] != 0.0f && fabsf(r[1]) < 1.0f) g = fmaxf(g, 1.0f / fabsf(r[1]));
            float xc = x0 + 40.0f + (float)(rng() % 4) * 0.25f;
            float yc = y0 + 40.0f + (float)(rng() % 4) * 0.25f;
            int span = (int)(36.0f / g);
            float area;
            do {
                for(int k = 0; k < 3; k++) {
                    vx[k] = xc + g * (float)((int)(rng() % (uint32_t)(2 * span + 1)) - span);
                    vy[k] = yc + g * (float)((int)(rng() % (uint32_t)(2 * span + 1)) - span);
                }
                area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
            } while(fabsf(area) < 1200.0f);
            for(int k = 0; k < 3; k++) {
                float m = r[0] * (vx[k] - xc) + r[1] * (vy[k] - yc);
                vz[k] = ZP_REF + m * ZP_ULP;
            }
        }
        int perm = rng() % 6;
        for(int j = 0; j < 3; j++) {
            int k = P[perm][j];
            vtx(j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], vz[k], 0, 0, col, 0);
        }
    }
    pvr_list_finish();
}

/* ---- ISP depth ruler ---------------------------------------------------- */
/* A depth reference that is exact by construction: a triangle anchored at
   the screen origin with power-of-two edges whose depth rises by 2 ulp per
   pixel in x. Every product and sum of an edge-function plane setup is then
   exact, so pixel column x holds ZR_BASE + (2x + 1) ulp (sampled at the
   pixel centre). Test polygons are compared against it.

   z_cmp isolates the compare: each tile (user tile clip) redraws the ruler
   triangle itself shifted by k ulp, k = -30..69, with GREATER, GEQUAL or
   EQUAL (tile row mod 3). An exact compare gives all-or-nothing tiles; a
   compare that drops low bits gives stripes whose period is its step.

   z_ruler isolates the setup: 192 cells of polygons whose depth crosses the
   ruler inside the cell, so the column where a row stops being drawn reads
   the polygon's depth there to 2 ulp (1 ulp with the GREATER variant,
   z_ruler_gt, which draws the same polygons). Cell rows: 0-1 right triangles
   with 32-pixel legs at integer positions, 2-3 the same at quarter-pixel
   positions, 4-7 random triangles, 8-9 four-vertex strips (flat), 10-11
   random triangles with depth ramps. */

/* Reference depths: zr_val(n) is n ulp above the scene's base, where an ulp
   is that of the base's binade. ZR_MID: 0.75. ZR_LOW: 0.75 * 2^-12 (the same
   mantissas twelve binades down). ZR_ONE: 1.0, with n counted in ulps of the
   binade below it, so that planes cross the exponent boundary (n >= 0 must
   then be even). */
enum { ZR_MID, ZR_LOW, ZR_ONE };
static int zr_base = ZR_MID;

static float zr_val(int n) {
    union { float f; int32_t i; } x;
    if(zr_base == ZR_ONE) {
        x.f = 1.0f;
        x.i += n < 0 ? n : n / 2;
    }
    else {
        x.f = zr_base == ZR_LOW ? 0.75f / 4096.0f : 0.75f;
        x.i += n;
    }
    return x.f;
}

/* The plane z = base + (k + a*x + b*y) ulp over the whole screen, with a
   and b in 1/512 ulp per pixel: a strip (0,0) (1024,0) (0,512) (1024,512),
   whose two triangles both set up exactly. */
static void zr_plane(int k, int a512, int b512, uint32_t col) {
    vtx(PVR_CMD_VERTEX, 0, 0, zr_val(k), 0, 0, col, 0);
    vtx(PVR_CMD_VERTEX, 1024, 0, zr_val(k + 2 * a512), 0, 0, col, 0);
    vtx(PVR_CMD_VERTEX, 0, 512, zr_val(k + b512), 0, 0, col, 0);
    vtx(PVR_CMD_VERTEX_EOL, 1024, 512, zr_val(k + 2 * a512 + b512), 0, 0, col, 0);
}

/* The Tile Accelerator is still walking a large polygon's tiles when the
   next parameters arrive, and it reads the user-clip state live: without a
   pause the ruler vanishes from the later tiles and each clipped plane lands
   in the next plane's tile. Off-screen triangles under the same header give
   it time to finish. */
static void zr_pause(void) {
    for(int i = 0; i < 3; i++)
        tri(-200, -200, -190, -200, -200, -190, 0.5f, 0, 0, 0);
}

static pvr_poly_cxt_t zr_cxt;
static int zr_id;

/* Start the opaque list and lay the ruler down: a512/512 ulp per pixel. */
static void zr_begin(int k, int a512) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    zr_cxt = cx_col(PVR_LIST_OP_POLY);
    zr_cxt.gen.shading = PVR_SHADE_FLAT;
    zr_cxt.depth.comparison = PVR_DEPTHCMP_ALWAYS;
    send_cxt(&zr_cxt);
    zr_plane(k, a512, 0, 0xFF101010);
    zr_pause();
    zr_cxt.gen.clip_mode = PVR_USERCLIP_INSIDE;
    zr_id = 0;
}

/* One test plane, visible in tiles sx..ex x sy..ey. Its colour carries a
   running id: green 255, red the low byte, blue the high bits. */
static void zr_band(int sx, int sy, int ex, int ey, int k, int a512, int b512, int mode) {
    pvr_poly_hdr_t clip;
    memset(&clip, 0, sizeof(clip));
    clip.cmd = PVR_CMD_USERCLIP;
    clip.start_x = sx; clip.start_y = sy; clip.end_x = ex; clip.end_y = ey;
    send_hdr(&clip);
    zr_cxt.depth.comparison = mode;
    send_cxt(&zr_cxt);
    zr_plane(k, a512, b512, 0xFF00FF00 | ((uint32_t)(zr_id & 0xFF) << 16) | (uint32_t)((zr_id >> 8) * 64));
    zr_pause();
    zr_id++;
}

static const int ZR_MODE[3] = { PVR_DEPTHCMP_GREATER, PVR_DEPTHCMP_GEQUAL, PVR_DEPTHCMP_EQUAL };

/* z_cmp: the ruler itself shifted by k, one k and mode per tile. */
static void draw_z_cmp_base(int base, int ra512, int k0, int kstep) {
    zr_base = base;
    zr_begin(0, ra512);
    for(int ty = 0; ty < 15; ty++)
        for(int tx = 0; tx < 20; tx++)
            zr_band(tx, ty, tx, ty, k0 + kstep * ((ty / 3) * 20 + tx), ra512, 0, ZR_MODE[ty % 3]);
    pvr_list_finish();
    zr_base = ZR_MID;
}

static void draw_z_cmp(void) { draw_z_cmp_base(ZR_MID, 1024, -30, 1); }
static void draw_z_cmp_low(void) { draw_z_cmp_base(ZR_LOW, 1024, -30, 1); }

/* The same across the exponent boundary at 1.0: the ruler is 4 ulp per
   pixel and reaches 1.0 at column 320. */
static void draw_z_cmp_one(void) {
    zr_base = ZR_ONE;
    zr_begin(-1282, 2048);
    for(int ty = 0; ty < 15; ty++)
        for(int tx = 0; tx < 20; tx++)
            zr_band(tx, ty, tx, ty, -1282 + 2 * ((ty / 3) * 20 + tx - 30), 2048, 0, ZR_MODE[ty % 3]);
    pvr_list_finish();
    zr_base = ZR_MID;
}

/* z_slope: planes whose slopes differ from the ruler's (2 ulp per pixel in
   x, none in y). With D = plane - ruler, a GEQUAL plane is drawn where the
   ruler's position inside its compare step leaves room for D, so each ruler
   period reads D to 2 ulp over -32 < D <= 0.
   Tile rows 0-5: x slope 2 + e, e = 1/256, 1/128, 1/64, 1/16, 1/4, -1/16.
   Rows 6-10: y slope 2, 1, 1/4, 1/16, -1/4 ulp per row (D centred on -16
   in mid-band). Row 11: both. Row 12: flat planes, one per tile, crossing
   the ruler mid-tile. Rows 13-14: x slope 4 and 1, one per tile, with k
   stepping through a 16-ulp boundary. */
static void draw_z_slope(void) {
    zr_begin(0, 1024);
    static const int EA[6] = { 2, 4, 8, 32, 128, -32 };
    static const int KA[6] = { -10, -12, -14, -36, -100, 8 };
    for(int i = 0; i < 6; i++)
        zr_band(0, i, 19, i, KA[i], 1024 + EA[i], 0, PVR_DEPTHCMP_GEQUAL);
    static const int BB[5] = { 1024, 512, 128, 32, -128 };
    for(int i = 0; i < 5; i++) {
        int ty = 6 + i;
        zr_band(0, ty, 19, ty, -16 - (BB[i] * (32 * ty + 16)) / 512, 1024, BB[i], PVR_DEPTHCMP_GEQUAL);
    }
    zr_band(0, 11, 19, 11, -16 - 20 - (128 * (32 * 11 + 16)) / 512, 1024 + 32, 128, PVR_DEPTHCMP_GEQUAL);
    for(int tx = 0; tx < 20; tx++) {
        zr_band(tx, 12, tx, 12, 64 * tx + 24 + tx, 0, 0, PVR_DEPTHCMP_GEQUAL);
        zr_band(tx, 13, tx, 13, -64 * tx - 48 + 10 + tx % 10, 2048, 0, PVR_DEPTHCMP_GEQUAL);
        zr_band(tx, 14, tx, 14, 32 * tx + 10 + tx % 10, 512, 0, PVR_DEPTHCMP_GEQUAL);
    }
    pvr_list_finish();
}

/* ---- ISP depth setup probe ---------------------------------------------- */
/* Flat triangles against the background depth (exact in ISP_BACKGND_D and a
   multiple of the compare step). Each 20 x 20 pixel cell stacks sixteen
   copies of one triangle at depth reference + j ulp, j = 64 down to -1,
   GEQUAL with depth writes off, so the copy left showing is the smallest j
   whose depth plane still reaches the reference: the setup's loss on the
   plane constant, in ulp. Its colour is 16 * index + 8 in red.
   Cell rows 0-7: one right triangle with 16-pixel legs at every position.
   Rows 8-11: its six vertex orders, and the mirrored triangle.
   Rows 12-15: leg lengths 3, 4, 6, 8, 12, 16, 17, 18.
   Rows 16-19: 16-pixel legs at quarter-pixel positions.
   Rows 20-23: random triangles. */

static uint32_t zf_ref;

static void setup_z_flat(void) {
    union { float f; uint32_t u; } x = { .u = zf_ref };
    pvr_set_zclip(x.f);
}
static void setup_z_flat_a(void) { zf_ref = 0x3F400000; setup_z_flat(); } /* 0.75 */
static void setup_z_flat_b(void) { zf_ref = 0x3F2AAAA0; setup_z_flat(); } /* 0.6667: a busy mantissa */

static void draw_z_flat(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    c.depth.comparison = PVR_DEPTHCMP_GEQUAL;
    c.depth.write = PVR_DEPTHWRITE_DISABLE;
    send_cxt(&c);
    rng_seed(0x5A464C54);
    static const int J[16] = { 64, 48, 32, 24, 16, 12, 10, 8, 6, 5, 4, 3, 2, 1, 0, -1 };
    static const int P[6][3] = { {0,1,2}, {1,2,0}, {2,0,1}, {0,2,1}, {2,1,0}, {1,0,2} };
    static const float LEG[8] = { 3, 4, 6, 8, 12, 16, 17, 18 };
    for(int cy = 0; cy < 24; cy++) {
        for(int cx = 0; cx < 32; cx++) {
            float x0 = cx * 20.0f, y0 = cy * 20.0f;
            float vx[3], vy[3];
            int perm = 0;
            float leg = 16.0f, qx = 0.0f, qy = 0.0f;
            if(cy >= 12 && cy < 16) leg = LEG[cx % 8];
            if(cy >= 16) { qx = (float)(rng() % 4) * 0.25f; qy = (float)(rng() % 4) * 0.25f; }
            vx[0] = x0 + 1 + qx;       vy[0] = y0 + 1 + qy;
            vx[1] = x0 + 1 + leg + qx; vy[1] = y0 + 1 + qy;
            vx[2] = x0 + 1 + qx;       vy[2] = y0 + 1 + leg + qy;
            if(cy >= 8 && cy < 12) {
                perm = cx % 6;
                if((cx / 6) & 1) { vx[0] = x0 + 1 + leg; vy[0] = y0 + 1 + leg; }
            }
            if(cy >= 20) {
                float area;
                do {
                    for(int k = 0; k < 3; k++) {
                        vx[k] = x0 + 1.0f + (float)(rng() % 73) * 0.25f;
                        vy[k] = y0 + 1.0f + (float)(rng() % 73) * 0.25f;
                    }
                    area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
                } while(fabsf(area) < 80.0f);
                perm = rng() % 6;
            }
            for(int i = 0; i < 16; i++) {
                union { float f; uint32_t u; } z = { .u = zf_ref + (uint32_t)J[i] };
                uint32_t col = 0xFF000000 | ((uint32_t)(16 * i + 8) << 16) | 0x00FF00;
                for(int j = 0; j < 3; j++) {
                    int k = P[perm][j];
                    vtx(j == 2 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], z.f, 0, 0, col, 0);
                }
            }
        }
    }
    pvr_list_finish();
}

static void draw_z_ruler_mode(int mode) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    c.depth.comparison = PVR_DEPTHCMP_ALWAYS;
    send_cxt(&c);
    zr_plane(0, 1024, 0, 0xFF101010);
    c.depth.comparison = mode;
    send_cxt(&c);
    rng_seed(0x5A52554C);
    static const int P[6][3] = { {0,1,2}, {1,2,0}, {2,0,1}, {0,2,1}, {2,1,0}, {1,0,2} };
    static const float RAMP[8][2] = { {0, 1}, {0, 2}, {0, -1}, {0, 0.5f},
                                      {1, 0}, {-2, 0}, {1, 1}, {-1, 0.5f} };
    for(int i = 0; i < 192; i++) {
        int cy = i / 16;
        float x0 = (i % 16) * 40.0f, y0 = cy * 40.0f;
        uint32_t col = 0xFF000000 | ((40 + (i * 37) % 200) << 16) | ((60 + (i * 91) % 190) << 8) |
                       (200 - (i * 53) % 150);
        float vx[4], vy[4], vz[4];
        int n = 3, perm = rng() % 6;
        /* depth at the cell centre, in ulp above ZR_BASE: the ruler passes
           it near column x0 + 20 */
        int kc = 2 * ((int)x0 + 20) + (int)(rng() % 17) - 8;
        float qx = (float)(rng() % 4) * 0.25f, qy = (float)(rng() % 4) * 0.25f;
        if(cy < 4) {
            if(cy < 2) qx = qy = 0.0f;
            vx[0] = x0 + 4 + qx;  vy[0] = y0 + 4 + qy;
            vx[1] = x0 + 36 + qx; vy[1] = y0 + 4 + qy;
            vx[2] = x0 + 4 + qx;  vy[2] = y0 + 36 + qy;
            if(i & 1) { vx[0] = x0 + 36 + qx; vy[0] = y0 + 36 + qy; }
        }
        else if(cy == 8 || cy == 9) {
            n = 4;
            static const float QX[4] = { 4, 4, 36, 36 }, QY[4] = { 36, 4, 36, 4 };
            for(int k = 0; k < 4; k++) {
                float jx = cy == 9 ? (float)(rng() % 17) * 0.25f - 2.0f : qx;
                float jy = cy == 9 ? (float)(rng() % 17) * 0.25f - 2.0f : qy;
                vx[k] = x0 + QX[k] + jx; vy[k] = y0 + QY[k] + jy;
            }
        }
        else if(cy < 8) {
            float area;
            do {
                for(int k = 0; k < 3; k++) {
                    vx[k] = x0 + 2.0f + (float)(rng() % 145) * 0.25f;
                    vy[k] = y0 + 2.0f + (float)(rng() % 145) * 0.25f;
                }
                area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
            } while(fabsf(area) < 500.0f);
        }
        vz[0] = vz[1] = vz[2] = vz[3] = zr_val(kc);
        if(cy >= 10) {
            const float *r = RAMP[i % 8];
            /* granularity g: vertex offsets that keep the ramp integral in ulp */
            float g = 1.0f;
            if(r[0] != 0.0f && fabsf(r[0]) < 1.0f) g = fmaxf(g, 1.0f / fabsf(r[0]));
            if(r[1] != 0.0f && fabsf(r[1]) < 1.0f) g = fmaxf(g, 1.0f / fabsf(r[1]));
            float xc = x0 + 20.0f + qx, yc = y0 + 20.0f + qy;
            int span = (int)(17.0f / g);
            float area;
            do {
                for(int k = 0; k < 3; k++) {
                    vx[k] = xc + g * (float)((int)(rng() % (uint32_t)(2 * span + 1)) - span);
                    vy[k] = yc + g * (float)((int)(rng() % (uint32_t)(2 * span + 1)) - span);
                }
                area = (vx[1] - vx[0]) * (vy[2] - vy[0]) - (vx[2] - vx[0]) * (vy[1] - vy[0]);
            } while(fabsf(area) < 400.0f);
            for(int k = 0; k < 3; k++)
                vz[k] = zr_val(kc + (int)(r[0] * (vx[k] - xc) + r[1] * (vy[k] - yc)));
        }
        for(int j = 0; j < n; j++) {
            int k = n == 3 ? P[perm][j] : j;
            vtx(j == n - 1 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, vx[k], vy[k], vz[k], 0, 0, col, 0);
        }
    }
    pvr_list_finish();
}

static void draw_z_ruler(void) { draw_z_ruler_mode(PVR_DEPTHCMP_GEQUAL); }
static void draw_z_ruler_gt(void) { draw_z_ruler_mode(PVR_DEPTHCMP_GREATER); }

/* ---- Trilinear ordering probe ------------------------------------------ */
/* The manual's TSP diagram applies the trilinear factor after the colour
   combine, offset and fog; tex_mipmap only shows pass A with a white base.
   Ten receding planes over the tinted 256x256 mip chain:
     OP: 0 A modulate white (+ pass B ONE/ONE in TR: the documented pair),
         1 A modulate tint, 2 A tint + offset, 3 A decal + offset,
         4 A modulate + vertex fog
     TR (ONE/ZERO): 5 B tint, 6 B tint + offset, 7 B vertex fog
     TR (SRCALPHA/INVSRCALPHA, base alpha 0x80): 8 A, 9 B */

static void setup_tri_order(void) {
    T[0] = texmip565(256);
    pvr_fog_vertex_color(0.2f, 0.9f, 0.4f);
}

static void tri_plane(int i, pvr_poly_cxt_t *c, uint32_t base, uint32_t off) {
    float x = 4.0f + i * 63.5f, w = 58.0f;
    send_cxt(c);
    vtx(PVR_CMD_VERTEX, x, 470, 1.0f, 0, 8.0f, base, off);
    vtx(PVR_CMD_VERTEX, x + w * 0.4f, 20, 0.04f, 0, 0, base, off);
    vtx(PVR_CMD_VERTEX, x + w, 470, 1.0f, 2.0f, 8.0f, base, off);
    vtx(PVR_CMD_VERTEX_EOL, x + w * 0.6f, 20, 0.04f, 2.0f, 0, base, off);
}

static pvr_poly_cxt_t tri_cxt(pvr_list_t list, pvr_filter_mode_t f, pvr_txr_shading_mode_t env,
                              int spec, int fog) {
    pvr_poly_cxt_t c = cx_txr(list, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 256, 256, T[0], f);
    c.txr.mipmap = 1;
    c.txr.env = env;
    c.gen.specular = spec;
    c.gen.fog_type = fog ? PVR_FOG_VERTEX : PVR_FOG_DISABLE;
    if(list != PVR_LIST_OP_POLY) {
        c.blend.src = PVR_BLEND_ONE;
        c.blend.dst = PVR_BLEND_ZERO;
    }
    return c;
}

static void draw_tri_order(void) {
    const pvr_filter_mode_t A = PVR_FILTER_TRILINEAR1, B = PVR_FILTER_TRILINEAR2;
    const uint32_t TINT = 0xFF60A0E0, OFF = 0x00402010, FOG = 0x80000000;
    pvr_poly_cxt_t c;
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.01f, 32);
    c = tri_cxt(PVR_LIST_OP_POLY, A, PVR_TXRENV_MODULATE, 0, 0);
    tri_plane(0, &c, 0xFFFFFFFF, 0);
    c = tri_cxt(PVR_LIST_OP_POLY, A, PVR_TXRENV_MODULATE, 0, 0);
    tri_plane(1, &c, TINT, 0);
    c = tri_cxt(PVR_LIST_OP_POLY, A, PVR_TXRENV_MODULATE, 1, 0);
    tri_plane(2, &c, TINT, OFF);
    c = tri_cxt(PVR_LIST_OP_POLY, A, PVR_TXRENV_DECAL, 1, 0);
    tri_plane(3, &c, TINT, OFF);
    c = tri_cxt(PVR_LIST_OP_POLY, A, PVR_TXRENV_MODULATE, 1, 1);
    tri_plane(4, &c, 0xFFC0C0C0, FOG);
    pvr_list_finish();

    pvr_list_begin(PVR_LIST_TR_POLY);
    c = tri_cxt(PVR_LIST_TR_POLY, B, PVR_TXRENV_MODULATE, 0, 0);
    c.blend.dst = PVR_BLEND_ONE;
    tri_plane(0, &c, 0xFFFFFFFF, 0);
    c = tri_cxt(PVR_LIST_TR_POLY, B, PVR_TXRENV_MODULATE, 0, 0);
    tri_plane(5, &c, TINT, 0);
    c = tri_cxt(PVR_LIST_TR_POLY, B, PVR_TXRENV_MODULATE, 1, 0);
    tri_plane(6, &c, TINT, OFF);
    c = tri_cxt(PVR_LIST_TR_POLY, B, PVR_TXRENV_MODULATE, 1, 1);
    tri_plane(7, &c, 0xFFC0C0C0, FOG);
    for(int k = 0; k < 2; k++) {
        c = tri_cxt(PVR_LIST_TR_POLY, k ? B : A, PVR_TXRENV_MODULATEALPHA, 0, 0);
        c.gen.alpha = PVR_ALPHA_ENABLE;
        c.blend.src = PVR_BLEND_SRCALPHA;
        c.blend.dst = PVR_BLEND_INVSRCALPHA;
        tri_plane(8 + k, &c, 0x80FFFFFF, 0);
    }
    pvr_list_finish();
}

/* ===================================================================== */
static void setup_tex_env(void) {
    T[0] = tex16(64, 64, 1, pat_4444_gradient);
}

static void draw_tex_env(void) {
    draw_backdrop(0.01f, 32);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int env = 0; env < 4; env++)
        for(int k = 0; k < 4; k++) {
            pvr_poly_cxt_t c = cx_txr(PVR_LIST_TR_POLY, PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED,
                                      64, 64, T[0], PVR_FILTER_NEAREST);
            c.txr.env = (pvr_txr_shading_mode_t)env;
            c.txr.alpha = (k & 1) != 0;   /* texture alpha used? */
            c.gen.alpha = (k & 2) != 0;   /* vertex alpha used? */
            send_cxt(&c);
            float x = 10.0f + k * 157.0f, y = 5.0f + env * 119.0f;
            vtx(PVR_CMD_VERTEX, x, y + 112, 0.5f, 0, 1, 0xFF20FF20, 0);
            vtx(PVR_CMD_VERTEX, x, y, 0.5f, 0, 0, 0x40FF2020, 0);
            vtx(PVR_CMD_VERTEX, x + 150, y + 112, 0.5f, 1, 1, 0x002020FF, 0);
            vtx(PVR_CMD_VERTEX_EOL, x + 150, y, 0.5f, 1, 0, 0xC0FFFFFF, 0);
        }
    pvr_list_finish();
}
static void draw_tex_env_wrap(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_tex_env();
}

static void setup_offset(void) {
    T[0] = tex16(64, 64, 1, pat_565_checker);
}

static void draw_offset(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    for(int env = 0; env < 4; env++)
        for(int clamp = 0; clamp < 2; clamp++) {
            pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED,
                                      64, 64, T[0], PVR_FILTER_NEAREST);
            c.gen.specular = true;
            c.gen.color_clamp = clamp;
            c.txr.env = (pvr_txr_shading_mode_t)env;
            send_cxt(&c);
            float x = 10.0f + env * 157.0f, y = 10.0f + clamp * 235.0f;
            vtx(PVR_CMD_VERTEX, x, y + 220, 0.5f, 0, 1, 0xFFFFFFFF, 0xFF000000);
            vtx(PVR_CMD_VERTEX, x, y, 0.5f, 0, 0, 0xFF808080, 0xFF800000);
            vtx(PVR_CMD_VERTEX, x + 150, y + 220, 0.5f, 1, 1, 0xFF404040, 0xFF00FF00);
            vtx(PVR_CMD_VERTEX_EOL, x + 150, y, 0.5f, 1, 0, 0xFFFFFFFF, 0xFFFFFFFF);
        }
    pvr_list_finish();
}

static void setup_clamp_regs(void) {
    setup_offset();
    PVR_REG_W(0x0BC, 0xFFC0C0C0); /* FOG_CLAMP_MAX */
    PVR_REG_W(0x0C0, 0x00303030); /* FOG_CLAMP_MIN */
}

static void setup_bump(void) {
    T[0] = texbump(64);
    T[1] = tex16(64, 64, 1, pat_565_checker);
}

static void draw_bump(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    for(int i = 0; i < 4; i++) {
        pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_BUMP | PVR_TXRFMT_TWIDDLED,
                                  64, 64, T[0], PVR_FILTER_NEAREST);
        c.gen.specular = true;
        c.txr.env = PVR_TXRENV_DECAL;
        send_cxt(&c);
        float h = 0.25f * (i + 1), t = F_PI / 8.0f * (i + 1), q = F_PI / 3.0f * i;
        uint32_t o = pvr_pack_bump(h, t, q);
        float x = 10.0f + i * 157.0f;
        quad(x, 10, x + 150, 160, 0.5f, 0, 0, 1, 1, 0xFFFFFFFF, o);
        quad(x, 180, x + 150, 330, 0.5f, 0, 0, 2, 2, 0xFFFFFFFF, o);
    }
    pvr_list_finish();
    /* bump result modulating a colour texture (as in the KOS example) */
    pvr_list_begin(PVR_LIST_PT_POLY);
    for(int i = 0; i < 4; i++) {
        pvr_poly_cxt_t c = cx_txr(PVR_LIST_PT_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED,
                                  64, 64, T[1], PVR_FILTER_NEAREST);
        c.blend.src = PVR_BLEND_DESTCOLOR;
        c.blend.dst = PVR_BLEND_ZERO;
        send_cxt(&c);
        float x = 10.0f + i * 157.0f;
        quad(x, 180, x + 150, 330, 0.6f, 0, 0, 1, 1, 0xFFFFFFFF, 0);
    }
    pvr_list_finish();
}

static void draw_sprites(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_sprite_cxt_t sc;
    pvr_sprite_hdr_t sh;
    pvr_sprite_cxt_col(&sc, PVR_LIST_OP_POLY);
    sc.gen.culling = PVR_CULLING_NONE;
    pvr_sprite_compile(&sh, &sc);
    sh.argb = 0xFFFF8000;
    sh.oargb = 0;
    send_hdr(&sh);
    pvr_sprite_col_t s;
    memset(&s, 0, sizeof(s));
    s.flags = PVR_CMD_VERTEX_EOL;
    s.ax = 10; s.ay = 150; s.az = 0.5f;
    s.bx = 10; s.by = 10; s.bz = 0.5f;
    s.cx = 200; s.cy = 10; s.cz = 0.5f;
    s.dx = 200; s.dy = 150;
    pvr_prim(&s, sizeof(s));
    /* parallelogram sprite */
    s.ax = 220; s.ay = 150; s.az = 0.5f;
    s.bx = 260; s.by = 10; s.bz = 0.5f;
    s.cx = 420; s.cy = 10; s.cz = 0.9f;
    s.dx = 380; s.dy = 150;
    pvr_prim(&s, sizeof(s));

    pvr_sprite_cxt_txr(&sc, PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64,
                       T[0], PVR_FILTER_BILINEAR);
    sc.gen.culling = PVR_CULLING_NONE;
    pvr_sprite_compile(&sh, &sc);
    sh.argb = 0xFFFFFFFF;
    sh.oargb = 0;
    send_hdr(&sh);
    pvr_sprite_txr_t t;
    memset(&t, 0, sizeof(t));
    t.flags = PVR_CMD_VERTEX_EOL;
    t.ax = 10; t.ay = 400; t.az = 0.5f;
    t.bx = 10; t.by = 170; t.bz = 0.5f;
    t.cx = 300; t.cy = 170; t.cz = 0.5f;
    t.dx = 300; t.dy = 400;
    t.auv = PVR_PACK_16BIT_UV(0.0f, 2.0f);
    t.buv = PVR_PACK_16BIT_UV(0.0f, 0.0f);
    t.cuv = PVR_PACK_16BIT_UV(2.0f, 0.0f);
    pvr_prim(&t, sizeof(t));
    /* 16-bit UV precision near 1.0 */
    t.ax = 320; t.ay = 400; t.az = 0.5f;
    t.bx = 320; t.by = 170; t.bz = 0.5f;
    t.cx = 630; t.cy = 170; t.cz = 0.5f;
    t.dx = 630; t.dy = 400;
    t.auv = PVR_PACK_16BIT_UV(0.333f, 0.999f);
    t.buv = PVR_PACK_16BIT_UV(0.333f, 0.001f);
    t.cuv = PVR_PACK_16BIT_UV(0.667f, 0.001f);
    pvr_prim(&t, sizeof(t));
    pvr_list_finish();

    pvr_list_begin(PVR_LIST_TR_POLY);
    pvr_sprite_cxt_col(&sc, PVR_LIST_TR_POLY);
    sc.gen.culling = PVR_CULLING_NONE;
    pvr_sprite_compile(&sh, &sc);
    sh.argb = 0x8000FFFF;
    sh.oargb = 0;
    send_hdr(&sh);
    s.ax = 100; s.ay = 470; s.az = 0.8f;
    s.bx = 100; s.by = 100; s.bz = 0.8f;
    s.cx = 540; s.cy = 100; s.cz = 0.8f;
    s.dx = 540; s.dy = 470;
    pvr_prim(&s, sizeof(s));
    pvr_list_finish();
}
static void setup_sprites(void) { T[0] = tex16(64, 64, 1, pat_565_checker); }

/* Vertex type 1 (untextured, four float colour) */
typedef struct {
    uint32_t flags;
    float x, y, z, a, r, g, b;
} __attribute__((aligned(32))) vert_float_t;

static void draw_color_formats(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    /* floating-point colour */
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.fmt.color = PVR_CLRFMT_4FLOATS;
    send_cxt(&c);
    static const float cols[4][4] = {
        { 1, 1, 0, 0 }, { 1, 0, 1, 0 }, { 1, 0, 0, 1 }, { 1, 0.5f, 0.25f, 0.125f }
    };
    static const float pos[4][2] = { { 10, 220 }, { 10, 10 }, { 300, 220 }, { 300, 10 } };
    for(int i = 0; i < 4; i++) {
        vert_float_t v = { i == 3 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX, pos[i][0], pos[i][1], 0.5f,
                           cols[i][0], cols[i][1], cols[i][2], cols[i][3] };
        pvr_prim(&v, sizeof(v));
    }
    /* out-of-range float colours (saturation behaviour) */
    vert_float_t w[3] = {
        { PVR_CMD_VERTEX, 330, 220, 0.5f, 1.0f, 2.0f, -1.0f, 0.5f },
        { PVR_CMD_VERTEX, 480, 10, 0.5f, 1.0f, -0.5f, 1.5f, 0.0f },
        { PVR_CMD_VERTEX_EOL, 630, 220, 0.5f, 1.0f, 0.25f, 0.25f, 4.0f },
    };
    for(int i = 0; i < 3; i++)
        pvr_prim(&w[i], sizeof(w[i]));

    /* intensity mode: face colour in header, per-vertex float intensity */
    c = cx_col(PVR_LIST_OP_POLY);
    c.fmt.color = PVR_CLRFMT_INTENSITY;
    pvr_poly_hdr_t h;
    pvr_poly_compile(&h, &c);
    h.a = 1.0f; h.r = 0.2f; h.g = 0.8f; h.b = 1.0f;
    send_hdr(&h);
    vtx(PVR_CMD_VERTEX, 10, 470, 0.5f, 0, 0, f2u(0.0f), 0);
    vtx(PVR_CMD_VERTEX, 10, 240, 0.5f, 0, 0, f2u(0.5f), 0);
    vtx(PVR_CMD_VERTEX, 300, 470, 0.5f, 0, 0, f2u(1.0f), 0);
    vtx(PVR_CMD_VERTEX_EOL, 300, 240, 0.5f, 0, 0, f2u(0.75f), 0);
    /* intensity, reusing the previous face colour */
    c.fmt.color = PVR_CLRFMT_INTENSITY_PREV;
    send_cxt(&c);
    vtx(PVR_CMD_VERTEX, 330, 470, 0.5f, 0, 0, f2u(1.0f), 0);
    vtx(PVR_CMD_VERTEX, 480, 240, 0.5f, 0, 0, f2u(0.1f), 0);
    vtx(PVR_CMD_VERTEX_EOL, 630, 470, 0.5f, 0, 0, f2u(0.6f), 0);
    pvr_list_finish();
}

/* ===================================================================== */
/* Translucency / blending / punch-through                               */
/* ===================================================================== */

static void draw_blend_modes(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    /* backdrop with varying destination alpha */
    quad4(0, 0, 640, 480, 0.01f, 0x00FF0000, 0xFF00FF00, 0x800000FF, 0x40FFFFFF);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int s = 0; s < 8; s++)
        for(int d = 0; d < 8; d++) {
            c = cx_col(PVR_LIST_TR_POLY);
            c.blend.src = (pvr_blend_mode_t)s;
            c.blend.dst = (pvr_blend_mode_t)d;
            send_cxt(&c);
            float x = 4.0f + d * 79.0f, y = 4.0f + s * 59.0f;
            quad4(x, y, x + 74, y + 54, 0.5f, 0x00FF8040, 0xFFFF8040, 0x8040C0FF, 0x2040C0FF);
        }
    pvr_list_finish();
}

static void tr_tris(int n, uint32_t seed, int intersect) {
    rng_seed(seed);
    for(int i = 0; i < n; i++) {
        float x = frand(-20, 620), y = frand(-20, 460), s = frand(30, 160);
        float z0 = frand(0.05f, 1.0f);
        float z1 = intersect ? frand(0.05f, 1.0f) : z0;
        float z2 = intersect ? frand(0.05f, 1.0f) : z0;
        uint32_t a = (uint32_t)frand(0x30, 0xD0) << 24;
        triz(x, y + s, z0, x + s * 0.5f, y, z1, x + s, y + s * 0.8f, z2,
             a | (rng() & 0xFFFFFF), a | (rng() & 0xFFFFFF), a | (rng() & 0xFFFFFF));
    }
}

static void draw_tr_sort(void) {
    draw_backdrop(0.001f, 40);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_TR_POLY);
    send_cxt(&c);
    tr_tris(150, 777, 0);
    pvr_list_finish();
}
static void draw_tr_sort_wrap(void) { pvr_list_begin(PVR_LIST_OP_POLY); draw_tr_sort(); }

static void draw_tr_intersect(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.001f, 40);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_TR_POLY);
    send_cxt(&c);
    tr_tris(60, 4242, 1);
    /* coplanar overlap: equal depth translucent pairs */
    for(int i = 0; i < 5; i++) {
        float x = 40.0f + i * 120.0f;
        quad(x, 380, x + 80, 460, 0.5f, 0, 0, 0, 0, 0x80FF0000, 0);
        quad(x + 30, 400, x + 110, 475, 0.5f, 0, 0, 0, 0, 0x8000FF00, 0);
    }
    pvr_list_finish();
}

static void draw_tr_layers(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.001f, 16);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_TR_POLY);
    send_cxt(&c);
    rng_seed(31337);
    /* 128 stacked layers over the same 64x64 region (straddling 4 tiles) */
    for(int i = 0; i < 128; i++) {
        uint32_t col = 0x10000000 | (rng() & 0xFFFFFF);
        quad(288 + (i & 7), 208 + (i >> 4), 352 + (i & 7), 272 + (i >> 4), frand(0.01f, 1.0f), 0, 0, 0, 0, col, 0);
    }
    /* 40 full-screen layers */
    for(int i = 0; i < 40; i++) {
        uint32_t col = 0x08000000 | (rng() & 0xFFFFFF);
        quad(0, 0, 640, 480, 0.02f + i * 0.02f, 0, 0, 0, 0, col, 0);
    }
    pvr_list_finish();
}

static void draw_tr_accum(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.01f, 32);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    for(int i = 0; i < 4; i++) {
        float x = 20.0f + i * 155.0f;
        /* write into the secondary accumulation buffer */
        pvr_poly_cxt_t c = cx_col(PVR_LIST_TR_POLY);
        c.blend.src = PVR_BLEND_ONE;
        c.blend.dst = PVR_BLEND_ZERO;
        c.blend.dst_enable = true;
        send_cxt(&c);
        quad4(x, 40, x + 130, 300, 0.5f, 0xFFFF0000, 0xFF00FF00, 0xFF0000FF, 0x80FFFFFF);
        /* read it back as the source */
        c = cx_col(PVR_LIST_TR_POLY);
        c.blend.src_enable = true;
        c.blend.src = (pvr_blend_mode_t)(i == 0 ? PVR_BLEND_ONE : i == 1 ? PVR_BLEND_SRCALPHA :
                                         i == 2 ? PVR_BLEND_DESTCOLOR : PVR_BLEND_INVSRCALPHA);
        c.blend.dst = PVR_BLEND_INVSRCALPHA;
        send_cxt(&c);
        quad(x + 20, 120, x + 110, 440, 0.6f, 0, 0, 0, 0, 0x80FFFFFF, 0);
    }
    pvr_list_finish();
}

static void setup_pt(void) {
    T[0] = tex16(64, 64, 1, pat_1555_cutout);
    T[1] = tex16(64, 64, 1, pat_4444_gradient);
    PVR_REG_W(0x11C, 0x60); /* PT_ALPHA_REF */
}

static void draw_pt(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_backdrop(0.01f, 40);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    triz(100, 470, 0.2f, 320, 20, 0.9f, 540, 470, 0.2f, 0xFF404040, 0xFFC0C0C0, 0xFF404040);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_PT_POLY);
    for(int i = 0; i < 6; i++) {
        c = cx_txr(PVR_LIST_PT_POLY, (i & 1 ? PVR_TXRFMT_ARGB4444 : PVR_TXRFMT_ARGB1555) | PVR_TXRFMT_TWIDDLED,
                   64, 64, T[i & 1], i >= 4 ? PVR_FILTER_BILINEAR : PVR_FILTER_NEAREST);
        c.txr.alpha = true;
        c.gen.alpha = (i >= 2);
        send_cxt(&c);
        float x = 10.0f + (i % 3) * 210.0f, y = 10.0f + (i / 3) * 235.0f;
        uint32_t col = (i >= 2) ? 0xA0FFFFFF : 0xFFFFFFFF;
        vtx(PVR_CMD_VERTEX, x, y + 220, 0.3f + 0.1f * i, 0, 1, col, 0);
        vtx(PVR_CMD_VERTEX, x, y, 0.3f + 0.1f * i, 0, 0, col, 0);
        vtx(PVR_CMD_VERTEX, x + 200, y + 220, 0.8f - 0.1f * i, 1, 1, col & 0x40FFFFFF, 0);
        vtx(PVR_CMD_VERTEX_EOL, x + 200, y, 0.8f - 0.1f * i, 1, 0, col, 0);
    }
    pvr_list_finish();
}

/* ===================================================================== */
/* Modifier volumes                                                      */
/* ===================================================================== */

static void mod_tri(uint32_t flags, float ax, float ay, float az, float bx, float by, float bz,
                    float cx, float cy, float cz) {
    pvr_modifier_vol_t m;
    memset(&m, 0, sizeof(m));
    m.flags = flags;
    m.ax = ax; m.ay = ay; m.az = az;
    m.bx = bx; m.by = by; m.bz = bz;
    m.cx = cx; m.cy = cy; m.cz = cz;
    pvr_prim(&m, sizeof(m));
}

/* The culling mode mod_prism and mod_square give their volumes' triangles
   (cull_modvol_*; reset before each scene). */
static int mod_cull = PVR_CULLING_NONE;

/* A closed triangular prism spanning z0..z1 (in 1/w), 8 triangles. */
static void mod_prism(pvr_list_t list, int mode, float x, float y, float s, float z0, float z1) {
    pvr_mod_hdr_t h;
    float ax = x, ay = y + s, bx = x + s * 0.5f, by = y, cx = x + s, cy = y + s;
    pvr_mod_compile(&h, list, PVR_MODIFIER_OTHER_POLY, mod_cull);
    send_hdr(&h);
    mod_tri(PVR_CMD_VERTEX_EOL, ax, ay, z0, bx, by, z0, cx, cy, z0);
    mod_tri(PVR_CMD_VERTEX_EOL, ax, ay, z0, bx, by, z0, bx, by, z1);
    mod_tri(PVR_CMD_VERTEX_EOL, ax, ay, z0, bx, by, z1, ax, ay, z1);
    mod_tri(PVR_CMD_VERTEX_EOL, bx, by, z0, cx, cy, z0, cx, cy, z1);
    mod_tri(PVR_CMD_VERTEX_EOL, bx, by, z0, cx, cy, z1, bx, by, z1);
    mod_tri(PVR_CMD_VERTEX_EOL, cx, cy, z0, ax, ay, z0, ax, ay, z1);
    mod_tri(PVR_CMD_VERTEX_EOL, cx, cy, z0, ax, ay, z1, cx, cy, z1);
    pvr_mod_compile(&h, list, mode, mod_cull);
    send_hdr(&h);
    mod_tri(PVR_CMD_VERTEX_EOL, ax, ay, z1, bx, by, z1, cx, cy, z1);
}

/* The flat two-triangle "volume" used by the KOS example. */
static void mod_square(pvr_list_t list, int mode, float x, float y, float s, float z) {
    pvr_mod_hdr_t h;
    pvr_mod_compile(&h, list, PVR_MODIFIER_OTHER_POLY, mod_cull);
    send_hdr(&h);
    mod_tri(PVR_CMD_VERTEX_EOL, x, y + s, z, x, y, z, x + s, y + s, z);
    pvr_mod_compile(&h, list, mode, mod_cull);
    send_hdr(&h);
    mod_tri(PVR_CMD_VERTEX_EOL, x, y, z, x + s, y + s, z, x + s, y, z);
}

static void pcm_quad(float x0, float y0, float x1, float y1, float z, uint32_t c0, uint32_t c1) {
    pvr_vertex_pcm_t v;
    memset(&v, 0, sizeof(v));
    v.argb0 = c0; v.argb1 = c1; v.z = z;
    v.flags = PVR_CMD_VERTEX;     v.x = x0; v.y = y1; pvr_prim(&v, sizeof(v));
    v.flags = PVR_CMD_VERTEX;     v.x = x0; v.y = y0; pvr_prim(&v, sizeof(v));
    v.flags = PVR_CMD_VERTEX;     v.x = x1; v.y = y1; pvr_prim(&v, sizeof(v));
    v.flags = PVR_CMD_VERTEX_EOL; v.x = x1; v.y = y0; pvr_prim(&v, sizeof(v));
}

static void draw_modvol(pvr_list_t list, int mode) {
    /* Backdrop goes in the opaque list; for opaque volumes the modifiable
       polys share that list (a list cannot be reopened once finished). */
    pvr_list_begin(PVR_LIST_OP_POLY);
    if(list == PVR_LIST_TR_POLY) {
        draw_backdrop(0.001f, 40);
        pvr_list_finish();
        pvr_list_begin(list);
    }
    else {
        pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
        send_cxt(&c);
        quad(0, 0, 640, 480, 0.001f, 0, 0, 0, 0, 0xFF202020, 0);
    }
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_col_mod(&c, list);
    c.gen.culling = PVR_CULLING_NONE;
    pvr_poly_mod_compile(&h, &c);
    send_hdr(&h);
    uint32_t a = list == PVR_LIST_TR_POLY ? 0x80000000 : 0xFF000000;
    for(int i = 0; i < 4; i++)
        for(int j = 0; j < 3; j++) {
            float x = 10.0f + i * 157.0f, y = 10.0f + j * 155.0f;
            pcm_quad(x, y, x + 145, y + 145, 0.2f + 0.2f * j + 0.05f * i,
                     a | 0x2060FF, a | 0xFF6020);
        }
    pvr_list_finish();
    pvr_list_begin(list + 1);
    /* thin volumes at different depths relative to the quads */
    mod_square(list + 1, mode, 40, 30, 300, 0.5f);
    mod_prism(list + 1, mode, 300, 120, 320, 0.1f, 0.9f);
    mod_prism(list + 1, mode, 60, 300, 200, 0.35f, 0.45f);
    pvr_list_finish();
}
static void draw_modvol_incl(void) { draw_modvol(PVR_LIST_OP_POLY, PVR_MODIFIER_INCLUDE_LAST_POLY); }
static void draw_modvol_excl(void) { draw_modvol(PVR_LIST_OP_POLY, PVR_MODIFIER_EXCLUDE_LAST_POLY); }
static void draw_modvol_tr(void)   { draw_modvol(PVR_LIST_TR_POLY, PVR_MODIFIER_INCLUDE_LAST_POLY); }

/* Two-volume polygons whose volume 1 blends with what is under it (PHONG2P's floor:
   volume 0 a texture ONE/ZERO, volume 1 a light map ONE/ONE, a screen-wide volume).
   In `list`, a row of quads at z 0.5: volume 0 red ONE/ZERO, volume 1 green with, by
   column, ONE/ZERO, ONE/ONE, ZERO/ONE (only what is under it) and DESTCOLOR/ZERO.
   Behind each column's right half an opaque blue backdrop. The volume (two caps at z
   0.002 and 0.9) covers the top half of the screen: there the quads are inside it. */
static void blend_volume(pvr_list_t mod) {
    pvr_mod_hdr_t h;
    pvr_mod_compile(&h, mod, PVR_MODIFIER_OTHER_POLY, PVR_CULLING_NONE);
    send_hdr(&h);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 240, 0.002f, 0, 0, 0.002f, 640, 240, 0.002f);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 0, 0.002f, 640, 0, 0.002f, 640, 240, 0.002f);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 240, 0.9f, 0, 0, 0.9f, 640, 240, 0.9f);
    pvr_mod_compile(&h, mod, PVR_MODIFIER_INCLUDE_LAST_POLY, PVR_CULLING_NONE);
    send_hdr(&h);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 0, 0.9f, 640, 0, 0.9f, 640, 240, 0.9f);
}

static void blend_quads(pvr_list_t list) {
    static const int modes[4][2] = {
        { PVR_BLEND_ONE, PVR_BLEND_ZERO }, { PVR_BLEND_ONE, PVR_BLEND_ONE },
        { PVR_BLEND_ZERO, PVR_BLEND_ONE }, { PVR_BLEND_DESTCOLOR, PVR_BLEND_ZERO },
    };
    for(int i = 0; i < 4; i++) {
        pvr_poly_cxt_t c;
        pvr_poly_hdr_t h;
        pvr_poly_cxt_col_mod(&c, list);
        c.gen.culling = PVR_CULLING_NONE;
        c.blend.src = PVR_BLEND_ONE;
        c.blend.dst = PVR_BLEND_ZERO;
        c.blend.src2 = modes[i][0];
        c.blend.dst2 = modes[i][1];
        pvr_poly_mod_compile(&h, &c);
        send_hdr(&h);
        float x = 10.0f + i * 157.0f;
        pcm_quad(x, 20, x + 145, 460, 0.5f, 0xFF800000, 0xFF008000);
    }
}

static void draw_blend_backdrop(void) {
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    for(int i = 0; i < 4; i++) {
        float x = 10.0f + i * 157.0f;
        quad(x + 72, 0, x + 157, 480, 0.01f, 0, 0, 0, 0, 0xFF0000C0, 0);
    }
}

static void draw_modvol_blend(pvr_list_t list) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_blend_backdrop();
    if(list == PVR_LIST_OP_POLY)
        blend_quads(list);
    pvr_list_finish();
    if(list != PVR_LIST_OP_POLY) {
        pvr_list_begin(list);
        blend_quads(list);
        pvr_list_finish();
    }
    pvr_list_t mod = list == PVR_LIST_TR_POLY ? PVR_LIST_TR_MOD : PVR_LIST_OP_MOD;
    pvr_list_begin(mod);
    blend_volume(mod);
    pvr_list_finish();
}
static void draw_modvol_blend_op(void) { draw_modvol_blend(PVR_LIST_OP_POLY); }
/* Probe for modvol_blend_op's stale blend source. Behind, an opaque grid of 16x16 px
   cells, each a flat colour naming its cell (RGB565 R = row, G = column, B = 16; exact
   through dither). In front, one opaque two-volume quad from (bx, by) to the screen's
   corner: volume 0 yellow ONE/ZERO, volume 1 ZERO/ONE (the output is the blend's
   destination). A volume covers the whole screen, so every quad pixel is inside: each
   output pixel names the cell the chip read its destination from. */
static float blend_probe_x, blend_probe_y;
static void draw_blend_probe(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    for(int cy = 0; cy < 30; cy++)
        for(int cx = 0; cx < 40; cx++) {
            uint32_t col = 0xFF000000u | (uint32_t)(cy * 8) << 16 | (uint32_t)(cx * 4) << 8 | 0x80u;
            quad(cx * 16, cy * 16, cx * 16 + 16, cy * 16 + 16, 0.01f, 0, 0, 0, 0, col, 0);
        }
    pvr_poly_cxt_t pc;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_col_mod(&pc, PVR_LIST_OP_POLY);
    pc.gen.culling = PVR_CULLING_NONE;
    pc.blend.src = PVR_BLEND_ONE;
    pc.blend.dst = PVR_BLEND_ZERO;
    pc.blend.src2 = PVR_BLEND_ZERO;
    pc.blend.dst2 = PVR_BLEND_ONE;
    pvr_poly_mod_compile(&h, &pc);
    send_hdr(&h);
    pcm_quad(blend_probe_x, blend_probe_y, 640, 480, 0.5f, 0xFFFFFC00, 0xFF00FC00);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_OP_MOD);
    pvr_mod_hdr_t m;
    pvr_mod_compile(&m, PVR_LIST_OP_MOD, PVR_MODIFIER_OTHER_POLY, PVR_CULLING_NONE);
    send_hdr(&m);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 480, 0.002f, 0, 0, 0.002f, 640, 480, 0.002f);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 0, 0.002f, 640, 0, 0.002f, 640, 480, 0.002f);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 480, 0.9f, 0, 0, 0.9f, 640, 480, 0.9f);
    pvr_mod_compile(&m, PVR_LIST_OP_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY, PVR_CULLING_NONE);
    send_hdr(&m);
    mod_tri(PVR_CMD_VERTEX_EOL, 0, 0, 0.9f, 640, 0, 0.9f, 640, 480, 0.9f);
    pvr_list_finish();
}
#define BLEND_PROBE(nm, X, Y) static void draw_##nm(void) { blend_probe_x = X; blend_probe_y = Y; draw_blend_probe(); }
BLEND_PROBE(blend_src_y0, 0, 0)
BLEND_PROBE(blend_src_y20, 0, 20)
BLEND_PROBE(blend_src_y7, 0, 7)
BLEND_PROBE(blend_src_y45, 0, 45)
BLEND_PROBE(blend_src_x13, 13, 0)
BLEND_PROBE(blend_src_x100, 100, 20)

static void draw_modvol_blend_pt(void) { draw_modvol_blend(PVR_LIST_PT_POLY); }
static void draw_modvol_blend_tr(void) { draw_modvol_blend(PVR_LIST_TR_POLY); }

static void setup_modvol_tex(void) {
    T[0] = tex16(64, 64, 1, pat_565_checker);
    T[1] = tex16(64, 64, 1, pat_4444_gradient);
}

static void draw_modvol_tex(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_txr_mod(&c, PVR_LIST_OP_POLY,
                         PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64, T[0], PVR_FILTER_NEAREST,
                         PVR_TXRFMT_ARGB4444 | PVR_TXRFMT_TWIDDLED, 64, 64, T[1], PVR_FILTER_BILINEAR);
    c.gen.culling = PVR_CULLING_NONE;
    pvr_poly_mod_compile(&h, &c);
    send_hdr(&h);
    pvr_vertex_tpcm_t v;
    memset(&v, 0, sizeof(v));
    static const float P[4][4] = { { 20, 460, 0, 1 }, { 20, 20, 0, 0 }, { 620, 460, 1, 1 }, { 620, 20, 1, 0 } };
    for(int i = 0; i < 4; i++) {
        v.flags = i == 3 ? PVR_CMD_VERTEX_EOL : PVR_CMD_VERTEX;
        v.x = P[i][0]; v.y = P[i][1]; v.z = 0.5f;
        v.u0 = P[i][2] * 3; v.v0 = P[i][3] * 3; v.argb0 = 0xFFFFFFFF; v.oargb0 = 0;
        v.u1 = P[i][2];     v.v1 = P[i][3];     v.argb1 = 0xFFFFC080; v.oargb1 = 0;
        pvr_prim(&v, sizeof(v));
    }
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_OP_MOD);
    mod_square(PVR_LIST_OP_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY, 60, 60, 220, 0.8f);
    mod_prism(PVR_LIST_OP_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY, 300, 100, 300, 0.2f, 0.9f);
    pvr_list_finish();
}

static void setup_shadow(void) {
    pvr_set_shadow_scale(true, 0.4f);
    T[0] = tex16(64, 64, 1, pat_565_checker);
}

static void draw_shadow(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64,
                              T[0], PVR_FILTER_NEAREST);
    c.fmt.modifier = PVR_MODIFIER_ENABLE;
    c.gen.modifier_mode = PVR_MODIFIER_CHEAP_SHADOW;
    send_cxt(&c);
    quad(10, 10, 630, 470, 0.4f, 0, 0, 4, 3, 0xFFFFFFFF, 0);
    c = cx_col(PVR_LIST_OP_POLY);
    c.fmt.modifier = PVR_MODIFIER_ENABLE;
    c.gen.modifier_mode = PVR_MODIFIER_CHEAP_SHADOW;
    send_cxt(&c);
    tri(100, 400, 320, 60, 540, 400, 0.6f, 0xFFFF0000, 0xFF00FF00, 0xFF0000FF);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    c = cx_col(PVR_LIST_TR_POLY);
    c.fmt.modifier = PVR_MODIFIER_ENABLE;
    c.gen.modifier_mode = PVR_MODIFIER_CHEAP_SHADOW;
    send_cxt(&c);
    quad(380, 250, 620, 460, 0.7f, 0, 0, 0, 0, 0x80FFFF00, 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_OP_MOD);
    mod_prism(PVR_LIST_OP_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY, 150, 150, 360, 0.3f, 0.95f);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_MOD);
    mod_square(PVR_LIST_TR_MOD, PVR_MODIFIER_INCLUDE_LAST_POLY, 350, 230, 200, 0.9f);
    pvr_list_finish();
}

/* ===================================================================== */
/* Fog                                                                   */
/* ===================================================================== */

static void setup_fog_table(void) {
    pvr_fog_table_color(1.0f, 0.6f, 0.7f, 0.9f);
    pvr_fog_table_exp2(0.5f);
    T[0] = tex16(64, 64, 1, pat_565_checker);
}

static void draw_fog_rows(pvr_fog_type_t ft, int list_tr) {
    pvr_list_t l = list_tr ? PVR_LIST_TR_POLY : PVR_LIST_OP_POLY;
    for(int i = 0; i < 16; i++) {
        /* z (1/w) from 1.0 down to ~1e-4 */
        float z = 1.0f / (1.0f + i * i * 4.0f);
        float x = 10.0f + (i % 8) * 78.0f, y = (list_tr ? 250.0f : 10.0f) + (i / 8) * 110.0f;
        pvr_poly_cxt_t c = cx_txr(l, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64, T[0], PVR_FILTER_NEAREST);
        c.gen.fog_type = ft;
        send_cxt(&c);
        quad(x, y, x + 72, y + 100, z, 0, 0, 1, 1, list_tr ? 0x80FFFFFF : 0xFFFFFFFF, 0);
    }
}

static void draw_fog_table(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    draw_fog_rows(PVR_FOG_TABLE, 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    draw_fog_rows(PVR_FOG_TABLE2, 1);
    pvr_list_finish();
}

/* Table fog with a density mantissa other than 1.0 (1 + 90/128, exponent 7) over a
   full-screen plane whose 1/w varies smoothly in x and y: the product density * 1/w
   then depends on 1/w's low mantissa bits, which tells whether the fog unit takes
   1/w at full precision or as the TSP's 16-bit value. A black polygon under white fog
   with a smooth table ramp, on a 32-bit framebuffer: red is the fog value. */
static void setup_fog_density(void) {
    PVR_REG_W(0x0B0, 0x00FFFFFF);              /* FOG_COL_RAM: white */
    PVR_REG_W(0x0B8, ((0x80 | 90) << 8) | 7);  /* FOG_DENSITY: 1.703 * 2^7 */
    for(int i = 0; i < 128; i++) {
        int hi = 2 * i, lo = 2 * i + 2 > 255 ? 255 : 2 * i + 2;
        PVR_REG_W(0x200 + 4 * i, (hi << 8) | lo);
    }
}

static void draw_fog_density(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.fog_type = PVR_FOG_TABLE;
    send_cxt(&c);
    vtx(PVR_CMD_VERTEX, 0.0f, 480.0f, 0.05f, 0, 0, 0xFF000000, 0);
    vtx(PVR_CMD_VERTEX, 0.0f, 0.0f, 0.9f, 0, 0, 0xFF000000, 0);
    vtx(PVR_CMD_VERTEX, 640.0f, 480.0f, 0.02f, 0, 0, 0xFF000000, 0);
    vtx(PVR_CMD_VERTEX_EOL, 640.0f, 0.0f, 0.5f, 0, 0, 0xFF000000, 0);
    pvr_list_finish();
}

static void setup_fog_linear(void) {
    pvr_fog_table_color(1.0f, 0.1f, 0.1f, 0.15f);
    pvr_fog_table_linear(2.0f, 60.0f);
    T[0] = tex16(64, 64, 1, pat_565_checker);
}

static void draw_fog_linear(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64, T[0],
                              PVR_FILTER_BILINEAR);
    c.gen.fog_type = PVR_FOG_TABLE;
    c.txr.mipmap = 0;
    plane(20, 600, &c, 8.0f);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    draw_fog_rows(PVR_FOG_TABLE, 1);
    pvr_list_finish();
}

static void setup_fog_vertex(void) {
    pvr_fog_vertex_color(0.9f, 0.3f, 0.1f);
    T[0] = tex16(64, 64, 1, pat_565_checker);
}

static void draw_fog_vertex(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    for(int i = 0; i < 2; i++) {
        pvr_poly_cxt_t c = i ? cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64,
                                      T[0], PVR_FILTER_NEAREST)
                             : cx_col(PVR_LIST_OP_POLY);
        c.gen.fog_type = PVR_FOG_VERTEX;
        c.gen.specular = true;
        send_cxt(&c);
        float x = 10.0f + i * 315.0f;
        /* fog factor comes from the offset colour's alpha */
        vtx(PVR_CMD_VERTEX, x, 470, 0.5f, 0, 1, 0xFFFFFFFF, 0x00000000);
        vtx(PVR_CMD_VERTEX, x, 10, 0.5f, 0, 0, 0xFF808080, 0xFF000000);
        vtx(PVR_CMD_VERTEX, x + 305, 470, 0.5f, 1, 1, 0xFFFFFFFF, 0x80202020);
        vtx(PVR_CMD_VERTEX_EOL, x + 305, 10, 0.5f, 1, 0, 0xFF40FF40, 0x40000000);
    }
    pvr_list_finish();
}

/* ===================================================================== */
/* Framebuffer / output configuration                                    */
/* ===================================================================== */

static void draw_reference_wrap(void) { draw_reference(); }

/* ---- object pointer block overflow ----------------------------------- */

/* 8-word OPBs (7 entries and the link) and room for one more block per tile, so
   TA_OL_LIMIT is reached part way through a list: quads 0-6 cover the screen and
   fill every tile's first block; quads 7-13 cover the left half and fill the 150
   extra blocks its tiles take; quad 14 covers the screen and finds 150 blocks for
   300 tiles; quads 15-19 cover the screen. Each quad is nearer than the last and
   has its own colour, so a tile shows the last of its entries the TA kept. The
   TA's error events (ISTERR bits 0-5) are counted per frame. */
static const pvr_init_params_t P_OPB_OVERFLOW = {
    { PVR_BINSIZE_8, PVR_BINSIZE_0, PVR_BINSIZE_0, PVR_BINSIZE_0, PVR_BINSIZE_0 },
    512 * 1024, 0, 0, 0, 1, 0
};

static volatile unsigned opb_err[6];
/* opb_overflow_slow: half a millisecond after each quad from 14 on, time for each
   failure's interrupt to be taken and acknowledged before the next. */
static int opb_slow;
static uint32_t ta_progress[2][2];

static void opb_error(uint32_t code, void *data) {
    (void)data;
    opb_err[code & 7]++;
}

static void setup_opb_overflow(void) {
    opb_slow = 0;
    for(int b = 0; b < 6; b++) {
        opb_err[b] = 0;
        asic_evt_set_handler(0x0200 | b, opb_error, NULL);
        asic_evt_enable(0x0200 | b, ASIC_IRQ_DEFAULT);
    }
}

static void draw_opb_overflow(void) {
    printf("HIL: isterr_events %u %u %u %u %u %u\n", opb_err[0], opb_err[1], opb_err[2],
           opb_err[3], opb_err[4], opb_err[5]);
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    for(int i = 0; i < 20; i++) {
        float x1 = (i >= 7 && i <= 13) ? 320.0f : 640.0f;
        uint32_t col = 0xFF000000 | (uint32_t)(i * 12 + 8) << 16 | (uint32_t)(255 - i * 12) << 8 |
                       (uint32_t)((i * 97) & 0xFF);
        quad(0.0f, 0.0f, x1, 480.0f, 1.0f + i, 0, 0, 0, 0, col, 0);
        if(opb_slow && i >= 14)
            timer_spin_delay_us(500);
        /* The TA's progress before and after it runs out (KallistiOS starts the next
           list as soon as this one ends, so read it before the End Of List). */
        if(i == 13 || i == 19) {
            timer_spin_delay_us(500);
            ta_progress[i == 19][0] = PVR_GET(PVR_TA_OPB_POS);
            ta_progress[i == 19][1] = PVR_GET(PVR_TA_VERTBUF_POS);
        }
    }
    pvr_list_finish();
    printf("HIL: ta_progress quad13 next_opb=%08lx isp_current=%08lx quad19 next_opb=%08lx isp_current=%08lx\n",
           (unsigned long)ta_progress[0][0], (unsigned long)ta_progress[0][1],
           (unsigned long)ta_progress[1][0], (unsigned long)ta_progress[1][1]);
}

static void setup_opb_overflow_slow(void) {
    setup_opb_overflow();
    opb_slow = 1;
}

static void draw_user_clip(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad4(0, 0, 640, 480, 0.01f, 0xFF202020, 0xFF202060, 0xFF206020, 0xFF602020);
    /* user tile clip: tiles 3..12 x 2..9 */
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

static pvr_ptr_t rtt_tex;
static void setup_rtt(void) {
    setup_reference();
    rtt_tex = pvr_mem_malloc(1024 * 512 * 2);
}

/* ===================================================================== */

/* ===================================================================== */
/* Write-back and render settings KOS leaves at one value                */
/* ===================================================================== */

/* ---- Y scaler ------------------------------------------------------------
   SCALER_CTL's vertical scale factor (6.10, the picture is scaled by 1/factor),
   Y_COEFF's three-line filter (used when scaling down), and the interlace / field
   select bits (flicker-free type B: only one field's lines are written). The
   picture is one flat quad per line, so every line has its own colour:
     x   0-159: the line number (R = y & 255, G = (y >> 8) << 7, B = 0x40)
     x 160-319: alternate lines black and white
     x 320-479: a random colour per line
     x 480-639: one white line in eight, the rest black (the filter's taps)
   into an undithered 32-bit framebuffer. */
static uint32_t yscale_ctl, yscale_coeff;

static void draw_yscale(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    rng_seed(0x5953434C);
    for(int y = 0; y < 480; y++) {
        float y0 = (float)y, y1 = (float)(y + 1);
        quad(0, y0, 160, y1, 0.5f, 0, 0, 0, 0, 0xFF000040 | (uint32_t)(y & 255) << 16 | (uint32_t)(y >> 8) << 15, 0);
        quad(160, y0, 320, y1, 0.5f, 0, 0, 0, 0, (y & 1) ? 0xFFFFFFFF : 0xFF000000, 0);
        quad(320, y0, 480, y1, 0.5f, 0, 0, 0, 0, 0xFF000000 | (rng() & 0xFFFFFF), 0);
        quad(480, y0, 640, y1, 0.5f, 0, 0, 0, 0, (y & 7) ? 0xFF000000 : 0xFFFFFFFF, 0);
    }
    pvr_list_finish();
}

static void yscale_apply(void) {
    PVR_REG_W(0x118, yscale_coeff);
    PVR_REG_W(0x0F4, yscale_ctl);
}
#define YSCALE_SETUP(name, ctl, coeff) \
    static void setup_##name(void) { yscale_ctl = (ctl); yscale_coeff = (coeff); yscale_apply(); }
YSCALE_SETUP(yscale_401, 0x0401, 0x8040)            /* KOS's flicker filter (interlaced TV) */
YSCALE_SETUP(yscale_401_c, 0x0401, 0xA030)          /* other weights, summing to 0x100 */
YSCALE_SETUP(yscale_401_hi, 0x0401, 0xFFFF)         /* weights summing past 1 */
YSCALE_SETUP(yscale_400_c, 0x0400, 0x8040)          /* scale 1: the manual says no filter */
YSCALE_SETUP(yscale_800, 0x0800, 0x8040)            /* half height */
YSCALE_SETUP(yscale_555, 0x0555, 0x8040)            /* x0.75 */
YSCALE_SETUP(yscale_300, 0x0300, 0x8040)            /* x1.33: scaled up, cut at FB_Y_CLIP */
YSCALE_SETUP(yscale_field1, 0x20800, 0x8040)        /* type B, field 1 */
YSCALE_SETUP(yscale_field2, 0x60800, 0x8040)        /* type B, field 2 */

/* ---- framebuffer write packing -----------------------------------------
   FB_W_CTRL's pack modes, dither, K value and alpha threshold. Translucent with
   ONE/ZERO blending so the source alpha reaches the tile buffer:
     rows 0-239: 256 stripes 2 px wide (x 0-511), alpha = i, colour (i, 255-i, 37i);
                 x 512-639 a grey ramp down the screen at alpha 0x80
     rows 240-479: a gouraud quad, alpha 0..255 across, colours at the corners. */
static uint32_t fbw_ctrl;

static void setup_fbw(void) { PVR_REG_W(0x048, fbw_ctrl); }

static void draw_fbw(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad4(0, 0, 640, 480, 0.01f, 0xFF204060, 0xFF204060, 0xFF204060, 0xFF204060);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    c = cx_col(PVR_LIST_TR_POLY);
    c.blend.src = PVR_BLEND_ONE;
    c.blend.dst = PVR_BLEND_ZERO;
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    for(uint32_t i = 0; i < 256; i++)
        quad((float)(2 * i), 0, (float)(2 * i + 2), 240, 0.5f, 0, 0, 0, 0,
             i << 24 | i << 16 | (255 - i) << 8 | ((i * 37) & 255), 0);
    c.gen.shading = PVR_SHADE_GOURAUD;
    send_cxt(&c);
    quad4(512, 0, 640, 240, 0.5f, 0x80000000, 0x80000000, 0x80FFFFFF, 0x80FFFFFF);
    quad4(0, 240, 640, 480, 0.5f, 0x00FF0000, 0xFF00FF00, 0x000000FF, 0xFFFFFFFF);
    pvr_list_finish();
}
#define FBW_SETUP(name, ctrl) \
    static void setup_##name(void) { fbw_ctrl = (ctrl); setup_fbw(); }
/* fb_alpha_threshold is bits 23:16, fb_kval 15:8. */
FBW_SETUP(fbw_565_nodither, 0x00000001)
FBW_SETUP(fbw_0555_k, 0x00008008)                   /* KRGB0555, K bit from kval bit 7 */
FBW_SETUP(fbw_1555_t0, 0x00008003)                  /* ARGB1555, threshold 0 (kval 0x80) */
FBW_SETUP(fbw_1555_a80, 0x00800003)                 /* ARGB1555, alpha threshold 0x80 */
FBW_SETUP(fbw_1555_a3f, 0x003F000B)                 /* threshold 0x3F, dithered */
FBW_SETUP(fbw_4444, 0x00000002)
FBW_SETUP(fbw_4444_dither, 0x0000000A)
FBW_SETUP(fbw_8888, 0x00000006)
FBW_SETUP(fbw_0888_k, 0x00005A05)                   /* KRGB0888, K = 0x5A */
FBW_SETUP(fbw_888_dither, 0x0000000C)               /* packed 24-bit with the dither bit */

/* ---- HALF_OFFSET ---------------------------------------------------------
   KOS sets 7: bit 0 the FPU's pixel half offset, bit 1 the TSP's, bit 2 the
   texel sample position. uv_grid's texel boundaries sit on pixel centres, so
   half a pixel either way shows; subpixel shows the rasteriser's. */
static uint32_t half_offset;
#define HO_SETUP(name, v, base) \
    static void setup_##name(void) { base(); half_offset = (v); PVR_REG_W(0x080, half_offset); }
HO_SETUP(ho_grid_0, 0, setup_uv_probe)
HO_SETUP(ho_grid_6, 6, setup_uv_probe)
HO_SETUP(ho_grid_5, 5, setup_uv_probe)
HO_SETUP(ho_grid_3, 3, setup_uv_probe)
HO_SETUP(ho_sub_6, 6, no_setup)
HO_SETUP(ho_filter_0, 0, setup_tex_filter)

/* ---- D-calc and super-sampling ---------------------------------------------
   ISP/TSP word bit 20 (Dcalc Ctrl: D from the first vertex's terms) and TSP word
   bit 12 (super-sample texture), which KOS has no field for. */
static void setup_dcalc(void) { setup_mip_probe(); hdr_or_mode1 = 1u << 20; }
static void setup_ss_mip(void) { setup_mip_probe(); hdr_or_mode2 = 1u << 12; }
static void setup_ss_grid(void) { setup_uv_probe(); hdr_or_mode2 = 1u << 12; }
static void setup_ss_filter(void) { setup_tex_filter(); hdr_or_mode2 = 1u << 12; }

/* ---- region array control bits -------------------------------------------
   The type-2 region array's per-tile Z Clear (bit 30: 1 keeps the depth), Pre
   Sort (29) and Flush Accumulate (28: 1 does not write the tile out), and
   multipass (several entries for one tile). Set after KOS's frames, in the array
   the capture's re-render reads (REGION_BASE). */
#define RA_WORDS 6
static volatile uint32_t *ra_base(void) {
    return (volatile uint32_t *)(0xA5000000u + (PVR_REG_R(0x02C) & 0x7FFFFCu));
}
static int ra_count(void) {
    volatile uint32_t *ra = ra_base();
    int n = 0;
    while(!(ra[n * RA_WORDS] & 0x80000000u) && n < 4096)
        n++;
    return n + 1;
}
static void ra_checker(uint32_t bit) {
    volatile uint32_t *ra = ra_base();
    int n = ra_count();
    /* Not the last entry: with Flush Accumulate set there, the render never ends (no
       render-done interrupt; region_noflush_last). */
    for(int i = 0; i < n - 1; i++) {
        uint32_t ctl = ra[i * RA_WORDS];
        uint32_t tx = (ctl >> 2) & 63, ty = (ctl >> 8) & 63;
        if((tx ^ ty) & 1)
            ra[i * RA_WORDS] = ctl | bit;
    }
}
static void post_noflush(void) { ra_checker(1u << 28); }
static void post_nozclear(void) { ra_checker(1u << 30); }
static void post_presort(void) { ra_checker(1u << 29); }
/* Flush Accumulate on the last entry only: does the render end? The capture waits for
   render-done (TSP) and reports a timeout if it does not. */
static void post_noflush_last(void) {
    volatile uint32_t *ra = ra_base();
    ra[(ra_count() - 1) * RA_WORDS] |= 1u << 28;
}

/* Tiles in rows 0-4 are drawn twice: first the opaque and punch-through lists,
   not written out; then the translucent lists, the depth kept in columns 0-9 and
   cleared in 10-19. Rows 5-9 are drawn once as KOS set them; rows 10-14 not at
   all (the capture zeroes the framebuffer first). */
static uint32_t ra_copy[301 * RA_WORDS];
static void post_multipass(void) {
    volatile uint32_t *ra = ra_base();
    int n = ra_count();
    /* KOS's array starts with an init entry (tile 0,0, not written out, no lists),
       kept as it is; the 300 tiles follow. */
    if(n != 301) {
        printf("HIL: error: multipass: %d regions\n", n);
        return;
    }
    for(int i = 0; i < n * RA_WORDS; i++)
        ra_copy[i] = ra[i];
    int o = 1;
    for(int pass = 0; pass < 2; pass++)
        for(int i = 1; i < n; i++) {
            const uint32_t *e = &ra_copy[i * RA_WORDS];
            uint32_t ctl = e[0] & ~0xF0000000u;
            uint32_t tx = (ctl >> 2) & 63, ty = (ctl >> 8) & 63;
            if(pass == 0 && ty < 5) {
                uint32_t a[RA_WORDS] = { ctl | 1u << 28, e[1], e[2], 0x80000000u, 0x80000000u, e[5] };
                uint32_t b[RA_WORDS] = { ctl | (tx < 10 ? 1u << 30 : 0), 0x80000000u, 0x80000000u, e[3], e[4], 0x80000000u };
                for(int k = 0; k < RA_WORDS; k++) ra[o * RA_WORDS + k] = a[k];
                o++;
                for(int k = 0; k < RA_WORDS; k++) ra[o * RA_WORDS + k] = b[k];
                o++;
            }
            else if(pass == 1 && ty >= 5 && ty < 10) {
                for(int k = 0; k < RA_WORDS; k++) ra[o * RA_WORDS + k] = k ? e[k] : ctl;
                o++;
            }
        }
    ra[(o - 1) * RA_WORDS] |= 0x80000000u;
}

/* Opaque, translucent partly behind an opaque quad, in the top five tile rows
   (and below, for the rows drawn once). */
static void draw_multipass(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad4(0, 0, 640, 480, 0.01f, 0xFF000040, 0xFF400000, 0xFF004000, 0xFF404040);
    tri(20, 300, 120, 10, 220, 300, 0.5f, 0xFFFF0000, 0xFF00FF00, 0xFF0000FF);
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64,
               T[0], PVR_FILTER_BILINEAR);
    send_cxt(&c);
    quad(260, 30, 620, 140, 0.6f, 0.0f, 0.0f, 3.0f, 1.0f, 0xFFFFFFFF, 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    c = cx_col(PVR_LIST_TR_POLY);
    send_cxt(&c);
    quad4(60, 20, 580, 300, 0.4f, 0x80FFFFFF, 0x40FF0000, 0xC000FF00, 0x200000FF);
    quad4(300, 100, 640, 160, 0.8f, 0x60FFFF00, 0x60FFFF00, 0x60FF00FF, 0x60FF00FF);
    pvr_list_finish();
}
static void setup_multipass(void) { T[0] = tex16(64, 64, 1, pat_565_checker); }

/* ===================================================================== */

/* ===================================================================== */
/* Culling                                                               */
/* ===================================================================== */

/* cull_sweep: thin triangles 100 px wide and h rows tall (cross product 100h, area 50h)
   in six columns: culling small, negative and positive, each winding, with
   FPU_CULL_VAL (cull_val) 200, so "cross product below the value" culls h < 2 and "area
   below it" h < 4; rows 2^-14 either side of both boundaries tell < from <=. */
static uint32_t cull_val;

static void setup_cull_val(void) { PVR_REG_W(0x078, cull_val); }
#define CULL_SETUP(name, v) static void setup_##name(void) { cull_val = (v); setup_cull_val(); }
CULL_SETUP(cull_sweep, 0x43480000)        /* 200.0 */
CULL_SETUP(cull_val_neg, 0xC3480000)      /* -200.0 */
CULL_SETUP(cull_val_0, 0x00000000)
CULL_SETUP(cull_val_inf, 0x7F800000)
CULL_SETUP(cull_val_nan, 0x7FC00000)

static void draw_cull_sweep(void) {
    static const float hs[] = {
        1.0f, 1.25f, 1.5f, 1.75f, 2.0f - 1.0f / 16384, 2.0f, 2.0f + 1.0f / 16384, 2.25f, 2.5f, 2.75f, 3.0f,
        3.25f, 3.5f, 3.75f, 4.0f - 1.0f / 16384, 4.0f, 4.0f + 1.0f / 16384, 4.25f, 4.5f, 4.75f, 5.0f,
        5.25f, 5.5f, 5.75f, 6.0f,
    };
    static const uint32_t cols[6] = { 0xFFFF4040, 0xFF40FF40, 0xFF4040FF, 0xFFFFFF40, 0xFFFF40FF, 0xFF40FFFF };
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    for(int col = 0; col < 6; col++) {
        c.gen.culling = (pvr_cull_mode_t)(1 + col / 2);
        send_cxt(&c);
        float x = 6.0f + col * 105.0f;
        for(unsigned r = 0; r < sizeof hs / sizeof hs[0]; r++) {
            float y = 10.0f + r * 18.0f, h = hs[r];
            if(col & 1)
                tri(x, y, x + 50.0f, y + h, x + 100.0f, y, 0.5f, 0, 0, cols[col]);
            else
                tri(x, y, x + 100.0f, y, x + 50.0f, y + h, 0.5f, 0, 0, cols[col]);
        }
    }
    pvr_list_finish();
}

/* cull_modvol_*: modvol_include with its volumes' triangles culled (negative or
   positive): which survive decides what is inside. */
static void setup_cull_modvol_2(void) { mod_cull = PVR_CULLING_CCW; }
static void setup_cull_modvol_3(void) { mod_cull = PVR_CULLING_CW; }

/* cull_sprites: under each culling mode (columns), a sprite in either corner order and
   a strip folded so that its triangles wind both ways. */
static void cull_sprite(float ax, float ay, float bx, float by, float cx, float cy, float dx, float dy) {
    pvr_sprite_col_t s;
    memset(&s, 0, sizeof(s));
    s.flags = PVR_CMD_VERTEX_EOL;
    s.ax = ax; s.ay = ay; s.az = 0.5f;
    s.bx = bx; s.by = by; s.bz = 0.5f;
    s.cx = cx; s.cy = cy; s.cz = 0.5f;
    s.dx = dx; s.dy = dy;
    pvr_prim(&s, sizeof(s));
}

static void draw_cull_sprites(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    for(int m = 0; m < 4; m++) {
        float x = 10.0f + m * 158.0f;
        pvr_sprite_cxt_t sc;
        pvr_sprite_hdr_t sh;
        pvr_sprite_cxt_col(&sc, PVR_LIST_OP_POLY);
        sc.gen.culling = (pvr_cull_mode_t)m;
        pvr_sprite_compile(&sh, &sc);
        sh.argb = 0xFFFF8000;
        sh.oargb = 0;
        send_hdr(&sh);
        cull_sprite(x, 130, x, 10, x + 140, 10, x + 140, 130);
        sh.argb = 0xFF0080FF;
        send_hdr(&sh);
        cull_sprite(x + 140, 270, x + 140, 150, x, 150, x, 270);
        pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
        c.gen.culling = (pvr_cull_mode_t)m;
        send_cxt(&c);
        float y = 300.0f, w = 140.0f, h = 160.0f;
        vtx(PVR_CMD_VERTEX, x, y + h, 0.5f, 0, 0, 0xFFFF0000, 0);
        vtx(PVR_CMD_VERTEX, x, y, 0.5f, 0, 0, 0xFF00FF00, 0);
        vtx(PVR_CMD_VERTEX, x + w, y + h, 0.5f, 0, 0, 0xFF0000FF, 0);
        vtx(PVR_CMD_VERTEX_EOL, x + w * 0.25f, y + h * 0.5f, 0.5f, 0, 0, 0xFFFFFFFF, 0);
    }
    pvr_list_finish();
}

/* cull_many, cull_many_big: what a culled triangle costs (render time): 3000 small
   or 200 large random triangles, every one of them culled, over the background. */
static void draw_cull_many_n(int n, float lo, float hi) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.culling = PVR_CULLING_CW;
    send_cxt(&c);
    rng_seed(0x43554C4C);
    for(int i = 0; i < n; i++) {
        float x = frand(0, 600), y = frand(0, 440), s = frand(lo, hi);
        float x1 = x + s, y1 = y + frand(0, s), x2 = x + frand(0, s), y2 = y + s;
        /* both windings: sorted so that every one is culled by one of the two modes */
        float cr = (x1 - x) * (y2 - y) - (x2 - x) * (y1 - y);
        if(cr > 0)
            tri(x, y, x1, y1, x2, y2, frand(0.1f, 0.9f), 0xFFFFFFFF, 0xFF808080, 0xFF404040);
        else
            tri(x, y, x2, y2, x1, y1, frand(0.1f, 0.9f), 0xFFFFFFFF, 0xFF808080, 0xFF404040);
    }
    pvr_list_finish();
}
static void draw_cull_many(void) { draw_cull_many_n(3000, 4, 40); }
static void draw_cull_many_big(void) { draw_cull_many_n(200, 100, 300); }

/* ===================================================================== */

/* ===================================================================== */
/* Render-time sweeps (one cost at a time)                               */
/* ===================================================================== */

/* thin_h*: the screen covered with opaque flat quads 160 px wide and h rows tall (a
   colour each), so the triangles' heights vary alone (yscale_*: h = 1). */
static int sweep_n;
static void draw_thin(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    rng_seed(0x5448494E);
    for(int y = 0; y < 480; y += sweep_n)
        for(int x = 0; x < 640; x += 160)
            quad((float)x, (float)y, (float)(x + 160), (float)(y + sweep_n), 0.5f, 0, 0, 0, 0, 0xFF000000 | (rng() & 0xFFFFFF), 0);
    pvr_list_finish();
}
#define SWEEP_SETUP(name, n) static void setup_##name(void) { sweep_n = (n); }
SWEEP_SETUP(thin_h1, 1) SWEEP_SETUP(thin_h2, 2) SWEEP_SETUP(thin_h3, 3) SWEEP_SETUP(thin_h4, 4)
SWEEP_SETUP(thin_h6, 6) SWEEP_SETUP(thin_h8, 8) SWEEP_SETUP(thin_h16, 16)

/* trstripe_w*: full-height translucent flat stripes w px wide across the screen, ONE/ZERO
   (fbw_*: 2 px), over an opaque backdrop. */
static void draw_trstripe(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad(0, 0, 640, 480, 0.01f, 0, 0, 0, 0, 0xFF204060, 0);
    pvr_list_finish();
    pvr_list_begin(PVR_LIST_TR_POLY);
    c = cx_col(PVR_LIST_TR_POLY);
    c.blend.src = PVR_BLEND_ONE;
    c.blend.dst = PVR_BLEND_ZERO;
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    rng_seed(0x53545250);
    for(int x = 0; x < 640; x += sweep_n)
        quad((float)x, 0, (float)(x + sweep_n), 480, 0.5f, 0, 0, 0, 0, rng() | 0x80000000, 0);
    pvr_list_finish();
}
SWEEP_SETUP(trstripe_w1, 1) SWEEP_SETUP(trstripe_w2, 2) SWEEP_SETUP(trstripe_w4, 4)
SWEEP_SETUP(trstripe_w8, 8) SWEEP_SETUP(trstripe_w16, 16) SWEEP_SETUP(trstripe_w32, 32)

/* hidden_n*: in each 64x64 cell a near opaque triangle, then n copies of it behind
   (depth GREATER: each fails), so the hidden work grows alone (z_flat: 64 deep). */
static void draw_hidden(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    for(int cy = 0; cy < 7; cy++)
        for(int cx = 0; cx < 10; cx++) {
            float x = cx * 64.0f + 2, y = cy * 64.0f + 20;
            tri(x, y + 60, x + 30, y, x + 60, y + 60, 0.9f, 0, 0, 0xFFE0A040);
            for(int i = 0; i < sweep_n; i++)
                tri(x, y + 60, x + 30, y, x + 60, y + 60, 0.5f - i * 0.001f, 0, 0, 0xFF4040E0);
        }
    pvr_list_finish();
}
SWEEP_SETUP(hidden_n1, 1) SWEEP_SETUP(hidden_n4, 4) SWEEP_SETUP(hidden_n16, 16) SWEEP_SETUP(hidden_n64, 64)

/* ===================================================================== */

static const scene_t scenes[] = {
    /* geometry / ISP */
    { "shading", "Gouraud vs flat shading, strips, extreme colour ramps", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_shading, 0 },
    { "subpixel", "1/16 px offsets, tiny tris, fan fill convention, slivers, integer/half-integer edges", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_subpixel, 0 },
    { "tile_edges", "Quads on 32x32 tile boundaries with -0.5..+1 offsets; tris on tile corners", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tile_edges, 0 },
    { "strips", "Long gouraud strips with strip_len 1/2/4/6 and varying z", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_strips, 0 },
    { "depth_compare", "All 8 depth compare modes vs a z=0.5 reference; depth-write off", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_depth_compare, 0 },
    { "culling", "Cull none/small/CCW/CW, both windings, tiny tris around FPU_CULL_VAL=2.0", DM_640x480, PM_RGB565, &P_OP_TR, setup_culling, draw_culling, 0 },
    { "z_extremes", "Equal/1-ulp/denormal/huge/zero/negative 1/w depths", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_z_extremes, 0 },
    { "guard_band", "Huge and off-screen triangles, exact screen rect", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_guard_band, 0 },
    { "op_many", "3000 random opaque gouraud tris (OPB linking)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_op_many, 0 },
    { "op_many_small_bins", "op_many with 8-entry OPBs and 6 overflow blocks", DM_640x480, PM_RGB565, &P_SMALL_BINS, no_setup, draw_op_many, 0 },
    { "op_many_big_bins", "op_many with 32-entry OPBs", DM_640x480, PM_RGB565, &P_BIG_BINS, no_setup, draw_op_many, 0 },
    { "tile_stress", "400 opaque tris overlapping one tile", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tile_stress, 0 },
    /* textures / TSP */
    { "tex_nontwiddled", "Non-twiddled ARGB1555/RGB565/ARGB4444/YUV422, strided 96px, 128x32; OP and TR", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_nontwiddled, draw_tex_nontwiddled, 0 },
    { "tex_twiddled", "Twiddled ARGB1555/RGB565/ARGB4444 and non-square twiddled sizes 8..1024", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_twiddled, draw_tex_twiddled, 0 },
    { "tex_vq", "VQ RGB565 64x64, 128x32, 256x256 bilinear perspective; VQ ARGB4444 in TR", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_vq, draw_tex_vq, 0 },
    { "pal_argb8888", "4bpp/8bpp paletted, ARGB8888 palette, several banks, OP+TR, bilinear", DM_640x480, PM_RGB565, &P_OP_TR, setup_pal_argb8888, draw_pal_wrap, 0 },
    { "pal_argb1555", "Paletted with ARGB1555 palette", DM_640x480, PM_RGB565, &P_OP_TR, setup_pal_argb1555, draw_pal_wrap, 0 },
    { "pal_rgb565", "Paletted with RGB565 palette", DM_640x480, PM_RGB565, &P_OP_TR, setup_pal_rgb565, draw_pal_wrap, 0 },
    { "pal_argb4444", "Paletted with ARGB4444 palette", DM_640x480, PM_RGB565, &P_OP_TR, setup_pal_argb4444, draw_pal_wrap, 0 },
    { "tex_filter", "Bilinear magnify/minify/wrap seams/rotated; ARGB4444 alpha filtering", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_filter, draw_tex_filter, 0 },
    { "tex_uv_modes", "UV clamp x flip combinations with UVs outside 0..1", DM_640x480, PM_RGB565, &P_OP_TR, setup_uv_modes, draw_uv_modes, 0 },
    { "tex_mipmap", "Perspective planes: no mip, point/bilinear/trilinear-A mips, mip bias 0.25/2/3.75", DM_640x480, PM_RGB565, &P_OP_TR, setup_mipmap, draw_mipmap, 0 },
    { "mip_affine", "96 affine cells: random UV Jacobian x constant z in {0.25,0.5,1,2}; mip level per cell", DM_640x480, PM_RGB565, &P_OP_TR, setup_mip_probe, draw_mip_affine, 0 },
    { "mip_persp", "24 cells: random UV Jacobian x random per-vertex z; mip level per pixel", DM_640x480, PM_RGB565, &P_OP_TR, setup_mip_probe, draw_mip_persp, 0 },
    { "bump_probe", "Bump texel S x R sweep, raw K1/K2/K3/Q per panel; RGB (OP replace) and alpha (TR zero/invsrcalpha over white)", DM_640x480, PM_RGB565, &P_OP_TR, setup_bump_probe, draw_bump_probe, 0 },
    { "bump_tables", "Full 256-step bump S and R sweeps, six K1/K2/K3/Q sets, intensity read through alpha", DM_640x480, PM_RGB565, &P_OP_TR, setup_bump_tables, draw_bump_tables, 0 },
    { "bump_trig", "Bump datapath: 256-step S and R sweeps (4 R, 12 S values), 14 K1/K2/K3/Q sets, intensity through alpha into a 32-bit FB", DM_640x480, PM_RGB0888, &P_OP_TR, setup_bump_trig, draw_bump_trig, 0 },
    { "uv_probe", "Coordinate-coded 256x256 texture, 48 random affine/perspective tris, point sampled into an undithered 32-bit FB", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_probe, draw_uv_probe, 0 },
    { "uv_bilinear", "uv_probe triangles, bilinear over a column/row parity texture: per-pixel 5-bit UV fractions", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_bilinear, draw_uv_bilinear, 0 },
    { "uv_grid", "Designed UV probe: dyadic affine UVs with texel boundaries on pixel centres, point sampled, 32-bit FB", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_probe, draw_uv_grid, 0 },
    { "uv_ladder", "UV setup ladder: right triangles adding one rounding source per row (exact 1/area, odd legs, z values, 1/16 vertices)", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_probe, draw_uv_ladder, 0 },
    { "uv_ruler", "UV ruler: slopes of whole texels +-2^-12 per pixel, so the texel flip position measures the coordinate error", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_probe, draw_uv_ruler, 0 },
    { "uv_persp", "UV perspective ruler: z varying per vertex (ratio 1.25-8, scale 1-2^-9), coordinates a texel boundary plus a small ramp", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_probe, draw_uv_persp, 0 },
    { "uv_wrap", "UV ruler over 12 texture sizes (8x8-1024x64) with large/negative repeats added to u and v", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_wrap, draw_uv_wrap, 0 },
    { "uv_big", "UV: off-screen strips, screen-wide perspective triangles and 16-bit-UV sprites with texel boundaries on pixel centres", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_probe, draw_uv_big, 0 },
    { "yuv_stage", "YUV422 conversion probe: every U, V pair at Y = 128 and 200, 1:1 into a 32-bit FB", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yuv_stage, draw_yuv_stage, 0 },
    { "env_stage", "Combine probe: 16 texel alphas x 16 texel levels, two base colours, four texture/shading instructions x alpha-use bits; colour and alpha readouts in a 32-bit FB", DM_640x480, PM_RGB0888, &P_OP_TR, setup_env_stage, draw_env_stage, 0 },
    { "mip_stage", "Mip stage probe: level (coded chain), trilinear weights A and B (white chain); 1/w swept at fixed D factor, then 3456 cells sweeping the factor", DM_640x480, PM_RGB0888, &P_OP_TR, setup_mip_stage, draw_mip_stage, 0 },
    { "uv_recip", "UV stage probe: u/w constant 128, 1/w sweeping 1..2 in 60 sub-pixel-shifted strips; the texel is the reciprocal's mantissa", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_stage, draw_uv_recip, 0 },
    { "uv_recip_hi", "UV stage probe: uv_recip over the mantissas it misses (low six bits 60..63) plus three repeats", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_stage, draw_uv_recip_hi, 0 },
    { "uv_prod", "UV stage probe: u/w constant N (random 16-bit mantissa), 1/w sweeping 1..2; the texel is the multiply stage's product", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_stage, draw_uv_prod, 0 },
    { "uv_eval", "UV stage probe: 1/w = 1, u = c + a*x + b*y with 16-bit coefficients in 60 strips (30 negative); the texel is the plane sum's mantissa", DM_640x480, PM_RGB0888, &P_OP_TR, setup_uv_stage, draw_uv_eval, 0 },
    { "z_probe", "ISP depth vs exact background depth 0.75: constant z +-ulps and slow ramps, GREATER/GEQUAL", DM_640x480, PM_RGB0888, &P_OP_TR, setup_z_probe, draw_z_probe, 0 },
    { "z_cmp", "ISP compare probe: an exact depth ruler (2 ulp per pixel) redrawn per tile shifted by k = -30..69 ulp with GREATER/GEQUAL/EQUAL", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_z_cmp, 0 },
    { "z_cmp_low", "z_cmp twelve binades down (base 0.75 * 2^-12)", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_z_cmp_low, 0 },
    { "z_cmp_one", "z_cmp across the exponent boundary at 1.0 (ruler 4 ulp per pixel, even k)", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_z_cmp_one, 0 },
    { "z_slope", "ISP evaluation probe: exact planes with other x and y slopes, and flat ones, against the depth ruler", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_z_slope, 0 },
    { "z_ruler", "ISP setup probe: 192 flat and ramped polygons crossing the exact depth ruler, GEQUAL", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_z_ruler, 0 },
    { "z_ruler_gt", "z_ruler with GREATER", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_z_ruler_gt, 0 },
    { "z_flat", "ISP setup probe: 768 cells of stacked flat triangles 64..-1 ulp above the background depth 0.75; the copy showing is the plane constant's loss in ulp", DM_640x480, PM_RGB0888, &P_Z_BIG, setup_z_flat_a, draw_z_flat, 0 },
    { "z_flat_b", "z_flat at depth 0x3F2AAAA0 (0.6667)", DM_640x480, PM_RGB0888, &P_Z_BIG, setup_z_flat_b, draw_z_flat, 0 },
    { "tri_order", "Trilinear pass A/B with tint, offset, vertex fog and alpha: where the trilinear factor applies", DM_640x480, PM_RGB0888, &P_OP_TR, setup_tri_order, draw_tri_order, 0 },
    { "tex_env", "REPLACE/MODULATE/DECAL/MODULATEALPHA x tex-alpha x vertex-alpha (TR)", DM_640x480, PM_RGB565, &P_OP_TR, setup_tex_env, draw_tex_env_wrap, 0 },
    { "offset_color", "Specular/offset colour with all tex envs, colour clamp off/on (default clamp regs)", DM_640x480, PM_RGB565, &P_OP_TR, setup_offset, draw_offset, 0 },
    { "color_clamp", "offset_color with FOG_CLAMP_MAX/MIN set", DM_640x480, PM_RGB565, &P_OP_TR, setup_clamp_regs, draw_offset, 0 },
    { "bump_map", "BUMP format with packed K1/K2/K3/Q offset colours; PT multiply over colour texture", DM_640x480, PM_RGB565, &P_ALL, setup_bump, draw_bump, 0 },
    { "sprites", "Coloured/textured/parallelogram sprites, 16-bit UVs, TR sprite", DM_640x480, PM_RGB565, &P_OP_TR, setup_sprites, draw_sprites, 0 },
    { "color_formats", "Float colour (incl. out of range), intensity and intensity-prev colour", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_color_formats, 0 },
    /* translucency */
    { "blend_modes", "All 8x8 src/dst blend factors over varying dest alpha", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_blend_modes, 0 },
    { "tr_autosort", "150 overlapping translucent tris, autosort", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_sort_wrap, 0 },
    { "tr_presort", "Same 150 tris with autosort disabled (presort mode)", DM_640x480, PM_RGB565, &P_PRESORT, no_setup, draw_tr_sort_wrap, 0 },
    { "tr_intersect", "Depth-intersecting translucent tris and coplanar translucent pairs", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_intersect, 0 },
    { "tr_layers", "128 stacked translucent layers in one region + 40 full-screen layers", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_layers, 0 },
    { "tr_accum", "Secondary accumulation buffer write (dst_enable) and read (src_enable)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_accum, 0 },
    { "punch_through", "PT list: ARGB1555/4444, PT_ALPHA_REF=0x60, vertex alpha, bilinear", DM_640x480, PM_RGB565, &P_ALL, setup_pt, draw_pt, 0 },
    /* modifier volumes */
    { "modvol_include", "Opaque two-volume polys, inclusion volumes (flat + closed prisms)", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_modvol_incl, 0 },
    { "modvol_exclude", "Opaque two-volume polys, exclusion volumes", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_modvol_excl, 0 },
    { "modvol_translucent", "Translucent two-volume polys with TR modifier volumes", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_modvol_tr, 0 },
    { "modvol_textured", "Two-volume textured polys (different texture/filter/UV inside)", DM_640x480, PM_RGB565, &P_ALL, setup_modvol_tex, draw_modvol_tex, 0 },
    { "blend_src_y0", "modvol_blend_op probe: cell-coded backdrop, two-volume quad from (0,0)", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_blend_src_y0, 0 },
    { "blend_src_y20", "modvol_blend_op probe: cell-coded backdrop, two-volume quad from (0,20)", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_blend_src_y20, 0 },
    { "blend_src_y7", "modvol_blend_op probe: cell-coded backdrop, two-volume quad from (0,7)", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_blend_src_y7, 0 },
    { "blend_src_y45", "modvol_blend_op probe: cell-coded backdrop, two-volume quad from (0,45)", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_blend_src_y45, 0 },
    { "blend_src_x13", "modvol_blend_op probe: cell-coded backdrop, two-volume quad from (13,0)", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_blend_src_x13, 0 },
    { "blend_src_x100", "modvol_blend_op probe: cell-coded backdrop, two-volume quad from (100,20)", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_blend_src_x100, 0 },
    { "modvol_blend_op", "Opaque two-volume polys, volume 1 blending with what is under it", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_modvol_blend_op, 0 },
    { "modvol_blend_pt", "Punch-through two-volume polys, volume 1 blending with what is under it", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_modvol_blend_pt, 0 },
    { "modvol_blend_tr", "Translucent two-volume polys, volume 1 blending with what is under it", DM_640x480, PM_RGB565, &P_ALL, no_setup, draw_modvol_blend_tr, 0 },
    { "cheap_shadow", "Cheap shadow mode, FPU_SHAD_SCALE=0.4, OP and TR volumes", DM_640x480, PM_RGB565, &P_ALL, setup_shadow, draw_shadow, 0 },
    /* fog */
    { "fog_table", "Table fog (exp2) at 16 depths; TABLE2 mode on TR polys", DM_640x480, PM_RGB565, &P_OP_TR, setup_fog_table, draw_fog_table, 0 },
    { "fog_linear", "Linear fog table on a perspective plane and TR polys", DM_640x480, PM_RGB565, &P_OP_TR, setup_fog_linear, draw_fog_linear, 0 },
    { "fog_density", "Table fog, density mantissa 1+90/128, smooth 1/w across the screen, 32-bit FB", DM_640x480, PM_RGB0888, &P_OP_TR, setup_fog_density, draw_fog_density, 0 },
    { "fog_vertex", "Vertex fog from offset alpha, coloured and textured", DM_640x480, PM_RGB565, &P_OP_TR, setup_fog_vertex, draw_fog_vertex, 0 },
    /* framebuffer / output */
    { "fb_rgb555", "Reference scene, RGB555 framebuffer", DM_640x480, PM_RGB555, &P_OP_TR, setup_reference, draw_reference_wrap, 0 },
    { "fb_rgb888", "Reference scene, packed 24-bit framebuffer", DM_640x480, PM_RGB888P, &P_OP_TR, setup_reference, draw_reference_wrap, 0 },
    { "fb_rgb0888", "Reference scene, 32-bit framebuffer", DM_640x480, PM_RGB0888, &P_OP_TR, setup_reference, draw_reference_wrap, 0 },
    { "res_320x240", "Reference scene at 320x240", DM_320x240, PM_RGB565, &P_OP_TR, setup_reference, draw_reference_wrap, 0 },
    { "fsaa", "Reference scene with horizontal FSAA (1280-wide render, scaler)", DM_640x480, PM_RGB565, &P_FSAA, setup_reference, draw_reference_wrap, 0 },
    { "opb_overflow", "Object pointer blocks run past TA_OL_LIMIT part way through a list", DM_640x480, PM_RGB565, &P_OPB_OVERFLOW, setup_opb_overflow, draw_opb_overflow, 0 },
    { "opb_overflow_slow", "opb_overflow with 0.5 ms after each quad from the first that runs out", DM_640x480, PM_RGB565, &P_OPB_OVERFLOW, setup_opb_overflow_slow, draw_opb_overflow, 0 },
    { "user_clip", "User tile clip inside/outside/disabled", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_user_clip, 0 },
    { "rtt", "Reference scene rendered to a 1024x512 texture", DM_640x480, PM_RGB565, &P_OP_TR, setup_rtt, draw_reference_wrap, 1 },
    /* render-time sweeps */
    { "thin_h1", "Render-time sweep: opaque flat quads 160 x 1 rows covering the screen", DM_640x480, PM_RGB565, &P_Z_BIG, setup_thin_h1, draw_thin, 0 },
    { "thin_h2", "Render-time sweep: opaque flat quads 160 x 2 rows covering the screen", DM_640x480, PM_RGB565, &P_Z_BIG, setup_thin_h2, draw_thin, 0 },
    { "thin_h3", "Render-time sweep: opaque flat quads 160 x 3 rows covering the screen", DM_640x480, PM_RGB565, &P_Z_BIG, setup_thin_h3, draw_thin, 0 },
    { "thin_h4", "Render-time sweep: opaque flat quads 160 x 4 rows covering the screen", DM_640x480, PM_RGB565, &P_Z_BIG, setup_thin_h4, draw_thin, 0 },
    { "thin_h6", "Render-time sweep: opaque flat quads 160 x 6 rows covering the screen", DM_640x480, PM_RGB565, &P_Z_BIG, setup_thin_h6, draw_thin, 0 },
    { "thin_h8", "Render-time sweep: opaque flat quads 160 x 8 rows covering the screen", DM_640x480, PM_RGB565, &P_Z_BIG, setup_thin_h8, draw_thin, 0 },
    { "thin_h16", "Render-time sweep: opaque flat quads 160 x 16 rows covering the screen", DM_640x480, PM_RGB565, &P_Z_BIG, setup_thin_h16, draw_thin, 0 },
    { "trstripe_w1", "Render-time sweep: full-height translucent stripes 1 px wide", DM_640x480, PM_RGB565, &P_OP_TR, setup_trstripe_w1, draw_trstripe, 0 },
    { "trstripe_w2", "Render-time sweep: full-height translucent stripes 2 px wide", DM_640x480, PM_RGB565, &P_OP_TR, setup_trstripe_w2, draw_trstripe, 0 },
    { "trstripe_w4", "Render-time sweep: full-height translucent stripes 4 px wide", DM_640x480, PM_RGB565, &P_OP_TR, setup_trstripe_w4, draw_trstripe, 0 },
    { "trstripe_w8", "Render-time sweep: full-height translucent stripes 8 px wide", DM_640x480, PM_RGB565, &P_OP_TR, setup_trstripe_w8, draw_trstripe, 0 },
    { "trstripe_w16", "Render-time sweep: full-height translucent stripes 16 px wide", DM_640x480, PM_RGB565, &P_OP_TR, setup_trstripe_w16, draw_trstripe, 0 },
    { "trstripe_w32", "Render-time sweep: full-height translucent stripes 32 px wide", DM_640x480, PM_RGB565, &P_OP_TR, setup_trstripe_w32, draw_trstripe, 0 },
    { "hidden_n1", "Render-time sweep: 70 cells, a near triangle and 1 copies hidden behind it", DM_640x480, PM_RGB565, &P_Z_BIG, setup_hidden_n1, draw_hidden, 0 },
    { "hidden_n4", "Render-time sweep: 70 cells, a near triangle and 4 copies hidden behind it", DM_640x480, PM_RGB565, &P_Z_BIG, setup_hidden_n4, draw_hidden, 0 },
    { "hidden_n16", "Render-time sweep: 70 cells, a near triangle and 16 copies hidden behind it", DM_640x480, PM_RGB565, &P_Z_BIG, setup_hidden_n16, draw_hidden, 0 },
    { "hidden_n64", "Render-time sweep: 70 cells, a near triangle and 64 copies hidden behind it", DM_640x480, PM_RGB565, &P_Z_BIG, setup_hidden_n64, draw_hidden, 0 },
    /* culling */
    { "cull_sweep", "Culling: 100-px-wide triangles 1-6 rows tall, small/negative/positive x both windings, FPU_CULL_VAL 200", DM_640x480, PM_RGB0888, &P_OP_TR, setup_cull_sweep, draw_cull_sweep, 0 },
    { "cull_val_neg", "cull_sweep with FPU_CULL_VAL -200", DM_640x480, PM_RGB0888, &P_OP_TR, setup_cull_val_neg, draw_cull_sweep, 0 },
    { "cull_val_0", "cull_sweep with FPU_CULL_VAL 0", DM_640x480, PM_RGB0888, &P_OP_TR, setup_cull_val_0, draw_cull_sweep, 0 },
    { "cull_val_inf", "cull_sweep with FPU_CULL_VAL +inf", DM_640x480, PM_RGB0888, &P_OP_TR, setup_cull_val_inf, draw_cull_sweep, 0 },
    { "cull_val_nan", "cull_sweep with FPU_CULL_VAL NaN", DM_640x480, PM_RGB0888, &P_OP_TR, setup_cull_val_nan, draw_cull_sweep, 0 },
    { "cull_modvol_2", "modvol_include with the volumes' triangles culled (negative)", DM_640x480, PM_RGB565, &P_ALL, setup_cull_modvol_2, draw_modvol_incl, 0 },
    { "cull_modvol_3", "modvol_include with the volumes' triangles culled (positive)", DM_640x480, PM_RGB565, &P_ALL, setup_cull_modvol_3, draw_modvol_incl, 0 },
    { "cull_sprites", "Sprites in both corner orders and a strip winding both ways, under each culling mode", DM_640x480, PM_RGB0888, &P_OP_TR, no_setup, draw_cull_sprites, 0 },
    { "cull_many", "3000 small triangles, every one culled (render time)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_cull_many, 0 },
    { "cull_many_big", "200 large triangles, every one culled (render time)", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_cull_many_big, 0 },
    /* write-back: Y scaler */
    { "yscale_401", "Y scaler 0x401 with KOS's Y_COEFF 0x8040 (the TV flicker filter): coded, alternating, random and 1-in-8 lines", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_401, draw_yscale, 0 },
    { "yscale_401_c", "Y scaler 0x401, Y_COEFF 0xA030", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_401_c, draw_yscale, 0 },
    { "yscale_401_hi", "Y scaler 0x401, Y_COEFF 0xFFFF (weights past 1)", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_401_hi, draw_yscale, 0 },
    { "yscale_400_c", "Y scale 1 (0x400) with Y_COEFF 0x8040: filtered or not", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_400_c, draw_yscale, 0 },
    { "yscale_800", "Y scaler 0x800: half height", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_800, draw_yscale, 0 },
    { "yscale_555", "Y scaler 0x555: x0.75", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_555, draw_yscale, 0 },
    { "yscale_300", "Y scaler 0x300: x1.33, scaled up past FB_Y_CLIP", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_300, draw_yscale, 0 },
    { "yscale_field1", "Flicker-free type B: 0x800, interlace, field 1", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_field1, draw_yscale, 0 },
    { "yscale_field2", "Flicker-free type B: 0x800, interlace, field 2", DM_640x480, PM_RGB0888, &P_OP_TR, setup_yscale_field2, draw_yscale, 0 },
    /* write-back: FB_W_CTRL packing */
    { "fbw_565_nodither", "FB_W_CTRL 565 undithered: alpha stripes and colour ramps", DM_640x480, PM_RGB565, &P_OP_TR, setup_fbw_565_nodither, draw_fbw, 0 },
    { "fbw_0555_k", "FB_W_CTRL KRGB0555 dithered, kval 0x80", DM_640x480, PM_RGB565, &P_OP_TR, setup_fbw_0555_k, draw_fbw, 0 },
    { "fbw_1555_t0", "FB_W_CTRL ARGB1555 undithered, alpha threshold 0 (kval 0x80)", DM_640x480, PM_RGB565, &P_OP_TR, setup_fbw_1555_t0, draw_fbw, 0 },
    { "fbw_1555_a80", "FB_W_CTRL ARGB1555 undithered, alpha threshold 0x80", DM_640x480, PM_RGB565, &P_OP_TR, setup_fbw_1555_a80, draw_fbw, 0 },
    { "fbw_1555_a3f", "FB_W_CTRL ARGB1555 dithered, alpha threshold 0x3F", DM_640x480, PM_RGB565, &P_OP_TR, setup_fbw_1555_a3f, draw_fbw, 0 },
    { "fbw_4444", "FB_W_CTRL ARGB4444 undithered", DM_640x480, PM_RGB565, &P_OP_TR, setup_fbw_4444, draw_fbw, 0 },
    { "fbw_4444_dither", "FB_W_CTRL ARGB4444 dithered", DM_640x480, PM_RGB565, &P_OP_TR, setup_fbw_4444_dither, draw_fbw, 0 },
    { "fbw_8888", "FB_W_CTRL ARGB8888", DM_640x480, PM_RGB0888, &P_OP_TR, setup_fbw_8888, draw_fbw, 0 },
    { "fbw_0888_k", "FB_W_CTRL KRGB0888, K 0x5A", DM_640x480, PM_RGB0888, &P_OP_TR, setup_fbw_0888_k, draw_fbw, 0 },
    { "fbw_888_dither", "FB_W_CTRL packed 888 with the dither bit set", DM_640x480, PM_RGB888P, &P_OP_TR, setup_fbw_888_dither, draw_fbw, 0 },
    /* HALF_OFFSET */
    { "ho_grid_0", "uv_grid with HALF_OFFSET 0", DM_640x480, PM_RGB0888, &P_OP_TR, setup_ho_grid_0, draw_uv_grid, 0 },
    { "ho_grid_6", "uv_grid with HALF_OFFSET 6 (FPU pixel offset off)", DM_640x480, PM_RGB0888, &P_OP_TR, setup_ho_grid_6, draw_uv_grid, 0 },
    { "ho_grid_5", "uv_grid with HALF_OFFSET 5 (TSP pixel offset off)", DM_640x480, PM_RGB0888, &P_OP_TR, setup_ho_grid_5, draw_uv_grid, 0 },
    { "ho_grid_3", "uv_grid with HALF_OFFSET 3 (texel sample position off)", DM_640x480, PM_RGB0888, &P_OP_TR, setup_ho_grid_3, draw_uv_grid, 0 },
    { "ho_sub_6", "subpixel with HALF_OFFSET 6 (FPU pixel offset off)", DM_640x480, PM_RGB565, &P_OP_TR, setup_ho_sub_6, draw_subpixel, 0 },
    { "ho_filter_0", "tex_filter with HALF_OFFSET 0", DM_640x480, PM_RGB565, &P_OP_TR, setup_ho_filter_0, draw_tex_filter, 0 },
    /* D-calc, super-sampling */
    { "dcalc_affine", "mip_affine with Dcalc Ctrl set (ISP/TSP word bit 20)", DM_640x480, PM_RGB565, &P_OP_TR, setup_dcalc, draw_mip_affine, 0 },
    { "dcalc_persp", "mip_persp with Dcalc Ctrl set", DM_640x480, PM_RGB565, &P_OP_TR, setup_dcalc, draw_mip_persp, 0 },
    { "ss_affine", "mip_affine with super-sample texture (TSP word bit 12)", DM_640x480, PM_RGB565, &P_OP_TR, setup_ss_mip, draw_mip_affine, 0 },
    { "ss_persp", "mip_persp with super-sample texture", DM_640x480, PM_RGB565, &P_OP_TR, setup_ss_mip, draw_mip_persp, 0 },
    { "ss_grid", "uv_grid point sampled with super-sample texture, 32-bit FB", DM_640x480, PM_RGB0888, &P_OP_TR, setup_ss_grid, draw_uv_grid, 0 },
    { "ss_filter", "tex_filter with super-sample texture", DM_640x480, PM_RGB565, &P_OP_TR, setup_ss_filter, draw_tex_filter, 0 },
    /* region array bits */
    { "region_noflush", "Reference scene, Flush Accumulate set (not written) on checker tiles", DM_640x480, PM_RGB565, &P_OP_TR, setup_reference, draw_reference_wrap, 0, post_noflush },
    { "region_noflush_last", "Reference scene, Flush Accumulate set on the last entry only (on hardware the render never ends?)", DM_640x480, PM_RGB565, &P_OP_TR, setup_reference, draw_reference_wrap, 0, post_noflush_last },
    { "region_nozclear", "Reference scene, Z Clear set (depth kept) on checker tiles", DM_640x480, PM_RGB565, &P_OP_TR, setup_reference, draw_reference_wrap, 0, post_nozclear },
    { "region_presort", "tr_autosort with the region Pre Sort bit on checker tiles", DM_640x480, PM_RGB565, &P_OP_TR, no_setup, draw_tr_sort_wrap, 0, post_presort },
    { "region_multipass", "Two passes per tile in rows 0-4 (opaque unflushed, then translucent with depth kept/cleared), rows 10-14 undrawn", DM_640x480, PM_RGB565, &P_OP_TR, setup_multipass, draw_multipass, 0, post_multipass },
};

/* "@time" in scenes.txt (or "@render", below): run the scenes for the CPU cycles their draws take only, with no
   capture (the dumps are most of a run's time) and nothing printed until the end: the
   figures go to draw_cycles.txt in the output directory, as "HIL: begin" and
   "HIL: draw_cycles" lines. */
static int timing_only;
/* "@render": time each scene's render instead (hil_time_render), 8 runs each, to
   render_cycles.txt. */
static int render_timing;
static char timing_buf[256 * 1024];
static int timing_len;

/* Registers scenes set that pvr_init() does not, and that stay as they are for every
   later scene and program until the console is reset (FPU_CULL_VAL at 2.0 from
   "culling" made a later program cull its sub-pixel triangles): saved before each
   scene and written back after it. Shadow scale, background depth (z clip), fog
   colours, density and clamps, PT_ALPHA_REF, palette format, fog table, palette. */
static int run_scene_inner(const scene_t *s);

static const uint32_t kept_regs[][2] = {
    { 0x074, 1 }, { 0x078, 1 }, { 0x088, 1 }, { 0x0B0, 4 }, { 0x0C0, 1 }, { 0x108, 1 },
    { 0x11C, 1 }, { 0x200, 128 }, { 0x1000, 1024 }, { 0x048, 1 }, { 0x080, 1 }, { 0x0F4, 1 },
    { 0x118, 1 },
};
static uint32_t kept[1 + 1 + 1 + 4 + 1 + 1 + 1 + 128 + 1024 + 4];

static void keep_regs(int restore) {
    unsigned k = 0;
    for(unsigned i = 0; i < sizeof kept_regs / sizeof kept_regs[0]; i++)
        for(uint32_t j = 0; j < kept_regs[i][1]; j++, k++) {
            volatile uint32_t *r = (volatile uint32_t *)(0xA05F8000u + kept_regs[i][0] + 4 * j);
            if(restore)
                *r = kept[k];
            else
                kept[k] = *r;
        }
}

static int run_scene(const scene_t *s) {
    keep_regs(0);
    int r = run_scene_inner(s);
    keep_regs(1);
    return r;
}

static int run_scene_inner(const scene_t *s) {
    if(!timing_only) {
        printf("HIL: begin %s\n", s->name);
        printf("HIL: desc %s %s\n", s->name, s->desc);
    }
    vid_set_mode(s->dm, s->pm);
    if(!timing_only)
        printf("HIL: step vid_set_mode\n");
    if(pvr_init(s->params) < 0) {
        printf("HIL: error: pvr_init failed for %s\n", s->name);
        return -1;
    }
    if(!timing_only)
        printf("HIL: step pvr_init\n");
    hil_ta_set_lists(s->params);
    pvr_set_bg_color(0.1f, 0.2f, 0.3f);
    hdr_or_mode1 = hdr_or_mode2 = 0;
    mod_cull = PVR_CULLING_NONE;
    s->setup();
    if(!timing_only)
        printf("HIL: step setup\n");
    if(s->rtt) {
        for(int i = 0; i < 3; i++) {
            pvr_wait_ready();
            if(pvr_scene_begin_rtt(rtt_tex, 640, 480, 1024) < 0) {
                printf("HIL: error: pvr_scene_begin_rtt failed\n");
                pvr_shutdown();
                return -1;
            }
            s->draw();
            pvr_scene_finish();
        }
        pvr_wait_ready();
        pvr_wait_render_done();
        for(int i = 0; i < 4; i++)
            vid_waitvbl();
    }
    else {
        hil_render_frames(s->draw, 3);
        /* (Before the timed renders as well as the capture's.) */
        if(s->post)
            s->post();
        if(render_timing)
            timing_len = hil_time_render(timing_buf, timing_len, sizeof(timing_buf), s->name, 8);
        else if(timing_only && timing_len < (int)sizeof(timing_buf) - 256) {
            timing_len += snprintf(timing_buf + timing_len, 256, "HIL: begin %s\n", s->name);
            for(int i = 0; i < 3; i++)
                timing_len += snprintf(timing_buf + timing_len, 64, "HIL: draw_cycles %d %u\n", i,
                                       (unsigned)hil_draw_cycles[i]);
        }
    }
    if(s->rtt && s->post)
        s->post();
    int r = timing_only ? 0 : hil_capture_scene(s->name);
    hdr_or_mode1 = hdr_or_mode2 = 0;
    pvr_shutdown();
    return r;
}

/* The host selects scenes by writing <HIL_OUT_DIR>/scenes.txt (one name per
   line; "@list" prints the scene table instead). Without the file every
   scene runs. */
static char sel_buf[4096];

static int load_selection(void) {
    char path[512];
    snprintf(path, sizeof(path), "/pc%s/scenes.txt", HIL_OUT_DIR);
    file_t f = fs_open(path, O_RDONLY);
    if(f < 0)
        return 0;
    ssize_t n = fs_read(f, sel_buf, sizeof(sel_buf) - 1);
    fs_close(f);
    if(n <= 0)
        return 0;
    sel_buf[n] = 0;
    return 1;
}

static int selected(const char *name) {
    size_t len = strlen(name);
    for(const char *p = sel_buf; *p; ) {
        const char *e = p;
        while(*e && *e != '\n' && *e != '\r') e++;
        if((size_t)(e - p) == len && !strncmp(p, name, len))
            return 1;
        p = *e ? e + 1 : e;
    }
    return 0;
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    int n = sizeof(scenes) / sizeof(scenes[0]);
    int have_sel = load_selection();
    if(have_sel && selected("@list")) {
        /* To a file: a long listing on the dcload console stalls it. */
        char path[512];
        snprintf(path, sizeof(path), "/pc%s/scene_names.txt", HIL_OUT_DIR);
        file_t f = fs_open(path, O_WRONLY | O_CREAT | O_TRUNC);
        for(int i = 0; i < n && f >= 0; i++) {
            char line[96];
            int len = snprintf(line, sizeof(line), "%s\n", scenes[i].name);
            fs_write(f, line, len);
        }
        if(f >= 0)
            fs_close(f);
        printf("HIL: listed %d\n", n);
        printf("HIL: done\n");
        return 0;
    }
    int failed = 0, ran = 0;
    render_timing = have_sel && selected("@render");
    timing_only = have_sel && (selected("@time") || render_timing);
    /* With "@time": "@only" keeps it to the scenes named, and "@mode NN" (hex) counts
       another performance-counter event than CPU cycles across the draws. */
    int only = have_sel && selected("@only");
    if(timing_only) {
        hil_quiet = 1;
        dbglog_set_level(DBG_DEAD);
        const char *m = strstr(sel_buf, "@mode ");
        if(m)
            hil_count_mode = (int)strtoul(m + 6, NULL, 16) & 0x3F;
    }
    for(int i = 0; i < n; i++) {
        if(have_sel && (!timing_only || only) && !selected(scenes[i].name))
            continue;
        ran++;
        if(run_scene(&scenes[i]) < 0) {
            printf("HIL: failed %s\n", scenes[i].name);
            failed++;
        }
    }
    vid_set_mode(DM_640x480, PM_RGB565);
    if(timing_only) {
        char path[512];
        snprintf(path, sizeof(path), "/pc%s/%s", HIL_OUT_DIR, render_timing ? "render_cycles.txt" : "draw_cycles.txt");
        file_t f = fs_open(path, O_WRONLY | O_CREAT | O_TRUNC);
        if(f < 0 || fs_write(f, timing_buf, timing_len) != timing_len)
            printf("HIL: error: cannot write %s\n", path);
        if(f >= 0)
            fs_close(f);
    }
    printf("HIL: scenes=%d failed=%d\n", ran, failed);
    printf("HIL: done\n");
    return 0;
}
