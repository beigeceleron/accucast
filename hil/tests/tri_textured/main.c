/* Fixture: one Gouraud-shaded, textured (RGB565 non-twiddled, point-sampled,
 * modulate) opaque triangle over a solid background at 640x480 RGB565. */
#include <kos.h>
#include "hil_capture.h"
#include "hil_ta_log.h"

#define TW 64
#define TH 64

static pvr_ptr_t tex;
static pvr_poly_hdr_t hdr;

static void make_texture(void) {
    static uint16_t pix[TW * TH];
    for(int y = 0; y < TH; y++)
        for(int x = 0; x < TW; x++) {
            int c = ((x >> 3) ^ (y >> 3)) & 1;
            /* Checker of white and a gradient so texel addressing is visible. */
            uint16_t r = c ? 31 : (uint16_t)(x >> 1);
            uint16_t g = c ? 63 : (uint16_t)y;
            uint16_t b = c ? 31 : (uint16_t)(31 - (x >> 1));
            pix[y * TW + x] = (uint16_t)((r << 11) | (g << 5) | b);
        }
    tex = pvr_mem_malloc(sizeof(pix));
    pvr_txr_load(pix, tex, sizeof(pix));

    pvr_poly_cxt_t cxt;
    pvr_poly_cxt_txr(&cxt, PVR_LIST_OP_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_NONTWIDDLED,
                     TW, TH, tex, PVR_FILTER_NEAREST);
    cxt.gen.shading = PVR_SHADE_GOURAUD;
    pvr_poly_compile(&hdr, &cxt);
}

static void vert(uint32_t flags, float x, float y, float z, float u, float v, uint32_t argb) {
    pvr_vertex_t vx = {0};
    vx.flags = flags;
    vx.x = x; vx.y = y; vx.z = z;
    vx.u = u; vx.v = v;
    vx.argb = argb;
    vx.oargb = 0;
    pvr_prim(&vx, sizeof(vx));
}

static void draw(void) {
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_prim(&hdr, sizeof(hdr));
    vert(PVR_CMD_VERTEX,     100.0f, 400.0f, 1.0f, 0.0f, 1.0f, 0xFFFF4040);
    vert(PVR_CMD_VERTEX,     320.0f,  60.0f, 1.0f, 0.5f, 0.0f, 0xFF40FF40);
    vert(PVR_CMD_VERTEX_EOL, 560.0f, 420.0f, 1.0f, 1.0f, 1.0f, 0xFF4040FF);
    pvr_list_finish();
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    pvr_init_defaults();
    hil_ta_set_mask(0x05); /* defaults enable the opaque and translucent lists */
    pvr_set_bg_color(0.1f, 0.2f, 0.3f);
    make_texture();
    hil_render_frames(draw, 3);
    return hil_capture_render() == 0 ? 0 : 1;
}
