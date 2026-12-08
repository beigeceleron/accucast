/* arm_fuzz: the AICA's sound CPU (ARM7DI) one instruction at a time.
 *
 * The SH-4 holds the ARM in reset (0x00702C00 bit 0) and writes into sound RAM a fixed
 * harness, one test instruction at ARM address 0x200, a CPSR and r0-r14 to start from,
 * and a 1088-byte scratch pattern at 0x3E00-0x423F that loads and stores are aimed at.
 * It releases the ARM, which takes the reset vector, loads the CPSR (MSR CPSR_all) and
 * r0-r14, runs the instruction, stores r0, the CPSR (MRS) and r1-r14 and raises a flag;
 * every exception vector stores its r14 in a slot of its own and joins that path (so
 * after an exception the CPSR, r13 and r14 are the exception mode's). Then the ARM is
 * held in reset again and the SH-4 reads the results. Interrupts stay masked and SCIEB
 * is 0 throughout.
 *
 * Harness (ARM addresses): vectors at 0x00-0x1C; exception k (1-7) at 0xC0+8k:
 * STR r14,[pc,#..] to 0x900+4k, B 0x204; start at 0x100: LDR r0,=CPSR in (0x800),
 * MSR CPSR_all,r0, LDR r0,=0x840, LDMIA r0,{r0-r14}, B 0x200; after the test at 0x204:
 * STR r0 -> 0x880, MRS r0,CPSR, STR r0 -> 0x884, LDR r0,=0x888, STMIA r0,{r1-r14},
 * MOV r1,#1, STR r1,[r0,#0x40] (0x8C8), B . -- all hand-encoded below.
 *
 * Instructions come from a fixed pseudo-random sequence, by class (data processing,
 * multiplies and the long-multiply encodings, SWP, the halfword-transfer encodings,
 * single and block transfers, MRS/MSR, branches to 0x204, BX, SWI, coprocessor and
 * undefined encodings); registers that address memory are pointed into the scratch
 * area, a BX's target is 0x204, and no load writes the PC.
 *
 *   A <n> <insn> <cpsr in> o <r0..r14> <cpsr> x <k>:<r14 of exception k>... m <addr>:<word>...
 *   (m: scratch words that changed; "hang" if no flag after 20000 polls)
 *   B <what> <value>   ARM reads of other addresses (the memory map from the ARM's side)
 * Written to hil/out/arm_fuzz/arm_fuzz.txt (dc-tool-ip with its default /pc root).
 */
#include <kos.h>
#include <dc/spu.h>
#include <stdio.h>

#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define REG(off) (0xA0700000u + (off))
#define ARAM(a) (0xA0800000u + (a))
#define FFST R32(0xA05F688Cu)

static char out_buf[3 * 1024 * 1024];
static int out_len;
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
/* The results go to a file through dcload (/pc<HIL_OUT_DIR>/arm_fuzz.txt): its console
 * takes about 1 KB a second, its file writes far more. */
#define HIL_STR_(x) #x
#define HIL_STR(x) HIL_STR_(x)
/* make OBSERVE="-DFROM=a -DTO=b": run only tests a-b (the generator still steps through
 * the rest), and after each a U line, the user bank's r13 and r14 as an STMIA r0,{r13,r14}^
 * stores them. */
#ifdef FROM
#define OUT_NAME "arm_fuzz_observe.txt"
#else
#define OUT_NAME "arm_fuzz.txt"
#endif
#undef printf
static void out_flush(void) {
    file_t f = fs_open("/pc" HIL_STR(HIL_OUT_DIR_RAW) "/" OUT_NAME, O_WRONLY | O_CREAT | O_TRUNC);
    if(f < 0) { printf("A error: cannot open the output file\n"); return; }
    ssize_t n = fs_write(f, out_buf, out_len);
    fs_close(f);
    printf("A wrote %d of %d bytes\n", (int)n, out_len);
    out_len = 0;
}
#define printf(...) (out_len += snprintf(out_buf + out_len, sizeof out_buf - out_len, __VA_ARGS__))
static int nwr;
static void drain(void) { while(FFST & 0x31) {} nwr = 0; }
static void wr(uint32_t a, uint32_t v) { if(++nwr > 6) drain(); R32(ARAM(a)) = v; }
static uint32_t rd(uint32_t a) { drain(); return R32(ARAM(a)); }

static uint32_t seed = 0x2468ACE1u;
static uint32_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed; }

#define SCRATCH 0x3E00u
#define SCRATCH_WORDS 272u
static uint32_t pattern(uint32_t i) { return 0x9E3779B9u * (i + 1) ^ (i << 24); }

static void harness(void) {
    static const uint32_t vec[8] = { 0xEA00003E, 0xEA00002D, 0xEA00002E, 0xEA00002F, 0xEA000030, 0xEA000031, 0xEA000032, 0xEA000033 };
    for(int i = 0; i < 8; i++) wr(4 * i, vec[i]);
    for(int k = 0; k < 8; k++) {
        wr(0xC0 + 8 * k, 0xE58FE000u | (0x838u - 4u * k)); /* STR r14,[pc,#..] -> 0x900+4k */
        wr(0xC4 + 8 * k, 0xEA000000u | (0x4Eu - 2u * k)); /* B 0x204 */
    }
    wr(0x100, 0xE59F06F8); /* LDR r0,[pc,#0x6F8]  (0x800: CPSR in) */
    wr(0x104, 0xE129F000); /* MSR CPSR_all,r0 */
    wr(0x108, 0xE59F06F4); /* LDR r0,[pc,#0x6F4]  (0x804: 0x840) */
    wr(0x10C, 0xE8907FFF); /* LDMIA r0,{r0-r14} */
    wr(0x110, 0xEA00003A); /* B 0x200 */
    wr(0x204, 0xE58F0674); /* STR r0,[pc,#0x674] -> 0x880 */
    wr(0x208, 0xE10F0000); /* MRS r0,CPSR */
    wr(0x20C, 0xE58F0670); /* STR r0,[pc,#0x670] -> 0x884 */
    wr(0x210, 0xE59F05F0); /* LDR r0,[pc,#0x5F0]  (0x808: 0x888) */
    wr(0x214, 0xE8807FFE); /* STMIA r0,{r1-r14} */
    wr(0x218, 0xE3A01001); /* MOV r1,#1 */
    wr(0x21C, 0xE5801040); /* STR r1,[r0,#0x40] -> 0x8C8 */
    wr(0x220, 0xEAFFFFFE); /* B . */
    wr(0x804, 0x840);
    wr(0x808, 0x888);
    for(uint32_t i = 0; i < SCRATCH_WORDS; i++) wr(SCRATCH + 4 * i, pattern(i));
    drain();
}

static void arm_reset(int hold) {
    drain();
    uint32_t v = R32(REG(0x2C00));
    R32(REG(0x2C00)) = (v & ~1u) | (hold ? 1u : 0u);
    drain();
}

static uint32_t sp_addr(void) { return 0x4000u + (rnd() & 0x3C); } /* 0x4000-0x403C */

static uint32_t gen(uint32_t r[15], uint32_t *cpsr) {
    uint32_t c = rnd() % 16; /* condition; 15 is NV on ARMv3 */
    if(rnd() % 4) c = 14;
    uint32_t cc = c << 28, x = rnd(), insn;
    int cls = rnd() % 20;
    int rn = (x >> 16) & 15, rd = (x >> 12) & 15, rm = x & 15;
    switch(cls) {
        default: /* data processing: immediate, register shifted by an immediate or a register */
            insn = cc | (x & 0x03FFFFFF);
            if(!(insn & (1 << 25)) && (insn & 0x90) == 0x90) insn &= ~0x80u; /* not the multiply/extra space */
            if(((insn >> 12) & 15) == 15) insn &= ~(1u << 12); /* Rd is not the PC */
            if(((insn >> 23) & 3) == 2 && !(insn & (1 << 20))) insn |= 1 << 20; /* TST..CMN with S, not MRS/MSR */
            break;
        case 10: /* MUL, MLA */
            insn = cc | (x & 0x003FFF0F) | 0x90;
            if(((insn >> 16) & 15) == 15) insn &= ~(1u << 16);
            break;
        case 11: /* the long multiply encodings (ARMv3M and later) */
            insn = cc | 0x00800090 | (x & 0x007FFF0F);
            break;
        case 12: /* SWP, SWPB */
            insn = cc | 0x01000090 | (x & 0x00400000) | (x & 0x0000F00F);
            insn = (insn & ~0x000F0000u) | (uint32_t)((rn == 15 ? 1 : rn) << 16);
            if(((insn >> 12) & 15) == 15) insn &= ~(1u << 12);
            r[(insn >> 16) & 15] = sp_addr();
            break;
        case 13: /* the halfword and signed transfer encodings (ARMv4) */
            insn = cc | (x & 0x01F0F000) | 0x90 | (((x >> 5) % 3 + 1) << 5) | (x & 0x0F);
            if(insn & (1 << 22)) insn = (insn & ~0x0F0Fu) | ((x >> 8) & 0x0F0F & 0x0303);
            insn = (insn & ~0x000F0000u) | (uint32_t)((rn == 15 ? 2 : rn) << 16);
            if(((insn >> 12) & 15) == 15) insn &= ~(1u << 12);
            if(!(insn & (1 << 22))) r[insn & 15] = (rnd() & 0x1E);
            r[(insn >> 16) & 15] = sp_addr();
            break;
        case 14: case 15: /* LDR, STR, LDRB, STRB */
            insn = cc | 0x04000000 | (x & 0x01F0F000);
            if(x & (1 << 25)) { /* register offset, shifted by 1-2 (no RRX: it could set bit 31) */
                insn |= (1 << 25) | ((rnd() % 2 + 1) << 7) | (rnd() & 0x60) | rm;
            }
            else insn |= rnd() & 0x7F;
            insn = (insn & ~0x000F0000u) | (uint32_t)((rn == 15 ? 3 : rn) << 16);
            if(((insn >> 12) & 15) == 15 && (insn & (1 << 20))) insn &= ~(1u << 12);
            if(insn & (1 << 25)) r[insn & 15] = rnd() & 0x3F;
            r[(insn >> 16) & 15] = sp_addr();
            break;
        case 16: /* LDM, STM */
            insn = cc | 0x08000000 | (x & 0x01F00000) | (rnd() & 0xFFFF);
            insn = (insn & ~0x000F0000u) | (uint32_t)((rn == 15 ? 4 : rn) << 16);
            if(insn & (1 << 20)) insn &= ~0x8000u;
            if(!(insn & 0xFFFF)) insn |= 1u << (rnd() % 15);
            r[(insn >> 16) & 15] = sp_addr();
            break;
        case 17: /* MRS, MSR (register and immediate) */
            switch(rnd() % 4) {
                case 0: insn = cc | 0x010F0000 | (x & 0x00400000) | (rd == 15 ? 0 : rd) << 12; break;
                case 1: insn = cc | 0x0120F000 | (x & 0x00400000) | (x & 0x000F0000) | rm; break;
                case 2: insn = cc | 0x0320F000 | (x & 0x00400000) | (x & 0x000F0000) | (rnd() & 0xFFF); break;
                default: insn = cc | 0x0128F000 | rm; break; /* CPSR_flg */
            }
            break;
        case 18: /* B, BL to 0x204; BX (ARMv4T) to 0x204 */
            switch(rnd() % 3) {
                case 0: insn = cc | 0x0AFFFFFF; break;
                case 1: insn = cc | 0x0BFFFFFF; break;
                default: insn = cc | 0x012FFF10 | rm; r[rm] = 0x204 | (rnd() & 1); break;
            }
            break;
        case 19: /* SWI, coprocessor, undefined */
            switch(rnd() % 3) {
                case 0: insn = cc | 0x0F000000 | (x & 0xFFFFFF); break;
                case 1: insn = cc | 0x0C000000 | (x & 0x03FFFFFF); if((insn & 0x0E000000) != 0x0C000000 && (insn & 0x0F000000) != 0x0E000000) insn &= ~0x02000000u; break;
                default: insn = cc | 0x06000010 | (x & 0x01FFFFEF); break;
            }
            break;
    }
    /* CPSR: random flags, SVC mode, IRQ and FIQ masked. */
    *cpsr = (rnd() & 0xF0000000u) | 0xD3;
    return insn;
}

static int is_store_class(uint32_t i) { (void)i; return 1; }

int main(void) {
    spu_disable();
    R32(REG(0x289C)) = 0; drain();
    harness();
    int tests = 6000;
    for(int n = 0; n < tests; n++) {
        uint32_t r[15], cpsr;
        for(int i = 0; i < 15; i++) r[i] = rnd();
        uint32_t insn = gen(r, &cpsr);
#ifdef FROM
        if(n < FROM || n > TO) continue;
#endif
        wr(0x200, insn);
        wr(0x800, cpsr);
        for(int i = 0; i < 15; i++) wr(0x840 + 4 * i, r[i]);
        for(int k = 0; k < 8; k++) wr(0x900 + 4 * k, 0);
        wr(0x8C8, 0);
        arm_reset(0);
        int polls = 0;
        while(rd(0x8C8) != 1 && polls < 20000) polls++;
        arm_reset(1);
        printf("A %d %08lx %08lx", n, (unsigned long)insn, (unsigned long)cpsr);
        if(polls >= 20000) printf(" hang");
        printf(" o");
        printf(" %08lx", (unsigned long)rd(0x880));
        for(int i = 1; i < 15; i++) printf(" %08lx", (unsigned long)rd(0x888 + 4 * (i - 1)));
        printf(" %08lx x", (unsigned long)rd(0x884));
        for(int k = 0; k < 8; k++) {
            uint32_t v = rd(0x900 + 4 * k);
            if(v) printf(" %d:%08lx", k, (unsigned long)v);
        }
        printf(" m");
        if(is_store_class(insn))
            for(uint32_t i = 0; i < SCRATCH_WORDS; i++) {
                uint32_t v = rd(SCRATCH + 4 * i);
                if(v != pattern(i)) { printf(" %04lx:%08lx", (unsigned long)(SCRATCH + 4 * i), (unsigned long)v); wr(SCRATCH + 4 * i, pattern(i)); }
            }
        printf("\n");
#ifdef FROM
        wr(0x200, 0xE8C06000); /* STMIA r0,{r13,r14}^ */
        wr(0x800, 0xD3);
        for(int i = 0; i < 15; i++) wr(0x840 + 4 * i, i == 0 ? SCRATCH + 0x100 : 0);
        wr(0x8C8, 0);
        arm_reset(0);
        polls = 0;
        while(rd(0x8C8) != 1 && polls < 20000) polls++;
        arm_reset(1);
        printf("U %d %08lx %08lx\n", n, (unsigned long)rd(SCRATCH + 0x100), (unsigned long)rd(SCRATCH + 0x104));
        wr(SCRATCH + 0x100, pattern(0x40));
        wr(SCRATCH + 0x104, pattern(0x41));
#endif
        if(out_len > (int)sizeof out_buf - 4096) break;
    }
    /* The memory map from the ARM's side: LDR r1,[r0] for these r0. */
    static const uint32_t addrs[] = { 0x00003F00, 0x00203F00, 0x00403F00, 0x00603F00, 0x00803F00, 0x00800000, 0x00802800,
                                      0x00802808, 0x00802D00, 0x00802D04, 0x00808000, 0x00810000, 0x00A03F00, 0x00FFFFE8,
                                      0x01003F00, 0x80003F00, 0xFFFFFFE8 };
    for(unsigned i = 0; i < sizeof addrs / sizeof addrs[0]; i++) {
        uint32_t r[15];
        for(int j = 0; j < 15; j++) r[j] = 0;
        r[0] = addrs[i];
        wr(0x200, 0xE5901000); /* LDR r1,[r0] */
        wr(0x800, 0xD3);
        for(int j = 0; j < 15; j++) wr(0x840 + 4 * j, r[j]);
        for(int k = 0; k < 8; k++) wr(0x900 + 4 * k, 0);
        wr(0x8C8, 0);
        arm_reset(0);
        int polls = 0;
        while(rd(0x8C8) != 1 && polls < 20000) polls++;
        arm_reset(1);
        printf("B %08lx %08lx", (unsigned long)addrs[i], (unsigned long)rd(0x888));
        for(int k = 0; k < 8; k++) { uint32_t v = rd(0x900 + 4 * k); if(v) printf(" x%d:%08lx", k, (unsigned long)v); }
        printf("%s\n", polls >= 20000 ? " hang" : "");
    }
    printf("A done\n");
    out_flush();
    return 0;
}
