/* Hardware-in-the-loop capture helpers for accucast-hil.
 *
 * hil_capture_render() must be called once the PVR is idle after the scene
 * of interest has been rendered by KOS. It:
 *   1. snapshots the PVR register block (0x005F8000..0x005FA000),
 *   2. saves and then zeroes the render target (FB_W_SOF1),
 *   3. dumps 8 MB VRAM (64-bit path)          -> vram_pre.bin
 *   4. re-issues STARTRENDER and polls for TSP render-done,
 *   5. dumps 8 MB VRAM again                    -> vram_post.bin
 *   6. reports whether the re-render reproduced KOS's original output.
 *
 * Files are written to /pc<HIL_OUT_DIR>/ through dcload.
 */
#ifndef HIL_CAPTURE_H
#define HIL_CAPTURE_H

/* The build passes HIL_OUT_DIR_RAW unquoted (kos-cc mangles quoted -D
   strings); turn it into a string literal here. The path must not
   contain spaces or commas. */
#ifndef HIL_OUT_DIR_RAW
#error "HIL_OUT_DIR_RAW must be defined (absolute host path for dumps)"
#endif
#define HIL_STR_(x) #x
#define HIL_STR(x) HIL_STR_(x)
#define HIL_OUT_DIR HIL_STR(HIL_OUT_DIR_RAW)

/* Returns 0 on success. Prints "HIL: done" as its final line on success. */
int hil_capture_render(void);

/* Same as hil_capture_render() but prefixes every output file with
   "<name>." and does not print "HIL: done" (the caller does, once all
   scenes are captured). */
int hil_capture_scene(const char *name);
/* Time the scene's render (see hil_capture.c), appending to out[len..cap). */
int hil_time_render(char *out, int len, int cap, const char *name, int reps);

/* Render the same scene for a few frames and leave the PVR idle. */
void hil_render_frames(void (*draw)(void), int frames);

/* CPU cycles each of the last hil_render_frames' draw() calls took (performance counter
   2), and a switch that stops it printing them and its steps: every printf is a round
   trip to the host, and a run of hundreds of them back to back has stalled in dcload. */
#define HIL_MAX_FRAMES 8
extern uint32_t hil_draw_cycles[HIL_MAX_FRAMES];
extern int hil_quiet;
/* What counter 2 counts across a draw: a PMCR event (0x23, CPU cycles, unless changed). */
extern int hil_count_mode;

#endif
