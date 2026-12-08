/* isp_overflow: what the TA does when its ISP/TSP parameters reach TA_ISP_LIMIT.
 *
 * In an open opaque list, the words past TA_ISP_CURRENT are filled with a sentinel and
 * TA_ISP_LIMIT set LIMIT bytes ahead; then NTRI lone triangles go, one a tile (tiles 0-19
 * of rows 0 and 1), each 60 bytes of parameters (3 words and 3 vertices of 4). After each
 * the TA's pointers and ISTERR are recorded. Printed:
 *   R <regs at the start>
 *   S <i> isterr=<bits 0-5> isp_cur=<TA_ISP_CURRENT> next_opb=<TA_NEXT_OPB>
 *   P <byte offset from the start> <8 words>       (the parameters, sentinel DEADBEEF)
 *   O <tile> <its opaque block's first 4 words>    (object pointers)
 *   W <pvr_wait_ready's result after the render>
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define REG(o) (*(volatile uint32_t *)(0xA05F8000 + (o)))
#define ISTERR (*(volatile uint32_t *)0xA05F6908)
#define OL_BASE 0x124
#define ISP_BASE 0x128
#define OL_LIMIT 0x12C
#define ISP_LIMIT 0x130
#define NEXT_OPB 0x134
#define ISP_CURRENT 0x138
#define ALLOC_CTRL 0x140
#define GLOB_TILE_CLIP 0x13C
#define VRAM32(a) (*(volatile uint32_t *)(0xA5000000 + ((a) & 0x7FFFFF)))

#ifndef LIMIT
#define LIMIT 256
#endif
#define NTRI 40
#define DUMP 1024

static struct { uint32_t isterr, isp, next; } st[NTRI + 2];
/* The records, fetched from RAM (hil/tools/spg_fetch.sh): dcload's console stalls. */
static char out_mem[32768];
static int out_len;
#include <stdarg.h>
static void outf(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(out_mem + out_len, sizeof out_mem - out_len, fmt, ap);
    va_end(ap);
    if(n > 0 && out_len + n < (int)sizeof out_mem) out_len += n;
}
static uint32_t params[DUMP / 4 + 8], opb[NTRI][4];

int main(void) {
    pvr_init_defaults();
    for(int f = 0; f < 2; f++) {
        pvr_wait_ready();
        pvr_scene_begin();
        pvr_scene_finish();
    }
    pvr_wait_ready();
    pvr_scene_begin();
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_col(&c, PVR_LIST_OP_POLY);
    c.gen.culling = PVR_CULLING_NONE;
    pvr_poly_compile(&h, &c);
    pvr_prim(&h, sizeof h);
    timer_spin_delay_us(50);

    uint32_t isp0 = REG(ISP_CURRENT), lim0 = REG(ISP_LIMIT);
    printf("R isp_base=%08lx isp_limit=%08lx isp_cur=%08lx ol_base=%08lx ol_limit=%08lx next_opb=%08lx alloc=%08lx clip=%08lx\n",
           (unsigned long)REG(ISP_BASE), (unsigned long)lim0, (unsigned long)isp0, (unsigned long)REG(OL_BASE),
           (unsigned long)REG(OL_LIMIT), (unsigned long)REG(NEXT_OPB), (unsigned long)REG(ALLOC_CTRL),
           (unsigned long)REG(GLOB_TILE_CLIP));
    for(int i = -8; i < DUMP / 4 + 8; i++)
        VRAM32(isp0 + 4 * i) = 0xDEADBEEF;
    int old = irq_disable();
    ISTERR = 0x3F;
    REG(ISP_LIMIT) = isp0 + LIMIT;
    timer_spin_delay_us(20);
    st[0].isterr = ISTERR & 0x3F;
    st[0].isp = REG(ISP_CURRENT);
    st[0].next = REG(NEXT_OPB);

    pvr_vertex_t v;
    memset(&v, 0, sizeof v);
    for(int i = 0; i < NTRI; i++) {
        float x = 32 * (i % 20), y = 32 * (i / 20);
        v.argb = 0xFF000000u | (0x102030u * (i + 1) & 0xFFFFFF);
        v.z = 1.0f;
        v.flags = PVR_CMD_VERTEX; v.x = x + 8; v.y = y + 24;
        pvr_prim(&v, sizeof v);
        v.y = y + 8;
        pvr_prim(&v, sizeof v);
        v.flags = PVR_CMD_VERTEX_EOL; v.x = x + 24; v.y = y + 24;
        pvr_prim(&v, sizeof v);
        timer_spin_delay_us(20);
        st[i + 1].isterr = ISTERR & 0x3F;
        st[i + 1].isp = REG(ISP_CURRENT);
        st[i + 1].next = REG(NEXT_OPB);
#ifdef ACK
        ISTERR = 0x3F; /* (-DACK: each triangle's bits apart) */
#endif
    }
    irq_restore(old);
    pvr_list_finish();
    timer_spin_delay_us(200);
    st[NTRI + 1].isterr = ISTERR & 0x3F;
    st[NTRI + 1].isp = REG(ISP_CURRENT);
    st[NTRI + 1].next = REG(NEXT_OPB);

    for(int i = 0; i < DUMP / 4 + 8; i++)
        params[i] = VRAM32(isp0 - 32 + 4 * i);
    /* The opaque blocks: the first list's, tiles in order, at TA_OL_BASE. */
    uint32_t ol = REG(OL_BASE), alloc = REG(ALLOC_CTRL) & 3;
    uint32_t block = alloc == 0 ? 0 : 4u << (alloc + 2); /* 8, 16, 32 words */
    for(int i = 0; i < NTRI; i++) {
        uint32_t tile = (i / 20) * 20 + (i % 20);
        for(int k = 0; k < 4; k++)
            opb[i][k] = VRAM32(ol + tile * block + 4 * k);
    }
    REG(ISP_LIMIT) = lim0;
    pvr_scene_finish();
    int w = pvr_wait_ready();

    outf("W %d\n", w);
    for(int i = 0; i < NTRI + 2; i++)
    {
        outf("S %d isterr=%02lx isp_cur=%08lx next_opb=%08lx\n", i, (unsigned long)st[i].isterr,
               (unsigned long)st[i].isp, (unsigned long)st[i].next);
    }
    for(int i = 0; i < DUMP / 4 + 8; i += 8) {
        outf("P %5d", 4 * i - 32);
        for(int k = 0; k < 8; k++)
            outf(" %08lx", (unsigned long)params[i + k]);
        outf("\n");
    }
    outf("O block=%lu ol_base=%08lx\n", (unsigned long)block, (unsigned long)ol);
    for(int i = 0; i < NTRI; i++)
    {
        outf("O %2d %08lx %08lx %08lx %08lx\n", i, (unsigned long)opb[i][0], (unsigned long)opb[i][1],
               (unsigned long)opb[i][2], (unsigned long)opb[i][3]);
    }
#ifdef PRINT
    fwrite(out_mem, 1, out_len, stdout);
#endif
    dcache_wback_range((uintptr_t)out_mem, sizeof out_mem);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)out_mem & 0x1FFFFFFF) | 0x80000000), out_len);
    printf("T done\n");
    fflush(stdout);
    pvr_shutdown();
    return 0;
}
