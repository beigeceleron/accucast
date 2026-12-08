/* slot_lfo: the LFO, from MIXS0 at each sample edge after a key on (arm.S: slot_eg's
 * logger with MIXS0 in place of CA/EG; it writes TIMA = 0x07FF with the key on, placing the
 * chip's sample count mod 128). LPOFF set, AR 31 (EG 0), D1R/D2R 0.
 *  - Amplitude (ALFOS): a constant 0x4000, VOFF clear: MIXS0 = the attenuated sample.
 *  - Pitch (PLFOS): a slope (sample i = 0x80 i - 0x4000, i < 0x100, looped 0-0xF0), VOFF
 *    set: the interpolated position in MIXS0, to 1/64 of a sample.
 * Before each experiment +0x1C is written with LFORE set and held 1 ms, then as the
 * experiment has it (LFORE clear unless it says "RE"); "wait" ones sleep 3 ms between that
 * and the key on; "after LFOF 0" ones instead run 30 ms at LFOF 0 (no LFORE) first.
 *  E <exp> <description>
 *  R <exp> <+0x1C> <+0x18>
 *  D <exp> <v0> <di>:<dv> ...   MIXS0 as 20-bit signed at sample 0, then each change: samples
 *                     since the last and the change (hex, signed), a run of equal ones
 *                     written once as *<count>; at most 1500 changes
 *  L <exp> <n> <v>    the last sample and its value
 *  A <exp> <i>        the first sample whose SCIPD has timer A's bit
 * Output goes in 2 KB pieces. `make OBSERVE="-DFIRST=n -DLAST=m -DDELAY=d"`: experiments n to m,
 * d delay passes before the MIXS0 read. Ends by
 * rebooting the console.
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
/* MIXS0 logged at sample i, as 20-bit signed. */
#ifndef DELAY
#define DELAY 0
#endif
static int32_t mix(int i) {
    uint32_t m = rram(0x40004 + 8 * i);
    return (int32_t)(int16_t)(m >> 16) * 16 + (int32_t)(m & 0xF);
}

enum { CONST16, RAMP16, RAND16, RAMP8, SLOPE };
struct exp {
    const char *what;
    int data, value;           /* waveform and its parameter */
    int n, k, delay;           /* samples, key-off sample (-1 none), delay passes */
    int nregs;
    struct { uint8_t off; uint16_t v; } regs[6];   /* changes to the defaults */
};

static const uint16_t defaults[18] = {
    0x0202, 0x0000, 0x0000, 0x0FFF, 0x001F, 0x0F1F, 0x0000, 0x0000, 0x00F0, 0x0000,
    0x0004, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F,
};

#define LP 0x0020   /* +0x28 bit 5: LPOFF, the filter off (Flycast; not in the manual) */
#define VO 0x0040   /* +0x28 bit 6: VOFF, attenuation off */
static const struct exp exps[] = {
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 7", CONST16, 0x4000, 600, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C07}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 1 ALFOS 7", CONST16, 0x4000, 600, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C0F}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 2 ALFOS 7", CONST16, 0x4000, 600, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C17}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 3 ALFOS 7", CONST16, 0x4000, 600, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C1F}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 1", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C01}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 2", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C02}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 3", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C03}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 4", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C04}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 5", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C05}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 6", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C06}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 2 ALFOS 3", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C13}, {0x28, 0x0024}}},
    {"ALFO LFOF 1e ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7807}, {0x28, 0x0024}}},
    {"ALFO LFOF 1d ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7407}, {0x28, 0x0024}}},
    {"ALFO LFOF 1c ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7007}, {0x28, 0x0024}}},
    {"ALFO LFOF 1b ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x6C07}, {0x28, 0x0024}}},
    {"ALFO LFOF 1a ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x6807}, {0x28, 0x0024}}},
    {"ALFO LFOF 19 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x6407}, {0x28, 0x0024}}},
    {"ALFO LFOF 18 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x6007}, {0x28, 0x0024}}},
    {"ALFO LFOF 17 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x5C07}, {0x28, 0x0024}}},
    {"ALFO LFOF 16 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x5807}, {0x28, 0x0024}}},
    {"ALFO LFOF 15 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x5407}, {0x28, 0x0024}}},
    {"ALFO LFOF 14 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 2048, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x5007}, {0x28, 0x0024}}},
    {"ALFO LFOF 13 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x4C07}, {0x28, 0x0024}}},
    {"ALFO LFOF 12 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x4807}, {0x28, 0x0024}}},
    {"ALFO LFOF 11 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x4407}, {0x28, 0x0024}}},
    {"ALFO LFOF 10 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x4007}, {0x28, 0x0024}}},
    {"ALFO LFOF c ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x3007}, {0x28, 0x0024}}},
    {"ALFO LFOF 8 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x2007}, {0x28, 0x0024}}},
    {"ALFO LFOF 0 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x0007}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 7 RE", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0xFC07}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 7 wait", CONST16, 0x4000, 300, -1, 1, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C07}, {0x28, 0x0024}}},
    {"ALFO LFOF 1c ALFOWS 0 ALFOS 7 wait", CONST16, 0x4000, 600, -1, 1, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7007}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 3 ALFOS 7 again", CONST16, 0x4000, 600, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C1F}, {0x28, 0x0024}}},
    {"ALFO LFOF 1c ALFOWS 3 ALFOS 7", CONST16, 0x4000, 600, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x701F}, {0x28, 0x0024}}},
    {"ALFO TL 10 LFOF 1f ALFOWS 0 ALFOS 7", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C07}, {0x28, 0x1024}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 7", SLOPE, 0x4000, 600, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7CE0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 1 PLFOS 7", SLOPE, 0x4000, 600, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7DE0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 2 PLFOS 7", SLOPE, 0x4000, 600, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7EE0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 3 PLFOS 7", SLOPE, 0x4000, 600, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7FE0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 1", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C20}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 2", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C40}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 3", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C60}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 4", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C80}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 5", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7CA0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 6", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7CC0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 7 FNS 200", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0200}, {0x1C, 0x7CE0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1f PLFOWS 0 PLFOS 7 OCT -1", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x7800}, {0x1C, 0x7CE0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"PLFO LFOF 1c PLFOWS 2 PLFOS 7", SLOPE, 0x4000, 600, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x72E0}, {0x28, 0x0064}, {0x0C, 0x00F0}}},
    {"BOTH LFOF 1f PLFOWS 0 PLFOS 7 ALFOWS 0 ALFOS 7", SLOPE, 0x4000, 300, -1, 0, 6, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7CE7}, {0x28, 0x0024}, {0x0C, 0x00F0}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 6 after LFOF 0", CONST16, 0x4000, 1100, -1, 2, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C06}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 6 after LFOF 0 again", CONST16, 0x4000, 1100, -1, 2, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C06}, {0x28, 0x0024}}},
    {"ALFO LFOF 1c ALFOWS 0 ALFOS 6 after LFOF 0", CONST16, 0x4000, 1100, -1, 2, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7006}, {0x28, 0x0024}}},
    {"ALFO LFOF 1f ALFOWS 0 ALFOS 6", CONST16, 0x4000, 300, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x7C06}, {0x28, 0x0024}}},
    {"ALFO LFOF 1 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x0407}, {0x28, 0x0024}}},
    {"ALFO LFOF 2 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x0807}, {0x28, 0x0024}}},
    {"ALFO LFOF 3 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x0C07}, {0x28, 0x0024}}},
    {"ALFO LFOF 4 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x1007}, {0x28, 0x0024}}},
    {"ALFO LFOF 5 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x1407}, {0x28, 0x0024}}},
    {"ALFO LFOF 6 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x1807}, {0x28, 0x0024}}},
    {"ALFO LFOF 7 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x1C07}, {0x28, 0x0024}}},
    {"ALFO LFOF 9 ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x2407}, {0x28, 0x0024}}},
    {"ALFO LFOF a ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x2807}, {0x28, 0x0024}}},
    {"ALFO LFOF b ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x2C07}, {0x28, 0x0024}}},
    {"ALFO LFOF d ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x3407}, {0x28, 0x0024}}},
    {"ALFO LFOF e ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x3807}, {0x28, 0x0024}}},
    {"ALFO LFOF f ALFOWS 0 ALFOS 7", CONST16, 0x4000, 4096, -1, 0, 5, {{0x10, 0x001F}, {0x14, 0x0F1F}, {0x18, 0x0000}, {0x1C, 0x3C07}, {0x28, 0x0024}}},
};
#define TL_SWEEP 1  /* then: TL 0-255 and IMXL 0-15, steady values (LPOFF) */

static uint32_t lcg = 12345;
static void data(int mode, int value) {
    for(int i = 0; i < 0x1000; i++) {
        uint32_t two;
        if(mode == CONST16) two = (uint32_t)(value & 0xFFFF) * 0x10001;
        else if(mode == SLOPE) {
            uint32_t a = 2 * i < 0x100 ? (uint32_t)(0x80 * (2 * i) - 0x4000) & 0xFFFF : 0;
            uint32_t b = 2 * i + 1 < 0x100 ? (uint32_t)(0x80 * (2 * i + 1) - 0x4000) & 0xFFFF : 0;
            two = a | b << 16;
        }
        else if(mode == RAMP16) {
            uint32_t a = (uint32_t)((2 * i) * 0x101) & 0xFFFF, b = (uint32_t)((2 * i + 1) * 0x101) & 0xFFFF;
            two = a | b << 16;
        } else if(mode == RAND16) {
            lcg = lcg * 1103515245 + 12345; uint32_t a = lcg >> 16;
            lcg = lcg * 1103515245 + 12345; uint32_t b = lcg >> 16;
            two = a | b << 16;
        } else {
            two = 0;
            for(int j = 0; j < 4; j++) two |= (uint32_t)((4 * i + j) * 5 & 0xFF) << (8 * j);
        }
        wr(0x20000 + 4 * i, two);
    }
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
    drain();
    int have = -1, have_v = -1;
    unsigned nexp = sizeof exps / sizeof *exps;
#ifndef FIRST
#define FIRST 0
#endif
#ifndef LAST
#define LAST 1000
#endif
    for(unsigned e = FIRST; e < nexp && e <= LAST; e++) {
        const struct exp *x = &exps[e < nexp ? e : 0];
        for(int s = 0; s < 64; s++) w(0x80 * s, 0);
        w(0, 0x8000);
        drain();
        if(x->data != have || x->value != have_v) {
            lcg = 12345;
            data(x->data, x->value);
            have = x->data;
            have_v = x->value;
        }
        thd_sleep(5);
        uint16_t r[18];
        for(int i = 0; i < 18; i++) r[i] = defaults[i];
        for(int i = 0; i < x->nregs; i++) r[x->regs[i].off / 4] = x->regs[i].v;
        if(x->delay == 2) {     /* "after LFOF 0": 30 ms at LFOF 0 first (LFORE clear) */
            w(0x1C, r[7] & 0x03FF);
            drain();
            thd_sleep(30);
        } else {
            w(0x1C, r[7] | 0x8000); /* LFORE, held 1 ms */
            drain();
            thd_sleep(1);
        }
        for(int i = 1; i < 18; i++) w(4 * i, r[i]);
        w(0, r[0]);
        drain();
        if(x->delay == 1) thd_sleep(3);
        wr(0x10000, 0);
        wr(0x10004, 0xC000 | r[0]);
        wr(0x10008, x->n);
        wr(0x1000C, (uint32_t)x->k);
        wr(0x10010, 0x8000 | r[0]);
        wr(0x10014, x->delay);
        wr(0x10018, 0x07FF);
        wr(0x1001C, DELAY);
        wr(0x10200, 0);
        drain();
        w(0x2C00, rst); drain();
        uint32_t c0 = CYC;
        while(rram(0x10200) != 1 && CYC - c0 < (1u << 26)) {}
        w(0x2C00, rst | 1); drain();
        printf("E %d %s\n", e, x->what);
        printf("R %d %04x %04x\n", e, r[7], r[6]);
        printf("D %d %s%lx", e, mix(0) < 0 ? "-" : "", (unsigned long)(mix(0) < 0 ? -mix(0) : mix(0)));
        int32_t last = mix(0);
        int at = 0, changes = 0, pdi = -1, pdl = 0, run = 0;
        for(int i = 1; i < x->n && changes < 1500; i++) {
            int32_t v = mix(i);
            if(v == last) continue;
            int di = i - at, dl = v - last;
            if(di == pdi && dl == pdl) run++;
            else {
                if(run > 1) printf("*%d", run);
                printf(" %x:%s%x", di, dl < 0 ? "-" : "", dl < 0 ? -dl : dl);
                pdi = di; pdl = dl; run = 1;
            }
            at = i; last = v; changes++;
            if(out_len > 60000) break;
        }
        if(run > 1) printf("*%d", run);
        printf("\n");
        printf("L %d %d %s%lx\n", e, x->n - 1, mix(x->n - 1) < 0 ? "-" : "", (unsigned long)(mix(x->n - 1) < 0 ? -mix(x->n - 1) : mix(x->n - 1)));
        for(int i = 0; i < x->n && i < 200; i++)
            if(rram(0x40000 + 8 * i) & 0x40) { printf("A %d %d\n", e, i); break; }
        if(out_len > 2048) out_flush();
        continue;
        out_flush();
    }
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
