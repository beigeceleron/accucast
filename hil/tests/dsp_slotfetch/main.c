/* dsp_slotfetch: where in the DSP's 128 steps each slot's wave fetch lands in the ring-read
 * latch IWT takes from, and what word it leaves there (hil/tests/dsp_reduce found slot 0's
 * 16-bit fetch at step 117). The sound CPU stays in reset.
 *
 * DSP: NOFL on every step (IWT then stores the latched word as word << 8); step 1 reads the
 * ring word 0x1234 (TABLE, MADRS0 = 0, RBP 0x100000), landing at step 3; window w puts IWT
 * on steps 32w + i into MEMS i (i = 0..31). One slot plays sound RAM 0x20000 on, whose
 * 16-bit words are 0x5A00 | (index & 0xFF), looping over 4096 samples at pitch 1 (OCT 0,
 * FNS 0), in a format: 0 16-bit PCM, 1 8-bit PCM, 2 ADPCM. After 3 ms:
 *  F <format> <slot> <window> <MEMS0..31 bits 23-8, as 4 hex each>
 * so each MEMS shows 1234 (the ring read) or 5Axx (a slot's fetch). 16-bit PCM for every
 * slot; 8-bit and ADPCM for slots 0, 1, 2, 31, 63. Output in 2 KB pieces. Ends rebooting. */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)

static char out_buf[4096];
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
static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }
static void w(uint32_t off, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(REG(off)) = v; }
static uint32_t r(uint32_t off) { drain(); nwr = 0; return R32(REG(off)) & 0xFFFF; }

static void quiet(void) {
    for(int i = 0; i < 512; i++) w(0x3400 + 4 * i, 0);
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
}

static void run(int fmt, int slot, int win) {
    quiet();
    /* The program: write bits last, so a half-loaded program writes nothing. */
    for(int s = 0; s < 128; s++) w(0x340C + 16 * s, 0x8000);
    w(0x3408 + 16 * 1, 0xA000);                       /* step 1: TABLE, MRD, MASA 0 */
    for(int i = 0; i < 32; i++) w(0x3404 + 16 * (32 * win + i), 0x0040 | i << 1);
    drain();
    /* Slot: SA 0x20000, loop 0-4095, AR 31, D2R 0x1F, DL 0, RR 0x1F, IMXL 15 ISEL 0, VOFF LPOFF. */
    static const uint16_t sl[18] = {0x0202, 0, 0, 0x0FFF, 0x001F, 0x0F1F, 0, 0, 0x00F0, 0,
                                    0x0064, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F};
    uint32_t base = 0x80u * slot;
    for(int i = 1; i < 18; i++) w(base + 4 * i, sl[i]);
    w(base, 0x0202 | fmt << 7);
    drain();
    w(base, 0xC202 | fmt << 7);
    drain();
    thd_sleep(3);
    printf("F %d %d %d ", fmt, slot, win);
    for(int i = 0; i < 32; i++) printf("%04lx", (unsigned long)r(0x4404 + 8 * i));
    printf("\n");
}

int main(void) {
    spu_disable();
    drain();
    w(0x2800, 0); drain();
    w(0x2804, 0x100000 >> 11);                        /* RBP 0x100000, RBL 0 */
    for(int i = 0; i < 64; i++) w(0x3200 + 4 * i, 0);
    for(int i = 0; i < 128; i++) w(0x3000 + 4 * i, 0);
    wr(0x100000, 0x1234);
    for(uint32_t i = 0; i < 0x8000; i += 2) wr(0x20000 + 2 * i, (0x5A00 | (i & 0xFF)) | (0x5A00u | ((i + 1) & 0xFF)) << 16);
    drain();
    for(int slot = 0; slot < 64; slot++)
        for(int win = 0; win < 4; win++) { run(0, slot, win); if(out_len > 1500) { quiet(); out_flush(); } }
    static const int few[5] = {0, 1, 2, 31, 63};
    for(int fmt = 1; fmt < 3; fmt++)
        for(int k = 0; k < 5; k++)
            for(int win = 0; win < 4; win++) { run(fmt, few[k], win); if(out_len > 1500) { quiet(); out_flush(); } }
    quiet();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
