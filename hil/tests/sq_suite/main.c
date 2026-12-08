/* sq_suite: Store Queue behaviour. Writes words into SQ0/SQ1,
 * flushes them with PREF to RAM and prints what arrived. The same scenarios run
 * against the accucast-core model in crates/accucast-core/examples/sq_suite_model.rs:
 *
 *   dc-tool-ip -t $DC_IP -x sq_suite.elf | grep '^SQ ' > hw.txt
 *   cargo run -q -p accucast-core --example sq_suite_model > model.txt
 *   diff hw.txt model.txt
 */
#include <kos.h>
#include <stdint.h>
#include <stdio.h>

#define RD(a)    (*(volatile uint32_t *)(uintptr_t)(a))
#define WR(a, v) (*(volatile uint32_t *)(uintptr_t)(a) = (uint32_t)(v))
#define PREF(a)  __asm__ volatile("pref @%0" : : "r"(a) : "memory")
#define QACR0 0xFF000038u
#define QACR1 0xFF00003Cu
#define SQ    0xE0000000u
#define DEST_P2 0xACC02000u        /* physical 0x0CC02000 */
#define DEST_SQ_OFF 0x00C02000u    /* its bits 25:5, as the SQ address offset */

static uint32_t out[256];
static int n;
static void emit(uint32_t v) { out[n++] = v; }
static void mark(uint32_t id) { out[n++] = 0xC0DE0000u | id; }
static const char *const names[] = {"qacr_rw", "flush_sq0", "flush_sq1", "stale_words"};

static void sq_done(void) { (void)RD(SQ); (void)RD(SQ + 0x20); }
static void clear_dest(void) { for(uint32_t i = 0; i < 0x80; i++) WR(DEST_P2 + 4 * i, 0xD0000000u + i); }
static void dump(uint32_t off) { for(uint32_t i = 0; i < 8; i++) emit(RD(DEST_P2 + off + 4 * i)); }

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    int old = irq_disable();

    mark(0);
    WR(QACR0, 0xFFFFFFFFu); emit(RD(QACR0));
    WR(QACR1, 0x5A); emit(RD(QACR1));
    WR(QACR0, 0); WR(QACR1, 0);

    mark(1);
    clear_dest();
    WR(QACR0, 0x0C);
    for(uint32_t i = 0; i < 8; i++) WR(SQ + 4 * i, 0x100 + i);
    PREF(SQ + DEST_SQ_OFF); sq_done();
    dump(0);

    mark(2);
    clear_dest();
    WR(QACR1, 0x0C);
    for(uint32_t i = 0; i < 8; i++) WR(SQ + 0x20 + 4 * i, 0x200 + i);
    PREF(SQ + DEST_SQ_OFF + 0x60); sq_done(); /* bit 5 set: SQ1, destination +0x60 */
    dump(0x60);

    mark(3);
    clear_dest();
    for(uint32_t i = 0; i < 8; i++) WR(SQ + 4 * i, 0x300 + i);
    PREF(SQ + DEST_SQ_OFF + 0x100); sq_done();
    WR(SQ, 0x400); WR(SQ + 4, 0x401);
    PREF(SQ + DEST_SQ_OFF + 0x140); sq_done();
    dump(0x140);

    irq_restore(old);
    for(int i = 0; i < n; i++) {
        if((out[i] & 0xFFFF0000u) == 0xC0DE0000u) {
            uint32_t id = out[i] & 0xFFFF;
            printf("\nSQ %2u %s:", (unsigned)id, names[id]);
        } else
            printf(" %08x", (unsigned)out[i]);
    }
    printf("\nSQ end\n");
    return 0;
}
