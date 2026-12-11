#include "util.h"
#include <stdlib.h>
#include <math.h>
#include <string.h>

static uint32_t rng_state = 1;

void rng_seed(uint32_t s) { rng_state = s ? s : 1; }

uint32_t rng(void) {
    rng_state = rng_state * 1664525u + 1013904223u;
    return rng_state >> 8;
}

float frand(float lo, float hi) {
    return lo + (hi - lo) * (float)(rng() & 0xFFFF) / 65535.0f;
}

pvr_poly_cxt_t cx_col(pvr_list_t list) {
    pvr_poly_cxt_t c;
    pvr_poly_cxt_col(&c, list);
    c.gen.culling = PVR_CULLING_NONE;
    return c;
}

pvr_poly_cxt_t cx_txr(pvr_list_t list, int fmt, int w, int h, pvr_ptr_t tex,
                      pvr_filter_mode_t filter) {
    pvr_poly_cxt_t c;
    pvr_poly_cxt_txr(&c, list, fmt, w, h, tex, filter);
    c.gen.culling = PVR_CULLING_NONE;
    if(list != PVR_LIST_OP_POLY)
        c.txr.alpha = true;
    return c;
}

uint32_t hdr_or_mode1, hdr_or_mode2;

void send_cxt(const pvr_poly_cxt_t *cxt) {
    pvr_poly_hdr_t h;
    pvr_poly_compile(&h, cxt);
    h.mode1 |= hdr_or_mode1;
    h.mode2 |= hdr_or_mode2;
    pvr_prim(&h, sizeof(h));
}

void send_hdr(const pvr_poly_hdr_t *hdr) {
    pvr_prim(hdr, sizeof(*hdr));
}

void vtx(uint32_t flags, float x, float y, float z, float u, float v,
         uint32_t argb, uint32_t oargb) {
    pvr_vertex_t vx;
    memset(&vx, 0, sizeof(vx));
    vx.flags = flags;
    vx.x = x; vx.y = y; vx.z = z;
    vx.u = u; vx.v = v;
    vx.argb = argb;
    vx.oargb = oargb;
    pvr_prim(&vx, sizeof(vx));
}

void triz(float x0, float y0, float z0, float x1, float y1, float z1,
          float x2, float y2, float z2, uint32_t c0, uint32_t c1, uint32_t c2) {
    vtx(PVR_CMD_VERTEX, x0, y0, z0, 0.0f, 0.0f, c0, 0);
    vtx(PVR_CMD_VERTEX, x1, y1, z1, 1.0f, 0.0f, c1, 0);
    vtx(PVR_CMD_VERTEX_EOL, x2, y2, z2, 0.0f, 1.0f, c2, 0);
}

void tri(float x0, float y0, float x1, float y1, float x2, float y2, float z,
         uint32_t c0, uint32_t c1, uint32_t c2) {
    triz(x0, y0, z, x1, y1, z, x2, y2, z, c0, c1, c2);
}

void quad(float x0, float y0, float x1, float y1, float z,
          float u0, float v0, float u1, float v1, uint32_t argb, uint32_t oargb) {
    vtx(PVR_CMD_VERTEX, x0, y1, z, u0, v1, argb, oargb);
    vtx(PVR_CMD_VERTEX, x0, y0, z, u0, v0, argb, oargb);
    vtx(PVR_CMD_VERTEX, x1, y1, z, u1, v1, argb, oargb);
    vtx(PVR_CMD_VERTEX_EOL, x1, y0, z, u1, v0, argb, oargb);
}

void quad4(float x0, float y0, float x1, float y1, float z,
           uint32_t tl, uint32_t tr, uint32_t bl, uint32_t br) {
    vtx(PVR_CMD_VERTEX, x0, y1, z, 0.0f, 1.0f, bl, 0);
    vtx(PVR_CMD_VERTEX, x0, y0, z, 0.0f, 0.0f, tl, 0);
    vtx(PVR_CMD_VERTEX, x1, y1, z, 1.0f, 1.0f, br, 0);
    vtx(PVR_CMD_VERTEX_EOL, x1, y0, z, 1.0f, 0.0f, tr, 0);
}

/* Twiddled (Morton) order with V in the low bit; non-square textures are
   a sequence of square blocks along the longer axis. */
uint32_t twiddle_index(uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
    uint32_t s = w < h ? w : h;
    uint32_t blk = (w > h) ? x / s : y / s;
    x %= s;
    y %= s;
    uint32_t r = 0;
    for(uint32_t b = 0; (1u << b) < s; b++) {
        r |= ((y >> b) & 1u) << (2 * b);
        r |= ((x >> b) & 1u) << (2 * b + 1);
    }
    return blk * s * s + r;
}

pvr_ptr_t tex16(int w, int h, int twiddled, pat16_fn pat) {
    uint16_t *buf = malloc(w * h * 2);
    for(int y = 0; y < h; y++)
        for(int x = 0; x < w; x++) {
            uint32_t i = twiddled ? twiddle_index(x, y, w, h) : (uint32_t)(y * w + x);
            buf[i] = pat(x, y, w, h);
        }
    pvr_ptr_t p = pvr_mem_malloc(w * h * 2);
    pvr_txr_load(buf, p, w * h * 2);
    free(buf);
    return p;
}

pvr_ptr_t texpal(int w, int h, int bpp) {
    size_t sz = (size_t)w * h * bpp / 8;
    uint8_t *buf = calloc(1, sz);
    for(int y = 0; y < h; y++)
        for(int x = 0; x < w; x++) {
            uint32_t i = twiddle_index(x, y, w, h);
            if(bpp == 8) {
                buf[i] = (uint8_t)(((x * 4) & 0xF0) | ((y / 4) & 0x0F)) ^ (((x ^ y) & 8) ? 0x88 : 0);
            }
            else {
                uint8_t n = (uint8_t)(((x / 4) + (y / 4) * 3) & 15);
                if(i & 1)
                    buf[i >> 1] |= (uint8_t)(n << 4);
                else
                    buf[i >> 1] |= n;
            }
        }
    pvr_ptr_t p = pvr_mem_malloc(sz < 32 ? 32 : sz);
    pvr_txr_load(buf, p, sz);
    free(buf);
    return p;
}

pvr_ptr_t texvq(int w, int h, int argb4444) {
    size_t cb = 256 * 4 * 2, ix = (size_t)(w / 2) * (h / 2);
    uint8_t *buf = malloc(cb + ix);
    uint16_t *code = (uint16_t *)buf;
    for(int e = 0; e < 256; e++)
        for(int t = 0; t < 4; t++) {
            /* t: 0=(0,0) 1=(0,1) 2=(1,0) 3=(1,1) in twiddled order */
            int r = (e & 7) * 4 + t, g = ((e >> 3) & 7) * 8 + t * 4, b = (e >> 6) * 8 + (t ^ 3);
            if(argb4444)
                code[e * 4 + t] = (uint16_t)(((e & 0xC0) ? 0xF000 : 0x6000) | ((r >> 1) << 8) | ((g >> 2) << 4) | (b >> 1 & 15));
            else
                code[e * 4 + t] = (uint16_t)((r << 11) | (g << 5) | (b & 31));
        }
    uint8_t *idx = buf + cb;
    for(int y = 0; y < h / 2; y++)
        for(int x = 0; x < w / 2; x++)
            idx[twiddle_index(x, y, w / 2, h / 2)] = (uint8_t)((x * 7) ^ (y * 13) ^ ((x / 4 + y / 4) & 1 ? 0xA5 : 0));
    pvr_ptr_t p = pvr_mem_malloc(cb + ix);
    pvr_txr_load(buf, p, cb + ix);
    free(buf);
    return p;
}

/* Offsets (bytes) of each 16bpp twiddled mip level, smallest first. */
static const uint32_t mip16_off[] = {
    0x6, 0x8, 0x10, 0x30, 0xB0, 0x2B0, 0xAB0, 0x2AB0, 0xAAB0, 0x2AAB0, 0xAAAB0
};

pvr_ptr_t texmip565(int w) {
    int levels = 0;
    while((1 << levels) < w) levels++;
    size_t total = mip16_off[levels] + (size_t)w * w * 2;
    uint8_t *buf = calloc(1, total);
    static const uint16_t tint[] = {
        0xF800, 0x07E0, 0x001F, 0xFFE0, 0xF81F, 0x07FF, 0xFC00, 0x83F0, 0x041F, 0xFFFF, 0x8410
    };
    for(int l = 0; l <= levels; l++) {
        int s = 1 << l;
        uint16_t *lv = (uint16_t *)(buf + mip16_off[l]);
        for(int y = 0; y < s; y++)
            for(int x = 0; x < s; x++) {
                int c = ((x * 8 / s) ^ (y * 8 / s)) & 1;
                lv[twiddle_index(x, y, s, s)] = c ? tint[levels - l] : (uint16_t)(tint[levels - l] >> 1 & 0x7BEF);
            }
    }
    pvr_ptr_t p = pvr_mem_malloc(total);
    pvr_txr_load(buf, p, total);
    free(buf);
    return p;
}

/* A twiddled RGB565 mip chain with one solid colour per level:
   colour[l] fills the level of size 2^l. */
pvr_ptr_t texmip565_solid(int w, const uint16_t *colour) {
    int levels = 0;
    while((1 << levels) < w) levels++;
    size_t total = mip16_off[levels] + (size_t)w * w * 2;
    uint8_t *buf = calloc(1, total);
    for(int l = 0; l <= levels; l++) {
        uint16_t *lv = (uint16_t *)(buf + mip16_off[l]);
        for(int i = 0; i < (1 << l) * (1 << l); i++)
            lv[i] = colour[l];
    }
    pvr_ptr_t p = pvr_mem_malloc(total);
    pvr_txr_load(buf, p, total);
    free(buf);
    return p;
}

pvr_ptr_t texyuv(int w, int h) {
    uint8_t *buf = malloc(w * h * 2);
    for(int y = 0; y < h; y++)
        for(int x = 0; x < w; x += 2) {
            uint8_t *px = buf + (y * w + x) * 2;
            px[0] = (uint8_t)(x * 256 / w);          /* U  */
            px[1] = (uint8_t)(16 + y * 219 / h);      /* Y0 */
            px[2] = (uint8_t)(255 - y * 256 / h);    /* V  */
            px[3] = (uint8_t)(16 + ((y + 4) % h) * 219 / h); /* Y1 */
        }
    pvr_ptr_t p = pvr_mem_malloc(w * h * 2);
    pvr_txr_load(buf, p, w * h * 2);
    free(buf);
    return p;
}

pvr_ptr_t texbump(int w) {
    uint16_t *buf = malloc(w * w * 2);
    int cell = w / 4;
    for(int y = 0; y < w; y++)
        for(int x = 0; x < w; x++) {
            float dx = (float)(x % cell) - cell / 2.0f + 0.5f;
            float dy = (float)(y % cell) - cell / 2.0f + 0.5f;
            float d = fsqrt(dx * dx + dy * dy) / (cell / 2.0f);
            uint8_t s = d >= 1.0f ? 255 : (uint8_t)(255.0f * d);  /* elevation */
            float a = atan2f(dy, dx);
            uint8_t r = (uint8_t)((a + F_PI) * 255.0f / (2.0f * F_PI)); /* rotation */
            buf[twiddle_index(x, y, w, w)] = (uint16_t)((s << 8) | r);
        }
    pvr_ptr_t p = pvr_mem_malloc(w * w * 2);
    pvr_txr_load(buf, p, w * w * 2);
    free(buf);
    return p;
}

uint16_t pat_565_checker(int x, int y, int w, int h) {
    int c = ((x * 8 / w) ^ (y * 8 / h)) & 1;
    uint16_t r = c ? 31 : (uint16_t)(x * 32 / w);
    uint16_t g = c ? 63 : (uint16_t)(y * 64 / h);
    uint16_t b = c ? 31 : (uint16_t)(31 - x * 32 / w);
    return (uint16_t)((r << 11) | (g << 5) | b);
}

uint16_t pat_565_grid(int x, int y, int w, int h) {
    (void)w; (void)h;
    if((x & 7) == 0 || (y & 7) == 0)
        return 0xFFFF;
    return (uint16_t)(((x * 31 / (w ? w : 1)) << 11) | ((y * 63 / (h ? h : 1)) << 5) | 8);
}

uint16_t pat_1555_cutout(int x, int y, int w, int h) {
    int dx = x - w / 2, dy = y - h / 2, r = w / 2 - 2;
    int inside = dx * dx + dy * dy < r * r;
    int ring = dx * dx + dy * dy < (r / 2) * (r / 2);
    uint16_t rgb = (uint16_t)(((x * 32 / w) << 10) | ((y * 32 / h) << 5) | (ring ? 31 : 4));
    return (uint16_t)((inside ? 0x8000 : 0) | rgb);
}

uint16_t pat_4444_gradient(int x, int y, int w, int h) {
    uint16_t a = (uint16_t)(x * 16 / w);
    uint16_t r = (uint16_t)(y * 16 / h);
    uint16_t g = (uint16_t)(15 - y * 16 / h);
    uint16_t b = ((x ^ y) & 8) ? 15 : 3;
    return (uint16_t)((a << 12) | (r << 8) | (g << 4) | b);
}

void draw_backdrop(float z, int cell) {
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    c.gen.shading = PVR_SHADE_FLAT;
    send_cxt(&c);
    for(int y = 0; y < 480; y += cell)
        for(int x = 0; x < 640; x += cell) {
            uint32_t col = (((x / cell) ^ (y / cell)) & 1) ? 0xFFE0E0E0 : 0xFF303030;
            quad((float)x, (float)y, (float)(x + cell), (float)(y + cell), z, 0, 0, 0, 0, col, 0);
        }
}

static pvr_ptr_t ref_tex;

void setup_reference(void) {
    ref_tex = tex16(64, 64, 1, pat_565_checker);
}

void draw_reference(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c = cx_col(PVR_LIST_OP_POLY);
    send_cxt(&c);
    quad4(0, 0, 640, 480, 0.01f, 0xFF000040, 0xFF400000, 0xFF004000, 0xFF404040);
    tri(40, 440, 200, 40, 360, 440, 0.5f, 0xFFFF0000, 0xFF00FF00, 0xFF0000FF);
    c = cx_txr(PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_TWIDDLED, 64, 64,
               ref_tex, PVR_FILTER_BILINEAR);
    send_cxt(&c);
    quad(300, 60, 600, 300, 0.6f, 0.0f, 0.0f, 2.0f, 2.0f, 0xFFFFFFFF, 0);
    pvr_list_finish();

    pvr_list_begin(PVR_LIST_TR_POLY);
    c = cx_col(PVR_LIST_TR_POLY);
    send_cxt(&c);
    quad4(150, 200, 520, 460, 0.8f, 0x80FFFFFF, 0x40FF0000, 0xC000FF00, 0x200000FF);
    pvr_list_finish();
}
