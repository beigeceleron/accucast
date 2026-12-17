/* fetch_map: an access to the UTLB address array as a detector of instruction fetches
 * (fetch_queue: in straight code it costs 3 or about 21 by where it sits, most likely by
 * whether it meets a fetch). The sequence before it varies how fast instructions are
 * taken from the fetch queue; the code starts at GEN + 32 + off and is entered by a
 * call (e=j, a delayed branch) or by SETT; BT at GEN (e=b, a branch with no slot).
 * Cycles by performance counter 1, three runs, against the same code with the access to
 * RAM (`ram`) to subtract:
 *   M <seq> e=<j|b> off=<o> p=<P> k=<K> <arr> c=...
 * seq: add (P ADDs, one a cycle), pair (P NOP+ADD pairs, two a cycle), ldu (a load and
 * its use, a stall of a cycle or so, then P ADDs), mul (MUL.L and STS MACL, a stall of
 * several cycles, then P ADDs). Then the access, K ADDs, RTS.
 */
#include <kos.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
static char logbuf[200 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)
typedef void (*kern_t)(uint32_t a, uint32_t n, uint32_t s);
void k_ocbwb(uint32_t, uint32_t, uint32_t);
static uint32_t __attribute__((noinline)) timed(kern_t k, uint32_t a, uint32_t n, uint32_t s) {
    uint32_t t0 = PMCTR1L;
    k(a, n, s);
    uint32_t t1 = PMCTR1L;
    return t1 - t0;
}
#define DATA 0x8CB10000u
#define GEN 0x8CB20000u
enum {
    LD = 0x6042, LD_R6 = 0x6362, USE_R3 = 0x313C, ADD1 = 0x7201, NOP = 0x0009, RTS = 0x000B,
    MUL = 0x0227, STS_MACL = 0x031A, SETT = 0x0018,
};
static uint16_t *gp;
static void put(uint16_t w) { *gp++ = w; }
static void adds(int n) { while(n-- > 0) put(ADD1); }
static kern_t build(int seq, int e, unsigned off, int p, int k) {
    for(uint16_t *q = (uint16_t *)GEN; q < (uint16_t *)(GEN + 32 + off); q++) *q = NOP;
    uint32_t body = GEN + 32 + off;
    if(e) {
        gp = (uint16_t *)GEN;
        put(SETT);
        put(0x8900 | (uint8_t)((body - (GEN + 2 + 4)) / 2)); /* BT body */
    }
    gp = (uint16_t *)body;
    switch(seq) {
    case 0: adds(p); break;
    case 1: for(int i = 0; i < p; i++) { put(NOP); put(ADD1); } break;
    case 2: put(LD_R6); put(USE_R3); adds(p); break;
    case 3: put(MUL); put(STS_MACL); adds(p); break;
    }
    put(LD);
    adds(k);
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, ((uint32_t)gp - GEN + 31) / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)(e ? GEN : body);
}
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    (void)*(volatile uint32_t *)DATA;
    (void)*(volatile uint32_t *)(DATA + 64);
    static const struct { const char *name; uint32_t a; } A[] = {{"ram", DATA}, {"utlb", 0xF6000000}};
    static const char *const SEQ[] = {"add", "pair", "ldu", "mul"};
    static const int PMAX[] = {9, 8, 7, 7};
    static const int KS[] = {4, 16};
    char what[80];
    printf("T at map\n");
    for(int seq = 0; seq < 4; seq++)
        for(int e = 0; e < 2; e++)
            for(unsigned off = 0; off < 4; off += 2)
                for(int p = 0; p <= PMAX[seq]; p++)
                    for(unsigned j = 0; j < 2; j++)
                        for(unsigned i = 0; i < 2; i++) {
                            kern_t f = build(seq, e, off, p, KS[j]);
                            uint32_t c[3];
                            for(int r = 0; r < 3; r++) c[r] = timed(f, A[i].a, 0, DATA + 64);
                            snprintf(what, sizeof what, "M %s e=%c off=%u p=%d k=%d %s", SEQ[seq], e ? 'b' : 'j', off, p,
                                     KS[j], A[i].name);
                            LOG("%s c=%lu,%lu,%lu\n", what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
                        }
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
