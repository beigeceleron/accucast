/* itlb_timing: what the MMU costs on the instruction side and for its own instructions and
 * registers, for the emulator's model (mmu_timing measured the data side: a UTLB hit costs
 * nothing). The MMU is set up as mmu_timing sets it up (KOS's mmu_init_basic and static
 * UTLB entries).
 *
 * Times are CPU cycles (performance counter 1), interrupts off, three runs each (the first
 * after the code was written, so with the instruction cache cold):
 *   I <what> c=<run 1>,<run 2>,<run 3>
 * ring <view> p=<P>: 1024 jumps round a ring of P places in P pages (P1 places in one page
 *   for p1; one 4 KB page each for v4k, one 1 MB page each for v1m). The ITLB has four
 *   entries: from five pages up, a ring misses it at every jump (the UTLB has them all).
 * lap4 <view> <state>: one lap of a ring of four, after the ITLB was emptied (itlb), the
 *   instruction cache emptied (icache), both, or neither.
 * ldtlb / ldtlb_nop / ldtlb_ld and their nop baselines: LDTLB in loops (the entry it
 *   writes is invalid).
 * st <reg> / ld <reg>: 1024 writes or reads of an MMU register or a TLB array word, with
 *   loads and stores of a cached word to compare; _p2 runs the loop from P2.
 * X ...: an instruction TLB miss whose handler loads the page, then the same call again.
 * S ...: what is read back (the ITLB after a ring of five, MMUCR).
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
#define PTEA (*(volatile uint32_t *)0xFF000034)

static char logbuf[32 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

typedef void (*kern_t)(uint32_t a, uint32_t n, uint32_t s);
void k_nop(uint32_t, uint32_t, uint32_t);
void k_nop2(uint32_t, uint32_t, uint32_t);
void k_ldtlb(uint32_t, uint32_t, uint32_t);
void k_ldtlb_nop(uint32_t, uint32_t, uint32_t);
void k_ldtlb_ld(uint32_t, uint32_t, uint32_t);
void k_nop_ld(uint32_t, uint32_t, uint32_t);
void k_ld(uint32_t, uint32_t, uint32_t);
void k_ld_use(uint32_t, uint32_t, uint32_t);
void k_st(uint32_t, uint32_t, uint32_t);
void k_ocbwb(uint32_t, uint32_t, uint32_t);
void k_ocbp(uint32_t, uint32_t, uint32_t);
void k_itlb_clear(uint32_t, uint32_t, uint32_t);
void k_ld_a1(uint32_t, uint32_t, uint32_t);
void k_ld_a2(uint32_t, uint32_t, uint32_t);
void k_ld_a4(uint32_t, uint32_t, uint32_t);
void k_ld_a8(uint32_t, uint32_t, uint32_t);
void k_ld_a16(uint32_t, uint32_t, uint32_t);
void k_ld_a1_use(uint32_t, uint32_t, uint32_t);
void k_ld_a2_use(uint32_t, uint32_t, uint32_t);
void k_ld_a4_use(uint32_t, uint32_t, uint32_t);
void k_ld_a8_use(uint32_t, uint32_t, uint32_t);
void k_ld_a16_use(uint32_t, uint32_t, uint32_t);
void k_ld_a24_use(uint32_t, uint32_t, uint32_t);
void k_st_a1(uint32_t, uint32_t, uint32_t);
void k_st_a2(uint32_t, uint32_t, uint32_t);
void k_st_a4(uint32_t, uint32_t, uint32_t);
void k_st_a8(uint32_t, uint32_t, uint32_t);
void k_st_a16(uint32_t, uint32_t, uint32_t);
void k_ldtlb_a1(uint32_t, uint32_t, uint32_t);
void k_ldtlb_a2(uint32_t, uint32_t, uint32_t);
void k_ldtlb_a3(uint32_t, uint32_t, uint32_t);
void k_ldtlb_a4(uint32_t, uint32_t, uint32_t);
void k_nop_a1(uint32_t, uint32_t, uint32_t);
void k_nop_a2(uint32_t, uint32_t, uint32_t);
void k_nop_a3(uint32_t, uint32_t, uint32_t);
void k_nop_a4(uint32_t, uint32_t, uint32_t);
void k_ldtlb2(uint32_t, uint32_t, uint32_t);
void k_ld_then_ram(uint32_t, uint32_t, uint32_t);
void k_st_then_ram(uint32_t, uint32_t, uint32_t);
void with_vbr(uint32_t, uint32_t, uint32_t);
extern char vbr_table[];
volatile uint32_t miss_ptel, miss_count, other_count;
extern char stub[], stub_lit[], stub_end[];

static uint32_t __attribute__((noinline)) timed(kern_t k, uint32_t a, uint32_t n, uint32_t s) {
    uint32_t t0 = PMCTR1L;
    k(a, n, s);
    uint32_t t1 = PMCTR1L;
    return t1 - t0;
}

static void three(const char *what, kern_t k, uint32_t a, uint32_t n, uint32_t s) {
    uint32_t c[3];
    for(int i = 0; i < 3; i++) c[i] = timed(k, a, n, s);
    LOG("I %s c=%lu,%lu,%lu\n", what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
}

static kern_t p2(kern_t k) { return (kern_t)(((uint32_t)k & 0x1FFFFFFF) | 0xA0000000); }

/* Physical memory (P1 addresses). The code pages hold eight places, place k at k * 0x100,
 * and `rts; nop` at 0xE00. */
#define CODE_V4K 0x8CB00000u /* the pages of v4k (4 KB each): v 00400000 + k * 0x1000 */
#define CODE_P1 0x8CB01000u  /* p1's, run by these addresses */
#define CODE_V1M 0x8CC00000u /* the pages of v1m (1 MB each): v 01000000 + k * 0x100000 */
#define DATA 0x8CB10000u     /* a 4 KB page at v 00500000, for loads */
#define V4K 0x00400000u
#define V1M 0x01000000u
#define VMISS 0x03000000u    /* not mapped: the miss handler maps 4 KB pages to CODE_V4K */
#define RTS_AT 0xE00u

struct view { const char *name; uint32_t mem, base, stride; };
static const struct view VIEWS[] = {
    {"p1", CODE_P1, CODE_P1, 0}, {"v4k", CODE_V4K, V4K, 0x1000}, {"v1m", CODE_V1M, V1M, 0x100000},
};

static uint32_t place(const struct view *v, unsigned k) { return v->base + k * v->stride + k * 0x100; }

/* Write a ring of P places for view v, and empty the instruction cache. A place's literal
 * is read by its own address: with 4 KB pages that is another line of the operand cache
 * than its memory's P1 address (a synonym), so those lines are purged first. */
static void build(const struct view *v, unsigned P) {
    uint32_t size = stub_end - stub, lit = stub_lit - stub;
    if(v->stride)
        for(unsigned k = 0; k < 8; k++) k_ocbp(place(v, k), 1, 32);
    for(unsigned k = 0; k < 8; k++) {
        memcpy((void *)(v->mem + k * 0x100), stub, size);
        *(volatile uint32_t *)(v->mem + k * 0x100 + lit) = place(v, (k + 1) % P);
    }
    *(volatile uint16_t *)(v->mem + RTS_AT) = 0x000B;
    *(volatile uint16_t *)(v->mem + RTS_AT + 2) = 0x0009;
    k_ocbwb(v->mem, 0x1000 / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);
}

static void ring_tests(void) {
    char what[64];
    for(unsigned i = 0; i < sizeof VIEWS / sizeof *VIEWS; i++) {
        const struct view *v = &VIEWS[i];
        for(unsigned P = 1; P <= 8; P++) {
            build(v, P);
            uint32_t m0 = MMUCR;
            snprintf(what, sizeof what, "ring %s p=%u", v->name, P);
            three(what, (kern_t)place(v, 0), 0, 1024, 0);
            uint32_t m1 = MMUCR;
            if(i && (P == 4 || P == 5)) {
                LOG("S ring %s p=%u mmucr=%08lx,%08lx", v->name, P, (unsigned long)m0, (unsigned long)m1);
                for(int e = 0; e < 4; e++)
                    LOG(" itlb%d=%08lx", e, (unsigned long)*(volatile uint32_t *)(0xF2000000 | e << 8));
                LOG("\n");
            }
        }
        /* One lap of four after emptying the ITLB (not by KOS's mmu_reset_itlb: it steps by
         * 0x10000, and the entry is in address bits 9:8, so it empties entry 0 only), the instruction cache, both or neither. */
        build(v, 4);
        static const char *const STATE[] = {"warm", "itlb", "icache", "both"};
        for(int s = 0; s < 4; s++) {
            uint32_t c[3];
            for(int r = 0; r < 3; r++) {
                timed((kern_t)place(v, 0), 0, 8, 0);
                if(s & 1) p2(k_itlb_clear)(0, 0, 0);
                if(s & 2) arch_icache_inval_range(0x8C000000, 8192);
                c[r] = timed((kern_t)place(v, 0), 0, 4, 0);
            }
            LOG("I lap4 %s %s c=%lu,%lu,%lu\n", v->name, STATE[s], (unsigned long)c[0], (unsigned long)c[1],
                (unsigned long)c[2]);
        }
    }
}

static void ldtlb_tests(void) {
    PTEH = 0x7FF00000;
    PTEL = 0;
    PTEA = 0;
    three("nop", k_nop, 0, 1024, 0);
    three("ldtlb", k_ldtlb, 0, 1024, 0);
    three("nop2", k_nop2, 0, 1024, 0);
    three("ldtlb_nop", k_ldtlb_nop, 0, 1024, 0);
    three("nop_ld v", k_nop_ld, 0x00500000, 1024, 0);
    three("ldtlb_ld v", k_ldtlb_ld, 0x00500000, 1024, 0);
    three("nop_ld p1", k_nop_ld, DATA, 1024, 0);
    three("ldtlb_ld p1", k_ldtlb_ld, DATA, 1024, 0);
    LOG("S after_ldtlb mmucr=%08lx utlb0=%08lx,%08lx\n", (unsigned long)MMUCR,
        (unsigned long)*(volatile uint32_t *)0xF6000000, (unsigned long)*(volatile uint32_t *)0xF7000000);
}

static void reg_tests(void) {
    uint32_t cr = MMUCR & ~0x0000FC00; /* URC 0 */
    struct { const char *name; uint32_t a, v; } W[] = {
        {"ram", DATA, 0}, {"pteh", 0xFF000000, 0x7FF00000}, {"ptel", 0xFF000004, 0}, {"ptea", 0xFF000034, 0},
        {"ttb", 0xFF000008, 0}, {"mmucr", 0xFF000010, cr}, {"utlb_a", 0xF6000000, 0x7FF00000},
        {"utlb_a_assoc", 0xF6000080, 0x7FF00000}, {"utlb_d1", 0xF7000000, 0}, {"utlb_d2", 0xF7800000, 0},
        {"itlb_a", 0xF2000000, 0}, {"itlb_d1", 0xF3000000, 0},
    };
    char what[64];
    (void)*(volatile uint32_t *)DATA;
    for(unsigned i = 0; i < sizeof W / sizeof *W; i++) {
        snprintf(what, sizeof what, "st %s", W[i].name);
        three(what, k_st, W[i].a, 1024, W[i].v);
    }
    struct { const char *name; uint32_t a; } R[] = {
        {"ram", DATA}, {"pteh", 0xFF000000}, {"ptel", 0xFF000004}, {"mmucr", 0xFF000010}, {"utlb_a", 0xF6000000},
        {"utlb_d1", 0xF7000000}, {"utlb_d2", 0xF7800000}, {"itlb_a", 0xF2000000}, {"itlb_d1", 0xF3000000},
        {"itlb_d2", 0xF3800000},
    };
    for(unsigned i = 0; i < sizeof R / sizeof *R; i++) {
        snprintf(what, sizeof what, "ld %s", R[i].name);
        three(what, k_ld, R[i].a, 1024, 0);
        snprintf(what, sizeof what, "ld_use %s", R[i].name);
        three(what, k_ld_use, R[i].a, 1024, 0);
    }
    /* The same from P2, where the manual has array accesses made. */
    three("nop_p2", p2(k_nop), 0, 1024, 0);
    three("ld_p2 ram", p2(k_ld), DATA, 1024, 0);
    three("ld_p2 utlb_a", p2(k_ld), 0xF6000000, 1024, 0);
    three("ld_p2 itlb_a", p2(k_ld), 0xF2000000, 1024, 0);
    three("st_p2 ram", p2(k_st), DATA, 1024, 0);
    three("st_p2 utlb_a", p2(k_st), 0xF6000000, 1024, 0x7FF00000);
    three("st_p2 utlb_a_assoc", p2(k_st), 0xF6000080, 1024, 0x7FF00000);
    three("st_p2 mmucr", p2(k_st), 0xFF000010, 1024, cr);
    LOG("S after_regs mmucr=%08lx\n", (unsigned long)MMUCR);
}


/* The arrays and LDTLB in more detail: K single-cycle instructions after the access, with
 * or without one that uses what a load read. */
static void detail_tests(void) {
    static const struct { int k; kern_t ld, use, st; } K[] = {
        {1, k_ld_a1, k_ld_a1_use, k_st_a1}, {2, k_ld_a2, k_ld_a2_use, k_st_a2}, {4, k_ld_a4, k_ld_a4_use, k_st_a4},
        {8, k_ld_a8, k_ld_a8_use, k_st_a8}, {16, k_ld_a16, k_ld_a16_use, k_st_a16}, {24, 0, k_ld_a24_use, 0},
    };
    uint32_t cr = MMUCR & ~0x0000FC00;
    static const struct { const char *name; uint32_t a; } R[] = {
        {"ram", DATA}, {"mmucr", 0xFF000010}, {"utlb_a", 0xF6000000}, {"utlb_d1", 0xF7000000}, {"itlb_a", 0xF2000000},
        {"ic_a", 0xF0000000}, {"ic_d", 0xF1000000}, {"oc_a", 0xF4000000}, {"oc_d", 0xF5000000},
    };
    struct { const char *name; uint32_t a, v; } W[] = {
        {"ram", DATA, 0}, {"mmucr", 0xFF000010, cr}, {"pteh", 0xFF000000, 0x7FF00000}, {"utlb_a", 0xF6000000, 0x7FF00000},
        {"utlb_d1", 0xF7000000, 0}, {"itlb_a", 0xF2000000, 0},
    };
    char what[64];
    (void)*(volatile uint32_t *)DATA;
    for(unsigned i = 0; i < sizeof R / sizeof *R; i++)
        for(unsigned j = 0; j < sizeof K / sizeof *K; j++) {
            if(K[j].ld) {
                snprintf(what, sizeof what, "ld %s a%d", R[i].name, K[j].k);
                three(what, K[j].ld, R[i].a, 256, 0);
            }
            snprintf(what, sizeof what, "ld_use %s a%d", R[i].name, K[j].k);
            three(what, K[j].use, R[i].a, 256, 0);
        }
    for(unsigned i = 0; i < sizeof W / sizeof *W; i++)
        for(unsigned j = 0; j < sizeof K / sizeof *K; j++)
            if(K[j].st) {
                snprintf(what, sizeof what, "st %s a%d", W[i].name, K[j].k);
                three(what, K[j].st, W[i].a, 256, W[i].v);
            }
    /* Stores to the cache address arrays, value 0: the entry is made invalid (an operand
     * cache line's written back first). The entry is half the cache away from the loop's
     * own code, and from DATA. */
    for(unsigned j = 0; j < sizeof K / sizeof *K; j++)
        if(K[j].st) {
            uint32_t ic = 0xF0000000 | ((((uint32_t)K[j].st >> 5) + 128) & 0xFF) << 5;
            uint32_t oc = 0xF4000000 | ((((uint32_t)DATA >> 5) + 256) & 0x1FF) << 5;
            snprintf(what, sizeof what, "st ic_a a%d", K[j].k);
            three(what, K[j].st, ic, 256, 0);
            snprintf(what, sizeof what, "st oc_a a%d", K[j].k);
            three(what, K[j].st, oc, 256, 0);
        }
    three("ld_then_ram utlb_a", k_ld_then_ram, 0xF6000000, 256, DATA);
    three("st_then_ram utlb_a", k_st_then_ram, 0xF6000000, 256, DATA);
    three("ld_then_ram mmucr", k_ld_then_ram, 0xFF000010, 256, DATA);
    three("ld_then_ram ram", k_ld_then_ram, DATA + 64, 256, DATA);
    PTEH = 0x7FF00000;
    PTEL = 0;
    PTEA = 0;
    static const struct { const char *name; kern_t k; } L[] = {
        {"ldtlb a1", k_ldtlb_a1}, {"ldtlb a2", k_ldtlb_a2}, {"ldtlb a3", k_ldtlb_a3}, {"ldtlb a4", k_ldtlb_a4},
        {"nop a1", k_nop_a1}, {"nop a2", k_nop_a2}, {"nop a3", k_nop_a3}, {"nop a4", k_nop_a4}, {"ldtlb2", k_ldtlb2},
    };
    for(unsigned i = 0; i < sizeof L / sizeof *L; i++) three(L[i].name, L[i].k, 0, 256, 0);
}

/* TLB misses through a vector table of our own (kern.S): the handler is LDTLB and RTE. */
#define VMISS_D 0x04000000u
static void vbr_line(const char *what, kern_t fn, uint32_t first, uint32_t step, uint32_t ptel) {
    uint32_t c[3];
    for(int r = 0; r < 3; r++) {
        miss_ptel = ptel;
        c[r] = timed((kern_t)with_vbr, (uint32_t)vbr_table, (uint32_t)fn, first + r * step);
    }
    LOG("I %s c=%lu,%lu,%lu\n", what, (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
}
static void vbr_tests(void) {
    uint32_t m0 = miss_count;
    uint32_t pcode = (CODE_V4K & 0x1FFFFFFF) | 0x13C, pdata = (DATA & 0x1FFFFFFF) | 0x13C;
    vbr_line("xv none", k_nop, 0, 0, 0);
    vbr_line("xv dread", k_ld, DATA, 0, 0);
    vbr_line("xv dread_v", k_ld, 0x00500000, 0, 0);
    /* Each run a page not yet loaded, then the same three again (loaded). */
    vbr_line("xv dmiss_read", k_ld, VMISS_D, 0x1000, pdata);
    vbr_line("xv dmiss_read then", k_ld, VMISS_D, 0x1000, pdata);
    vbr_line("xv dmiss_write", k_st, VMISS_D + 0x3000, 0x1000, pdata);
    vbr_line("xv dmiss_write then", k_st, VMISS_D + 0x3000, 0x1000, pdata);
    /* An instruction miss: the call itself goes to a page not loaded (its `rts; nop`). */
    uint32_t c[3], d[3];
    for(int r = 0; r < 3; r++) {
        uint32_t a = VMISS + (3 + r) * 0x1000 + RTS_AT;
        miss_ptel = pcode;
        c[r] = timed((kern_t)with_vbr, (uint32_t)vbr_table, a, 0);
        d[r] = timed((kern_t)with_vbr, (uint32_t)vbr_table, a, 0);
    }
    LOG("I xv imiss c=%lu,%lu,%lu\n", (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
    LOG("I xv imiss then c=%lu,%lu,%lu\n", (unsigned long)d[0], (unsigned long)d[1], (unsigned long)d[2]);
    /* The same page's code again after the ITLB was emptied: a refill from the UTLB. */
    for(int r = 0; r < 3; r++) {
        uint32_t a = VMISS + (3 + r) * 0x1000 + RTS_AT;
        p2(k_itlb_clear)(0, 0, 0);
        c[r] = timed((kern_t)with_vbr, (uint32_t)vbr_table, a, 0);
    }
    LOG("I xv irefill c=%lu,%lu,%lu\n", (unsigned long)c[0], (unsigned long)c[1], (unsigned long)c[2]);
    LOG("S vbr misses=%lu other=%lu mmucr=%08lx\n", (unsigned long)(miss_count - m0), (unsigned long)other_count,
        (unsigned long)MMUCR);
}

/* Array accesses one at a time: n = 1 to 6 times round the loops, for the cost of each. */
static void seq_tests(void) {
    static const struct { const char *name; kern_t k; } K[] = {
        {"ld", k_ld}, {"ld_use", k_ld_use}, {"ld_a1", k_ld_a1}, {"ld_a1_use", k_ld_a1_use}, {"ld_a2", k_ld_a2},
        {"ld_a4_use", k_ld_a4_use}, {"st", k_st}, {"st_a1", k_st_a1}, {"st_a2", k_st_a2},
    };
    static const struct { const char *name; uint32_t a; } A[] = {{"ram", DATA}, {"utlb_a", 0xF6000000}, {"oc_a", 0xF4000000}};
    char what[64];
    (void)*(volatile uint32_t *)DATA;
    for(unsigned i = 0; i < sizeof A / sizeof *A; i++)
        for(unsigned j = 0; j < sizeof K / sizeof *K; j++)
            for(uint32_t n = 1; n <= 6; n++) {
                if(K[j].k == k_st || K[j].k == k_st_a1 || K[j].k == k_st_a2) {
                    if(A[i].a == 0xF4000000) continue;
                }
                snprintf(what, sizeof what, "seq %s %s n=%lu", A[i].name, K[j].name, (unsigned long)n);
                three(what, K[j].k, A[i].a, n, A[i].a == 0xF6000000 ? 0x7FF00000 : 0);
            }
}

static volatile unsigned excs;
static uint32_t exc_code[16], exc_tea[16], exc_pteh[16], exc_cr[16], exc_pc[16];
/* A miss: load a 4 KB page of CODE_V4K for it (kernel read/write, cached, dirty). */
static void on_miss(irq_t code, irq_context_t *ctx, void *data) {
    (void)data;
    unsigned n = excs;
    if(n < 16) { exc_code[n] = code; exc_tea[n] = TEA; exc_pteh[n] = PTEH; exc_cr[n] = MMUCR; exc_pc[n] = ctx->pc; }
    excs = n + 1;
    PTEL = (CODE_V4K & 0x1FFFFFFF) | 0x13C;
    __asm__ volatile("ldtlb\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop\n\tnop");
}

static void exc_line(const char *what, uint32_t cycles, unsigned from) {
    LOG("X %s c=%lu n=%u", what, (unsigned long)cycles, excs - from);
    for(unsigned i = from; i < excs && i < 16; i++)
        LOG(" [code=%03lx tea=%08lx pteh=%08lx mmucr=%08lx pc=%08lx]", (unsigned long)exc_code[i], (unsigned long)exc_tea[i],
            (unsigned long)exc_pteh[i], (unsigned long)exc_cr[i], (unsigned long)exc_pc[i]);
    LOG("\n");
}

static void exceptions(void) {
    build(&VIEWS[1], 1);
    irq_set_handler(EXC_ITLB_MISS, on_miss, NULL);
    for(unsigned i = 0; i < 3; i++) {
        kern_t k = (kern_t)(VMISS + i * 0x1000 + RTS_AT);
        unsigned from = excs;
        uint32_t c = timed(k, 0, 0, 0);
        exc_line("imiss", c, from);
        from = excs;
        c = timed(k, 0, 0, 0);
        exc_line("then", c, from);
    }
    irq_set_handler(EXC_ITLB_MISS, NULL, NULL);
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    for(uint32_t *p = (uint32_t *)DATA; p < (uint32_t *)(DATA + 0x1000); p++) *p = (uint32_t)p;

    printf("T at map\n");
    mmu_init_basic();
    for(unsigned k = 0; k < 8; k++) {
        mmu_page_map_static(V4K + k * 0x1000, CODE_V4K & 0x1FFFFFFF, PAGE_SIZE_4K, MMU_KERNEL_RDWR, true);
        mmu_page_map_static(V1M + k * 0x100000, CODE_V1M & 0x1FFFFFFF, PAGE_SIZE_1M, MMU_KERNEL_RDWR, true);
    }
    mmu_page_map_static(0x00500000, DATA & 0x1FFFFFFF, PAGE_SIZE_4K, MMU_KERNEL_RDWR, true);
    LOG("S mapped mmucr=%08lx\n", (unsigned long)MMUCR);

    printf("T at rings\n");
    ring_tests();
    printf("T at ldtlb\n");
    ldtlb_tests();
    printf("T at regs\n");
    reg_tests();
    printf("T at detail\n");
    detail_tests();
    printf("T at seq\n");
    seq_tests();
    printf("T at exceptions\n");
    exceptions();
    printf("T at vbr\n");
    vbr_tests();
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
