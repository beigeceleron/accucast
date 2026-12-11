/* yuv_render: the TA's YUV converter beside a render (split from yuv_suite, whose output
   is long enough already).

   Was yuv_suite's header:

   Each case sets TA_YUV_TEX_CTRL and TA_YUV_TEX_BASE, fills the output area and a guard
   after it with 0xEEEE, writes pseudo-random macroblocks to the YUV FIFO with the store
   queues (sq_cpy to 0x10800000; plain 32-bit stores through P2 reach nothing on the
   console) with interrupts off, and prints:

     YUV <case> ctrl=<TA_YUV_TEX_CTRL read back>
     YUV <case> mb <k> cnt=<TA_YUV_TEX_CNT> irq=<ISTNRM bit 6>   after each macroblock
     YUV <case> crc <block> <crc32 of that 16x16 area of the output>
     YUV <case> guard <crc32 of the 1 KB after the output>
     YUVT <case> mb <k> polls=<reads of ISTNRM until bit 6, 0 if never>   (timing, not compared)

   ISTNRM bit 6 is cleared after each macroblock. The emulator's run of this program is
   compared with the console's output by crates/accucast-hil/tests/yuv_suite.rs. */
#include <kos.h>
#include <stdint.h>
#include <dc/sq.h>
#include <dc/pvr.h>

#define PVR(off) (*(volatile uint32_t *)(0xA05F8000 + (off)))
#define ISTNRM (*(volatile uint32_t *)0xA05F6900)
#define TEX64(off) ((volatile uint16_t *)(0xA4000000 + (off)))
#define TA_YUV_TEX_BASE 0x148
#define TA_YUV_TEX_CTRL 0x14C
#define TA_YUV_TEX_CNT 0x150
#define YUV_BIT (1u << 6)

static uint32_t lcg;
static uint32_t next_word(void) {
    lcg = lcg * 1664525u + 1013904223u;
    return lcg;
}

/* Performance counter 1 (KOS runs it as its clock, in elapsed-time mode: CPU cycles). */
static uint64_t pc1_now(void) {
    uint32_t h1, l, h2;
    do {
        h1 = *(volatile uint32_t *)0xFF100004;
        l = *(volatile uint32_t *)0xFF100008;
        h2 = *(volatile uint32_t *)0xFF100004;
    } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

static uint32_t big[64 * 128] __attribute__((aligned(32)));

/* Contention with a render. A scene heavy on texture memory (8 full-screen translucent
   layers of a 256x256 texture) is drawn once by KOS; its render is then started again
   with STARTRENDER (the registers still hold the frame, as hil_time_render does). Each
   run, interrupts off, records from its start the cycles to ISTNRM bit 1 (ISP done),
   bit 2 (TSP done), bit 19 (CH2-DMA end) and bit 6 (the converter's end), 0 if none:
   the render alone, a 64-block YUV420 DMA alone, the DMA then the render at once, and
   the render then the DMA. The YUV output goes to memory from KOS's texture allocator. */
static pvr_ptr_t scene_tex, yuv_out;

static void draw_heavy_scene(void) {
    pvr_poly_cxt_t cxt;
    pvr_poly_hdr_t hdr;
    pvr_vertex_t v;
    pvr_wait_ready();
    pvr_scene_begin();
    pvr_list_begin(PVR_LIST_TR_POLY);
    pvr_poly_cxt_txr(&cxt, PVR_LIST_TR_POLY, PVR_TXRFMT_RGB565 | PVR_TXRFMT_NONTWIDDLED, 256, 256, scene_tex,
                     PVR_FILTER_BILINEAR);
    pvr_poly_compile(&hdr, &cxt);
    for(int layer = 0; layer < 8; layer++) {
        pvr_prim(&hdr, sizeof hdr);
        float z = 1.0f + layer;
        float uv0 = 0.03f * layer, uv1 = 3.0f + 0.07f * layer;
        v.argb = 0x80FFFFFF;
        v.oargb = 0;
        v.z = z;
        v.flags = PVR_CMD_VERTEX; v.x = 0; v.y = 480; v.u = uv0; v.v = uv1; pvr_prim(&v, sizeof v);
        v.flags = PVR_CMD_VERTEX; v.x = 0; v.y = 0; v.u = uv0; v.v = uv0; pvr_prim(&v, sizeof v);
        v.flags = PVR_CMD_VERTEX; v.x = 640; v.y = 480; v.u = uv1; v.v = uv1; pvr_prim(&v, sizeof v);
        v.flags = PVR_CMD_VERTEX_EOL; v.x = 640; v.y = 0; v.u = uv1; v.v = uv0; pvr_prim(&v, sizeof v);
    }
    pvr_list_finish();
    pvr_scene_finish();
    /* As hil_render_frames: the render started (KOS sets its registers then) and done. */
    pvr_wait_ready();
    pvr_wait_render_done();
    for(int i = 0; i < 4; i++)
        vid_waitvbl();
}

#define RENDER_BITS ((1u << 1) | (1u << 2))
#define DMA_BIT (1u << 19)

/* mode: 0 render alone, 1 DMA alone, 2 DMA then render, 3 render then DMA. */
static void contend_run(int mode, int rep) {
    int size = 64 * 384;
    lcg = 0x5EED00u + (uint32_t)rep;
    for(int i = 0; i < size / 4; i++)
        big[i] = next_word();
    dcache_wback_range((uintptr_t)big, size);
    PVR(0x008) = 1;
    (void)PVR(0x008);
    PVR(0x008) = 0;
    (void)PVR(0x008);
    PVR(TA_YUV_TEX_CTRL) = 0x0707;
    PVR(TA_YUV_TEX_BASE) = (uint32_t)yuv_out & 0x7FFFFF;
    (void)PVR(TA_YUV_TEX_BASE);
    int old = irq_disable();
    ISTNRM = YUV_BIT | RENDER_BITS | 1u;
    uint32_t want = 0;
    uint64_t t0 = pc1_now();
    if(mode == 0 || mode == 3) {
        PVR(0x014) = 0xFFFFFFFFu; /* STARTRENDER */
        want |= RENDER_BITS;
    }
    if(mode != 0) {
        pvr_dma_transfer(big, 0, size, PVR_DMA_YUV, 0, NULL, NULL);
        want |= YUV_BIT | DMA_BIT;
    }
    if(mode == 2) {
        PVR(0x014) = 0xFFFFFFFFu;
        want |= RENDER_BITS;
    }
    uint32_t t[4] = { 0, 0, 0, 0 }, seen = 0;
    const uint32_t bits[4] = { 1u << 1, 1u << 2, DMA_BIT, YUV_BIT };
    for(int n = 0; n < 4000000 && (seen & want) != want; n++) {
        uint32_t st = ISTNRM;
        uint32_t now = (uint32_t)(pc1_now() - t0);
        for(int b = 0; b < 4; b++)
            if((st & bits[b]) && !(seen & bits[b])) {
                t[b] = now;
                seen |= bits[b];
            }
    }
    ISTNRM = YUV_BIT | RENDER_BITS | 1u;
    irq_restore(old);
    static const char *names[4] = { "render", "dma", "dma_then_render", "render_then_dma" };
    printf("YUVR contend %s %d isp=%lu tsp=%lu dma_end=%lu yuv_end=%lu\n", names[mode], rep, (unsigned long)t[0],
           (unsigned long)t[1], (unsigned long)t[2], (unsigned long)t[3]);
}

static void contend_cases(void) {
    scene_tex = pvr_mem_malloc(256 * 256 * 2);
    yuv_out = pvr_mem_malloc(128 * 128 * 2);
    for(int i = 0; i < 256 * 256; i++)
        ((volatile uint16_t *)scene_tex)[i] = (uint16_t)(i * 2654435761u >> 16);
    draw_heavy_scene();
    for(int rep = 0; rep < 2; rep++)
        for(int mode = 0; mode < 4; mode++)
            contend_run(mode, rep);
    
}

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    pvr_init_defaults();
    printf("YUVR start\n");
    contend_cases();
    printf("YUVR done\nT done\n");
    return 0;
}
