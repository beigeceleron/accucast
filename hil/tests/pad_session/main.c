/* pad_session: a guided session with the controllers (notes/controller-sessions.md,
 * session 3). Each step shows its instruction on the screen (and in the dcload log) and
 * waits, polling KOS's controller status every frame; a step not done in its time is
 * marked skipped. Every change of either pad's condition is kept, as the raw GETCOND
 * words (KOS's cooked state undone: buttons active low, axes 0-255).
 * The lines go to RAM and come back with dc-tool-ip -d (the address the D line names):
 *  P <step> <frame> <what> <done|skipped>       a step's end
 *  S <step> <frame> <port> <buttons> <rtrig> <ltrig> <joyx> <joyy> <joy2x> <joy2y>
 *     (frame: vblanks since the start; buttons hex, active low; the rest decimal)
 *  D <address> <bytes>, T done  (printed to dcload)
 */
#include <kos.h>
#include <stdio.h>
#include <stdarg.h>
#include <string.h>

static char out_mem[512 * 1024];
static int out_len;
static void outf(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int room = (int)sizeof out_mem - out_len;
    int n = vsnprintf(out_mem + out_len, room, fmt, ap);
    va_end(ap);
    if(n > 0) out_len += n < room ? n : room - 1;
}

typedef struct { uint16_t b; uint8_t rt, lt, jx, jy, j2x, j2y; } raw_t;
static raw_t last[2];
static int have[2];
static maple_device_t *pads[2];
static int frame, step;

static int get(int p, raw_t *r) {
    if(!pads[p]) return 0;
    cont_state_t *st = (cont_state_t *)maple_dev_status(pads[p]);
    if(!st) return 0;
    r->b = (~st->buttons) & 0xFFFF;
    r->rt = st->rtrig; r->lt = st->ltrig;
    r->jx = st->joyx + 128; r->jy = st->joyy + 128;
    r->j2x = st->joy2x + 128; r->j2y = st->joy2y + 128;
    return 1;
}

/* One frame: wait for the vblank, record whatever changed. Returns pad p's state. */
static raw_t tick(int p) {
    vid_waitvbl();
    frame++;
    for(int i = 0; i < 2; i++) {
        raw_t r;
        if(!get(i, &r)) continue;
        if(!have[i] || memcmp(&r, &last[i], sizeof r)) {
            outf("S %d %d %c %04x %d %d %d %d %d %d\n", step, frame, 'A' + i, r.b, r.rt, r.lt, r.jx, r.jy, r.j2x, r.j2y);
            last[i] = r;
            have[i] = 1;
        }
    }
    return last[p];
}

static void screen(const char *l1, const char *l2, const char *l3) {
    vid_clear(0, 0, 40);
    int y = 120;
    const char *ls[3] = {l1, l2, l3};
    for(int i = 0; i < 3; i++) {
        if(ls[i]) bfont_draw_str(vram_s + y * 640 + 40, 640, 1, ls[i]);
        y += 60;
    }
    char s[64];
    snprintf(s, sizeof s, "step %d", step);
    bfont_draw_str(vram_s + 420 * 640 + 40, 640, 1, s);
    printf("step %d: %s %s %s\n", step, l1 ? l1 : "", l2 ? l2 : "", l3 ? l3 : "");
}

#define START_BIT 0x0008 /* active low in the raw word: pressed = bit clear (KOS CONT_START) */
static int pressed(raw_t r, uint16_t kos_bit) { return !(r.b & kos_bit); }
static int any_button(raw_t r) { return (r.b & 0xFFFF) != 0xFFFF; }

/* Wait (up to secs) for a press of anything and its full release on pad p. */
static int press_release(int p, int secs) {
    int seen = 0;
    for(int f = 0; f < secs * 60; f++) {
        raw_t r = tick(p);
        if(any_button(r)) seen = 1;
        else if(seen) return 1;
    }
    return 0;
}

/* Wait (up to secs) for START on pad p, pressed and released. */
static int until_start(int p, int secs) {
    int seen = 0;
    for(int f = 0; f < secs * 60; f++) {
        raw_t r = tick(p);
        if(pressed(r, START_BIT)) seen = 1;
        else if(seen) return 1;
    }
    return 0;
}

static void end_step(const char *what, int ok) {
    outf("P %d %d %s %s\n", step, frame, what, ok ? "done" : "skipped");
    for(int f = 0; f < 30; f++) tick(0); /* half a second between steps */
    step++;
}

int main(void) {
    pads[0] = maple_enum_dev(0, 0);
    pads[1] = maple_enum_dev(1, 0);
    if(!pads[0] || !(pads[0]->info.functions & MAPLE_FUNC_CONTROLLER)) {
        printf("no controller in port A\nT done\n");
        return 0;
    }
    if(pads[1] && !(pads[1]->info.functions & MAPLE_FUNC_CONTROLLER)) pads[1] = NULL;
    step = 0;
    screen("Controller test. Hands off for a moment.", NULL, NULL);
    for(int f = 0; f < 120; f++) tick(0);
    end_step("rest", 1);

    static const char *btn[] = {"A", "B", "X", "Y", "START", "D-pad UP", "D-pad DOWN", "D-pad LEFT", "D-pad RIGHT"};
    for(int i = 0; i < 9; i++) {
        char l[64];
        snprintf(l, sizeof l, "Controller 1: press and release %s", btn[i]);
        screen(l, "(only that button)", NULL);
        end_step(btn[i], press_release(0, 60));
    }
    screen("Controller 1: move the stick slowly round", "its edge 3 times, then let it go.", "Then press START.");
    end_step("stick", until_start(0, 90));
    screen("Controller 1: squeeze the LEFT trigger fully,", "then let it go slowly.", "Then press START.");
    end_step("ltrig", until_start(0, 60));
    screen("Controller 1: squeeze the RIGHT trigger fully,", "then let it go slowly.", "Then press START.");
    end_step("rtrig", until_start(0, 60));
    screen("Controller 1: tap A as fast as you can,", "about 10 times.", "Then press START.");
    end_step("taps", until_start(0, 60));
    screen("Controller 1: press A and B together,", "then let go.", "Then press START.");
    end_step("chord", until_start(0, 60));
    if(pads[1]) {
        screen("Controller 2: press A, B, X, Y and the", "four D-pad directions, one at a time.", "Then press START on controller 2.");
        end_step("pad2 buttons", until_start(1, 90));
        screen("Controller 2: move the stick round its edge,", "squeeze both triggers, let go.", "Then press START on controller 2.");
        end_step("pad2 analogue", until_start(1, 90));
    }
    screen("All done - thank you!", "You can put the controllers down.", NULL);
    for(int f = 0; f < 60; f++) tick(0);
    dcache_wback_range((uintptr_t)out_mem, sizeof out_mem);
    printf("D %08lx %d\n", (unsigned long)(((uintptr_t)out_mem & 0x1FFFFFFF) | 0x80000000), out_len);
    printf("T done\n");
    fflush(stdout);
    return 0;
}
