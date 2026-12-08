/* g2_dma: the G2 DMA (channel 0, the AICA's) as the CPU sees it. For each transfer:
 * system RAM 0x0CC10000 <-> AICA RAM 0x00980000, CPU-triggered, interrupts off:
 *  - the registers right after the start write and when SB_ADST reads 0 again,
 *  - CPU cycles (performance counter 1, CPU-cycle mode) from the start write to the
 *    first read of SB_ADST as 0, and how many polls that took,
 *  - SB_ISTNRM bits 15-18 after it (G2 DMA end, channels 0-3), then cleared,
 *  - whether the data arrived (words that differ).
 * Sizes 32 B to 64 KB, both directions, with SB_ADLEN bit 31 (enable reset at the end)
 * set and clear.
 * Then trigger selects 1, 5 and 4 with the same start write.
 *   G t<tsel> <dir> <len> <bit31> cyc <cycles> polls <n> ist <istnrm> bad <words>
 *   R <when> stag star len dir tsel en st susp
 */
#include <kos.h>
#include <dc/perfctr.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define G2(off) R32(0xA05F7800u + (off))
#define STAG 0x00
#define STAR 0x04
#define LEN 0x08
#define DIR 0x0C
#define TSEL 0x10
#define EN 0x14
#define ST 0x18
#define SUSP 0x1C
#define ISTNRM R32(0xA05F6900u)
#define RAM_P2 0xACC10000u
#define RAM_PHYS 0x0CC10000u
#define AICA_P2 0xA0980000u
#define AICA_G2 0x00980000u

static void regs(const char *when) {
    printf("R %s %08lx %08lx %08lx %08lx %08lx %08lx %08lx %08lx\n", when, (unsigned long)G2(STAG),
           (unsigned long)G2(STAR), (unsigned long)G2(LEN), (unsigned long)G2(DIR), (unsigned long)G2(TSEL),
           (unsigned long)G2(EN), (unsigned long)G2(ST), (unsigned long)G2(SUSP));
}

static uint32_t tsel;

static void one(uint32_t dir, uint32_t len, uint32_t reset, int show) {
    /* Pattern in the source, something else in the destination (AICA RAM is written
     * through the G2 FIFO: KOS's g2_fifo_wait between writes). */
    uint32_t src = dir ? AICA_P2 : RAM_P2, dst = dir ? RAM_P2 : AICA_P2;
    for(uint32_t i = 0; i < len; i += 4) {
        R32(src + i) = 0x9E3779B9u * (i + len + dir) ^ i;
        if(dir) g2_fifo_wait();
        R32(dst + i) = 0xEEEEEEEEu;
        if(!dir) g2_fifo_wait();
    }
    ISTNRM = 0xFu << 15;
    G2(STAG) = AICA_G2;
    G2(STAR) = RAM_PHYS;
    G2(LEN) = len | reset;
    G2(DIR) = dir;
    G2(TSEL) = tsel;
    G2(EN) = 1;
    uint32_t c0 = R32(0xFF100008);
    G2(ST) = 1;
    if(show) regs("start");
    uint32_t polls = 0;
    while((G2(ST) & 1) && polls < 20000000u) polls++;
    uint32_t c1 = R32(0xFF100008);
    uint32_t ist = ISTNRM;
    if(show) regs("end");
    ISTNRM = 0xFu << 15;
    uint32_t bad = 0;
    for(uint32_t i = 0; i < len; i += 4)
        if(R32(dst + i) != (0x9E3779B9u * (i + len + dir) ^ i)) bad++;
    printf("G t%lu %lu %lu %lu cyc %lu polls %lu ist %08lx bad %lu\n", (unsigned long)tsel, (unsigned long)dir, (unsigned long)len,
           (unsigned long)(reset >> 31), (unsigned long)(c1 - c0), (unsigned long)polls, (unsigned long)ist,
           (unsigned long)bad);
}

int main(void) {
    printf("R g2id %08lx protection %08lx ds %08lx tr %08lx\n", (unsigned long)R32(0xA05F7880u),
           (unsigned long)R32(0xA05F78BCu), (unsigned long)R32(0xA05F7890u), (unsigned long)R32(0xA05F7894u));
    /* Channel 0 is the sound driver's: KOS's own may be using it. Hold the AICA's CPU in reset. */
    spu_disable();
    R32(0xA05F78BCu) = 0x4659007Fu; /* system RAM protection off (as KOS's g2_dma_init) */
    perf_cntr_start(PRFC1, PMCR_ELAPSED_TIME_MODE, PMCR_COUNT_CPU_CYCLES);
    int old = irq_disable();
    regs("before");
    static const uint32_t sizes[] = { 32, 64, 128, 1024, 4096, 32768, 65536 };
    for(int dir = 0; dir < 2; dir++)
        for(unsigned s = 0; s < sizeof sizes / sizeof sizes[0]; s++)
            one(dir, sizes[s], 0x80000000u, sizes[s] == 1024);
    one(0, 1024, 0, 1);
    one(0, 1024, 0, 0);
    for(int rep = 0; rep < 3; rep++)
        one(0, 4096, 0x80000000u, 0);
    /* The other triggers, as KOS starts the AICA channel (1 = hardware, | 4 = suspend
     * enabled), with the same start write. */
    static const uint32_t tsels[] = { 1, 5, 4 };
    for(unsigned t = 0; t < 3; t++) {
        tsel = tsels[t];
        for(int dir = 0; dir < 2; dir++) {
            one(dir, 32, 0x80000000u, 0);
            one(dir, 4096, 0x80000000u, 0);
        }
        one(0, 1024, 0x80000000u, 1);
    }
    tsel = 0;
    irq_restore(old);
    perf_cntr_timer_enable();
    printf("G done\n");
    return 0;
}
