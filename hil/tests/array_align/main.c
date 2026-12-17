/* array_align: whether where code sits in its cache line changes what an access to the
 * UTLB address array costs (mmu_detail found short loops and close pairs faster than the
 * model, by no rule). Code is written for each case at GEN + off (off 0 to 30, a byte
 * offset in a 32-byte line); cycles by performance counter 1, three runs:
 *   L <body> off=<off> c=<r1>,<r2>,<r3>     64 turns of `ld; x1; x2; dt; bf` (an: 4 cycles
 *                                             a turn, aa: 5, au: a use two on)
 *   P <k> off=<off> c=...                    two loads k ADDs apart, then 48 ADDs
 *   Q <k> off=<off> c=...                    one load, k ADDs, then the return
 * Each against RAM (`ram`) at the same place, to subtract.
 */
#include <kos.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
static char logbuf[48 * 1024];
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
enum { LD = 0x6042, ADD1 = 0x7201, USE = 0x310C, NOP = 0x0009, DT = 0x4510, RTS = 0x000B };
static uint16_t *gp;
static uint32_t start;
static void begin(unsigned off) {
    for(uint16_t *p = (uint16_t *)GEN; p < (uint16_t *)(GEN + off); p++) *p = NOP;
    gp = (uint16_t *)(GEN + off);
    start = GEN + off;
}
static void put(uint16_t w) { *gp++ = w; }
static kern_t finish(void) {
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, ((uint32_t)gp - GEN + 31) / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)start;
}
static void three(const char *what, kern_t k, uint32_t a, uint32_t n) {
    uint32_t c[3];
    for(int i = 0; i < 3; i++) c[i] = timed(k, a, n, 0);
    LOG("%s c=%lu,%lu,%lu\n", what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
}
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    (void)*(volatile uint32_t *)DATA;
    static const struct { const char *name; uint32_t a; } A[] = {{"ram", DATA}, {"utlb", 0xF6000000}};
    char what[64];
    for(unsigned off = 0; off < 32; off += 2)
        for(unsigned i = 0; i < 2; i++) {
            static const struct { const char *n; uint16_t x1, x2; } B[] = {{"an", ADD1, NOP}, {"aa", ADD1, ADD1}, {"au", ADD1, USE}};
            for(unsigned b = 0; b < 3; b++) {
                begin(off); put(LD); put(B[b].x1); put(B[b].x2); put(DT); put(0x8B00 | (uint8_t)-(4 + 2));
                kern_t f = finish();
                snprintf(what, sizeof what, "L %s %s off=%u", B[b].n, A[i].name, off);
                three(what, f, A[i].a, 64);
            }
            static const int KP[] = {4, 12};
            for(unsigned j = 0; j < 2; j++) {
                begin(off); put(LD); for(int k = 0; k < KP[j]; k++) put(ADD1); put(LD); for(int k = 0; k < 48; k++) put(ADD1);
                kern_t f = finish();
                snprintf(what, sizeof what, "P %d %s off=%u", KP[j], A[i].name, off);
                three(what, f, A[i].a, 0);
            }
            static const int KQ[] = {2, 3, 8};
            for(unsigned j = 0; j < 3; j++) {
                begin(off); put(LD); for(int k = 0; k < KQ[j]; k++) put(ADD1);
                kern_t f = finish();
                snprintf(what, sizeof what, "Q %d %s off=%u", KQ[j], A[i].name, off);
                three(what, f, A[i].a, 0);
            }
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
