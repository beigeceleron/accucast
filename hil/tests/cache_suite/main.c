/* cache_suite: behavioural tests for the SH-4 instruction and operand caches.
 * Each scenario does things whose outcome differs with and
 * without a cache (or with a different cache mode) and records the values it
 * observes. The same scenarios run against the accucast-core model in
 * crates/accucast-core/examples/cache_suite_model.rs; diff the two outputs:
 *
 *   dc-tool-ip -t $DC_IP -x cache_suite.elf | grep '^CS ' > hw.txt
 *   cargo run -q -p accucast-core --example cache_suite_model > model.txt
 *   diff hw.txt model.txt
 *
 * The scenarios run from P2 (uncached) on a P2 stack with interrupts off, so
 * the cache state they see is only what they put there. Before they start,
 * the whole operand cache is purged (written back, invalidated) from inside the
 * P2 function, after the call has pushed its frames, so that
 * KOS's own dirty lines survive the OCI the scenarios use.
 *
 * Keep the scenario list in step with the model's; the markers must match.
 */
#include <kos.h>
#include <stdint.h>
#include <stdio.h>

#define CCR_REG   0xFF00001Cu
#define OCE  (1u << 0)
#define WT   (1u << 1)
#define CB   (1u << 2)
#define OCI  (1u << 3)
#define ORA  (1u << 5)
#define OIX  (1u << 7)
#define ICE  (1u << 8)
#define ICI  (1u << 11)
#define IIX  (1u << 15)

#define RD(a)    (*(volatile uint32_t *)(uintptr_t)(a))
#define WR(a, v) (*(volatile uint32_t *)(uintptr_t)(a) = (uint32_t)(v))
/* A load whose result is discarded; a bare (void)RD(a) is dropped by the compiler. */
#define TOUCH(a) do { uint32_t t_ = RD(a); __asm__ volatile("" : : "r"(t_)); } while(0)
#define OCBI(a)  __asm__ volatile("ocbi @%0" : : "r"(a) : "memory")
#define OCBP(a)  __asm__ volatile("ocbp @%0" : : "r"(a) : "memory")
#define OCBWB(a) __asm__ volatile("ocbwb @%0" : : "r"(a) : "memory")
#define PREF(a)  __asm__ volatile("pref @%0" : : "r"(a) : "memory")
#define MOVCA(a, v) __asm__ volatile("movca.l r0, @%0" : : "r"(a), "z"(v) : "memory")

/* Test memory: 12 MB into RAM, clear of KOS's image and heap. P1 is the cached
 * view, P2 the uncached one, P0 the user-space alias of the same RAM. */
#define A_P1   0x8CC01000u
#define A_P2   0xACC01000u
#define A_P0   0x0CC01000u
#define PHYS   0x0CC01000u
#define OC_ENTRY(a)  ((((a) & 0x1FFFFFFFu) >> 5) & 0x1FFu)
#define IC_ENTRY(a)  ((((a) & 0x1FFFFFFFu) >> 5) & 0xFFu)
#define OC_ARR(e)    (0xF4000000u | ((e) << 5))
#define OC_DAT(e)    (0xF5000000u | ((e) << 5))
#define IC_ARR(e)    (0xF0000000u | ((e) << 5))
#define IC_DAT(e)    (0xF1000000u | ((e) << 5))
#define STUB_P1 0x8CC01400u
#define STUB_P2 0xACC01400u

#define RES_MAX 512
static uint32_t res_store[RES_MAX] __attribute__((aligned(32)));
static uint32_t stack_store[2048] __attribute__((aligned(32)));
/* The cycle counter (performance counter 2, CPU cycles) at each scenario's start and at
 * the end, through P2: what the scenarios cost in time, for the emulator's timing model
 * to be held against (the "CT" lines; the "CS" lines are the behaviour). */
static uint32_t cyc_store[64] __attribute__((aligned(32)));
#define PMCR2    0xFF000088u
#define PMCTR2L  0xFF100010u
#define WR16(a, v) (*(volatile uint16_t *)(uintptr_t)(a) = (uint16_t)(v))
static const char *const names[] = {
    "ccr_rw", "cache_off", "copy_back_mirror", "write_through_p1", "p0_policy",
    "ocbi", "ocbp", "movca", "alias_16k_and_oix", "oci_discards", "address_array",
    "data_array", "icache_stale", "icache_vs_dirty_ocache", "icache_arrays", "pref",
    "ora_ram", "movca_data", "assoc_write", "ocbwb_clean", "array_trace", "movca_pair", "ocbwb_trace",
};

static inline __attribute__((always_inline)) void set_ccr(uint32_t v) { WR(CCR_REG, v); }

/* Fresh state for a scenario: caches empty, CCR as given, a line of known words. */
static inline __attribute__((always_inline)) void fresh(uint32_t ccr) {
    set_ccr(ccr | OCI | ICI);
    for(uint32_t i = 0; i < 16; i++) {
        WR(A_P2 + 4 * i, 0x1000 + i);
        WR(A_P2 + 0x2000 + 4 * i, 0x2000 + i);
        WR(A_P2 + 0x4000 + 4 * i, 0x3000 + i);
    }
}

static inline __attribute__((always_inline)) void stub(uint32_t p2, uint32_t v) {
    WR(p2, 0xE000000Bu | (v << 16)); /* rts ; mov #v,r0 */
}

static inline __attribute__((always_inline)) uint32_t call_stub(uint32_t p1) {
    uint32_t r;
    __asm__ volatile("jsr @%1\n\tnop\n\tmov r0, %0" : "=r"(r) : "r"(p1)
                     : "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "pr", "memory");
    return r;
}

static void __attribute__((noinline)) scenarios(uint32_t *res) {
    /* Purge: write back and invalidate every operand-cache line, including the frames the
       call into this function just pushed; the scenarios' OCI would otherwise throw them away. */
    for(uint32_t a = 0x8C000000u; a < 0x8D000000u; a += 32) OCBP(a);
    uint32_t n = 0;
#define OUT(v) (res[n++] = (uint32_t)(v))
#ifndef STOP_AFTER
#define STOP_AFTER 99
#endif
    uint32_t *cyc = (uint32_t *)(((uintptr_t)cyc_store) | 0xA0000000u);
#define MARK(id) do { if((id) > STOP_AFTER) goto finished; cyc[id] = RD(PMCTR2L); OUT(0xC0DE0000u | (id)); } while(0)
    uint32_t e = OC_ENTRY(PHYS);
    WR16(PMCR2, 0x0023);
    WR16(PMCR2, 0x2023);
    WR16(PMCR2, 0xC023);

    MARK(0); /* ccr_rw */
    set_ccr(0xFFFFFFFFu); OUT(RD(CCR_REG));
    set_ccr(0); OUT(RD(CCR_REG));
    set_ccr(OCE | CB | ICE); OUT(RD(CCR_REG));

    MARK(1); /* cache_off: P1 writes reach memory at once */
    fresh(0);
    WR(A_P1, 7); OUT(RD(A_P2)); OUT(RD(OC_ARR(e)) & 3);

    MARK(2); /* copy_back_mirror */
    fresh(OCE | CB);
    OUT(RD(A_P1));
    WR(A_P1, 0x22222222u); OUT(RD(A_P2));
    OCBWB(A_P1); OUT(RD(A_P2));
    WR(A_P2, 0x33333333u); OUT(RD(A_P1)); OUT(RD(A_P2));

    MARK(3); /* write_through_p1: CB clear */
    fresh(OCE);
    WR(A_P1, 2); OUT(RD(A_P2)); OUT(RD(OC_ARR(e)) & 3);
    OUT(RD(A_P1)); WR(A_P1, 3); OUT(RD(A_P2)); OUT(RD(OC_ARR(e)) & 3);

    MARK(4); /* p0_policy: P0 follows WT, not CB */
    fresh(OCE | CB);
    WR(A_P0, 5); OUT(RD(A_P2));
    fresh(OCE | CB | WT);
    WR(A_P0, 6); OUT(RD(A_P2));

    MARK(5); /* ocbi */
    fresh(OCE | CB);
    WR(A_P1, 0x20); OCBI(A_P1); OUT(RD(A_P2)); OUT(RD(A_P1));

    MARK(6); /* ocbp */
    fresh(OCE | CB);
    WR(A_P1, 0x20); OCBP(A_P1); OUT(RD(A_P2)); OUT(RD(OC_ARR(e)) & 3);

    MARK(7); /* movca: unfilled words of the allocated line, then after write-back */
    fresh(OCE | CB);
    MOVCA(A_P1 + 8, 0x77);
    for(uint32_t i = 0; i < 8; i++) OUT(RD(A_P1 + 4 * i));
    OUT(RD(OC_ARR(e)) & 3);
    OCBWB(A_P1);
    for(uint32_t i = 0; i < 8; i++) OUT(RD(A_P2 + 4 * i));

    MARK(8); /* alias_16k_and_oix */
    fresh(OCE | CB);
    WR(A_P1, 9); OUT(RD(A_P1 + 0x4000)); OUT(RD(A_P2)); OUT(RD(A_P1));
    fresh(OCE | CB);
    WR(A_P1, 9); OUT(RD(A_P1 + 0x2000)); OUT(RD(A_P2)); /* bit 13 in the index: no alias */
    fresh(OCE | CB);
    WR(A_P1, 9); OUT(RD(A_P1 + 0x02000000)); OUT(RD(A_P2)); /* bit 25 not in the index: alias, mirror of the same RAM */
    fresh(OCE | CB | OIX);
    WR(A_P1, 9); OUT(RD(A_P1 + 0x2000)); OUT(RD(A_P2)); /* OIX: alias */
    fresh(OCE | CB | OIX);
    WR(A_P1, 9); OUT(RD(A_P1 + 0x02000000)); OUT(RD(A_P2)); /* OIX: bit 25 separates */

    MARK(9); /* oci_discards */
    fresh(OCE | CB);
    WR(A_P1, 2);
    set_ccr(OCE | CB | OCI);
    OUT(RD(A_P2)); OUT(RD(A_P1));

    MARK(10); /* address_array */
    fresh(OCE | CB);
    WR(A_P1 + 4, 9);
    OUT(RD(OC_ARR(e)));
    WR(OC_ARR(e) | 8, (PHYS & 0x1FFFFC00u) | 1); /* associative: U cleared */
    OUT(RD(OC_ARR(e)));
    OCBWB(A_P1); OUT(RD(A_P2 + 4));
    WR(A_P1 + 4, 9);
    WR(OC_ARR(e), 0); /* non-associative replace of a dirty line */
    OUT(RD(A_P2 + 4)); OUT(RD(OC_ARR(e)));
    WR(OC_ARR(e) | 8, 0x7FFFF << 10); /* associative, wrong tag: nothing */
    OUT(RD(OC_ARR(e)));

    MARK(11); /* data_array */
    fresh(OCE | CB);
    OUT(RD(A_P1));
    OUT(RD(OC_DAT(e) + 4)); OUT(RD(OC_DAT(e) + 12));
    WR(OC_DAT(e) + 8, 0xDEAD0001u);
    OUT(RD(A_P1 + 8)); OUT(RD(A_P2 + 8));
    OCBWB(A_P1); OUT(RD(A_P2 + 8));

    MARK(12); /* icache_stale */
    fresh(ICE);
    stub(STUB_P2, 1); OUT(call_stub(STUB_P1));
    stub(STUB_P2, 2); OUT(call_stub(STUB_P1));
    set_ccr(ICE | ICI); OUT(call_stub(STUB_P1));

    MARK(13); /* icache_vs_dirty_ocache */
    fresh(OCE | CB | ICE);
    stub(STUB_P2, 1); OUT(call_stub(STUB_P1));
    stub(STUB_P1, 2); OUT(call_stub(STUB_P1));
    OCBWB(STUB_P1); OUT(call_stub(STUB_P1));
    set_ccr(OCE | CB | ICE | ICI); OUT(call_stub(STUB_P1));

    MARK(14); /* icache_arrays */
    fresh(ICE);
    uint32_t ie = IC_ENTRY(STUB_P1);
    stub(STUB_P2, 1); OUT(call_stub(STUB_P1));
    OUT(RD(IC_ARR(ie))); OUT(RD(IC_DAT(ie)));
    WR(IC_ARR(ie), 0);
    stub(STUB_P2, 2); OUT(call_stub(STUB_P1));
    OUT(RD(IC_ARR(ie)));

    MARK(15); /* pref */
    fresh(OCE | CB);
    PREF(A_P1); OUT(RD(OC_ARR(e)) & 3);
    PREF(A_P1 + 0x4000); OUT(RD(OC_ARR(e)) & 3);

    MARK(16); /* ora_ram: last, since a wrong guess about the RAM area touches the bus */
    fresh(OCE | CB | ORA);
    WR(0x7C000020u, 0xCAFEF00Du); OUT(RD(0x7C000020u));
    for(uint32_t i = 0; i < 64; i++) TOUCH(A_P1 + 0x40 + 32 * i);
    OUT(RD(0x7C000020u));
    set_ccr(OCE | CB | ORA | OCI); OUT(RD(0x7C000020u));

    MARK(17); /* movca_data: which words of an allocated line are stale, which come from memory */
    fresh(OCE | CB);
    for(uint32_t i = 0; i < 8; i++) WR(OC_DAT(e) + 4 * i, 0xAA000000u + i);
    WR(OC_ARR(e), 0x3FFFu << 10); /* garbage tag, V = U = 0 */
    MOVCA(A_P1 + 8, 0x77);
    for(uint32_t i = 0; i < 8; i++) OUT(RD(A_P1 + 4 * i));
    OUT(RD(OC_ARR(e)) & 3);
    OCBWB(A_P1);
    for(uint32_t i = 0; i < 8; i++) OUT(RD(A_P2 + 4 * i));

    MARK(18); /* assoc_write: does an associative array write that clears U write the line back? */
    fresh(OCE | CB);
    WR(A_P1 + 4, 9);
    WR(OC_ARR(e) | 8, (PHYS & 0x1FFFFC00u) | 1); /* U = 0, V = 1 */
    OUT(RD(A_P2 + 4)); OUT(RD(OC_ARR(e)) & 3);
    OCBWB(A_P1); OUT(RD(A_P2 + 4));
    fresh(OCE | CB);
    WR(A_P1 + 4, 9);
    WR(OC_ARR(e) | 8, (PHYS & 0x1FFFFC00u) | 0); /* U = 0, V = 0 */
    OUT(RD(A_P2 + 4)); OUT(RD(OC_ARR(e)) & 3);
    fresh(OCE | CB);
    WR(A_P1 + 4, 9);
    WR(OC_ARR(e) | 8, (PHYS & 0x1FFFFC00u) | 3); /* U = 1, V = 1: unchanged */
    OUT(RD(A_P2 + 4)); OUT(RD(OC_ARR(e)) & 3);
    OCBWB(A_P1); OUT(RD(A_P2 + 4));

    MARK(19); /* ocbwb_clean: does OCBWB write back a line whose U bit is clear? */
    fresh(OCE | CB);
    TOUCH(A_P1);
    WR(OC_DAT(e), 0xBEEF0002u); /* data array write: U stays 0 */
    OCBWB(A_P1); OUT(RD(A_P2)); OUT(RD(OC_ARR(e)) & 3);
    WR(OC_ARR(e) | 8, (PHYS & 0x1FFFFC00u) | 3); /* now U = 1 by the array */
    OCBWB(A_P1); OUT(RD(A_P2)); OUT(RD(OC_ARR(e)) & 3);

    MARK(20); /* array_trace: V and U after each step of a clean line's life */
    fresh(OCE | CB);
    OUT(RD(OC_ARR(e)) & 3);
    OUT(RD(A_P1)); OUT(RD(OC_ARR(e)) & 3);
    WR(OC_DAT(e), 0xBEEF0003u); OUT(RD(OC_ARR(e)) & 3);
    OCBWB(A_P1); OUT(RD(OC_ARR(e)) & 3); OUT(RD(A_P2));
    WR(A_P1, 0x55); OUT(RD(OC_ARR(e)) & 3);
    OCBWB(A_P1); OUT(RD(OC_ARR(e)) & 3); OUT(RD(A_P2));

    MARK(21); /* movca_pair: which neighbour of the stored word is zeroed, for each word position */
#define MOVCA_PAIR(k) do { \
        fresh(OCE | CB); \
        for(uint32_t i = 0; i < 8; i++) WR(OC_DAT(e) + 4 * i, 0xAA000000u + i); \
        WR(OC_ARR(e), 0x3FFFu << 10); \
        MOVCA(A_P1 + 4 * (k), 0x77); \
        for(uint32_t i = 0; i < 8; i++) OUT(RD(A_P1 + 4 * i)); \
    } while(0)
    MOVCA_PAIR(0);
    MOVCA_PAIR(1);
    MOVCA_PAIR(3);
    MOVCA_PAIR(6);

    MARK(22); /* ocbwb_trace: scenario 19 step by step */
    fresh(OCE | CB);
    OUT(RD(OC_ARR(e)) & 3);
    TOUCH(A_P1); OUT(RD(OC_ARR(e)) & 3);
    WR(OC_DAT(e), 0xBEEF0002u); OUT(RD(OC_ARR(e)) & 3);
    OCBWB(A_P1); OUT(RD(OC_ARR(e)) & 3);
    OUT(RD(A_P2)); OUT(RD(OC_ARR(e)) & 3);
    OUT(RD(A_P1)); OUT(RD(OC_ARR(e)) & 3);

finished:
    cyc[63] = RD(PMCTR2L);
    set_ccr(0);
    res[n] = 0xDEADC0DEu;
}

/* Runs `scenarios` with its stack in uncached memory, after purging the
 * operand cache. The trampoline's own frame is purged too (it is the last
 * thing KOS touches). */
static void __attribute__((noinline)) run_on_p2(uint32_t *res_p2) {
    uint32_t top = ((uintptr_t)&stack_store[2048 - 8]) | 0xA0000000u;
    __asm__ volatile(
        "mov r15, r11\n\t"
        "mov %0, r15\n\t"
        "mov %2, r4\n\t"
        "jsr @%1\n\t"
        "nop\n\t"
        "mov r11, r15\n\t"
        :
        : "r"(top), "r"((uintptr_t)scenarios | 0xA0000000u), "r"(res_p2)
        : "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r11", "pr", "macl", "mach", "memory");
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    uint32_t *res_p2 = (uint32_t *)(((uintptr_t)res_store) | 0xA0000000u);
    for(int i = 0; i < RES_MAX; i++) res_p2[i] = 0;

    int old = irq_disable();
    uint32_t saved_ccr = RD(CCR_REG);
    run_on_p2(res_p2);
    set_ccr(saved_ccr | OCI | ICI);
    irq_restore(old);

    /* Print "CS <id> <name> v v v ..." per scenario. */
    uint32_t i = 0;
    while(i < RES_MAX && res_p2[i] != 0xDEADC0DEu) {
        uint32_t w = res_p2[i];
        if((w & 0xFFFF0000u) == 0xC0DE0000u) {
            uint32_t id = w & 0xFFFF;
            printf("\nCS %2u %s:", (unsigned)id, id < sizeof(names) / sizeof(names[0]) ? names[id] : "?");
            i++;
            continue;
        }
        printf(" %08x", (unsigned)w);
        i++;
    }
    printf("\nCS end\n");
    /* Cycles from each scenario's marker to the next one's (the last: to the end). */
    uint32_t *cyc = (uint32_t *)(((uintptr_t)cyc_store) | 0xA0000000u);
    uint32_t ids = sizeof(names) / sizeof(names[0]);
    for(uint32_t id = 0; id < ids; id++)
        printf("CT %2u %s: %u\n", (unsigned)id, names[id], (unsigned)((id + 1 < ids ? cyc[id + 1] : cyc[63]) - cyc[id]));
    printf("CT all: %u\n", (unsigned)(cyc[63] - cyc[0]));
    return 0;
}
