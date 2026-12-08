/* slot_mixs: when within a sample a slot's output reaches MIXS, and how CA and EG start
 * after a key on. Slot s plays a looped 16-bit PCM constant 0x4000 (SA 0x20000, LSA 0,
 * LEA 0xFFF, OCT 0, FNS 0, AR 31, D1R D2R 0, DL 0, RR 31, KRS 0xF, TL 0, IMXL 15 to MIXS0,
 * DISDL 0, Q 4, FLV 0x1FF8, LFO off). The sound CPU keys it on just after a sample edge
 * and reads one register every 36 clocks (arm.S); MVOL is 0.
 *  R <slot> <reg> <i> <value>   the i-th read (the first and each that differs from the one
 *                               before), reg: 4504 MIXS0 high, 4500 MIXS0 low, 2814 CA,
 *                               2810 EG/LP/SGC
 *  N <slot> <reg> <rep> <changes>
 * Ends by rebooting the console.
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)

static char out_buf[65536];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
static void out_flush(void) {
    for(int i = 0; i < out_len; i += 2048) {
        int n = out_len - i < 2048 ? out_len - i : 2048;
        fwrite(out_buf + i, 1, n, stdout);
        fflush(stdout);
    }
    out_len = 0;
}

__asm__(".section .rodata\n.balign 4\n.global _arm_bin\n_arm_bin:\n.incbin \"arm.bin\"\n"
        ".global _arm_bin_end\n_arm_bin_end:\n.text\n");
extern const uint32_t arm_bin[], arm_bin_end[];

static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }
static void w(uint32_t off, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(REG(off)) = v; }
static uint32_t rram(uint32_t a) { drain(); nwr = 0; return R32(ARAM(a)); }

static void all_off(void) {
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
}

static void setup(int s) {
    uint32_t b = 0x80 * s;
    w(b + 0x00, 0x0202);         /* LPCTL, PCMS 0, SA[22:16] 2 */
    w(b + 0x04, 0x0000);
    w(b + 0x08, 0x0000);         /* LSA */
    w(b + 0x0C, 0x0FFF);         /* LEA */
    w(b + 0x10, 0x001F);         /* D2R 0, D1R 0, AR 31 */
    w(b + 0x14, 0x0F1F);         /* KRS 0xF, DL 0, RR 31 */
    w(b + 0x18, 0x0000);         /* OCT 0, FNS 0 */
    w(b + 0x1C, 0x0000);         /* LFO off */
    w(b + 0x20, 0x00F0);         /* IMXL 15, ISEL 0 */
    w(b + 0x24, 0x0000);         /* DISDL 0 */
    w(b + 0x28, 0x0004);         /* TL 0, Q 4 */
    for(int i = 0; i < 5; i++) w(b + 0x2C + 4 * i, 0x1FF8);
    w(b + 0x40, 0x1F1F);
    w(b + 0x44, 0x1F1F);
    drain();
}

int main(void) {
    spu_disable();
    drain();
    uint32_t rst = R32(REG(0x2C00)) & ~1u;
    drain();
    w(0x2C00, rst | 1); drain();
    w(0x2800, 0); drain();
    w(0x289C, 0); w(0x28B4, 0); drain();
    for(const uint32_t *p = arm_bin; p < arm_bin_end; p++) wr(4 * (p - arm_bin), *p);
    for(int i = 0; i < 0x1000; i++) wr(0x20000 + 4 * i, 0x40004000);
    drain();
    static const int slots[] = {0, 31, 63};
    static const uint32_t regs[] = {0x4504, 0x4500, 0x2814, 0x2810};
    for(int si = 0; si < 3; si++)
        for(int ri = 0; ri < 4; ri++)
            for(int rep = 0; rep < 2; rep++) {
                int s = slots[si];
                all_off();
                thd_sleep(20);
                setup(s);
                wr(0x10000, s);
                wr(0x10004, 0xC202);
                wr(0x10008, 0x800000 + regs[ri]);
                wr(0x10200, 0);
                for(int i = 0; i < 256; i++) wr(0x11000 + 4 * i, 0xDEADBEEF);
                drain();
                w(0x2C00, rst); drain();
                uint32_t c0 = CYC;
                while(rram(0x10200) != 1 && CYC - c0 < (1u << 26)) {}
                w(0x2C00, rst | 1); drain();
                uint32_t last = 0xFFFFFFFF;
                int changes = 0;
                for(int i = 0; i < 256; i++) {
                    uint32_t v = rram(0x11000 + 4 * i);
                    if(v != last) {
                        changes++;
                        if(rep == 0 && changes < 60) printf("R %d %lx %d %lx\n", s, (unsigned long)regs[ri], i, (unsigned long)v);
                    }
                    last = v;
                }
                printf("N %d %lx %d %d\n", s, (unsigned long)regs[ri], rep, changes);
                out_flush();
            }
    all_off();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
