/* dsp_ops: the DSP's float format and arithmetic, one operation at a time. The sound CPU
 * stays in reset; the SH-4 loads a small program (every other step a NOP), sets the data,
 * waits 2 ms (88 samples) and reads the result. RBP 0x100000, RBL 0 (8K words).
 *
 *  U <word> <mems>    unpack: the word at ring table address 0 (MADRS0 = 0, TABLE), read by
 *                     MRD on step 1 and written to MEMS0 by IWT on step 5: MEMS0 (24 bits)
 *  N <word> <mems>    the same with NOFL
 *  P <v24> <word>     pack: every TEMP entry v (so TEMP's rotation does not matter); steps 0
 *                     and 2 B = TEMP (X x COEF 0 = 0); step 3 MWT (SHIFT 3, TABLE, MADRS1 = 0x10) the
 *                     word read back from sound RAM
 *  Q <v24> <word>     the same with NOFL
 *  M <x24> <y13> <hi16> <lo12>   multiply: every TEMP entry x, COEF0 = y << 3; step 0
 *                     ACC = x * y (ZERO); step 1 EWT EFREG0 (SHIFT 3): bits 23-8 of the
 *                     result (hi16), and FRCL (SHIFT 3) its bits 11-0; step 2 ACC = MEMS0 x
 *                     FRC with MEMS0 = 0x100000 (x 2^20 >> 12: FRC << 8); step 3 EWT EFREG1:
 *                     FRC (lo12)
 * Output in 2 KB pieces. Ends by rebooting. */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)

static char out_buf[8192];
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
static uint32_t rram16(uint32_t a) { drain(); nwr = 0; return R32(ARAM(a & ~3u)) >> (8 * (a & 2)) & 0xFFFF; }

static void quiet(void) {
    for(int i = 0; i < 512; i++) w(0x3400 + 4 * i, 0);
    drain();
}
static void step(int s, uint16_t a, uint16_t b, uint16_t c, uint16_t d) {
    w(0x3400 + 16 * s, a); w(0x3404 + 16 * s, b); w(0x3408 + 16 * s, c); w(0x340C + 16 * s, d);
}
static void temp_all(uint32_t v) {
    for(int i = 0; i < 128; i++) { w(0x4000 + 8 * i, v & 0xFF); w(0x4004 + 8 * i, v >> 8 & 0xFFFF); }
}
static uint32_t mems(int i) { return r(0x4404 + 8 * i) << 8 | (r(0x4400 + 8 * i) & 0xFF); }

#define RING 0x100000u
static void flush_if(void) { if(out_len > 1800) out_flush(); }

static void unpack_run(int nofl) {
    quiet();
    w(0x3200, 0);                                    /* MADRS0 = 0 */
    /* step 1: MRD, TABLE, MASA 0; step 5: IWT MEMS0 */
    step(1, 0, 0, 0xA000, (uint16_t)(nofl << 15));
    step(5, 0, 0x0040, 0, (uint16_t)(nofl << 15));
    drain();
    for(uint32_t k = 0; k < (nofl ? 512u : 4096u); k++) {
        uint32_t word = nofl ? k * 128 + (k & 127) : k * 16 + (k & 15);
        wr(RING, word);
        drain();
        thd_sleep(2);
        printf("%c %04lx %06lx\n", nofl ? 'N' : 'U', (unsigned long)word, (unsigned long)mems(0));
        flush_if();
    }
}

static const uint32_t PACK_V[] = {0, 1, 2, 3, 0x7F, 0x80, 0xFF, 0x100, 0x7FF, 0x800, 0xFFF, 0x1000, 0x1234,
    0x7FFF, 0x8000, 0xFFFF, 0x10000, 0x12345, 0x7FFFF, 0x80000, 0xFFFFF, 0x100000, 0x123456, 0x3FFFFF,
    0x400000, 0x7FFFFF, 0x800000, 0x800001, 0xC00000, 0xFFFFFF, 0xFFFFFE, 0xFFFFFD, 0xFFFF00, 0xFFF800,
    0xFFF7FF, 0xFF8000, 0xFF7FFF, 0xF00000, 0xEDCBA9, 0x8FFFFF, 0xBFFFFF};

static void pack_run(int nofl) {
    quiet();
    w(0x3204, 0x10);                                 /* MADRS1 = 0x10 */
    for(int i = 0; i < 128; i++) w(0x3000 + 4 * i, 0);   /* COEF all 0 */
    step(0, 0, 0x2000, 0x0000, 0);                   /* YSEL 1 (COEF 0), B = TEMP[0] */
    step(2, 0, 0x2000, 0x0000, 0);                   /* again: step 3's write sees step 2 */
    step(3, 0, 0, 0xC030, (uint16_t)(nofl << 15 | 1 << 9));  /* MWT TABLE SHIFT 3 MASA 1 */
    drain();
    uint32_t lcg = 77;
    for(int k = 0; k < 41 + 200; k++) {
        uint32_t v;
        if(k < 41) v = PACK_V[k];
        else { lcg = lcg * 1103515245 + 12345; v = lcg >> 8 & 0xFFFFFF; if(k & 1) v >>= (lcg >> 4 & 15); if(k & 2 && v & 0x800000) v |= 0xFF0000; }
        temp_all(v);
        drain();
        thd_sleep(2);
        printf("%c %06lx %04lx\n", nofl ? 'Q' : 'P', (unsigned long)v, (unsigned long)rram16(RING + 0x20));
        flush_if();
    }
}

static void mul_run(void) {
    quiet();
    w(0x4400, 0x00); w(0x4404, 0x1000);              /* MEMS0 = 0x100000 */
    /* step 0: X = TEMP, Y = COEF0, ZERO -> ACC = x * y >> 12 */
    step(0, 0, 0x2000, 0x0002, 0);
    /* step 1: EWT EFREG0 of SHIFTED (SHIFT 3) and FRCL (SHIFT 3: low 12 bits); keep ACC */
    step(1, 0, 0, 0x1072, 0);
    /* step 2: X = INPUTS MEMS0, Y = FRC (YSEL 0), ZERO */
    step(2, 0, 0x8000, 0x0002, 0);
    /* step 3: EWT EFREG1 (SHIFT 3) */
    step(3, 0, 0, 0x1132, 0);
    drain();
    uint32_t lcg = 5;
    for(int k = 0; k < 400; k++) {
        uint32_t x, y;
        lcg = lcg * 1103515245 + 12345; x = lcg >> 8 & 0xFFFFFF;
        lcg = lcg * 1103515245 + 12345; y = lcg >> 19 & 0x1FFF;
        if(k < 16) { x = (k & 1) ? 0x800000 : 0x7FFFFF; y = (k & 2) ? 0x1000 : (k & 4) ? 0x0FFF : (k & 8) ? 1 : 0x1FFF; }
        if(k % 3 == 1) x >>= (lcg & 15);
        temp_all(x);
        w(0x3000, y << 3);
        drain();
        thd_sleep(2);
        printf("M %06lx %04lx %04lx %03lx\n", (unsigned long)x, (unsigned long)y, (unsigned long)r(0x4580),
               (unsigned long)(r(0x4584) & 0xFFF));
        flush_if();
    }
}

int main(void) {
    spu_disable();
    drain();
    w(0x2800, 0); drain();
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    w(0x2804, RING >> 11);                           /* RBL 0, RBP */
    drain();
    for(uint32_t a = RING; a < RING + 0x4000; a += 4) wr(a, 0);
    drain();
    unpack_run(0);
    unpack_run(1);
    pack_run(0);
    pack_run(1);
    mul_run();
    quiet();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
