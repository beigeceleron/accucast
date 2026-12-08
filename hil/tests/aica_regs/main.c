/* aica_regs: the AICA's register block and sound RAM as the SH-4 sees them, with the
 * sound CPU held in reset (spu_disable) and the master volume at 0.
 *
 *  S <off> <value>              every word of 0x2800-0x2FFC as found (after dcload-ip and
 *                               KOS start-up), and channel 0's and 0x2000-0x2044's
 *  W <off> <orig> <ffff> <0> <ffffffff> <5a5a>
 *                               a 32-bit write of each pattern (bits that would start
 *                               something left out: see mask()) and the 32-bit read after
 *                               it, for channels 0 and 63, 0x2000-0x2044, 0x2800-0x28BC,
 *                               0x2C00; then the word is put back
 *  D <first> <last> <ffff> <0> <ffffffff> <5a5a>
 *                               the same for the DSP block 0x3000-0x45FC, one line per run
 *                               of words that answered alike (offsets from 0x00700000)
 *  B <what> <value>             8- and 16-bit accesses to registers and sound RAM
 *  M <address> <value> <isterr> mirrors of the register block and sound RAM
 *  T <what> n <n> min <c> max <c> sum <c>   CPU cycles (performance counter 0) per access
 *  F <what> <step> <cycle> <ffst>          SB_FFST (0x005F688C) traced after writes
 *  C <event> <cycle>            the AICA's sample clock: when MCIPD bit 10 (sample) and
 *                               bit 6 (timer A, TACTL 0) are seen set, polled
 *  I <what> <value>             interrupt lines: ISTEXT bit 1 against MCIEB/MCIPD
 *
 *   dc-tool-ip -t $DC_IP -x aica_regs.elf | grep '^[SWDBMTFCI] '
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
#define ISTERR R32(0xA05F6908u)
#define CYC R32(0xFF100008u) /* performance counter 0, low word: KOS counts CPU cycles there */

/* Output is collected here and sent at the end in large writes: thousands of small
 * dcload console writes stalled the link twice (at different points). */
static char out_buf[512 * 1024];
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

/* Progress, for a run that hangs: uncached RAM 0x0CF00000 (phase, offset, FFST). */
#define MARK(ph, off) (R32(0xACF00000u) = (ph), R32(0xACF00004u) = (off))
/* Bounded: a wait that never ends is counted (and its FFST kept), not spun forever. */
static uint32_t stuck_n, stuck_ffst, stuck_where;
static uint32_t where;
static void fifo_wait(void) {
    for(uint32_t i = 0; i < 2000000u; i++)
        if(!(FFST & 0x31)) return;
    stuck_n++;
    stuck_ffst = FFST;
    stuck_where = where;
}
static uint32_t rd(uint32_t off) {
    where = off;
    MARK(1, off);
    fifo_wait();
    return R32(REG(off));
}
static void wr(uint32_t off, uint32_t v) {
    where = 0x10000 | off;
    MARK(2, off);
    fifo_wait();
    R32(REG(off)) = v;
    fifo_wait();
}

/* Bits a sweep may set at this offset: none that start a DMA, select an IC test mode,
 * shut the SH-4 out of sound RAM or release the sound CPU. */
static uint32_t mask(uint32_t off) {
    switch(off) {
        case 0x2804: return 0xFFFF7FFFu; /* TESTB0 */
        case 0x2880: return 0xFFFFFF07u; /* TSCD, T (IC test), MRWINH bit 3 (SH-4 access) */
        case 0x288C: return 0xFFFFFFFEu; /* DEXE */
        default:
            if(off < 0x2000 && (off & 0x7F) == 0) return 0xFFFFBFFFu; /* KYONB: nothing keyed on */
            return 0xFFFFFFFFu;
    }
}

static const uint32_t pats[4] = { 0xFFFFu, 0x0000u, 0xFFFFFFFFu, 0x5A5Au };

static void sweep(uint32_t off, uint32_t got[4]) {
    uint32_t orig = rd(off);
    for(int p = 0; p < 4; p++) {
        uint32_t v = pats[p] & mask(off);
        if(off == 0x2C00) v = (v & ~0x0301u) | (orig & 0x0300u) | 1u; /* keep the video bits, ARM in reset */
        wr(off, v);
        got[p] = rd(off);
    }
    wr(off, orig);
}

static void sweep_print(uint32_t off) {
    uint32_t orig = rd(off), g[4];
    sweep(off, g);
    printf("W %04lx %08lx %08lx %08lx %08lx %08lx\n", (unsigned long)off, (unsigned long)orig, (unsigned long)g[0],
           (unsigned long)g[1], (unsigned long)g[2], (unsigned long)g[3]);
}

/* ---- timing ---- */

typedef struct { uint32_t n, min, max, sum; } stat_t;
static void stat_add(stat_t *s, uint32_t c) {
    if(!s->n || c < s->min) s->min = c;
    if(c > s->max) s->max = c;
    s->sum += c;
    s->n++;
}
static void stat_print(const char *what, const stat_t *s) {
    printf("T %s n %lu min %lu max %lu sum %lu\n", what, (unsigned long)s->n, (unsigned long)s->min, (unsigned long)s->max,
           (unsigned long)s->sum);
}

static void time_reads(const char *what, uint32_t addr) {
    stat_t s = { 0 };
    int old = irq_disable();
    for(int i = 0; i < 64; i++) {
        fifo_wait();
        uint32_t c0 = CYC;
        (void)R32(addr);
        uint32_t c1 = CYC;
        stat_add(&s, c1 - c0);
    }
    irq_restore(old);
    stat_print(what, &s);
}

#define TRACE 48
static uint32_t tc[TRACE], tv[TRACE];

/* n back-to-back 32-bit writes (to one register, or n consecutive RAM words), timed, then
 * SB_FFST traced until it has read 0 three times running. */
static void time_writes(const char *what, uint32_t addr, uint32_t step, int n) {
    int old = irq_disable();
    fifo_wait();
    uint32_t c0 = CYC;
    for(int i = 0; i < n; i++) R32(addr + step * i) = 0x1FF8u - 8u * i;
    uint32_t c1 = CYC;
    int k = 0, zeros = 0;
    while(k < TRACE && zeros < 3) {
        tv[k] = FFST;
        tc[k] = CYC - c0;
        zeros = tv[k] & 0x31 ? 0 : zeros + 1;
        k++;
    }
    fifo_wait();
    uint32_t c2 = CYC;
    irq_restore(old);
    printf("T %s-x%d issue %lu drained %lu\n", what, n, (unsigned long)(c1 - c0), (unsigned long)(c2 - c0));
    if(n == 1 || n == 8 || n == 9 || n == 16)
        for(int i = 0; i < k; i++)
            printf("F %s-x%d %d %lu %08lx\n", what, n, i, (unsigned long)tc[i], (unsigned long)tv[i]);
}

/* One store-queue burst of 32 bytes to sound RAM 0x00980000, as KOS uploads. */
static void time_sq(void) {
    volatile uint32_t *sq = (volatile uint32_t *)0xE0000000u; /* QACR0 picks area 0 */
    int old = irq_disable();
    R32(0xFF000038u) = 0; /* QACR0: (0x00980000 >> 24) & 0x1C */
    for(int i = 0; i < 8; i++) sq[i] = 0xC0DE0000u + i;
    fifo_wait();
    uint32_t c0 = CYC;
    __asm__ volatile("pref @%0" : : "r"((uint32_t)0xE0000000u | (0x00980000u & 0x03FFFFE0u)) : "memory");
    uint32_t c1 = CYC;
    int k = 0, zeros = 0;
    while(k < TRACE && zeros < 3) {
        tv[k] = FFST;
        tc[k] = CYC - c0;
        zeros = tv[k] & 0x31 ? 0 : zeros + 1;
        k++;
    }
    fifo_wait();
    uint32_t c2 = CYC;
    irq_restore(old);
    printf("T sq-x1 issue %lu drained %lu\n", (unsigned long)(c1 - c0), (unsigned long)(c2 - c0));
    for(int i = 0; i < k; i++) printf("F sq-x1 %d %lu %08lx\n", i, (unsigned long)tc[i], (unsigned long)tv[i]);
    int bad = 0;
    for(int i = 0; i < 8; i++) bad += R32(RAM(0x180000 + 4 * i)) != 0xC0DE0000u + i;
    printf("B sq-data-bad %d\n", bad);
}

/* ---- the sample clock ---- */

#define CLK 600
static uint32_t ce[CLK], cc[CLK];

static void clock_run(void) {
    /* Timer A counts every sample (TACTL 0) from 0; pending bits are cleared first. Polled,
     * not taken as interrupts: MCIEB stays 0. */
    wr(0x28BC, 0x7FF);
    wr(0x2890, 0x0000);
    wr(0x28BC, 0x7FF);
    int old = irq_disable();
    int k = 0;
    uint32_t last = CYC;
    /* 512 sample edges first (bit 10), then timer A overflows (bit 6) for about 1.5 s. */
    while(k < 512) {
        uint32_t p = R32(REG(0x28B8));
        if(p & 0x400) {
            cc[k] = CYC;
            R32(REG(0x28BC)) = 0x400;
            ce[k++] = 10;
        }
        if(CYC - last > 400000000u) break;
    }
    R32(REG(0x28BC)) = 0x40;
    while(k < CLK) {
        uint32_t p = R32(REG(0x28B8));
        if(p & 0x40) {
            cc[k] = CYC;
            R32(REG(0x28BC)) = 0x40;
            ce[k++] = 6;
        }
        if(CYC - last > 0x7FFFFFFFu) break;
    }
    irq_restore(old);
    for(int i = 0; i < k; i++) printf("C %lu %lu\n", (unsigned long)ce[i], (unsigned long)cc[i]);
}

int main(void) {
    spu_disable(); /* ARM in reset, channels keyed off */
    uint32_t r2800 = rd(0x2800);
    wr(0x2800, r2800 & ~0xFu); /* MVOL 0 */

    /* As found. */
    for(uint32_t off = 0x2800; off < 0x3000; off += 4) printf("S %04lx %08lx\n", (unsigned long)off, (unsigned long)rd(off));
    for(uint32_t off = 0x0000; off < 0x0080; off += 4) printf("S %04lx %08lx\n", (unsigned long)off, (unsigned long)rd(off));
    for(uint32_t off = 0x2000; off < 0x2048; off += 4) printf("S %04lx %08lx\n", (unsigned long)off, (unsigned long)rd(off));
    printf("S 2800-before-mute %08lx\n", (unsigned long)r2800);
    out_flush();

    /* Interrupt line to the SH-4: MCIPD bit 5 (written by a CPU), enabled or not. */
    wr(0x28B4, 0);
    wr(0x28BC, 0x7FF);
    printf("I idle istext %08lx mcipd %08lx\n", (unsigned long)ISTEXT, (unsigned long)rd(0x28B8));
    wr(0x28B8, 0x20);
    printf("I pd5 istext %08lx mcipd %08lx\n", (unsigned long)ISTEXT, (unsigned long)rd(0x28B8));
    wr(0x28B4, 0x20);
    printf("I pd5-eb5 istext %08lx mcipd %08lx mcieb %08lx\n", (unsigned long)ISTEXT, (unsigned long)rd(0x28B8),
           (unsigned long)rd(0x28B4));
    wr(0x28BC, 0x20);
    printf("I cleared istext %08lx mcipd %08lx\n", (unsigned long)ISTEXT, (unsigned long)rd(0x28B8));
    wr(0x28B4, 0x400);
    printf("I eb10 istext %08lx mcipd %08lx\n", (unsigned long)ISTEXT, (unsigned long)rd(0x28B8));
    wr(0x28B4, 0);
    printf("I eb0 istext %08lx mcipd %08lx\n", (unsigned long)ISTEXT, (unsigned long)rd(0x28B8));
    wr(0x28BC, 0x7FF);
    /* The same on the ARM's side (SCIPD), which the SH-4 can also write. */
    wr(0x28A4, 0x7FF);
    printf("I scipd-idle %08lx\n", (unsigned long)rd(0x28A0));
    wr(0x28A0, 0x20);
    printf("I scipd-pd5 %08lx\n", (unsigned long)rd(0x28A0));
    wr(0x28A4, 0x7FF);
    printf("I scipd-cleared %08lx\n", (unsigned long)rd(0x28A0));
    out_flush();

    /* Read-back sweeps. */
    for(uint32_t off = 0x0000; off < 0x0080; off += 4) sweep_print(off);
    for(uint32_t off = 0x1F80; off < 0x2000; off += 4) sweep_print(off);
    for(uint32_t off = 0x2000; off < 0x2048; off += 4) sweep_print(off);
    for(uint32_t off = 0x2800; off < 0x28C0; off += 4) sweep_print(off);
    sweep_print(0x2C00);
    printf("W 2d00-read %08lx 2d04-read %08lx\n", (unsigned long)rd(0x2D00), (unsigned long)rd(0x2D04));
    out_flush();
    wr(0x28A4, 0x7FF);
    wr(0x289C, 0);
    wr(0x28BC, 0x7FF);
    wr(0x28B4, 0);
    {
        uint32_t first = 0x3000, prev[4] = { 0 }, g[4];
        for(uint32_t off = 0x3000; off <= 0x4600; off += 4) {
            int end = off == 0x4600;
            if(!end) sweep(off, g);
            if(off == 0x3000) {
                for(int p = 0; p < 4; p++) prev[p] = g[p];
                continue;
            }
            if(end || g[0] != prev[0] || g[1] != prev[1] || g[2] != prev[2] || g[3] != prev[3]) {
                printf("D %04lx %04lx %08lx %08lx %08lx %08lx\n", (unsigned long)first, (unsigned long)(off - 4),
                       (unsigned long)prev[0], (unsigned long)prev[1], (unsigned long)prev[2], (unsigned long)prev[3]);
                first = off;
                for(int p = 0; p < 4; p++) prev[p] = g[p];
            }
        }
    }

    out_flush();
    /* Access widths. Channel 63's FLV0 (+0x2C, 13 bits) and DIPAN/DISDL (+0x24), and RAM. */
    {
        static const struct { const char *name; uint32_t a; } t[] = {
            { "flv0", REG(0x1F80 + 0x2C) }, { "pan", REG(0x1F80 + 0x24) }, { "ram", RAM(0x180100) },
        };
        for(unsigned i = 0; i < 3; i++) {
            uint32_t a = t[i].a;
            for(int lane = 0; lane < 4; lane++) {
                fifo_wait(); R32(a) = 0; fifo_wait();
                R8(a + lane) = 0xA5; fifo_wait();
                printf("B %s w8+%d %08lx\n", t[i].name, lane, (unsigned long)R32(a));
            }
            for(int lane = 0; lane < 4; lane += 2) {
                fifo_wait(); R32(a) = 0; fifo_wait();
                R16(a + lane) = 0x1BCD; fifo_wait();
                printf("B %s w16+%d %08lx\n", t[i].name, lane, (unsigned long)R32(a));
            }
            fifo_wait(); R32(a) = 0x12345678u; fifo_wait();
            printf("B %s r32 %08lx r16 %04x %04x r8 %02x %02x %02x %02x\n", t[i].name, (unsigned long)R32(a),
                   R16(a), R16(a + 2), R8(a), R8(a + 1), R8(a + 2), R8(a + 3));
            fifo_wait(); R32(a) = 0; fifo_wait();
        }
    }

    out_flush();
    /* Timing, the sound CPU in reset. */
    {
        int old = irq_disable();
        stat_t s = { 0 };
        for(int i = 0; i < 64; i++) {
            uint32_t c0 = CYC;
            uint32_t c1 = CYC;
            stat_add(&s, c1 - c0);
        }
        irq_restore(old);
        stat_print("empty", &s);
    }
    time_reads("rd-common", REG(0x2800));
    time_reads("rd-chan", REG(0x1F80 + 0x2C));
    time_reads("rd-coef", REG(0x3000));
    time_reads("rd-temp", REG(0x4000));
    time_reads("rd-ram", RAM(0x180000));
    time_reads("rd-rtc", 0xA0710004u);
    time_reads("rd-sbrev", 0xA05F689Cu);
    for(int n = 1; n <= 16; n++) time_writes("wr-chan", REG(0x1F80 + 0x2C), 0, n);
    for(int n = 1; n <= 16; n++) time_writes("wr-ram", RAM(0x180200), 4, n);
    time_sq();

    out_flush();
    /* The same reads with the sound CPU running "b ." at 0 (0xEAFFFFFE). */
    fifo_wait(); R32(RAM(0)) = 0xEAFFFFFEu; fifo_wait();
    spu_enable();
    wr(0x2800, r2800 & ~0xFu); /* spu_enable's channel reset puts MVOL back */
    time_reads("arm-rd-common", REG(0x2800));
    time_reads("arm-rd-ram", RAM(0x180000));
    for(int n = 1; n <= 16; n *= 2) time_writes("arm-wr-ram", RAM(0x180200), 4, n);
    spu_disable();
    wr(0x2800, r2800 & ~0xFu);

    out_flush();
    /* Mirrors: a word in sound RAM and a register, seen at other addresses. */
    {
        fifo_wait(); R32(RAM(0x1000)) = 0x600DF00Du; fifo_wait();
        wr(0x1F80 + 0x2C, 0x1238);
        static const uint32_t m[] = { 0xA0801000u, 0xA0A01000u, 0xA0C01000u, 0xA0E01000u, 0xA2801000u,
                                      0xA0701FACu, 0xA0709FACu, 0xA0711FACu, 0xA2701FACu };
        for(unsigned i = 0; i < sizeof m / sizeof m[0]; i++) {
            uint32_t e0 = ISTERR;
            fifo_wait();
            uint32_t v = R32(m[i]);
            fifo_wait();
            uint32_t e1 = ISTERR;
            printf("M %08lx %08lx %08lx %08lx\n", (unsigned long)(m[i] & 0x1FFFFFFFu), (unsigned long)v, (unsigned long)e0,
                   (unsigned long)e1);
            ISTERR = e1 & ~e0;
        }
        wr(0x1F80 + 0x2C, 0);
    }

    clock_run();
    out_flush();
    wr(0x28BC, 0x7FF);
    wr(0x2800, r2800);
    printf("I fifo-stuck %lu ffst %08lx where %08lx\n", (unsigned long)stuck_n, (unsigned long)stuck_ffst, (unsigned long)stuck_where);
    printf("I done istext %08lx\n", (unsigned long)ISTEXT);
    out_flush();
    return 0;
}
