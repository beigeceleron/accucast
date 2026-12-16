/* mmu_detail: what itlb_timing left open. Times are CPU cycles (performance counter 1),
 * interrupts off, three runs each (the first after the code was written):
 *   A <what> c=<run 1>,<run 2>,<run 3>
 * The TLB and cache arrays (A lines), with code written for each case into GEN:
 *   pad <acc> <arr> k=K: one access then K single-cycle instructions (ADD #1,R2) before
 *     the return and the counter's read: whether the access holds the pipeline or goes
 *     on behind it.
 *   pair <acc> <arr> k=K: two accesses K instructions apart, then 48 more.
 *   then <ram|mmucr> <arr> k=K: an array load, K instructions, a load of RAM or MMUCR,
 *     then 48 more.
 *   use <arr> k=K: an array load, K instructions, an instruction that uses its value,
 *     then 48 more.
 *   loop <acc><x1><x2> <arr>: 64 turns of `acc; x1; x2; dt; bf` (a: ADD #1,R2, n: NOP,
 *     u: ADD R0,R1, m: MOV R3,R2).
 * <arr> is ram (a cached word, to compare), utlb (UTLB address array, entry 0) or oc (the
 * operand cache address array). <acc> is ld or st.
 * TLB exceptions through a vector table of our own (X lines, as A): a page loaded on a
 * miss read-only or without its dirty bit, then a store to it (protection violation,
 * initial page write; the handler steps over the store), then the store again.
 */
#include <kos.h>
#include <arch/mmu.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
#define MMUCR (*(volatile uint32_t *)0xFF000010)

static char logbuf[48 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

typedef void (*kern_t)(uint32_t a, uint32_t n, uint32_t s);
void k_ocbwb(uint32_t, uint32_t, uint32_t);
void k_ld(uint32_t, uint32_t, uint32_t);
void k_st(uint32_t, uint32_t, uint32_t);
void with_vbr(uint32_t, uint32_t, uint32_t);
extern char vbr_table[];
volatile uint32_t miss_ptel, miss_count, other_count, other_code, irq_count;

static uint32_t __attribute__((noinline)) timed(kern_t k, uint32_t a, uint32_t n, uint32_t s) {
    uint32_t t0 = PMCTR1L;
    k(a, n, s);
    uint32_t t1 = PMCTR1L;
    return t1 - t0;
}

#define DATA 0x8CB10000u
#define GEN 0x8CB20000u
enum {
    LD = 0x6042, ST = 0x2462, ADD1 = 0x7201, USE = 0x310C, NOP = 0x0009, MOVR = 0x6233,
    LD_R6 = 0x6362, DT = 0x4510, RTS = 0x000B,
};

static uint16_t *gp;
static void put(uint16_t w) { *gp++ = w; }
static void put_n(uint16_t w, int n) { while(n-- > 0) put(w); }
static void begin(void) { gp = (uint16_t *)GEN; }
static kern_t finish(void) {
    put(RTS);
    put(NOP);
    k_ocbwb(GEN, ((uint32_t)gp - GEN + 31) / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
    return (kern_t)GEN;
}

static void three(const char *what, kern_t k, uint32_t a, uint32_t n, uint32_t s) {
    uint32_t c[3];
    for(int i = 0; i < 3; i++) c[i] = timed(k, a, n, s);
    LOG("A %s c=%lu,%lu,%lu\n", what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
}

static const struct { const char *name; uint32_t a, v; } ARR[] = {
    {"ram", DATA, 0}, {"utlb", 0xF6000000, 0x7FF00000}, {"oc", 0, 0},
};
static uint32_t arr_addr(unsigned i) {
    /* The operand cache entry half the cache away from DATA's line (made invalid by a
     * store of 0; written back first if dirty). */
    return ARR[i].a ? ARR[i].a : 0xF4000000 | ((((DATA >> 5) + 256) & 0x1FF) << 5);
}

static void array_tests(void) {
    static const int KS[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 32, 40};
    char what[64];
    (void)*(volatile uint32_t *)DATA;
    for(unsigned i = 0; i < 3; i++) {
        uint32_t a = arr_addr(i), v = ARR[i].v;
        for(unsigned j = 0; j < sizeof KS / sizeof *KS; j++) {
            int k = KS[j];
            begin(); put(LD); put_n(ADD1, k); kern_t f = finish();
            snprintf(what, sizeof what, "pad ld %s k=%d", ARR[i].name, k); three(what, f, a, 0, v);
            begin(); put(ST); put_n(ADD1, k); f = finish();
            snprintf(what, sizeof what, "pad st %s k=%d", ARR[i].name, k); three(what, f, a, 0, v);
            begin(); put(LD); put_n(ADD1, k); put(LD); put_n(ADD1, 48); f = finish();
            snprintf(what, sizeof what, "pair ld %s k=%d", ARR[i].name, k); three(what, f, a, 0, v);
            begin(); put(ST); put_n(ADD1, k); put(ST); put_n(ADD1, 48); f = finish();
            snprintf(what, sizeof what, "pair st %s k=%d", ARR[i].name, k); three(what, f, a, 0, v);
            begin(); put(LD); put_n(ADD1, k); put(USE); put_n(ADD1, 48); f = finish();
            snprintf(what, sizeof what, "use %s k=%d", ARR[i].name, k); three(what, f, a, 0, v);
            begin(); put(LD); put_n(ADD1, k); put(LD_R6); put_n(ADD1, 48); f = finish();
            snprintf(what, sizeof what, "then ram %s k=%d", ARR[i].name, k); three(what, f, a, 0, DATA);
            snprintf(what, sizeof what, "then mmucr %s k=%d", ARR[i].name, k); three(what, f, a, 0, 0xFF000010);
        }
        static const struct { char c; uint16_t w; } X[] = {{'a', ADD1}, {'n', NOP}, {'u', USE}, {'m', MOVR}};
        for(int acc = 0; acc < 2; acc++)
            for(unsigned x1 = 0; x1 < 4; x1++)
                for(unsigned x2 = 0; x2 < 4; x2++) {
                    begin();
                    put(acc ? ST : LD); put(X[x1].w); put(X[x2].w); put(DT);
                    put(0x8B00 | (uint8_t)-(4 + 2)); /* BF to the start: 4 halfwords before it */
                    kern_t f = finish();
                    snprintf(what, sizeof what, "loop %s%c%c %s", acc ? "st" : "ld", X[x1].c, X[x2].c, ARR[i].name);
                    three(what, f, a, 64, v);
                }
    }
}

/* TLB exceptions. Each run a page not loaded yet (at VD + n * 0x1000). */
#define VD 0x04000000u
static void xv(const char *what, kern_t fn, uint32_t first, uint32_t ptel) {
    uint32_t c[3];
    for(int r = 0; r < 3; r++) {
        miss_ptel = ptel;
        c[r] = timed((kern_t)with_vbr, (uint32_t)vbr_table, (uint32_t)fn, first + r * 0x1000);
    }
    LOG("X %s c=%lu,%lu,%lu\n", what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
}
static void exc_tests(void) {
    uint32_t phys = DATA & 0x1FFFFFFF;
    uint32_t rw = phys | 0x17C, ro = phys | 0x11C, clean = phys | 0x178;
    uint32_t m0 = miss_count, o0 = other_count;
    xv("none", k_ld, DATA, 0);
    xv("miss_read", k_ld, VD, rw);
    xv("miss_read then", k_ld, VD, rw);
    xv("miss_write", k_st, VD + 0x3000, rw);
    xv("miss_write then", k_st, VD + 0x3000, rw);
    LOG("S exc misses=%lu other=%lu\n", (unsigned long)(miss_count - m0), (unsigned long)(other_count - o0));
    o0 = other_count;
    xv("pv_write miss", k_st, VD + 0x10000, ro);
    LOG("S pv code=%03lx n=%lu\n", (unsigned long)other_code, (unsigned long)(other_count - o0));
    xv("pv_write", k_st, VD + 0x10000, ro);
    xv("pv_read_ok", k_ld, VD + 0x10000, ro);
    o0 = other_count;
    xv("init_write miss", k_st, VD + 0x20000, clean);
    LOG("S init code=%03lx n=%lu\n", (unsigned long)other_code, (unsigned long)(other_count - o0));
    xv("init_write", k_st, VD + 0x20000, clean);
    xv("init_read_ok", k_ld, VD + 0x20000, clean);
    o0 = other_count;
    xv("addr_err", k_ld, DATA + 1, 0);
    LOG("S addr code=%03lx n=%lu misses=%lu irqs=%lu\n", (unsigned long)other_code, (unsigned long)(other_count - o0),
        (unsigned long)(miss_count - m0), (unsigned long)irq_count);
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    for(uint32_t *p = (uint32_t *)DATA; p < (uint32_t *)(DATA + 0x1000); p++) *p = (uint32_t)p;
    mmu_init_basic();
    mmu_page_map_static(0x00500000, DATA & 0x1FFFFFFF, PAGE_SIZE_4K, MMU_KERNEL_RDWR, true);
    LOG("S mapped mmucr=%08lx\n", (unsigned long)MMUCR);
    printf("T at arrays\n");
    array_tests();
    printf("T at exceptions\n");
    exc_tests();
    LOG("S end mmucr=%08lx\n", (unsigned long)MMUCR);
    mmu_shutdown_basic();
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
