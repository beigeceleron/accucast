/* gd_ata: what the drive answers to ATA commands that are not PACKET, with the master and
 * with the slave selected, measured by driving its registers directly (polled, interrupts
 * off), for the emulator's drive model. KOS's g1_ata_scan selects the slave (0xF0), sends
 * IDENTIFY DEVICE (0xEC) and looks at the status: this is that sequence and its relatives.
 * On the HIL console the drive is a GDemu: these are GDemu's answers.
 *
 * For each case, a line per step with the CPU cycle count (performance counter 1) from
 * when the command was written:
 *   A <case> <step> t=<cycles> alt=<alt status> ir=<0x88> sn=<0x8c> bc=<0x94:0x90>
 *     err=<error> dsel=<drive select> ext=<ISTEXT bit 0>
 * every change of the alternate status is logged; then the status register (which clears
 * the interrupt); data, if DRQ came up, as hex.
 *
 * Only identify commands and NOP: nothing changes the disc or the drive's mode. Afterwards
 * the drive is re-initialised through KOS.
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define G1(o) (*(volatile uint8_t *)(0xA05F7000 + (o)))
#define DATA (*(volatile uint16_t *)0xA05F7080)
#define ALT 0x18
#define ERRF 0x84
#define IR 0x88
#define SN 0x8C
#define BCL 0x90
#define BCH 0x94
#define DSEL 0x98
#define STCMD 0x9C
#define ISTEXT (*(volatile uint32_t *)0xA05F6904)
#define PMCTR1H (*(volatile uint32_t *)0xFF100004)
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)

static char logbuf[48 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

static uint64_t now(void) {
    uint32_t h1, l, h2;
    do { h1 = PMCTR1H; l = PMCTR1L; h2 = PMCTR1H; } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

static uint64_t t0;
static void snap(const char *name, const char *step) {
    LOG("A %s %s t=%llu alt=%02x ir=%02x sn=%02x bc=%04x err=%02x dsel=%02x ext=%lx\n", name, step,
        (unsigned long long)(now() - t0), G1(ALT), G1(IR), G1(SN), G1(BCL) | G1(BCH) << 8,
        G1(ERRF), G1(DSEL), (unsigned long)(ISTEXT & 1));
}

/* One command: select, clear the four registers as g1_ata_scan does (`regs`), command;
 * the alternate status for `watch` cycles; the status; data if there is any. */
static void ata(const char *name, uint8_t dsel, uint8_t cmd, int regs, uint64_t watch) {
    t0 = now();
    snap(name, "before");
    G1(DSEL) = dsel;
    snap(name, "selected");
    if(regs) {
        G1(IR) = 0; G1(SN) = 0; G1(BCL) = 0; G1(BCH) = 0;
        snap(name, "cleared");
    }
    t0 = now();
    G1(STCMD) = cmd;
    uint8_t last = G1(ALT);
    snap(name, "cmd");
    for(;;) {
        uint8_t a = G1(ALT);
        if(a != last) { snap(name, "alt"); last = a; }
        if(now() - t0 > watch) break;
    }
    snap(name, "end");
    uint8_t st = G1(STCMD);
    LOG("A %s status=%02x\n", name, st);
    snap(name, "after");
    if(!(st & 0x80) && (st & 0x08)) {
        int n = 0;
        LOG("A %s data", name);
        while(n < 256 && !(G1(ALT) & 0x80) && (G1(ALT) & 0x08)) {
            uint16_t w = DATA;
            LOG("%s%04x", n % 16 ? " " : "\nA   ", w);
            n++;
        }
        LOG("\nA %s words=%d\n", name, n);
        snap(name, "read");
        LOG("A %s status=%02x\n", name, G1(STCMD));
        snap(name, "after");
    }
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { /* counter 1 not running: elapsed time, CPU clock */
        PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023;
    }
    uint8_t dsel = G1(DSEL);
    const uint64_t ms = 199500;
    LOG("A start alt=%02x ir=%02x sn=%02x err=%02x dsel=%02x ext=%lx\n", G1(ALT), G1(IR), G1(SN), G1(ERRF),
        dsel, (unsigned long)(ISTEXT & 1));
    /* g1_ata_scan's own sequence, then the same with the master, with and without the
       registers cleared. */
    ata("ident_f0", 0xF0, 0xEC, 1, 300 * ms);
    ata("ident_f0_again", 0xF0, 0xEC, 1, 300 * ms);
    ata("ident_b0", 0xB0, 0xEC, 1, 300 * ms);
    ata("ident_a0", 0xA0, 0xEC, 1, 300 * ms);
    ata("ident_a0_kept", 0xA0, 0xEC, 0, 300 * ms);
    /* IDENTIFY PACKET DEVICE, what an ATAPI device answers instead. */
    ata("identp_a0", 0xA0, 0xA1, 1, 300 * ms);
    ata("identp_f0", 0xF0, 0xA1, 1, 300 * ms);
    /* NOP (the boot ROM sends it to drop the rest of a read). */
    ata("nop_a0", 0xA0, 0x00, 0, 300 * ms);
    ata("nop_f0", 0xF0, 0x00, 0, 300 * ms);
    G1(DSEL) = dsel;
    LOG("A end alt=%02x ir=%02x sn=%02x err=%02x dsel=%02x ext=%lx\n", G1(ALT), G1(IR), G1(SN), G1(ERRF),
        G1(DSEL), (unsigned long)(ISTEXT & 1));
    irq_restore(old);
    cdrom_reinit();
    /* Through dcload in pieces: one printf per line. */
    char *s = logbuf;
    while(*s) {
        char *e = strchr(s, '\n');
        if(!e) break;
        *e = 0;
        printf("%s\n", s);
        s = e + 1;
    }
    printf("T done\n");
    return 0;
}
