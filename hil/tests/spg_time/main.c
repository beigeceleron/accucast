/* spg_time: the sync pulse generator, timed. For each video mode (KOS's register values,
 * written directly so the cable does not matter) it polls SPG_STATUS (and in some
 * captures ISTNRM's VBlank In/Out and HBlank bits, clearing each it sees) against the CPU's
 * cycle counter (PMCR1 elapsed time, CPU clock) with interrupts off, keeping every change.
 * The records stay in RAM (long text output over dcload stalls): the probe prints where,
 * returns to dcload, and `dc-tool-ip -d` fetches them (hil/tools/spg_fetch.sh).
 *  M <mode> <name> control=<> load=<> vblank_int=<> vblank=<> hblank=<> fb_r_ctrl=<> width=<>
 *  D <address> <bytes>
 *  T done
 * The block: per capture a header of 8 words (0x53504743 'SPGC', mode, capture letter,
 * records, cycles, hblank_int, width, 0) then its records, 2 words each: the cycle since
 * the capture began, and SPG_STATUS bits 13:0 | ISTNRM bits 5:3 << 16.
 * Captures: a (HBlank on line 100 only, interrupts polled) for 1.1 frames; b, c, d (HBlank
 * every line at positions 0x31D, 0 and 0x200, interrupts polled) for 14 lines; e
 * (SPG_STATUS alone) for 40 lines from 3 lines before the end of a field; f the same with
 * SPG_WIDTH's hswidth 0x1F and vswidth 6.
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define PV(o) (0xA05F8000u + (o))
#define HBLANK_INT PV(0xC8)
#define VBLANK_INT PV(0xCC)
#define CONTROL PV(0xD0)
#define HBLANK PV(0xD4)
#define LOAD PV(0xD8)
#define VBLANK PV(0xDC)
#define FB_R_CTRL PV(0x44)
#define STATUS PV(0x10C)
#define WIDTH PV(0xE0)
#define ISTNRM 0xA05F6900u
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)

static char out_buf[65536];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
static void out_flush(void) {
    for(int i = 0; i < out_len; i += 1024) {
        int n = out_len - i < 1024 ? out_len - i : 1024;
        fwrite(out_buf + i, 1, n, stdout);
        fflush(stdout);
        thd_sleep(2);
    }
    out_len = 0;
}

struct mode { const char *name; uint32_t control, load, vblank_int, vblank, hblank; int vga; uint32_t frame; };
static const struct mode modes[] = {
    {"VGA", 0x100, 524 << 16 | 857, 21 << 16 | 260 << 1, 36 << 16 | 516, 126 << 16 | 837, 1, 3340000},
    {"NTSC_IL", 0x150, 524 << 16 | 857, 21 << 16 | 260, 36 << 16 | 516, 126 << 16 | 837, 0, 6660000},
    {"NTSC_240p", 0x100, 262 << 16 | 857, 21 << 16 | 260, 24 << 16 | 263, 141 << 16 | 843, 0, 3340000},
    {"PAL_IL", 0x190, 624 << 16 | 863, 21 << 16 | 260, 44 << 16 | 620, 141 << 16 | 843, 0, 7990000},
};

static struct rec { uint32_t t; uint16_t st; uint8_t ist; } recs[6000];
static uint32_t store_mem[160 * 1024] __attribute__((aligned(32)));
static int stored;

static int capture(uint32_t cycles) {
    int n = 0;
    uint32_t prev = ~0u;
    R32(ISTNRM) = 0x38;
    uint32_t t0 = PMCTR1L;
    for(;;) {
        uint32_t t = PMCTR1L - t0;
        if(t > cycles) break;
        uint32_t st = R32(STATUS) & 0x3FFF;
        uint32_t ist = R32(ISTNRM) & 0x38;
        if(ist) R32(ISTNRM) = ist;
        if((st != prev || ist) && n < 6000) {
            recs[n].t = t; recs[n].st = st; recs[n].ist = ist >> 3;
            n++;
            prev = st;
        }
    }
    return n;
}

/* SPG_STATUS alone, as fast as it can be read. */
static int capture_status(uint32_t cycles) {
    int n = 0;
    uint32_t prev = ~0u;
    uint32_t t0 = PMCTR1L;
    for(;;) {
        uint32_t t = PMCTR1L - t0;
        uint32_t st = R32(STATUS) & 0x3FFF;
        if(st != prev) {
            if(n < 6000) { recs[n].t = t; recs[n].st = st; recs[n].ist = 0; n++; }
            prev = st;
        }
        if(t > cycles) break;
    }
    return n;
}

static void keep(int mode, char cap, int n, uint32_t cycles, uint32_t hb, uint32_t width) {
    volatile uint32_t *p = (volatile uint32_t *)(((uintptr_t)store_mem & 0x1FFFFFFF) | 0xA0000000);
    if(stored + 8 + 2 * n > (int)(sizeof store_mem / 4)) n = (sizeof store_mem / 4 - stored - 8) / 2;
    if(n < 0) return;
    uint32_t h[8] = {0x53504743, mode, (uint32_t)cap, n, cycles, hb, width, 0};
    for(int i = 0; i < 8; i++) p[stored++] = h[i];
    for(int i = 0; i < n; i++) {
        p[stored++] = recs[i].t;
        p[stored++] = recs[i].st | (uint32_t)recs[i].ist << 16;
    }
}

int main(void) {
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    thd_sleep(200);
    for(int m = 0; m < (int)(sizeof modes / sizeof *modes); m++) {
        const struct mode *x = &modes[m];
        R32(CONTROL) = x->control;
        R32(LOAD) = x->load;
        R32(VBLANK_INT) = x->vblank_int;
        R32(VBLANK) = x->vblank;
        R32(HBLANK) = x->hblank;
        R32(FB_R_CTRL) = x->vga ? R32(FB_R_CTRL) | 1u << 23 : R32(FB_R_CTRL) & ~(1u << 23);
        thd_sleep(100);
        printf("M %d %s control=%08lx load=%08lx vblank_int=%08lx vblank=%08lx hblank=%08lx fb_r_ctrl=%08lx width=%08lx\n", m, x->name,
               (unsigned long)R32(CONTROL), (unsigned long)R32(LOAD), (unsigned long)R32(VBLANK_INT),
               (unsigned long)R32(VBLANK), (unsigned long)R32(HBLANK), (unsigned long)R32(FB_R_CTRL), (unsigned long)R32(WIDTH));
        out_flush();
        uint32_t width0 = R32(WIDTH);
        /* e: SPG_STATUS alone for 40 lines, from just before line 0 (the sync lines);
         * f: the same with hswidth 0x1F and vswidth 6. */
        for(int c = 0; c < 2; c++) {
            if(c == 1) R32(WIDTH) = (width0 & ~0xF7Fu) | 6u << 8 | 0x1F;
            uint32_t line = x->frame / ((x->load >> 16) + 1);
            while(1) { uint32_t sl = R32(STATUS) & 0x3FF; if(sl == (x->load >> 16) - 3) break; }
            int old = irq_disable();
            int n = capture_status(40 * line);
            irq_restore(old);
            keep(m, 'e' + c, n, 40 * line, R32(HBLANK_INT), R32(WIDTH));
        }
        R32(WIDTH) = width0;
        static const uint32_t hb[4] = {0x031D0064, 0x031D2000, 0x00002000, 0x02002000};
        for(int c = 0; c < 4; c++) {
            R32(HBLANK_INT) = hb[c];
            uint32_t len = c == 0 ? x->frame + x->frame / 10 : 14 * (x->frame / ((x->load >> 16) + 1));
            int old = irq_disable();
            int n = capture(len);
            irq_restore(old);
            keep(m, 'a' + c, n, len, hb[c], R32(WIDTH));
        }
    }
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)store_mem & 0x1FFFFFFF) | 0x80000000), stored * 4);
    printf("T done\n");
    out_flush();
    return 0;
}
