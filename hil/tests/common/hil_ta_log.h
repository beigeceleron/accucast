/* Logs the TA parameter stream a scene sends, so a fixture can carry the
 * stream the CPU really sent (<scene>.ta_stream.bin) next to the VRAM the
 * hardware's TA built from it. Include this after <kos.h>; it redirects
 * pvr_prim, pvr_list_begin/finish and pvr_scene_begin/finish/begin_rtt to
 * wrappers that record what KallistiOS submits (immediate mode, no DMA):
 *   - every pvr_prim() payload,
 *   - for every list that is closed (by pvr_list_finish, by opening another
 *     list, or by pvr_scene_finish): KOS's blank polygon header for the list
 *     (pvr_blank_polyhdr: PCW = list << 24 | 0x80840012, 28 zero bytes) and the
 *     32-byte End Of List marker,
 *   - the same pair for every enabled list the scene never opened.
 * The log is cleared by each scene begin, so the dump holds the last frame.
 * Not logged: the YUV converter FIFO and anything sent without pvr_prim.
 */
#ifndef HIL_TA_LOG_H
#define HIL_TA_LOG_H

#include <kos.h>
#include <dc/pvr.h>

/* Which lists pvr_init() enabled (opb_sizes[i] != 0). */
void hil_ta_set_lists(const pvr_init_params_t *p);
/* The same, as a bit mask (bit i = list i), for programs that use pvr_init_defaults(). */
void hil_ta_set_mask(uint32_t enabled);
void hil_ta_scene_begin(void);
int hil_ta_scene_begin_rtt(pvr_ptr_t txr, uint32_t w, uint32_t h, uint32_t stride);
int hil_ta_scene_finish(void);
int hil_ta_list_begin(pvr_list_t l);
int hil_ta_list_finish(void);
int hil_ta_prim(const void *data, size_t size);
/* The logged words and their count (0 when nothing or too much was logged). */
const uint32_t *hil_ta_log_words(size_t *count);

#ifndef HIL_TA_LOG_IMPL
#define pvr_prim(d, n) hil_ta_prim((d), (n))
#define pvr_list_begin(l) hil_ta_list_begin(l)
#define pvr_list_finish() hil_ta_list_finish()
#define pvr_scene_begin() hil_ta_scene_begin()
#define pvr_scene_begin_rtt(t, w, h, s) hil_ta_scene_begin_rtt((t), (w), (h), (s))
#define pvr_scene_finish() hil_ta_scene_finish()
#endif

#endif
