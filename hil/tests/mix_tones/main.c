/* mix_tones: a fixed sequence of tones through the AICA's mixer, for recording the console's
 * line out (and the emulator's DAC, `accucast run --audio`). The SH-4 drives the slots
 * directly; the sound CPU stays in reset, the DSP program is empty, EFSDL all 0.
 *
 * The tone: a 1 kHz sine at half scale (0x4000), 16-bit PCM, 441 samples looping (10
 * cycles), pitch 1, envelope and filter off (VOFF, LPOFF), TL 0. Each segment is printed
 *  S <label>
 * as it starts. After 0.5 s of silence: a sync tone (slot 0, DISDL 15, centre) 0.5 s, a
 * 0.3 s gap, then
 *  - DISDL 15 down to 0, 0.3 s each;
 *  - DIPAN 0x00-0x1F (DISDL 15), 0.2 s each;
 *  - 1, 2, 4, 8, 16, 32, 64 slots in phase (DISDL 15, centre), 0.4 s each, 0.2 s gaps;
 *  - MVOL 15 down to 1 (one slot), 0.3 s each, then MVOL 15;
 *  - MONO with DIPAN 0x0F (left off) 0.5 s, MONO off 0.5 s;
 * then silence. Ends by rebooting. */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>
#include <math.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)

static void out(const char *s) { fwrite(s, 1, strlen(s), stdout); fflush(stdout); }
static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void w(uint32_t off, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(REG(off)) = v; }
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }

static void seg(const char *label) { char b[64]; snprintf(b, sizeof b, "S %s\n", label); out(b); }

/* Set up slot s (keyed off) on the tone. */
static void setup(int s, int disdl, int dipan) {
    uint32_t b = 0x80u * s;
    w(b + 0x00, 0x0202);          /* LPCTL, 16-bit PCM, SA 0x20000 */
    w(b + 0x04, 0x0000);
    w(b + 0x08, 0);               /* LSA */
    w(b + 0x0C, 441);             /* LEA */
    w(b + 0x10, 0x001F);          /* AR 31 */
    w(b + 0x14, 0x001F);          /* RR 31, DL 0 */
    w(b + 0x18, 0);               /* OCT 0, FNS 0 */
    w(b + 0x1C, 0);
    w(b + 0x20, 0);               /* IMXL 0: nothing to the DSP */
    w(b + 0x24, (disdl & 0xF) << 8 | (dipan & 0x1F));
    w(b + 0x28, 0x0060);          /* TL 0, VOFF, LPOFF */
    drain();
}
/* Key on (1) or off (0) slots 0..n-1 together. */
static void key(int n, int on) {
    for(int s = 0; s < n; s++) w(0x80u * s, on ? 0x4202 : 0x0202);
    drain();
    w(0, (on && n > 0 ? 0x4202 : 0x0202) | 0x8000);
    drain();
}

int main(void) {
    spu_disable();
    drain();
    w(0x2800, 0x000F);            /* MVOL 15, MONO off */
    for(int i = 0; i < 18; i++) w(0x2000 + 4 * i, 0);
    for(int i = 0; i < 512; i++) w(0x3400 + 4 * i, 0);
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
    for(int i = 0; i < 442; i += 2) {
        int16_t a = (int16_t)lrint(0x4000 * sin(2 * M_PI * i / 44.1));
        int16_t c = (int16_t)lrint(0x4000 * sin(2 * M_PI * (i + 1) / 44.1));
        wr(0x20000 + 2 * i, (uint16_t)a | (uint32_t)(uint16_t)c << 16);
    }
    drain();
    for(int s = 0; s < 64; s++) setup(s, 15, 0);
    seg("silence"); thd_sleep(500);
    seg("sync"); key(1, 1); thd_sleep(500); key(1, 0); thd_sleep(300);
    char b[48];
    key(1, 1);
    for(int l = 15; l >= 0; l--) { w(0x24, l << 8); drain(); snprintf(b, sizeof b, "disdl %d", l); seg(b); thd_sleep(300); }
    for(int p = 0; p < 32; p++) { w(0x24, 15 << 8 | p); drain(); snprintf(b, sizeof b, "dipan %02x", p); seg(b); thd_sleep(200); }
    w(0x24, 15 << 8); drain();
    key(1, 0); thd_sleep(200);
    for(int n = 1; n <= 64; n *= 2) { snprintf(b, sizeof b, "slots %d", n); seg(b); key(n, 1); thd_sleep(400); key(n, 0); thd_sleep(200); }
    key(1, 1);
    for(int v = 15; v >= 1; v--) { w(0x2800, v); drain(); snprintf(b, sizeof b, "mvol %d", v); seg(b); thd_sleep(300); }
    w(0x2800, 15); drain();
    w(0x24, 15 << 8 | 0x0F); w(0x2800, 0x800F); drain(); seg("mono left-off"); thd_sleep(500);
    w(0x2800, 0x000F); drain(); seg("stereo left-off"); thd_sleep(500);
    key(1, 0);
    seg("end"); thd_sleep(500);
    out("T done\n");
    thd_sleep(200);
    arch_reboot();
    return 0;
}
