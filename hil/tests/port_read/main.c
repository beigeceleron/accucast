/* port_read: what PDTRA (port A data, 0xFF800030) reads back for every setting of
 * port A pins 0 and 1 in PCTRA (0xFF80002C: per pin, bit 2n = output, bit 2n+1 =
 * pull-up off) and every value written to their PDTRA bits. The boot ROM tests
 * these two pins before it goes on (it halts if they do not read as it expects);
 * other pins are left as found and reported as read. PCTRA and PDTRA are put back.
 *
 * Each setting is visited twice, in two orders, to show whether what came before
 * matters (charge left on an undriven pin).
 *
 *   dc-tool-ip -t $DC_IP -x port_read.elf | grep '^PORT '
 */
#include <kos.h>
#include <stdio.h>

#define PCTRA (*(volatile uint32_t *)0xFF80002C)
#define PDTRA (*(volatile uint16_t *)0xFF800030)

static uint16_t probe(uint32_t c0, uint16_t d0, int c, int d) {
    PCTRA = (c0 & ~0xFu) | c;
    PDTRA = (d0 & ~3u) | d;
    for (volatile int i = 0; i < 1000; i++) {}
    return PDTRA;
}

int main(void) {
    int old = irq_disable();
    uint32_t c0 = PCTRA;
    uint16_t d0 = PDTRA;
    static uint16_t fwd[16][4], rev[16][4];
    for (int c = 0; c < 16; c++)
        for (int d = 0; d < 4; d++)
            fwd[c][d] = probe(c0, d0, c, d);
    for (int c = 15; c >= 0; c--)
        for (int d = 3; d >= 0; d--)
            rev[c][d] = probe(c0, d0, c, d);
    PCTRA = c0;
    PDTRA = d0;
    uint16_t d1 = PDTRA;
    irq_restore(old);
    printf("PORT start pctra=%08lx pdtra=%04x after=%04x\n", (unsigned long)c0, d0, d1);
    for (int c = 0; c < 16; c++)
        for (int d = 0; d < 4; d++)
            printf("PORT pctra=%x write=%x read=%04x again=%04x\n", c, d, fwd[c][d], rev[c][d]);
    return 0;
}
