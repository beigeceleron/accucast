/* vmu_rw: write a file to the VMU in A1 through KOS's /vmu file system, read it
 * back, list the card, and delete the file again.
 *
 * On the console this writes to (and then removes from) the real card in the
 * controller's first slot; it needs 2 free blocks. On the emulator,
 * crates/accucast-core/tests/elf_suites.rs checks the lines and looks for the file in
 * the card image.
 *
 *   dc-tool-ip -t $DC_IP -x vmu_rw.elf | grep '^VMU '
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define PATH "/vmu/a1/EMUTEST"

int main(int argc, char **argv) {
    int keep = argc > 1; /* not used by dcload; kept for a manual run */
    maple_device_t *dev = maple_enum_type(0, MAPLE_FUNC_MEMCARD);
    if(!dev) {
        printf("VMU none\n");
        return 0;
    }
    printf("VMU unit=%c%d name=%.13s funcs=%08lx fd0=%08lx\n", 'A' + dev->port, dev->unit,
           dev->info.product_name, (unsigned long)dev->info.functions,
           (unsigned long)dev->info.function_data[0]);
    printf("VMU free=%d\n", vmufs_free_blocks(dev));

    char msg[600];
    for(int i = 0; i < (int)sizeof(msg); i++)
        msg[i] = 'a' + i % 26;
    file_t f = fs_open(PATH, O_WRONLY | O_CREAT | O_TRUNC);
    if(f < 0) {
        printf("VMU open for write failed\n");
        return 0;
    }
    ssize_t w = fs_write(f, msg, sizeof(msg));
    fs_close(f);
    printf("VMU wrote=%d\n", (int)w);
    printf("VMU free=%d\n", vmufs_free_blocks(dev));

    char back[600] = {0};
    f = fs_open(PATH, O_RDONLY);
    ssize_t r = f >= 0 ? fs_read(f, back, sizeof(back)) : -1;
    if(f >= 0)
        fs_close(f);
    printf("VMU read=%d match=%d\n", (int)r, r == (ssize_t)sizeof(msg) && !memcmp(back, msg, sizeof(msg)));

    file_t d = fs_open("/vmu/a1", O_RDONLY | O_DIR);
    const dirent_t *e;
    while(d >= 0 && (e = fs_readdir(d)))
        printf("VMU dir %s %d\n", e->name, (int)e->size);
    if(d >= 0)
        fs_close(d);

    if(!keep) {
        printf("VMU unlink=%d\n", fs_unlink(PATH));
        printf("VMU free=%d\n", vmufs_free_blocks(dev));
    }
    return 0;
}
