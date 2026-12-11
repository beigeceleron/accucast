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

/* A part of a block (5 x 32 bytes), then SOFTRESET with `bits` pulsed, then a whole block,
   into a 1x1 YUV420 texture: whether the reset drops the part, and the count. */
static void reset_case(const char *name, uint32_t bits, uint32_t base, uint32_t seed) {
    for(int i = 0; i < 512 / 2 + 512; i++)
        TEX64(base)[i] = 0xEEEE;
    lcg = seed;
    int old = irq_disable();
    PVR(TA_YUV_TEX_CTRL) = 0;
    PVR(TA_YUV_TEX_BASE) = base;
    (void)PVR(TA_YUV_TEX_BASE);
    ISTNRM = YUV_BIT;
    fill(160);
    sq_cpy((void *)0x10800000, buf, 160);
    uint32_t before = PVR(TA_YUV_TEX_CNT);
    PVR(0x008) = bits;
    (void)PVR(0x008);
    PVR(0x008) = 0;
    (void)PVR(0x008);
    uint32_t after = PVR(TA_YUV_TEX_CNT);
    uint32_t ctrl = PVR(TA_YUV_TEX_CTRL), bse = PVR(TA_YUV_TEX_BASE);
    fill(384);
    sq_cpy((void *)0x10800000, buf, 384);
    for(volatile int d = 0; d < 2000; d++) {}
    uint32_t end = PVR(TA_YUV_TEX_CNT), irq = (ISTNRM & YUV_BIT) ? 1 : 0;
    ISTNRM = YUV_BIT;
    irq_restore(old);
    printf("YUV %s cnt before=%lu after_reset=%lu after_block=%lu irq=%lu ctrl=%08lx base=%08lx\n", name,
           (unsigned long)before, (unsigned long)after, (unsigned long)end, (unsigned long)irq, (unsigned long)ctrl,
           (unsigned long)bse);
    printf("YUV %s crc 0 %08lx\n", name, (unsigned long)~crc16s(0xFFFFFFFFu, TEX64(base), 256));
    printf("YUV %s guard %08lx\n", name, (unsigned long)~crc16s(0xFFFFFFFFu, TEX64(base + 512), 512));
}

static uint32_t big[64 * 128] __attribute__((aligned(32)));

/* `blocks` macroblocks (YUV422 if `yuv422`) in one CH2-DMA into a `us` x `vs` texture,
   interrupts off: the cycles from the start to the DMA's end (ISTNRM bit 19) and to the
   converter's (bit 6). Timing only. */
static void timing_case(const char *name, int yuv422, int us, int vs) {
    int blocks = us * vs, size = blocks * (yuv422 ? 512 : 384);
    lcg = 0xC0FFEEu + (uint32_t)size;
    for(int i = 0; i < size / 4; i++)
        big[i] = next_word();
    dcache_wback_range((uintptr_t)big, size);
    /* A TA reset first: no part block left from earlier cases (the ISP/TSP case leaves one). */
    PVR(0x008) = 1;
    (void)PVR(0x008);
    PVR(0x008) = 0;
    (void)PVR(0x008);
    PVR(TA_YUV_TEX_CTRL) = (yuv422 ? 1u << 24 : 0) | (uint32_t)(vs - 1) << 8 | (uint32_t)(us - 1);
    PVR(TA_YUV_TEX_BASE) = 0x300000;
    (void)PVR(TA_YUV_TEX_BASE);
    int old = irq_disable();
    ISTNRM = YUV_BIT;
    uint32_t c0 = PVR(TA_YUV_TEX_CNT);
    uint64_t t0 = pc1_now(), t_dma = 0, t_yuv = 0;
    pvr_dma_transfer(big, 0, size, PVR_DMA_YUV, 0, NULL, NULL);
    for(int n = 0; n < 2000000 && !(t_dma && t_yuv); n++) {
        uint32_t st = ISTNRM;
        uint64_t t = pc1_now();
        if(!t_dma && (st & (1u << 19)))
            t_dma = t - t0;
        if(!t_yuv && (st & YUV_BIT))
            t_yuv = t - t0;
    }
    uint32_t c1 = PVR(TA_YUV_TEX_CNT);
    ISTNRM = YUV_BIT; /* bit 19 is left for KOS's DMA handler */
    irq_restore(old);
    printf("YUV %s cnt=%lu\n", name, (unsigned long)((c1 - c0) & 0x1FFF));
    printf("YUVT %s cycles dma_end=%lu yuv_end=%lu\n", name, (unsigned long)t_dma, (unsigned long)t_yuv);
}

/* The same through the store queues: the cycles from just before sq_cpy to its return
   and to the converter's interrupt. Timing only. */
static void sq_timing_case(const char *name, int yuv422, int us, int vs) {
    int blocks = us * vs, size = blocks * (yuv422 ? 512 : 384);
    lcg = 0xFACADEu + (uint32_t)size;
    for(int i = 0; i < size / 4; i++)
        big[i] = next_word();
    dcache_wback_range((uintptr_t)big, size);
    PVR(0x008) = 1;
    (void)PVR(0x008);
    PVR(0x008) = 0;
    (void)PVR(0x008);
    PVR(TA_YUV_TEX_CTRL) = (yuv422 ? 1u << 24 : 0) | (uint32_t)(vs - 1) << 8 | (uint32_t)(us - 1);
    PVR(TA_YUV_TEX_BASE) = 0x300000;
    (void)PVR(TA_YUV_TEX_BASE);
    int old = irq_disable();
    ISTNRM = YUV_BIT;
    uint32_t c0 = PVR(TA_YUV_TEX_CNT);
    uint64_t t0 = pc1_now();
    sq_cpy((void *)0x10800000, big, size);
    uint64_t t_sq = pc1_now() - t0, t_yuv = 0;
    for(int n = 0; n < 2000000 && !t_yuv; n++) {
        uint32_t st = ISTNRM;
        uint64_t t = pc1_now();
        if(st & YUV_BIT)
            t_yuv = t - t0;
    }
    uint32_t c1 = PVR(TA_YUV_TEX_CNT);
    ISTNRM = YUV_BIT;
    irq_restore(old);
    printf("YUV %s cnt=%lu\n", name, (unsigned long)((c1 - c0) & 0x1FFF));
    printf("YUVT %s cycles sq_end=%lu yuv_end=%lu\n", name, (unsigned long)t_sq, (unsigned long)t_yuv);
}

/* A 64-block YUV420 CH2-DMA, the counter sampled as it runs: the cycle (from just before
   the DMA call) each new TA_YUV_TEX_CNT value is first read. Timing only. */
static void dma_count_case(void) {
    static uint32_t at[80], val[80];
    int n = 0;
    int size = 64 * 384;
    lcg = 0xBEEF01u;
    for(int i = 0; i < size / 4; i++)
        big[i] = next_word();
    dcache_wback_range((uintptr_t)big, size);
    PVR(0x008) = 1;
    (void)PVR(0x008);
    PVR(0x008) = 0;
    (void)PVR(0x008);
    PVR(TA_YUV_TEX_CTRL) = 0x0707;
    PVR(TA_YUV_TEX_BASE) = 0x300000;
    (void)PVR(TA_YUV_TEX_BASE);
    int old = irq_disable();
    ISTNRM = YUV_BIT;
    uint32_t last = PVR(TA_YUV_TEX_CNT);
    uint64_t t0 = pc1_now();
    pvr_dma_transfer(big, 0, size, PVR_DMA_YUV, 0, NULL, NULL);
    for(int k = 0; k < 2000000 && n < 80; k++) {
        uint32_t c = PVR(TA_YUV_TEX_CNT);
        uint64_t t = pc1_now();
        if(c != last) {
            at[n] = (uint32_t)(t - t0);
            val[n] = c;
            n++;
            last = c;
            if(c == 64)
                break;
        }
    }
    ISTNRM = YUV_BIT;
    irq_restore(old);
    printf("YUV dma_count final=%lu\n", (unsigned long)last);
    for(int i = 0; i < n; i++)
        printf("YUVT dma_count cnt=%lu at=%lu\n", (unsigned long)val[i], (unsigned long)at[i]);
}

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    pvr_init_defaults();
    crc_init();
    printf("YUV start\n");
    for(int i = 0; i < (int)(sizeof cases / sizeof cases[0]); i++)
        run_case(i, &cases[i]);
    reset_case("reset_ta", 1, 0x290000, 0xABCDEF01u);
    reset_case("reset_isptsp", 2, 0x2A0000, 0x13572468u);
    timing_case("dma_8x8", 0, 8, 8);
    timing_case("dma_1x1", 0, 1, 1);
    timing_case("dma_4x2", 0, 4, 2);
    timing_case("dma422_8x8", 1, 8, 8);
    timing_case("dma_8x8_again", 0, 8, 8);
    sq_timing_case("sq_1x1", 0, 1, 1);
    sq_timing_case("sq_4x2", 0, 4, 2);
    sq_timing_case("sq_8x8", 0, 8, 8);
    sq_timing_case("sq422_8x8", 1, 8, 8);
    sq_timing_case("sq_8x8_again", 0, 8, 8);
    dma_count_case();
    printf("YUV done\nT done\n");
    return 0;
}
