/* fetch_queue: how an access to the UTLB address array interacts with instruction fetch
 * (array_align: it costs 3 cycles in the second half of a 32-bit word of code and 17-30
 * in the first). Code written for each case at GEN + off and called (a branch to it);
 * cycles by performance counter 1, three runs, each against the same code with the access
 * to RAM (`ram`) to subtract:
 *   F <arr> off=<o> n=<N> k=<K>: N ADDs, the access, K ADDs, RTS (o 0 or 2: the code
 *     starts at a word's first or second half).
 *   S <arr> off=<o> k=<K>: a RAM load and its use (a stall) right before the access,
 *     then K ADDs, RTS.
 *   B <arr> off=<o> k=<K>: the access, K ADDs, BRA to the instruction after its slot
 *     (a taken branch: the fetch starts over), 8 ADDs, RTS.
 */
#include <kos.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
static char logbuf[96 * 1024];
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
enum { LD = 0x6042, LD_R6 = 0x6362, USE_R3 = 0x313C, ADD1 = 0x7201, NOP = 0x0009, RTS = 0x000B, BRA1 = 0xA001 };
static uint16_t *gp;
static uint32_t start;
static void begin(unsigned off) {
    for(uint16_t *p = (uint16_t *)GEN; p < (uint16_t *)(GEN + off); p++) *p = NOP;
    gp = (uint16_t *)(GEN + off);
    start = GEN + off;
}
static void put(uint16_t w) { *gp++ = w; }
static void adds(int n) { while(n-- > 0) put(ADD1); }
static kern_t finish(void) {
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, ((uint32_t)gp - GEN + 31) / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)start;
}
static void three(const char *what, kern_t k, uint32_t a, uint32_t s) {
    uint32_t c[3];
    for(int i = 0; i < 3; i++) c[i] = timed(k, a, 0, s);
    LOG("%s c=%lu,%lu,%lu\n", what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
}
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    (void)*(volatile uint32_t *)DATA;
    (void)*(volatile uint32_t *)(DATA + 64);
    static const struct { const char *name; uint32_t a; } A[] = {{"ram", DATA}, {"utlb", 0xF6000000}};
    static const int KS[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16};
    char what[64];
    printf("T at f\n");
    for(unsigned off = 0; off < 4; off += 2)
        for(int n = 0; n <= 12; n++)
            for(unsigned j = 0; j < sizeof KS / sizeof *KS; j++)
                for(unsigned i = 0; i < 2; i++) {
                    begin(off); adds(n); put(LD); adds(KS[j]);
                    kern_t f = finish();
                    snprintf(what, sizeof what, "F %s off=%u n=%d k=%d", A[i].name, off, n, KS[j]);
                    three(what, f, A[i].a, 0);
                }
    printf("T at s\n");
    for(unsigned off = 0; off < 4; off += 2)
        for(unsigned j = 0; j < sizeof KS / sizeof *KS; j++)
            for(unsigned i = 0; i < 2; i++) {
                begin(off); put(LD_R6); put(USE_R3); put(LD); adds(KS[j]);
                kern_t f = finish();
                snprintf(what, sizeof what, "S %s off=%u k=%d", A[i].name, off, KS[j]);
                three(what, f, A[i].a, DATA + 64);
            }
    printf("T at b\n");
    for(unsigned off = 0; off < 4; off += 2)
        for(int k = 0; k <= 8; k++)
            for(unsigned i = 0; i < 2; i++) {
                begin(off); put(LD); adds(k); put(BRA1); put(NOP); put(NOP); adds(8);
                kern_t f = finish();
                snprintf(what, sizeof what, "B %s off=%u k=%d", A[i].name, off, k);
                three(what, f, A[i].a, 0);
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
