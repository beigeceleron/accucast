/* maple_time: how long the Maple DMA takes. KOS's Maple driver is left out; the probe
 * writes the registers itself (as KOS does: 2 Mbps, software trigger) and times each
 * transfer from the SB_MDST write with the CPU's cycle counter (PMCR1 elapsed time,
 * CPU clock), polling until MDST reads 0.
 *  C <case> <description>
 *  T <case> <rep> st=<n> w0=<n> wl=<n> end=<n> ist=<n> r=<first reply word> <last>
 *    cycles from the start to: MDST reading 0 (end), ISTNRM bit 12 (ist), the first
 *    entry's reply word 0 changing (w0) and its last expected word changing (wl);
 *    st: cycles the start write itself took. -1: never seen within the wait. msys: SB_MSYS
 *    read back after the write.
 *  V <case> <rep> <entry> <the entry's first 10 reply words>
 *  W <case> <n...>  (first rep, replies over one word) when each reply word was first seen
 * SB_MSYS is written with DMA disabled (SB_MDEN 0): enabled, it ignores writes.
 *  T done
 *  E <case> <entry> <port><unit> <cmd> <n> <word 0> <word 1>  (VMU_CASES, TWO_CASES builds)
 * The HIL console has one controller, in port A, and no VMU. VMU_CASES (maple_time_vmu.elf):
 * a VMU in A1. TWO_CASES (maple_time_two.elf): that, and a second controller in port B.
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

KOS_INIT_FLAGS(INIT_DEFAULT & ~INIT_MAPLE_ALL);

#if defined(VMU_CASES) || defined(TWO_CASES)
/* The lines go to RAM (long dcload output stalls), fetched afterwards with dc-tool-ip -d
 * from the address the D line names (hil/tools/spg_fetch.sh). */
#include <stdarg.h>
static char out_mem[256 * 1024];
static int out_len;
static void outf(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(out_mem + out_len, sizeof out_mem - out_len, fmt, ap);
    va_end(ap);
    if(n > 0) out_len += n < (int)(sizeof out_mem - out_len) ? n : (int)(sizeof out_mem - out_len) - 1;
}
#define OUT outf
#else
#define OUT printf
#endif

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define MB 0xA05F6C00u
#define MDSTAR (MB + 0x04)
#define MDTSEL (MB + 0x10)
#define MDEN (MB + 0x14)
#define MDST (MB + 0x18)
#define MSYS (MB + 0x80)
#define MDAPRO (MB + 0x8C)
#define ISTNRM 0xA05F6900u
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)

static uint32_t table_mem[1024 + 8] __attribute__((aligned(32)));
static uint32_t reply_mem[4][256 + 8] __attribute__((aligned(32)));

struct ent { int port, unit, cmd, n, explen; uint32_t w0; int set1; uint32_t w1; };
struct cs { const char *what; uint32_t msys; int nent; struct ent e[4]; };

#define T(t) ((uint32_t)(t) << 16)
#ifdef VMU_CASES
#include "cases_vmu.h"
#elif defined(TWO_CASES)
#include "cases_two.h"
#else
static const struct cs cases[] = {
    {"A GETCOND", T(50000), 1, {{0, 0, 9, 1, 4, 0x01000000}}},
    {"B GETCOND (empty) timeout 1000", T(1000), 1, {{1, 0, 9, 1, 1, 0x01000000}}},
    {"A DEVINFO", T(50000), 1, {{0, 0, 1, 0, 29, 0}}},
    {"B GETCOND (empty) timeout 1000", T(1000), 1, {{1, 0, 9, 1, 1, 0x01000000}}},
    {"A DEVINFO timeout 1000", T(1000), 1, {{0, 0, 1, 0, 29, 0}}},
    {"A GETCOND then B GETCOND timeout 1000", T(1000), 2, {{0, 0, 9, 1, 4, 0x01000000}, {1, 0, 9, 1, 1, 0x01000000}}},
    {"B GETCOND (empty) then A GETCOND timeout 4000", T(4000), 2, {{1, 0, 9, 1, 1, 0x01000000}, {0, 0, 9, 1, 4, 0x01000000}}},
};
#endif
#define NCASE (int)(sizeof cases / sizeof *cases)
#if defined(VMU_CASES) || defined(TWO_CASES)
#define REPS 3
#else
#define REPS 2
#endif
#define WAIT (200u * 1000 * 20) /* 20 ms */

static uint32_t p2(void *p) { return ((uint32_t)p & 0x1FFFFFFF) | 0xA0000000; }

int main(void) {
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    R32(MDAPRO) = 0x6155407F;
    R32(MDTSEL) = 0;
    R32(MDEN) = 1;
    thd_sleep(100);
    volatile uint32_t *tab = (volatile uint32_t *)p2(table_mem);
    for(int c = 0; c < NCASE; c++) {
        const struct cs *x = &cases[c];
        OUT("C %d %s\n", c, x->what);
        for(int i = 0; i < x->nent; i++) {
            const struct ent *e = &x->e[i];
            OUT("E %d %d %c%d %d %d %08lx %08lx\n", c, i, 'A' + e->port, e->unit, e->cmd, e->n,
                   (unsigned long)e->w0, (unsigned long)(e->set1 ? e->w1 : 0x11111111u));
        }
        for(int rep = 0; rep < REPS; rep++) {
            R32(MDEN) = 0;
            R32(MSYS) = x->msys;
            R32(MDEN) = 1;
            uint32_t msys_rd = R32(MSYS);
            int k = 0;
            for(int i = 0; i < x->nent; i++) {
                const struct ent *e = &x->e[i];
                volatile uint32_t *rb = (volatile uint32_t *)p2(reply_mem[i]);
                for(int j = 0; j < 256; j++) rb[j] = 0xDEADBEEF;
                tab[k++] = (i == x->nent - 1 ? 0x80000000u : 0) | e->port << 16 | (e->n & 0xFF);
                tab[k++] = p2(reply_mem[i]) & 0x1FFFFFFF;
                uint32_t to = e->port << 6 | (e->unit ? 1u << (e->unit - 1) : 0x20);
                tab[k++] = e->cmd | to << 8 | (uint32_t)(e->port << 6) << 16 | (uint32_t)e->n << 24;
                for(int j = 0; j < e->n; j++) tab[k++] = j == 0 ? e->w0 : j == 1 && e->set1 ? e->w1 : 0x11111111u * j;
            }
            R32(MDSTAR) = p2(table_mem) & 0x1FFFFFFF;
            R32(ISTNRM) = 1u << 12;
            volatile uint32_t *r0 = (volatile uint32_t *)p2(reply_mem[0]);
            int last = x->e[0].explen; /* header + data words */
            int32_t w0 = -1, wl = -1, end = -1, ist = -1;
            static int32_t wt[256];
            int nx = 0;
            uint32_t t0 = PMCTR1L;
            R32(MDST) = 1;
            uint32_t st = PMCTR1L - t0;
            for(;;) {
                uint32_t t = PMCTR1L - t0;
                if(w0 < 0 && r0[0] != 0xDEADBEEF) w0 = t;
                while(nx < last && r0[nx] != 0xDEADBEEF) wt[nx++] = t;
                if(wl < 0 && r0[last - 1] != 0xDEADBEEF) wl = t;
                if(end < 0 && !(R32(MDST) & 1)) end = t;
                if(ist < 0 && (R32(ISTNRM) & (1u << 12))) ist = t;
                if((end >= 0 && ist >= 0 && t > (uint32_t)end + 2000) || t > WAIT) break;
            }
            OUT("T %d %d st=%lu w0=%ld wl=%ld end=%ld ist=%ld r=%08lx %08lx msys=%08lx\n", c, rep,
                   (unsigned long)st, (long)w0, (long)wl, (long)end, (long)ist,
                   (unsigned long)r0[0], (unsigned long)r0[last - 1], (unsigned long)msys_rd);
            for(int i = 0; i < x->nent; i++) {
                volatile uint32_t *rb = (volatile uint32_t *)p2(reply_mem[i]);
                OUT("V %d %d %d", c, rep, i);
                for(int j = 0; j < 10; j++) OUT(" %08lx", (unsigned long)rb[j]);
                OUT("\n");
            }
            if(rep == 0 && last > 1) {
                OUT("W %d", c);
                for(int i = 0; i < nx; i++) OUT(" %ld", (long)wt[i]);
                OUT("\n");
            }
            R32(ISTNRM) = 1u << 12;
            thd_sleep(2);
        }
    }
#if defined(VMU_CASES) || defined(TWO_CASES)
    /* Write the text back from the operand cache: dcload's fetch reads RAM. */
    dcache_wback_range((uintptr_t)out_mem, sizeof out_mem);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)out_mem & 0x1FFFFFFF) | 0x80000000), out_len);
    printf("T done\n");
    fflush(stdout);
    return 0;
#else
    printf("T done\n");
    fflush(stdout);
    thd_sleep(500);
    arch_reboot();
    return 0;
#endif
}
