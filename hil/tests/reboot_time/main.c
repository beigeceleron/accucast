/* reboot_time: restart the console through its boot ROM (KOS arch_reboot: a jump to the
 * reset vector), for timing a whole boot from the host: the ROM, the disc in the drive,
 * dcload-ip, its link and DHCP, until dcload-ip answers again.
 *
 *   hil/tools/reboot_time.sh
 */
#include <kos.h>
#include <stdio.h>

int main(void) {
    printf("REBOOT now\n");
    fflush(stdout);
    thd_sleep(200); /* let dcload-ip send the line */
    arch_reboot();
    return 0;
}
