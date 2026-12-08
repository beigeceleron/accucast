/* aica_fifo: the SH-4's write path to the AICA, the sound CPU held in reset, interrupts off.
 *  E <target> <n> <rep> <cycle>:<ffst> ...   n back-to-back 32-bit writes, then every change
 *        of SB_FFST (bits 0, 4, 5; cycles from just before the first write) until it reads 0
 *  I <target> <n> <cycle> ...                when each of n writes had issued (CYC after it)
 *  R <target> <n> <read cycles>              n writes, then at once a 32-bit read of the AICA
 *  Targets: reg (channel 63's FLV0, written again and again), ram (consecutive words).
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define RAM(off) (0xA0800000u + (off))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)

static char out_buf[256 * 1024];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
static void out_flush(void) {
    for(int i = 0; i < out_len; i += 4096) {
        int n = out_len - i < 4096 ? out_len - i : 4096;
        fwrite(out_buf + i, 1, n, stdout);
        fflush(stdout);
    }
    out_len = 0;
}
static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static uint32_t addr(int ram, int i) { return ram ? RAM(0x180400 + 4 * i) : REG(0x1F80 + 0x2C); }

static void edges(int ram, int n, int rep) {
    uint32_t tc[64], tv[64];
    int k = 0;
    drain();
    int old = irq_disable();
    uint32_t c0 = CYC;
    for(int i = 0; i < n; i++) R32(addr(ram, i)) = 0x1FF8u - 8u * i;
    uint32_t last = 0xFFFFFFFFu;
    while(k < 64) {
        uint32_t f = FFST & 0x31, c = CYC;
        if(f != last) { tc[k] = c - c0; tv[k] = f; k++; last = f; }
        if(!f) break;
        if(c - c0 > 2000000u) break;
    }
    irq_restore(old);
    printf("E %s %d %d", ram ? "ram" : "reg", n, rep);
    for(int i = 0; i < k; i++) printf(" %lu:%02lx", (unsigned long)tc[i], (unsigned long)tv[i]);
    printf("\n");
}

static void issue(int ram, int n) {
    uint32_t tc[40];
    drain();
    int old = irq_disable();
    uint32_t c0 = CYC;
    for(int i = 0; i < n; i++) { R32(addr(ram, i)) = 0x1FF8u - 8u * i; tc[i] = CYC - c0; }
    irq_restore(old);
    printf("I %s %d", ram ? "ram" : "reg", n);
    for(int i = 0; i < n; i++) printf(" %lu", (unsigned long)tc[i]);
    printf("\n");
    drain();
}

static void readafter(int ram, int n) {
    drain();
    int old = irq_disable();
    for(int i = 0; i < n; i++) R32(addr(ram, i)) = 0x1FF8u - 8u * i;
    uint32_t c0 = CYC;
    (void)R32(ram ? RAM(0x180000) : REG(0x2800));
    uint32_t c1 = CYC;
    irq_restore(old);
    printf("R %s %d %lu\n", ram ? "ram" : "reg", n, (unsigned long)(c1 - c0));
    drain();
}

int main(void) {
    spu_disable();
    uint32_t r2800 = R32(REG(0x2800));
    drain(); R32(REG(0x2800)) = 0; drain();
    for(int ram = 0; ram < 2; ram++) {
        for(int n = 1; n <= 20; n++)
            for(int rep = 0; rep < 3; rep++) edges(ram, n, rep);
        out_flush();
        issue(ram, 40);
        issue(ram, 40);
        for(int n = 0; n <= 16; n++) { readafter(ram, n); readafter(ram, n); }
        out_flush();
    }
    drain(); R32(REG(0x1F80 + 0x2C)) = 0; drain();
    R32(REG(0x2800)) = r2800; drain();
    printf("E done\n");
    out_flush();
    return 0;
}
