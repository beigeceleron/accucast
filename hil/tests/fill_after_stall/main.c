/* fill_after_stall: an instruction-cache miss at a branch's target, against what comes
 * right before the branch (fetch_early: the console fills the target 6-8 cycles later
 * than the emulator when the instruction before a BT waited for an operand). A stub at
 * GEN + 32: SETT, a sequence, then a branch to the body at GEN + 64 (ADD, RTS); the body's
 * line is dropped from the cache before each timed run (W lines: not dropped). Cycles by
 * performance counter 1, three runs:
 *   C <seq> <branch> c=...    W <seq> <branch> c=...
 * seq: none; ldu (MOV.L @R6,R3; ADD R3,R1: one cycle's wait); ldu_n<K> (the same, then
 * K ADDs, no wait left); ld_far (MOV.L @R6,R3; 3 ADDs; ADD R3,R1: no wait); mul (MUL.L;
 * STS MACL,R3; ADD R3,R1); mulk (MUL.L; STS MACL,R3); ld2 (two loads, the second used).
 * tst (MOV.L @R6,R3; TST R3,R3: T from the load; then BT/BF on it as real code does).
 * jmp: MOV.L @(4,R6),R3 then JMP @R3 (the branch itself waits for its register; named
 * bt in the lines); jmp_far: three ADDs between, no wait; cmp: MOV.L @R6,R3; CMP/EQ
 * R3,R3 (waits), then the branch on T.
 * branch: bt (taken), bra (delayed, NOP slot), bts (BT/S, NOP slot).
 */
#include <kos.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
static char logbuf[32 * 1024];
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
    ADD1 = 0x7201, NOP = 0x0009, RTS = 0x000B, SETT = 0x0018, LD_R6_R3 = 0x6362, LD_R6_R2 = 0x6262,
    USE_R3 = 0x313C, MUL = 0x0227, STS_MACL = 0x031A, TST_R3 = 0x2338,
    LD4_R6_R3 = 0x5361, JMP_R3 = 0x432B, CMPEQ_R3 = 0x3330,
};
static uint16_t *gp;
static void put(uint16_t w) { *gp++ = w; }
static const char *const SEQ[] = {"none", "ldu", "ldu_n1", "ldu_n2", "ldu_n4", "ld_far", "mul", "mulk", "ld2", "tst", "jmp", "jmp_far", "cmp"};
static const char *const BR[] = {"bt", "bra", "bts"};
static kern_t build(int seq, int br) {
    for(uint16_t *q = (uint16_t *)GEN; q < (uint16_t *)(GEN + 96); q++) *q = NOP;
    uint32_t b = GEN + 64, stub = GEN + 32;
    gp = (uint16_t *)stub;
    put(SETT);
    switch(seq) {
    case 1: put(LD_R6_R3); put(USE_R3); break;
    case 2: case 3: case 4: put(LD_R6_R3); put(USE_R3); for(int i = 0; i < (seq == 2 ? 1 : seq == 3 ? 2 : 4); i++) put(ADD1); break;
    case 5: put(LD_R6_R3); put(ADD1); put(ADD1); put(ADD1); put(USE_R3); break;
    case 6: put(MUL); put(STS_MACL); put(USE_R3); break;
    case 7: put(MUL); put(STS_MACL); break;
    case 8: put(LD_R6_R2); put(LD_R6_R3); put(USE_R3); break;
    case 9: put(LD_R6_R3); put(TST_R3); break; /* the word is nonzero: T = 0, so BF is taken */
    case 10: put(LD4_R6_R3); break;                               /* JMP @R3 waits for the load */
    case 11: put(LD4_R6_R3); put(ADD1); put(ADD1); put(ADD1); break; /* JMP @R3, no wait left */
    case 12: put(LD_R6_R3); put(CMPEQ_R3); break;                 /* CMP/EQ waits, T = 1, BT */
    }
    uint32_t at = (uint32_t)gp;
    uint16_t disp = (uint16_t)((b - (at + 4)) / 2);
    if(seq == 10 || seq == 11) { put(JMP_R3); put(NOP); }
    else if(br == 0) put((seq == 9 ? 0x8B00 : 0x8900) | (disp & 0xFF));
    else if(br == 1) { put(0xA000 | (disp & 0xFFF)); put(NOP); }
    else { put((seq == 9 ? 0x8F00 : 0x8D00) | (disp & 0xFF)); put(NOP); }
    gp = (uint16_t *)b;
    put(ADD1);
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, 96 / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)stub;
}
static void drop_body(void) { *(volatile uint32_t *)(0xF0000000 | ((GEN + 64) & 0x1FE0)) = 0; }
int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    *(volatile uint32_t *)(DATA + 64) = 0x12345678;
    (void)*(volatile uint32_t *)(DATA + 64);
    printf("T at fill\n");
    for(int seq = 0; seq < 13; seq++)
        for(int br = 0; br < ((seq == 10 || seq == 11) ? 1 : 3); br++) {
            *(volatile uint32_t *)(DATA + 68) = GEN + 64;
            kern_t f = build(seq, br);
            uint32_t c[3], w[3];
            for(int r = 0; r < 3; r++) {
                timed(f, 0, 0, DATA + 64);
                drop_body();
                c[r] = timed(f, 0, 0, DATA + 64);
                w[r] = timed(f, 0, 0, DATA + 64);
            }
            LOG("C %s %s c=%lu,%lu,%lu\n", SEQ[seq], BR[br], (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
            LOG("W %s %s c=%lu,%lu,%lu\n", SEQ[seq], BR[br], (unsigned long)w[0], (unsigned long)w[1], (unsigned long)w[2]);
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
