/* fill_target: a branch's target not in the instruction cache, by where in its line the
 * target is and what it starts with (fill_after_stall: the target's fetch starts later
 * after a wait; fetch_early: later still when the target starts with a load, and a target
 * in a word's second half 2 more). A stub at GEN + 0: SETT, a sequence, BT to the body at
 * GEN + 64 + off; the body's line is dropped from the cache before each timed run (W:
 * not dropped; N: only the line after the body's dropped, the body's own in the cache). Cycles by performance counter 1, three runs:
 *   C <seq> off=<o> <body> c=...     W ... c=...     N ... c=...
 * seq: none, ldu (MOV.L @R6,R3; ADD R3,R1: the BT beside a wait).
 * body: add (ADD #1,R2), ld (MOV.L @R4,R0: a RAM word in the operand cache), add_ld (ADD,
 * then the load), ld_use (the load, then ADD R0,R1); then ADD, RTS, NOP.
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
enum { ADD1 = 0x7201, NOP = 0x0009, RTS = 0x000B, SETT = 0x0018, LD_R6_R3 = 0x6362, USE_R3 = 0x313C, LD = 0x6042, USE_R0 = 0x310C };
static uint16_t *gp;
static void put(uint16_t w) { *gp++ = w; }
static const char *const SEQ[] = {"none", "ldu"};
static const char *const BODY[] = {"add", "ld", "add_ld", "ld_use"};
static kern_t build(int seq, unsigned off, int body) {
    for(uint16_t *q = (uint16_t *)GEN; q < (uint16_t *)(GEN + 128); q++) *q = NOP;
    uint32_t b = GEN + 64 + off;
    gp = (uint16_t *)GEN;
    put(SETT);
    if(seq) { put(LD_R6_R3); put(USE_R3); }
    put(0x8900 | (((b - ((uint32_t)gp + 4)) / 2) & 0xFF));
    gp = (uint16_t *)b;
    switch(body) {
    case 0: put(ADD1); break;
    case 1: put(LD); break;
    case 2: put(ADD1); put(LD); break;
    case 3: put(LD); put(USE_R0); break;
    }
    put(ADD1);
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, 128 / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)GEN;
}
/* The body's lines out of the cache (its own and the next), the stub's kept. */
static void drop_body(void) {
    *(volatile uint32_t *)(0xF0000000 | ((GEN + 64) & 0x1FE0)) = 0;
    *(volatile uint32_t *)(0xF0000000 | ((GEN + 96) & 0x1FE0)) = 0;
}
/* Only the line after the body's. */
static void drop_next(void) { *(volatile uint32_t *)(0xF0000000 | ((GEN + 96) & 0x1FE0)) = 0; }
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    (void)*(volatile uint32_t *)DATA;
    (void)*(volatile uint32_t *)(DATA + 64);
    printf("T at fill\n");
    for(int seq = 0; seq < 2; seq++)
        for(unsigned off = 0; off < 32; off += 2)
            for(int body = 0; body < 4; body++) {
                kern_t f = build(seq, off, body);
                uint32_t c[3], w[3], nx[3];
                for(int r = 0; r < 3; r++) {
                    timed(f, DATA, 0, DATA + 64);
                    drop_body();
                    c[r] = timed(f, DATA, 0, DATA + 64);
                    w[r] = timed(f, DATA, 0, DATA + 64);
                    drop_next();
                    nx[r] = timed(f, DATA, 0, DATA + 64);
                }
                LOG("C %s off=%u %s c=%lu,%lu,%lu\n", SEQ[seq], off, BODY[body], (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
                LOG("W %s off=%u %s c=%lu,%lu,%lu\n", SEQ[seq], off, BODY[body], (unsigned long)w[0], (unsigned long)w[1], (unsigned long)w[2]);
                LOG("N %s off=%u %s c=%lu,%lu,%lu\n", SEQ[seq], off, BODY[body], (unsigned long)nx[0], (unsigned long)nx[1], (unsigned long)nx[2]);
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
