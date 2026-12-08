/* gd_probe: the drive's side of the ATA/SPI protocol, measured by driving its registers
 * directly (polled, interrupts off), for the emulator's drive model. On the HIL console the
 * drive is a GDemu (optical drive emulator): what this measures there is GDemu's answers and
 * speed; a console with a real GD-ROM drive is needed for the drive's own.
 *
 * For each command it logs a line per step, with the CPU cycle count (performance
 * counter 1, elapsed-time mode) from when the command was issued:
 *   P <cmd> <step> t=<cycles> alt=<alt status> ir=<interrupt reason> bc=<byte count>
 *     sn=<sector number> err=<error> ext=<ISTEXT>
 * every change of the alternate status is logged (polling it does not clear INTRQ);
 * the data a command returns is logged as hex; then the final status read (which does).
 *
 * Read only: no command changes the disc or the drive's mode. Afterwards the drive is
 * re-initialised through KOS.
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define G1(o) (*(volatile uint8_t *)(0xA05F7000 + (o)))
#define DATA (*(volatile uint16_t *)0xA05F7080)
#define ALT 0x18
#define ERRF 0x84
#define IR 0x88
#define SN 0x8C
#define BCL 0x90
#define BCH 0x94
#define DSEL 0x98
#define STCMD 0x9C
#define ISTEXT (*(volatile uint32_t *)0xA05F6904)
#define PMCTR1H (*(volatile uint32_t *)0xFF100004)
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)

static char logbuf[64 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

static uint64_t now(void) {
    uint32_t h1, l, h2;
    do { h1 = PMCTR1H; l = PMCTR1L; h2 = PMCTR1H; } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

static uint64_t t0;
static void snap(const char *name, const char *step) {
    LOG("P %s %s t=%llu alt=%02x ir=%02x bc=%04x sn=%02x err=%02x ext=%lx\n", name, step,
        (unsigned long long)(now() - t0), G1(ALT), G1(IR), G1(BCL) | G1(BCH) << 8, G1(SN),
        G1(ERRF), (unsigned long)(ISTEXT & 1));
}

/* Poll the alternate status until `done(alt)` or a timeout (in cycles); log each change. */
static int wait_alt(const char *name, int (*done)(uint8_t), uint64_t limit) {
    uint8_t last = G1(ALT);
    snap(name, "wait");
    uint64_t start = now();
    for(;;) {
        uint8_t a = G1(ALT);
        if(a != last) { snap(name, "alt"); last = a; }
        if(done(a)) return 0;
        if(now() - start > limit) { snap(name, "timeout"); return -1; }
    }
}
static int not_busy(uint8_t a) { return !(a & 0x80); }
static int drq(uint8_t a) { return !(a & 0x80) && (a & 0x08); }
static int busy_or_drq(uint8_t a) { (void)a; return 1; }

static uint8_t data[4096];

/* One packet command: 12 bytes, reading up to `want` bytes of data back (PIO). */
static void packet(const char *name, const uint8_t pkt[12], int want) {
    const uint64_t SEC = 200000000ull;
    t0 = now();
    if(wait_alt(name, not_busy, SEC)) return;
    G1(ERRF) = 0;           /* features: PIO */
    G1(BCL) = want & 0xFF;
    G1(BCH) = want >> 8;
    t0 = now();
    G1(STCMD) = 0xA0;
    snap(name, "issued");
    if(wait_alt(name, drq, SEC)) return;
    snap(name, "packet-drq");
    for(int i = 0; i < 6; i++) DATA = pkt[2 * i] | pkt[2 * i + 1] << 8;
    snap(name, "packet-sent");
    int got = 0;
    for(int round = 0; round < 64; round++) {
        if(wait_alt(name, not_busy, 4 * SEC)) return;
        uint8_t a = G1(ALT);
        if(!(a & 0x08)) break;
        snap(name, "data-drq");
        int n = G1(BCL) | G1(BCH) << 8;
        for(int i = 0; i < n; i += 2) {
            uint16_t w = DATA;
            if(got + i + 1 < (int)sizeof data) { data[got + i] = w; data[got + i + 1] = w >> 8; }
        }
        got += n;
        snap(name, "data-read");
    }
    snap(name, "end");
    uint8_t st = G1(STCMD);
    LOG("P %s status=%02x then alt=%02x ir=%02x err=%02x ext=%lx bytes=%d\n", name, st, G1(ALT), G1(IR),
        G1(ERRF), (unsigned long)(ISTEXT & 1), got);
    int show = got < 1100 ? got : 64;
    for(int i = 0; i < show; i++) {
        if(i % 32 == 0) LOG("D %s %03x:", name, i);
        LOG(" %02x", data[i]);
        if(i % 32 == 31 || i == show - 1) LOG("\n");
    }
    (void)busy_or_drq;
}

/* Built with -DSECURITY=1: only the boot ROM's security sequence. */
static int getenv_mode_security(void) {
#ifdef SECURITY
    return 1;
#else
    return 0;
#endif
}

static void p(const char *name, uint8_t b0, uint8_t b1, uint8_t b2, uint8_t b3, uint8_t b4, uint8_t b8,
              uint8_t b9, uint8_t b10, int want) {
    uint8_t pkt[12] = { b0, b1, b2, b3, b4, 0, 0, 0, b8, b9, b10, 0 };
    packet(name, pkt, want);
}

#define GDSTAR (*(volatile uint32_t *)0xA05F7404)
#define GDLEN (*(volatile uint32_t *)0xA05F7408)
#define GDDIR (*(volatile uint32_t *)0xA05F740C)
#define GDEN (*(volatile uint32_t *)0xA05F7414)
#define GDST (*(volatile uint32_t *)0xA05F7418)
#define GDLEND (*(volatile uint32_t *)0xA05F74F8)
#define ISTNRM (*(volatile uint32_t *)0xA05F6900)

static uint8_t dmabuf[8192] __attribute__((aligned(32)));

/* Log a line whenever the drive's visible state or the interrupt bits change. */
static uint32_t last_sig = 0xFFFFFFFF;
static void watch(const char *name, const char *step) {
    uint32_t sig = G1(ALT) | G1(IR) << 8 | (ISTEXT & 1) << 16 | ((ISTNRM >> 14) & 1) << 17 | (GDST & 1) << 18;
    if(sig != last_sig) {
        LOG("P %s %s t=%llu alt=%02x ir=%02x bc=%04x ext=%lu g1end=%lu gdst=%lu lend=%lx\n", name, step,
            (unsigned long long)(now() - t0), G1(ALT), G1(IR), G1(BCL) | G1(BCH) << 8,
            (unsigned long)(ISTEXT & 1), (unsigned long)((ISTNRM >> 14) & 1), (unsigned long)(GDST & 1),
            (unsigned long)GDLEND);
        last_sig = sig;
    }
}

/* A CD_READ by DMA of `count` sectors at `fad` (data select 2: user data), moved in
   pieces of `piece` bytes. Interrupt bits are watched (and G1_DMA_END cleared after each
   piece) but nothing else is read until the end, so as not to clear INTRQ early. */
/* The G1 DMA's own time: a read by DMA in pieces of `piece` bytes, recording for each
   piece only the cycles from GDST=1 to GDST=0 (no other register read in between), and
   for the last one when the interrupt follows. */
__attribute__((unused)) static void dma_time(const char *name, uint32_t fad, int count, int piece) {
    const uint64_t SEC = 200000000ull;
    int total = count * 2048;
    static uint32_t took[512];
    ISTNRM = 1 << 14;
    t0 = now();
    if(wait_alt(name, not_busy, SEC)) return;
    G1(ERRF) = 1;
    G1(BCL) = 0; G1(BCH) = 0;
    G1(STCMD) = 0xA0;
    while(!(G1(ALT) & 0x08) && now() - t0 < SEC) {}
    uint8_t pkt[12] = { 0x30, 0x28, fad >> 16, fad >> 8, fad, 0, 0, 0, count >> 16, count >> 8, count, 0 };
    uint64_t sent = now();
    for(int i = 0; i < 6; i++) DATA = pkt[2 * i] | pkt[2 * i + 1] << 8;
    /* Data ready: the interrupt reason turns to 2. */
    while(G1(IR) != 2 && now() - sent < SEC) {}
    uint64_t ready = now();
    int n = 0;
    uint64_t intr = 0, last_end = 0;
    for(int at = 0; at < total; at += piece, n++) {
        GDSTAR = ((uint32_t)dmabuf + at) & 0x1FFFFFFF;
        GDLEN = piece; GDDIR = 1; GDEN = 1;
        uint64_t a = now();
        GDST = 1;
        while(GDST & 1) {}
        last_end = now();
        if(n < 512) took[n] = (uint32_t)(last_end - a);
    }
    while(!(ISTEXT & 1) && now() - last_end < SEC) {}
    intr = now();
    uint8_t st = G1(STCMD);
    LOG("P %s ready=%llu pieces=%d intr_after_last=%llu status=%02x took:", name, (unsigned long long)(ready - sent), n,
        (unsigned long long)(intr - last_end), st);
    for(int i = 0; i < n && i < 512; i++) {
        if(i % 32 == 0) LOG("\nD %s", name);
        LOG(" %lu", (unsigned long)took[i]);
    }
    LOG("\n");
}

__attribute__((unused)) static void dma_read(const char *name, uint32_t fad, int count, int piece) {
    const uint64_t SEC = 200000000ull;
    int total = count * 2048;
    memset(dmabuf, 0xEE, sizeof dmabuf);
    dcache_purge_range((uintptr_t)dmabuf, sizeof dmabuf);
    ISTNRM = 1 << 14;
    last_sig = 0xFFFFFFFF;
    t0 = now();
    if(wait_alt(name, not_busy, SEC)) return;
    G1(ERRF) = 1;           /* features: DMA */
    G1(BCL) = 0; G1(BCH) = 0;
    t0 = now();
    G1(STCMD) = 0xA0;
    watch(name, "issued");
    while(!(G1(ALT) & 0x08) && now() - t0 < SEC) watch(name, "to-packet");
    uint8_t pkt[12] = { 0x30, 0x28, fad >> 16, fad >> 8, fad, 0, 0, 0, count >> 16, count >> 8, count, 0 };
    for(int i = 0; i < 6; i++) DATA = pkt[2 * i] | pkt[2 * i + 1] << 8;
    watch(name, "packet-sent");
    /* Until the drive offers data (or a timeout). */
    uint64_t s = now();
    while(now() - s < SEC / 4) { watch(name, "waiting"); if((G1(ALT) & 0x88) == 0x08) break; }
    watch(name, "before-dma");
    for(int at = 0; at < total; at += piece) {
        GDSTAR = ((uint32_t)dmabuf + at) & 0x1FFFFFFF;
        GDLEN = piece;
        GDDIR = 1;
        GDEN = 1;
        GDST = 1;
        uint64_t d = now();
        while((GDST & 1) && now() - d < SEC) watch(name, "dma");
        watch(name, "piece-done");
        ISTNRM = 1 << 14;
    }
    s = now();
    while(now() - s < SEC / 4) { watch(name, "after-dma"); if(ISTEXT & 1) break; }
    watch(name, "end");
    uint8_t st = G1(STCMD);
    LOG("P %s status=%02x then alt=%02x ir=%02x ext=%lu data:", name, st, G1(ALT), G1(IR), (unsigned long)(ISTEXT & 1));
    for(int i = 0; i < 16; i++) LOG(" %02x", dmabuf[i]);
    LOG(" ... last:");
    for(int i = total - 8; i < total + 8; i++) LOG(" %02x", dmabuf[i]);
    LOG("\n");
    /* Anything after the status read? */
    s = now();
    while(now() - s < SEC / 20) watch(name, "after-status");
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { /* counter 1 not running: elapsed time, CPU clock */
        PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023;
    }
    LOG("P start alt=%02x status? ir=%02x sn=%02x err=%02x dsel=%02x ext=%lx pmcr1=%04x\n", G1(ALT), G1(IR),
        G1(SN), G1(ERRF), G1(DSEL), (unsigned long)(ISTEXT & 1), PMCR1);
#ifdef DMA
    {
        int old = irq_disable();
        dma_time("time_32", 11852, 2, 32);
        dma_time("time_2048", 11852, 4, 2048);
        dma_time("time_8192", 11852, 4, 8192);
        dma_read("dma_pieces", 11852, 2, 32);
        dma_read("dma_whole", 11852, 2, 4096);
        dma_read("dma_short", 11852, 2, 2048);
        irq_restore(old);
        goto out;
    }
#endif
    if(getenv_mode_security()) {
        /* What the boot ROM sends at power-on (seen in the emulator): */
        p("test_unit", 0x00, 0, 0, 0, 0, 0, 0, 0, 0);
        p("mode_rev", 0x11, 0, 0x12, 0, 8, 0, 0, 0, 8);
        p("unlock70", 0x70, 0x1f, 0, 0, 0, 0, 0, 0, 0);
        p("req_error_70", 0x13, 0, 0, 0, 10, 0, 0, 0, 10);
        p("sec71", 0x71, 0, 0, 0x10, 0x00, 0, 0, 0, 4096);
        p("sec71_rom", 0x71, 0x1f, 0, 0, 0, 0, 0, 0, 4096);
        p("req_error_71", 0x13, 0, 0, 0, 10, 0, 0, 0, 10);
        p("req_stat_sec", 0x10, 0, 0, 0, 10, 0, 0, 0, 10);
        goto out;
    }
    p("test_unit", 0x00, 0, 0, 0, 0, 0, 0, 0, 0);
    p("req_stat", 0x10, 0, 0, 0, 10, 0, 0, 0, 10);
    p("req_mode", 0x11, 0, 0, 0, 32, 0, 0, 0, 32);
    p("req_error", 0x13, 0, 0, 0, 10, 0, 0, 0, 10);
    p("toc_low", 0x14, 0, 0, 0x01, 0x98, 0, 0, 0, 408);
    p("toc_high", 0x14, 1, 0, 0x01, 0x98, 0, 0, 0, 408);
    p("req_error2", 0x13, 0, 0, 0, 10, 0, 0, 0, 10);
    p("ses0", 0x15, 0, 0, 0, 6, 0, 0, 0, 6);
    p("ses1", 0x15, 0, 1, 0, 6, 0, 0, 0, 6);
    p("ses2", 0x15, 0, 2, 0, 6, 0, 0, 0, 6);
    p("ses3", 0x15, 0, 3, 0, 6, 0, 0, 0, 6);
    /* CD_READ by FAD: byte 1 = data select << 4 | expected type << 1 | 0 (FAD). */
    p("read_m2f1", 0x30, 0x86, 0x00, 0x2E, 0x4C, 0, 0, 1, 2048);     /* FAD 11852, form 1 user data */
    p("read_any", 0x30, 0x80, 0x00, 0x2E, 0x4C, 0, 0, 1, 2048);
    p("read_raw", 0x30, 0xF0, 0x00, 0x2E, 0x4C, 0, 0, 1, 2352);
    p("read_far", 0x30, 0x86, 0x00, 0x00, 0x96, 0, 0, 1, 2048);      /* FAD 150: back to session 1 */
    p("read_gap", 0x30, 0x86, 0x00, 0x02, 0x00, 0, 0, 1, 2048);      /* FAD 512: past session 1 */
    p("req_error3", 0x13, 0, 0, 0, 10, 0, 0, 0, 10);
    p("read_two", 0x30, 0x86, 0x00, 0x2E, 0x4D, 0, 0, 2, 4096);
    p("req_stat2", 0x10, 0, 0, 0, 10, 0, 0, 0, 10);
out:
    irq_restore(old);
    cdrom_reinit();
    /* Through dcload in pieces: one printf per line. */
    char *s = logbuf;
    while(*s) {
        char *e = strchr(s, '\n');
        if(!e) break;
        *e = 0;
        printf("%s\n", s);
        s = e + 1;
    }
    printf("P done\n");
    return 0;
}
