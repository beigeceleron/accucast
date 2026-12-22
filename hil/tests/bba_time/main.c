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
 *   N <config> <access> tok <cycles x3> n <accesses x3> of <cycles each> rok ... n ... of ...
 *                                                                          a frame, the packet memory
 *                                                                          in use meanwhile
 *   U <config> <access> tok <cycles x3> tsd <x3>                           a frame on the wire while
 *                                                                          the next is copied in
 *   W <size> tok <cycles x3>                                               one frame on the wire
 * SECTIONS (-DSECTIONS=...) picks some of them by letter.
 * The log stays in memory ("D <address> <size>"): hil/tools/bba_time.sh gets it.
 */
#include "../common/bba_chip.h"

static uint32_t ram[4096] __attribute__((aligned(32)));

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

/* One use of the packet memory (or, for comparison, of something else on G2). */
enum { U_NONE, U_R32, U_R8, U_W32, U_W8, U_FILL, U_WBACK, U_SQ, U_RTL, U_GAPS, U_R32_500, U_R32_2000, U_W32_500, U_DMA_FROM, U_DMA_TO, U_N };
static const char *un[U_N] = {"none", "sram_r32", "sram_r8", "sram_w32", "sram_w8", "line_fill", "line_writeback", "store_queue",
                              "rtl_r16", "gaps_r32", "sram_r32/500", "sram_r32/2000", "sram_w32/500", "g2dma_from", "g2dma_to"};
static inline void use(int u, int i) {
    uintptr_t line = 0x81844800 + 32 * (i & 31);
    switch(u) {
        case U_R32: case U_R32_500: case U_R32_2000: (void)G2L(SRAM + 0x4800); break;
        case U_R8: (void)G2B(SRAM + 0x4800); break;
        case U_W32: case U_W32_500: G2L(SRAM + 0x4800) = i; break;
        case U_W8: G2B(SRAM + 0x4800) = i; break;
        case U_FILL: __asm__ volatile("ocbi @%0" : : "r"(line) : "memory"); (void)R32(line); break;
        case U_WBACK: __asm__ volatile("movca.l r0,@%0\n\tocbwb @%0" : : "r"(line) : "r0", "memory"); break;
        case U_SQ: __asm__ volatile("pref @%0" : : "r"(0xE1844800 + 32 * (i & 31)) : "memory"); break;
        case U_RTL: (void)G2W(ISR); break;
        case U_GAPS: (void)G2L(0x141C); break;
        case U_DMA_FROM: case U_DMA_TO:
            if(i == 0 || !(D(0x18) & 1)) {
                D(0x00) = 0x01844000; D(0x04) = (uintptr_t)ram & 0x1FFFFFE0; D(0x08) = 8192 | 0x80000000;
                D(0x0C) = u == U_DMA_FROM; D(0x10) = 0; D(0x14) = 1; D(0x18) = 1;
            }
            break;
    }
}

static void memory_in_use(void) {
    static const struct { const char *name; uint32_t tcr, rcr; } cs[] = {
        {"32,32", TCR_LOOP, RCR_DC | 0xE000}, {"1024,1024", TCR_LOOP | 0x600, (RCR_DC & ~0x700) | 0xE600},
        {"128,128", (TCR_LOOP & ~0x700) | 0x300, (RCR_DC & ~0x700) | 0xE300}};
    static const int gap[U_N] = {[U_R32_500] = 500, [U_R32_2000] = 2000, [U_W32_500] = 500};
    R32(0xFF000038) = 0;
    R32(0xFF00003C) = 0;
    for(int c = 0; c < 3; c++)
        for(int u = 0; u < U_N; u++) {
            uint32_t t[2][3], n[2][3], each[2][3];
            setup(cs[c].tcr, cs[c].rcr);
            frames(mac);
            for(int r = 0; r < 6; r++) {
                int w = r & 1, k = r / 2;
                G2W(ISR) = 0xFFFF;
                G2W(IMR) = w ? ROK : TOK;
                wait_g2();
                spin(3000);
                uint32_t s = CTR(), a, b, in = 0;
                int i = 0;
                go(1514 | 63 << 16);
                do {
                    a = CTR();
                    use(u, i++);
                    in += CTR() - a;
                    while((b = CTR()) - a < (uint32_t)gap[u]) {}
                } while(!(ISTEXT & EXT_BBA) && b - s < 2000000);
                t[w][k] = CTR() - s;
                n[w][k] = i;
                each[w][k] = in / i;
                G2W(IMR) = 0;
                spin(400000);
                drain();
            }
            for(int i = 0; i < 32; i++) __asm__ volatile("ocbi @%0" : : "r"(0x81844800 + 32 * i) : "memory");
            LOG("N %s %s", cs[c].name, un[u]);
            for(int w = 0; w < 2; w++)
                LOG(" %s %lu %lu %lu n %lu %lu %lu of %lu %lu %lu", w ? "rok" : "tok", UL(t[w][0]), UL(t[w][1]), UL(t[w][2]),
                    UL(n[w][0]), UL(n[w][1]), UL(n[w][2]), UL(each[w][0]), UL(each[w][1]), UL(each[w][2]));
            LOG("\n");
        }
}

static void next_copied_in(void) {
    static const struct { const char *name; uint32_t tcr, thr; } cs[] = {
        {"dcload", TCR_WIRE, 2 << 16}, {"kos", 0x600, 0}, {"thr256", TCR_WIRE, 8 << 16}, {"thr1024", TCR_WIRE, 32 << 16}};
    static const int us[] = {U_NONE, U_WBACK, U_W32, U_W8, U_DMA_TO, U_DMA_FROM, U_FILL};
    R32(0xFF000038) = 0;
    R32(0xFF00003C) = 0;
    for(int c = 0; c < 4; c++)
        for(unsigned q = 0; q < sizeof us / sizeof us[0]; q++) {
            uint32_t t[3], d[3];
            int u = us[q], times = u == U_W32 ? 379 : u == U_W8 ? 1514 : u >= U_DMA_FROM ? 1 : 48;
            setup(cs[c].tcr, RCR_DC);
            frames(mac);
            for(int r = 0; r < 3; r++) {
                G2W(ISR) = 0xFFFF;
                G2W(IMR) = TOK;
                wait_g2();
                spin(3000);
                int k = txk, i = 0;
                uint32_t s = CTR(), b;
                go(1514 | cs[c].thr);
                do {
                    if(i < times) use(u, i++);
                    b = CTR() - s;
                } while(!(ISTEXT & EXT_BBA) && b < 2000000);
                t[r] = CTR() - s;
                G2W(IMR) = 0;
                spin(400000);
                d[r] = G2L(TSD(k));
            }
            for(int i = 0; i < 32; i++) __asm__ volatile("ocbi @%0" : : "r"(0x81844800 + 32 * i) : "memory");
            LOG("U %s %s tok %lu %lu %lu tsd %08lx %08lx %08lx\n", cs[c].name, un[u], UL(t[0]), UL(t[1]), UL(t[2]), UL(d[0]), UL(d[1]), UL(d[2]));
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

int main(void) {
    take_over("bba_time");
#define IF(c) if(!SECTIONS[0] || strchr(SECTIONS, c))
    IF('K') link_section();
    IF('W') { relink(); wire(); }
    IF('U') { relink(); next_copied_in(); }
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
    IF('N') memory_in_use();
    LOG("I end bmsr %04x isr %04x\n", G2W(0x1764), G2W(ISR));

    hand_back();
    return 0;
}
