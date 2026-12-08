/* ta_limits: when the TA raises ISTERR bit 3 (object list pointer overflow) and bit 2
 * (ISP/TSP parameter overflow) as TA_OL_LIMIT and TA_ISP_LIMIT are moved about its
 * current pointers (TA_NEXT_OPB, TA_ISP_CURRENT) with no list being sent.
 *
 * KallistiOS renders one frame and starts the TA on its other buffer; then, with
 * interrupts off so nothing acknowledges ISTERR, each step writes a register and
 * records ISTERR (the TA bits 0-5) and the TA's pointers. Printed afterwards:
 *   L <step> isterr=<bits 0-5> next_opb=<TA_NEXT_OPB as read> isp_cur=<TA_ISP_CURRENT>
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define REG(o) (*(volatile uint32_t *)(0xA05F8000 + (o)))
#define ISTERR (*(volatile uint32_t *)0xA05F6908)
#define OL_LIMIT 0x12C
#define ISP_LIMIT 0x130
#define NEXT_OPB 0x134
#define ISP_CURRENT 0x138
#define TA_LIST_INIT 0x144
#define ALLOC_CTRL 0x140
#define NEXT_OPB_INIT 0x164

static struct { const char *what; int32_t arg; uint32_t isterr, next, isp; } rec[64];
static int nrec;

static void note(const char *what, int32_t arg) {
    if(nrec < 64) {
        rec[nrec].what = what;
        rec[nrec].arg = arg;
        rec[nrec].isterr = ISTERR & 0x3F;
        rec[nrec].next = REG(NEXT_OPB);
        rec[nrec].isp = REG(ISP_CURRENT);
        nrec++;
    }
}

int main(void) {
    pvr_init_defaults();
    pvr_wait_ready();
    pvr_scene_begin();
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_poly_cxt_t c;
    pvr_poly_hdr_t h;
    pvr_poly_cxt_col(&c, PVR_LIST_OP_POLY);
    pvr_poly_compile(&h, &c);
    pvr_prim(&h, sizeof h);
    pvr_vertex_t v;
    memset(&v, 0, sizeof v);
    v.flags = PVR_CMD_VERTEX; v.x = 100; v.y = 300; v.z = 1; v.argb = 0xFFFF0000;
    pvr_prim(&v, sizeof v);
    v.y = 100;
    pvr_prim(&v, sizeof v);
    v.flags = PVR_CMD_VERTEX_EOL; v.x = 300; v.y = 300;
    pvr_prim(&v, sizeof v);
    pvr_list_finish();
    pvr_scene_finish();
    pvr_wait_ready();
    pvr_wait_render_done();
    for(int i = 0; i < 3; i++)
        vid_waitvbl();

    uint32_t ol_limit = REG(OL_LIMIT), isp_limit = REG(ISP_LIMIT), init = REG(NEXT_OPB_INIT);
    printf("L regs ol_base=%08lx ol_limit=%08lx next_opb_init=%08lx isp_base=%08lx isp_limit=%08lx alloc=%08lx\n",
           (unsigned long)REG(0x124), (unsigned long)ol_limit, (unsigned long)init,
           (unsigned long)REG(0x128), (unsigned long)isp_limit, (unsigned long)REG(0x140));

    static const int32_t offs[] = { 256, 128, 64, 32, 4, 0, -4, -32 };
    int old = irq_disable();
    ISTERR = 0x3F;
    note("start", 0);
    uint32_t next = REG(NEXT_OPB) << 2, isp = REG(ISP_CURRENT);

    /* TA_OL_LIMIT about TA_NEXT_OPB. */
    for(unsigned i = 0; i < sizeof offs / sizeof offs[0]; i++) {
        REG(OL_LIMIT) = next + offs[i];
        note("ol_limit=next+", offs[i]);
    }
    ISTERR = 0x3F;
    note("cleared, ol_limit still next-32", 0);
    REG(OL_LIMIT) = ol_limit;
    note("ol_limit restored", 0);
    ISTERR = 0x3F;
    note("cleared", 0);
    REG(OL_LIMIT) = next - 32;
    note("ol_limit=next+ again", -32);
    REG(OL_LIMIT) = next - 64;
    note("ol_limit=next+ lower still", -64);
    REG(OL_LIMIT) = ol_limit;
    ISTERR = 0x3F;

    /* TA_ISP_LIMIT about TA_ISP_CURRENT. */
    for(unsigned i = 0; i < sizeof offs / sizeof offs[0]; i++) {
        REG(ISP_LIMIT) = isp + offs[i];
        note("isp_limit=isp_cur+", offs[i]);
    }
    REG(ISP_LIMIT) = isp_limit;
    ISTERR = 0x3F;
    note("isp_limit restored, cleared", 0);

    /* A list init with the limit below TA_NEXT_OPB_INIT, then with it restored. */
    REG(OL_LIMIT) = init - 32;
    note("ol_limit=init+", -32);
    ISTERR = 0x3F;
    note("cleared", 0);
    REG(TA_LIST_INIT) = 0x80000000;
    (void)REG(TA_LIST_INIT);
    note("list init, ol_limit=init+", -32);
    REG(OL_LIMIT) = ol_limit;
    ISTERR = 0x3F;
    REG(TA_LIST_INIT) = 0x80000000;
    (void)REG(TA_LIST_INIT);
    note("ol_limit restored, list init", 0);
    ISTERR = 0x3F;

    /* The threshold, by block size: for each TA_ALLOC_CTRL, a list init (next = init),
       then TA_OL_LIMIT = init + off written (W), or written before the init (I). */
    static const uint32_t allocs[] = { 0x1, 0x2, 0x3, 0x300, 0x30001, 0x10003 };
    static const int32_t sweep[] = { 0, 16, 32, 48, 60, 64, 68, 96, 124, 128, 132, 160, 192, 256 };
    #define NA (sizeof allocs / sizeof allocs[0])
    #define NS (sizeof sweep / sizeof sweep[0])
    static uint8_t w[NA][NS], li[NA][NS];
    uint32_t alloc0 = REG(ALLOC_CTRL);
    for(unsigned a = 0; a < NA; a++)
        for(unsigned k = 0; k < NS; k++) {
            REG(OL_LIMIT) = ol_limit;
            REG(ALLOC_CTRL) = allocs[a];
            REG(TA_LIST_INIT) = 0x80000000;
            (void)REG(TA_LIST_INIT);
            ISTERR = 0x3F;
            REG(OL_LIMIT) = init + sweep[k];
            w[a][k] = ISTERR & 0x3F;
            ISTERR = 0x3F;
            REG(TA_LIST_INIT) = 0x80000000;
            (void)REG(TA_LIST_INIT);
            li[a][k] = ISTERR & 0x3F;
        }
    REG(OL_LIMIT) = ol_limit;
    REG(ALLOC_CTRL) = alloc0;
    REG(TA_LIST_INIT) = 0x80000000;
    (void)REG(TA_LIST_INIT);
    ISTERR = 0x3F;

    /* A limit write, 100 us after the init: read at once and 100 us later. Then the
       first experiment's step down again, after a fresh init and a wait. */
    static uint8_t d0[NS], d1[NS], st[8];
    for(unsigned k = 0; k < NS; k++) {
        REG(OL_LIMIT) = ol_limit;
        REG(TA_LIST_INIT) = 0x80000000;
        (void)REG(TA_LIST_INIT);
        timer_spin_delay_us(100);
        ISTERR = 0x3F;
        REG(OL_LIMIT) = init + sweep[k];
        d0[k] = ISTERR & 0x3F;
        timer_spin_delay_us(100);
        d1[k] = ISTERR & 0x3F;
    }
    REG(OL_LIMIT) = ol_limit;
    REG(TA_LIST_INIT) = 0x80000000;
    (void)REG(TA_LIST_INIT);
    timer_spin_delay_us(100);
    ISTERR = 0x3F;
    for(unsigned i = 0; i < 8; i++) {
        REG(OL_LIMIT) = init + offs[i];
        st[i] = ISTERR & 0x3F;
    }
    REG(OL_LIMIT) = ol_limit;
    REG(TA_LIST_INIT) = 0x80000000;
    (void)REG(TA_LIST_INIT);
    ISTERR = 0x3F;
    irq_restore(old);
    printf("T wait W0");
    for(unsigned k = 0; k < NS; k++)
        printf("   %02x", d0[k]);
    printf("\nT wait W1");
    for(unsigned k = 0; k < NS; k++)
        printf("   %02x", d1[k]);
    printf("\nT step");
    for(unsigned i = 0; i < 8; i++)
        printf(" %ld:%02x", (long)offs[i], st[i]);
    printf("\n");

    printf("T offsets");
    for(unsigned k = 0; k < NS; k++)
        printf(" %4ld", (long)sweep[k]);
    printf("\n");
    for(unsigned a = 0; a < NA; a++) {
        printf("T alloc=%05lx W", (unsigned long)allocs[a]);
        for(unsigned k = 0; k < NS; k++)
            printf("   %02x", w[a][k]);
        printf("\nT alloc=%05lx I", (unsigned long)allocs[a]);
        for(unsigned k = 0; k < NS; k++)
            printf("   %02x", li[a][k]);
        printf("\n");
    }

    for(int i = 0; i < nrec; i++)
        printf("L %-34s %5ld isterr=%02lx next_opb=%08lx isp_cur=%08lx\n", rec[i].what, (long)rec[i].arg,
               (unsigned long)rec[i].isterr, (unsigned long)rec[i].next, (unsigned long)rec[i].isp);
    pvr_shutdown();
    return 0;
}
