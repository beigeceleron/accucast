/* mmu_timing: what memory accesses through the MMU cost and do on the console, for the
 * emulator's model. The MMU is set up the way Bloom sets it up (KOS's mmu_init_basic and
 * mmu_page_map_static: static UTLB entries, no page tables), over RAM at 8C800000 up.
 *
 * Times are CPU cycles (performance counter 1) round a loop of kern.S, interrupts off,
 * three runs each:
 *   M <phase> <view> <what> c=<run 1>,<run 2>,<run 3>
 * phase: off (before the MMU is on), on, after (off again). view: which address the same
 * memory is reached by (p1, or a page of the table below). what: ld_hit / st_hit (one
 * address, 1024 times), ld_walk / st_walk / ldb_walk (a line further each time, lines in
 * the cache), ld_cold / st_cold / pref_cold / movca_cold (the lines purged first), purge
 * (the purge by itself), and for two pages ld_two (alternating).
 * Other lines: S ... for what is read back (aliases, the TLB's arrays, MMUCR), X ... for
 * the exceptions (TLB miss with a handler that loads the entry, protection, address
 * error), each with the cycles of the access that raised it.
 */
#include <kos.h>
#include <arch/mmu.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
#define PTEH (*(volatile uint32_t *)0xFF000000)
#define PTEL (*(volatile uint32_t *)0xFF000004)
#define TEA (*(volatile uint32_t *)0xFF00000C)
#define MMUCR (*(volatile uint32_t *)0xFF000010)

static char logbuf[64 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

typedef void (*kern_t)(uint32_t a, uint32_t n, uint32_t s);
void k_ld(uint32_t, uint32_t, uint32_t);
void k_st(uint32_t, uint32_t, uint32_t);
void k_ld2(uint32_t, uint32_t, uint32_t);
void k_ldb(uint32_t, uint32_t, uint32_t);
void k_pref(uint32_t, uint32_t, uint32_t);
void k_ocbp(uint32_t, uint32_t, uint32_t);
void k_ocbwb(uint32_t, uint32_t, uint32_t);
void k_movca(uint32_t, uint32_t, uint32_t);
void k_sq(uint32_t, uint32_t, uint32_t);
void k_none(uint32_t, uint32_t, uint32_t);
void k_st_n1(uint32_t, uint32_t, uint32_t);
void k_st_n2(uint32_t, uint32_t, uint32_t);
void k_st_n4(uint32_t, uint32_t, uint32_t);
void k_st_n8(uint32_t, uint32_t, uint32_t);
void k_st_n16(uint32_t, uint32_t, uint32_t);
void k_ld_n4(uint32_t, uint32_t, uint32_t);
void k_ld_n16(uint32_t, uint32_t, uint32_t);
void k_st_ld(uint32_t, uint32_t, uint32_t);
void k_st_st4(uint32_t, uint32_t, uint32_t);
void k_st_st28(uint32_t, uint32_t, uint32_t);
void k_st_other(uint32_t, uint32_t, uint32_t);
void k_ld_st(uint32_t, uint32_t, uint32_t);

static uint32_t __attribute__((noinline)) timed(kern_t k, uint32_t a, uint32_t n, uint32_t s) {
    uint32_t t0 = PMCTR1L;
    k(a, n, s);
    uint32_t t1 = PMCTR1L;
    return t1 - t0;
}

/* Loads and stores by address (page 0 is mapped: the compiler is not to know). */
static uint32_t __attribute__((noinline)) rd(uint32_t a) { return *(volatile uint32_t *)a; }
static void __attribute__((noinline)) wr(uint32_t a, uint32_t v) { *(volatile uint32_t *)a = v; }

/* Physical memory used (P1 addresses), and the pages over it. */
#define RAM0 0x8C800000u /* 1 MB: v 00000000 and its alias 00200000 */
#define RAM1 0x8C900000u /* 1 MB: v 00100000; code is copied to its +0x8000 */
#define RAM2 0x8CA00000u /* 64 KB: v 1F800000 */
#define RAM3 0x8CA10000u /* 64 KB, read only: v 1FC00000 */
#define RAM4 0x8CA20000u /* 4 KB: v 10001000 (another place in the cache than its memory's own) */
#define RAM5 0x8CA21000u /* 1 KB: v 10010400 */
#define RAM6 0x8CA40000u /* 4 KB pages loaded by the miss handler: v 20000000 up */
#define RAM7 0x8CA80000u /* store queue target */

struct view { const char *name; uint32_t a; unsigned lines; };

static void three(const char *phase, const char *view, const char *what, kern_t k, uint32_t a, uint32_t n, uint32_t s,
                  uint32_t purge, unsigned lines) {
    uint32_t c[3];
    for(int i = 0; i < 3; i++) {
        if(lines) k_ocbp(purge, lines, 32);
        c[i] = timed(k, a, n, s);
    }
    LOG("M %s %s %s c=%lu,%lu,%lu\n", phase, view, what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
}

static void view_tests(const char *phase, const struct view *v) {
    uint32_t a = v->a;
    unsigned n = v->lines;
    three(phase, v->name, "none", k_none, a, 1024, 0, 0, 0);
    three(phase, v->name, "ld_hit", k_ld, a, 1024, 0, 0, 0);
    three(phase, v->name, "st_hit", k_st, a, 1024, 0, 0, 0);
    k_ld(a, n, 32);
    three(phase, v->name, "ld_walk", k_ld, a, n, 32, 0, 0);
    three(phase, v->name, "ldb_walk", k_ldb, a, n, 32, 0, 0);
    three(phase, v->name, "st_walk", k_st, a, n, 32, 0, 0);
    three(phase, v->name, "purge", k_ocbp, a, n, 32, 0, 0);
    three(phase, v->name, "ld_cold", k_ld, a, n, 32, a, n);
    three(phase, v->name, "st_cold", k_st, a, n, 32, a, n);
    three(phase, v->name, "pref_cold", k_pref, a, n, 32, a, n);
    three(phase, v->name, "movca_cold", k_movca, a, n, 32, a, n);
    k_st(a, n, 32);
    three(phase, v->name, "ocbwb_dirty", k_ocbwb, a, n, 32, 0, 0);
    k_ocbp(a, n, 32);
}

/* Misses in more detail (no MMU in it): a line further each time, the lines purged first
 * (`dirty` 0), or the lines' places holding dirty lines of other memory (1: a miss then
 * writes its victim back). r7 = a line that stays in the cache. */
static uint32_t __attribute__((noinline)) timed7(kern_t k, uint32_t a, uint32_t n, uint32_t s, uint32_t r7v) {
    uint32_t t0 = PMCTR1L;
    ((void (*)(uint32_t, uint32_t, uint32_t, uint32_t))k)(a, n, s, r7v);
    uint32_t t1 = PMCTR1L;
    return t1 - t0;
}
static void miss_one(const char *what, kern_t k, uint32_t n, uint32_t step, int dirty) {
    uint32_t c[3];
    for(int i = 0; i < 3; i++) {
        if(dirty) k_st(RAM0 + 0x4000, n, step);
        else k_ocbp(RAM0, n, step);
        rd(RAM1 + 0x2000);
        c[i] = timed7(k, RAM0, n, step, RAM1 + 0x2000);
    }
    LOG("M off miss %s%s n=%lu step=%lu c=%lu,%lu,%lu\n", what, dirty ? "_dirty" : "", (unsigned long)n, (unsigned long)step,
        (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
    k_ocbp(RAM0 + 0x4000, n, step);
    k_ocbp(RAM0, n, step);
}
static void miss_tests(void) {
    static const struct { const char *name; kern_t k; } K[] = {
        {"ld", k_ld}, {"ld_n4", k_ld_n4}, {"ld_n16", k_ld_n16}, {"st", k_st}, {"st_n1", k_st_n1}, {"st_n2", k_st_n2},
        {"st_n4", k_st_n4}, {"st_n8", k_st_n8}, {"st_n16", k_st_n16}, {"st_ld", k_st_ld}, {"st_st4", k_st_st4},
        {"st_st28", k_st_st28}, {"st_other", k_st_other}, {"ld_st", k_ld_st}, {"ocbwb", k_ocbwb}, {"ocbp", k_ocbp},
        {"pref", k_pref}, {"movca", k_movca},
    };
    for(unsigned i = 0; i < sizeof K / sizeof *K; i++) {
        miss_one(K[i].name, K[i].k, 64, 32, 0);
        miss_one(K[i].name, K[i].k, 64, 32, 1);
    }
    for(uint32_t n = 1; n <= 4; n++) {
        miss_one("st", k_st, n, 32, 0);
        miss_one("ld", k_ld, n, 32, 0);
    }
    miss_one("st", k_st, 32, 64, 0);
    miss_one("ld", k_ld, 32, 64, 0);
    /* Lines that are there and clean, and there and dirty. */
    uint32_t c[6];
    for(int i = 0; i < 3; i++) { k_ld(RAM0, 64, 32); c[i] = timed(k_ocbwb, RAM0, 64, 32); }
    for(int i = 0; i < 3; i++) { k_st(RAM0, 64, 32); c[3 + i] = timed(k_ocbwb, RAM0, 64, 32); }
    LOG("M off hit ocbwb clean=%lu,%lu,%lu dirty=%lu,%lu,%lu\n", (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2],
        (unsigned long)c[3], (unsigned long)c[4], (unsigned long)c[5]);
    for(int i = 0; i < 3; i++) { k_ld(RAM0, 64, 32); c[i] = timed(k_ocbp, RAM0, 64, 32); }
    for(int i = 0; i < 3; i++) { k_st(RAM0, 64, 32); c[3 + i] = timed(k_ocbp, RAM0, 64, 32); }
    LOG("M off hit ocbp clean=%lu,%lu,%lu dirty=%lu,%lu,%lu\n", (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2],
        (unsigned long)c[3], (unsigned long)c[4], (unsigned long)c[5]);
}

/* How far URC moves for five of each kind of access (it runs 0 to URB - 1). */
static void urc_tests(void) {
    static const struct { const char *name; kern_t k; uint32_t a; } K[] = {
        {"none", k_none, 0x00200000}, {"ld_v", k_ld, 0x00200000}, {"st_v", k_st, 0x00200000}, {"ldb_v", k_ldb, 0x00200000},
        {"pref_v", k_pref, 0x00200000}, {"ocbp_v", k_ocbp, 0x00200000}, {"ocbwb_v", k_ocbwb, 0x00200000},
        {"movca_v", k_movca, 0x00200000}, {"ld_p1", k_ld, RAM0}, {"st_p1", k_st, RAM0}, {"pref_p1", k_pref, RAM0},
        {"ld_v64k", k_ld, 0x1F800000}, {"ld_v4k", k_ld, 0x10001000}, {"exec_v", (kern_t)0x00108000, RAM0},
        {"exec_v_ld_v", (kern_t)0x00108000, 0x00200000},
    };
    for(unsigned i = 0; i < sizeof K / sizeof *K; i++) {
        uint32_t m0 = MMUCR;
        K[i].k(K[i].a, 5, 32);
        uint32_t m1 = MMUCR;
        K[i].k(K[i].a, 5, 0);
        uint32_t m2 = MMUCR;
        LOG("S urc %s walk=%lu same=%lu (%08lx %08lx %08lx)\n", K[i].name, (unsigned long)(((m1 >> 10 & 63) + 54 - (m0 >> 10 & 63)) % 54),
            (unsigned long)(((m2 >> 10 & 63) + 54 - (m1 >> 10 & 63)) % 54), (unsigned long)m0, (unsigned long)m1, (unsigned long)m2);
    }
    uint32_t m0 = MMUCR;
    uint32_t *d = sq_lock((void *)RAM7);
    uint32_t m1 = MMUCR;
    k_sq((uint32_t)d, 5, 0);
    uint32_t m2 = MMUCR;
    sq_unlock();
    LOG("S urc sq lock=%lu five=%lu (%08lx %08lx %08lx)\n", (unsigned long)(((m1 >> 10 & 63) + 54 - (m0 >> 10 & 63)) % 54),
        (unsigned long)(((m2 >> 10 & 63) + 54 - (m1 >> 10 & 63)) % 54), (unsigned long)m0, (unsigned long)m1, (unsigned long)m2);
}

static void sq_test(const char *phase) {
    uint32_t c[3];
    for(int i = 0; i < 3; i++) {
        uint32_t *d = sq_lock((void *)RAM7);
        c[i] = timed(k_sq, (uint32_t)d, 64, 0);
        sq_unlock();
    }
    LOG("M %s sq write64 c=%lu,%lu,%lu mem=%08lx\n", phase, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2],
        (unsigned long)*(volatile uint32_t *)(RAM7 + 0x20000000 + 64));
}

static void dump_tlb(const char *when) {
    LOG("S tlb %s mmucr=%08lx pteh=%08lx ptel=%08lx\n", when, (unsigned long)MMUCR, (unsigned long)PTEH, (unsigned long)PTEL);
    for(int i = 0; i < 64; i++) {
        uint32_t a = *(volatile uint32_t *)(0xF6000000 | i << 8), d = *(volatile uint32_t *)(0xF7000000 | i << 8);
        if((a | d) & 0x100) LOG("S utlb %s i=%d a=%08lx d=%08lx\n", when, i, (unsigned long)a, (unsigned long)d);
    }
    for(int i = 0; i < 4; i++) {
        uint32_t a = *(volatile uint32_t *)(0xF2000000 | i << 8), d = *(volatile uint32_t *)(0xF3000000 | i << 8);
        LOG("S itlb %s i=%d a=%08lx d=%08lx\n", when, i, (unsigned long)a, (unsigned long)d);
    }
}

static volatile unsigned excs;
static uint32_t exc_code[16], exc_tea[16], exc_pteh[16], exc_cr[16], exc_pc[16];
static void record(irq_t code, irq_context_t *ctx) {
    unsigned n = excs;
    if(n < 16) { exc_code[n] = code; exc_tea[n] = TEA; exc_pteh[n] = PTEH; exc_cr[n] = MMUCR; exc_pc[n] = ctx->pc; }
    excs = n + 1;
}
/* A miss: load a 4 KB page for it (kernel read/write, cached, dirty) where URC points. */
static void on_miss(irq_t code, irq_context_t *ctx, void *data) {
    (void)data;
    record(code, ctx);
    uint32_t page = (TEA >> 12) & 0xF;
    PTEL = ((RAM6 & 0x1FFFFFFF) + page * 0x1000) | 0x13C;
    __asm__ volatile("ldtlb\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop");
}
/* Anything else: step over the instruction. */
static void on_skip(irq_t code, irq_context_t *ctx, void *data) {
    (void)data;
    record(code, ctx);
    ctx->pc += 2;
}

static void exc_line(const char *what, uint32_t cycles, unsigned from) {
    LOG("X %s c=%lu n=%u", what, (unsigned long)cycles, excs - from);
    for(unsigned i = from; i < excs && i < 16; i++)
        LOG(" [code=%03lx tea=%08lx pteh=%08lx mmucr=%08lx pc-k=%ld]", (unsigned long)exc_code[i], (unsigned long)exc_tea[i],
            (unsigned long)exc_pteh[i], (unsigned long)exc_cr[i], (long)(exc_pc[i] - (uint32_t)k_ld));
    LOG("\n");
}

static void exceptions(void) {
    irq_set_handler(EXC_DTLB_MISS_READ, on_miss, NULL);
    irq_set_handler(EXC_DTLB_MISS_WRITE, on_miss, NULL);
    irq_set_handler(EXC_DTLB_PV_WRITE, on_skip, NULL);
    irq_set_handler(EXC_DATA_ADDRESS_READ, on_skip, NULL);
    irq_set_handler(EXC_DATA_ADDRESS_WRITE, on_skip, NULL);
    unsigned from;
    uint32_t c;
    /* Misses on pages the handler loads, then the same accesses again. */
    for(int i = 0; i < 3; i++) {
        from = excs; c = timed(k_ld, 0x20000000 + i * 0x1000, 1, 0); exc_line("miss_read", c, from);
        from = excs; c = timed(k_ld, 0x20000000 + i * 0x1000, 1, 0); exc_line("then_read", c, from);
    }
    from = excs; c = timed(k_st, 0x20003000, 1, 0); exc_line("miss_write", c, from);
    from = excs; c = timed(k_st, 0x20003000, 1, 0); exc_line("then_write", c, from);
    /* 200 accesses through the table, then another miss: where URC is by then. */
    k_ld(0x00000000, 200, 32);
    from = excs; c = timed(k_ld, 0x20004000, 1, 0); exc_line("miss_after_200", c, from);
    dump_tlb("missed");
    /* A write to the read-only page. */
    from = excs; c = timed(k_st, 0x1FC00000, 1, 0); exc_line("write_readonly", c, from);
    from = excs; c = timed(k_ld, 0x1FC00000, 1, 0); exc_line("read_readonly", c, from);
    /* Address errors: a long word at an odd address, in a page and where there is none. */
    from = excs; c = timed(k_ld, 0x00000001, 1, 0); exc_line("odd_read_mapped", c, from);
    from = excs; c = timed(k_ld, 0x00000002, 1, 0); exc_line("odd2_read_mapped", c, from);
    from = excs; c = timed(k_st, 0x00000001, 1, 0); exc_line("odd_write_mapped", c, from);
    from = excs; c = timed(k_ld, 0x30000001, 1, 0); exc_line("odd_read_unmapped", c, from);
    from = excs; c = timed(k_ld, 0x8C800001, 1, 0); exc_line("odd_read_p1", c, from);
    irq_set_handler(EXC_DTLB_MISS_READ, NULL, NULL);
    irq_set_handler(EXC_DTLB_MISS_WRITE, NULL, NULL);
    irq_set_handler(EXC_DTLB_PV_WRITE, NULL, NULL);
    irq_set_handler(EXC_DATA_ADDRESS_READ, NULL, NULL);
    irq_set_handler(EXC_DATA_ADDRESS_WRITE, NULL, NULL);
}

static const struct view P1V[] = {{"p1", RAM0, 64}, {"p1_4k", RAM4, 64}};
static const struct view VIEWS[] = {
    {"v1m", 0x00000000, 64}, {"v1m_alias", 0x00200000, 64}, {"v1m_b", 0x00100000, 64},
    {"v64k", 0x1F800000, 64}, {"v64k_ro", 0x1FC00000, 0}, {"v4k", 0x10001000, 64}, {"v1k", 0x10010400, 32},
};

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    for(uint32_t *p = (uint32_t *)RAM0; p < (uint32_t *)(RAM7 + 0x10000); p++) *p = (uint32_t)p ^ 0x5A5A0000;
    /* The load loop's code in RAM1, to be run from there by either address later. */
    memcpy((void *)(RAM1 + 0x8000), (void *)k_ld, 32);
    k_ocbp(RAM1 + 0x8000, 1, 32);
    icache_sync_range(RAM1 + 0x8000, 32);

    printf("T at off\n");
    LOG("S start mmucr=%08lx pteh=%08lx ptel=%08lx ccr=%08lx\n", (unsigned long)MMUCR, (unsigned long)PTEH, (unsigned long)PTEL,
        (unsigned long)*(volatile uint32_t *)0xFF00001C);
    view_tests("off", &P1V[0]);
    view_tests("off", &P1V[1]);
    three("off", "p1", "exec_ld_hit", (kern_t)(RAM1 + 0x8000), RAM0, 1024, 0, 0, 0);
    sq_test("off");
    printf("T at misses\n");
    miss_tests();

    printf("T at on\n");
    mmu_init_basic();
    mmu_page_map_static(0x00000000, RAM0 & 0x1FFFFFFF, PAGE_SIZE_1M, MMU_KERNEL_RDWR, true);
    mmu_page_map_static(0x00100000, RAM1 & 0x1FFFFFFF, PAGE_SIZE_1M, MMU_KERNEL_RDWR, true);
    mmu_page_map_static(0x00200000, RAM0 & 0x1FFFFFFF, PAGE_SIZE_1M, MMU_KERNEL_RDWR, true);
    mmu_page_map_static(0x1F800000, RAM2 & 0x1FFFFFFF, PAGE_SIZE_64K, MMU_KERNEL_RDWR, true);
    mmu_page_map_static(0x1FC00000, RAM3 & 0x1FFFFFFF, PAGE_SIZE_64K, MMU_KERNEL_RDONLY, true);
    mmu_page_map_static(0x10001000, RAM4 & 0x1FFFFFFF, PAGE_SIZE_4K, MMU_KERNEL_RDWR, true);
    mmu_page_map_static(0x10010400, RAM5 & 0x1FFFFFFF, PAGE_SIZE_1K, MMU_KERNEL_RDWR, true);
    dump_tlb("mapped");
    view_tests("on", &P1V[0]);
    for(unsigned i = 0; i < sizeof VIEWS / sizeof *VIEWS; i++) {
        if(VIEWS[i].lines) view_tests("on", &VIEWS[i]);
        else {
            three("on", VIEWS[i].name, "ld_hit", k_ld, VIEWS[i].a, 1024, 0, 0, 0);
            three("on", VIEWS[i].name, "ld_cold", k_ld, VIEWS[i].a, 64, 32, VIEWS[i].a, 64);
        }
    }
    three("on", "v1m", "ld_two", k_ld2, 0x00000000, 1024, 0x00100000, 0, 0);
    three("on", "v1m", "ld_two_alias", k_ld2, 0x00000000, 1024, 0x00200000, 0, 0);
    three("on", "p1", "ld_two", k_ld2, RAM0, 1024, RAM1, 0, 0);
    LOG("S mmucr after_views=%08lx\n", (unsigned long)MMUCR);
    urc_tests();

    /* The same memory by two addresses. One megabyte pages: the same place in the cache. */
    wr(0x00000040, 0x11111111);
    uint32_t a1 = rd(0x00200040), a2 = rd(RAM0 + 0x40);
    /* The 4 KB page: its lines are elsewhere in the cache than its memory's own address. */
    wr(0x10001040, 0x22222222);
    uint32_t b1 = rd(RAM4 + 0x40);
    k_ocbp(0x10001040, 1, 32);
    uint32_t b2 = rd(RAM4 + 0x40);
    k_ocbp(RAM4 + 0x40, 1, 32);
    uint32_t b3 = rd(RAM4 + 0x40), b4 = rd(0x10001040);
    LOG("S alias 1m: by_alias=%08lx by_p1=%08lx; 4k: by_p1=%08lx after_purge_v=%08lx after_purge_p1=%08lx by_v=%08lx\n",
        (unsigned long)a1, (unsigned long)a2, (unsigned long)b1, (unsigned long)b2, (unsigned long)b3, (unsigned long)b4);

    /* Code run by a translated address: the first call after the ITLB is emptied, then again. */
    mmu_reset_itlb();
    uint32_t e0 = timed((kern_t)0x00108000, RAM0, 1024, 0), e1 = timed((kern_t)0x00108000, RAM0, 1024, 0);
    uint32_t e2 = timed((kern_t)(RAM1 + 0x8000), RAM0, 1024, 0);
    uint32_t e3 = timed((kern_t)0x00108000, 0x00000000, 1024, 0);
    LOG("M on v1m_b exec_ld_hit first=%lu again=%lu by_p1=%lu data_translated=%lu\n", (unsigned long)e0, (unsigned long)e1,
        (unsigned long)e2, (unsigned long)e3);
    dump_tlb("executed");
    sq_test("on");
    LOG("S mmucr after_sq=%08lx\n", (unsigned long)MMUCR);

    printf("T at exceptions\n");
    exceptions();
    LOG("S mmucr after_exceptions=%08lx\n", (unsigned long)MMUCR);

    printf("T at after\n");
    mmu_shutdown_basic();
    view_tests("after", &P1V[0]);
    sq_test("after");
    LOG("S end mmucr=%08lx\n", (unsigned long)MMUCR);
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
