/* maple_info: every attached Maple device's answers, raw: DEVINFO, ALLINFO, and per
 * function GETCOND / GETMINFO / the clock's BREAD, plus a command and a function the
 * device lacks. Through KOS's frame queue (the frames go out with its vblank DMA).
 *  D <port><unit> funcs=<word>               a device KOS enumerated
 *  M <port><unit> <cmd> <send words> | <response> <dst> <src> <len> <words...>
 *    (response as signed, addresses and length hex, data words hex as received)
 *  T done
 * On the console: hil/tools/run_probe.sh; on the emulator: accucast run.
 */
#include <kos.h>
#include <kos/genwait.h>
#include <stdio.h>
#include <string.h>

static void cb(maple_state_t *st, maple_frame_t *f) {
    (void)st;
    genwait_wake_all(f);
}

static void ask(maple_device_t *dev, int cmd, int n, const uint32_t *words) {
    maple_frame_t *f = &dev->frame;
    maple_frame_lock(f);
    maple_frame_init(f);
    uint32_t *sb = (uint32_t *)f->send_buf;
    for(int i = 0; i < n; i++) sb[i] = words[i];
    f->cmd = cmd;
    f->dst_port = dev->port;
    f->dst_unit = dev->unit;
    f->length = n;
    f->callback = cb;
    maple_queue_frame(f);
    printf("M %c%d %d", 'A' + dev->port, dev->unit, cmd);
    for(int i = 0; i < n; i++) printf(" %08lx", (unsigned long)words[i]);
    printf(" |");
    if(genwait_wait(f, "maple_info", 500) < 0 && f->state != MAPLE_FRAME_RESPONDED) {
        f->state = MAPLE_FRAME_VACANT;
        printf(" timeout\n");
        return;
    }
    maple_response_t *r = (maple_response_t *)f->recv_buf;
    printf(" %d %02x %02x %02x", r->response, r->dst_addr, r->src_addr, r->data_len);
    const uint32_t *d = (const uint32_t *)r->data;
    for(int i = 0; i < r->data_len && i < 128; i++) printf(" %08lx", (unsigned long)d[i]);
    printf("\n");
    maple_frame_unlock(f);
}

int main(void) {
    thd_sleep(500);
    for(int p = 0; p < 4; p++)
        for(int u = 0; u < 6; u++) {
            maple_device_t *dev = maple_enum_dev(p, u);
            if(!dev) continue;
            uint32_t fn = dev->info.functions;
            printf("D %c%d funcs=%08lx\n", 'A' + p, u, (unsigned long)fn);
            ask(dev, MAPLE_COMMAND_DEVINFO, 0, NULL);
            ask(dev, MAPLE_COMMAND_ALLINFO, 0, NULL);
            for(int b = 31; b >= 0; b--) {
                uint32_t f = 1u << b;
                if(!(fn & f)) continue;
                uint32_t w[2] = {f, 0};
                ask(dev, MAPLE_COMMAND_GETCOND, 1, w);
                ask(dev, MAPLE_COMMAND_GETMINFO, 2, w);
                if(f == MAPLE_FUNC_CLOCK) ask(dev, MAPLE_COMMAND_BREAD, 2, w);
            }
            /* A function the device lacks (the gun's), and a command no device has. */
            uint32_t lack[2] = {0x00000080, 0};
            ask(dev, MAPLE_COMMAND_GETCOND, 1, lack);
            uint32_t any[1] = {fn & -fn};
            ask(dev, 0x20, 1, any);
        }
    printf("T done\n");
    fflush(stdout);
    thd_sleep(500);
    arch_reboot();
    return 0;
}
