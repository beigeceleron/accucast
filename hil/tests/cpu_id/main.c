/* cpu_id: the SH-4's identification registers in P4 (processor version 0xFF000030, cut
 * version 0xFF000040, product 0xFF000044) and a few neighbours, as 32-bit reads.
 *   C <address> <value>
 */
#include <kos.h>
#include <stdio.h>

int main(void) {
    static const uint32_t a[] = { 0xFF000030, 0xFF000034, 0xFF000038, 0xFF00003C, 0xFF000040,
        0xFF000044, 0xFF000048, 0xFFC00000 };
    for(unsigned i = 0; i < sizeof a / sizeof a[0]; i++)
        printf("C %08lx %08lx\n", (unsigned long)a[i], (unsigned long)*(volatile uint32_t *)a[i]);
    printf("C %08lx %04x (16-bit)\n", 0xFFC00000ul, *(volatile uint16_t *)0xFFC00000);
    return 0;
}
