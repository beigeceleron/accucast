#include <kos.h>
#include <arch/irq.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define HIL_TA_LOG_IMPL
#include "hil_capture.h"
#include "hil_ta_log.h"

#define PVR_REG(off)   (*(volatile uint32_t *)(0xA05F8000 + (off)))
#define SB_ISTNRM      (*(volatile uint32_t *)0xA05F6900)
#define VRAM64_BASE    0xA4000000u
#define VRAM32_BASE    0xA5000000u
#define VRAM_SIZE      (8u * 1024u * 1024u)
#define REG_DUMP_SIZE  0x2000u
#define CHUNK          (64u * 1024u)

#define ISTNRM_RENDER_DONE_MASK 0x7u   /* video / ISP / TSP */
#define ISTNRM_RENDER_DONE_TSP  0x4u

/* ---- TA stream log (see hil_ta_log.h) ---- */
#define TA_LOG_WORDS (1u << 20)
static uint32_t ta_log[TA_LOG_WORDS];
static size_t ta_log_len;
static int ta_log_overflow;
static int ta_open_list = -1;
static uint32_t ta_closed, ta_enabled;

static void ta_log_words_add(const uint32_t *w, size_t n) {
    if(ta_log_len + n > TA_LOG_WORDS) {
        ta_log_overflow = 1;
        return;
    }
    for(size_t i = 0; i < n; i++)
        ta_log[ta_log_len++] = w[i];
}

/* What KOS sends to close a list: pvr_blank_polyhdr(list), then the EOL marker. */
static void ta_log_close(int list) {
    uint32_t blank[8] = { ((uint32_t)list << 24) | 0x80840012u, 0, 0, 0, 0, 0, 0, 0 };
    uint32_t eol[8] = { 0 };
    ta_log_words_add(blank, 8);
    ta_log_words_add(eol, 8);
    ta_closed |= 1u << list;
}

void hil_ta_set_lists(const pvr_init_params_t *p) {
    ta_enabled = 0;
    for(int i = 0; i < 5; i++)
        if(p->opb_sizes[i] > 0)
            ta_enabled |= 1u << i;
}

void hil_ta_set_mask(uint32_t enabled) {
    ta_enabled = enabled;
}

void hil_ta_scene_begin(void) {
    ta_log_len = 0;
    ta_log_overflow = 0;
    ta_open_list = -1;
    ta_closed = 0;
    pvr_scene_begin();
}

int hil_ta_scene_begin_rtt(pvr_ptr_t txr, uint32_t w, uint32_t h, uint32_t stride) {
    ta_log_len = 0;
    ta_log_overflow = 0;
    ta_open_list = -1;
    ta_closed = 0;
    return pvr_scene_begin_rtt(txr, w, h, stride);
}

int hil_ta_list_begin(pvr_list_t l) {
    if(ta_open_list >= 0 && ta_open_list != (int)l) {
        ta_log_close(ta_open_list);
        ta_open_list = -1;
    }
    ta_open_list = (int)l;
    return pvr_list_begin(l);
}

int hil_ta_list_finish(void) {
    if(ta_open_list >= 0)
        ta_log_close(ta_open_list);
    ta_open_list = -1;
    return pvr_list_finish();
}

int hil_ta_prim(const void *data, size_t size) {
    ta_log_words_add((const uint32_t *)data, size / 4);
    return pvr_prim(data, size);
}

int hil_ta_scene_finish(void) {
    if(ta_open_list >= 0) {
        ta_log_close(ta_open_list);
        ta_open_list = -1;
    }
    for(int i = 0; i < 5; i++)
        if((ta_enabled & (1u << i)) && !(ta_closed & (1u << i)))
            ta_log_close(i);
    return pvr_scene_finish();
}

const uint32_t *hil_ta_log_words(size_t *count) {
    *count = ta_log_overflow ? 0 : ta_log_len;
    return ta_log;
}

static uint32_t regs[REG_DUMP_SIZE / 4];
static uint32_t chunk[CHUNK / 4];

static const char *cur_prefix = "";

static void make_path(char *path, size_t n, const char *name) {
    if(cur_prefix[0])
        snprintf(path, n, "/pc%s/%s.%s", HIL_OUT_DIR, cur_prefix, name);
    else
        snprintf(path, n, "/pc%s/%s", HIL_OUT_DIR, name);
}

static int dump_file(const char *name, const void *data, size_t len) {
    char path[512];
    make_path(path, sizeof(path), name);
    file_t f = fs_open(path, O_WRONLY | O_CREAT | O_TRUNC);
    if(f < 0) {
        printf("HIL: error: cannot open %s\n", path);
        return -1;
    }
    ssize_t n = fs_write(f, data, len);
    fs_close(f);
    if(n != (ssize_t)len) {
        printf("HIL: error: short write to %s (%d/%u)\n", path, (int)n, (unsigned)len);
        return -1;
    }
    return 0;
}

/* VRAM is read with 32-bit uncached loads into a RAM bounce buffer. */
static int dump_vram(const char *name) {
    char path[512];
    make_path(path, sizeof(path), name);
    file_t f = fs_open(path, O_WRONLY | O_CREAT | O_TRUNC);
    if(f < 0) {
        printf("HIL: error: cannot open %s\n", path);
        return -1;
    }
    for(uint32_t off = 0; off < VRAM_SIZE; off += CHUNK) {
        volatile uint32_t *src = (volatile uint32_t *)(VRAM64_BASE + off);
        for(uint32_t i = 0; i < CHUNK / 4; i++)
            chunk[i] = src[i];
        if(fs_write(f, chunk, CHUNK) != (ssize_t)CHUNK) {
            printf("HIL: error: short write to %s at %08lx\n", path, (unsigned long)off);
            fs_close(f);
            return -1;
        }
    }
    fs_close(f);
    return 0;
}

int hil_quiet;
int hil_count_mode = 0x23;
uint32_t hil_draw_cycles[HIL_MAX_FRAMES];

void hil_render_frames(void (*draw)(void), int frames) {
    /* Performance counter 2 counts CPU cycles across each draw(): what the scene's own
     * code costs, to hold the emulator's timing against ("HIL: draw_cycles"). KOS keeps
     * counter 1 for its clock. An interrupt inside a draw is in its figure. */
    *(volatile uint16_t *)0xFF000088 = hil_count_mode;
    *(volatile uint16_t *)0xFF000088 = 0x2000 | hil_count_mode;
    *(volatile uint16_t *)0xFF000088 = 0xC000 | hil_count_mode;
    for(int i = 0; i < frames; i++) {
        if(!hil_quiet)
            printf("HIL: step frame %d wait_ready\n", i);
        pvr_wait_ready();
        hil_ta_scene_begin();
        uint32_t c0 = *(volatile uint32_t *)0xFF100010;
        draw();
        uint32_t c1 = *(volatile uint32_t *)0xFF100010;
        if(i < HIL_MAX_FRAMES)
            hil_draw_cycles[i] = c1 - c0;
        if(!hil_quiet) {
            printf("HIL: step frame %d submitted\n", i);
            printf("HIL: draw_cycles %d %u\n", i, (unsigned)(c1 - c0));
        }
        hil_ta_scene_finish();
    }
    if(!hil_quiet)
        printf("HIL: step frames done\n");
    /* Wait for the TA to drain and the render to start, then to finish,
       then let a few vblanks pass so KOS's page flip has happened. */
    pvr_wait_ready();
    if(!hil_quiet)
        printf("HIL: step final wait_ready\n");
    pvr_wait_render_done();
    if(!hil_quiet)
        printf("HIL: step render done\n");
    for(int i = 0; i < 4; i++)
        vid_waitvbl();
}

int hil_capture_render(void) {
    return hil_capture_scene("");
}

int hil_capture_scene(const char *name) {
    cur_prefix = name ? name : "";
    for(uint32_t i = 0; i < REG_DUMP_SIZE / 4; i++)
        regs[i] = PVR_REG(i * 4);

    /* FB_W_SOF1 bit 24 set (render-to-texture) sends writes through the
       64-bit path; otherwise the address is a 32-bit-path offset. */
    uint32_t sof1    = regs[0x060 / 4];
    int      path64  = (sof1 & 0x01000000u) != 0;
    uint32_t fb_base = sof1 & 0x007FFFFCu;
    uint32_t stride  = (regs[0x04C / 4] & 0x1FFu) * 8;  /* FB_W_LINESTRIDE */
    uint32_t height  = ((regs[0x06C / 4] >> 16) & 0x3FFu) + 1; /* FB_Y_CLIP */
    uint32_t fb_len  = stride * height;
    printf("HIL: scene=%s id=%08lx fb_w_sof1=%08lx stride=%lu height=%lu fb_w_ctrl=%08lx "
           "param_base=%08lx region_base=%08lx scaler=%08lx\n",
           cur_prefix, (unsigned long)regs[0], (unsigned long)sof1, (unsigned long)stride,
           (unsigned long)height, (unsigned long)regs[0x048 / 4],
           (unsigned long)regs[0x020 / 4], (unsigned long)regs[0x02C / 4],
           (unsigned long)regs[0x0F4 / 4]);

    uint32_t *fb_kos = malloc(fb_len);
    if(!fb_kos || fb_len == 0 || fb_base + fb_len > VRAM_SIZE) {
        printf("HIL: error: bad framebuffer layout\n");
        free(fb_kos);
        return -1;
    }
    volatile uint32_t *fb32 =
        (volatile uint32_t *)((path64 ? VRAM64_BASE : VRAM32_BASE) + fb_base);
    for(uint32_t i = 0; i < fb_len / 4; i++)
        fb_kos[i] = fb32[i];
    for(uint32_t i = 0; i < fb_len / 4; i++)
        fb32[i] = 0;

    if(dump_file("pvr_regs.bin", regs, sizeof(regs)) < 0) { free(fb_kos); return -1; }
    {
        size_t n = 0;
        const uint32_t *w = hil_ta_log_words(&n);
        if(n > 0) {
            if(dump_file("ta_stream.bin", w, n * 4) < 0) { free(fb_kos); return -1; }
            printf("HIL: ta_stream %u words\n", (unsigned)n);
        }
        else if(ta_log_overflow)
            printf("HIL: warning: ta stream log overflowed, not saved\n");
    }
    if(dump_vram("vram_pre.bin") < 0) { free(fb_kos); return -1; }

    /* Re-run the ISP/TSP with interrupts masked so KOS's PVR state machine
       never sees this render. */
    uint32_t spins = 0;
    int old = irq_disable();
    SB_ISTNRM = ISTNRM_RENDER_DONE_MASK;
    PVR_REG(0x014) = 0xFFFFFFFFu;                        /* STARTRENDER */
    while(!(SB_ISTNRM & ISTNRM_RENDER_DONE_TSP) && spins < 200000000u)
        spins++;
    SB_ISTNRM = ISTNRM_RENDER_DONE_MASK;
    irq_restore(old);
    if(spins >= 200000000u) {
        printf("HIL: error: render-done timeout\n");
        free(fb_kos);
        return -1;
    }

    if(dump_vram("vram_post.bin") < 0) { free(fb_kos); return -1; }

    uint32_t mismatches = 0, nonzero = 0;
    for(uint32_t i = 0; i < fb_len / 4; i++) {
        uint32_t v = fb32[i];
        if(v != fb_kos[i])
            mismatches++;
        if(v)
            nonzero++;
    }
    free(fb_kos);
    printf("HIL: scene=%s spins=%lu fb_nonzero_words=%lu rerender_mismatched_words=%lu\n",
           cur_prefix, (unsigned long)spins, (unsigned long)nonzero, (unsigned long)mismatches);
    printf("HIL: result %s rerender_match=%d\n", cur_prefix[0] ? cur_prefix : "-", mismatches == 0);
    if(!cur_prefix[0]) {
        printf("HIL: rerender_match=%d\n", mismatches == 0);
        printf("HIL: done\n");
    }
    return 0;
}

/* Re-run the scene's render `reps` times with interrupts off, as hil_capture_scene does,
 * timing it: CPU cycles (performance counter 1, KOS's clock: elapsed-time mode) from the
 * STARTRENDER write to each render-done bit of ISTNRM (bit 0 video, 1 ISP, 2 TSP), polled
 * about every 30 cycles; then HIL_TIME_OFF_REPS runs more with the display's framebuffer
 * reads off (FB_R_CTRL bit 0). One line per run is appended to out:
 *   HIL: render <scene> <rep> video=<c> isp=<c> tsp=<c> disp=<0|1> line=<SPG line at the start>
 * (0 for a bit not seen: the wait ends 10 ms after TSP's, or at about four seconds).
 * Returns the new length. */
#define HIL_TIME_OFF_REPS 4
static uint64_t pc1_now(void) {
    uint32_t h1, l, h2;
    do {
        h1 = *(volatile uint32_t *)0xFF100004;
        l = *(volatile uint32_t *)0xFF100008;
        h2 = *(volatile uint32_t *)0xFF100004;
    } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

int hil_time_render(char *out, int len, int cap, const char *name, int reps) {
    /* `reps` runs as the display is, then HIL_TIME_OFF_REPS with the display's framebuffer
       reads off (FB_R_CTRL bit 0 clear: no contention, the same to a few cycles). */
    volatile uint32_t *fb_r_ctrl = (volatile uint32_t *)0xA05F8044;
    uint32_t ctrl0 = *fb_r_ctrl;
    for(int rep = 0; rep < reps + HIL_TIME_OFF_REPS; rep++) {
        uint32_t t[3] = { 0, 0, 0 };
        int disp = rep < reps;
        if(!disp)
            *fb_r_ctrl = ctrl0 & ~1u;
        int old = irq_disable();
        SB_ISTNRM = ISTNRM_RENDER_DONE_MASK;
        uint32_t line = *(volatile uint32_t *)0xA05F810C & 0x3FF; /* SPG_STATUS */
        uint64_t t0 = pc1_now();
        PVR_REG(0x014) = 0xFFFFFFFFu;                    /* STARTRENDER */
        uint32_t seen = 0;
        for(;;) {
            uint32_t v = SB_ISTNRM & ISTNRM_RENDER_DONE_MASK;
            uint32_t now = (uint32_t)(pc1_now() - t0);
            for(int b = 0; b < 3; b++)
                if((v & (1u << b)) && !(seen & (1u << b))) {
                    t[b] = now;
                    seen |= 1u << b;
                }
            /* All three, or 10 ms after TSP's (the video bit may not come), or 4 s. */
            if(seen == ISTNRM_RENDER_DONE_MASK || (t[2] && now > t[2] + 2000000u) || now > 800000000u)
                break;
        }
        SB_ISTNRM = ISTNRM_RENDER_DONE_MASK;
        irq_restore(old);
        *fb_r_ctrl = ctrl0;
        if(len < cap - 128)
            len += snprintf(out + len, cap - len, "HIL: render %s %d video=%lu isp=%lu tsp=%lu disp=%d line=%lu\n", name, rep,
                            (unsigned long)t[0], (unsigned long)t[1], (unsigned long)t[2], disp, (unsigned long)line);
    }
    return len;
}
