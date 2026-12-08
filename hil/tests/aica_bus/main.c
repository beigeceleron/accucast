/* aica_bus: follow-ups to aica_regs (hil/hw/aica_regs.txt), the sound CPU held in reset.
 *  X <off> <cycles> <ffst>      a 32-bit write of the word's own value, and how long SB_FFST
 *                               bit 0 (the AICA's buffer) then stays set (polled, capped at
 *                               2^26 cycles: "cap" if it never cleared)
 *  L <what> <try> <cycles>      cycles from a write to MCIEB/MCIRE until ISTEXT bit 1 follows
 *  B <what> <lane> <value>      8-/16-bit writes over a non-zero background, twice each
 *  K <what> <value>             KYONB read-back; P <what> <value> 0x3C00 against 0x3400
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R16(a) (*(volatile uint16_t *)(uintptr_t)(a))
#define R8(a) (*(volatile uint8_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define RAM(off) (0xA0800000u + (off))
#define FFST R32(0xA05F688Cu)
#define ISTEXT R32(0xA05F6904u)
#define CYC R32(0xFF100008u)

static char out_buf[256 * 1024];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
static void out_flush(void) {
    for(int i = 0; i < out_len; i += 4096) {
        int n = out_len - i < 4096 ? out_len - i : 4096;
        fwrite(out_buf + i, 1, n, stdout);
        fflush(stdout);
    }
    out_len = 0;
}

#define CAP (1u << 26)
/* Wait (bounded) for the FIFO; the cycles it took, or CAP. */
static uint32_t drain(void) {
    uint32_t c0 = CYC;
    while(FFST & 0x31)
        if(CYC - c0 > CAP) return CAP;
    return CYC - c0;
}

static void stall(uint32_t off) {
    drain();
    uint32_t v = R32(REG(off));
    drain();
    int old = irq_disable();
    R32(REG(off)) = v;
    uint32_t c0 = CYC, f = 0;
    while(1) {
        f = FFST;
        if(!(f & 1)) break;
        if(CYC - c0 > CAP) break;
    }
    uint32_t c = CYC - c0;
    irq_restore(old);
    if(c > CAP) printf("X %04lx cap %08lx\n", (unsigned long)off, (unsigned long)f);
    else printf("X %04lx %lu %08lx\n", (unsigned long)off, (unsigned long)c, (unsigned long)f);
}

static uint32_t follow(uint32_t want) {
    uint32_t c0 = CYC;
    while(((ISTEXT >> 1) & 1) != want)
        if(CYC - c0 > CAP) return CAP;
    return CYC - c0;
}

int main(void) {
    spu_disable();
    uint32_t r2800 = R32(REG(0x2800));
    drain(); R32(REG(0x2800)) = 0; drain();

    /* Interrupt line latency. */
    for(int i = 0; i < 8; i++) {
        drain(); R32(REG(0x28B4)) = 0; drain(); R32(REG(0x28BC)) = 0x7FF; drain();
        R32(REG(0x28B8)) = 0x20; drain(); /* SCPU pending, not enabled */
        thd_sleep(2);
        int old = irq_disable();
        R32(REG(0x28B4)) = 0x20;
        uint32_t up = follow(1);
        R32(REG(0x28BC)) = 0x20;
        uint32_t down = follow(0);
        irq_restore(old);
        printf("L enable %d %lu\nL clear %d %lu\n", i, (unsigned long)up, i, (unsigned long)down);
    }
    /* With the sample bit (10), which comes back every sample: clear it with MCIEB set. */
    for(int i = 0; i < 4; i++) {
        drain(); R32(REG(0x28B4)) = 0; drain(); R32(REG(0x28BC)) = 0x7FF; drain();
        int old = irq_disable();
        R32(REG(0x28B4)) = 0x400;
        uint32_t up = follow(1);
        R32(REG(0x28BC)) = 0x400;
        uint32_t down = follow(0);
        uint32_t again = follow(1);
        irq_restore(old);
        printf("L sample-enable %d %lu\nL sample-clear %d %lu\nL sample-again %d %lu\n", i, (unsigned long)up, i,
               (unsigned long)down, i, (unsigned long)again);
    }
    drain(); R32(REG(0x28B4)) = 0; drain(); R32(REG(0x28BC)) = 0x7FF; drain();
    out_flush();

    /* KYONB read-back (channel 63; nothing keyed on: no KYONEX). */
    drain(); R32(REG(0x1F80)) = 0x4000; drain();
    printf("K kyonb-set %08lx\n", (unsigned long)R32(REG(0x1F80)));
    drain(); R32(REG(0x1F80)) = 0; drain();
    printf("K kyonb-clear %08lx\n", (unsigned long)R32(REG(0x1F80)));
    /* 0x3C00-0x3FFC: storage of its own, or the program area again? */
    drain(); R32(REG(0x3400)) = 0x1234; drain(); R32(REG(0x3C00)) = 0; drain();
    printf("P 3400-after-3c00-write %08lx\n", (unsigned long)R32(REG(0x3400)));
    drain(); R32(REG(0x3C00)) = 0x5678; drain();
    printf("P 3c00 %08lx 3400 %08lx 3800 %08lx\n", (unsigned long)R32(REG(0x3C00)), (unsigned long)R32(REG(0x3400)),
           (unsigned long)R32(REG(0x3800)));
    drain(); R32(REG(0x3400)) = 0; drain(); R32(REG(0x3C00)) = 0; drain();
    out_flush();

    /* Byte and halfword writes over a background. */
    {
        static const struct { const char *name; uint32_t a, bg; } t[] = {
            { "ram", RAM(0x180100), 0x11223344u }, { "pan", REG(0x1F80 + 0x24), 0x1122u }, { "flv0", REG(0x1F80 + 0x2C), 0x1122u },
        };
        for(unsigned i = 0; i < 3; i++)
            for(int rep = 0; rep < 2; rep++) {
                for(int lane = 0; lane < 4; lane++) {
                    drain(); R32(t[i].a) = t[i].bg; drain();
                    R8(t[i].a + lane) = 0xA5; drain();
                    printf("B %s w8 %d %08lx\n", t[i].name, lane, (unsigned long)R32(t[i].a));
                }
                for(int lane = 0; lane < 4; lane += 2) {
                    drain(); R32(t[i].a) = t[i].bg; drain();
                    R16(t[i].a + lane) = 0x0BCD; drain();
                    printf("B %s w16 %d %08lx\n", t[i].name, lane, (unsigned long)R32(t[i].a));
                }
                drain(); R32(t[i].a) = 0; drain();
            }
    }
    out_flush();

    /* Which writes keep the AICA's buffer busy. */
    static const uint32_t offs[] = { 0x2800, 0x2810, 0x2814, 0x3300, 0x4500, 0x4580, 0x45bc };
    for(unsigned i = 0; i < sizeof offs / sizeof offs[0]; i++) { stall(offs[i]); out_flush(); }
    for(uint32_t off = 0x45C0; off < 0x4600; off += 4) { stall(off); out_flush(); }
    drain(); R32(REG(0x2800)) = r2800; drain();
    printf("X done\n");
    out_flush();
    return 0;
}
