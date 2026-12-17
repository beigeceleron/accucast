/* mmu_user: TLB protection in user mode, for the emulator's timing. Code is run in user
 * mode from a page users may use (kern.S _user_call) until its first exception, which a
 * vector table of our own takes straight back to privileged mode. Each case's cycles
 * (performance counter 1, interrupts masked, three runs; the first with the code cold):
 *   U <what> c=<run 1>,<run 2>,<run 3> code=<EXPEVT> tea=<TEA>
 * trapa: TRAPA at once (the round trip with nothing refused).
 * load_ok / store_ok then trapa: a load or store users may make.
 * fetch_kernel: the user code's address is in a page for privileged mode only (fetch
 *   protection violation); fetch_kernel_itlb: the same with the ITLB emptied first (the
 *   UTLB has the page).
 * load_kernel / store_kernel: a load or store to a privileged page; store_ro: a store to
 *   a page users may only read; store_clean: a store to a page whose dirty bit is clear.
 * fetch_p1: a user jump to an address in P1 (address error), to compare.
 * trapa user_noat / priv_noat: TRAPA right after the RTE with the MMU off, in user mode
 *   (from U0) and privileged mode (from P1). priv_at: privileged mode, from the user page
 *   with the MMU on; load_kernel priv_at: a load privileged mode may make there; store_ro
 *   priv: a store to the read-only page in privileged mode (a protection violation too:
 *   PR 2 is read-only for both modes).
 */
#include <kos.h>
#include <arch/mmu.h>
#include <arch/cache.h>
#include <stdio.h>
#include <string.h>

#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
#define MMUCR (*(volatile uint32_t *)0xFF000010)

static char logbuf[8 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 300) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

typedef void (*kern_t)(uint32_t a, uint32_t n, uint32_t s);
void k_ocbwb(uint32_t, uint32_t, uint32_t);
void user_call(uint32_t, uint32_t, uint32_t);
extern char vbr_user[];
volatile uint32_t rte_mask = 0x8FFFFFFF, priv_sr, priv_pc, last_code, last_tea, exc_count, miss_count, irq_count;

static uint32_t __attribute__((noinline)) timed(kern_t k, uint32_t a, uint32_t n, uint32_t s) {
    uint32_t t0 = PMCTR1L;
    k(a, n, s);
    uint32_t t1 = PMCTR1L;
    return t1 - t0;
}

/* Physical pages (P1 addresses) and where they are mapped. */
#define UCODE 0x8CB30000u   /* user code: v 00700000, users may read, write and run it */
#define KPAGE 0x8CB31000u   /* v 00701000, privileged mode only */
#define RO 0x8CB32000u      /* v 00702000, users may read it */
#define CLEAN 0x8CB33000u   /* v 00703000, read/write for all, dirty bit clear */
#define V_UCODE 0x00700000u
#define V_KPAGE 0x00701000u
#define V_RO 0x00702000u
#define V_CLEAN 0x00703000u

enum { TRAPA = 0xC300, LDR4 = 0x6042, STR4 = 0x2402, NOP = 0x0009, JMPR4 = 0x442B };

/* One user code fragment at UCODE + off: the instructions, then TRAPA. */
static uint32_t frag(uint32_t off, const uint16_t *w, int n) {
    volatile uint16_t *p = (volatile uint16_t *)(UCODE + off);
    for(int i = 0; i < n; i++) p[i] = w[i];
    p[n] = TRAPA;
    p[n + 1] = NOP;
    return V_UCODE + off;
}

static void itlb_clear(void) {
    /* (KOS's mmu_reset_itlb only empties entry 0.) */
    for(int e = 0; e < 4; e++) *(volatile uint32_t *)(0xF2000000 | e << 8) = 0;
}

static void one(const char *what, uint32_t entry, uint32_t r4, int empty_itlb) {
    uint32_t c[3];
    for(int r = 0; r < 3; r++) {
        if(empty_itlb) itlb_clear();
        c[r] = timed((kern_t)user_call, (uint32_t)vbr_user, entry, r4);
    }
    LOG("U %s c=%lu,%lu,%lu code=%03lx tea=%08lx\n", what, (unsigned long)c[0], (unsigned long)c[1],
        (unsigned long)c[2], (unsigned long)last_code, (unsigned long)last_tea);
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    memset((void *)UCODE, 0, 0x4000);
    static const uint16_t none[] = {NOP}, ld[] = {LDR4}, st[] = {STR4}, jmp[] = {JMPR4, NOP};
    uint32_t e_trapa = frag(0x000, none, 0);
    uint32_t e_ld = frag(0x040, ld, 1);
    uint32_t e_st = frag(0x080, st, 1);
    uint32_t e_jmp = frag(0x0C0, jmp, 2);
    k_ocbwb(UCODE, 0x4000 / 32, 32);
    arch_icache_inval_range(0x8C000000, 8192);

    /* TRAPA right after the RTE, translation off: from U0 (no MMU: the physical address)
     * in user mode, and from P1 in privileged mode. */
    printf("T at no_mmu\n");
    one("trapa user_noat", UCODE & 0x1FFFFFFF, 0, 0);
    rte_mask = 0xCFFFFFFF;
    one("trapa priv_noat", UCODE, 0, 0);
    rte_mask = 0x8FFFFFFF;

    mmu_init_basic();
    mmu_page_map_static(V_UCODE, UCODE & 0x1FFFFFFF, PAGE_SIZE_4K, MMU_ALL_RDWR, true);
    mmu_page_map_static(V_KPAGE, KPAGE & 0x1FFFFFFF, PAGE_SIZE_4K, MMU_KERNEL_RDWR, true);
    mmu_page_map_static(V_RO, RO & 0x1FFFFFFF, PAGE_SIZE_4K, MMU_ALL_RDONLY, true);
    /* The clean page: a static entry through the UTLB arrays, D clear (URB keeps it). */
    uint32_t cr = MMUCR, head = 0x3F - 8;
    *(volatile uint32_t *)(0xF6000000 | head << 8) = V_CLEAN | 0x100;
    *(volatile uint32_t *)(0xF7000000 | head << 8) = (CLEAN & 0x1FFFFFFF) | 0x100 | 0x60 | 0x10 | 0x08;
    MMUCR = (cr & ~(0x3F << 18) & ~(0x3F << 10)) | (head << 18) | 1;
    LOG("S mapped mmucr=%08lx was=%08lx\n", (unsigned long)MMUCR, (unsigned long)cr);

    printf("T at user\n");
    one("trapa", e_trapa, 0, 0);
    one("load_ok", e_ld, V_RO, 0);
    one("store_ok", e_st, V_UCODE + 0x800, 0);
    one("load_kernel", e_ld, V_KPAGE, 0);
    one("store_kernel", e_st, V_KPAGE, 0);
    one("store_ro", e_st, V_RO, 0);
    one("store_clean", e_st, V_CLEAN, 0);
    one("fetch_kernel", V_KPAGE, 0, 0);
    one("fetch_kernel_itlb", V_KPAGE, 0, 1);
    one("trapa_itlb", e_trapa, 0, 1);
    one("fetch_p1", e_jmp, 0x8C010000, 0);
    rte_mask = 0xCFFFFFFF;
    one("trapa priv_at", e_trapa, 0, 0);
    one("trapa priv_at_itlb", e_trapa, 0, 1);
    one("load_kernel priv_at", e_ld, V_KPAGE, 0);
    one("store_ro priv", e_st, V_RO, 0);
    rte_mask = 0x8FFFFFFF;
    LOG("S counts exc=%lu miss=%lu irq=%lu mmucr=%08lx\n", (unsigned long)exc_count, (unsigned long)miss_count,
        (unsigned long)irq_count, (unsigned long)MMUCR);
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
