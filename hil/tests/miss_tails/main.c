/* miss_tails: who waits for an operand-cache miss. A kernel built in RAM,
 *
 *     A            a store or a load that misses (r4)
 *     K NOPs
 *     B            nothing, or an access that could have to wait for A's line fill
 *     M NOPs
 *     C            nothing, or a load that hits
 *     rts; nop
 *
 * is timed by performance counter 1 (CPU cycles) round its call, interrupts off: once
 * with every address in the cache (`base`), then three times with A's line (and B's, if B
 * is a miss) purged first, or (`dirty`) with dirty lines of other memory in their places,
 * so that the miss has a victim to write back. Where the time stops falling as K grows
 * is where B no longer waits.
 *
 *   MT <A> <B> <C> K=<k> M=<m> base=<cycles> c=<run 1>,<run 2>,<run 3>
 *
 * A: st, ld, st_dirty, ld_dirty. B: none, ld_hit and st_hit (another line, in the cache),
 * ld_same, st_same, st_same4, st_same28 (A's line), p4 (an on-chip register), st_miss
 * and ld_miss (a second line that is not in the cache). C: none, ld_hit.
 */
#include <kos.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)

static char logbuf[128 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

#define RAM 0x8C800000u
#define LINE_A (RAM + 0x000)
#define LINE_B (RAM + 0x400)
#define WARM (RAM + 0x800)
#define WARM_A (RAM + 0xC00)
#define WARM_B (RAM + 0x1000)
#define OTHER 0x4000 /* the same place in the cache, other memory */
#define P4REG 0xFF00001Cu /* CCR */

typedef void (*kern_t)(uint32_t, uint32_t, uint32_t, uint32_t);
static uint16_t code[224] __attribute__((aligned(32)));

static uint32_t __attribute__((noinline)) timed(kern_t k, uint32_t a, uint32_t b, uint32_t p4, uint32_t w) {
    uint32_t t0 = PMCTR1L;
    k(a, b, p4, w);
    uint32_t t1 = PMCTR1L;
    return t1 - t0;
}
static uint32_t __attribute__((noinline)) rd(uint32_t a) { return *(volatile uint32_t *)a; }
static void __attribute__((noinline)) wr(uint32_t a, uint32_t v) { *(volatile uint32_t *)a = v; }
static void __attribute__((noinline)) purge(uint32_t a) { __asm__ volatile("ocbp @%0" : : "r"(a)); }

struct op { const char *name; uint16_t code; int miss; };
static const struct op A_ST = {"st", 0x2402, 1}, A_LD = {"ld", 0x6142, 1};
static const struct op B_NONE = {"none", 0, 0}, B_LD_HIT = {"ld_hit", 0x6172, 0}, B_ST_HIT = {"st_hit", 0x2702, 0},
    B_LD_SAME = {"ld_same", 0x6142, 0}, B_ST_SAME = {"st_same", 0x2402, 0}, B_ST_SAME4 = {"st_same4", 0x1401, 0},
    B_ST_SAME28 = {"st_same28", 0x1407, 0}, B_P4 = {"p4", 0x6162, 0}, B_ST_MISS = {"st_miss", 0x2502, 1},
    B_LD_MISS = {"ld_miss", 0x6152, 1};

/* Variations: `lead` NOPs before A (so that A does not follow the counter's read at once),
 * and `idle`: a pause between the preparation and the timed call, so that the write-backs
 * the purges start are long over and the bus has been still. */
static unsigned lead, idle, awarm; /* awarm: A's line stays in the cache: only B misses */
static void __attribute__((noinline)) spin(unsigned n) { while(n--) __asm__ volatile("nop"); }

static void build(const struct op *a, unsigned k, const struct op *b, unsigned m, const struct op *c) {
    unsigned i = 0;
    for(unsigned j = 0; j < lead; j++) code[i++] = 0x0009;
    code[i++] = a->code;
    while(k--) code[i++] = 0x0009;
    if(b->code) code[i++] = b->code;
    while(m--) code[i++] = 0x0009;
    if(c->code) code[i++] = c->code;
    code[i++] = 0x000B;
    code[i++] = 0x0009;
    for(unsigned j = 0; j < sizeof code; j += 32) __asm__ volatile("ocbwb @%0" : : "r"((uint32_t)code + j));
    icache_sync_range((uintptr_t)code, sizeof code);
}

static void one(const struct op *a, int dirty, unsigned k, const struct op *b, unsigned m, const struct op *c) {
    build(a, k, b, m, c);
    kern_t f = (kern_t)code;
    rd(WARM_A); rd(WARM_B); rd(WARM);
    timed(f, WARM_A, WARM_B, P4REG, WARM);
    uint32_t base = timed(f, WARM_A, WARM_B, P4REG, WARM), t[3];
    for(int i = 0; i < 3; i++) {
        if(dirty) {
            wr(LINE_A + OTHER, i);
            if(b->miss) wr(LINE_B + OTHER, i);
        } else {
            purge(LINE_A); purge(LINE_A + OTHER);
            if(b->miss) { purge(LINE_B); purge(LINE_B + OTHER); }
        }
        rd(WARM);
        if(idle) spin(idle);
        t[i] = timed(f, awarm ? WARM_A : LINE_A, LINE_B, P4REG, WARM);
    }
    purge(LINE_A); purge(LINE_A + OTHER); purge(LINE_B); purge(LINE_B + OTHER);
    LOG("MT%s%s%s %s%s %s %s K=%u M=%u base=%lu c=%lu,%lu,%lu\n", idle ? "i" : "", lead ? "l" : "", awarm ? "w" : "", a->name, dirty ? "_dirty" : "", b->name, c->name, k, m,
        (unsigned long)base, (unsigned long)t[0], (unsigned long)t[1], (unsigned long)t[2]);
}

static const unsigned KS[] = {0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 48, 56, 64};
#define NK (sizeof KS / sizeof *KS)

static void sweep(const struct op *a, int dirty, const struct op *b) {
    for(unsigned i = 0; i < NK; i++) one(a, dirty, KS[i], b, 0, &B_NONE);
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    for(uint32_t *p = (uint32_t *)RAM; p < (uint32_t *)(RAM + 0x8000); p++) *p = 0;
    printf("T at st\n");
    sweep(&A_ST, 0, &B_NONE);
    sweep(&A_ST, 0, &B_LD_HIT);
    sweep(&A_ST, 0, &B_ST_HIT);
    sweep(&A_ST, 0, &B_LD_SAME);
    sweep(&A_ST, 0, &B_ST_SAME4);
    sweep(&A_ST, 0, &B_ST_SAME28);
    sweep(&A_ST, 0, &B_P4);
    sweep(&A_ST, 0, &B_ST_MISS);
    sweep(&A_ST, 0, &B_LD_MISS);
    for(unsigned i = 0; i < NK; i++) one(&A_ST, 0, 0, &B_ST_MISS, KS[i], &B_LD_HIT);
    printf("T at ld\n");
    sweep(&A_LD, 0, &B_NONE);
    sweep(&A_LD, 0, &B_LD_HIT);
    sweep(&A_LD, 0, &B_ST_HIT);
    sweep(&A_LD, 0, &B_ST_SAME);
    sweep(&A_LD, 0, &B_ST_SAME28);
    sweep(&A_LD, 0, &B_P4);
    sweep(&A_LD, 0, &B_ST_MISS);
    printf("T at dirty\n");
    sweep(&A_ST, 1, &B_NONE);
    sweep(&A_ST, 1, &B_LD_HIT);
    sweep(&A_ST, 1, &B_ST_MISS);
    sweep(&A_LD, 1, &B_NONE);
    sweep(&A_LD, 1, &B_LD_HIT);
    sweep(&A_LD, 1, &B_ST_SAME);
    sweep(&A_LD, 1, &B_LD_MISS);
    printf("T at idle\n");
    static const unsigned KI[] = {0, 4, 8, 12, 16, 20, 24, 32, 40, 64};
    for(int mode = 0; mode < 3; mode++) {
        idle = mode == 1 ? 0 : 200;
        lead = mode == 0 ? 0 : 16;
        static const struct { const struct op *a; int dirty; const struct op *b; } S[] = {
            {&A_ST, 0, &B_NONE}, {&A_ST, 0, &B_LD_HIT}, {&A_ST, 0, &B_P4}, {&A_ST, 0, &B_ST_HIT}, {&A_ST, 0, &B_ST_MISS},
            {&A_ST, 0, &B_LD_MISS}, {&A_LD, 0, &B_NONE}, {&A_LD, 0, &B_ST_HIT}, {&A_LD, 0, &B_P4}, {&A_LD, 0, &B_ST_MISS},
            {&A_ST, 1, &B_NONE}, {&A_LD, 1, &B_NONE}, {&A_LD, 1, &B_ST_HIT},
        };
        for(unsigned j = 0; j < sizeof S / sizeof *S; j++)
            for(unsigned i = 0; i < sizeof KI / sizeof *KI; i++) one(S[j].a, S[j].dirty, KI[i], S[j].b, 0, &B_NONE);
        for(unsigned i = 0; i < sizeof KI / sizeof *KI; i++) one(&A_ST, 0, 0, &B_ST_MISS, KI[i], &B_LD_HIT);
    }
    /* Only B misses, at different distances from the call and from the bus's last use. */
    awarm = 1;
    static const unsigned KW[] = {0, 2, 4, 6, 8, 12, 16, 20, 24, 28, 32, 40, 48, 64};
    for(int mode = 0; mode < 2; mode++) {
        idle = mode ? 200 : 0;
        lead = 0;
        for(unsigned i = 0; i < sizeof KW / sizeof *KW; i++) one(&A_ST, 0, KW[i], &B_ST_MISS, 0, &B_NONE);
        for(unsigned i = 0; i < sizeof KW / sizeof *KW; i++) one(&A_LD, 0, KW[i], &B_ST_MISS, 0, &B_NONE);
        for(unsigned i = 0; i < sizeof KW / sizeof *KW; i++) one(&A_ST, 0, KW[i], &B_LD_MISS, 0, &B_NONE);
        for(unsigned i = 0; i < sizeof KW / sizeof *KW; i++) one(&A_ST, 0, 0, &B_ST_MISS, KW[i], &B_NONE);
        for(unsigned i = 0; i < sizeof KW / sizeof *KW; i++) one(&A_ST, 0, 0, &B_ST_MISS, KW[i], &B_LD_HIT);
    }
    awarm = 0;
    idle = lead = 0;
    irq_restore(old);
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
