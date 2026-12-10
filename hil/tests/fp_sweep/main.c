/* fp_sweep: runs one FPU instruction over a list of inputs on the console and writes
 * every result (plus the FPSCR it left), to see what the hardware really computes.
 *
 *   hil/fp_sweep.py emit  OP ...      writes sweep_in.bin
 *   hil/fp_sweep.sh                    builds, runs this on the console, writes sweep_out.bin
 *
 * sweep_in.bin  : u32 op, u32 count, u32 fpscr, then count inputs (op's input words each)
 * sweep_out.bin : count results (op's output words each; the last output word is FPSCR)
 *
 * op 0 FSCA   in: angle (low 16 bits of FPUL)            out: sin, cos, fpscr
 * op 1 FSRRA  in: float bits                             out: result, fpscr
 * op 2 FIPR   in: fv0[4], fv4[4] float bits              out: fr7, fpscr
 * op 3 FTRV   in: xmtrx[16] (xf0..15), fv0[4]            out: fv0[4], fpscr
 * op 4 FMAC   in: fr0, frm, frn                          out: result, fpscr
 * op 5 FTRC   in: float bits (FTRC FRm; PR = 0)           out: fpul, fpscr
 * op 6 FTRC   in: double hi, lo (FTRC DRm; fpscr has PR)  out: fpul, fpscr
 */
#include <kos.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define HIL_STR_(x) #x
#define HIL_STR(x) HIL_STR_(x)
#define HIL_OUT_DIR HIL_STR(HIL_OUT_DIR_RAW)

enum { FSCA, FSRRA, FIPR, FTRV, FMAC, FTRC_S, FTRC_D };
static const unsigned in_words[] = { 1, 1, 8, 20, 3, 1, 2 };
static const unsigned out_words[] = { 3, 2, 2, 5, 2, 2, 2 };

#define BATCH 2048
static uint32_t ibuf[BATCH * 20] __attribute__((aligned(32)));
static uint32_t obuf[BATCH * 5] __attribute__((aligned(32)));

static void do_fsca(const uint32_t *in, uint32_t *out, uint32_t fpscr) {
    uint32_t sv, fo;
    asm volatile("sts fpscr,%[sv]\n\t"
                 "lds %[fp],fpscr\n\t"
                 "lds %[in],fpul\n\t"
                 "fsca fpul,dr0\n\t"
                 "sts fpscr,%[fo]\n\t"
                 "lds %[sv],fpscr\n\t"
                 "fmov.s fr0,@%[p0]\n\t"
                 "fmov.s fr1,@%[p1]\n\t"
                 : [sv] "=&r"(sv), [fo] "=&r"(fo)
                 : [fp] "r"(fpscr), [in] "r"(in[0]), [p0] "r"(&out[0]), [p1] "r"(&out[1])
                 : "fr0", "fr1", "memory");
    out[2] = fo;
}

static void do_fsrra(const uint32_t *in, uint32_t *out, uint32_t fpscr) {
    uint32_t sv, fo;
    asm volatile("sts fpscr,%[sv]\n\t"
                 "lds %[fp],fpscr\n\t"
                 "fmov.s @%[pi],fr0\n\t"
                 "fsrra fr0\n\t"
                 "sts fpscr,%[fo]\n\t"
                 "lds %[sv],fpscr\n\t"
                 "fmov.s fr0,@%[po]\n\t"
                 : [sv] "=&r"(sv), [fo] "=&r"(fo)
                 : [fp] "r"(fpscr), [pi] "r"(in), [po] "r"(&out[0])
                 : "fr0", "memory");
    out[1] = fo;
}

static void do_fipr(const uint32_t *in, uint32_t *out, uint32_t fpscr) {
    uint32_t sv, fo;
    const uint32_t *p = in;
    asm volatile("sts fpscr,%[sv]\n\t"
                 "lds %[fp],fpscr\n\t"
                 "fmov.s @%[p]+,fr0\n\t"
                 "fmov.s @%[p]+,fr1\n\t"
                 "fmov.s @%[p]+,fr2\n\t"
                 "fmov.s @%[p]+,fr3\n\t"
                 "fmov.s @%[p]+,fr4\n\t"
                 "fmov.s @%[p]+,fr5\n\t"
                 "fmov.s @%[p]+,fr6\n\t"
                 "fmov.s @%[p]+,fr7\n\t"
                 "fipr fv0,fv4\n\t"
                 "sts fpscr,%[fo]\n\t"
                 "lds %[sv],fpscr\n\t"
                 "fmov.s fr7,@%[po]\n\t"
                 : [sv] "=&r"(sv), [fo] "=&r"(fo), [p] "+r"(p)
                 : [fp] "r"(fpscr), [po] "r"(&out[0])
                 : "fr0", "fr1", "fr2", "fr3", "fr4", "fr5", "fr6", "fr7", "memory");
    out[1] = fo;
}

/* FTRC FR0 (n = 1 word) or DR0 (FR0 = high word, FR1 = low; the fpscr given has PR). */
static void do_ftrc(const uint32_t *in, uint32_t *out, uint32_t fpscr, int dbl) {
    uint32_t sv, fo, r;
    uint32_t lo = dbl ? in[1] : 0;
    asm volatile("sts fpscr,%[sv]\n\t"
                 "lds %[z],fpscr\n\t"          /* PR = SZ = 0 for the loads */
                 "lds %[hi],fpul\n\t"
                 "fsts fpul,fr0\n\t"
                 "lds %[lo],fpul\n\t"
                 "fsts fpul,fr1\n\t"
                 "lds %[fp],fpscr\n\t"
                 "ftrc fr0,fpul\n\t"           /* with PR = 1 this is FTRC DR0 */
                 "sts fpscr,%[fo]\n\t"
                 "lds %[sv],fpscr\n\t"
                 "sts fpul,%[r]\n\t"
                 : [sv] "=&r"(sv), [fo] "=&r"(fo), [r] "=&r"(r)
                 : [z] "r"(fpscr & ~0x180000u), [fp] "r"(fpscr), [hi] "r"(in[0]), [lo] "r"(lo)
                 : "fr0", "fr1", "memory");
    out[0] = r;
    out[1] = fo;
}

static void do_fmac(const uint32_t *in, uint32_t *out, uint32_t fpscr) {
    uint32_t sv, fo;
    asm volatile("sts fpscr,%[sv]\n\t"
                 "lds %[fp],fpscr\n\t"
                 "fmov.s @%[pi],fr0\n\t"   /* fr0 */
                 "mov %[pi],r0\n\t"
                 "add #4,r0\n\t"
                 "fmov.s @r0,fr1\n\t"      /* frm */
                 "add #4,r0\n\t"
                 "fmov.s @r0,fr2\n\t"      /* frn (accumulator) */
                 "fmac fr0,fr1,fr2\n\t"
                 "sts fpscr,%[fo]\n\t"
                 "lds %[sv],fpscr\n\t"
                 "fmov.s fr2,@%[po]\n\t"
                 : [sv] "=&r"(sv), [fo] "=&r"(fo)
                 : [fp] "r"(fpscr), [pi] "r"(in), [po] "r"(&out[0])
                 : "r0", "fr0", "fr1", "fr2", "memory");
    out[1] = fo;
}

static void do_ftrv(const uint32_t *in, uint32_t *out, uint32_t fpscr) {
    uint32_t sv, fo;
    const uint32_t *p = in;
    uint32_t *po = out;
    /* xf0..xf15 are loaded into the back bank (FR = 1 for the loads), then fv0. */
    asm volatile("sts fpscr,%[sv]\n\t"
                 "lds %[fp],fpscr\n\t"
                 "frchg\n\t"
                 "fmov.s @%[p]+,fr0\n\t" "fmov.s @%[p]+,fr1\n\t" "fmov.s @%[p]+,fr2\n\t" "fmov.s @%[p]+,fr3\n\t"
                 "fmov.s @%[p]+,fr4\n\t" "fmov.s @%[p]+,fr5\n\t" "fmov.s @%[p]+,fr6\n\t" "fmov.s @%[p]+,fr7\n\t"
                 "fmov.s @%[p]+,fr8\n\t" "fmov.s @%[p]+,fr9\n\t" "fmov.s @%[p]+,fr10\n\t" "fmov.s @%[p]+,fr11\n\t"
                 "fmov.s @%[p]+,fr12\n\t" "fmov.s @%[p]+,fr13\n\t" "fmov.s @%[p]+,fr14\n\t" "fmov.s @%[p]+,fr15\n\t"
                 "frchg\n\t"
                 "fmov.s @%[p]+,fr0\n\t" "fmov.s @%[p]+,fr1\n\t" "fmov.s @%[p]+,fr2\n\t" "fmov.s @%[p]+,fr3\n\t"
                 "ftrv xmtrx,fv0\n\t"
                 "sts fpscr,%[fo]\n\t"
                 "lds %[sv],fpscr\n\t"
                 "add #16,%[po]\n\t"
                 "fmov.s fr3,@-%[po]\n\t" "fmov.s fr2,@-%[po]\n\t" "fmov.s fr1,@-%[po]\n\t" "fmov.s fr0,@-%[po]\n\t"
                 : [sv] "=&r"(sv), [fo] "=&r"(fo), [p] "+r"(p), [po] "+r"(po)
                 : [fp] "r"(fpscr)
                 : "fr0", "fr1", "fr2", "fr3", "fr4", "fr5", "fr6", "fr7", "fr8", "fr9", "fr10", "fr11",
                   "fr12", "fr13", "fr14", "fr15", "memory");
    out[4] = fo;
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    char path[512];
    snprintf(path, sizeof(path), "/pc%s/sweep_in.bin", HIL_OUT_DIR);
    file_t f = fs_open(path, O_RDONLY);
    if(f < 0) { printf("HIL: error: cannot open %s\n", path); return 1; }
    uint32_t hdr[3];
    if(fs_read(f, hdr, 12) != 12) { printf("HIL: error: short header\n"); return 1; }
    uint32_t op = hdr[0], count = hdr[1], fpscr = hdr[2];
    if(op > FTRC_D) { printf("HIL: error: bad op %u\n", (unsigned)op); return 1; }
    snprintf(path, sizeof(path), "/pc%s/sweep_out.bin", HIL_OUT_DIR);
    file_t o = fs_open(path, O_WRONLY | O_CREAT | O_TRUNC);
    if(o < 0) { printf("HIL: error: cannot create %s\n", path); return 1; }
    printf("HIL: fp_sweep op %u, %u inputs, fpscr %08x\n", (unsigned)op, (unsigned)count, (unsigned)fpscr);
    unsigned iw = in_words[op], ow = out_words[op];
    irq_disable();
    for(uint32_t base = 0; base < count; base += BATCH) {
        uint32_t n = count - base < BATCH ? count - base : BATCH;
        if(fs_read(f, ibuf, n * iw * 4) != (ssize_t)(n * iw * 4)) { printf("HIL: error: short read\n"); return 1; }
        for(uint32_t i = 0; i < n; i++) {
            const uint32_t *in = ibuf + i * iw;
            uint32_t *out = obuf + i * ow;
            switch(op) {
                case FSCA: do_fsca(in, out, fpscr); break;
                case FSRRA: do_fsrra(in, out, fpscr); break;
                case FIPR: do_fipr(in, out, fpscr); break;
                case FTRV: do_ftrv(in, out, fpscr); break;
                case FMAC: do_fmac(in, out, fpscr); break;
                case FTRC_S: do_ftrc(in, out, fpscr, 0); break;
                default: do_ftrc(in, out, fpscr, 1); break;
            }
        }
        if(fs_write(o, obuf, n * ow * 4) != (ssize_t)(n * ow * 4)) { printf("HIL: error: write failed\n"); return 1; }
        if((base / BATCH) % 8 == 0) printf("HIL: %u/%u\n", (unsigned)base, (unsigned)count);
    }
    fs_close(f);
    fs_close(o);
    printf("HIL: done\n");
    return 0;
}
