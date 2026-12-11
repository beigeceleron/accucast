/* yuv_suite: the TA's YUV-data converter (arch.txt 3.8.1, TA_YUV_TEX_*).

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

static uint32_t crc_table[256];
static void crc_init(void) {
    for(uint32_t i = 0; i < 256; i++) {
        uint32_t c = i;
        for(int k = 0; k < 8; k++)
            c = c & 1 ? 0xEDB88320u ^ (c >> 1) : c >> 1;
        crc_table[i] = c;
    }
}
static uint32_t crc16s(uint32_t c, volatile uint16_t *p, int n) {
    for(int i = 0; i < n; i++) {
        uint16_t v = p[i];
        c = crc_table[(c ^ v) & 0xFF] ^ (c >> 8);
        c = crc_table[(c ^ (v >> 8)) & 0xFF] ^ (c >> 8);
    }
    return c;
}

static uint32_t lcg;
static uint32_t next_word(void) {
    lcg = lcg * 1664525u + 1013904223u;
    return lcg;
}

struct ycase {
    const char *name;
    uint32_t ctrl;     /* TA_YUV_TEX_CTRL */
    uint32_t base;     /* TA_YUV_TEX_BASE, texture memory 64-bit area */
    int feed;          /* macroblocks to write */
    int restart_at;    /* write the base again after this many 32-byte units of the first block (0: no) */
    int dma;           /* feed everything with one CH2-DMA instead (interrupts on: no irq lines) */
};

static uint32_t buf[8 * 128] __attribute__((aligned(32)));

/* `n` bytes of the case's pseudo-random stream into buf. */
static void fill(int n) {
    for(int i = 0; i < n / 4; i++)
        buf[i] = next_word();
}

static const struct ycase cases[] = {
    { "420_one_2x2",   0x00000101, 0x200000, 4, 0, 0 },
    { "420_many_2x2",  0x00010101, 0x210000, 4, 0, 0 },
    { "422_one_2x1",   0x01000001, 0x220000, 2, 0, 0 },
    { "422_many_1x2",  0x01010100, 0x230000, 2, 0, 0 },
    { "420_one_3x1",   0x00000002, 0x240000, 3, 0, 0 },
    { "420_restart",   0x00000000, 0x250000, 1, 5, 0 },
    { "420_wrap_1x1",  0x00000000, 0x260000, 3, 0, 0 },
    { "422_wrap_2x1",  0x01000001, 0x270000, 5, 0, 0 },
    { "420_dma_2x2",   0x00000101, 0x280000, 4, 0, 1 },
};

static void run_case(int ci, const struct ycase *c) {
    int us = (c->ctrl & 0x3F) + 1, vs = ((c->ctrl >> 8) & 0x3F) + 1;
    int yuv422 = (c->ctrl >> 24) & 1;
    int mbwords = (yuv422 ? 512 : 384) / 4;
    int area = us * vs * 512; /* bytes of output */
    for(int i = 0; i < (area + 1024) / 2; i++)
        TEX64(c->base)[i] = 0xEEEE;
    lcg = 0x12345678u + 977u * (uint32_t)ci;
    uint32_t cnt[8] = {0}, irq[8] = {0}, polls[8] = {0};
    PVR(TA_YUV_TEX_CTRL) = c->ctrl;
    uint32_t ctrl_back = PVR(TA_YUV_TEX_CTRL);
    if(c->dma) {
        fill(mbwords * 4 * c->feed);
        dcache_wback_range((uintptr_t)buf, mbwords * 4 * c->feed);
        PVR(TA_YUV_TEX_BASE) = c->base;
        (void)PVR(TA_YUV_TEX_BASE);
        pvr_dma_transfer(buf, 0, mbwords * 4 * c->feed, PVR_DMA_YUV, 1, NULL, NULL);
        for(volatile int d = 0; d < 100000; d++) {}
        cnt[0] = PVR(TA_YUV_TEX_CNT);
    }
    int old = irq_disable();
    if(!c->dma) {
        PVR(TA_YUV_TEX_BASE) = c->base;
        (void)PVR(TA_YUV_TEX_BASE);
        ISTNRM = YUV_BIT;
        if(c->restart_at) {
            /* Part of a block, then the base again: the manual says the converter starts
               again with U data; the console keeps the part and goes on. */
            fill(32 * c->restart_at);
            sq_cpy((void *)0x10800000, buf, 32 * c->restart_at);
            PVR(TA_YUV_TEX_BASE) = c->base;
            (void)PVR(TA_YUV_TEX_BASE);
        }
        for(int k = 0; k < c->feed; k++) {
            fill(mbwords * 4);
            sq_cpy((void *)0x10800000, buf, mbwords * 4);
            uint32_t n = 0, seen = 0;
            while(n < 100000) {
                n++;
                if(ISTNRM & YUV_BIT) {
                    seen = 1;
                    break;
                }
                /* Not the last block of the texture: no interrupt expected; give it a while. */
                if((k + 1) % (us * vs) != 0 && n >= 2000)
                    break;
            }
            polls[k] = seen ? n : 0;
            cnt[k] = PVR(TA_YUV_TEX_CNT);
            irq[k] = (ISTNRM & YUV_BIT) ? 1 : 0;
            ISTNRM = YUV_BIT;
        }
    }
    irq_restore(old);
    printf("YUV %s ctrl=%08lx\n", c->name, (unsigned long)ctrl_back);
    if(c->dma)
        printf("YUV %s dma cnt=%lu\n", c->name, (unsigned long)cnt[0]);
    else
        for(int k = 0; k < c->feed; k++)
            printf("YUV %s mb %d cnt=%lu irq=%lu\n", c->name, k, (unsigned long)cnt[k], (unsigned long)irq[k]);
    int one_tex = !((c->ctrl >> 16) & 1);
    for(int b = 0; b < us * vs; b++) {
        uint32_t crc = 0xFFFFFFFFu;
        if(one_tex) {
            int mx = b % us, my = b / us;
            for(int y = 0; y < 16; y++)
                crc = crc16s(crc, TEX64(c->base + ((my * 16 + y) * us * 16 + mx * 16) * 2), 16);
        } else {
            crc = crc16s(crc, TEX64(c->base + b * 512), 256);
        }
        printf("YUV %s crc %d %08lx\n", c->name, b, (unsigned long)~crc);
    }
    printf("YUV %s guard %08lx\n", c->name, (unsigned long)~crc16s(0xFFFFFFFFu, TEX64(c->base + area), 512));
    for(int k = 0; k < c->feed && !c->dma; k++)
        printf("YUVT %s mb %d polls=%lu\n", c->name, k, (unsigned long)polls[k]);
    fflush(stdout);
}

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    pvr_init_defaults();
    crc_init();
    printf("YUV start\n");
    for(int i = 0; i < (int)(sizeof cases / sizeof cases[0]); i++)
        run_case(i, &cases[i]);
    printf("YUV done\nT done\n");
    return 0;
}
