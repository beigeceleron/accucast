/* Shared helpers for the PVR fixture suite. */
#ifndef PVR_SUITE_UTIL_H
#define PVR_SUITE_UTIL_H

#include <kos.h>
#include <dc/pvr.h>
#include <dc/fmath.h>
#include <stdint.h>
#include "hil_ta_log.h"

#define PVR_REG_W(off, v) (*(volatile uint32_t *)(0xA05F8000u + (off)) = (uint32_t)(v))
#define PVR_REG_R(off)    (*(volatile uint32_t *)(0xA05F8000u + (off)))

static inline uint32_t f2u(float f) {
    union { float f; uint32_t u; } x = { .f = f };
    return x.u;
}

/* Deterministic PRNG so scenes are reproducible across captures. */
void rng_seed(uint32_t s);
uint32_t rng(void);
float frand(float lo, float hi);

/* Context helpers: culling off, alpha/tex-alpha as requested. Caller may
   tweak the returned context before compiling it with send_cxt(). */
pvr_poly_cxt_t cx_col(pvr_list_t list);
pvr_poly_cxt_t cx_txr(pvr_list_t list, int fmt, int w, int h, pvr_ptr_t tex,
                      pvr_filter_mode_t filter);
/* Bits ORed into every header send_cxt sends (ISP/TSP word, TSP word):
   scenes set them to reach bits KOS has no field for; cleared before each scene. */
extern uint32_t hdr_or_mode1, hdr_or_mode2;
void send_cxt(const pvr_poly_cxt_t *cxt);
void send_hdr(const pvr_poly_hdr_t *hdr);

/* Geometry submission (pvr_vertex_t). */
void vtx(uint32_t flags, float x, float y, float z, float u, float v,
         uint32_t argb, uint32_t oargb);
void tri(float x0, float y0, float x1, float y1, float x2, float y2, float z,
         uint32_t c0, uint32_t c1, uint32_t c2);
void triz(float x0, float y0, float z0, float x1, float y1, float z1,
          float x2, float y2, float z2, uint32_t c0, uint32_t c1, uint32_t c2);
/* Axis-aligned quad as a 4-vertex strip. */
void quad(float x0, float y0, float x1, float y1, float z,
          float u0, float v0, float u1, float v1, uint32_t argb, uint32_t oargb);
/* Quad with per-corner colors: tl, tr, bl, br. */
void quad4(float x0, float y0, float x1, float y1, float z,
           uint32_t tl, uint32_t tr, uint32_t bl, uint32_t br);

/* Texture creation. Patterns are generated in linear (x, y) order and
   twiddled on upload when requested. */
typedef uint16_t (*pat16_fn)(int x, int y, int w, int h);
uint32_t twiddle_index(uint32_t x, uint32_t y, uint32_t w, uint32_t h);
pvr_ptr_t tex16(int w, int h, int twiddled, pat16_fn pat);
/* Paletted: bpp = 4 or 8, always twiddled. */
pvr_ptr_t texpal(int w, int h, int bpp);
/* VQ: 256-entry codebook + (w/2 x h/2) twiddled index map. */
pvr_ptr_t texvq(int w, int h, int argb4444);
/* RGB565 twiddled mipmap chain, each level a distinct tint. */
pvr_ptr_t texmip565(int w);
pvr_ptr_t texmip565_solid(int w, const uint16_t *colour);
/* Non-twiddled YUV422. */
pvr_ptr_t texyuv(int w, int h);
/* Bump map (S,R) texture, twiddled. */
pvr_ptr_t texbump(int w);

uint16_t pat_565_checker(int x, int y, int w, int h);
uint16_t pat_1555_cutout(int x, int y, int w, int h);
uint16_t pat_4444_gradient(int x, int y, int w, int h);
uint16_t pat_565_grid(int x, int y, int w, int h);

/* A full-screen opaque checkerboard, useful as a backdrop for blending. */
void draw_backdrop(float z, int cell);

/* A mixed reference scene used by the framebuffer-format scenes. */
void setup_reference(void);
void draw_reference(void);

#endif
