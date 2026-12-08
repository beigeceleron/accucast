/* sb_regs: every word of the Holly system-bus register block 0x005F6800-0x005F68FC as
 * the CPU reads it, twice, to see the read-only ones (SB_SBREV at 0x005F689C: games
 * check the bus revision before they start). Reads only.
 *   S <address> <first> <second>
 */
#include <kos.h>
#include <stdio.h>

int main(void) {
    static uint32_t v[2][64];
    int old = irq_disable();
    for(int pass = 0; pass < 2; pass++)
        for(int i = 0; i < 64; i++)
            v[pass][i] = *(volatile uint32_t *)(0xA05F6800u + 4u * i);
    irq_restore(old);
    for(int i = 0; i < 64; i++)
        printf("S %08lx %08lx %08lx\n", 0x005F6800ul + 4ul * i, (unsigned long)v[0][i], (unsigned long)v[1][i]);
    return 0;
}
