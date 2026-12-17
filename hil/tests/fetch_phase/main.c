/* fetch_phase: which branch into the code sets what phase for the instruction fetch, read
 * by an access to the UTLB address array (fetch_map: with dual-issue pairs before it the
 * access is slow or fast for every count of pairs, and a call and BT differ). The body
 * is at GEN + 64 + off; entered by a call (jsr) or from a stub at GEN + 32 whose branch
 * (bt, bts: BT/S, bra) sits in a word's first (0) or second (2) half. Cycles by
 * performance counter 1, three runs, against RAM at the same place:
 *   P <entry> off=<o> <body> <arr> c=...
 * body: pairs3 (three NOP+ADD pairs), pairs1a2 (a pair, a lone ADD, two pairs), pairs1aa2
 * (a pair, two ADDs, two pairs), add0, add1, add2 (that many ADDs); then the access, four
 * ADDs, RTS.
 */
#include <kos.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
static char logbuf[64 * 1024];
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
enum { LD = 0x6042, ADD1 = 0x7201, NOP = 0x0009, RTS = 0x000B, SETT = 0x0018 };
static uint16_t *gp;
static void put(uint16_t w) { *gp++ = w; }
static void pairs(int n) { while(n-- > 0) { put(NOP); put(ADD1); } }
static void adds(int n) { while(n-- > 0) put(ADD1); }

/* entry: 0 jsr; 1..6: bt/bts/bra at half 0/2. */
static const char *const ENTRY[] = {"jsr", "bt0", "bt2", "bts0", "bts2", "bra0", "bra2"};
static const char *const BODY[] = {"pairs3", "pairs1a2", "pairs1aa2", "add0", "add1", "add2"};
static kern_t build(int entry, unsigned off, int body) {
    for(uint16_t *q = (uint16_t *)GEN; q < (uint16_t *)(GEN + 64 + off); q++) *q = NOP;
    uint32_t b = GEN + 64 + off, stub = GEN + 32;
    if(entry) {
        int kind = (entry - 1) / 2, half = (entry - 1) % 2;
        gp = (uint16_t *)stub;
        put(SETT);
        if(!half) put(NOP); /* the branch at stub + 4 (first half) or stub + 2 (second) */
        uint32_t at = (uint32_t)gp;
        int32_t disp = (int32_t)(b - (at + 4)) / 2;
        if(kind == 0) put(0x8900 | (disp & 0xFF));
        else if(kind == 1) { put(0x8D00 | (disp & 0xFF)); put(NOP); }
        else { put(0xA000 | (disp & 0xFFF)); put(NOP); }
    }
    gp = (uint16_t *)b;
    switch(body) {
    case 0: pairs(3); break;
    case 1: pairs(1); adds(1); pairs(2); break;
    case 2: pairs(1); adds(2); pairs(2); break;
    default: adds(body - 3); break;
    }
    put(LD);
    adds(4);
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, ((uint32_t)gp - GEN + 31) / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)(entry ? stub : b);
}
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    (void)*(volatile uint32_t *)DATA;
    static const struct { const char *name; uint32_t a; } A[] = {{"ram", DATA}, {"utlb", 0xF6000000}};
    printf("T at phase\n");
    for(int entry = 0; entry < 7; entry++)
        for(unsigned off = 0; off < 4; off += 2)
            for(int body = 0; body < 6; body++)
                for(unsigned i = 0; i < 2; i++) {
                    kern_t f = build(entry, off, body);
                    uint32_t c[3];
                    for(int r = 0; r < 3; r++) c[r] = timed(f, A[i].a, 0, 0);
                    LOG("P %s off=%u %s %s c=%lu,%lu,%lu\n", ENTRY[entry], off, BODY[body], A[i].name, (unsigned long)c[0],
                        (unsigned long)c[1], (unsigned long)c[2]);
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
