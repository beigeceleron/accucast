/* fetch_early: does a branch held back by a stall start fetching its target early?
 * (fetch_phase: a call straight after the counter's read behaves as if the target's fetch
 * had a head start; BT, BT/S and BRA from a stub do not.) A stub at GEN + 32 runs a stall
 * then BT to the body at GEN + 64 + off. Cycles by performance counter 1, three runs:
 *   E <stall> off=<o> <body> <arr> c=...       (warm; arr ram or utlb as the detector)
 *   C <stall> off=<o> c=...                     (the body's line not in the instruction
 *                                                cache: when its fill starts)
 * stall: none, ldu (a RAM load and its use), p4 (a read of MMUCR and its use), mul
 * (MUL.L, STS MACL and its use), mul_nouse (MUL.L, STS MACL, not used).
 * body: add0, add1, add2, pairs3 as in fetch_phase; then the access, four ADDs, RTS.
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
enum {
    LD = 0x6042, ADD1 = 0x7201, NOP = 0x0009, RTS = 0x000B, SETT = 0x0018,
    LD_R6_R3 = 0x6362, USE_R3 = 0x313C, MUL = 0x0227, STS_MACL = 0x031A,
};
static uint16_t *gp;
static void put(uint16_t w) { *gp++ = w; }
static void adds(int n) { while(n-- > 0) put(ADD1); }
static const char *const STALL[] = {"none", "ldu", "p4", "mul", "mul_nouse"};
static const char *const BODY[] = {"add0", "add1", "add2", "pairs3"};
static uint32_t body_at;
static kern_t build(int stall, unsigned off, int body, int flush_body) {
    for(uint16_t *q = (uint16_t *)GEN; q < (uint16_t *)(GEN + 64 + off); q++) *q = NOP;
    uint32_t b = GEN + 64 + off, stub = GEN + 32;
    body_at = b;
    gp = (uint16_t *)stub;
    put(SETT);
    switch(stall) {
    case 1: case 2: put(LD_R6_R3); put(USE_R3); break; /* r6: RAM or MMUCR */
    case 3: put(MUL); put(STS_MACL); put(USE_R3); break;
    case 4: put(MUL); put(STS_MACL); break;
    }
    put(0x8900 | (((b - ((uint32_t)gp + 4)) / 2) & 0xFF));
    gp = (uint16_t *)b;
    switch(body) {
    case 3: for(int i = 0; i < 3; i++) { put(NOP); put(ADD1); } break;
    default: adds(body); break;
    }
    put(LD);
    adds(4);
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, ((uint32_t)gp - GEN + 31) / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    (void)flush_body;
    return (kern_t)stub;
}
/* Empty the instruction cache line(s) of the body only (by its index), keeping the stub's. */
static void drop_body(void) {
    for(uint32_t a = GEN + 64; a < GEN + 128; a += 32)
        *(volatile uint32_t *)(0xF0000000 | (a & 0x1FE0)) = 0;
}
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    (void)*(volatile uint32_t *)DATA;
    (void)*(volatile uint32_t *)(DATA + 64);
    static const struct { const char *name; uint32_t a; } A[] = {{"ram", DATA}, {"utlb", 0xF6000000}};
    printf("T at early\n");
    for(int stall = 0; stall < 5; stall++)
        for(unsigned off = 0; off < 4; off += 2) {
            uint32_t r6 = stall == 2 ? 0xFF000010 : DATA + 64;
            for(int body = 0; body < 4; body++)
                for(unsigned i = 0; i < 2; i++) {
                    kern_t f = build(stall, off, body, 0);
                    uint32_t c[3];
                    for(int r = 0; r < 3; r++) c[r] = timed(f, A[i].a, 0, r6);
                    LOG("E %s off=%u %s %s c=%lu,%lu,%lu\n", STALL[stall], off, BODY[body], A[i].name, (unsigned long)c[0],
                        (unsigned long)c[1], (unsigned long)c[2]);
                }
            kern_t f = build(stall, off, 0, 0);
            uint32_t c[3];
            for(int r = 0; r < 3; r++) {
                timed(f, DATA, 0, r6);
                drop_body();
                c[r] = timed(f, DATA, 0, r6);
            }
            LOG("C %s off=%u c=%lu,%lu,%lu\n", STALL[stall], off, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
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
