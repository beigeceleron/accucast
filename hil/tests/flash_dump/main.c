/* flash_dump: the console's 128 KB flash (0x00200000: system settings, region, console
 * ID), read only, to <HIL_OUT_DIR>/flash.bin, for the emulator (the boot ROM reads its
 * settings there). The dump is the console's own data: keep it beside the boot ROM image,
 * never committed.
 *
 *   make HIL_OUT_DIR=/abs/path && dc-tool-ip -t $DC_IP -x flash_dump.elf
 */
#include <kos.h>
#include <stdio.h>
#include "../common/hil_capture.h"

static uint8_t buf[128 * 1024];

int main(void) {
    for(int i = 0; i < (int)sizeof buf; i++) buf[i] = ((volatile uint8_t *)0xA0200000)[i];
    file_t f = fs_open("/pc" HIL_OUT_DIR "/flash.bin", O_WRONLY | O_TRUNC);
    if(f < 0) { printf("FLASH cannot open\n"); return 1; }
    fs_write(f, buf, sizeof buf);
    fs_close(f);
    printf("FLASH done\n");
    return 0;
}
