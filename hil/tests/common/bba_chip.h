/* Taking the Broadband Adapter over from dcload-ip and handing it back, for the probes that
 * reset and drive the chip (bba_time, bba_wire). Include it once, from the probe's one file.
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
__attribute__((unused)) static void frames(const uint8_t *dest) {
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

__attribute__((unused)) static void drain(void) {
    /* The frame is over; empty the ring as dcload-ip does. */
    spin(4000);
    G2W(CAPR) = G2W(CBR) - 16;
    G2W(ISR) = 0xFFFF;
}

/* Cycles from the descriptor's write to interrupt `bit` at Holly (0: never). */
__attribute__((unused)) static uint32_t event(uint32_t tsd, uint16_t bit) {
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

static int irqs;
static uint32_t window;

/* Interrupts off, the counter running, the chip the probe's. */
static void take_over(const char *name) {
    printf("D %08lx %d\n", UL((uintptr_t)logbuf), (int)sizeof logbuf);
    printf("%s: chip taken over; dcload is deaf until the end\n", name);
    irqs = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    int was_off = !(G2L(0x1418) & 1);
    if(was_off) power_up();
    window = G2L(0x142C);
    G2L(0x142C) = 0x01840000;
    uint32_t lo = G2L(IDR), hi = G2L(IDR + 4);
    memcpy(mac, &lo, 4);
    memcpy(mac + 4, &hi, 2);
    LOG("I bridge was %s, bmsr %04x, tcr %08lx rcr %08lx\n", was_off ? "off" : "on", G2W(0x1764), UL(G2L(TCR)), UL(G2L(RCR)));
}

static void hand_back(void) {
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
    irq_restore(irqs);
    printf("dcload's positions found %d times\n", found);
    printf("T done\n");
}
