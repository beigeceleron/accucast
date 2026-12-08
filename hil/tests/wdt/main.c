/* wdt: the SH-4's watchdog timer (WTCNT at FFC00008, WTCSR at FFC0000C) as an interval
 * timer, measured for the emulator's model. Watchdog mode is never started (it would
 * reset the console): WT/IT is only ever set with TME clear.
 *
 * Times are CPU cycles (performance counter 1). Lines:
 *   W reg <what> cnt= csr= ...         register access: what sticks, with which key and width
 *   W run cks=<n> d=<delay> ...        counting: when WTCNT changes and when IOVF comes up
 *   W wr / W hold / W iovf / W cks     writes while it counts, stopping, the flag, a new divider
 *   W irq <what> ...                   the interval interrupt (INTEVT 0x560, IPRB 15:12)
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define CNT_R (*(volatile uint8_t *)0xFFC00008)
#define CNT_W (*(volatile uint16_t *)0xFFC00008)
#define CSR_R (*(volatile uint8_t *)0xFFC0000C)
#define CSR_W (*(volatile uint16_t *)0xFFC0000C)
#define IPRB (*(volatile uint16_t *)0xFFD00008)
#define PMCTR1H (*(volatile uint32_t *)0xFF100004)
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
#define TME 0x80
#define IOVF 0x08

static char logbuf[48 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

static uint64_t now(void) {
    uint32_t h1, l, h2;
    do { h1 = PMCTR1H; l = PMCTR1L; h2 = PMCTR1H; } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

/* Wait while `cond`, but not for ever (a counter that does not count must not hang the
 * console with interrupts off). */
#define GUARD(cond) do { unsigned g_ = 30000000; while((cond) && --g_) ; if(!g_) LOG("W guard line %d\n", __LINE__); } while(0)

static void __attribute__((noinline)) spin(unsigned n) {
    while(n--) __asm__ volatile("nop");
}

static void stop(void) {
    CSR_W = 0xA500;
    CNT_W = 0x5A00;
}

static void reg(const char *what) {
    LOG("W reg %s cnt=%02x csr=%02x\n", what, CNT_R, CSR_R);
}

static void regs(void) {
    LOG("W reg start cnt=%02x csr=%02x cnt16=%04x csr16=%04x cnt32=%08lx csr32=%08lx iprb=%04x\n", CNT_R, CSR_R,
        *(volatile uint16_t *)0xFFC00008, *(volatile uint16_t *)0xFFC0000C, *(volatile uint32_t *)0xFFC00008,
        *(volatile uint32_t *)0xFFC0000C, IPRB);
    stop();
    reg("stopped");
    CNT_W = 0x5A37; reg("cnt_5a37");
    CNT_W = 0xA555; reg("cnt_a555");
    CNT_W = 0x0066; reg("cnt_0066");
    *(volatile uint8_t *)0xFFC00008 = 0x99; reg("cnt_byte_99");
    *(volatile uint8_t *)0xFFC00009 = 0x5A; reg("cnt_byte1_5a");
    *(volatile uint32_t *)0xFFC00008 = 0x00005A12; reg("cnt_long_5a12");
    *(volatile uint32_t *)0xFFC00008 = 0x5A005A13; reg("cnt_long_5a005a13");
    CNT_W = 0x5A00; reg("cnt_5a00");
    CSR_W = 0xA57F; reg("csr_a57f");
    CSR_W = 0xA500; reg("csr_a500");
    CSR_W = 0xA518; reg("csr_a518");
    CSR_W = 0xA507; reg("csr_a507");
    CSR_W = 0x5A05; reg("csr_5a05");
    CSR_W = 0x0003; reg("csr_0003");
    *(volatile uint8_t *)0xFFC0000C = 0x02; reg("csr_byte_02");
    *(volatile uint32_t *)0xFFC0000C = 0x0000A501; reg("csr_long_a501");
    CSR_W = 0xA500; reg("csr_a500_end");
    LOG("W reg end cnt16=%04x csr16=%04x\n", *(volatile uint16_t *)0xFFC00008, *(volatile uint16_t *)0xFFC0000C);
}

/* Count from 0 with divider `cks`, started `d` spins after the counter was written: the
 * times (from the start, and the absolute counter's low bits) of the first changes of
 * WTCNT and of IOVF, and of the first change after the overflow. */
static void run(int cks, unsigned d) {
    uint64_t t[4] = {0}, tov = 0, tafter = 0;
    uint8_t v[4] = {0}, cov = 0, cafter = 0, last = 0;
    int n = 0;
    CSR_W = 0xA500 | cks;
    CNT_W = 0x5A00;
    spin(d);
    uint64_t t0 = now();
    CSR_W = 0xA500 | TME | cks;
    uint64_t t1 = now();
    for(unsigned g = 30000000; g; g--) {
        uint8_t c = CNT_R;
        if(c != last) {
            uint64_t x = now();
            if(tov) { tafter = x; cafter = c; break; }
            if(n < 4) { t[n] = x; v[n] = c; n++; }
            last = c;
        }
        if(!tov && (CSR_R & IOVF)) { tov = now(); cov = CNT_R; last = cov; }
    }
    uint8_t csr = CSR_R;
    stop();
    LOG("W run cks=%d d=%u t0=%llu(%u) set=%llu", cks, d, (unsigned long long)t0, (unsigned)(t0 & 0xFFF),
        (unsigned long long)(t1 - t0));
    for(int i = 0; i < n; i++) LOG(" c%u=%llu", v[i], (unsigned long long)(t[i] - t0));
    LOG(" iovf=%llu(cnt %02x) next=%llu(cnt %02x) csr=%02x\n", (unsigned long long)(tov - t0), cov,
        (unsigned long long)(tafter - t0), cafter, csr);
}

/* The same, but the counter already runs (divider `cks`) and is written to 0 after `d`
 * spins: is the divider's phase the write's, or its own? */
static void rewrite(int cks, unsigned d) {
    CSR_W = 0xA500 | cks;
    CNT_W = 0x5A00;
    CSR_W = 0xA500 | TME | cks;
    spin(d);
    uint8_t before = CNT_R;
    uint64_t t0 = now();
    CNT_W = 0x5A00;
    uint64_t t[3] = {0};
    uint8_t v[3] = {0}, last = 0;
    int n = 0;
    for(unsigned g = 30000000; g && n < 3; g--) {
        uint8_t c = CNT_R;
        if(c != last) { t[n] = now(); v[n] = c; n++; last = c; }
    }
    stop();
    LOG("W wr cks=%d d=%u before=%02x t0=%llu(%u)", cks, d, before, (unsigned long long)t0, (unsigned)(t0 & 0xFFF));
    for(int i = 0; i < n; i++) LOG(" c%u=%llu", v[i], (unsigned long long)(t[i] - t0));
    LOG("\n");
}

static void wait_cycles(uint64_t n) {
    uint64_t t0 = now();
    while(now() - t0 < n) ;
}

static uint64_t until(uint8_t mask, uint8_t want, uint64_t limit) {
    uint64_t t0 = now(), t;
    do { t = now() - t0; } while((CSR_R & mask) != want && t < limit);
    return t;
}

static void misc(void) {
    /* A write while it counts: F0, then how long to the overflow. */
    CSR_W = 0xA503; CNT_W = 0x5A00; CSR_W = 0xA583;
    GUARD(CNT_R < 2);
    CNT_W = 0x5AF0;
    uint8_t after = CNT_R;
    uint64_t t = until(IOVF, IOVF, 2000000);
    LOG("W wr_f0 read=%02x iovf=%llu cnt=%02x csr=%02x\n", after, (unsigned long long)t, CNT_R, CSR_R);
    stop();

    /* Stopping: is the count kept, and the part of a count? */
    for(unsigned d = 0; d < 4; d++) {
        CSR_W = 0xA503; CNT_W = 0x5A00; CSR_W = 0xA583;
        GUARD(CNT_R < 5);
        spin(d * 20);
        CSR_W = 0xA503;
        uint8_t a = CNT_R;
        spin(20000);
        uint8_t b = CNT_R, csr = CSR_R;
        uint64_t s0 = now();
        CSR_W = 0xA583;
        GUARD(CNT_R == b);
        uint64_t s1 = now();
        LOG("W hold d=%u stopped=%02x later=%02x csr=%02x restart_to_next=%llu cnt=%02x\n", d * 20, a, b, csr,
            (unsigned long long)(s1 - s0), CNT_R);
        stop();
    }

    /* The flag: set by the overflow; what writes do to it while the counter runs on. */
    CSR_W = 0xA500; CNT_W = 0x5AFE; CSR_W = 0xA580;
    uint64_t a = until(IOVF, IOVF, 2000000);
    uint8_t c0 = CSR_R;
    CSR_W = 0xA588; uint8_t c1 = CSR_R;       /* writing 1: kept? */
    CSR_W = 0xA580; uint8_t c2 = CSR_R;       /* writing 0: cleared */
    CSR_W = 0xA588; uint8_t c3 = CSR_R;       /* writing 1 when clear: set? */
    CSR_W = 0xA580;
    uint64_t b = until(IOVF, IOVF, 2000000);  /* the next overflow: a full 256 counts */
    uint8_t c4 = CSR_R;
    CSR_W = 0xA500; uint8_t c5 = CSR_R;       /* stopping: clears the flag? */
    LOG("W iovf first=%llu csr=%02x wrote1=%02x wrote0=%02x wrote1again=%02x next=%llu csr=%02x stopped=%02x\n",
        (unsigned long long)a, c0, c1, c2, c3, (unsigned long long)b, c4, c5);
    stop();

    /* A new divider while it counts. */
    CSR_W = 0xA505; CNT_W = 0x5A00; CSR_W = 0xA585;
    GUARD(CNT_R < 2);
    CSR_W = 0xA580;
    uint8_t x = CNT_R;
    uint64_t t2 = until(IOVF, IOVF, 2000000);
    LOG("W cks 5to0 cnt=%02x iovf=%llu csr=%02x\n", x, (unsigned long long)t2, CSR_R);
    stop();

    /* WT/IT set while stopped, then counting in interval mode again: nothing kept? */
    CSR_W = 0xA540; uint8_t w0 = CSR_R;
    CSR_W = 0xA500; uint8_t w1 = CSR_R;
    LOG("W wtit stopped=%02x back=%02x cnt=%02x\n", w0, w1, CNT_R);
    stop();
}

/* Counting at 1/4096 from 0x10, just after a count of the divider's own: the second
 * change (the first may be the start's own, which comes when the divider's output is
 * high as the counter starts). */
static uint8_t sync7(void) {
    CSR_W = 0xA507; CNT_W = 0x5A10; CSR_W = 0xA587;
    uint8_t a = CNT_R;
    GUARD(CNT_R == a);
    a = CNT_R;
    GUARD(CNT_R == a);
    return CNT_R;
}

/* How long after the counter is started with the divider's output high its own count
 * shows: started just after a count, then read after `k` nops. */
static void glitch(unsigned k) {
    uint8_t a = sync7();
    CSR_W = 0xA507;
    uint8_t b = CNT_R;
    CSR_W = 0xA587;
    for(unsigned i = k; i; i--) __asm__ volatile("nop");
    uint8_t c0 = CNT_R, c1 = CNT_R, c2 = CNT_R, c3 = CNT_R;
    stop();
    LOG("W glitch k=%u synced=%02x stopped=%02x reads=%02x %02x %02x %02x\n", k, a, b, c0, c1, c2, c3);
}

/* The same for a change of divider that makes the selected output rise (1/4096's is low
 * and 1/2048's high in the last quarter). */
static void glitch_cks(unsigned k) {
    uint8_t a = sync7();
    wait_cycles(3300);
    uint8_t b = CNT_R;
    CSR_W = 0xA586;
    for(unsigned i = k; i; i--) __asm__ volatile("nop");
    uint8_t c0 = CNT_R, c1 = CNT_R, c2 = CNT_R, c3 = CNT_R;
    stop();
    LOG("W glitch_cks k=%u synced=%02x before=%02x reads=%02x %02x %02x %02x\n", k, a, b, c0, c1, c2, c3);
}

/* Writes while it counts at 1/4096, at a known place in the divider's period: `w` cycles
 * after a count (the count comes when the divider's output rises; it stays high for 2048
 * cycles and is low for the next 2048; the 1/2048 output is low, high, low, high over the
 * four quarters). The count before, straight after the write and 100 cycles later. */
static void phase(int op, unsigned w) {
    uint8_t a = sync7();
    wait_cycles(w);
    uint8_t before = CNT_R;
    switch(op) {
    case 1: CSR_W = 0xA587; break;                                  /* the same value again */
    case 2: CSR_W = 0xA587; CSR_W = 0xA587; CSR_W = 0xA587; CSR_W = 0xA587; break;
    case 3: CSR_W = 0xA507; CSR_W = 0xA587; break;                  /* stopped and started */
    case 4: CSR_W = 0xA586; break;                                  /* to 1/2048 */
    case 5: CSR_W = 0xA58F; break;                                  /* the flag written to 1 */
    case 6: CSR_W = 0xA507; break;                                  /* stopped */
    case 7: CNT_W = 0x5A20; break;                                  /* the counter written */
    default: break;
    }
    uint8_t b = CNT_R;
    wait_cycles(100);
    uint8_t c = CNT_R, csr = CSR_R;
    stop();
    LOG("W phase op=%d w=%u synced=%02x before=%02x after=%02x later=%02x csr=%02x\n", op, w, a, before, b, c, csr);
}

static void phases(void) {
    static const unsigned ws[4] = {150, 1150, 2200, 3250};
    for(unsigned k = 0; k < 24; k++) glitch(k);
    for(unsigned k = 0; k < 24; k += 2) glitch_cks(k);
    for(int op = 0; op < 8; op++)
        for(int i = 0; i < 4; i++) phase(op, ws[i]);
    /* The registers read wider than a byte, holding something. */
    CSR_W = 0xA525; CNT_W = 0x5A37;
    LOG("W reg wide cnt=%02x csr=%02x cnt16=%04x csr16=%04x cnt32=%08lx csr32=%08lx cnt@9=%02x csr@d=%02x\n", CNT_R, CSR_R,
        *(volatile uint16_t *)0xFFC00008, *(volatile uint16_t *)0xFFC0000C, *(volatile uint32_t *)0xFFC00008,
        *(volatile uint32_t *)0xFFC0000C, *(volatile uint8_t *)0xFFC00009, *(volatile uint8_t *)0xFFC0000D);
    stop();
}

static volatile unsigned irqs;
static volatile int irq_mode; /* 0: clear IOVF; 1: mask the source and leave IOVF */
static uint64_t irq_at[8];
static uint8_t irq_cnt[8], irq_csr[8];
static void wdt_irq(irq_t code, irq_context_t *ctx, void *data) {
    (void)code; (void)ctx; (void)data;
    unsigned n = irqs;
    if(n < 8) { irq_at[n] = now(); irq_cnt[n] = CNT_R; irq_csr[n] = CSR_R; }
    irqs = n + 1;
    if(irq_mode) IPRB &= 0x0FFF;
    else CSR_W = 0xA500 | (CSR_R & ~IOVF);
}

static void irq_run(const char *what, int cks, uint64_t cycles) {
    irqs = 0; irq_mode = 0;
    memset(irq_at, 0, sizeof irq_at);
    CSR_W = 0xA500 | cks; CNT_W = 0x5A00;
    IPRB = (IPRB & 0x0FFF) | 0x2000;
    uint64_t t0 = now();
    CSR_W = 0xA500 | TME | cks;
    wait_cycles(cycles);
    CSR_W = 0xA500 | cks;
    uint64_t t1 = now();
    unsigned n = irqs;
    IPRB &= 0x0FFF;
    LOG("W irq %s cks=%d ran=%llu n=%u cnt=%02x csr=%02x", what, cks, (unsigned long long)(t1 - t0), n, CNT_R, CSR_R);
    for(unsigned i = 0; i < 6 && i < n; i++)
        LOG(" t%u=%llu(cnt %02x csr %02x)", i, (unsigned long long)(irq_at[i] - t0), irq_cnt[i], irq_csr[i]);
    LOG("\n");
    stop();
}

static void irq_tests(void) {
    irq_set_handler(EXC_WDT_ITI, wdt_irq, NULL);
    irq_run("slow", 7, 12000000);
    irq_run("mid", 3, 1000000);
    irq_run("fast", 0, 400000);

    /* From the overflow to the handler: the counter at FF just after a count, so the
       overflow is the next count, 4096 cycles after the one synced on. */
    for(int i = 0; i < 6; i++) {
        irqs = 0; irq_mode = 0;
        int o = irq_disable();
        sync7();
        uint64_t ts = now();
        CNT_W = 0x5AFF;
        IPRB = (IPRB & 0x0FFF) | 0x2000;
        irq_restore(o);
        uint64_t last = 0;
        while(!irqs) last = now();
        uint64_t seen = now();
        CSR_W = 0xA507;
        IPRB &= 0x0FFF;
        LOG("W irq at sync=0 handler=%llu(cnt %02x csr %02x) last_before=%llu seen=%llu\n",
            (unsigned long long)(irq_at[0] - ts), irq_cnt[0], irq_csr[0], (unsigned long long)(last - ts),
            (unsigned long long)(seen - ts));
        stop();
    }

    /* Level or edge: overflow with the source masked and the counter then stopped; the
       priority raised afterwards; the handler masks the source and leaves the flag. */
    irqs = 0; irq_mode = 1;
    CSR_W = 0xA500; CNT_W = 0x5AF0; CSR_W = 0xA580;
    until(IOVF, IOVF, 2000000);
    CSR_W = 0xA508;
    uint8_t c0 = CSR_R;
    unsigned n0 = irqs;
    IPRB = (IPRB & 0x0FFF) | 0x2000;
    spin(200);
    unsigned n1 = irqs;
    uint16_t p1 = IPRB;
    IPRB = (IPRB & 0x0FFF) | 0x2000;   /* still flagged: again? */
    spin(200);
    unsigned n2 = irqs;
    CSR_W = 0xA500;                    /* flag cleared */
    uint8_t c1 = CSR_R;
    IPRB = (IPRB & 0x0FFF) | 0x2000;
    spin(200);
    unsigned n3 = irqs;
    CSR_W = 0xA508;                    /* flag written to 1 by hand */
    uint8_t c2 = CSR_R;
    spin(200);
    unsigned n4 = irqs;
    /* The flag with WT/IT set (stopped: watchdog mode is never started). */
    CSR_W = 0xA540;
    spin(200);
    unsigned n5 = irqs;
    CSR_W = 0xA548;
    uint8_t c3 = CSR_R;
    IPRB = (IPRB & 0x0FFF) | 0x2000;
    spin(200);
    unsigned n6 = irqs;
    CSR_W = 0xA500;
    IPRB &= 0x0FFF;
    LOG("W irq wtit n=%u csr=%02x n=%u\n", n5, c3, n6);
    LOG("W irq level csr=%02x n=%u raised=%u iprb=%04x again=%u cleared=%02x n=%u wrote1=%02x n=%u\n", c0, n0, n1,
        p1, n2, c1, n3, c2, n4);
    stop();
    irq_set_handler(EXC_WDT_ITI, NULL, NULL);
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { /* counter 1 not running: elapsed time, CPU clock */
        PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023;
    }
    uint16_t iprb = IPRB;
    IPRB &= 0x0FFF;
    /* A line as each part starts, so that a part that hangs can be told. */
    printf("T at regs\n");
    regs();
    printf("T at run\n");
    for(int cks = 0; cks < 8; cks++) run(cks, 0);
    for(unsigned d = 1; d <= 8; d++) run(3, d * 37);
    for(unsigned d = 1; d <= 4; d++) run(0, d * 5);
    printf("T at rewrite\n");
    for(unsigned d = 1; d <= 8; d++) rewrite(3, d * 37);
    printf("T at misc\n");
    misc();
    printf("T at phases\n");
    phases();
    irq_restore(old);
    printf("T at irq\n");
    irq_tests();
    stop();
    IPRB = iprb;
    printf("T at print\n");
    char *s = logbuf;
    while(*s) {
        char *e = strchr(s, '\n');
        if(!e) break;
        *e = 0;
        printf("%s\n", s);
        s = e + 1;
    }
    printf("T done\n");
    return 0;
}
