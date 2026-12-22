/* bba_wire: the Broadband Adapter receiving from the network, for the emulator's model. The
 * chip is taken over from dcload-ip as in bba_time. The console asks a program on the host
 * (hil/tools/bba_wire_host.py) for bursts of UDP datagrams; the host is faster than the
 * console's 100 Mbit/s, so behind a long first frame the rest wait in the switch and arrive one
 * right after the other. Interrupts off; frames are seen at Holly's external interrupt
 * status (a read about 18 cycles), ISR's bit cleared after each.
 *
 *   X <config> <n>: <size>@<cycles> ...     frames of one burst: size without FCS (from the
 *                                           ring), and ROK's time from the first one's
 *   D <config> <n>: <isr>@<cycles> ... tsd <TSD> sizes ...
 *                                           nine long frames arriving; at the first ROK the
 *                                           console sends a long one of its own (0)
 *   V ...                                   ten long frames into an 8 KB ring nobody reads
 * Build with HOST_IP=, DC_IP= (neither is logged).
 */
#include "../common/bba_chip.h"

#define HOST_PORT 47000
#define MY_PORT 40000
#define RING 16384

static uint8_t my_ip[4], host_ip[4], host_mac[6];
static uint32_t seq;

static void parse_ip(const char *s, uint8_t *ip) {
    int a, b, c, d;
    sscanf(s, "%d.%d.%d.%d", &a, &b, &c, &d);
    ip[0] = a; ip[1] = b; ip[2] = c; ip[3] = d;
}

static uint8_t rx8(uint32_t at) { return G2B(SRAM + at); }

/* Put a frame in the next transmit buffer and send it. */
static void put_frame(const uint8_t *f, int len) {
    static uint32_t w[400];
    memset(w, 0, sizeof w);
    memcpy(w, f, len);
    if(len < 60) len = 60;
    for(int i = 0; i < 100000 && !(G2L(TSD(txk)) & 0x2000); i++) {}
    for(int i = 0; i < (len + 3) / 4; i++) G2L(TXBUF(txk) + 4 * i) = w[i];
    wait_g2();
    go(len | 2 << 16);
}

/* Ask who has the host's address: its answer has its MAC, and the question keeps the
 * console in its ARP table. */
static int arp(void) {
    uint8_t f[42] = {255, 255, 255, 255, 255, 255, [12] = 8, 6, 0, 1, 8, 0, 6, 4, 0, 1};
    memcpy(f + 6, mac, 6);
    memcpy(f + 22, mac, 6);
    memcpy(f + 28, my_ip, 4);
    memcpy(f + 38, host_ip, 4);
    for(int tries = 0; tries < 20; tries++) {
        uint32_t at = G2W(CBR);
        G2W(CAPR) = at - 16;
        put_frame(f, 42);
        uint32_t s = CTR();
        while(CTR() - s < 20000000) {
            uint32_t end = G2W(CBR);
            G2W(ISR) = 0xFFFF;
            spin(20000);
            while(at != end && ((end - at) & 0xFFFF) < RING) {
                uint32_t p = at % RING, h = G2L(SRAM + p);
                if((h >> 16) == 0xFFF0) break;
                if(rx8(p + 16) == 8 && rx8(p + 17) == 6 && rx8(p + 25) == 2 && rx8(p + 32) == host_ip[0]
                   && rx8(p + 35) == host_ip[3]) {
                    for(int i = 0; i < 6; i++) host_mac[i] = rx8(p + 26 + i);
                    return 1;
                }
                at = (at + (h >> 16) + 4 + 3) & 0xFFFC;
            }
        }
    }
    return 0;
}

static void ask(const uint16_t *sizes, int n) {
    static uint8_t f[256];
    int len = 42 + 10 + 2 * n;
    memset(f, 0, sizeof f);
    memcpy(f, host_mac, 6);
    memcpy(f + 6, mac, 6);
    f[12] = 8;
    uint8_t *ip = f + 14;
    int tot = len - 14;
    ip[0] = 0x45; ip[2] = tot >> 8; ip[3] = tot; ip[8] = 64; ip[9] = 17;
    memcpy(ip + 12, my_ip, 4);
    memcpy(ip + 16, host_ip, 4);
    uint32_t sum = 0;
    for(int i = 0; i < 20; i += 2) sum += ip[i] << 8 | ip[i + 1];
    sum = (sum & 0xFFFF) + (sum >> 16);
    sum = ~((sum & 0xFFFF) + (sum >> 16));
    ip[10] = sum >> 8; ip[11] = sum;
    uint8_t *u = f + 34;
    u[0] = MY_PORT >> 8; u[1] = MY_PORT & 255; u[2] = HOST_PORT >> 8; u[3] = HOST_PORT & 255;
    u[4] = (tot - 20) >> 8; u[5] = tot - 20; /* no UDP checksum */
    u[8] = 'B'; u[9] = 'B'; u[10] = 'A'; u[11] = 'Q';
    seq++;
    u[12] = seq >> 24; u[13] = seq >> 16; u[14] = seq >> 8; u[15] = seq;
    u[16] = n >> 8; u[17] = n;
    for(int i = 0; i < n; i++) { u[18 + 2 * i] = sizes[i] >> 8; u[19 + 2 * i] = sizes[i]; }
    put_frame(f, len);
}

static struct { uint32_t t; uint16_t isr; } ev[64];

/* Ask for a burst and note when each frame is in (at most `n`, 25 ms). With `tsd`, send that
 * descriptor at the first, and note ISR at each event. */
static int catch_burst(const uint16_t *sizes, int n, uint32_t tsd) {
    int got = 0, want = n + (tsd ? 1 : 0);
    spin(400000);
    G2W(CAPR) = G2W(CBR) - 16;
    ask(sizes, n);
    /* The request's own TOK is over before the first frame is here. */
    spin(8000);
    G2W(ISR) = 0xFFFF;
    G2W(IMR) = tsd ? ROK | TOK | 0x5A : ROK;
    wait_g2();
    uint32_t s = CTR(), t;
    while(got < want && got < 64) {
        do { t = CTR(); } while(!(ISTEXT & EXT_BBA) && t - s < 5000000);
        if(t - s >= 5000000) break;
        uint16_t isr = ROK;
        if(tsd) isr = G2W(ISR);
        G2W(ISR) = isr;
        if(tsd && !got) go(tsd);
        ev[got].t = t;
        ev[got++].isr = isr;
        uint32_t a = CTR();
        while((ISTEXT & EXT_BBA) && CTR() - a < 600) {}
    }
    G2W(IMR) = 0;
    spin(100000);
    return got;
}

/* The sizes of the frames in the ring from `at` on. */
static int ring_sizes(uint32_t at, uint16_t *out, int max) {
    int n = 0;
    uint32_t end = G2W(CBR);
    while(at != end && n < max) {
        out[n++] = (G2L(SRAM + at % RING) >> 16) - 4;
        at = (at + out[n - 1] + 4 + 4 + 3) & 0xFFFC;
        if(((end - at) & 0xFFFF) > RING) break;
    }
    return n;
}

static const struct { const char *name; uint32_t rcr; } cfgs[] = {
    {"dcload", RCR_DC}, {"kos", 0x0E8A}, {"rx16,16", RCR_DC & ~0xE700}, {"rxmax,64", RCR_DC | 0x700},
    {"rx32,256", (RCR_DC & ~0xE000) | 0x8000}, {"rx32,all", RCR_DC | 0xE000}, {"rxmax,all", RCR_DC | 0xE700},
};

static void arrivals(void) {
    static const uint16_t sizes[] = {60, 64, 100, 128, 256, 512, 1024, 1514};
    uint16_t in[64];
    for(unsigned c = 0; c < sizeof cfgs / sizeof cfgs[0]; c++) {
        setup(TCR_WIRE, cfgs[c].rcr);
        arp();
        for(int q = 0; q < 8; q++)
            for(int r = 0; r < 3; r++) {
                uint16_t z = sizes[q];
                const uint16_t want[] = {1514, 60, 60, z, 60, z, z, 60};
                uint32_t at = G2W(CBR);
                spin(400000);
                at = G2W(CBR);
                int n = catch_burst(want, 8, 0), m = ring_sizes(at, in, 64);
                LOG("X %s %d/%d:", cfgs[c].name, n, m);
                for(int i = 0; i < n && i < m; i++) LOG(" %u@%lu", in[i], UL(ev[i].t - ev[0].t));
                LOG("\n");
            }
    }
}

static void duplex(void) {
    static const struct { const char *name; uint32_t tcr, rcr, thr; } ds[] = {
        {"dcload", TCR_WIRE, RCR_DC, 2 << 16}, {"thr8", TCR_WIRE, RCR_DC, 0}, {"thr256", TCR_WIRE, RCR_DC, 8 << 16},
        {"thr2016", TCR_WIRE, RCR_DC, 63 << 16}, {"kos", 0x600, 0x0E8A, 0}, {"kos,thr2016", 0x600, 0x0E8A, 63 << 16},
    };
    static const uint16_t want[9] = {1514, 1514, 1514, 1514, 1514, 1514, 1514, 1514, 1514};
    uint16_t in[64];
    for(unsigned c = 0; c < sizeof ds / sizeof ds[0]; c++)
        for(int r = 0; r < 4; r++) {
            setup(ds[c].tcr, ds[c].rcr);
            arp();
            spin(400000);
            uint32_t at = G2W(CBR);
            /* The frame to send goes to the console itself: the switch keeps it. It is in the
             * buffer after the request's. */
            int k = (txk + 1) & 3;
            for(int i = 0; i < 1520; i += 4) G2L(TXBUF(k) + i) = i;
            uint32_t w[3];
            memcpy(w, mac, 6);
            memcpy((uint8_t *)w + 6, mac, 6);
            for(int i = 0; i < 3; i++) G2L(TXBUF(k) + 4 * i) = w[i];
            G2L(TXBUF(k) + 12) = 0x0000B588;
            int n = catch_burst(want, 9, 1514 | ds[c].thr), m = ring_sizes(at, in, 64);
            LOG("D %s %d/%d:", ds[c].name, n, m);
            for(int i = 0; i < n; i++) LOG(" %x@%lu", ev[i].isr, UL(ev[i].t - ev[0].t));
            LOG(" tsd %08lx isr %04x mpc %lu sizes", UL(G2L(TSD(k))), G2W(ISR), UL(G2L(MPC)));
            for(int i = 0; i < m; i++) LOG(" %u", in[i]);
            LOG("\n");
        }
}

static void state(const char *what) {
    LOG("V %-24s cmd %02x capr %04x cbr %04x isr %04x mpc %lu\n", what, G2B(CMD), G2W(CAPR), G2W(CBR), G2W(ISR),
        UL(G2L(MPC)));
}

static void overflow(void) {
    static const uint16_t want[10] = {1514, 1514, 1514, 1514, 1514, 1514, 1514, 1514, 1514, 1514};
    for(int r = 0; r < 3; r++) {
        setup(TCR_WIRE, RCR_DC);
        arp();
        G2L(RCR) = RCR_DC & ~0x1800;
        setup(TCR_WIRE, RCR_DC & ~0x1800);
        ask(want, 10);
        spin(2000000);
        state("ten long frames");
        G2W(CAPR) = 1520 - 16;
        state("one read");
        G2W(ISR) = 0xFFFF;
        spin(200000);
        state("isr cleared");
        G2W(CAPR) = G2W(CBR) - 16;
        G2W(ISR) = 0xFFFF;
        spin(200000);
        state("all read, isr cleared");
    }
}

int main(void) {
    take_over("bba_wire");
    parse_ip(STR(DC_IP_RAW), my_ip);
    parse_ip(STR(HOST_IP_RAW), host_ip);
    relink();
    for(int i = 0; i < 15; i++) spin(20000000); /* the switch forwards some time after the link is up */
    int ok = arp();
    LOG("I host %s\n", ok ? "answers" : "does not answer");
    if(ok) {
        arrivals();
        duplex();
        overflow();
    }
    hand_back();
    return 0;
}
