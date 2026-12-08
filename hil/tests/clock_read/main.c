/* clock_read: the AICA real-time clock through KOS (hardware/rtc.c): read it,
 * set it, read it back, let two seconds pass, then put the original time back
 * (plus the time the program took), so a console run leaves its clock as it was.
 *
 * On the emulator crates/accucast-core/tests/elf_suites.rs starts the clock at a fixed
 * value and checks these lines.
 *
 *   dc-tool-ip -t $DC_IP -x clock_read.elf | grep '^RTC '
 */
#include <kos.h>
#include <stdio.h>

int main(void) {
    time_t start = rtc_unix_secs();
    printf("RTC start=%lld boot=%lld\n", (long long)start, (long long)rtc_boot_time());
    int rv = rtc_set_unix_secs(1000000000);
    time_t set = rtc_unix_secs();
    printf("RTC set rv=%d now=%lld\n", rv, (long long)set);
    thd_sleep(2100);
    time_t later = rtc_unix_secs();
    printf("RTC later=%lld delta=%lld\n", (long long)later, (long long)(later - set));
    rtc_set_unix_secs(start + (later - set));
    return 0;
}
