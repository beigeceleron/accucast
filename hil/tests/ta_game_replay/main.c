/* ta_game_replay: a game's input to the TA, recorded on the emulator (ACCUCAST_TA_RECORD, packed
 * by hil/tools/ta_game_replay_pack.py and built in: blob.S, BLOB), sent again at the game's
 * pace and timed, interrupts off. The registers the list init reads (and the display's
 * framebuffer ones) are set from the recording; the list init is written at the game's
 * SPG line and cycle into it; then each event at the cycle from the list init the game
 * sent it, later by `lag`: how much later than the game's TA this TA took the last line
 * sent (the game would have been held that much; its own holds are in its times):
 *  - a run of lines the game's CPU sent close together, by CH2-DMA (the CPU cannot read
 *    lines from RAM as fast as the game made them), once the DMA before is over;
 *  - the game's own CH2-DMAs, so;
 *  - a TA register written, a word to the FIFO.
 * The TA's list end bits (ISTNRM 7, 8, 9, 10, 21) are polled while it waits (for an event's
 * cycle, for a DMA's end) and after every 16th event, and the cycle each is first seen
 * kept. Each send is made REPS times with the display on, then once with its framebuffer
 * read off:
 *
 *   TR <name> rep=<r> disp=<0/1> end=<t> dmat=<c> lag=<a>,<b>,<c>,<d> b7=<t> b8=<t> b9=<t> b10=<t> b21=<t> err=<ISTERR>
 *
 * end: the cycle the last DMA was seen over; dmat: the DMAs' cycles, each from its start to
 * its end seen (how fast the TA took the lines); lag: the most over the first quarter,
 * half, three quarters and all of the events; bN: the cycle bit N was first seen (0: not).
 *
 * Then the TA's own pace: all the lines (the game's DMAs' too, in order) by CH2-DMAs of
 * CHUNK lines one after another as fast as they go, from the same line, BURSTS times with
 * the display on and once off:
 *
 *   TB <name> rep=<r> disp=<0/1> end=<t> at=<t1>,...,<t8> b7=<t> b8=<t> b9=<t> b10=<t> b21=<t> err=<ISTERR>
 *
 * end: the last DMA's end seen; at: the cycle each eighth of the lines had been taken
 * (its DMA's end seen).
 *
 * Then the same by CH2-DMAs of 64 lines, the display off, twice, each DMA's end seen:
 *
 *   TC <name> rep=<r> t=<t1>,<t2>,...
 *
 * (the k-th the cycle lines 64k-63..64k had been taken, the last for the rest): what each
 * part of the game's input costs the TA (`hil/tools/ta_game_replay_chunks.py`).
 *
 * Cycles from the list init. With PRINT_LINES (the emulator's build) the records are
 * printed; else left in RAM for dc-tool-ip -d (spg_fetch.sh).
 *
 *   hil/tools/ta_game_replay.sh <ta_N.bin> ...
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#ifndef NAME
#define NAME "frame"
#endif
#define REPS 3

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define PMCTR1L R32(0xFF100008u)
#define PMCR1 (*(volatile uint16_t *)0xFF000084u)
#define DMAC_REG(ch, off) R32(0xFFA00000u + (ch) * 0x10u + (off))
#define SAR(ch) DMAC_REG(ch, 0x0)
#define DAR(ch) DMAC_REG(ch, 0x4)
#define TCR(ch) DMAC_REG(ch, 0x8)
#define CHCR(ch) DMAC_REG(ch, 0xC)
#define C2DSTAT R32(0xA05F6800u)
#define C2DLEN R32(0xA05F6804u)
#define C2DST R32(0xA05F6808u)
#define ISTNRM R32(0xA05F6900u)
#define ISTERR R32(0xA05F6908u)
#define SPG_STATUS R32(0xA05F810Cu)
#define TA_LIST_INIT R32(0xA05F8144u)
#define PVR_REG(off) R32(0xA05F8000u + (off))
#define PHYS(a) ((a) & 0x1FFFFFFFu)

#define END_CH2 (1u << 19)
#define BITS (1u << 7 | 1u << 8 | 1u << 9 | 1u << 10 | 1u << 21)
#define LIMIT 400000u /* polls after the last event: about 20 ms */

extern const uint32_t blob[];

static char logbuf[48 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

/* An event: the cycle the game sent it, the cycle its TA took it, kind << 24 | a, b. */
typedef struct { uint32_t t, taken, ka, b; } event_t;

/* Cycles from a DMA's last line taken to its end seen (the end's own time, a poll). */
#define SLACK 40

static uint32_t nev, nlines, gline, ginto, nregs;
static const uint32_t *regs;
static const event_t *ev;
static const uint32_t *lines;

/* The first cycle each bit was seen, and the last CH2-DMA's end. */
static uint32_t seen[32];

static inline void poll(uint32_t t) {
    uint32_t v = ISTNRM & (BITS | END_CH2);
    if(v) {
        for(int b = 7; b < 22; b++)
            if((v >> b & 1) && !seen[b]) seen[b] = t;
        ISTNRM = v;
    }
}

/* The CH2-DMA under way, if any: until its end (one at a time, as the game sends them);
 * the cycle it was seen over (0: none was under way). */
static uint32_t ch2_wait(uint32_t t0) {
    if(!(CHCR(2) & 1)) return 0;
    uint32_t now;
    while(!(CHCR(2) & 2)) poll(PMCTR1L - t0);
    now = PMCTR1L - t0;
    (void)CHCR(2);
    CHCR(2) = 0;
    return now;
}

/* `bytes` from line `a` to the TA's FIFO by CH2-DMA. */
static void ch2_send(uint32_t a, uint32_t bytes) {
    SAR(2) = PHYS((uint32_t)(uintptr_t)(lines + 8 * a));
    DAR(2) = 0;
    TCR(2) = bytes / 32;
    CHCR(2) = 1u << 12 | 2u << 8 | 1u << 7 | 4u << 4 | 1u;
    C2DSTAT = 0x10000000u;
    C2DLEN = bytes;
    C2DST = 1;
}

static uint32_t line(void) { return SPG_STATUS & 0x3FF; }

static uint32_t start(int disp);

static void once(int rep, int disp) {
    uint32_t t0 = start(disp), lag = 0, most = 0, lags[4] = {0}, end = 0, taken = 0, began = 0, dmat = 0;
    for(uint32_t i = 0; i < nev; i++) {
        const event_t *e = &ev[i];
        uint32_t kind = e->ka >> 24, a = e->ka & 0xFFFFFF;
        uint32_t target = e->t + lag, now;
        while((now = PMCTR1L - t0) < target) poll(now);
        if(kind == 1 || kind == 3) {
            /* The DMA before: once it is over, how much later than the game's its last
             * line was taken is the lag from here on. */
            uint32_t done = ch2_wait(t0);
            if(done) {
                lag = done > taken + SLACK ? done - taken - SLACK : 0;
                if(lag > most) most = lag;
                dmat += done - began;
            }
            now = PMCTR1L - t0;
            if(now < e->t + lag) {
                /* (The wait for the DMA before moved the lag on: wait for it.) */
                while((now = PMCTR1L - t0) < e->t + lag) poll(now);
            }
            began = now;
            ch2_send(a, kind == 1 ? e->b * 32 : e->b);
            taken = e->taken;
        } else if(kind == 4) {
            PVR_REG(a) = e->b;
        } else if(kind == 2) {
            R32(0xB0000000u) = e->b;
        }
        now = PMCTR1L - t0;
        if((i & 15) == 15) poll(now);
        if(i + 1 == nev / 4) lags[0] = most;
        if(i + 1 == nev / 2) lags[1] = most;
        if(i + 1 == 3 * nev / 4) lags[2] = most;
        end = now;
    }
    uint32_t done = ch2_wait(t0);
    if(done) {
        lag = done > taken + SLACK ? done - taken - SLACK : 0;
        if(lag > most) most = lag;
        dmat += done - began;
        end = done;
    }
    lags[3] = most;
    for(uint32_t i = 0; i < LIMIT; i++) {
        poll(PMCTR1L - t0);
        if(!(CHCR(2) & 1) || (CHCR(2) & 2)) {
            /* Done when every bit seen so far stays and no list end comes for a while. */
            if(i > 20000) break;
        }
    }
    LOG("TR %s rep=%d disp=%d end=%lu dmat=%lu lag=%lu,%lu,%lu,%lu b7=%lu b8=%lu b9=%lu b10=%lu b21=%lu err=%08lx\n", NAME, rep,
        disp, end, dmat, lags[0], lags[1], lags[2], lags[3], seen[7], seen[8], seen[9], seen[10], seen[21], ISTERR);
    (void)CHCR(2);
    CHCR(2) = 0;
}

/* The game's line, the cycle into it: the list init. */
static uint32_t start(int disp) {
    memset(seen, 0, sizeof seen);
    for(uint32_t i = 0; i < nregs; i++) PVR_REG(regs[2 * i]) = regs[2 * i + 1];
    if(!disp) PVR_REG(0x44) &= ~1u;
    ISTERR = 0xFFFFFFFFu;
    ISTNRM = BITS | END_CH2;
    while(line() == gline) {}
    while(line() != gline) {}
    uint32_t w = PMCTR1L;
    while(PMCTR1L - w < ginto) {}
    TA_LIST_INIT = 0x80000000u;
    (void)TA_LIST_INIT;
    return PMCTR1L;
}

#define CHUNK 512u
#define BURSTS 3

static void burst(int rep, int disp) {
    uint32_t t0 = start(disp), at[8] = {0}, end = 0;
    for(uint32_t a = 0; a < nlines; a += CHUNK) {
        uint32_t n = nlines - a < CHUNK ? nlines - a : CHUNK;
        ch2_send(a, n * 32);
        end = 0;
        while(!end) end = ch2_wait(t0);
        for(int k = 0; k < 8; k++)
            if(!at[k] && a + n >= (k + 1) * nlines / 8) at[k] = end;
    }
    for(uint32_t i = 0; i < 20000; i++) poll(PMCTR1L - t0);
    LOG("TB %s rep=%d disp=%d end=%lu at=%lu,%lu,%lu,%lu,%lu,%lu,%lu,%lu b7=%lu b8=%lu b9=%lu b10=%lu b21=%lu err=%08lx\n", NAME, rep,
        disp, end, at[0], at[1], at[2], at[3], at[4], at[5], at[6], at[7], seen[7], seen[8], seen[9], seen[10], seen[21], ISTERR);
}

#define SMALL 64u
#define MAXC 1024u

static void chunks(int rep) {
    static uint32_t ends[MAXC];
    uint32_t t0 = start(0), k = 0;
    for(uint32_t a = 0; a < nlines && k < MAXC; a += SMALL) {
        uint32_t n = nlines - a < SMALL ? nlines - a : SMALL;
        ch2_send(a, n * 32);
        uint32_t end = 0;
        while(!end) end = ch2_wait(t0);
        ends[k++] = end;
    }
    for(uint32_t i = 0; i < 20000; i++) poll(PMCTR1L - t0);
    LOG("TC %s rep=%d t=", NAME, rep);
    for(uint32_t i = 0; i < k; i++) LOG(i ? ",%lu" : "%lu", ends[i]);
    LOG("\n");
}

static const pvr_init_params_t PARAMS = {
    .opb_sizes = { PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16, PVR_BINSIZE_16 },
    .vertex_buf_size = 512 * 1024,
    .opb_overflow_count = 3
};

int main(void) {
    pvr_init(&PARAMS);
    pvr_wait_ready();
    pvr_scene_begin();
    pvr_list_begin(PVR_LIST_OP_POLY);
    pvr_list_finish();
    pvr_scene_finish();
    pvr_wait_ready();
    pvr_wait_render_done();
    for(int i = 0; i < 3; i++) vid_waitvbl();

    if(blob[0] != 0x4B505254u) { printf("T bad blob\n"); return 1; }
    nev = blob[1]; nlines = blob[2]; gline = blob[3]; ginto = blob[4]; nregs = blob[5];
    regs = blob + 6;
    ev = (const event_t *)(regs + 2 * nregs);
    uintptr_t l = (uintptr_t)(ev + nev);
    lines = (const uint32_t *)((l + 31) & ~(uintptr_t)31);
    /* The CH2-DMAs read RAM: nothing of the lines only in the cache. */
    dcache_wback_range((uintptr_t)lines, nlines * 32);
    printf("T %s: %lu events, %lu lines, line %lu +%lu\n", NAME, nev, nlines, gline, ginto);

    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    uint32_t save[64];
    for(uint32_t i = 0; i < nregs && i < 64; i++) save[i] = PVR_REG(regs[2 * i]);
    for(int r = 0; r < REPS; r++) once(r, 1);
    once(REPS, 0);
    for(int r = 0; r < BURSTS; r++) burst(r, 1);
    burst(BURSTS, 0);
    chunks(0);
    chunks(1);
    for(uint32_t i = 0; i < nregs && i < 64; i++) PVR_REG(regs[2 * i]) = save[i];
    ISTNRM = BITS | END_CH2;
    ISTERR = 0xFFFFFFFFu;
    irq_restore(old);

#ifdef PRINT_LINES
    for(char *p = logbuf, *e; (e = strchr(p, '\n')); p = e + 1) {
        *e = 0;
        printf("%s\n", p);
    }
#else
    dcache_wback_range((uintptr_t)logbuf, sizeof logbuf);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)logbuf & 0x1FFFFFFF) | 0x80000000), logn);
#endif
    printf("T done\n");
    return 0;
}
