/* timing_suite: what instruction sequences cost on the console, by the SH-4's two
 * performance counters (docs/sh4-timing.md).
 *
 * Each scenario is a short instruction sequence, a "body" (bodies.S). The harness
 * builds a kernel in RAM,
 *
 *         sts   pr,r11
 *         clrt                    T = 0 on every pass (DT leaves it so on the later ones)
 *         [nop]                   only when the loop is to start at an address = 2 mod 4
 *   loop: body, R times
 *         dt    r8
 *         bt    done
 *         jmp   @r12              r12 = loop
 *         nop
 *   done: lds   r11,pr
 *         rts
 *         nop
 *
 * and runs it N times round with interrupts off, between a start and a stop of both
 * counters (ts_run). It does so for both alignments of the loop and for R and 2R copies:
 * the difference between the two is N * R copies of the body in steady state, with the
 * loop's own instructions, the call and the counter overhead cancelled.
 *
 * Counter 1 always counts CPU cycles (mode 0x23); counter 2 takes each mode of `modes`
 * in turn, one run each. Every run is of warmed code and data. Before those, three runs
 * of code just flushed from the I-cache ("cold") give the cost of instruction misses.
 * Interrupts stay off from the first run of a kernel to its last: a KOS interrupt between
 * two runs evicts cache lines, and the next run then pays for them (the first capture
 * showed that as 20 to 190 cycles of spread on a third of the kernels).
 *
 * One line per kernel:
 *   TS <name> a<0|2> L<body length> R<copies> N<passes> e=<cycles, least of the runs>
 *      j=<most - least> <mode>=<count>... | cold e=<cycles> 08=<count> 24=<count> 21=<count>
 * with every number decimal and the modes in hex as PMCR takes them (KOS's dc/perfctr.h
 * names them). `TSR` lines give the registers that set the timing up.
 *
 * The lines go to /pc<HIL_OUT_DIR>/timing_out.txt, a batch of scenarios at a time (two
 * thousand lines through dcload's console stalled the first run a quarter of the way).
 *
 * A file /pc<HIL_OUT_DIR>/filter.txt, if there is one, narrows the run: it lists name
 * prefixes, and only scenarios beginning with one of them run. The probes of special.S
 * then run only if it also lists `+specials`.
 *
 *   hil/timing_suite.sh [prefix...]   builds, runs, leaves hil/out/timing_suite/timing_out.txt
 */
#include <kos.h>
#include <dc/perfctr.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define HIL_STR2(x) #x
#define HIL_STR(x) HIL_STR2(x)
#define HIL_OUT_DIR HIL_STR(HIL_OUT_DIR_RAW)

/* Output: collected here, appended to the file every so often. */
static char out_buf[96 * 1024];
static size_t out_len;
static void out_flush(void) {
    if(!out_len)
        return;
    FILE *f = fopen("/pc" HIL_OUT_DIR "/timing_out.txt", "ab");
    if(f) {
        fwrite(out_buf, 1, out_len, f);
        fclose(f);
    }
    else
        printf("TS! cannot open /pc%s/timing_out.txt\n", HIL_OUT_DIR);
    out_len = 0;
}
static void out(const char *line) {
    size_t n = strlen(line);
    if(out_len + n + 1 > sizeof out_buf)
        out_flush();
    memcpy(out_buf + out_len, line, n);
    out_buf[out_len + n] = '\n';
    out_len += n + 1;
}

/* The filter: prefixes, each ending in a 0; empty when everything runs. */
static char filter[1024];
static size_t filter_len;
static void filter_load(void) {
    FILE *f = fopen("/pc" HIL_OUT_DIR "/filter.txt", "rb");
    if(!f)
        return;
    filter_len = fread(filter, 1, sizeof filter - 1, f);
    fclose(f);
    for(size_t i = 0; i < filter_len; i++)
        if(filter[i] == ' ' || filter[i] == '\n' || filter[i] == '\r' || filter[i] == '\t')
            filter[i] = 0;
    filter[filter_len] = 0;
}
static int wanted(const char *name) {
    if(!filter_len)
        return 1;
    for(size_t i = 0; i < filter_len; i += strlen(filter + i) + 1)
        if(filter[i] && !strncmp(name, filter + i, strlen(filter + i)))
            return 1;
    return 0;
}

#define R16(a) (*(volatile uint16_t *)(uintptr_t)(a))
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))

/* Kernel memory: 12 MB into RAM, clear of KOS's image, heap and stack (cache_suite uses
 * the page below). Written through P2, run from P1. */
#define CODE_P1  0x8CC02000u
#define CODE_P2  0xACC02000u
#define CODE_MAX 0x1000u
/* The e_* scenarios' exception vectors: the handler (VBR + 0x100) lands on I-cache
 * entry 120, clear of a kernel of up to 3.8 KB at entry 0 on. */
#define VEC_P1   0x8CC04E00u
#define VEC_P2   0xACC04E00u

static inline uint32_t get_vbr(void) {
    uint32_t v;
    __asm__ volatile("stc vbr,%0" : "=r"(v));
    return v;
}
static inline void set_vbr(uint32_t v) {
    __asm__ volatile("ldc %0,vbr" : : "r"(v));
}

struct desc {
    const char *name;
    const uint16_t *start, *end;
    uint32_t reps, n, flags, r9, r10;
};
extern struct desc ts_desc_begin[], ts_desc_end[];
#define F_SQ     1u
#define F_DOUBLE 2u
#define F_WALK   4u
#define F_FPVAR  8u
#define F_INTVAR 16u
#define F_VEC    32u
#define F_VEC4   64u
#define F_VEC16  128u
#define F_VECADD 256u
#define F_VECADV 512u
#define F_FPUEXC 1024u
#define F_WT     2048u
#define F_SQTA   4096u
#define F_P2CODE 8192u
#define F_ANYVEC (F_VEC | F_VEC4 | F_VEC16 | F_VECADD | F_VECADV)

struct ctx {
    uint32_t kernel, loop, n, r9, r10, pm1, pm2, fpscr;
    uint32_t r[8];
    uint32_t xf[16], fr[16];
    uint32_t vec;                       /* not the trampoline's: run() swaps VBR for it */
};
void ts_run(struct ctx *c);
void ts_set_ccr(uint32_t v);

static uint32_t buf_a[64] __attribute__((aligned(32)));
static uint32_t buf_b[64] __attribute__((aligned(32)));
uint8_t ts_walk[1 << 20] __attribute__((aligned(32)));

static const uint8_t modes[] = { 0x23, 0x13, 0x14, 0x27, 0x28, 0x29, 0x24, 0x25, 0x10, 0x11, 0x0e, 0x0f };
#define NMODES (sizeof(modes) / sizeof(modes[0]))

/* Build the kernel; returns its size in bytes, or 0 if it does not fit. */
static uint32_t emit(const struct desc *d, uint32_t reps, int align, uint32_t *loop) {
    uint32_t len = (uint32_t)(d->end - d->start);
    if((len * reps + 10) * 2 > CODE_MAX)
        return 0;
    volatile uint16_t *p = (volatile uint16_t *)CODE_P2;
    uint32_t i = 0;
    p[i++] = 0x0B2A;                    /* sts pr,r11 */
    p[i++] = 0x0008;                    /* clrt */
    if(align == 2)
        p[i++] = 0x0009;                /* nop: the loop then starts at 2 mod 4 */
    *loop = CODE_P1 + 2 * i;
    for(uint32_t r = 0; r < reps; r++)
        for(uint32_t k = 0; k < len; k++)
            p[i++] = d->start[k];
    p[i++] = 0x4810;                    /* dt r8 */
    p[i++] = 0x8901;                    /* bt done */
    p[i++] = 0x4C2B;                    /* jmp @r12 */
    p[i++] = 0x0009;                    /* nop */
    p[i++] = 0x4B2A;                    /* done: lds r11,pr */
    p[i++] = 0x000B;                    /* rts */
    p[i++] = 0x0009;                    /* nop */
    icache_sync_range(CODE_P1, 2 * i);
    return 2 * i;
}

static void setup(struct ctx *c, const struct desc *d, uint32_t loop) {
    c->kernel = CODE_P1;
    c->loop = loop;
    if(d->flags & F_P2CODE) {                           /* the kernel runs uncached */
        c->kernel |= 0x20000000;
        c->loop |= 0x20000000;
    }
    c->n = d->n;
    c->r9 = d->r9 ? d->r9 : (uint32_t)&buf_a[8];
    c->r10 = d->r10 ? d->r10 : (uint32_t)&buf_b[8];
    c->fpscr = d->flags & F_DOUBLE ? 0x000C0001 : 0x00040001;
    for(int i = 0; i < 8; i++)
        c->r[i] = i;                                    /* r0 = 0: BRAF R0 goes to the next instruction */
    for(int i = 0; i < 16; i++) {
        c->xf[i] = 0x3E800000;                          /* 0.25: FTRV leaves a vector of ones as it is */
        c->fr[i] = d->flags & F_DOUBLE ? (i & 1 ? 0 : 0x3FF00000) : 0x3F800000;   /* 1.0 */
    }
    if(d->flags & F_FPVAR) {
        /* Operands with full mantissas: 3.1415927 in FR0/DR0, 1.7 and the like elsewhere.
         * Chains run off to zero, infinity or denormals as they go. */
        for(int i = 0; i < 16; i++)
            c->fr[i] = d->flags & F_DOUBLE ? (i & 1 ? 0x54442D18 + 0x01234567 * i : 0x3FFB3333 + 0x00010203 * i)
                                           : 0x3FD9999A + 0x00030507 * i;
        c->fr[0] = d->flags & F_DOUBLE ? 0x400921FB : 0x40490FDB;
    }
    if(d->flags & F_FPUEXC) {
        c->fpscr |= 1 << 10;                            /* enable division by zero */
        c->fr[0] = 0;
    }
    if(d->flags & F_INTVAR)
        for(int i = 1; i < 8; i++)
            c->r[i] = 0x9E3779B9u * i;
}

/* One run; the two counts. */
static void run(struct ctx *c, uint32_t m1, uint32_t m2, uint32_t *c1, uint32_t *c2) {
    for(int i = 0; i < 64; i++) {
        buf_a[i] = 0x100 + i;
        buf_b[i] = 0x200 + i;
    }
    buf_a[8] = (uint32_t)&buf_a[8];                     /* MOV.L @R9,R9 stays where it is */
    buf_a[10] = c->fpscr;                               /* for LDS.L @Rm+,FPSCR */
    c->pm1 = m1;
    c->pm2 = m2;
    irq_mask_t old = irq_disable();
    __asm__ volatile("stc sr,%0" : "=r"(buf_a[11]));
    uint32_t vbr = get_vbr();
    if(c->vec)
        set_vbr(VEC_P1);
    ts_run(c);
    set_vbr(vbr);
    irq_restore(old);
    *c1 = R32(0xFF100008);
    *c2 = R32(0xFF100010);
    if(R32(0xFF100004) | R32(0xFF10000C))
        out("TS! counter overflow");
}

static void kernel(const struct desc *d, uint32_t reps, int align) {
    struct ctx c;
    uint32_t loop, size = emit(d, reps, align, &loop);
    char line[512];
    int o = snprintf(line, sizeof line, "TS %s a%d L%u R%u N%u", d->name, align, (unsigned)(d->end - d->start),
                     (unsigned)reps, (unsigned)d->n);
    if(!size) {
        strcat(line, " too-long");
        out(line);
        return;
    }
    setup(&c, d, loop);
    c.vec = d->flags & F_ANYVEC;
    if(c.vec) {
        volatile uint16_t *h = (volatile uint16_t *)(VEC_P2 + 0x100);
        uint32_t i = 0;
        if(d->flags & F_VEC4)
            for(int k = 0; k < 4; k++)
                h[i++] = 0x0009;
        if(d->flags & (F_VEC16 | F_VECADD))
            for(int k = 0; k < 16; k++)
                h[i++] = d->flags & F_VECADD ? 0x321C : 0x0009;     /* add r1,r2 (bank 1's) or nop */
        if(d->flags & F_VECADV) {
            h[i++] = 0x0042;                            /* stc spc,r0 */
            h[i++] = 0x7002;                            /* add #2,r0 */
            h[i++] = 0x404E;                            /* ldc r0,spc */
        }
        h[i++] = 0x002B;                                /* rte */
        h[i++] = 0x0009;                                /* nop */
        icache_sync_range(VEC_P1 + 0x100, 2 * i);
    }
    void (*set_ccr)(uint32_t) = (void (*)(uint32_t))((uint32_t)ts_set_ccr | 0xA0000000);
    uint32_t ccr = R32(0xFF00001C);
    if(d->flags & F_WT)
        set_ccr(ccr & ~4u);                             /* CB = 0: P1 writes through */
    if(d->flags & F_SQ) {
        R32(0xFF000038) = 0x0C;                         /* QACR0, QACR1: area 3 (RAM) */
        R32(0xFF00003C) = 0x0C;
    }
    if(d->flags & F_SQTA) {
        R32(0xFF000038) = 0x10;                         /* area 4: the tile accelerator's input */
        R32(0xFF00003C) = 0x10;
    }
    irq_mask_t irq = irq_disable();
    uint32_t cold[3][2] = {{0}};
    static const uint8_t cold_modes[3] = { 0x08, 0x24, 0x21 };
    uint32_t e, v;
    if(!(d->flags & F_WALK)) {
        for(int k = 0; k < 3; k++) {
            icache_sync_range(CODE_P1, size);
            run(&c, 0x23, cold_modes[k], &cold[k][0], &cold[k][1]);
        }
    }
    run(&c, 0x23, 0x23, &e, &v);                        /* warm up */
    uint32_t lo = 0xFFFFFFFF, hi = 0, val[NMODES];
    for(unsigned k = 0; k < NMODES; k++) {
        run(&c, 0x23, modes[k], &e, &val[k]);
        if(e < lo) lo = e;
        if(e > hi) hi = e;
    }
    if(d->flags & F_WT)
        set_ccr(ccr);
    irq_restore(irq);
    o += snprintf(line + o, sizeof line - o, " e=%lu j=%lu", (unsigned long)lo, (unsigned long)(hi - lo));
    for(unsigned k = 0; k < NMODES; k++)
        o += snprintf(line + o, sizeof line - o, " %02x=%lu", modes[k], (unsigned long)val[k]);
    if(!(d->flags & F_WALK))
        o += snprintf(line + o, sizeof line - o, " | cold e=%lu 08=%lu 24=%lu 21=%lu", (unsigned long)cold[0][0],
                      (unsigned long)cold[0][1], (unsigned long)cold[1][1], (unsigned long)cold[2][1]);
    out(line);
}

/* ----- the probes of special.S --------------------------------------------------- */
struct irq {
    uint32_t k, delay, mode, pm2;
    const uint16_t *sled;
    uint32_t tcr, scratch;
};
static uint32_t irq_tcr = 0x20;                        /* TCR1 for the probes: UNIE, Pck/4 */
void ts_irq_seq(struct irq *q);
void ts_bus(uint32_t *buf, uint32_t addr, uint32_t n);
extern const uint16_t ts_sled_add[], ts_sled_addnop[], ts_sled_nopadd[], ts_sled_stc[], ts_sled_mull[],
    ts_sled_fdiv[], ts_sled_ld[], ts_sled_bra[], ts_sled_ldadd[], ts_sled_st[], ts_sled_stadd[];
volatile uint32_t ts_irq_out[4];                       /* SPC, R2, TCNT1 in the handler; in: its delay */
static uint32_t samples[2 * 1024] __attribute__((aligned(32)));

static void irq_probe_on(const char *name, const uint16_t *sled, uint32_t k, uint32_t delay, uint32_t mode,
                         uint32_t pm2) {
    struct irq q = { k, delay, mode, pm2, sled, irq_tcr, 0 };
    char line[160];
    irq_mask_t old = irq_disable();
    /* Three runs, the last the one that counts (ts_irq_seq). The whole sled goes into
     * the I-cache first: a run that waits for the timer on cold code gets less far than
     * the measured one will. */
    ts_irq_seq(&q);
    uint32_t e = R32(0xFF100008), c2 = R32(0xFF100010);
    irq_restore(old);
    uint32_t spc = ts_irq_out[0];
    snprintf(line, sizeof line, "TSI %s mode=%lu k=%lu d=%lu h=%lu spc=%08lx i=%ld r2=%lu e=%lu past=%lu %02lx=%lu", name,
             (unsigned long)mode, (unsigned long)k, (unsigned long)delay, (unsigned long)ts_irq_out[3], (unsigned long)spc,
             (long)(spc - (uint32_t)sled) / 2, (unsigned long)ts_irq_out[1], (unsigned long)e,
             (unsigned long)(0xFFFFFFFFu - ts_irq_out[2]), (unsigned long)pm2, (unsigned long)c2);
    out(line);
}

static void irq_probe(uint32_t k, uint32_t delay, uint32_t mode, uint32_t pm2) {
    irq_probe_on("add", ts_sled_add, k, delay, mode, pm2);
}

/* n reads of addr; the cycles each took, as the commonest value and every other one
 * with its index and the refresh counter at the time. */
static void bus_probe(const char *name, uint32_t addr) {
    const uint32_t n = 1024;
    char line[1024];
    for(uint32_t i = 0; i < 2 * n; i++)
        samples[i] = 0;                                 /* in the cache before the run */
    irq_mask_t old = irq_disable();
    R16(0xFF000084) = 0x0023;
    R16(0xFF000084) = 0x2023;
    R16(0xFF000084) = 0xC023;
    ts_bus(samples, addr, n);
    irq_restore(old);
    uint32_t best = 0, bestn = 0;
    for(uint32_t i = 1; i < 64; i++) {                  /* the mode, from the first few */
        uint32_t d = samples[2 * i] - samples[2 * i - 2], c = 0;
        for(uint32_t j = 1; j < 64; j++)
            c += samples[2 * j] - samples[2 * j - 2] == d;
        if(c > bestn) {
            bestn = c;
            best = d;
        }
    }
    int o = snprintf(line, sizeof line, "TSB %s addr=%08lx n=%lu usual=%lu rtcnt0=%lu other", name,
                     (unsigned long)addr, (unsigned long)n, (unsigned long)best, (unsigned long)(samples[1] & 0xFF));
    uint32_t shown = 0;
    for(uint32_t i = 1; i < n && shown < 40; i++) {
        uint32_t d = samples[2 * i] - samples[2 * i - 2];
        if(d != best) {
            o += snprintf(line + o, sizeof line - o, " %lu:%lu:%lu", (unsigned long)i, (unsigned long)d,
                          (unsigned long)(samples[2 * i + 1] & 0xFF));
            shown++;
        }
    }
    out(line);
}

/* The cycle count at each of 300 changes of the scanline counter. */
static void video_probe(void) {
    char line[96];
    irq_mask_t old = irq_disable();
    R16(0xFF000084) = 0x0023;
    R16(0xFF000084) = 0x2023;
    R16(0xFF000084) = 0xC023;
    uint32_t last = R32(0xA05F810C) & 0x3FF;
    for(uint32_t i = 0; i < 300; i++) {
        uint32_t s;
        do
            s = R32(0xA05F810C) & 0x3FF;
        while(s == last);
        samples[2 * i] = R32(0xFF100008);
        samples[2 * i + 1] = s;
        last = s;
    }
    irq_restore(old);
    for(uint32_t i = 0; i < 300; i++) {
        snprintf(line, sizeof line, "TSV %lu t=%lu line=%lu", (unsigned long)i, (unsigned long)samples[2 * i],
                 (unsigned long)samples[2 * i + 1]);
        out(line);
    }
}

/* The cycle count at the start of each of 120 frames (line 0 coming round). */
static void frame_probe(void) {
    char line[96];
    irq_mask_t old = irq_disable();
    R16(0xFF000084) = 0x0023;
    R16(0xFF000084) = 0x2023;
    R16(0xFF000084) = 0xC023;
    for(uint32_t i = 0; i < 120; i++) {
        while((R32(0xA05F810C) & 0x3FF) < 8)
            ;
        while((R32(0xA05F810C) & 0x3FF) >= 8)
            ;
        samples[2 * i] = R32(0xFF100008);
        samples[2 * i + 1] = R32(0xFF100004);
    }
    irq_restore(old);
    for(uint32_t i = 0; i < 120; i++) {
        snprintf(line, sizeof line, "TSF %lu t=%lu hi=%lu", (unsigned long)i, (unsigned long)samples[2 * i],
                 (unsigned long)samples[2 * i + 1]);
        out(line);
    }
}

/* Instruction-cache misses that happen every time: blocks of code 8 KB apart share a
 * cache line, so going from one to the other always fills it. Each block is some NOPs
 * and a jump to the next; the last counts the loop. Run with the far blocks in
 * conflict (c=1) and moved two lines on (c=0, no misses), 256 and 512 times round. */
struct jblk {
    uint16_t off;                       /* from CODE_P1; 0x2000 and up conflicts with 0 and up */
    uint8_t pre;                        /* NOPs before the jump */
};

static void jump_probe(const char *name, const struct jblk *b, int nb) {
    if(!wanted(name))
        return;
    static const uint8_t jm[] = { 0x24, 0x08, 0x13, 0x21, 0x25, 0x14 };
    char line[256];
    for(int conflict = 1; conflict >= 0; conflict--) {
        struct desc d = { 0 };
        struct ctx c;
        setup(&c, &d, 0);
        c.vec = 0;
        volatile uint16_t *p = (volatile uint16_t *)CODE_P2;
        p[0] = 0x0B2A;                  /* sts pr,r11 */
        p[1] = 0x0008;                  /* clrt */
        p[2] = 0x412B;                  /* jmp @r1 */
        p[3] = 0x0009;
        icache_sync_range(CODE_P1, 8);
        for(int i = 0; i < nb; i++) {
            uint32_t off = b[i].off + (b[i].off >= 0x2000 && !conflict ? 0x40 : 0);
            c.r[1 + i] = CODE_P1 + off;
            p = (volatile uint16_t *)(CODE_P2 + off);
            uint32_t k = 0;
            for(int j = 0; j < b[i].pre; j++)
                p[k++] = 0x0009;
            if(i < nb - 1) {
                p[k++] = 0x402B | (2 + i) << 8;         /* jmp @r(2+i) */
                p[k++] = 0x0009;
            }
            else {
                p[k++] = 0x4810;                        /* dt r8 */
                p[k++] = 0x8901;                        /* bt done */
                p[k++] = 0x412B;                        /* jmp @r1 */
                p[k++] = 0x0009;
                p[k++] = 0x4B2A;                        /* done: lds r11,pr */
                p[k++] = 0x000B;                        /* rts */
                p[k++] = 0x0009;
            }
            icache_sync_range(CODE_P1 + off, 2 * k);
        }
        c.kernel = CODE_P1;
        for(uint32_t n = 256; n <= 512; n *= 2) {
            c.n = n;
            uint32_t e, v;
            run(&c, 0x23, 0x23, &e, &v);
            int o = snprintf(line, sizeof line, "TSJ %s c=%d N=%lu", name, conflict, (unsigned long)n);
            run(&c, 0x23, 0x23, &e, &v);
            o += snprintf(line + o, sizeof line - o, " e=%lu", (unsigned long)e);
            for(unsigned m = 0; m < sizeof jm; m++) {
                run(&c, 0x23, jm[m], &e, &v);
                o += snprintf(line + o, sizeof line - o, " %02x=%lu", jm[m], (unsigned long)v);
            }
            out(line);
        }
    }
}

static void jump_probes(void) {
    char name[32];
    /* The target's place in the line, and how much of the line is run after it. */
    static const uint8_t at[] = { 0, 2, 4, 8, 16, 24 };
    for(unsigned a = 0; a < sizeof at; a++) {
        struct jblk b[2] = { { 0x100 + at[a], 0 }, { 0x2100 + at[a], 0 } };
        snprintf(name, sizeof name, "j_at%d", at[a]);
        jump_probe(name, b, 2);
    }
    static const uint8_t pre[] = { 1, 2, 3, 4, 6, 8, 12, 16, 20, 28 };
    for(unsigned a = 0; a < sizeof pre; a++) {
        struct jblk b[2] = { { 0x100, pre[a] }, { 0x2100, pre[a] } };
        snprintf(name, sizeof name, "j_pre%d", pre[a]);    /* 16 and up run on into the next line */
        jump_probe(name, b, 2);
    }
    /* Two misses in each row: the second finds its row open. */
    static const struct jblk chain[4] = { { 0x100, 0 }, { 0x180, 0 }, { 0x2100, 0 }, { 0x2180, 0 } };
    jump_probe("j_chain", chain, 4);
    static const struct jblk chain4[4] = { { 0x100, 4 }, { 0x180, 4 }, { 0x2100, 4 }, { 0x2180, 4 } };
    jump_probe("j_chain_pre4", chain4, 4);
    /* One conflict only: the near block is hit, the far ones miss each other. */
    static const struct jblk far2[3] = { { 0x100, 0 }, { 0x2200, 0 }, { 0x4200, 0 } };
    jump_probe("j_far2", far2, 3);
    out_flush();
}

static void specials(void) {
    static const uint8_t ks[] = { 1, 2, 3, 4, 5, 8, 16, 32, 64 };
    for(unsigned a = 0; a < sizeof ks; a++)
        irq_probe(ks[a], 0, 0, 0x13);
    for(uint32_t k = 2; k <= 64; k *= 4)                /* every phase of the start against the prescaler */
        for(uint32_t d = 0; d < 16; d++)
            irq_probe(k, d, 0, 0x13);
    for(int rep = 0; rep < 4; rep++)
        irq_probe(4, 0, 0, 0x13);
    static const uint8_t pm[] = { 0x13, 0x14, 0x08, 0x24, 0x25, 0x27, 0x28, 0x16, 0x0e, 0x21 };
    for(unsigned a = 0; a < sizeof pm; a++) {           /* what the long sled's extra cycles are */
        irq_probe(64, 0, 0, pm[a]);
        irq_probe(8, 0, 0, pm[a]);
    }
    for(unsigned a = 0; a < sizeof ks; a++)
        irq_probe(ks[a], 0, 1, 0x13);
    /* How long after the underflow the handler runs, awake and from SLEEP: TCNT1 read
     * after 0 to 15 passes of a 3-cycle delay in the handler. The count it reads steps
     * up where the delay crosses a tick, which places the handler to 3 cycles. */
    for(uint32_t mode = 0; mode < 2; mode++)
        for(uint32_t h = 0; h < 16; h++) {
            ts_irq_out[3] = h;
            irq_probe(8, 0, mode, 0x13);
        }
    ts_irq_out[3] = 0;
    /* Where it lands in other code: every phase, on each sled. */
    static const struct {
        const char *name;
        const uint16_t *sled;
    } sleds[] = { { "addnop", ts_sled_addnop }, { "nopadd", ts_sled_nopadd }, { "stc", ts_sled_stc },
                  { "mull", ts_sled_mull }, { "fdiv", ts_sled_fdiv }, { "ld", ts_sled_ld },
                  { "bra", ts_sled_bra }, { "ldadd", ts_sled_ldadd }, { "st", ts_sled_st },
                  { "stadd", ts_sled_stadd } };
    for(unsigned a = 0; a < sizeof sleds / sizeof sleds[0]; a++)
        for(uint32_t d = 0; d < 16; d++)
            irq_probe_on(sleds[a].name, sleds[a].sled, 8, d, 0, 0x13);
    /* The slower prescalers: is the start's delay a fixed time or a count of theirs? */
    irq_tcr = 0x21;                                     /* Pck/16: 64 cycles a count */
    for(uint32_t d = 0; d < 24; d++)
        irq_probe_on("add16", ts_sled_add, 1, d, 0, 0x13);
    for(uint32_t d = 0; d < 4; d++)
        irq_probe_on("add16", ts_sled_add, 4, d, 0, 0x13);
    irq_tcr = 0x22;                                     /* Pck/64: 256 cycles a count */
    for(uint32_t d = 0; d < 24; d++)
        irq_probe_on("add64", ts_sled_add, 1, d, 0, 0x13);
    irq_tcr = 0x20;
    out_flush();
    bus_probe("cached", (uint32_t)&buf_a[8]);
    bus_probe("ram_p2", (uint32_t)ts_walk + 0x20000000);
    bus_probe("ram_p2", (uint32_t)ts_walk + 0x20000000);
    bus_probe("holly", 0xA05F8000);
    bus_probe("vram32", 0xA5400000);
    bus_probe("vram64", 0xA4400000);
    bus_probe("rom", 0xA0000000);
    video_probe();
    frame_probe();
    out_flush();
}

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    char line[512];
    snprintf(line, sizeof line, "TSR ccr=%08lx fpscr=%08lx frqcr=%04x bcr1=%08lx bcr2=%04x wcr1=%08lx wcr2=%08lx wcr3=%08lx mcr=%08lx "
           "pcr=%04x rtcsr=%04x rtcor=%04x pmcr1=%04x pmcr2=%04x",
           (unsigned long)R32(0xFF00001C), (unsigned long)__builtin_sh_get_fpscr(), R16(0xFFC00000),
           (unsigned long)R32(0xFF800000), R16(0xFF800004), (unsigned long)R32(0xFF800008),
           (unsigned long)R32(0xFF80000C), (unsigned long)R32(0xFF800010), (unsigned long)R32(0xFF800014),
           R16(0xFF800018), R16(0xFF80001C), R16(0xFF800024), R16(0xFF000084), R16(0xFF000088));
    out(line);
    memset(ts_walk, 0, sizeof ts_walk);
    filter_load();

    /* The counters themselves: the same empty kernel many times, and counter 1 against
     * counter 2 in the same mode and in the other clock (PMCR bit 8). */
    {
        struct ctx c;
        uint32_t loop, a, b;
        emit(&ts_desc_begin[0], 1, 0, &loop);
        setup(&c, &ts_desc_begin[0], loop);
        run(&c, 0x23, 0x23, &a, &b);
        for(int k = 0; k < 16; k++) {
            run(&c, 0x23, 0x23, &a, &b);
            snprintf(line, sizeof line, "TSC same k=%d c1=%lu c2=%lu", k, (unsigned long)a, (unsigned long)b);
            out(line);
        }
        for(uint32_t n = 1; n <= 4096; n *= 4) {
            c.n = n;
            run(&c, 0x23, 0x123, &a, &b);
            snprintf(line, sizeof line, "TSC clock n=%lu cpu=%lu ratio=%lu", (unsigned long)n, (unsigned long)a, (unsigned long)b);
            out(line);
        }
    }

    if(wanted("+specials")) {
        specials();
        printf("TS specials done\n");
    }
    jump_probes();
    for(const struct desc *d = ts_desc_begin; d < ts_desc_end; d++) {
        if(!wanted(d->name))
            continue;
        for(int align = 0; align <= 2; align += 2) {
            kernel(d, d->reps, align);
            kernel(d, 2 * d->reps, align);
        }
        if((d - ts_desc_begin) % 64 == 63) {
            out_flush();
            printf("TS at %d of %d\n", (int)(d - ts_desc_begin) + 1, (int)(ts_desc_end - ts_desc_begin));
        }
    }
    snprintf(line, sizeof line, "TS done %d", (int)(ts_desc_end - ts_desc_begin));
    out(line);
    out_flush();
    printf("%s\n", line);
    perf_cntr_timer_enable();
    return 0;
}
