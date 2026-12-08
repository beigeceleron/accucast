/* maple_time's cases with a second controller in port B (and the VMU in A1). */
#define CLK 0x08000000u
#define PAD 0x01000000u
#define NOW1 0, 0
static const struct cs cases[] = {
    {"B GETCOND", T(50000), 1, {{1, 0, 9, 1, 4, PAD, NOW1}}},
    {"B DEVINFO", T(50000), 1, {{1, 0, 1, 0, 29, 0, NOW1}}},
    {"B ALLINFO", T(50000), 1, {{1, 0, 2, 0, 49, 0, NOW1}}},
    {"A ALLINFO", T(50000), 1, {{0, 0, 2, 0, 49, 0, NOW1}}},
    {"A GETCOND then B GETCOND", T(50000), 2, {{0, 0, 9, 1, 4, PAD, NOW1}, {1, 0, 9, 1, 4, PAD, NOW1}}},
    {"B GETCOND then A GETCOND", T(50000), 2, {{1, 0, 9, 1, 4, PAD, NOW1}, {0, 0, 9, 1, 4, PAD, NOW1}}},
    {"A B C D GETCOND", T(50000), 4, {{0, 0, 9, 1, 4, PAD, NOW1}, {1, 0, 9, 1, 4, PAD, NOW1}, {2, 0, 9, 1, 1, PAD, NOW1}, {3, 0, 9, 1, 1, PAD, NOW1}}},
    {"A GETCOND then B GETCOND timeout 1000", T(1000), 2, {{0, 0, 9, 1, 4, PAD, NOW1}, {1, 0, 9, 1, 4, PAD, NOW1}}},
    {"A DEVINFO then B DEVINFO", T(50000), 2, {{0, 0, 1, 0, 29, 0, NOW1}, {1, 0, 1, 0, 29, 0, NOW1}}},
    {"A GETCOND then A1 GETCOND clock then B GETCOND", T(50000), 3, {{0, 0, 9, 1, 4, PAD, NOW1}, {0, 1, 9, 1, 3, CLK, NOW1}, {1, 0, 9, 1, 4, PAD, NOW1}}},
    {"B cmd 0x20 n 1", T(50000), 1, {{1, 0, 0x20, 1, 1, PAD, NOW1}}},
    {"B GETCOND 1 Mbps", T(50000) | 0x100, 1, {{1, 0, 9, 1, 4, PAD, NOW1}}},
    {"B1 GETCOND (empty slot) timeout 1000", T(1000), 1, {{1, 1, 9, 1, 1, PAD, NOW1}}},
    {"B GETCOND (back to default)", T(50000), 1, {{1, 0, 9, 1, 4, PAD, NOW1}}},
};
