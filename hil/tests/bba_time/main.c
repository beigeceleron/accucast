/* bba_time: how long the Broadband Adapter takes, for the emulator's model. The program takes
 * the chip over from dcload-ip (soft reset, its own set-up), measures with interrupts off, and
 * hands it back (soft reset, dcload's set-up, and dcload's ring and descriptor positions, found
 * in its memory by the MAC address, set to 0). Frames go through the RTL8139C's internal
 * loopback except in section W, where they go out addressed to the console itself.
 *
 * Times are CPU cycles (performance counter 1). Events are seen on Holly's external interrupt
 * status (SB_ISTEXT bit 3, one read about 18 cycles) with one interrupt let through the mask,
 * so nothing touches G2 or PCI meanwhile; the P lines poll one chip register instead.
 *
 *   A <what> <n> <cycles> [<cycles with a read of the same place after>]   n accesses in a row
 *   M <dir 0=to G2> <G2 address> <bytes> <cycles> x3                       G2 DMA, channel 1
 *   R <cycles until CMD.RST reads 0> <reads>                               soft reset
 *   S <before|after> <offset> <16 bytes>                                   registers round a reset
 *   T ...                                                                  the chip's timer
 *   L <cfg> <size> tok <cycles x3> rok <cycles x3>                         one loopback frame
 *   P <cfg> <size> <register> <cycles>:<value> ...                         changes of a register
 *   B ...                                                                  four frames queued
 *   E ...                                                                  ring empty bit and CAPR
 *   O ...                                                                  ring overflow
 *   F ...                                                                  what frames are accepted
 *   C ...                                                                  accesses during a frame
 *   K ...                                                                  the link
 *   Q ...                                                                  as P, on the wire
 *   W <size> tok <cycles x3>                                               one frame on the wire
 * SECTIONS (-DSECTIONS=...) picks some of them by letter.
 * The log stays in memory ("D <address> <size>"): hil/tools/bba_time.sh gets it.
 */
#include <kos.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#define G2B(o) (*(volatile uint8_t *)(0xA1000000 + (o)))
#define G2W(o) (*(volatile uint16_t *)(0xA1000000 + (o)))
#define G2L(o) (*(volatile uint32_t *)(0xA1000000 + (o)))
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
#define CTR() R32(0xFF100008)
#define ISTEXT R32(0xA05F6904)
#define ISTNRM R32(0xA05F6900)
#define EXT_BBA 8

#define IDR 0x1700
#define MAR 0x1708
#define TSD(k) (0x1710 + 4 * (k))
#define TSAD(k) (0x1720 + 4 * (k))
#define RBSTART 0x1730
#define ERSR 0x1736
#define CMD 0x1737
#define CAPR 0x1738
#define CBR 0x173A
#define IMR 0x173C
#define ISR 0x173E
#define TCR 0x1740
#define RCR 0x1744
#define TCTR 0x1748
#define MPC 0x174C
#define TIMERINT 0x1754
#define SRAM 0x840000
#define TXBUF(k) (SRAM + 0x6000 + 0x800 * (k))

#define ROK 1
#define TOK 4
#define TCR_WIRE 0x03000100
#define TCR_LOOP 0x03060100
#define RCR_DC 0x0000498A /* dcload-ip's: no wrap, 16K, 32-byte bursts, 64-byte threshold, AB APM */

static char logbuf[200 * 1024] __attribute__((aligned(32)));
static int logn;
static void LOG(const char *f, ...) {
    if(logn > (int)sizeof logbuf - 400) return;
    va_list a;
    va_start(a, f);
    logn += vsnprintf(logbuf + logn, 400, f, a);
    va_end(a);
}
#define UL(x) ((unsigned long)(x))

static uint8_t mac[6];
static int txk;
#define STR_(x) #x
#define STR(x) STR_(x)
#ifdef SECTIONS_RAW /* unquoted: kos-cc mangles quoted -D strings */
#define SECTIONS STR(SECTIONS_RAW)
#else
#define SECTIONS ""
#endif
static uint32_t ram[4096] __attribute__((aligned(32)));

static void spin(uint32_t c) { uint32_t s = CTR(); while(CTR() - s < c) {} }

static int reset_chip(void) {
    G2B(CMD) = 0x10;
    int n = 0;
    while((G2B(CMD) & 0x10) && n < 1000000) n++;
    return n;
}

static void setup(uint32_t tcr, uint32_t rcr) {
    reset_chip();
    G2L(RBSTART) = 0x01840000;
    for(int k = 0; k < 4; k++) G2L(TSAD(k)) = 0x01846000 + 0x800 * k;
    G2W(IMR) = 0;
    G2B(CMD) = 0x0C;
    G2L(RCR) = rcr;
    G2L(TCR) = tcr;
    G2L(MAR) = 0;
    G2L(MAR + 4) = 0;
    /* The receiver hears the loopback some tens of milliseconds after it is switched on. */
    if(tcr & 0x60000) spin(20000000);
    G2W(ISR) = 0xFFFF;
    G2L(MPC) = 0;
    txk = 0;
    spin(20000);
}

/* A frame for `dest` in every transmit buffer. */
static void frames(const uint8_t *dest) {
    for(int k = 0; k < 4; k++) {
        uint32_t w[4];
        uint8_t *b = (uint8_t *)w;
        memcpy(b, dest, 6);
        memcpy(b + 6, mac, 6);
        b[12] = 0x88; b[13] = 0xB5; b[14] = k; b[15] = 0; /* the local experimental EtherType */
        for(int i = 0; i < 4; i++) G2L(TXBUF(k) + 4 * i) = w[i];
        for(int i = 16; i < 0x800; i += 4) G2L(TXBUF(k) + i) = 0x01010101u * k + i;
    }
}

static void wait_g2(void) { while(R32(0xA05F688C) & 0x20) {} (void)G2L(SRAM); }

/* Hand descriptor txk (`size` | threshold bits) to the chip. */
static inline void go(uint32_t tsd) { G2L(TSD(txk)) = tsd; txk = (txk + 1) & 3; }

static void drain(void) {
    /* The frame is over; empty the ring as dcload-ip does. */
    spin(4000);
    G2W(CAPR) = G2W(CBR) - 16;
    G2W(ISR) = 0xFFFF;
}

/* Cycles from the descriptor's write to interrupt `bit` at Holly (0: never). */
static uint32_t event(uint32_t tsd, uint16_t bit) {
    G2W(ISR) = 0xFFFF;
    G2W(IMR) = bit;
    wait_g2();
    if(ISTEXT & EXT_BBA) {
        G2W(IMR) = 0;
        return 1;
    }
    uint32_t s = CTR(), t;
    go(tsd);
    do { t = CTR() - s; } while(!(ISTEXT & EXT_BBA) && t < 2000000);
    uint32_t r = ISTEXT & EXT_BBA ? t : 0;
    G2W(IMR) = 0;
    spin(4 * 40000);
    return r;
}

static void access_costs(void) {
#define RD(name, T, off, step) do { for(int r = 0; r < 2; r++) { \
        volatile T *p = (volatile T *)(0xA1000000 + (off)); uint32_t s = CTR(); \
        for(int i = 0; i < 64; i++) (void)p[(i & 15) * (step)]; \
        uint32_t e = CTR() - s; LOG("A " name " 64 %lu\n", UL(e)); } } while(0)
#define WR(name, T, off, step) do { static const int ns[] = {1, 2, 3, 4, 6, 8, 16, 64}; \
        for(unsigned q = 0; q < 8; q++) { int n = ns[q]; uint32_t e[2]; \
        for(int r = 0; r < 2; r++) { \
            volatile T *p = (volatile T *)(0xA1000000 + (off)); wait_g2(); spin(2000); \
            uint32_t s = CTR(); \
            for(int i = 0; i < n; i++) p[(i & 15) * (step)] = (T)i; \
            if(r) { (void)*p; } \
            e[r] = CTR() - s; } \
        LOG("A " name " %d %lu %lu\n", n, UL(e[0]), UL(e[1])); } } while(0)
    
    RD("gaps_r32", uint32_t, 0x141C, 0);
    RD("gaps_r16", uint16_t, 0x141C, 0);
    RD("gaps_r8", uint8_t, 0x141C, 0);
    RD("pci_r32", uint32_t, 0x1600, 0);
    RD("rtl_r32", uint32_t, MAR, 0);
    RD("rtl_r16", uint16_t, MAR, 0);
    RD("rtl_r8", uint8_t, MAR, 0);
    RD("sram_r32", uint32_t, SRAM, 1);
    RD("sram_r16", uint16_t, SRAM, 1);
    RD("sram_r8", uint8_t, SRAM, 1);
    RD("window_r32", uint32_t, SRAM + 0x8000, 1);
    WR("gaps_w32", uint32_t, 0x141C, 0);
    G2L(0x141C) = 0x41474553;
    WR("rtl_w32", uint32_t, MAR, 0);
    WR("rtl_w16", uint16_t, MAR, 0);
    WR("rtl_w8", uint8_t, MAR, 0);
    WR("sram_w32", uint32_t, SRAM, 1);
    WR("sram_w16", uint16_t, SRAM, 1);
    WR("sram_w8", uint8_t, SRAM, 1);
    WR("window_w32", uint32_t, SRAM + 0x8000, 1);
    /* Lines: read through the cache, written back from it, and from the store queues. */
    static const int ls[] = {1, 2, 3, 4, 8, 16, 48};
    for(unsigned q = 0; q < sizeof ls / sizeof ls[0]; q++) {
        int n = ls[q];
        uint32_t e[4];
        uintptr_t base = 0x81840000;
        for(int i = 0; i < 48; i++) __asm__ volatile("ocbi @%0" : : "r"(base + 32 * i) : "memory");
        wait_g2(); spin(2000);
        uint32_t s = CTR();
        for(int i = 0; i < n; i++) (void)R32(base + 32 * i);
        e[0] = CTR() - s;
        for(int i = 0; i < 48; i++) __asm__ volatile("ocbi @%0" : : "r"(base + 32 * i) : "memory");
        wait_g2(); spin(2000);
        s = CTR();
        for(int i = 0; i < n; i++) for(int j = 0; j < 8; j++) (void)R32(base + 32 * i + 4 * j);
        e[1] = CTR() - s;
        for(int i = 0; i < 48; i++) __asm__ volatile("ocbi @%0" : : "r"(base + 32 * i) : "memory");
        wait_g2(); spin(2000);
        s = CTR();
        for(int i = 0; i < n; i++)
            __asm__ volatile("movca.l r0,@%0\n\tocbwb @%0" : : "r"(base + 32 * i) : "r0", "memory");
        e[2] = CTR() - s;
        (void)G2L(SRAM + 0x1F00);
        e[3] = CTR() - s;
        for(int i = 0; i < 48; i++) __asm__ volatile("ocbi @%0" : : "r"(base + 32 * i) : "memory");
        LOG("A line_fill %d %lu\nA line_read %d %lu\nA line_writeback %d %lu %lu\n", n, UL(e[0]), n, UL(e[1]), n,
            UL(e[2]), UL(e[3]));
        R32(0xFF000038) = 0;
        R32(0xFF00003C) = 0;
        for(int i = 0; i < 16; i++) R32(0xE0000000 + 4 * i) = i;
        wait_g2(); spin(2000);
        s = CTR();
        for(int i = 0; i < n; i++) __asm__ volatile("pref @%0" : : "r"(0xE1840000 + 32 * i) : "memory");
        e[0] = CTR() - s;
        (void)G2L(SRAM + 0x1F00);
        LOG("A store_queue %d %lu %lu\n", n, UL(e[0]), UL(CTR() - s));
    }
}

static void dma(void) {
    R32(0xA05F78BC) = 0x4659007F; /* any system RAM address, as KOS sets it */
    static const uint32_t sizes[] = {32, 64, 128, 256, 512, 1024, 1536, 4096, 16384};
#define D(o) R32(0xA05F7820 + (o))
    for(int dir = 0; dir < 2; dir++)
        for(int win = 0; win < 2; win++)
            for(unsigned q = 0; q < sizeof sizes / sizeof sizes[0]; q++) {
                uint32_t n = sizes[q], c[3], bad = 0;
                uint32_t g2 = 0x01840000 + (win ? 0x8000 : 0);
                volatile uint32_t *m = (volatile uint32_t *)((uintptr_t)ram | 0xA0000000);
                for(int r = 0; r < 3; r++) {
                    for(uint32_t i = 0; i < n; i += 4) {
                        m[i / 4] = dir ? 0 : i * 77 + r;
                        G2L(SRAM + i) = dir ? i * 99 + r : 0;
                    }
                    wait_g2();
                    ISTNRM = 1 << 16;
                    D(0x00) = g2; D(0x04) = (uintptr_t)ram & 0x1FFFFFE0; D(0x08) = n | 0x80000000;
                    D(0x0C) = dir; D(0x10) = 0; D(0x14) = 1;
                    uint32_t s = CTR(), t;
                    D(0x18) = 1;
                    do { t = CTR() - s; } while(!(ISTNRM & (1 << 16)) && t < 40000000);
                    c[r] = t;
                    ISTNRM = 1 << 16;
                    for(uint32_t i = 0; i < n; i += 4)
                        bad += dir ? m[i / 4] != i * 99 + r : G2L(SRAM + i) != i * 77 + r;
                }
                LOG("M %d %08lx %lu %lu %lu %lu bad %lu\n", dir, UL(g2), UL(n), UL(c[0]), UL(c[1]), UL(c[2]), UL(bad));
            }
}

static void regs(const char *when) {
    static uint8_t b[256];
    for(int i = 0; i < 256; i++) b[i] = G2B(0x1700 + i);
    memset(b, 0, 6); /* the console's own address stays out of the log */
    for(int o = 0; o < 0xE0; o += 16) {
        LOG("S %s %02x", when, o);
        for(int i = 0; i < 16; i++) LOG(" %02x", b[o + i]);
        LOG("\n");
    }
}

static void soft_reset(void) {
    for(int r = 0; r < 8; r++) {
        uint32_t s = CTR();
        int n = reset_chip();
        LOG("R %lu %d\n", UL(CTR() - s), n);
        spin(r * 1000);
    }
    setup(TCR_LOOP, RCR_DC);
    G2L(MAR) = 0x12345678; G2L(MAR + 4) = 0x9ABCDEF0;
    G2W(IMR) = 0x0010;
    G2L(TIMERINT) = 0x13579BDF;
    G2W(0x175C) = 0x1234;
    frames(mac);
    wait_g2();
    go(300); spin(100000); go(70); spin(100000);
    regs("before");
    G2B(CMD) = 0x10;
    spin(20000);
    regs("after");
    G2L(TIMERINT) = 0;
}

static void timer(void) {
    setup(TCR_LOOP, RCR_DC);
    for(int r = 0; r < 3; r++) {
        G2L(TCTR) = 0;
        uint32_t s = CTR(), a = G2L(TCTR), sa = CTR();
        spin(100000000);
        uint32_t b = G2L(TCTR), sb = CTR();
        LOG("T count first %lu at %lu, %lu ticks in %lu cycles\n", UL(a), UL(sa - s), UL(b - a), UL(sb - sa));
    }
    static const uint32_t ts[] = {1, 100, 1000, 10000, 1000000};
    for(unsigned q = 0; q < 5; q++) {
        uint32_t c[3];
        for(int r = 0; r < 3; r++) {
            G2L(TIMERINT) = 0;
            G2W(ISR) = 0xFFFF;
            G2W(IMR) = 0x4000;
            G2L(TIMERINT) = ts[q];
            wait_g2();
            uint32_t s = CTR(), t;
            G2L(TCTR) = 0;
            /* It may be up already when the timer's last value passed it. */
            G2W(ISR) = 0x4000;
            do { t = CTR() - s; } while(!(ISTEXT & EXT_BBA) && t < 20000000);
            c[r] = t;
            G2W(IMR) = 0;
        }
        LOG("T interrupt at %lu: %lu %lu %lu isr %04x tctr %lu\n", UL(ts[q]), UL(c[0]), UL(c[1]), UL(c[2]), G2W(ISR),
            UL(G2L(TCTR)));
    }
    G2L(TIMERINT) = 0;
}

static const struct { const char *name; uint32_t tcr, rcr, thr; } cfgs[] = {
    {"dcload", TCR_LOOP, RCR_DC, 2 << 16},
    {"thr0", TCR_LOOP, RCR_DC, 0},
    {"thr2016", TCR_LOOP, RCR_DC, 63 << 16},
    {"txburst16", TCR_LOOP & ~0x700, RCR_DC, 2 << 16},
    {"txburst2048", TCR_LOOP | 0x600, RCR_DC, 2 << 16},
    {"txburst2048thr2016", TCR_LOOP | 0x600, RCR_DC, 63 << 16},
    {"rxburstmax", TCR_LOOP, RCR_DC | 0x600, 2 << 16},
    {"rxthrall", TCR_LOOP, RCR_DC | 0xE000, 2 << 16},
    {"rxthr16", TCR_LOOP, RCR_DC & ~0xE000, 2 << 16},
    /* The whole frame read before it is sent: the transmitter is off the bus while the receiver
     * is on it. */
    {"whole,rx16", TCR_LOOP, RCR_DC & ~0x700, 63 << 16},
    {"whole,rx32,all", TCR_LOOP, RCR_DC | 0xE000, 63 << 16},
    {"whole,rx256,all", TCR_LOOP, (RCR_DC & ~0x700) | 0x400 | 0xE000, 63 << 16},
    {"whole,rxmax,all", TCR_LOOP, RCR_DC | 0x700 | 0xE000, 63 << 16},
    {"whole,rxmax,16", TCR_LOOP, (RCR_DC & ~0xE000) | 0x700, 63 << 16},
    {"whole,tx64", (TCR_LOOP & ~0x700) | 0x200, RCR_DC, 63 << 16},
    {"whole,tx128", (TCR_LOOP & ~0x700) | 0x300, RCR_DC, 63 << 16},
    {"whole,tx256", (TCR_LOOP & ~0x700) | 0x400, RCR_DC, 63 << 16},
    {"kos", 0x00060600, 0x00000E8A, 0},
};
#define CFGS (sizeof cfgs / sizeof cfgs[0])

static void loop_frames(void) {
    static const int sizes[] = {60, 64, 100, 128, 256, 512, 1024, 1514};
    for(unsigned c = 0; c < CFGS; c++)
        for(unsigned q = 0; q < 8; q++) {
            uint32_t t[2][3];
            setup(cfgs[c].tcr, cfgs[c].rcr);
            frames(mac);
            for(int r = 0; r < 3; r++) {
                t[0][r] = event(sizes[q] | cfgs[c].thr, TOK);
                drain();
                t[1][r] = event(sizes[q] | cfgs[c].thr, ROK);
                drain();
            }
            LOG("L %s %d tok %lu %lu %lu rok %lu %lu %lu\n", cfgs[c].name, sizes[q], UL(t[0][0]), UL(t[0][1]),
                UL(t[0][2]), UL(t[1][0]), UL(t[1][1]), UL(t[1][2]));
        }
}

enum { P_TSD, P_ISR, P_CBR, P_CMD, P_HEAD, P_ERSR, P_LAST, P_N };
static const char *pn[P_N] = {"tsd", "isr", "cbr", "cmd", "head", "ersr", "lastword"};

static void polls(int on_wire) {
    static const int sizes[] = {60, 512, 1514};
    static const int which[] = {0, 1, CFGS - 1};
    static struct { uint32_t t, v; } ev[64];
    for(int c = 0; c < 3; c++)
        for(int q = 0; q < 3; q++)
            for(int p = 0; p < P_N; p++) {
                int cfg = which[c], size = sizes[q], n = 0;
                setup(on_wire ? TCR_WIRE : cfgs[cfg].tcr, cfgs[cfg].rcr);
                frames(mac);
                for(int i = 0; i < 0x620; i += 4) G2L(SRAM + i) = 0xDEADBEEF;
                wait_g2();
                uint32_t end = 30000 + size * 60, s = CTR(), t, v, prev = ~0u;
                go(size | cfgs[cfg].thr);
#define POLL(expr) do { v = (expr); t = CTR() - s; if(v != prev && n < 64) { ev[n].t = t; ev[n++].v = v; prev = v; } } while(t < end)
                switch(p) {
                    case P_TSD: POLL(G2L(TSD(0))); break;
                    case P_ISR: POLL(G2W(ISR)); break;
                    case P_CBR: POLL(G2W(CBR)); break;
                    case P_CMD: POLL(G2B(CMD)); break;
                    case P_HEAD: POLL(G2L(SRAM)); break;
                    case P_ERSR: POLL(G2L(0x1734)); break;
                    case P_LAST: POLL(G2L(SRAM + ((size + 4) & ~3))); break;
                }
                LOG("%s %s %d %s", on_wire ? "Q" : "P", cfgs[cfg].name, size, pn[p]);
                for(int i = 0; i < n && i < 24; i++) LOG(" %lu:%lx", UL(ev[i].t), UL(ev[i].v));
                LOG("\n");
            }
}

static void queued(int loop) {
    static const int sizes[] = {60, 512, 1514};
    static struct { uint32_t t; uint16_t v; } ev[64];
    for(int q = 0; q < 3; q++)
            for(int p = 0; p < 2; p++) {
                int n = 0;
                setup(loop ? TCR_LOOP : TCR_WIRE, RCR_DC);
                frames(mac);
                wait_g2();
                uint32_t s = CTR(), t, end = 4 * (30000 + 20 * sizes[q]);
                uint16_t v, prev = 0xFFFF;
                for(int k = 0; k < 4; k++) go(sizes[q] | 2 << 16);
                uint32_t w = CTR() - s;
                do {
                    v = p ? G2W(CBR) : G2W(0x1760);
                    t = CTR() - s;
                    if(v != prev && n < 64) { ev[n].t = t; ev[n++].v = v; prev = v; }
                } while(t < end);
                LOG("B %s 4x%d written %lu %s", loop ? "loop" : "wire", sizes[q], UL(w), p ? "cbr" : "tsad");
                for(int i = 0; i < n && i < 32; i++) LOG(" %lu:%04x", UL(ev[i].t), ev[i].v);
                LOG("\n");
            }
}

static void state(const char *tag, const char *what) {
    LOG("%s %-28s cmd %02x capr %04x cbr %04x isr %04x mpc %lu ersr %02x\n", tag, what, G2B(CMD), G2W(CAPR), G2W(CBR),
        G2W(ISR), UL(G2L(MPC)), G2B(ERSR));
}

static void lb_send(int size) { wait_g2(); go(size | 2 << 16); spin(20000 + size * 40); }

static void empty_bit(void) {
    char what[64];
    /* Three frames of 68 bytes in the ring, then CAPR written in several ways. */
    static const uint16_t seqs[][8] = {
        {68 - 16, 136 - 16, 204 - 16, 204 - 16, 0},          /* one frame at a time, then again */
        {204 - 16, 204 - 16, 204 - 16, 0},                   /* all three at once */
        {0xFFF0, 0xFFF0, 0xFFF0, 0},                         /* back to the start */
        {68 - 16, 68 - 16, 68 - 16, 0},                      /* the same place */
        {0x7FF0, 0x3FF0, 100 - 16, 204 - 16, 0},             /* elsewhere */
        {4, 8, 12, 16, 0},                                   /* inside the first frame */
    };
    for(unsigned q = 0; q < sizeof seqs / sizeof seqs[0]; q++) {
        setup(TCR_LOOP, RCR_DC);
        frames(mac);
        state("E", "set up");
        for(int k = 0; k < 3; k++) lb_send(60);
        state("E", "three frames");
        for(int i = 0; seqs[q][i]; i++) {
            G2W(CAPR) = seqs[q][i];
            snprintf(what, sizeof what, "capr=%04x", seqs[q][i]);
            state("E", what);
        }
        for(int k = 0; k < 4; k++) { lb_send(60); state("E", "one more frame"); }
    }
    /* Written with the ring empty first, then frames. */
    setup(TCR_LOOP, RCR_DC);
    frames(mac);
    for(int i = 0; i < 3; i++) G2W(CAPR) = 0xFFF0;
    state("E", "empty, capr=fff0 x3");
    for(int k = 0; k < 5; k++) { lb_send(60); state("E", "a frame"); }
}

static void overflow(void) {
    static const struct { const char *name; uint32_t rcr; } rs[] = {
        {"8K nowrap", (RCR_DC & ~0x1800)}, {"8K wrap", (RCR_DC & ~0x1880)}, {"16K nowrap", RCR_DC}};
    char what[64];
    for(int q = 0; q < 3; q++) {
        setup(TCR_LOOP, rs[q].rcr);
        frames(mac);
        LOG("O ring %s\n", rs[q].name);
        for(int k = 0; k < (q == 2 ? 13 : 8); k++) {
            lb_send(1514);
            snprintf(what, sizeof what, "frame %d", k + 1);
            state("O", what);
        }
        G2W(CAPR) = 1520 - 16;
        state("O", "first frame read");
        for(int k = 0; k < 2; k++) { lb_send(60); state("O", "60 bytes"); }
        G2W(ISR) = 0xFFFF;
        state("O", "isr cleared");
        for(int k = 0; k < 2; k++) { lb_send(60); state("O", "60 bytes"); }
        G2W(CAPR) = G2W(CBR) - 16;
        G2W(ISR) = 0xFFFF;
        state("O", "all read, isr cleared");
        for(int k = 0; k < 2; k++) { lb_send(60); state("O", "60 bytes"); }
    }
    /* Close to full with small frames: the last one that fits. */
    setup(TCR_LOOP, RCR_DC & ~0x1800);
    frames(mac);
    LOG("O ring 8K nowrap, small\n");
    for(int k = 0; k < 5; k++) lb_send(1514);
    for(int k = 0; k < 12; k++) { lb_send(60); state("O", "60 bytes"); }
}

static void filter(void) {
    static const uint8_t bc[6] = {255, 255, 255, 255, 255, 255}, mc[6] = {1, 0, 0x5E, 0, 0, 1},
                         other[6] = {2, 0, 0, 0, 0, 9};
    const struct { const char *name; const uint8_t *d; uint32_t rcr; int size; } fs[] = {
        {"mine", mac, RCR_DC, 60}, {"broadcast", bc, RCR_DC, 60}, {"multicast no hash", mc, RCR_DC | 4, 60},
        {"multicast all", mc, RCR_DC | 1, 60}, {"other", other, RCR_DC, 60}, {"other promiscuous", other, RCR_DC | 1, 60},
        {"mine promiscuous only", mac, (RCR_DC & ~0xF) | 1, 60},
        {"runt 20", mac, RCR_DC, 20}, {"runt 20 accepted", mac, RCR_DC | 0x10, 20}, {"runt 59", mac, RCR_DC, 59},
        {"runt 59 accepted", mac, RCR_DC | 0x10, 59}, {"1515", mac, RCR_DC, 1515}, {"1518", mac, RCR_DC, 1518},
        {"1700", mac, RCR_DC, 1700}, {"1792", mac, RCR_DC, 1792}, {"size 61", mac, RCR_DC, 61}, {"size 62", mac, RCR_DC, 62},
    };
    for(unsigned q = 0; q < sizeof fs / sizeof fs[0]; q++) {
        setup(TCR_LOOP, fs[q].rcr);
        frames(fs[q].d);
        for(int i = 0; i < 0x740; i += 4) G2L(SRAM + i) = 0xDEADBEEF;
        lb_send(fs[q].size);
        uint32_t h = G2L(SRAM);
        int at = fs[q].size & ~3;
        LOG("F %-22s tsd %08lx head %08lx tail@%d %08lx %08lx %08lx %08lx\n", fs[q].name, UL(G2L(TSD(0))), UL(h), at,
            UL(G2L(SRAM + at)), UL(G2L(SRAM + at + 4)), UL(G2L(SRAM + at + 8)), UL(G2L(SRAM + at + 12)));
        state("F", fs[q].name);
    }
}

static void contention(void) {
    static uint16_t t[400];
    static const char *kinds[] = {"sram_r32", "rtl_r16", "gaps_r32", "sram_w32"};
    for(int busy = 0; busy < 2; busy++)
        for(int k = 0; k < 4; k++) {
            setup(TCR_LOOP, RCR_DC);
            frames(mac);
            wait_g2();
            int n = 0;
            uint32_t s = CTR(), a = s, b;
            if(busy) go(1514 | 2 << 16);
#define EACH(st) for(; n < 200; n++) { st; b = CTR(); t[n] = b - a; a = b; }
            a = CTR();
            switch(k) {
                case 0: EACH((void)G2L(SRAM + 0x3000)); break;
                case 1: EACH((void)G2W(ISR)); break;
                case 2: EACH((void)G2L(0x141C)); break;
                case 3: EACH(G2L(SRAM + 0x3000) = n); break;
            }
            LOG("C %s %s total %lu:", busy ? "busy" : "idle", kinds[k], UL(CTR() - s));
            for(int i = 0; i < n; i++) LOG(" %u", t[i]);
            LOG("\n");
            spin(200000);
        }
    /* The other way round: a frame's time with the CPU or the G2 DMA on the packet memory. */
    for(int k = 0; k < 3; k++) {
        uint32_t c[3];
        for(int r = 0; r < 3; r++) {
            setup(TCR_LOOP, RCR_DC);
            frames(mac);
            G2W(IMR) = ROK;
            wait_g2();
            if(k == 2) {
                ISTNRM = 1 << 16;
                D(0x00) = 0x01842000; D(0x04) = (uintptr_t)ram & 0x1FFFFFE0; D(0x08) = 8192 | 0x80000000;
                D(0x0C) = 1; D(0x10) = 0; D(0x14) = 1; D(0x18) = 1;
            }
            uint32_t s = CTR(), u;
            go(1514 | 2 << 16);
            do { if(k == 1) (void)G2L(SRAM + 0x3000); u = CTR() - s; } while(!(ISTEXT & EXT_BBA) && u < 2000000);
            c[r] = u;
            G2W(IMR) = 0;
            spin(2000000);
        }
        LOG("C frame 1514 rok with %s: %lu %lu %lu\n", k == 0 ? "nothing" : k == 1 ? "sram reads" : "g2 dma", UL(c[0]),
            UL(c[1]), UL(c[2]));
    }
}

static void wire(void) {
    static const int sizes[] = {60, 64, 100, 128, 256, 512, 1024, 1514};
    for(int c = 0; c < 3; c++)
        for(int q = 0; q < 8; q++) {
            uint32_t t[3];
            uint32_t thr = c == 0 ? 2 << 16 : c == 1 ? 0 : 63 << 16;
            setup(TCR_WIRE, RCR_DC);
            frames(mac); /* to the console itself: the switch has nowhere to send it */
            for(int r = 0; r < 3; r++) t[r] = event(sizes[q] | thr, TOK);
            LOG("W thr%lu %d tok %lu %lu %lu tsd %08lx\n", UL(thr >> 16) * 32, sizes[q], UL(t[0]), UL(t[1]), UL(t[2]),
                UL(G2L(TSD(0))));
        }
}

/* The link, for `secs` seconds or (`until`) half a second past its coming up in BMSR. */
static void watch_link(const char *what, int secs, int until) {
    uint32_t start = CTR(), last = start, ms = 0, up = 0;
    uint32_t prev = ~0u;
    int n = 0;
    LOG("K %s:", what);
    while(ms < (uint32_t)secs * 1000 && n < 40) {
        uint32_t v = (uint32_t)G2W(0x1764) << 16 | G2B(0x1758) << 8 | (G2W(ISR) & 0x20 ? 1 : 0) | (G2W(ISR) & 0x2000 ? 2 : 0);
        while(CTR() - last >= 200000) { last += 200000; ms++; }
        if(v != prev) {
            LOG(" %lu+%lu:bmsr=%04lx,msr=%02lx,isr=%lx,bmcr=%04x,lpa=%04x", UL(ms), UL(CTR() - last), UL(v >> 16), UL(v >> 8 & 0xFF),
                UL(v & 3), G2W(0x1762), G2W(0x1768));
            if(v & 3) G2W(ISR) = 0x2020;
            prev = v & ~3u;
            n++;
        }
        if((v >> 16 & 0x24) != 0x24) up = 0;
        else if(!up) up = ms + 1;
        if(until && up && ms > up + 500) break;
    }
    LOG("\n");
}

/* The link as dcload-ip and KOS bring it up. */
static void relink(void) {
    setup(TCR_WIRE, RCR_DC);
    G2W(0x1762) = 0x9200;
    watch_link("restart with the PHY reset", 12, 1);
    G2W(ISR) = 0xFFFF;
}

static void link_section(void) {
    watch_link("as found", 1, 0);
    reset_chip();
    watch_link("soft reset, nothing else", 4, 0);
    setup(TCR_WIRE, RCR_DC);
    watch_link("set up", 4, 0);
    G2L(TCR) = TCR_LOOP;
    watch_link("loopback on", 4, 0);
    G2L(TCR) = TCR_WIRE;
    watch_link("loopback off", 6, 0);
    relink();
    G2W(0x1762) = 0x2100;
    watch_link("bmcr 2100", 4, 0);
    G2L(TCR) = TCR_LOOP;
    watch_link("loopback on", 4, 0);
    frames(mac);
    for(int i = 0; i < 4; i++) LOG("K frame rok %lu\n", UL(event(60 | 2 << 16, ROK)));
    relink();
}

/* The bridge and chip powered up, for a run where dcload-ip has not done it. */
static void power_up(void) {
    G2L(0x1418) = 0x5A14A501;
    spin(2000000);
    G2L(0x1420) = 0x01000000; G2L(0x1424) = 0x01000000;
    G2L(0x1428) = 0x01840000; G2L(0x142C) = 0x01840000;
    G2L(0x1414) = 1; G2L(0x1434) = 1;
    G2W(0x1606) = 0xF900; G2L(0x1630) = 0; G2B(0x163C) = 0; G2B(0x160D) = 0xF0;
    G2W(0x1604) |= 6;
    G2L(0x1614) = 0x01000000;
    if(G2B(0x1650) & 1) G2W(0x1654) = (G2W(0x1654) & 0xFFFC) | 0x8000;
    G2W(0x1762) = 0x9200;
    for(int i = 0; i < 40 && !(G2W(0x1764) & 4); i++) spin(20000000);
}

int main(void) {
    printf("D %08lx %d\n", UL((uintptr_t)logbuf), (int)sizeof logbuf);
    printf("bba_time: chip taken over; dcload is deaf until the end\n");
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    int was_off = !(G2L(0x1418) & 1);
    if(was_off) power_up();
    uint32_t window = G2L(0x142C);
    G2L(0x142C) = 0x01840000;
    uint32_t lo = G2L(IDR), hi = G2L(IDR + 4);
    memcpy(mac, &lo, 4);
    memcpy(mac + 4, &hi, 2);
    LOG("I bridge was %s, bmsr %04x, tcr %08lx rcr %08lx\n", was_off ? "off" : "on", G2W(0x1764), UL(G2L(TCR)), UL(G2L(RCR)));
#define IF(c) if(!SECTIONS[0] || strchr(SECTIONS, c))
    IF('K') link_section();
    IF('W') { relink(); wire(); }
    IF('B') { relink(); queued(0); }
    IF('Q') { relink(); polls(1); }
    /* Loopback: the link goes, so the PHY is set to 100 Mbit/s without negotiation. */
    setup(TCR_LOOP, RCR_DC);
    G2W(0x1762) = 0x2100; /* once: after each write the PHY takes a while to settle */
    watch_link("100 Mbit/s without negotiation", 2, 0);
    IF('A') { setup(TCR_LOOP, RCR_DC); access_costs(); }
    IF('M') { setup(TCR_LOOP, RCR_DC); dma(); }
    IF('S') soft_reset();
    IF('T') timer();
    IF('L') loop_frames();
    IF('P') polls(0);
    IF('B') queued(1);
    IF('E') empty_bit();
    IF('O') overflow();
    IF('F') filter();
    IF('C') contention();
    LOG("I end bmsr %04x isr %04x\n", G2W(0x1764), G2W(ISR));

    /* Hand the chip back to dcload-ip as it had it, from the start of an empty ring, with the
     * link up again. */
    relink();
    /* dcload sends a system call's request once: not before the switch forwards again. */
    for(int i = 0; i < 40; i++) spin(20000000);
    G2L(0x142C) = window;
    int found = 0;
    for(uintptr_t a = 0x8C004000; a < 0x8C010000 - 10; a += 2) {
        volatile uint16_t *p = (volatile uint16_t *)a;
        if(p[1] < 4 && p[0] < 0x4000 && !(p[0] & 3) && !memcmp((void *)(a + 4), mac, 6)) {
            p[0] = 0; p[1] = 0;
            ((volatile uint16_t *)(a | 0x20000000))[0] = 0;
            ((volatile uint16_t *)(a | 0x20000000))[1] = 0;
            found++;
            LOG("I dcload's rtl at %08lx\n", UL(a));
        }
    }
    LOG("I log complete\n");
    dcache_wback_range((uintptr_t)logbuf, sizeof logbuf);
    irq_restore(old);
    printf("dcload's positions found %d times\n", found);
    printf("T done\n");
    return 0;
}
