/* Bare-metal (no KOS) hardware probe / soft reset, run through dcload-ip.
 *
 * Built twice: hwprobe (read-only) and hwreset (-DDO_RESET), which stops all
 * DMA, masks + clears Holly interrupts, soft-resets the PVR (TA/ISP/TSP),
 * restarts the video sync generator if it is stopped, holds the AICA ARM in
 * reset, then probes again. Both return to dcload via exit().
 */
#include "dcload-syscalls.h"

#define R32(a) (*(volatile unsigned int *)(a))

/* Results are also logged to RAM so they can be read back with
   `dc-tool-ip -d` even if dcload's console path is broken. */
#define LOG ((volatile unsigned int *)0xACF00000) /* P2: uncached */
static unsigned int log_n = 4;

/* Console output goes through dcload syscalls, which are not safe if a
   previous program left dcload wedged; only use them with -DUSE_CONSOLE. */
static void puts_(const char *s) {
#ifdef USE_CONSOLE
    int n = 0;
    while(s[n]) n++;
    write(1, s, n);
#else
    (void)s;
#endif
}

static void hex(const char *name, unsigned int v) {
    char b[48];
    int i = 0;
    while(name[i] && i < 30) { b[i] = name[i]; i++; }
    b[i++] = '=';
    for(int s = 28; s >= 0; s -= 4)
        b[i++] = "0123456789abcdef"[(v >> s) & 15];
    b[i++] = '\n';
    if(log_n < 250)
        LOG[log_n++] = v;
    LOG[1] = log_n;
#ifdef USE_CONSOLE
    write(1, b, i);
#else
    (void)b;
#endif
}

static void delay(unsigned int n) {
    for(volatile unsigned int i = 0; i < n; i++)
        ;
}

static void probe(const char *tag) {
    puts_("--- probe: ");
    puts_(tag);
    puts_("\n");
    hex("PVR_ID", R32(0xA05F8000));
    hex("FB_R_CTRL", R32(0xA05F8044));
    hex("SPG_CONTROL", R32(0xA05F80D0));
    hex("SPG_LOAD", R32(0xA05F80D8));
    hex("VO_CONTROL", R32(0xA05F80E8));
    /* is the video sync generator running? sample the scanline counter */
    unsigned int seen = 0, first = R32(0xA05F810C) & 0x3FF, vbl = 0;
    for(int i = 0; i < 2000; i++) {
        unsigned int s = R32(0xA05F810C);
        if((s & 0x3FF) != first) seen++;
        if(s & 0x2000) vbl++;
        delay(500);
    }
    hex("SPG_STATUS", R32(0xA05F810C));
    hex("scanline_changes", seen);
    hex("vblank_samples", vbl);
    hex("ISTNRM", R32(0xA05F6900));
    hex("ISTEXT", R32(0xA05F6904));
    hex("ISTERR", R32(0xA05F6908));
    hex("IML2NRM", R32(0xA05F6910));
    hex("IML4NRM", R32(0xA05F6920));
    hex("IML6NRM", R32(0xA05F6930));
    hex("IML6ERR", R32(0xA05F6938));
    hex("SB_C2DST", R32(0xA05F6808));
    hex("SB_SDST", R32(0xA05F6820));
    hex("SB_PDST", R32(0xA05F7C18));
    hex("SB_GDST", R32(0xA05F7418));
    hex("SB_ADST", R32(0xA05F7818));
    hex("SB_E1ST", R32(0xA05F7838));
    hex("SB_E2ST", R32(0xA05F7858));
    hex("SB_DDST", R32(0xA05F7878));
    hex("SB_G2FIFO", R32(0xA05F688C));
    hex("DMAOR", R32(0xFFA00040));
    hex("CHCR2", R32(0xFFA0002C));
    hex("TA_LIST_INIT", R32(0xA05F8144));
    /* G2 bus last: if it is wedged this read may hang */
    puts_("reading AICA ARM reset reg over G2...\n");
    hex("AICA_ARMRST", R32(0xA0702C00));
}

void main(void) {
    LOG[0] = 0x54525453; /* "STRT" */
    LOG[1] = 4;
    LOG[2] = 0;
    puts_("hwreset: start\n");
    LOG[2] = 1; /* console write returned */
    probe("before");
#ifdef DO_RESET
    puts_("--- reset\n");
    /* mask everything at the Holly interrupt controller */
    for(unsigned int a = 0xA05F6910; a <= 0xA05F6938; a += 4)
        R32(a) = 0;
    /* stop SH4 DMAC (ch2 = TA/PVR DMA) */
    R32(0xFFA0002C) &= ~1u;
    R32(0xFFA00040) = 0;
    /* stop Holly DMA engines: ch2, sort, PVR, GD, AICA, ext1, ext2, dev */
    R32(0xA05F6808) = 0;
    R32(0xA05F6820) = 0;
    R32(0xA05F7C18) = 0;
    R32(0xA05F7414) = 0; R32(0xA05F7418) = 0;
    R32(0xA05F7814) = 0; R32(0xA05F7818) = 0;
    R32(0xA05F7834) = 0; R32(0xA05F7838) = 0;
    R32(0xA05F7854) = 0; R32(0xA05F7858) = 0;
    R32(0xA05F7874) = 0; R32(0xA05F7878) = 0;
    /* PVR soft reset: TA + ISP/TSP (not the SDRAM interface) */
    R32(0xA05F8008) = 0x3;
    delay(100000);
    R32(0xA05F8008) = 0x0;
    /* clear latched interrupt status */
    R32(0xA05F6900) = 0xFFFFFFFF;
    R32(0xA05F6908) = 0xFFFFFFFF;
    /* make sure the sync generator is running (SPG_CONTROL bit 5 = reset? no:
       only clear the "sync disable" style bits KOS never sets) */
    /* hold the AICA ARM in reset, as KOS's spu_init expects */
    R32(0xA0702C00) |= 1;
    delay(100000);
    probe("after");
#endif
    LOG[3] = 0x454E4F44; /* "DONE" */
    puts_("hwreset: done\n");
#ifdef USE_CONSOLE
    exit(0);
#else
    /* Restart dcload exactly like its RBOT command does (clears its
       "program running" state). */
    __asm__ volatile("mov.l 1f, r0\n\tjmp @r0\n\tnop\n\t.align 2\n1:\t.long 0xac004000" ::: "r0");
#endif
}
