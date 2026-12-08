/* aica_raw: a read right behind writes still queued for the AICA. n 32-bit writes of
 * distinct values (n = 1..20), then at once a read of the last word written, interrupts
 * off; then, after the FIFO has drained, the same word again.
 *   W <target> <n> <rep> <expected> <read at once> <read after> <read cycles>
 * Targets: ram (n consecutive words), reg (channel 63's FLV0 n times), ram1 (the same
 * RAM word n times).
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define RAM(off) (0xA0800000u + (off))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)
static char out_buf[64 * 1024];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
static void drain(void) { uint32_t c0 = CYC; while((FFST & 0x31) && CYC - c0 < (1u << 26)) {} }
int main(void) {
    spu_disable();
    static const char *names[] = { "ram", "reg", "ram1" };
    for(int tg = 0; tg < 3; tg++)
        for(int n = 1; n <= 20; n++)
            for(int rep = 0; rep < 2; rep++) {
                uint32_t base = 0x0100u * (uint32_t)(n + 20 * rep);
                uint32_t last = 0;
                volatile uint32_t *a = 0;
                drain();
                int old = irq_disable();
                for(int i = 0; i < n; i++) {
                    a = (volatile uint32_t *)(uintptr_t)(tg == 0 ? RAM(0x180800 + 4 * i) : tg == 1 ? REG(0x1F80 + 0x2C) : RAM(0x180800));
                    last = tg == 1 ? ((base + 8 * i) & 0x1FF8u) : base + i;
                    *a = last;
                }
                uint32_t c0 = CYC;
                uint32_t v = *a;
                uint32_t c1 = CYC;
                irq_restore(old);
                drain();
                uint32_t v2 = *a;
                printf("W %s %d %d %08lx %08lx %08lx %lu\n", names[tg], n, rep, (unsigned long)last, (unsigned long)v,
                       (unsigned long)v2, (unsigned long)(c1 - c0));
            }
    drain(); R32(REG(0x1F80 + 0x2C)) = 0; drain();
    printf("W done\n");
    fwrite(out_buf, 1, out_len, stdout);
    return 0;
}
