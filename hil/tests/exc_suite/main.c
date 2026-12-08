/* exc_suite: runs hil/exc/exc.bin's scenarios on the console and writes what the exception
 * handler recorded for each (hil/out/exc_suite/exc_out.txt). The model
 * (crates/accucast-core/examples/exc_suite_model.rs) prints the same lines.
 *
 *   hil/exc_suite.sh        builds, copies exc.bin/exc.list, runs, shows the result path
 *
 * The scenarios run from uncached RAM with KallistiOS's interrupts off and VBR pointing at
 * the vectors in exc.bin. The Holly interrupt masks, TMU2 and IPRA are saved and restored
 * around the whole run so nothing but a scenario's own timer can interrupt.
 */
#include <kos.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define HIL_STR_(x) #x
#define HIL_STR(x) HIL_STR_(x)
#define HIL_OUT_DIR HIL_STR(HIL_OUT_DIR_RAW)

#define BASE    0xACE00000u
#define STATE   0xACE10000u
#define RUN_FN  (BASE + 0x800u)
#ifndef SWEEP_FROM
#define SWEEP_FROM 0u
#endif
#ifndef SWEEP_TO
#define SWEEP_TO 0x20000u
#endif
#ifndef SWEEP_CHUNK
#define SWEEP_CHUNK 0x1000u
#endif
#define RECBUF  0xACE60000u
#ifndef ALIAS_CHUNK
#define ALIAS_CHUNK 0x100u   /* runs per chunk (64 KB of records at RECBUF): about 0.85 s, inside the 1.3 s watchdog */
#endif
#define STATE_WORDS 0x92   /* 0x248 bytes: the abort flag is the word at 0x244 */

#define REG32(a) (*(volatile uint32_t *)(a))
#define REG16(a) (*(volatile uint16_t *)(a))
#define REG8(a)  (*(volatile uint8_t *)(a))

static char out[96 * 1024];
static size_t outn;

static void put(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    outn += vsnprintf(out + outn, sizeof(out) - outn, fmt, ap);
    va_end(ap);
}

static size_t slurp(const char *name, void *buf, size_t max) {
    char path[512];
    snprintf(path, sizeof(path), "/pc%s/%s", HIL_OUT_DIR, name);
    file_t f = fs_open(path, O_RDONLY);
    if(f < 0) return 0;
    /* Read one byte more than fits: a file that fills the buffer is an error, not a
     * silent truncation (exc.bin outgrew an 8 KB buffer once, and everything past
     * 0x2000, the opcode sweep included, ran from whatever was in RAM). */
    ssize_t n = fs_read(f, buf, max + 1);
    fs_close(f);
    if(n > (ssize_t)max) {
        printf("HIL: error: %s is larger than its %u-byte buffer\n", name, (unsigned)max);
        return 0;
    }
    return n < 0 ? 0 : (size_t)n;
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    /* exc.bin goes to BASE and must end below STATE (BASE + 0x10000); one spare byte
     * each for slurp's overflow check. */
    static uint8_t bin[0x10000 + 1];
    static char list[0x4000 + 1];
    size_t bn = slurp("exc.bin", bin, sizeof(bin) - 1);
    size_t ln = slurp("exc.list", list, sizeof(list) - 1);
    if(!bn || !ln) { printf("HIL: error: cannot read exc.bin / exc.list in %s\n", HIL_OUT_DIR); return 1; }
    list[ln] = 0;

    irq_disable();
    /* Holly interrupt masks off (IML2/4/6 NRM, EXT, ERR), remembered for the end */
    volatile uint32_t *iml = (volatile uint32_t *)0xA05F6910;
    uint32_t iml_save[9];
    for(int i = 0; i < 9; i++) { iml_save[i] = iml[i]; iml[i] = 0; }
    uint8_t tstr = REG8(0xFFD80004);
    uint16_t ipra = REG16(0xFFD00004);
    uint32_t tcor1 = REG32(0xFFD80014), tcnt1 = REG32(0xFFD80018), tcor2 = REG32(0xFFD80020), tcnt2 = REG32(0xFFD80024);
    uint16_t tcr1 = REG16(0xFFD8001C), tcr2 = REG16(0xFFD80028);
    /* TMU0 too: it is KOS's scheduler timer at priority 15, above the scenarios'
     * IMASK of 14, and the handler takes any interrupt but the watchdog for the
     * scenario's own TMU1, so a TMU0 tick never had its UNF cleared and livelocked
     * the CPU (the console's "hangs" in long scenarios such as sw_opsweep; accucast-core
     * does the same). Stopped and its interrupt disabled until the end. */
    uint16_t tcr0 = REG16(0xFFD80010);
    REG16(0xFFD80010) = tcr0 & ~0x0120;  /* UNIE off, UNF cleared */
    REG8(0xFFD80004) = tstr & ~7;   /* TMU0, TMU1 and TMU2 stopped */

#ifdef TMU_WRITE_TEST
    /* Does a TCNT2 write while TMU2 counts take effect? (sw_alias's watchdog kick seemed
     * not to.) Count down from 0xFFFFFF at Pck/4, wait for half, write, read back. */
    {
        REG32(0xFFD80020) = 0x00FFFFFF; REG32(0xFFD80024) = 0x00FFFFFF;
        REG16(0xFFD80028) = 0;
        REG8(0xFFD80004) = 4;
        uint32_t spins = 0;
        while(REG32(0xFFD80024) > 0x00800000 && spins < 100000000) spins++;
        uint32_t a = REG32(0xFFD80024);
        REG32(0xFFD80024) = 0x00FFFFFF;
        uint32_t b = REG32(0xFFD80024);
        uint32_t c = REG32(0xFFD80024);
        REG8(0xFFD80004) = 0;
        REG32(0xFFD80024) = 0x00123456;
        uint32_t d = REG32(0xFFD80024);
        printf("HIL: tmu2 write test: spins=%u before=%06x after=%06x %06x stopped-write=%06x\n",
               (unsigned)spins, (unsigned)a, (unsigned)b, (unsigned)c, (unsigned)d);
    }
#endif
    volatile uint32_t *dst = (volatile uint32_t *)(uintptr_t)BASE;
    for(size_t i = 0; i < (bn + 3) / 4; i++) dst[i] = ((uint32_t *)bin)[i];

    dcache_flush_range(BASE & 0x1FFFFFFF | 0x80000000, 0x20000);
    icache_flush_range(BASE & 0x1FFFFFFF | 0x80000000, 0x20000);
    volatile uint32_t *st = (volatile uint32_t *)(uintptr_t)STATE;
    void (*run)(uint32_t, uint32_t) = (void (*)(uint32_t, uint32_t))(uintptr_t)RUN_FN;

    char path[512];
    snprintf(path, sizeof(path), "/pc%s/exc_out.txt", HIL_OUT_DIR);
    file_t o = fs_open(path, O_WRONLY | O_CREAT | O_TRUNC);
    if(o < 0) { printf("HIL: error: cannot create %s\n", path); return 1; }
    char *p = list;
    while(*p) {
        char name[64];
        unsigned addr;
        if(sscanf(p, "%63s 0x%x", name, &addr) != 2) break;
        while(*p && *p != '\n') p++;
        if(*p) p++;
        if(argc > 1 && strstr(name, argv[1]) == NULL) continue;
        int sweep = strncmp(name, "sw_", 3) == 0;
        outn = 0;
        put("RUN %s\n", name);          /* the last RUN line says which scenario hung the console */
        fs_write(o, out, outn);
        outn = 0;
        if(sweep && strcmp(name, "sw_opsweep") != 0) {
            /* sw_alias, sw_fpu, sw_user, sw_fcnv (hil/exc/exc.S): 256-byte records, ALIAS_CHUNK runs at a time into
             * RECBUF, each chunk appended to sw_alias.bin before the next starts, so a hang
             * loses nothing already run. A run the watchdog abandons is skipped (its record
             * is still written, with whatever it holds) and the next chunk starts after it. */
            char apath[512];
            snprintf(apath, sizeof(apath), "/pc%s/%s.bin", HIL_OUT_DIR, name);
            file_t a = fs_open(apath, O_WRONLY | O_CREAT | O_TRUNC);
            if(a < 0) { printf("HIL: error: cannot create %s\n", apath); continue; }
            uint32_t from = 0;
            for(;;) {
                put("RUN %s %05x (opcode %u pass %u)\n", name, (unsigned)from, (unsigned)(from >> 2), (unsigned)(from & 3));
                fs_write(o, out, outn);
                outn = 0;
                for(int i = 0; i < STATE_WORDS; i++) st[i] = 0;
                st[12] = 0x3F800000; st[13] = 0x40400000; st[14] = 0; st[15] = 0x00400000;
                st[0x304 / 4] = from;
                st[0x308 / 4] = from + ALIAS_CHUNK;
                st[0x30C / 4] = 0;
                run(addr, STATE);
                uint32_t next = st[0x300 / 4];
                int aborted = st[0x91] != 0;
                uint32_t done = next - from + (aborted ? 1 : 0);
                fs_write(a, (const void *)(uintptr_t)RECBUF, done * 256);
                if(aborted) {
                    put("EX %s run %05x ABORTED by the watchdog\n", name, (unsigned)next);
                    fs_write(o, out, outn);
                    outn = 0;
                }
                if(st[0x30C / 4]) break;
                from += done;
            }
            fs_close(a);
            put("EX %s done\n", name);
            fs_write(o, out, outn);
            outn = 0;
            continue;
        }
        for(int i = 0; i < STATE_WORDS; i++) st[i] = 0;
        st[12] = 0x3F800000; st[13] = 0x40400000; st[14] = 0; st[15] = 0x00400000;
        if(sweep) {
            /* The sweep runs in chunks of SWEEP_CHUNK runs (run = opcode * 2 + in a delay
             * slot) from SWEEP_FROM to SWEEP_TO, each announced before it starts, so a
             * console that hangs in the sweep names the chunk (and, with a chunk of 1,
             * the opcode). Start and end go in STATE + 0x304 / 0x308. */
            for(uint32_t from = SWEEP_FROM; from < SWEEP_TO; from += SWEEP_CHUNK) {
                uint32_t to = from + SWEEP_CHUNK < SWEEP_TO ? from + SWEEP_CHUNK : SWEEP_TO;
                put("RUN %s %05x-%05x (opcode %04x%s)\n", name, (unsigned)from, (unsigned)to,
                    (unsigned)(from >> 1), from & 1 ? " in a slot" : "");
                fs_write(o, out, outn);
                outn = 0;
                for(int i = 0; i < STATE_WORDS; i++) st[i] = 0;
                st[12] = 0x3F800000; st[13] = 0x40400000; st[14] = 0; st[15] = 0x00400000;
                st[0x304 / 4] = from;
                st[0x308 / 4] = to;
                run(addr, STATE);
            }
        } else {
            run(addr, STATE);
        }
        if(sweep) {
            /* the opcode sweep leaves a 128 KB table at 0xACE40000 */
            char tpath[512];
            snprintf(tpath, sizeof(tpath), "/pc%s/%s.bin", HIL_OUT_DIR, name);
            file_t t = fs_open(tpath, O_WRONLY | O_CREAT | O_TRUNC);
            if(t >= 0) {
                for(size_t off = 0; off < 0x20000; off += 0x2000)
                    fs_write(t, (const void *)(uintptr_t)(0xACE40000u + off), 0x2000);
                fs_close(t);
            }
            put("EX %s%s done\n", name, st[0x91] ? " ABORTED by the watchdog" : "");
            fs_write(o, out, outn);
            outn = 0;
            continue;
        }
        uint32_t n = st[0];
        if(st[0x91]) put("EX %s ABORTED by the watchdog\n", name);
        put("EX %s n=%u res=%08x,%08x,%08x,%08x,%08x,%08x,%08x,%08x\n", name, (unsigned)n,
            (unsigned)st[4], (unsigned)st[5], (unsigned)st[6], (unsigned)st[7],
            (unsigned)st[8], (unsigned)st[9], (unsigned)st[10], (unsigned)st[11]);
        for(uint32_t r = 0; r < n && r < 8; r++) {
            volatile uint32_t *rec = st + 16 + 16 * r;
            put("EX %s rec%u tag=%u expevt=%08x tra=%08x tea=%08x spc=%08x ssr=%08x sgr=%08x sr=%08x intevt=%08x r15=%08x\n",
                name, (unsigned)r, (unsigned)rec[0], (unsigned)rec[1], (unsigned)rec[2], (unsigned)rec[3],
                (unsigned)rec[4], (unsigned)rec[5], (unsigned)rec[6], (unsigned)rec[7], (unsigned)rec[8],
                (unsigned)rec[9]);
        }
        fs_write(o, out, outn);
        outn = 0;
    }

    REG8(0xFFD80004) = tstr & ~6;
    REG16(0xFFD8001C) = tcr1 & ~0x0100;
    REG16(0xFFD80028) = tcr2 & ~0x0100;
    REG32(0xFFD80014) = tcor1; REG32(0xFFD80018) = tcnt1;
    REG32(0xFFD80020) = tcor2; REG32(0xFFD80024) = tcnt2;
    REG16(0xFFD00004) = ipra;
    REG16(0xFFD80010) = tcr0 & ~0x0100;
    REG8(0xFFD80004) = tstr;
    for(int i = 0; i < 9; i++) iml[i] = iml_save[i];

    fs_close(o);
    printf("HIL: exc_suite done, %u bytes\n", (unsigned)outn);
    return 0;
}
