/* dsp_reduce: dsp_fuzz cases with steps cut, to find the few steps behind a difference from
 * the model. variants.h (gen.py, from variants_roundN.txt: "<seed> <cut mask>", bit s of the
 * mask cutting step s) lists the runs; hil/hw/dsp_reduceN.txt are the console's answers. A cut step only clears ACC: MPRO {0, 0x2000, 0x0002, the
 * program's NOFL}, COEF 0. Each runs as in dsp_fuzz:
 *  V <variant> S <EFREG0..15 as 4 hex><MEMS0..31 as 6 hex>   two reads 50 ms apart agree
 *  V <variant> N                                             they do not
 * The sound CPU stays in reset. Output in 2 KB pieces. Ends by rebooting. */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#include "variants.h"

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)

static char out_buf[16384];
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

static uint32_t rng;
static uint32_t next(void) { rng ^= rng << 13; rng ^= rng >> 17; rng ^= rng << 5; return rng; }
static uint32_t pick(uint32_t n) { return next() % n; }
static uint32_t chance(uint32_t pct) { return pick(100) < pct; }

/* One case's generated state (the Rust test has the same generator). */
static uint16_t mpro[128][4], coef[128], madrs[64];
static uint32_t temp_v, mems[32], fill, slot_v, isel, rbx;
static void generate(uint32_t seed) {
    rng = seed * 2654435761u + 0x9E3779B9u;
    if(!rng) rng = 1;
    /* Every draw is its own statement: C leaves the order of calls in one expression open. */
    uint32_t nofl = chance(30);
    /* Each EFREG and MEMS address is written by one step at most: two writes in a sample
     * would change the value within the sample, which the SH-4's slow reads may catch. */
    uint32_t ew_used = 0, iw_used = 0;
    for(int s = 0; s < 128; s++) {
        uint16_t *m = mpro[s];
        if(chance(25)) { m[0] = m[1] = m[2] = m[3] = 0; continue; }
        uint32_t ira;
        if(chance(55)) ira = pick(32);
        else if(chance(75)) ira = 0x20 + pick(16);
        else ira = 0x30 + pick(2);
        uint32_t tra = pick(128), twt = chance(25), twa = pick(128);
        uint32_t xsel = chance(50), ysel = pick(4), iwt = chance(15), iwa = pick(32);
        uint32_t table = chance(30), mwt = chance(20), mrd = chance(25), ewt = chance(20), ewa = pick(16);
        uint32_t adrl = chance(10), frcl = chance(15), shift = pick(4), yrl = chance(15);
        uint32_t negb = chance(50), zero = chance(30), bsel = chance(50);
        uint32_t masa = pick(64), adreb = chance(30), nxadr = chance(20);
        if(!(s & 1)) mwt = mrd = 0;
        if(ewt && (ew_used >> ewa & 1)) ewt = 0;
        if(ewt) ew_used |= 1u << ewa;
        if(iwt && (iw_used >> iwa & 1)) iwt = 0;
        if(iwt) iw_used |= 1u << iwa;
        m[0] = (uint16_t)(tra << 9 | twt << 8 | twa << 1);
        m[1] = (uint16_t)(xsel << 15 | ysel << 13 | ira << 7 | iwt << 6 | iwa << 1);
        m[2] = (uint16_t)(table << 15 | mwt << 14 | mrd << 13 | ewt << 12 | ewa << 8 | adrl << 7 | frcl << 6
                          | shift << 4 | yrl << 3 | negb << 2 | zero << 1 | bsel);
        m[3] = (uint16_t)(nofl << 15 | masa << 9 | adreb << 8 | nxadr << 7);
    }
    /* Internal state the program does not set would keep the last program's (and its
     * loading's) values: set FRC, Y and ADRS every sample, and fill both MRD slots IWT can
     * see (an MRD on step s lands in slot (s + 2) & 3). */
    mpro[120][2] |= 0x00C8;
    mpro[121][2] |= 0x2000;
    mpro[123][2] |= 0x2000;
    for(int i = 0; i < 128; i++) coef[i] = (uint16_t)(pick(0x2000) << 3);
    for(int i = 0; i < 64; i++) madrs[i] = (uint16_t)next();
    temp_v = next() & 0xFFFFFF;
    for(int i = 0; i < 32; i++) mems[i] = next() & 0xFFFFFF;
    fill = next() & 0xFFFF;
    slot_v = next() & 0xFFFF;
    isel = pick(16);
    uint32_t rbl = pick(2);
    rbx = rbl << 13 | (0x200 + 4 * pick(16));
}

/* The write bits of a step's words: TWT; IWT; MWT, EWT. */
static const uint16_t WRITES[4] = {0x0100, 0x0040, 0x5000, 0};

/* One run of the case in mpro/... with the program in prog; EFREGs in ef, settled or not. */
static uint16_t prog[128][4];
static uint32_t ms_last[32];
static int run_case(uint16_t ef_out[16]) {
    for(int i = 0; i < 512; i++) w(0x3400 + 4 * i, 0);
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
    for(int i = 0; i < 128; i++) w(0x3000 + 4 * i, coef[i]);
    for(int i = 0; i < 64; i++) w(0x3200 + 4 * i, madrs[i]);
    for(int i = 0; i < 128; i++) { w(0x4000 + 8 * i, temp_v & 0xFF); w(0x4004 + 8 * i, temp_v >> 8); }
    for(int i = 0; i < 32; i++) { w(0x4400 + 8 * i, mems[i] & 0xFF); w(0x4404 + 8 * i, mems[i] >> 8); }
    for(int i = 0; i < 16; i++) w(0x4580 + 4 * i, 0);
    w(0x2804, rbx);
    drain();
    for(uint32_t a = 0x100000; a < 0x140000; a += 4) wr(a, fill * 0x10001u);
    for(int i = 0; i < 0x1000; i++) wr(0x20000 + 4 * i, slot_v * 0x10001u);
    drain();
    static const uint16_t sl[18] = {0x0202, 0, 0, 0x0FFF, 0x001F, 0x0F1F, 0, 0, 0x00F0, 0,
                                    0x0064, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F};
    for(int i = 1; i < 18; i++) w(4 * i, i == 8 ? (0x00F0 | isel) : sl[i]);
    w(0, 0xC202);
    drain();
    for(int s = 0; s < 128; s++)
        for(int k = 0; k < 4; k++) w(0x3400 + 16 * s + 4 * k, prog[s][k] & ~WRITES[k]);
    drain();
    for(int s = 0; s < 128; s++)
        for(int k = 0; k < 3; k++) if(prog[s][k] & WRITES[k]) w(0x3400 + 16 * s + 4 * k, prog[s][k]);
    drain();
    thd_sleep(900);
    uint16_t ef[2][16];
    uint32_t ms[2][32];
    for(int pass = 0; pass < 2; pass++) {
        if(pass) thd_sleep(50);
        for(int i = 0; i < 16; i++) ef[pass][i] = (uint16_t)r(0x4580 + 4 * i);
        for(int i = 0; i < 32; i++) ms[pass][i] = r(0x4404 + 8 * i) << 8 | (r(0x4400 + 8 * i) & 0xFF);
    }
    for(int i = 0; i < 512; i++) w(0x3400 + 4 * i, 0);
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
    int same = 1;
    for(int i = 0; i < 16; i++) { same &= ef[0][i] == ef[1][i]; ef_out[i] = ef[1][i]; }
    for(int i = 0; i < 32; i++) { same &= ms[0][i] == ms[1][i]; ms_last[i] = ms[1][i]; }
    return same;
}

int main(void) {
    spu_disable();
    drain();
    w(0x2800, 0); drain();
    for(int i = 0; i < 0x1000; i++) wr(0x20000 + 4 * i, 0);
    for(unsigned v = 0; v < sizeof variants / sizeof *variants; v++) {
        generate(variants[v].seed);
        for(int s = 0; s < 128; s++) {
            for(int k = 0; k < 4; k++) prog[s][k] = mpro[s][k];
            if(variants[v].cut[s >> 5] >> (s & 31) & 1) {
                prog[s][0] = 0; prog[s][1] = 0x2000; prog[s][2] = 0x0002; prog[s][3] = mpro[s][3] & 0x8000;
                coef[s] = 0;
            }
        }
        uint16_t ef[16];
        int same = run_case(ef);
        printf("V %u %s", v, same ? "S " : "N");
        if(same) {
            for(int i = 0; i < 16; i++) printf("%04x", ef[i]);
            for(int i = 0; i < 32; i++) printf("%06lx", (unsigned long)ms_last[i]);
        }
        printf("\n");
        out_flush();
    }
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
