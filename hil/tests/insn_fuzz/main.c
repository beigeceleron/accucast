/* insn_fuzz: runs refdiff's hardware cases on the console and writes what the
 * hardware did.
 *
 *   refdiff --emit hil/out/insn_fuzz ...        (on the host: cases.bin, template_hw.bin, ours.bin)
 *   hil/insn_fuzz.sh                            (builds, uploads, runs this, compares)
 *
 * The template (refsim/template_hw.bin) is copied to uncached RAM at 0xACE00000
 * and every case runs there with interrupts off, so there is no cache to keep
 * coherent with the test code the case itself rewrites. Each case's 472-byte
 * result (r0-r14, PR, MAC, GBR, SR flags, FPSCR, FPUL, both FP banks, the scratch
 * buffer) is appended to hw.bin as soon as its chunk finishes, so a case that
 * hangs the console loses only its own chunk; refdiff --compare names the first
 * missing result.
 */
#include <kos.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define HIL_STR_(x) #x
#define HIL_STR(x) HIL_STR_(x)
#define HIL_OUT_DIR HIL_STR(HIL_OUT_DIR_RAW)

#define TEXT_ADDR  0xACE00000u
#define CASE_ADDR  0xACE10000u
#define OUT_ADDR   0xACE10400u
#define CASE_BYTES 728u
#define OUT_BYTES  472u
#define CHUNK      64u

extern void hil_call_case(uint32_t run_addr);
uint32_t hil_save[64] __attribute__((aligned(32)));

static uint8_t cbuf[CHUNK * CASE_BYTES] __attribute__((aligned(32)));
static uint8_t obuf[CHUNK * OUT_BYTES] __attribute__((aligned(32)));
static uint8_t tbuf[4096];

static void copy_to_uncached(uint32_t dst, const void *src, size_t n) {
    volatile uint32_t *d = (volatile uint32_t *)(uintptr_t)dst;
    const uint32_t *s = (const uint32_t *)src;
    for(size_t i = 0; i < (n + 3) / 4; i++)
        d[i] = s[i];
}

static void copy_from_uncached(void *dst, uint32_t src, size_t n) {
    const volatile uint32_t *s = (const volatile uint32_t *)(uintptr_t)src;
    uint32_t *d = (uint32_t *)dst;
    for(size_t i = 0; i < n / 4; i++)
        d[i] = s[i];
}

static file_t open_in(const char *name) {
    char path[512];
    snprintf(path, sizeof(path), "/pc%s/%s", HIL_OUT_DIR, name);
    return fs_open(path, O_RDONLY);
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    file_t t = open_in("template_hw.bin");
    file_t c = open_in("cases.bin");
    if(t < 0 || c < 0) {
        printf("HIL: error: cannot open template_hw.bin / cases.bin in %s\n", HIL_OUT_DIR);
        return 1;
    }
    ssize_t tn = fs_read(t, tbuf, sizeof(tbuf));
    fs_close(t);
    size_t total = fs_total(c);
    size_t ncases = total / CASE_BYTES;
    char path[512];
    snprintf(path, sizeof(path), "/pc%s/hw.bin", HIL_OUT_DIR);
    file_t o = fs_open(path, O_WRONLY | O_CREAT | O_TRUNC);
    if(tn <= 0 || o < 0) {
        printf("HIL: error: template (%d bytes) or hw.bin (%d)\n", (int)tn, (int)o);
        return 1;
    }
    printf("HIL: insn_fuzz %u cases, template %d bytes\n", (unsigned)ncases, (int)tn);

    irq_disable();
    copy_to_uncached(TEXT_ADDR, tbuf, (size_t)tn);
    for(size_t base = 0; base < ncases; base += CHUNK) {
        size_t n = ncases - base < CHUNK ? ncases - base : CHUNK;
        fs_seek(c, base * CASE_BYTES, SEEK_SET);
        if(fs_read(c, cbuf, n * CASE_BYTES) != (ssize_t)(n * CASE_BYTES)) {
            printf("HIL: error: short read of cases at %u\n", (unsigned)base);
            return 1;
        }
        for(size_t i = 0; i < n; i++) {
            copy_to_uncached(CASE_ADDR, cbuf + i * CASE_BYTES, CASE_BYTES);
            hil_call_case(TEXT_ADDR);
            copy_from_uncached(obuf + i * OUT_BYTES, OUT_ADDR, OUT_BYTES);
        }
        if(fs_write(o, obuf, n * OUT_BYTES) != (ssize_t)(n * OUT_BYTES)) {
            printf("HIL: error: write of hw.bin failed at %u\n", (unsigned)base);
            return 1;
        }
        if((base / CHUNK) % 16 == 0)
            printf("HIL: chunk %u/%u\n", (unsigned)(base / CHUNK), (unsigned)((ncases + CHUNK - 1) / CHUNK));
    }
    fs_close(c);
    fs_close(o);
    printf("HIL: done\n");
    return 0;
}
