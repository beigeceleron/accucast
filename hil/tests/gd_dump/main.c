/* gd_dump: the disc in the console's drive (on the HIL console, the dcload-ip image on its
 * GDemu) as the boot ROM's GD-ROM syscalls see it, for the emulator's copy of it:
 *
 *   GD status=<drive status> type=<disc type>
 *   GD toc low entry[i]=... first=... last=... leadout=...   (GETTOC2, single-density area)
 *   GD toc high rv=...                                       (high-density area: none on a CD)
 *   GD ses <n> rv=... <bytes>                                (GETSES for sessions 0-2)
 *   GD read <track> fad=<first> n=<count> bad=<count> first_bad=<fad> rv=<last error>
 *
 * and every sector of each track, whole (2352 bytes, PIO), to <HIL_OUT_DIR>/track<N>.raw
 * (a sector that fails is written as zeros and listed). Read only: the drive is left
 * re-initialised to KOS's defaults.
 *
 *   make HIL_OUT_DIR=/abs/path && dc-tool-ip -t $DC_IP -x gd_dump.elf
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>
#include "../common/hil_capture.h"

static uint8_t sec[2352] __attribute__((aligned(32)));
/* A whole track, written to the host in one call (hundreds of small dcload writes in a
   row have stalled). */
static uint8_t trackbuf[1200 * 2352] __attribute__((aligned(32)));

static void dump_track(int track, uint32_t fad0, uint32_t fad1) {
    char path[256];
    snprintf(path, sizeof path, "/pc" HIL_OUT_DIR "/track%d.raw", track);
    file_t f = fs_open(path, O_WRONLY | O_TRUNC);
    if(f < 0) {
        printf("GD read %d cannot open %s\n", track, path);
        return;
    }
    int bad = 0, run = 0, rv = 0;
    uint32_t first_bad = 0, fad = fad0;
    /* Stops after 8 failures in a row: past the end of a session (lead-out, gaps) every
       read fails, slowly. */
    size_t len = 0;
    for(; fad < fad1 && run < 8 && len + sizeof sec <= sizeof trackbuf; fad++) {
        if((fad - fad0) % 64 == 0) printf("GD at %d fad=%lu\n", track, (unsigned long)fad);
        int r = cdrom_read_sectors_ex(sec, fad, 1, false);
        if(r != ERR_OK) {
            if(!bad) first_bad = fad;
            bad++;
            run++;
            rv = r;
            memset(sec, 0, sizeof sec);
        } else {
            run = 0;
        }
        memcpy(trackbuf + len, sec, sizeof sec);
        len += sizeof sec;
    }
    fad1 = fad;
    fs_write(f, trackbuf, len);
    fs_close(f);
    printf("GD read %d fad=%lu n=%lu bad=%d first_bad=%lu rv=%d\n", track, (unsigned long)fad0,
           (unsigned long)(fad1 - fad0), bad, (unsigned long)first_bad, rv);
}

int main(void) {
    int status = -1, type = -1;
    int rv = cdrom_get_status(&status, &type);
    printf("GD status=%d type=%d rv=%d\n", status, type, rv);

    static cd_toc_t toc;
    memset(&toc, 0xEE, sizeof toc);
    rv = cdrom_read_toc(&toc, false);
    printf("GD toc low rv=%d first=%08lx last=%08lx leadout=%08lx\n", rv,
           (unsigned long)toc.first, (unsigned long)toc.last, (unsigned long)toc.leadout_sector);
    for(int i = 0; i < 99; i++)
        if(toc.entry[i] != 0xFFFFFFFF)
            printf("GD toc low entry[%d]=%08lx\n", i, (unsigned long)toc.entry[i]);
    static cd_toc_t toc_hi;
    memset(&toc_hi, 0xEE, sizeof toc_hi);
    rv = cdrom_read_toc(&toc_hi, true);
    printf("GD toc high rv=%d first=%08lx last=%08lx leadout=%08lx\n", rv,
           (unsigned long)toc_hi.first, (unsigned long)toc_hi.last, (unsigned long)toc_hi.leadout_sector);

    for(int s = 0; s < 3; s++) {
        static uint8_t buf[32] __attribute__((aligned(32)));
        memset(buf, 0xEE, sizeof buf);
        static uint32_t params[16];
        memset(params, 0, sizeof params);
        params[0] = s;
        params[1] = (uint32_t)buf;
        rv = cdrom_exec_cmd(CD_CMD_GETSES, params);
        printf("GD ses %d rv=%d", s, rv);
        for(int i = 0; i < 8; i++) printf(" %02x", buf[i]);
        printf("\n");
    }

    if(toc.first == 0xEEEEEEEE) return 0;
    int t0 = TOC_TRACK(toc.first), t1 = TOC_TRACK(toc.last);
    cdrom_change_datatype(CDROM_READ_WHOLE_SECTOR, 0, 2352);
    for(int t = t0; t <= t1; t++) {
        uint32_t fad0 = TOC_LBA(toc.entry[t - 1]);
        uint32_t fad1 = t < t1 ? TOC_LBA(toc.entry[t]) : TOC_LBA(toc.leadout_sector);
        printf("GD track %d ctrl=%lx adr=%lx fad=%lu..%lu\n", t, (unsigned long)TOC_CTRL(toc.entry[t - 1]),
               (unsigned long)TOC_ADR(toc.entry[t - 1]), (unsigned long)fad0, (unsigned long)fad1);
        /* Session 1's track ends at its own lead-out, far before track 2: read at most
           what a TAO audio track of this disc holds, the reads past it fail and say so. */
        if(fad1 - fad0 > 20000) fad1 = fad0 + 20000;
        dump_track(t, fad0, fad1);
    }
    cdrom_reinit();
    printf("GD done\n");
    return 0;
}
