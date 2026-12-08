/* maple_time's cases with a VMU in A1 (unit 1). Read-only on the card: BREAD and
 * GETMINFO only; the one write is to the LCD (the picture, not the flash). */
#define CLK 0x08000000u
#define LCD 0x04000000u
#define MEM 0x02000000u
#define NOW1 0, 0
#define W1(v) 1, (v)
static const struct cs cases[] = {
    {"A1 DEVINFO", T(50000), 1, {{0, 1, 1, 0, 29, 0, NOW1}}},
    {"A1 ALLINFO", T(50000), 1, {{0, 1, 2, 0, 49, 0, NOW1}}},
    {"A1 GETCOND clock", T(50000), 1, {{0, 1, 9, 1, 3, CLK, NOW1}}},
    {"A1 BREAD clock", T(50000), 1, {{0, 1, 11, 2, 4, CLK, W1(0)}}},
    {"A1 GETMINFO memcard", T(50000), 1, {{0, 1, 10, 2, 8, MEM, W1(0)}}},
    {"A1 GETMINFO lcd", T(50000), 1, {{0, 1, 10, 2, 3, LCD, W1(0)}}},
    {"A1 BREAD block 0", T(50000), 1, {{0, 1, 11, 2, 131, MEM, W1(0)}}},
    {"A1 BREAD block 255", T(50000), 1, {{0, 1, 11, 2, 131, MEM, W1(0xFF000000)}}},
    {"A1 BREAD block 256", T(50000), 1, {{0, 1, 11, 2, 1, MEM, W1(0x00010000)}}},
    {"A1 GETCOND memcard", T(50000), 1, {{0, 1, 9, 1, 1, MEM, NOW1}}},
    {"A1 GETMINFO clock", T(50000), 1, {{0, 1, 10, 2, 1, CLK, W1(0)}}},
    {"A1 cmd 0x20 n 1", T(50000), 1, {{0, 1, 0x20, 1, 1, MEM, NOW1}}},
    {"A1 cmd 0x20 n 16", T(50000), 1, {{0, 1, 0x20, 16, 1, MEM, NOW1}}},
    {"A1 GETCOND clock n 0", T(50000), 1, {{0, 1, 9, 0, 1, 0, NOW1}}},
    {"A1 BREAD block 0 n 1", T(50000), 1, {{0, 1, 11, 1, 1, MEM, NOW1}}},
    {"A1 BWRITE lcd", T(50000), 1, {{0, 1, 12, 50, 1, LCD, W1(0)}}},
    {"A GETCOND", T(50000), 1, {{0, 0, 9, 1, 4, 0x01000000, NOW1}}},
    {"A GETCOND then A1 GETCOND clock", T(50000), 2, {{0, 0, 9, 1, 4, 0x01000000, NOW1}, {0, 1, 9, 1, 3, CLK, NOW1}}},
    {"A1 BREAD block 0 then A GETCOND", T(50000), 2, {{0, 1, 11, 2, 131, MEM, W1(0)}, {0, 0, 9, 1, 4, 0x01000000, NOW1}}},
    {"A1 DEVINFO timeout 1000", T(1000), 1, {{0, 1, 1, 0, 29, 0, NOW1}}},
    {"A1 BREAD block 0 timeout 4000", T(4000), 1, {{0, 1, 11, 2, 131, MEM, W1(0)}}},
    {"A1 BREAD block 0 1 Mbps", T(50000) | 0x100, 1, {{0, 1, 11, 2, 131, MEM, W1(0)}}},
    {"A1 GETCOND clock 1 Mbps", T(50000) | 0x100, 1, {{0, 1, 9, 1, 3, CLK, NOW1}}},
    {"A1 GETCOND clock (back to default)", T(50000), 1, {{0, 1, 9, 1, 3, CLK, NOW1}}},
};
