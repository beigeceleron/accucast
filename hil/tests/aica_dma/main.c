/* aica_dma: the AICA's own DMA between sound RAM and its register block (DMEA, DRGA,
 * DLG, DDIR, DGATE, DEXE: 0x2880-0x288C), the sound CPU held. Targets stay in MADRS
 * (0x3200-0x32FC, 16 bits kept) and COEF (0x3000-0x31FC, 0xFFF8 kept) and sound RAM at
 * 0x20000, so nothing sounds and the DSP's program (MPRO) is not touched.
 * Before each X line MADRS entry i is 0x7700 + i, and sound RAM word i at 0x20000 is
 * (0xC000 + i) << 16 | (0x5A00 + i) (dir 0) or 0xFFFFFFFF (dir 1).
 *
 *  X <dir> <gate> <n> <dexe> <mcipd> <cycles> <w0> .. <w(n+2)>
 *     one DMA of DLG = n << 2: dexe is 0x288C read at once after the start, mcipd the
 *     DMA-end bits (4) of MCIPD after, cycles from the start's issue to DEXE seen 0
 *     (polled), then what the destination holds from its first word on: MADRS entries
 *     (dir 0) or sound RAM words (dir 1).
 *  Y <n> <rep> <rise>
 *     cycles from the start's issue to ISTEXT bit 1 (MCIEB = bit 4), dir 0 into COEF.
 *  Z <off> <word>  a DMA from the registers at 0x2800 (48 words) to sound RAM.
 *  W <what> <word> ...   address wrap and DLG = 0 (dir 1 only).
 *  C <i> <coef>    COEF entries after the Y lines' DMAs (written 0x5A00 + i).
 *  P <n> <d> <rep> <rise>
 *     phase: at d cycles after a sample edge is seen (ISTEXT, MCIEB = bit 10), a DMA of n
 *     words into COEF starts; rise as in Y (MCIEB = bit 4 from the start).
 *  R <what> <d> <issue> <done> <value>
 *     an SH-4 access during a 128-word DMA into COEF started at a sample edge seen + 600:
 *     issued at d cycles after the edge was seen (issue, the cycle it went out, likewise),
 *     done when it returned (reads) or SB_FFST showed it gone (writes), from the edge too.
 *     what: 0 read 0x2800, 1 read sound RAM 0x30000 (0x13572468), 2 write MADRS 5
 *     (0x1234; value: MADRS 5 read after the DMA), 3 write sound RAM 0x30004.
 *  O <dsto> <trto> <what> <issue> <done> <value> <isterr>
 *     as R at d = 2000 (what 0, 1), with SB_G2DSTO/SB_G2TRTO set as given (restored
 *     after), and SB_ISTERR's bits 27-23 after (cleared).
 *  V <off> <size> <d> <issue> <done> <value>
 *     with SB_G2TRTO at 0x7FF (no timeout; restored after): a read of <size> bytes at
 *     register <off> (or sound RAM 0x30000 for off 0x30000) during a 128-word DMA into
 *     COEF started at a sample edge seen + 600, issued d after the edge; as R.
 *  Q <cycle> <value>   0x288C polled through a DMA of 128 words (after the start has
 *                      drained), each value seen and the cycle it was first seen at.
 * `make OBSERVE=-DONLY_READS` builds one that prints the V lines alone (-DFLUSH_EACH sends
 * each O line as it is made). Output goes in 2 KB pieces: one large dcload console write
 * stopped after 6 KB. Ends by rebooting the console.
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)
#define ISTEXT R32(0xA05F6904u)
#define CYC R32(0xFF100008u)

static char out_buf[196608];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))

/* Sent in pieces: one large dcload console write stalled the link. */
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
static void w(uint32_t off, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(REG(off)) = v; }
static void wram(uint32_t a, uint32_t v) { if(++nwr > 6) { drain(); nwr = 0; } R32(ARAM(a)) = v; }
static uint32_t r(uint32_t off) { drain(); nwr = 0; return R32(REG(off)); }
static uint32_t rram(uint32_t a) { drain(); nwr = 0; return R32(ARAM(a)); }

#define BASE 0x20000u
static void ram_pattern(int n) { for(int i = 0; i < n; i++) wram(BASE + 4 * i, (0xC000u + i) << 16 | (0x5A00 + i)); drain(); }
static void ram_fill(int n, uint32_t v) { for(int i = 0; i < n; i++) wram(BASE + 4 * i, v); drain(); }
static void madrs(uint32_t v0, int step) { for(int i = 0; i < 64; i++) w(0x3200 + 4 * i, v0 + step * i); drain(); }

/* Sets the addresses (DMEA, DRGA with DGATE) and starts with 0x288C; the start's issue cycle. */
static uint32_t dma(uint32_t mea, uint32_t rga, int gate, int dir, uint32_t dlg) {
    w(0x2880, (mea >> 16 & 0x7F) << 9);
    w(0x2884, mea & 0xFFFC);
    w(0x2888, (gate ? 0x8000 : 0) | (rga & 0x7FFC));
    w(0x28BC, 0x10);
    drain();
    uint32_t c = CYC;
    R32(REG(0x288C)) = (dir ? 0x8000 : 0) | (dlg & 0x7FFC) | 1;
    return c;
}
static uint32_t wait_done(uint32_t c0) {
    uint32_t c;
    while((R32(REG(0x288C)) & 1) && (c = CYC) - c0 < (1u << 25)) {}
    return CYC - c0;
}

static void x(int dir, int gate, int n) {
    madrs(0x7700, 1);
    if(dir) ram_fill(n + 3, 0xFFFFFFFFu);
    else ram_pattern(n + 3);
    int old = irq_disable();
    uint32_t c0 = dma(BASE, 0x3200, gate, dir, n << 2);
    uint32_t dexe = R32(REG(0x288C));
    uint32_t cyc = wait_done(c0);
    irq_restore(old);
    uint32_t pd = r(0x28B8) & 0x10;
    printf("X %d %d %d %04lx %lx %lu", dir, gate, n, (unsigned long)dexe, (unsigned long)pd, (unsigned long)cyc);
    for(int i = 0; i < n + 3 && i < 70; i++)
        printf(" %lx", (unsigned long)(dir ? rram(BASE + 4 * i) : r(0x3200 + 4 * i)));
    printf("\n");
}

static void y(void) {
    static const int ns[] = {1, 2, 4, 8, 16, 32, 64, 128};
    ram_pattern(128);
    w(0x28B4, 0); drain();
    for(int rep = 0; rep < 3; rep++)
        for(int i = 0; i < 8; i++) {
            int old = irq_disable();
            w(0x28BC, 0x7FF); drain();
            w(0x28B4, 0x10); drain();
            uint32_t c0 = dma(BASE, 0x3000, 0, 0, ns[i] << 2), c;
            while(!(ISTEXT & 2) && (c = CYC) - c0 < (1u << 25)) {}
            uint32_t rise = CYC - c0;
            w(0x28B4, 0); drain();
            irq_restore(old);
            printf("Y %d %d %lu\n", ns[i], rep, (unsigned long)rise);
        }
    w(0x28BC, 0x7FF); drain();
}

static void z(void) {
    ram_fill(48, 0xFFFFFFFFu);
    uint32_t c0 = dma(BASE, 0x2800, 0, 1, 48 << 2);
    wait_done(c0);
    for(int i = 0; i < 48; i++) printf("Z %x %lx\n", 0x2800 + 4 * i, (unsigned long)rram(BASE + 4 * i));
}

static void wraps(void) {
    /* DMEA near the top of the 2 MB: does it go on into 0x000000 (or 0x200000's mirror)? */
    madrs(0x7700, 1);
    uint32_t save[4];
    for(int i = 0; i < 4; i++) save[i] = rram(4 * i);
    for(int i = 0; i < 4; i++) wram(0x1FFFF8 + 4 * i, 0x11111111u * (i + 1));
    drain();
    uint32_t c0 = dma(0x1FFFF8, 0x3200, 0, 1, 4 << 2);
    wait_done(c0);
    printf("W top");
    printf(" %lx %lx", (unsigned long)rram(0x1FFFF8), (unsigned long)rram(0x1FFFFC));
    for(int i = 0; i < 4; i++) printf(" %lx", (unsigned long)rram(4 * i));
    printf("\n");
    for(int i = 0; i < 4; i++) wram(4 * i, save[i]);
    drain();
    /* DLG = 0, registers to sound RAM: how many words come. */
    for(int i = 0; i < 0x2010; i++) wram(0x40000 + 4 * i, 0xEEEEEEEEu);
    drain();
    c0 = dma(0x40000, 0x3200, 0, 1, 0);
    uint32_t cyc = wait_done(c0);
    int last = -1;
    for(int i = 0; i < 0x2010; i++) if(rram(0x40000 + 4 * i) != 0xEEEEEEEEu) last = i;
    printf("W dlg0 %lu %d %lx %lx\n", (unsigned long)cyc, last + 1, (unsigned long)rram(0x40000), (unsigned long)rram(0x40000 + 4 * 63));
}

static void phase(void) {
    static const int ns[] = {1, 8, 64};
    ram_pattern(128);
    for(int ni = 0; ni < 3; ni++)
        for(int rep = 0; rep < 2; rep++)
            for(int d = 0; d < 4800; d += 150) {
                int old = irq_disable();
                w(0x28B4, 0); drain();
                w(0x28BC, 0x7FF); drain();
                w(0x28B4, 0x400); drain();
                uint32_t e, c;
                uint32_t c0 = CYC;
                while(!(ISTEXT & 2) && CYC - c0 < (1u << 25)) {}
                w(0x28BC, 0x400); drain();
                while((ISTEXT & 2) && CYC - c0 < (1u << 25)) {}
                while(!(ISTEXT & 2) && CYC - c0 < (1u << 25)) {}
                e = CYC;
                w(0x28B4, 0x10);
                w(0x2880, 0);
                w(0x2884, BASE & 0xFFFC);
                w(0x2888, 0x3000);
                w(0x28BC, 0x7FF);
                drain();
                while(CYC - e < (uint32_t)d) {}
                uint32_t s0 = CYC;
                R32(REG(0x288C)) = (ns[ni] << 2) | 1;
                while(!(ISTEXT & 2) && (c = CYC) - s0 < (1u << 25)) {}
                uint32_t rise = CYC - s0;
                irq_restore(old);
                printf("P %d %lu %d %lu\n", ns[ni], (unsigned long)(s0 - e), rep, (unsigned long)rise);
            }
    w(0x28B4, 0); drain();
    w(0x28BC, 0x7FF); drain();
}

static uint32_t edge_seen(void) {
    w(0x28B4, 0); drain();
    w(0x28BC, 0x7FF); drain();
    w(0x28B4, 0x400); drain();
    uint32_t c0 = CYC;
    while(!(ISTEXT & 2) && CYC - c0 < (1u << 25)) {}
    w(0x28BC, 0x400); drain();
    while((ISTEXT & 2) && CYC - c0 < (1u << 25)) {}
    while(!(ISTEXT & 2) && CYC - c0 < (1u << 25)) {}
    return CYC;
}

static void during(void) {
    ram_pattern(128);
    for(int what = 0; what < 4; what++)
        for(int d = 900; d < 6000; d += 150) {
            wram(0x30000, 0x13572468); wram(0x30004, 0); w(0x3214, 0); drain();
            int old = irq_disable();
            uint32_t e = edge_seen();
            w(0x28B4, 0);
            w(0x2880, 0);
            w(0x2884, BASE & 0xFFFC);
            w(0x2888, 0x3000);
            w(0x28BC, 0x7FF);
            drain();
            while(CYC - e < 600) {}
            R32(REG(0x288C)) = (128 << 2) | 1;
            drain();
            while(CYC - e < (uint32_t)d) {}
            uint32_t t1 = CYC, v = 0;
            switch(what) {
            case 0: v = R32(REG(0x2800)); break;
            case 1: v = R32(ARAM(0x30000)); break;
            case 2: R32(REG(0x3214)) = 0x1234; while((FFST & 0x31) && CYC - t1 < (1u << 25)) {} break;
            case 3: R32(ARAM(0x30004)) = 0x9ABC; while((FFST & 0x31) && CYC - t1 < (1u << 25)) {} break;
            }
            uint32_t t2 = CYC;
            while((R32(REG(0x288C)) & 1) && CYC - t2 < (1u << 25)) {}
            R32(0xA05F6908u) = 0x0F800000; /* the timed-out reads' error bits */
            irq_restore(old);
            if(what == 2) v = r(0x3214);
            if(what == 3) v = rram(0x30004);
            printf("R %d %d %lu %lu %08lx\n", what, d, (unsigned long)(t1 - e), (unsigned long)(t2 - e), (unsigned long)v);
        }
}

#define DSTO R32(0xA05F7890u)
#define TRTO R32(0xA05F7894u)
#define ISTERR R32(0xA05F6908u)
static void timeouts(void) {
    static const uint32_t to[][2] = {{0x3FF, 0x3FF}, {0x7FF, 0x7FF}, {0x3FF, 0x7FF}, {0x7FF, 0x3FF}, {0x1FF, 0x3FF}, {0x3FF, 0x1FF}, {0x1FF, 0x1FF}, {0x0FF, 0x0FF}};
    uint32_t ds0 = DSTO, tr0 = TRTO;
    ram_pattern(128);
    for(int i = 0; i < 8; i++)
        for(int what = 0; what < 2; what++) {
            wram(0x30000, 0x13572468); drain();
            int old = irq_disable();
            uint32_t e = edge_seen();
            w(0x28B4, 0);
            w(0x2880, 0);
            w(0x2884, BASE & 0xFFFC);
            w(0x2888, 0x3000);
            w(0x28BC, 0x7FF);
            drain();
            ISTERR = 0x0F800000;
            DSTO = to[i][0];
            TRTO = to[i][1];
            while(CYC - e < 600) {}
            R32(REG(0x288C)) = (128 << 2) | 1;
            drain();
            while(CYC - e < 2000) {}
            uint32_t t1 = CYC, v;
            v = what ? R32(ARAM(0x30000)) : R32(REG(0x2800));
            uint32_t t2 = CYC;
            uint32_t err = ISTERR & 0x0F800000;
            DSTO = ds0;
            TRTO = tr0;
            ISTERR = 0x0F800000;
            uint32_t c3 = CYC;
            while((R32(REG(0x288C)) & 1) && CYC - c3 < (1u << 25)) {}
            irq_restore(old);
            printf("O %lx %lx %d %lu %lu %08lx %08lx\n", (unsigned long)to[i][0], (unsigned long)to[i][1], what,
                   (unsigned long)(t1 - e), (unsigned long)(t2 - e), (unsigned long)v, (unsigned long)err);
#ifdef FLUSH_EACH
            fwrite(out_buf, 1, out_len, stdout);
            fflush(stdout);
            out_len = 0;
#endif
        }
    printf("O was %lx %lx\n", (unsigned long)ds0, (unsigned long)tr0);
}

static void reads(void) {
    static const uint32_t offs[] = {0x2800, 0x288C, 0x28B8, 0x3214, 0x3000, 0x30000};
    uint32_t tr0 = TRTO;
    ram_pattern(128);
    for(int oi = 0; oi < 6; oi++)
        for(int size = 2; size <= 4; size += 2)
            for(int d = 1500; d <= 6000; d += 1500) {
                wram(0x30000, 0x13572468); w(0x3214, 0x4321); drain();
                int old = irq_disable();
                uint32_t e = edge_seen();
                w(0x28B4, 0);
                w(0x2880, 0);
                w(0x2884, BASE & 0xFFFC);
                w(0x2888, 0x3000);
                w(0x28BC, 0x7FF);
                drain();
                TRTO = 0x7FF;
                while(CYC - e < 600) {}
                R32(REG(0x288C)) = (128 << 2) | 1;
                drain();
                while(CYC - e < (uint32_t)d) {}
                uint32_t a = offs[oi] == 0x30000 ? ARAM(0x30000) : REG(offs[oi]);
                uint32_t t1 = CYC, v;
                v = size == 2 ? *(volatile uint16_t *)(uintptr_t)a : R32(a);
                uint32_t t2 = CYC;
                uint32_t c3 = CYC;
                while((R32(REG(0x288C)) & 1) && CYC - c3 < (1u << 25)) {}
                TRTO = tr0;
                ISTERR = 0x0F800000;
                irq_restore(old);
                printf("V %lx %d %d %lu %lu %08lx\n", (unsigned long)offs[oi], size, d, (unsigned long)(t1 - e),
                       (unsigned long)(t2 - e), (unsigned long)v);
            }
}

static void poll(void) {
    static uint32_t tv[64][2];
    int nv = 0;
    ram_pattern(128);
    int old = irq_disable();
    uint32_t c0 = dma(BASE, 0x3000, 0, 0, 128 << 2);
    drain();
    uint32_t last = 0xFFFFFFFF;
    while(CYC - c0 < 12000 && nv < 64) {
        uint32_t v = R32(REG(0x288C));
        uint32_t c = CYC;
        if(v != last) { tv[nv][0] = c - c0; tv[nv][1] = v; nv++; last = v; }
    }
    irq_restore(old);
    for(int i = 0; i < nv; i++) printf("Q %lu %08lx\n", (unsigned long)tv[i][0], (unsigned long)tv[i][1]);
    printf("Q scipd %lx mcipd %lx\n", (unsigned long)(r(0x28A0) & 0x10), (unsigned long)(r(0x28B8) & 0x10));
}

int main(void) {
    spu_disable();
    drain();
    uint32_t rst = R32(REG(0x2C00)) & ~1u;
    drain();
    w(0x2C00, rst | 1); drain();
    w(0x289C, 0); w(0x28B4, 0); drain();
#ifdef ONLY_READS
    reads();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
#endif
    printf("S %04lx %04lx\n", (unsigned long)r(0x2888), (unsigned long)r(0x288C));
    static const int ns[] = {1, 2, 3, 8, 64};
    for(int dir = 0; dir < 2; dir++)
        for(int gate = 0; gate < 2; gate++)
            for(int i = 0; i < 5; i++) x(dir, gate, ns[i]);
    y();
    for(int i = 0; i < 4; i++) printf("C %d %lx\n", i, (unsigned long)r(0x3000 + 4 * i));
    w(0x28A4, 0x10); drain();
    poll();
    phase();
    during();
    timeouts();
    reads();
    z();
    wraps();
    w(0x28BC, 0x7FF); drain();
    printf("T done\n");
    out_flush();
    thd_sleep(500);
    arch_reboot();
    return 0;
}
