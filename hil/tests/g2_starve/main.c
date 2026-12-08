/* g2_starve: what an SH-4 read of sound RAM does when every sound RAM window of the AICA's
 * sample is booked (hil/tests/aica_starve: 64 slots playing and a DSP program reading on
 * all 64 odd steps; an SH-4 read then never returned and the console locked up). Does G2's
 * TR timeout cut it off, with the error interrupt masked?
 *  K <dsto> <trto> <iml2err> <iml4err> <iml6err>   as KOS left them
 *  A <label> <cycles> <value> <isterr bits 27-23>  one sound RAM read, timed by the TMU
 *  ("control": the DSP alone, half the windows free; "starved": every window booked; the
 *  error interrupts masked at every level, interrupts off, SB_G2TRTO 0xFF), printed after
 * it returns, with markers before. The sound CPU stays in reset. Ends by rebooting. */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define CYC R32(0xFF100008u)
#define ISTERR R32(0xA05F6908u)
#define IML2ERR R32(0xA05F6918u)
#define IML4ERR R32(0xA05F6928u)
#define IML6ERR R32(0xA05F6938u)
#define DSTO R32(0xA05F7890u)
#define TRTO R32(0xA05F7894u)

static void out(const char *s) { fwrite(s, 1, strlen(s), stdout); fflush(stdout); }
static void drain(void) {
    uint32_t c0 = CYC;
    while((FFST & 0x31) && CYC - c0 < (1u << 26)) {}
}
static int nwr;
static void w(uint32_t off, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(REG(off)) = v; }
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }

static void quiet(void) {
    for(int i = 0; i < 512; i++) w(0x3400 + 4 * i, 0);
    for(int s = 0; s < 64; s++) w(0x80 * s, 0);
    w(0, 0x8000);
    drain();
}
static void slots64(void) {
    static const uint16_t sl[18] = {0x0202, 0, 0, 0x0FFF, 0x001F, 0x0F1F, 0, 0, 0x0000, 0,
                                    0x0064, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1FF8, 0x1F1F, 0x1F1F};
    for(int s = 0; s < 64; s++) {
        for(int i = 1; i < 18; i++) w(0x80u * s + 4 * i, sl[i]);
        w(0x80u * s, 0x4202);
    }
    drain();
    w(0, 0xC202);
    drain();
}
static void dsp64(void) {
    for(int s = 0; s < 128; s++) for(int k = 0; k < 4; k++) w(0x3400 + 16 * s + 4 * k, 0);
    for(int i = 0; i < 64; i++) w(0x3408 + 16 * (2 * i + 1), 0xA000);
    drain();
}

static void timed_read(const char *label) {
    char b[160];
    snprintf(b, sizeof b, "M %s read\n", label); out(b);
    uint32_t i2 = IML2ERR, i4 = IML4ERR, i6 = IML6ERR, tr = TRTO;
    int old = irq_disable();
    IML2ERR = i2 & ~0x0F800000u; IML4ERR = i4 & ~0x0F800000u; IML6ERR = i6 & ~0x0F800000u;
    TRTO = 0xFF;
    ISTERR = 0x0F800000;
    drain();
    uint32_t c0 = CYC;
    uint32_t v = R32(ARAM(0x30000));
    uint32_t c1 = CYC;
    uint32_t e = ISTERR & 0x0F800000;
    ISTERR = 0x0F800000;
    TRTO = tr; IML2ERR = i2; IML4ERR = i4; IML6ERR = i6;
    irq_restore(old);
    snprintf(b, sizeof b, "A %s %lu %08lx %08lx\n", label, (unsigned long)(c1 - c0), (unsigned long)v, (unsigned long)e); out(b);
}

int main(void) {
    char b[160];
    spu_disable();
    drain();
    w(0x2804, 0x100000 >> 11);
    for(int i = 0; i < 64; i++) w(0x3200 + 4 * i, 0x100 * i);
    for(int i = 0; i < 128; i++) w(0x3000 + 4 * i, 0);
    for(uint32_t a = 0; a < 0x2000; a += 4) wr(0x20000 + a, 0x12345678);
    wr(0x30000, 0x13572468);
    drain();
    snprintf(b, sizeof b, "K %08lx %08lx %08lx %08lx %08lx\n", (unsigned long)DSTO, (unsigned long)TRTO,
             (unsigned long)IML2ERR, (unsigned long)IML4ERR, (unsigned long)IML6ERR); out(b);
    quiet();
    dsp64();
    thd_sleep(5);
    timed_read("control");
    out("M load\n");
    slots64();
    thd_sleep(5);
    timed_read("starved");
    quiet();
    out("T done\n");
    thd_sleep(500);
    arch_reboot();
    return 0;
}
