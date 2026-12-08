/* dma_suite: the SH-4 DMA controller (DMAC) and Holly's CH2-DMA on the console.
 *
 * Each scenario prints `DMA <name> ...` lines: the data that arrived (a hash of the
 * destination plus guard words either side) and every register the transfer touched.
 * crates/accucast-core/tests/elf_suites.rs runs this ELF on the emulator and compares the
 * lines with hil/hw/dma_suite.txt.
 *
 *   make -C hil/tests/dma_suite
 *   dc-tool-ip -t $DC_IP -x hil/tests/dma_suite/dma_suite.elf | grep '^DMA ' > hil/hw/dma_suite.txt
 *
 * Scenarios:
 *   boot       the DMAC and CH2-DMA registers as the boot ROM and dcload leave them
 *   auto_*     memory to memory, auto request, channel 1 or 3: every unit size, the
 *              address modes, a transfer count of 1
 *   misalign   a 32-byte unit from a source that is not 32-byte aligned (DMAOR.AE?)
 *   kos_cb     KOS's dma_transfer() with a callback: the end-of-transfer interrupt
 *   ch2_tex64, ch2_tex32
 *              channel 2 in external-request mode started by Holly's SB_C2DST, into
 *              texture memory through the 64-bit and 32-bit paths, as KOS's
 *              pvr_txr_load_dma() does it
 */
#include <kos.h>
#include <arch/dmac.h>
#include <stdint.h>
#include <stdio.h>

#define R32(a)    (*(volatile uint32_t *)(uintptr_t)(a))
#define DMAC_REG(ch, off) R32(0xFFA00000u + (ch) * 0x10u + (off))
#define SAR(ch)   DMAC_REG(ch, 0x0)
#define DAR(ch)   DMAC_REG(ch, 0x4)
#define TCR(ch)   DMAC_REG(ch, 0x8)
#define CHCR(ch)  DMAC_REG(ch, 0xC)
#define DMAOR     R32(0xFFA00040u)
#define IPRC      (*(volatile uint16_t *)0xFFD0000Cu)
#define C2DSTAT   R32(0xA05F6800u)
#define C2DLEN    R32(0xA05F6804u)
#define C2DST     R32(0xA05F6808u)
#define ISTNRM    R32(0xA05F6900u)
#define LMMODE0   R32(0xA05F6884u)
#define LMMODE1   R32(0xA05F6888u)

#define CHCR_DE   1u
#define CHCR_TE   2u
#define CHCR_IE   4u
#define AE        4u
#define NMIF      2u

/* Test memory 12 MB into RAM (clear of KOS), through P2 so no cache is involved. */
#define SRC   0xACC10000u
#define DST   0xACC20000u
#define PHYS(a) ((a) & 0x1FFFFFFFu)
#define GUARD 0xEEEEEEEEu

static uint32_t hash(uint32_t a, uint32_t n) {
    uint32_t h = 2166136261u;
    for(uint32_t i = 0; i < n; i += 4) {
        h ^= R32(a + i);
        h *= 16777619u;
    }
    return h;
}

static void fill_src(void) {
    for(uint32_t i = 0; i < 0x200; i += 4)
        R32(SRC + i) = 0x01000000u * (i / 4 + 1) ^ 0x00A5C300u ^ i;
}

static void fill_dst(void) {
    for(uint32_t i = 0; i < 0x300; i += 4)
        R32(DST + i) = GUARD;
}

static void regs(const char *name, int ch) {
    printf("DMA %s ch%d sar=%08lx dar=%08lx tcr=%08lx chcr=%08lx dmaor=%08lx\n", name, ch,
           SAR(ch), DAR(ch), TCR(ch), CHCR(ch), DMAOR);
}

/* The destination window DST+0x80..+0x80+len, with a guard word each side. */
static void data(const char *name, uint32_t len) {
    printf("DMA %s data hash=%08lx first=%08lx last=%08lx before=%08lx after=%08lx\n", name,
           hash(DST + 0x80, len), R32(DST + 0x80), R32(DST + 0x80 + len - 4), R32(DST + 0x7C),
           R32(DST + 0x80 + len));
}

/* Wait for CHCR.TE, at most about 0.1 s. */
static int wait_te(int ch) {
    for(int i = 0; i < 2000000; i++)
        if(CHCR(ch) & CHCR_TE)
            return 0;
    return 1;
}

/* ts: CHCR.TS (0 = 8 bytes, 1 = 1, 2 = 2, 3 = 4, 4 = 32); sm, dm: 0 fixed, 1 inc, 2 dec. */
static const uint32_t unit[] = { 8, 1, 2, 4, 32 };

static void auto_xfer(const char *name, int ch, int ts, int sm, int dm, uint32_t count, uint32_t src_off) {
    uint32_t u = unit[ts], len = u * count;
    uint32_t src = SRC + 0x80 + src_off + (sm == 2 ? len - u : 0);
    uint32_t dst = DST + 0x80 + (dm == 2 ? len - u : 0);
    fill_src();
    fill_dst();
    int old = irq_disable();
    CHCR(ch) = 0;
    SAR(ch) = PHYS(src);
    DAR(ch) = PHYS(dst);
    TCR(ch) = count;
    CHCR(ch) = (uint32_t)dm << 14 | (uint32_t)sm << 12 | 4u << 8 | (uint32_t)ts << 4 | CHCR_DE;
    int to = wait_te(ch);
    irq_restore(old);
    printf("DMA %s timeout=%d\n", name, to);
    regs(name, ch);
    data(name, dm == 0 ? u < 4 ? 4 : u : len);
    CHCR(ch) = 0;
}

static void misalign(void) {
    fill_src();
    fill_dst();
    int old = irq_disable();
    uint32_t dmaor = DMAOR;
    CHCR(1) = 0;
    SAR(1) = PHYS(SRC + 0x84);
    DAR(1) = PHYS(DST + 0x80);
    TCR(1) = 2;
    CHCR(1) = 1u << 14 | 1u << 12 | 4u << 8 | 4u << 4 | CHCR_DE;
    int to = wait_te(1);
    printf("DMA misalign timeout=%d\n", to);
    regs("misalign", 1);
    data("misalign", 64);
    /* Clear AE and NMIF (they clear by writing 0 after reading 1) and the channel. */
    CHCR(1) = 0;
    DMAOR = DMAOR & ~(AE | NMIF);
    printf("DMA misalign after dmaor=%08lx (was %08lx before the transfer)\n", DMAOR, dmaor);
    irq_restore(old);
}

static volatile int cb_calls;
static volatile uint32_t cb_chcr;

static void cb(void *d) {
    (void)d;
    cb_calls++;
    cb_chcr = CHCR(3);
}

static void kos_cb(void) {
    static const dma_config_t cfg = {
        .channel = DMA_CHANNEL_3,
        .request = DMA_REQUEST_AUTO_MEM_TO_MEM,
        .unit_size = DMA_UNITSIZE_32BYTE,
        .src_mode = DMA_ADDRMODE_INCREMENT,
        .dst_mode = DMA_ADDRMODE_INCREMENT,
        .transmit_mode = DMA_TRANSMITMODE_BURST,
        .callback = cb,
    };
    fill_src();
    fill_dst();
    cb_calls = 0;
    int r = dma_transfer(&cfg, PHYS(DST + 0x80), PHYS(SRC + 0x80), 128, NULL);
    dma_wait_complete(DMA_CHANNEL_3);
    for(int i = 0; i < 1000000 && !cb_calls; i++)
        ;
    printf("DMA kos_cb ret=%d calls=%d chcr_in_cb=%08lx\n", r, cb_calls, cb_chcr);
    regs("kos_cb", 3);
    data("kos_cb", 128);
}

/* Channel 2, external request, started by Holly: KOS's pvr_dma_config and pvr_dma_transfer(). */
static void ch2(const char *name, uint32_t dest, uint32_t readback, uint32_t other, uint32_t len) {
    for(uint32_t i = 0; i < len; i += 4) {
        R32(SRC + 0x80 + i) = 0x5A000000u ^ (i * 0x00010203u);
        R32(readback + i) = GUARD;
        R32(other + i) = GUARD;
    }
    R32(readback - 4) = GUARD;
    R32(readback + len) = GUARD;
    int old = irq_disable();
    uint32_t chcr0 = CHCR(2);
    CHCR(2) = 0;
    SAR(2) = PHYS(SRC + 0x80);
    DAR(2) = 0;
    TCR(2) = len / 32;
    CHCR(2) = 1u << 12 | 2u << 8 | 1u << 7 | 4u << 4 | CHCR_DE;
    C2DSTAT = dest;
    C2DLEN = len;
    C2DST = 1;
    int to = 1;
    for(int i = 0; i < 2000000; i++)
        if(C2DST == 0) {
            to = 0;
            break;
        }
    printf("DMA %s timeout=%d c2dstat=%08lx c2dlen=%08lx c2dst=%08lx istnrm19=%lu\n", name, to,
           C2DSTAT, C2DLEN, C2DST, (ISTNRM >> 19) & 1);
    regs(name, 2);
    printf("DMA %s data hash=%08lx first=%08lx last=%08lx before=%08lx after=%08lx\n", name,
           hash(readback, len), R32(readback), R32(readback + len - 4), R32(readback - 4), R32(readback + len));
    printf("DMA %s other hash=%08lx first=%08lx last=%08lx\n", name, hash(other, len), R32(other),
           R32(other + len - 4));
    ISTNRM = 1u << 19;
    CHCR(2) = chcr0;
    irq_restore(old);
}

/* CHCR.TE: cleared by writing 0 only after it was read as 1? */
static void te_clear(void) {
    fill_src();
    fill_dst();
    int old = irq_disable();
    CHCR(1) = 0;
    SAR(1) = PHYS(SRC + 0x80);
    DAR(1) = PHYS(DST + 0x80);
    TCR(1) = 2;
    CHCR(1) = 1u << 14 | 1u << 12 | 4u << 8 | 4u << 4 | CHCR_DE;
    for(volatile int i = 0; i < 100000; i++)
        ;
    CHCR(1) = 0;                 /* without reading it first */
    uint32_t blind = CHCR(1);
    CHCR(1) = 0;                 /* after reading TE = 1 */
    uint32_t after_read = CHCR(1);
    irq_restore(old);
    printf("DMA te_clear blind=%08lx after_read=%08lx\n", blind, after_read);
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    printf("DMA boot dmaor=%08lx iprc=%04x c2dstat=%08lx c2dlen=%08lx c2dst=%08lx lmmode=%lx,%lx\n", DMAOR,
           IPRC, C2DSTAT, C2DLEN, C2DST, LMMODE0, LMMODE1);
    for(int ch = 0; ch < 4; ch++)
        regs("boot", ch);

    /* KOS's own memory-to-memory setting first (32-byte units, as its DMA speedtest),
     * then the address modes with it. */
    auto_xfer("auto_32", 1, 4, 1, 1, 2, 0);
    auto_xfer("auto_inc_dec", 1, 4, 1, 2, 2, 0);
    auto_xfer("auto_dec_inc", 3, 4, 2, 1, 2, 0);
    auto_xfer("auto_fixed_src", 3, 4, 0, 1, 2, 0);
    auto_xfer("auto_fixed_dst", 1, 4, 1, 0, 2, 0);
    auto_xfer("auto_one", 3, 4, 1, 1, 1, 0);
    kos_cb();
    ch2("ch2_tex64", 0x11700000u, 0xA4700000u, 0xA5700000u, 256);
    ch2("ch2_tex32", 0x13780000u, 0xA5780000u, 0xA4780000u, 128);
    te_clear();
    misalign();
    /* Smaller units last: on the console the next dcload call after a 4-byte-unit
     * transfer never returned (twice, 2026-11-29), so that one is the very last. */
    auto_xfer("auto_q", 1, 0, 1, 1, 8, 0);
    auto_xfer("auto_b", 1, 1, 1, 1, 64, 0);
    auto_xfer("auto_w", 1, 2, 1, 1, 32, 0);
    auto_xfer("auto_l", 1, 3, 1, 1, 16, 0);
    printf("DMA done\n");
    return 0;
}
