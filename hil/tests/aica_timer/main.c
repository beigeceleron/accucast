/* aica_timer: where the AICA timers' prescalers start counting. The sound CPU is held;
 * the SH-4 watches the sample clock through ISTEXT bit 1 (MCIEB bit 10) and the timers
 * through MCIEB bits 6-8 or MCIPD, cycles from the performance counter.
 *
 *  A <ctl> <rep> <k> <ovf> <wr>
 *     after k sample edges counted from an arbitrary one, at an edge E (ISTEXT seen up):
 *     MCIRE all, MCIEB = timer A, TIMA = ctl<<8 | 0xFF. ovf: cycles from seeing E to
 *     seeing timer A's overflow; wr: cycles from seeing E to the TIMA write's issue.
 *  B <ctl> <rep> <a> <b> <c>
 *     TIMA at an edge E, TIMB one edge on, TIMC one more, all ctl<<8 | 0xFF; cycles from
 *     seeing E to MCIPD bits 6, 7, 8 seen set (polled from after the TIMC write, so a
 *     timer that overflowed before shows that time).
 *  R <rep> <first> <ovf>
 *     at E: TIMA = 2<<8 | first; at the next edge: TIMA = 2<<8 | 0xFF; ovf from E.
 *  N <rep> <count> <ovf>   TACTL 2, TIMA = count at E; ovf from E.
 *  G <j> <ta> <tb> <tb2>
 *     absolute cycles: timer A (ctl 3, 0xFF) seen to overflow at ta; j edges on, TIMB =
 *     0x00FF (ctl 0), seen to overflow at tb; at once TIMB = 3<<8 | 0xFF, seen at tb2.
 *  H <what> <j> <t1> <t2>
 *     timer A (ctl 5, 0xFF) seen to overflow at t1; j edges on, <what> (1: ARMRST
 *     released and held again; 2: 0x2800 written 0); TIMA = 5<<8 | 0xFF, seen at t2.
 *  E <i> <cycle>   64 consecutive sample edges, absolute: the sample period.
 * Ends by rebooting the console.
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define FFST R32(0xA05F688Cu)
#define ISTEXT R32(0xA05F6904u)
#define CYC R32(0xFF100008u)

static char out_buf[65536];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))

static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static void w(uint32_t off, uint32_t v) { R32(REG(off)) = v; }

#define LIMIT (1u << 25) /* ~0.17 s */

/* Waits for ISTEXT bit 1; the cycle it was seen at. */
static uint32_t up(void) {
    uint32_t c0 = CYC, c;
    while(!(ISTEXT & 2))
        if((c = CYC) - c0 > LIMIT) return 0;
    return CYC;
}
/* Clears the sample bit and waits for the next edge. */
static uint32_t edge(void) {
    w(0x28BC, 0x400);
    drain();
    /* ISTEXT shows the line 71 cycles late: wait for it to fall first. */
    uint32_t c0 = CYC;
    while((ISTEXT & 2) && CYC - c0 < LIMIT) {}
    return up();
}
/* An edge to start from: everything cleared, MCIEB = sample. */
static uint32_t sync_edge(void) {
    w(0x28B4, 0); drain();
    w(0x28BC, 0x7FF); drain();
    w(0x28B4, 0x400); drain();
    edge();
    return edge();
}

static void timer_a(void) {
    static const int ctls[] = {0, 1, 2, 3, 5};
    for(unsigned ci = 0; ci < sizeof ctls / sizeof *ctls; ci++) {
        int ctl = ctls[ci];
        for(int rep = 0; rep < 3; rep++)
            for(int k = 0; k < (1 << ctl) + 2 && k < 12; k++) {
                int old = irq_disable();
                uint32_t e = sync_edge();
                for(int j = 0; j < k; j++) e = edge();
                w(0x28B4, 0);
                w(0x28BC, 0x7FF);
                w(0x28B4, 0x40);
                uint32_t wc = CYC;
                w(0x2890, ctl << 8 | 0xFF);
                drain();
                uint32_t o = up();
                irq_restore(old);
                printf("A %d %d %d %lu %lu\n", ctl, rep, k, (unsigned long)(o - e), (unsigned long)(wc - e));
            }
    }
}

static void three(void) {
    static const int ctls[] = {2, 3};
    for(unsigned ci = 0; ci < 2; ci++)
        for(int rep = 0; rep < 4; rep++) {
            int ctl = ctls[ci];
            int old = irq_disable();
            uint32_t e = sync_edge();
            w(0x28BC, 0x1C0);
            w(0x2890, ctl << 8 | 0xFF);
            edge();
            w(0x2894, ctl << 8 | 0xFF);
            edge();
            w(0x2898, ctl << 8 | 0xFF);
            drain();
            uint32_t t[3] = {0, 0, 0};
            uint32_t c0 = CYC;
            while((!t[0] || !t[1] || !t[2]) && CYC - c0 < LIMIT) {
                uint32_t p = R32(REG(0x28B8));
                uint32_t c = CYC;
                for(int i = 0; i < 3; i++)
                    if(!t[i] && (p >> (6 + i) & 1)) t[i] = c;
            }
            irq_restore(old);
            printf("B %d %d %lu %lu %lu\n", ctl, rep, (unsigned long)(t[0] - e),
                   (unsigned long)(t[1] - e), (unsigned long)(t[2] - e));
        }
}

static void rewrite(void) {
    static const int firsts[] = {0x00, 0xFF, 0x80};
    for(int fi = 0; fi < 3; fi++)
        for(int rep = 0; rep < 3; rep++) {
            int old = irq_disable();
            uint32_t e = sync_edge();
            w(0x2890, 2 << 8 | firsts[fi]);
            edge();
            w(0x28B4, 0);
            w(0x28BC, 0x7FF);
            w(0x28B4, 0x40);
            w(0x2890, 2 << 8 | 0xFF);
            drain();
            uint32_t o = up();
            irq_restore(old);
            printf("R %d %d %lu\n", rep, firsts[fi], (unsigned long)(o - e));
        }
}

static void counts(void) {
    static const int cs[] = {0xFF, 0xFE, 0xFD, 0xFC, 0xF0};
    for(int ci = 0; ci < 5; ci++)
        for(int rep = 0; rep < 2; rep++) {
            int old = irq_disable();
            uint32_t e = sync_edge();
            w(0x28B4, 0);
            w(0x28BC, 0x7FF);
            w(0x28B4, 0x40);
            w(0x2890, 2 << 8 | cs[ci]);
            drain();
            uint32_t o = up();
            irq_restore(old);
            printf("N %d %d %lu\n", rep, cs[ci], (unsigned long)(o - e));
        }
}

/* Waits for timer bit (MCIEB = bit) with everything else cleared; the cycle seen. */
static uint32_t timer_wait(uint32_t bit) {
    w(0x28B4, bit);
    drain();
    return up();
}
static void arm_timer(uint32_t off, uint32_t v, uint32_t bit) {
    w(0x28B4, 0);
    w(0x28BC, 0x7FF);
    w(off, v);
    drain();
    (void)bit;
}

static void global(void) {
    for(int rep = 0; rep < 2; rep++)
        for(int j = 0; j < 10; j++) {
            int old = irq_disable();
            sync_edge();
            arm_timer(0x2890, 3 << 8 | 0xFF, 0x40);
            uint32_t ta = timer_wait(0x40);
            w(0x28B4, 0); drain();
            w(0x28BC, 0x7FF); drain();
            w(0x28B4, 0x400); drain();
            for(int i = 0; i < j; i++) edge();
            arm_timer(0x2894, 0x00FF, 0x80);
            uint32_t tb = timer_wait(0x80);
            w(0x2894, 3 << 8 | 0xFF);
            w(0x28B4, 0);
            w(0x28BC, 0x7FF);
            drain();
            uint32_t tb2 = timer_wait(0x80);
            irq_restore(old);
            printf("G %d %lu %lu %lu\n", j, (unsigned long)ta, (unsigned long)tb, (unsigned long)tb2);
        }
}

static void resets(uint32_t rst) {
    for(int what = 1; what <= 2; what++)
        for(int j = 0; j < 6; j++) {
            int old = irq_disable();
            sync_edge();
            arm_timer(0x2890, 5 << 8 | 0xFF, 0x40);
            uint32_t t1 = timer_wait(0x40);
            w(0x28B4, 0); drain();
            w(0x28BC, 0x7FF); drain();
            w(0x28B4, 0x400); drain();
            for(int i = 0; i < 3 * j + 1; i++) edge();
            if(what == 1) {
                w(0x2C00, rst); drain();
                w(0x2C00, rst | 1); drain();
            } else {
                w(0x2800, 0); drain();
            }
            arm_timer(0x2890, 5 << 8 | 0xFF, 0x40);
            uint32_t t2 = timer_wait(0x40);
            irq_restore(old);
            printf("H %d %d %lu %lu\n", what, 3 * j + 1, (unsigned long)t1, (unsigned long)t2);
        }
}

static void period(void) {
    static uint32_t t[64];
    int old = irq_disable();
    sync_edge();
    for(int i = 0; i < 64; i++) t[i] = edge();
    irq_restore(old);
    for(int i = 0; i < 64; i++) printf("E %d %lu\n", i, (unsigned long)t[i]);
}

int main(void) {
    spu_disable();
    drain();
    uint32_t rst = R32(REG(0x2C00)) & ~1u;
    drain();
    w(0x2C00, rst | 1); drain();
    w(0x289C, 0); drain();
    period();
    timer_a();
    three();
    rewrite();
    counts();
    global();
    resets(rst);
    period();
    w(0x28B4, 0); drain();
    w(0x28BC, 0x7FF); drain();
    printf("T done\n");
    fwrite(out_buf, 1, out_len, stdout);
    fflush(stdout);
    thd_sleep(500);
    arch_reboot();
    return 0;
}
