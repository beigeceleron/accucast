/* bba_link: how the RTL8139C's link behaves when auto-negotiation is restarted (BMCR bit 9,
 * or with the PHY reset too as dcload-ip and KOS do, BMCR 9200), timed in CPU cycles (performance counter 1):
 *   L <t> bmsr=<BMSR> msr=<MSR> isr=<ISR> anlpar=<ANLPAR>   at the start and at every change
 * of BMSR, MSR or the Link Change bit (ISR bit 5). Interrupts are off throughout; at the end,
 * with the link back, the Link Change bits this caused are cleared so dcload-ip carries on.
 * The bits the drop raises (Link Change and bit 13) are cleared as soon as they are seen, to
 * see whether the link coming up raises them again.
 * Runs `RUNS` restarts.
 */
#include <kos.h>
#include <stdio.h>
#include <string.h>

#define G2B(o) (*(volatile uint8_t *)(0xA1000000 + (o)))
#define G2W(o) (*(volatile uint16_t *)(0xA1000000 + (o)))
#define PMCTR1H (*(volatile uint32_t *)0xFF100004)
#define PMCTR1L (*(volatile uint32_t *)0xFF100008)
#define PMCR1 (*(volatile uint16_t *)0xFF000084)
#define RUNS 3

static char logbuf[16 * 1024];
static int logn;
#define LOG(...) do { if(logn < (int)sizeof logbuf - 200) logn += snprintf(logbuf + logn, sizeof logbuf - logn, __VA_ARGS__); } while(0)

static uint64_t now(void) {
    uint32_t h1, l, h2;
    do { h1 = PMCTR1H; l = PMCTR1L; h2 = PMCTR1H; } while(h1 != h2);
    return ((uint64_t)(h1 & 0xFFFF) << 32) | l;
}

int main(void) {
    int old = irq_disable();
    if((PMCR1 & 0xC000) != 0xC000) { PMCR1 = 0x0000; PMCR1 = 0x2000; PMCR1 = 0xC023; }
    const uint64_t SEC = 200000000ull;
    for(int run = 0; run < RUNS; run++) {
        uint64_t t0 = now();
        uint16_t bmcr = G2W(0x1762);
        LOG("L run %d bmcr=%04x\n", run, bmcr);
        uint16_t pb = G2W(0x1764), pi = G2W(0x173e) & 0x20;
        uint8_t pm = G2B(0x1758);
        LOG("L %llu bmsr=%04x msr=%02x isr=%04x anlpar=%04x\n", 0ull, pb, pm, G2W(0x173e), G2W(0x1768));
        /* dcload-ip and KOS write 9200 (PHY reset, auto-negotiation on, restart). */
        static const uint16_t how[RUNS] = { 0x9200, 0x9200, 0x1300 };
        G2W(0x1762) = how[run];
        LOG("L wrote bmcr=%04x reads=%04x bmsr=%04x\n", how[run], G2W(0x1762), G2W(0x1764));
        uint64_t up = 0;
        int cleared = 0;
        for(;;) {
            uint64_t t = now() - t0;
            uint16_t b = G2W(0x1764), i = G2W(0x173e) & 0x20;
            uint8_t m = G2B(0x1758);
            if(b != pb || i != pi || m != pm) {
                LOG("L %llu bmsr=%04x msr=%02x isr=%04x anlpar=%04x\n", (unsigned long long)t, b, m,
                    G2W(0x173e), G2W(0x1768));
                pb = b; pi = i; pm = m;
                if((b & 0x24) == 0x24 && !up) up = t;
                /* Clear what the drop raised, to see whether the link coming up raises it again. */
                if(i && !(b & 0x04) && !cleared) {
                    G2W(0x173e) = 0x2020;
                    cleared = 1;
                    pi = G2W(0x173e) & 0x20;
                    LOG("L %llu cleared isr=%04x\n", (unsigned long long)(now() - t0), G2W(0x173e));
                }
            }
            /* Half a second past the link coming back (to catch a late Link Change), or 15 s. */
            if((up && t > up + SEC / 2) || t > 15 * SEC) break;
        }
        LOG("L end %llu bmcr=%04x\n", (unsigned long long)(now() - t0), G2W(0x1762));
        G2W(0x173e) = 0x2020;
        /* A second between runs. */
        uint64_t w = now();
        while(now() - w < SEC) {}
    }
    irq_restore(old);
    char *s = logbuf;
    while(*s) {
        char *e = strchr(s, '\n');
        if(!e) break;
        *e = 0;
        printf("%s\n", s);
        s = e + 1;
    }
    printf("L done\n");
    return 0;
}
