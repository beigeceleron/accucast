/* fetch_hold: which holds before a branch let it fetch its target early (fetch_map and kin:
 * a call right after the performance counter's read, and BT after a read of MMUCR and its
 * use, pair a target at 2 modulo 4 with the instruction after it; a branch with nothing
 * held before it issues such a target alone, a cycle more). A stub at GEN + 32: SETT,
 * the access, D ADDs, BT to the body at GEN + 64 + off (the RAM load, four ADDs, RTS:
 * fetch_phase's `add0`, a cycle more at 2 modulo 4 when the target issues alone). Cycles by performance counter 1, three runs, each with the access's line
 * made a miss again where it is one:
 *   H <access> d=<D> off=<o> c=...
 * access: none (an ADD), p4 (a read of MMUCR), p4w (a write of PTEH, its own value),
 * ram (a load that hits), miss (a load that misses the operand cache), smiss (a store
 * that misses it), p2 (a load from RAM through P2, no cache), ldu (a load that hits and
 * its use: an operand wait, no hold), mul (MUL.L and STS MACL: a wait for the multiplier).
 * D from 0 to 8.
 */
#include <kos.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
#define PTEH (*(volatile uint32_t *)0xFF000000)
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
#define MISS 0x8CB18000u
#define GEN 0x8CB20000u
enum {
    LD = 0x6042, ADD1 = 0x7201, NOP = 0x0009, RTS = 0x000B, SETT = 0x0018,
    LD_R6_R3 = 0x6362, ST_R5_R6 = 0x2652, USE_R3 = 0x313C, MUL = 0x0227, STS_MACL = 0x031A,
};
static uint16_t *gp;
static void put(uint16_t w) { *gp++ = w; }
static void adds(int n) { while(n-- > 0) put(ADD1); }
static const char *const ACC[] = {"none", "p4", "p4w", "ram", "miss", "smiss", "p2", "ldu", "mul"};
static kern_t build(int acc, int d, unsigned off) {
    for(uint16_t *q = (uint16_t *)GEN; q < (uint16_t *)(GEN + 64 + off); q++) *q = NOP;
    uint32_t b = GEN + 64 + off, stub = GEN + 32;
    gp = (uint16_t *)stub;
    put(SETT);
    if(acc == 0) put(ADD1);
    else if(acc == 2 || acc == 5) put(ST_R5_R6);
    else if(acc == 7) { put(LD_R6_R3); put(USE_R3); }
    else if(acc == 8) { put(MUL); put(STS_MACL); }
    else put(LD_R6_R3);
    adds(d);
    put(0x8900 | (((b - ((uint32_t)gp + 4)) / 2) & 0xFF));
    gp = (uint16_t *)b;
    put(LD);
    adds(4);
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, ((uint32_t)gp - GEN + 31) / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)stub;
}
static void purge(uint32_t a) { __asm__ volatile("ocbp @%0" : : "r"(a) : "memory"); }
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    (void)*(volatile uint32_t *)DATA;
    uint32_t pteh = PTEH;
    printf("T at hold\n");
    for(int acc = 0; acc < 9; acc++)
        for(int d = 0; d < 9; d++)
            for(unsigned off = 0; off < 4; off += 2) {
                kern_t f = build(acc, d, off);
                uint32_t r6 = acc == 1 ? 0xFF000010 : acc == 2 ? 0xFF000000 : acc == 3 || acc == 7 ? DATA + 64 : acc == 6 ? (MISS | 0x20000000) : MISS;
                uint32_t r5 = acc == 2 ? pteh : 0;
                (void)*(volatile uint32_t *)(DATA + 64);
                uint32_t c[3];
                for(int r = 0; r < 3; r++) {
                    purge(MISS);
                    c[r] = timed(f, DATA, r5, r6);
                }
                LOG("H %s d=%d off=%u c=%lu,%lu,%lu\n", ACC[acc], d, off, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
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
