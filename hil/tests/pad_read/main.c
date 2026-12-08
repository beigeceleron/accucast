/* pad_read: what KOS's controller driver reports for the first controller,
 * over a few frames. On the console it shows the pad as held during the run;
 * on the emulator crates/accucast-core/tests/elf_suites.rs holds buttons through a
 * accucast_core::maple::controller::Pad and checks these lines.
 *
 *   dc-tool-ip -t $DC_IP -x pad_read.elf | grep '^PAD '
 */
#include <kos.h>
#include <stdio.h>

int main(void) {
    maple_device_t *dev = maple_enum_type(0, MAPLE_FUNC_CONTROLLER);
    if(!dev) {
        printf("PAD none\n");
        return 0;
    }
    printf("PAD port=%d unit=%d caps=%08lx name=%.20s\n", dev->port, dev->unit,
           (unsigned long)dev->info.function_data[0], dev->info.product_name);
    for(int i = 0; i < 3; i++) {
        /* Two frames, so the driver's GETCOND for this frame has come back. */
        vid_waitvbl();
        vid_waitvbl();
        cont_state_t *st = (cont_state_t *)maple_dev_status(dev);
        printf("PAD %d buttons=%08lx ltrig=%d rtrig=%d joy=%d,%d joy2=%d,%d\n", i,
               (unsigned long)st->buttons, st->ltrig, st->rtrig, st->joyx, st->joyy,
               st->joy2x, st->joy2y);
    }
    return 0;
}
