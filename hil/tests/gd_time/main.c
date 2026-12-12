/* gd_time: the drive's timing, measured through its registers, for a timing model of the
 * GD-ROM drive. The same program runs on a console with a real GD-ROM drive, on one with
 * an optical drive emulator (the HIL console's GDemu), and on accucast (`accucast run`),
 * so the three can be put side by side.
 *
 * It measures whatever disc is in the drive. It reads the TOC, picks the largest data
 * area (a GD-ROM's high-density area, or a CD's largest data track), and then:
 *
 *   bus    the cost of reads and writes of the drive's registers (G1 PIO)
 *   cmd    command overhead: each non-read command, eight times
 *   size   reads of 1 to 64 sectors at one place, by PIO, one sector per DRQ: each
 *          sector's arrival time; after a far read ("cold") and again at once ("warm")
 *   rate   48-sector reads at 24 places across the area (and 6 across a GD-ROM's
 *          single-density area): the media rate by place (CAV)
 *   seek   1-sector reads at a distance d from a base (+-1 to the area's span), from
 *          three bases, twice each
 *   idle   read X, wait d (0 to 63 ms, 1 ms steps), read X+1 and X+300 (a third of a small area): rotation
 *   ahead  read X, wait 0, 20 or 200 ms, read X+k: how far the drive reads ahead
 *   dma    reads by G1 DMA, 1 to 64 sectors, cold and warm, SB_GDLEND sampled as it runs
 *   spin   CD_SEEK to a place, CD_SEEK stop (standby) and the read after it (spin-up),
 *          GET_SCD; commands a drive may not have: their errors are logged
 *
 * Every read is checksummed (FNV-1a over the user data), so the emulator's data can be
 * checked against the drive's too.
 *
 * The log is left in RAM and its address printed ("D <addr> <bytes>"), for dc-tool to fetch
 * (hil/tools/gd_time.sh). Its lines (all times in CPU cycles, performance counter 1 in elapsed-time mode):
 *   I ...                       what the drive and disc report
 *   B <what> n=<count> cyc=<total>
 *   R <sec> <label> fad=<f> n=<sectors> <pio|dma> pkt=<A0 to packet DRQ>
 *     first=<packet sent to first data> done=<packet sent to completion>
 *     intr=<completion to INTRQ> st=<status> err=<error> sum=<checksum> [more]
 *   C <t>[/<bytes>]:<r> ...     PIO: each DRQ's time from the packet sent (bytes when
 *                               not one sector), and when the host had read its data
 *   L <t>:<gdlend> ...          DMA: SB_GDLEND each time it entered another sector, from
 *                               GDST=1
 *   (on the console then: D <addr> <bytes>, T done)
 *
 * Built with -DSWAP=1 (gd_time_swap.elf) it first asks for the disc to be swapped (lid
 * open, lid closed) and has the boot ROM's drive code re-initialise the drive (which on a
 * real drive also passes a GD-ROM's security check), so that a console booted from a CD
 * can measure a GD-ROM. Interrupts are off while measuring; the drive is polled.
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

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
#define ISTNRM (*(volatile uint32_t *)0xA05F6900)
#define ISTEXT (*(volatile uint32_t *)0xA05F6904)
#define GDSTAR (*(volatile uint32_t *)0xA05F7404)
#define GDLEN (*(volatile uint32_t *)0xA05F7408)
#define GDDIR (*(volatile uint32_t *)0xA05F740C)
#define GDEN (*(volatile uint32_t *)0xA05F7414)
#define GDST (*(volatile uint32_t *)0xA05F7418)
#define GDLEND (*(volatile uint32_t *)0xA05F74F8)
#define HOLLY(a) (*(volatile uint32_t *)(0xA0000000 | (a)))
#define PMCTR1H (*(volatile uint32_t *)0xFF100004)
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)

#define SEC 200000000ull
#define MS 200000ull

static char logbuf[1536 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 400) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

static uint64_t now(void) {
    uint32_t h1, l, h2;
    do { h1 = PMCTR1H; l = PMCTR1L; h2 = PMCTR1H; } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

static void wait_cycles(uint64_t c) {
    uint64_t s = now();
    while(now() - s < c) {}
}

/* -------------------------------------------------------------------------------------- */
/* One command                                                                              */

#define MAXCH 128
struct res {
    int ok;                 /* 0: completed; -1: timeout (then aborted) */
    uint64_t pkt, first, done, intr;
    uint8_t st, err;
    uint32_t sum, bytes;
    int nch;
    uint32_t ch_t[MAXCH], ch_n[MAXCH], ch_read[MAXCH];
    int nl;
    uint32_t l_t[MAXCH], l_v[MAXCH];
};
static struct res r;

static uint8_t buf[64 * 2352 + 64] __attribute__((aligned(32)));

static uint32_t fnv(const uint8_t *p, uint32_t n, uint32_t h) {
    for(uint32_t i = 0; i < n; i++) { h ^= p[i]; h *= 16777619u; }
    return h;
}

/* Wait until the drive is not busy and has no DRQ (or `limit` passes). */
static int idle(uint64_t limit) {
    uint64_t s = now();
    while((G1(ALT) & 0x88) != 0) {
        if(now() - s > limit) return -1;
    }
    return 0;
}

/* Timeouts in a row: after five the drive is taken as not answering and the run stops. */
static int timeouts;
static void stop_run(void);

/* Abort what the drive is doing (NOP) and wait for it. */
static void abort_cmd(void) {
    if(++timeouts >= 5) stop_run();
    G1(STCMD) = 0x00;
    idle(2 * SEC);
    (void)G1(STCMD);
}

/* Issue a packet: features (bit 0: DMA), byte count limit. Returns the cycle the last
   packet word was written, or 0 on a timeout. */
static uint64_t issue(const uint8_t pkt[12], int dma, int limit) {
    memset(&r, 0, sizeof r);
    if(idle(10 * SEC)) { abort_cmd(); }
    G1(ERRF) = dma ? 1 : 0;
    G1(BCL) = limit & 0xFF;
    G1(BCH) = limit >> 8;
    (void)G1(STCMD);            /* clear a pending INTRQ */
    uint64_t a0 = now();
    G1(STCMD) = 0xA0;
    for(;;) {
        uint8_t a = G1(ALT);
        if((a & 0x88) == 0x08) break;
        if(now() - a0 > SEC) { r.ok = -1; abort_cmd(); return 0; }
    }
    uint64_t t = now();
    r.pkt = t - a0;
    for(int i = 0; i < 6; i++) DATA = pkt[2 * i] | pkt[2 * i + 1] << 8;
    return now();
}

/* Completion: the drive not busy with no DRQ; then INTRQ; then the status. */
static void finish(uint64_t sent, uint64_t limit) {
    uint64_t d;
    for(;;) {
        uint8_t a = G1(ALT);
        d = now();
        if(!(a & 0x88)) break;
        if(d - sent > limit) { r.ok = -1; abort_cmd(); break; }
    }
    r.done = d - sent;
    while(!(ISTEXT & 1) && now() - d < MS) {}
    r.intr = now() - d;
    r.st = G1(STCMD);
    r.err = G1(ERRF);
}

/* A command with its data by PIO, at most `limit` bytes a DRQ. */
static void pio(const uint8_t pkt[12], int limit, uint64_t timeout) {
    uint64_t sent = issue(pkt, 0, limit);
    if(!sent) return;
    uint32_t h = 2166136261u, got = 0;
    for(;;) {
        uint8_t a;
        uint64_t t;
        for(;;) {
            a = G1(ALT);
            t = now();
            if(!(a & 0x80)) break;
            if(t - sent > timeout) { r.ok = -1; abort_cmd(); return; }
        }
        if(!(a & 0x08)) break;
        int n = G1(BCL) | G1(BCH) << 8;
        if(r.nch == 0) r.first = t - sent;
        for(int i = 0; i < n; i += 2) {
            uint16_t w = DATA;
            if(got + i + 1 < sizeof buf) { buf[got + i] = w; buf[got + i + 1] = w >> 8; }
        }
        if(r.nch < MAXCH) {
            r.ch_t[r.nch] = t - sent;
            r.ch_n[r.nch] = n;
            r.ch_read[r.nch] = now() - sent;
        }
        r.nch++;
        got += n;
        if(n == 0) break;
    }
    if(r.nch == 0) r.first = 0;
    r.bytes = got;
    finish(sent, timeout);
    /* The checksum after completion: it takes about 9 cycles a byte. */
    r.sum = fnv(buf, got < sizeof buf ? got : sizeof buf, h);
}

/* A read by G1 DMA, all of it in one DMA; SB_GDLEND sampled while it runs. */
static void dma(const uint8_t pkt[12], uint32_t bytes, uint64_t timeout) {
    dcache_purge_range((uintptr_t)buf, sizeof buf);
    ISTNRM = 1 << 14;
    uint64_t sent = issue(pkt, 1, 0);
    if(!sent) return;
    /* The drive has data: interrupt reason 2 (I/O, data), or it fails. */
    uint64_t t;
    for(;;) {
        uint8_t ir = G1(IR), a = G1(ALT);
        t = now();
        if(ir == 2) break;
        if(!(a & 0x80) && !(a & 0x08)) break;      /* completed (an error) */
        if(t - sent > timeout) { r.ok = -1; abort_cmd(); return; }
    }
    r.first = t - sent;
    if(G1(IR) == 2) {
        GDSTAR = ((uint32_t)buf) & 0x1FFFFFE0;
        GDLEN = bytes;
        GDDIR = 1;
        GDEN = 1;
        uint64_t s = now();
        GDST = 1;
        uint32_t last = 0xFFFFFFFF;
        for(;;) {
            uint32_t v = GDLEND, st = GDST;
            uint64_t u = now();
            /* Each time it moves into another sector (it counts in 32-byte steps). */
            if((v >> 11) != last && r.nl < MAXCH) { r.l_t[r.nl] = u - s; r.l_v[r.nl] = v; r.nl++; last = v >> 11; }
            if(!(st & 1)) break;
            if(u - s > timeout) { r.ok = -1; GDEN = 0; abort_cmd(); return; }
        }
        r.ch_t[0] = now() - sent;    /* DMA end, from the packet */
        r.nch = 1;
        r.ch_n[0] = bytes;
    }
    finish(sent, timeout);
    dcache_inval_range((uintptr_t)buf, sizeof buf);
    r.bytes = bytes;
    r.sum = fnv(buf, bytes, 2166136261u);
    ISTNRM = 1 << 14;
}

static void out(const char *sec, const char *label, uint32_t fad, uint32_t n, int is_dma, const char *more) {
    if(!r.ok) timeouts = 0;
    LOG("R %s %s fad=%lu n=%lu %s pkt=%llu first=%llu done=%llu intr=%llu st=%02x err=%02x sum=%08lx bytes=%lu%s%s%s\n",
        sec, label, (unsigned long)fad, (unsigned long)n, is_dma ? "dma" : "pio", (unsigned long long)r.pkt,
        (unsigned long long)r.first, (unsigned long long)r.done, (unsigned long long)r.intr, r.st, r.err,
        (unsigned long)r.sum, (unsigned long)r.bytes, r.ok ? " timeout" : "", more ? " " : "", more ? more : "");
    if(!is_dma && r.nch > 0 && r.bytes > 0) {
        LOG("C");
        for(int i = 0; i < r.nch && i < MAXCH; i++) {
            if(r.ch_n[i] == 2048) LOG(" %lu", (unsigned long)r.ch_t[i]);
            else LOG(" %lu/%lu", (unsigned long)r.ch_t[i], (unsigned long)r.ch_n[i]);
            LOG(":%lu", (unsigned long)r.ch_read[i]);
        }
        LOG("\n");
    }
    if(is_dma && r.nl) {
        LOG("L");
        for(int i = 0; i < r.nl; i++) LOG(" %lu:%lu", (unsigned long)r.l_t[i], (unsigned long)r.l_v[i]);
        if(r.nch) LOG(" end %lu", (unsigned long)r.ch_t[0]);
        LOG("\n");
    }
}

static void hexdump(const char *what, int n) {
    for(int i = 0; i < n; i++) {
        if(i % 32 == 0) LOG("I %s %03x:", what, i);
        LOG(" %02x", buf[i]);
        if(i % 32 == 31 || i == n - 1) LOG("\n");
    }
}

/* CD_READ's byte 1: user data (data select 2) of the type the area's sectors have (Mode 2
   Form 1 for Mode 2 sectors, else any type), by FAD. SPI 8.2 says a Mode 2 sector's subheader
   may not be left out; the GDemu reads the data alone either way, a real drive may not. */
static uint8_t rsel = 0x20;

static void read_pkt(uint8_t p[12], uint32_t fad, uint32_t n) {
    uint8_t q[12] = { 0x30, rsel, fad >> 16, fad >> 8, fad, 0, 0, 0, n >> 16, n >> 8, n, 0 };
    memcpy(p, q, 12);
}

static void rd(uint32_t fad, uint32_t n, int limit) {
    uint8_t p[12];
    read_pkt(p, fad, n);
    pio(p, limit, 10 * SEC);
}

static void rd_dma(uint32_t fad, uint32_t n) {
    uint8_t p[12];
    read_pkt(p, fad, n);
    dma(p, n * 2048, 10 * SEC);
}

static void simple(uint8_t c, uint8_t b1, uint8_t b2, uint8_t b3, uint8_t b4, int limit) {
    uint8_t p[12] = { c, b1, b2, b3, b4, 0, 0, 0, 0, 0, 0, 0 };
    pio(p, limit, 10 * SEC);
}

/* -------------------------------------------------------------------------------------- */
/* The disc                                                                                 */

static uint8_t toc[2][408];
static int gd;                  /* a GD-ROM: two areas */
static uint32_t lo, hi;         /* the area measured: [lo, hi) */
static uint32_t sd_lo, sd_hi;   /* a GD-ROM's single-density data */

static int readable(uint32_t fad) {
    rd(fad, 1, 2048);
    return r.ok == 0 && !(r.st & 1) && r.bytes == 2048;
}

/* The data tracks of a TOC: start and end (the next track's start, or the lead-out). */
static int spans(const uint8_t *t, uint32_t s[][2], int max) {
    int first = t[397], last = t[401], k = 0;
    if(first < 1 || last > 99 || first > last) return 0;
    for(int n = first; n <= last && k < max; n++) {
        const uint8_t *e = t + 4 * (n - 1);
        if(!(e[0] & 0x40)) continue;
        uint32_t a = e[1] << 16 | e[2] << 8 | e[3];
        uint32_t b = n < last ? (uint32_t)(t[4 * n + 1] << 16 | t[4 * n + 2] << 8 | t[4 * n + 3])
                              : (uint32_t)(t[405] << 16 | t[406] << 8 | t[407]);
        if(b > a) { s[k][0] = a; s[k][1] = b; k++; }
    }
    return k;
}

/* The end of the sectors readable from `a` on, up to `b`: forward in doubling steps to the
   first that fails, then by bisection. (A track can end long before the TOC's next start:
   on a multi-session CD-R the gap between sessions holds nothing.) */
static uint32_t readable_end(uint32_t a, uint32_t b) {
    if(b <= a || !readable(a)) return a;
    uint32_t good = a, bad = b, step = 64;
    while(good + step < b) {
        if(!readable(good + step)) { bad = good + step; break; }
        good += step;
        step *= 2;
    }
    if(bad == b) {
        if(readable(b - 1)) return b;
        bad = b - 1;
    }
    while(bad - good > 1) {
        uint32_t m = good + (bad - good) / 2;
        if(readable(m)) good = m; else bad = m;
    }
    return bad;
}

/* The mode of the sector at `fad` (byte 15 of the raw sector), read whole (data select F). */
static int sector_mode(uint32_t fad) {
    uint8_t p[12] = { 0x30, 0xF0, fad >> 16, fad >> 8, fad, 0, 0, 0, 0, 0, 1, 0 };
    pio(p, 2352, 10 * SEC);
    out("info", "raw", fad, 1, 0, 0);
    return r.bytes == 2352 ? buf[15] : -1;
}

static void disc(void) {
    simple(0x10, 0, 0, 0, 10, 10);
    out("info", "req_stat", 0, 0, 0, 0);
    hexdump("req_stat", r.bytes);
    simple(0x11, 0, 0, 0, 32, 32);
    out("info", "req_mode", 0, 0, 0, 0);
    hexdump("req_mode", r.bytes);
    for(int a = 0; a < 2; a++) {
        simple(0x14, a, 0, 0x01, 0x98, 408);
        out("info", a ? "toc_hd" : "toc_sd", 0, 0, 0, 0);
        memcpy(toc[a], buf, 408);
        LOG("I toc%d first=%d last=%d leadout=%lu entries:", a, toc[a][397], toc[a][401],
            (unsigned long)(toc[a][405] << 16 | toc[a][406] << 8 | toc[a][407]));
        for(int n = 1; n <= 99; n++) {
            const uint8_t *e = toc[a] + 4 * (n - 1);
            if(e[0] == 0xFF) continue;
            LOG(" %d:%02x:%lu", n, e[0], (unsigned long)(e[1] << 16 | e[2] << 8 | e[3]));
        }
        LOG("\n");
    }
    for(int s = 0; s < 4; s++) {
        simple(0x15, 0, s, 0, 6, 6);
        out("info", "req_ses", s, 0, 0, 0);
        hexdump("req_ses", r.bytes);
    }
    simple(0x10, 0, 0, 0, 10, 10);
    gd = (buf[1] >> 4) == 8;
    uint32_t s[99][2];
    if(gd) {
        int k = spans(toc[1], s, 99);
        lo = k ? s[0][0] : 45150;
        hi = k ? s[k - 1][1] : 45150;
        int j = spans(toc[0], s, 99);
        sd_lo = j ? s[0][0] : 0;
        sd_hi = j ? s[0][1] : 0;
        /* A data track before an audio one ends 150 sectors before it (the pregap). */
        if(j && sd_hi - sd_lo > 302 && toc[0][401] > toc[0][397]) sd_hi -= 152;
        if(sd_hi > sd_lo) sd_hi = readable_end(sd_lo, sd_hi);
    } else {
        /* The data track with the most readable sectors. */
        int k = spans(toc[0], s, 99);
        lo = hi = 150;
        for(int i = 0; i < k; i++) {
            int m = sector_mode(s[i][0]);
            rsel = m == 2 ? 0x28 : 0x20;
            uint32_t e = readable_end(s[i][0], s[i][1]);
            LOG("I track at %lu mode %d readable to %lu\n", (unsigned long)s[i][0], m, (unsigned long)e);
            if(e - s[i][0] > hi - lo) { lo = s[i][0]; hi = e; }
        }
    }
    if(hi > lo) {
        int m = sector_mode(lo + (hi - lo) / 2);
        rsel = m == 2 ? 0x28 : 0x20;
        LOG("I mode %d select %02x\n", m, rsel);
        if(gd) hi = readable_end(lo, hi);
    }
    LOG("I disc %s area %lu-%lu sd %lu-%lu\n", gd ? "gd" : "cd", (unsigned long)lo, (unsigned long)hi,
        (unsigned long)sd_lo, (unsigned long)sd_hi);
}

/* A place `num`/`den` of the way across the area, leaving room for `n` sectors. */
static uint32_t at(uint32_t num, uint32_t den, uint32_t n) {
    uint32_t span = hi - lo > n ? hi - lo - n : 1;
    return lo + (uint32_t)((uint64_t)span * num / den);
}

/* -------------------------------------------------------------------------------------- */
/* Sections                                                                                 */

static void bus(void) {
    uint64_t s = now();
    for(int i = 0; i < 256; i++) (void)G1(ALT);
    LOG("B alt_read n=256 cyc=%llu\n", (unsigned long long)(now() - s));
    s = now();
    for(int i = 0; i < 256; i++) (void)G1(SN);
    LOG("B sn_read n=256 cyc=%llu\n", (unsigned long long)(now() - s));
    s = now();
    for(int i = 0; i < 256; i++) (void)*(volatile uint16_t *)(0xA05F7000 + ALT);
    LOG("B alt_read16 n=256 cyc=%llu\n", (unsigned long long)(now() - s));
    uint8_t d = G1(DSEL);
    s = now();
    for(int i = 0; i < 256; i++) G1(DSEL) = d;
    (void)G1(ALT);
    LOG("B dsel_write n=256 cyc=%llu\n", (unsigned long long)(now() - s));
    s = now();
    for(int i = 0; i < 256; i++) (void)ISTEXT;
    LOG("B istext_read n=256 cyc=%llu\n", (unsigned long long)(now() - s));
    s = now();
    for(int i = 0; i < 256; i++) (void)GDST;
    LOG("B gdst_read n=256 cyc=%llu\n", (unsigned long long)(now() - s));
    /* The G1 bus timing registers, as the boot ROM and KOS left them. */
    LOG("I g1regs");
    for(uint32_t a = 0x005F7480; a <= 0x005F74B8; a += 4) LOG(" %lx=%08lx", (unsigned long)(a & 0xFFF), (unsigned long)HOLLY(a));
    LOG(" gdapro=%08lx\n", (unsigned long)HOLLY(0x005F74B8));
    /* The data port: one sector read by PIO, then the words timed one by one. */
    uint8_t p[12];
    read_pkt(p, lo, 1);
    uint64_t sent = issue(p, 0, 2048);
    if(sent) {
        while((G1(ALT) & 0x88) != 0x08 && now() - sent < 10 * SEC) {}
        uint64_t a = now();
        for(int i = 0; i < 1024; i++) (void)DATA;
        LOG("B data_read16 n=1024 cyc=%llu\n", (unsigned long long)(now() - a));
        finish(sent, 10 * SEC);
    }
}

static void cmds(void) {
    for(int k = 0; k < 8; k++) {
        simple(0x00, 0, 0, 0, 0, 0);     out("cmd", "test_unit", 0, 0, 0, 0);
        simple(0x10, 0, 0, 0, 10, 10);   out("cmd", "req_stat", 0, 0, 0, 0);
        simple(0x11, 0, 0, 0, 32, 32);   out("cmd", "req_mode", 0, 0, 0, 0);
        simple(0x13, 0, 0, 0, 10, 10);   out("cmd", "req_error", 0, 0, 0, 0);
        simple(0x14, 0, 0, 1, 0x98, 408); out("cmd", "get_toc", 0, 0, 0, 0);
        simple(0x15, 0, 0, 0, 6, 6);     out("cmd", "req_ses", 0, 0, 0, 0);
    }
}

static void sizes(void) {
    static const uint32_t ns[] = { 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 24, 32, 48, 64 };
    uint32_t a = at(1, 4, 64), far = at(3, 4, 64);
    for(unsigned i = 0; i < sizeof ns / sizeof ns[0]; i++) {
        rd(far, 1, 2048);
        rd(a, ns[i], 2048);
        out("size", "cold", a, ns[i], 0, 0);
        rd(a, ns[i], 2048);
        out("size", "warm", a, ns[i], 0, 0);
        rd(a + ns[i], ns[i], 2048);
        out("size", "next", a + ns[i], ns[i], 0, 0);
    }
    /* The byte count limit: 16 sectors with the largest limit. */
    rd(far, 1, 2048);
    rd(a, 16, 0xFFFE);
    out("size", "limit_fffe", a, 16, 0, 0);
}

static void rates(void) {
    for(uint32_t i = 0; i < 24; i++) {
        uint32_t f = at(i, 23, 48);
        rd(f, 48, 2048);
        out("rate", "area", f, 48, 0, 0);
    }
    if(gd && sd_hi > sd_lo + 48) {
        for(uint32_t i = 0; i < 6; i++) {
            uint32_t f = sd_lo + (uint32_t)((uint64_t)(sd_hi - sd_lo - 48) * i / 5);
            rd(f, 48, 2048);
            out("rate", "sd", f, 48, 0, 0);
        }
    }
}

static void seeks(void) {
    static const int32_t ds[] = { 0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192,
                                  16384, 32768, 65536, 131072, 262144, 524288 };
    const uint32_t bases[3] = { at(1, 10, 1), at(1, 2, 1), at(9, 10, 1) };
    char more[48];
    for(int rep = 0; rep < 2; rep++)
        for(int b = 0; b < 3; b++)
            for(unsigned i = 0; i < sizeof ds / sizeof ds[0]; i++)
                for(int sign = 1; sign >= -1; sign -= 2) {
                    if(ds[i] == 0 && sign < 0) continue;
                    int64_t t = (int64_t)bases[b] + sign * (int64_t)ds[i];
                    if(t < lo || t >= hi) continue;
                    rd(bases[b], 1, 2048);
                    rd((uint32_t)t, 1, 2048);
                    snprintf(more, sizeof more, "base=%lu d=%ld rep=%d", (unsigned long)bases[b], (long)(sign * ds[i]), rep);
                    out("seek", "to", (uint32_t)t, 1, 0, more);
                }
}

static void idles(void) {
    uint32_t far = hi - lo > 900 ? 300 : (hi - lo) / 3;
    uint32_t x = at(1, 3, far + 1);
    char more[32];
    for(int k = 0; k < 2; k++) {
        uint32_t step = k ? far : 1;
        for(int d = 0; d < 64; d++) {
            rd(x, 1, 2048);
            wait_cycles(d * MS);
            rd(x + step, 1, 2048);
            snprintf(more, sizeof more, "wait_ms=%d step=%lu", d, (unsigned long)step);
            out("idle", "after", x + step, 1, 0, more);
        }
    }
}

static void aheads(void) {
    static const uint32_t ks[] = { 1, 2, 4, 8, 16, 24, 32, 48, 64, 96, 128, 192, 256 };
    static const int waits[] = { 0, 20, 200 };
    uint32_t x = at(2, 3, 300);
    char more[32];
    for(int w = 0; w < 3; w++)
        for(unsigned i = 0; i < sizeof ks / sizeof ks[0]; i++) {
            rd(at(1, 6, 1), 1, 2048);      /* away first, so that X is read fresh */
            rd(x, 1, 2048);
            wait_cycles(waits[w] * MS);
            rd(x + ks[i], 1, 2048);
            snprintf(more, sizeof more, "wait_ms=%d k=%lu", waits[w], (unsigned long)ks[i]);
            out("ahead", "k", x + ks[i], 1, 0, more);
        }
}

static void dmas(void) {
    static const uint32_t ns[] = { 1, 4, 16, 64 };
    uint32_t a = at(1, 4, 64), far = at(3, 4, 64);
    for(unsigned i = 0; i < sizeof ns / sizeof ns[0]; i++) {
        rd(far, 1, 2048);
        rd_dma(a, ns[i]);
        out("dma", "cold", a, ns[i], 1, 0);
        rd_dma(a, ns[i]);
        out("dma", "warm", a, ns[i], 1, 0);
        rd_dma(a + ns[i], ns[i]);
        out("dma", "next", a + ns[i], ns[i], 1, 0);
    }
}

/* Commands that move the head or stop the disc (a drive may not have them all). */
static void spins(void) {
    uint32_t f = at(1, 2, 1), g = at(9, 10, 1);
    rd(at(1, 10, 1), 1, 2048);
    simple(0x21, 1, g >> 16, g >> 8, g, 0);        /* CD_SEEK to a FAD */
    out("spin", "seek_fad", g, 0, 0, 0);
    rd(g, 1, 2048);
    out("spin", "read_after_seek", g, 1, 0, 0);
    simple(0x40, 1, 0, 0, 14, 14);                 /* GET_SCD, subcode Q */
    out("spin", "get_scd_q", 0, 0, 0, 0);
    hexdump("scd", r.bytes);
    simple(0x21, 4, 0, 0, 0, 0);                   /* CD_SEEK pause */
    out("spin", "pause", 0, 0, 0, 0);
    simple(0x13, 0, 0, 0, 10, 10);
    out("spin", "req_error", 0, 0, 0, 0);
    hexdump("err", r.bytes);
    simple(0x21, 3, 0, 0, 0, 0);                   /* CD_SEEK stop: standby */
    out("spin", "stop", 0, 0, 0, 0);
    /* The drive's state until it reads STANDBY, for up to 5 s. */
    uint64_t s = now();
    uint8_t last = 0xFF;
    while(now() - s < 5 * SEC) {
        uint8_t v = G1(SN);
        if(v != last) { LOG("I spin sn=%02x t=%llu\n", v, (unsigned long long)(now() - s)); last = v; }
        if((v & 0x0F) == 2) break;
    }
    simple(0x10, 0, 0, 0, 10, 10);
    out("spin", "req_stat_stopped", 0, 0, 0, 0);
    hexdump("stat", r.bytes);
    wait_cycles(500 * MS);
    rd(f, 1, 2048);
    out("spin", "read_from_standby", f, 1, 0, 0);
    rd(f + 1, 1, 2048);
    out("spin", "read_next", f + 1, 1, 0, 0);
    /* CD_READ2 (pre-read address) */
    uint8_t p[12] = { 0x31, 0x20, f >> 16, f >> 8, f, 0, 0, 4, g >> 16, g >> 8, g, 0 };
    pio(p, 2048, 10 * SEC);
    out("spin", "read2", f, 4, 0, 0);
    rd(g, 1, 2048);
    out("spin", "read_preread", g, 1, 0, 0);
    simple(0x10, 0, 0, 0, 10, 10);
    out("spin", "req_stat_end", 0, 0, 0, 0);
    hexdump("stat", r.bytes);
}

/* -------------------------------------------------------------------------------------- */

static int old_irq;
static uint64_t t_start;

/* Leave the log for dc-tool and return (also when the drive stops answering). */
static void finish_run(void) {
    irq_restore(old_irq);
    cdrom_reinit();
    /* The log stays in RAM: dcload's console stalls after a few KB, so dc-tool fetches it
       (hil/tools/gd_time.sh; on accucast, `run --dump-ram`). */
    dcache_wback_range((uintptr_t)logbuf, logn + 1);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)logbuf & 0x1FFFFFFF) | 0x80000000), logn);
    printf("T done\n");
}

static void stop_run(void) {
    LOG("I stopped: the drive did not answer five times in a row\n");
    LOG("I total %llu\n", (unsigned long long)(now() - t_start));
    printf("T stopped: the drive does not answer\n");
    finish_run();
    exit(0);
}

/* A section, with a line on the console that it has started. */
static void section(const char *name, void (*f)(void)) {
    printf("T %s\n", name);
    uint64_t t = now();
    f();
    LOG("I section %s %llu\n", name, (unsigned long long)(now() - t));
}

int main(void) {
#ifdef SWAP
    printf("T swap: open the lid, put the disc to measure in, close the lid\n");
    {
        uint64_t s;
        if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
        s = now();
        while((G1(SN) & 0x0F) != 6 && now() - s < 600 * SEC) thd_sleep(100);
        printf("T swap: lid open\n");
        while(((G1(SN) & 0x0F) == 6 || (G1(SN) & 0x0F) == 0) && now() - s < 1200 * SEC) thd_sleep(100);
        printf("T swap: lid closed, sn=%02x\n", G1(SN));
        int rv;
        do { rv = cdrom_reinit(); thd_sleep(100); } while(rv != ERR_OK && now() - s < 1300 * SEC);
        printf("T swap: reinit %d\n", rv);
    }
#endif
    old_irq = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) {    /* counter 1 not running: elapsed time, CPU clock */
        PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023;
    }
    uint64_t start = t_start = now();
    printf("T disc\n");
    LOG("I start alt=%02x ir=%02x sn=%02x err=%02x dsel=%02x ext=%lx\n", G1(ALT), G1(IR), G1(SN), G1(ERRF),
        G1(DSEL), (unsigned long)(ISTEXT & 1));
    disc();
    if(hi > lo + 100) {
        section("bus", bus);
        section("cmd", cmds);
        section("size", sizes);
        section("rate", rates);
        section("seek", seeks);
        section("idle", idles);
        section("ahead", aheads);
        section("dma", dmas);
        section("spin", spins);
    } else {
        LOG("I no data area of 100 sectors or more: nothing measured\n");
    }
    LOG("I total %llu\n", (unsigned long long)(now() - start));
    finish_run();
    return 0;
}
