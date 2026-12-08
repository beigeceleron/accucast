/* vmu_dump: read every block of the memory card in A1 (read-only: BREAD only) into RAM,
 * for hil/tools/spg_fetch.sh-style fetching with dc-tool-ip -d. The probe returns to
 * dcload so the RAM stays as it is.
 *  B <block> <rv>          a block whose read failed (after 3 tries)
 *  D <address> <bytes>     where the 128 KB image (block 0 first) is
 *  T done
 */
#include <kos.h>
#include <stdio.h>

static uint8_t image[256 * 512] __attribute__((aligned(32)));

int main(void) {
    thd_sleep(500);
    maple_device_t *dev = maple_enum_dev(0, 1);
    if(!dev || !(dev->info.functions & MAPLE_FUNC_MEMCARD)) {
        printf("no memory card in A1\nT done\n");
        return 0;
    }
    int bad = 0;
    for(int b = 0; b < 256; b++) {
        int rv = -1;
        for(int t = 0; t < 3 && rv < 0; t++) rv = vmu_block_read(dev, b, image + 512 * b);
        if(rv < 0) { printf("B %d %d\n", b, rv); bad++; }
    }
    /* Write the image back from the operand cache: dcload's fetch reads RAM. */
    dcache_wback_range((uintptr_t)image, sizeof image);
    printf("blocks read, %d failed\n", bad);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)image & 0x1FFFFFFF) | 0x80000000), (int)sizeof image);
    printf("T done\n");
    fflush(stdout);
    return 0;
}
