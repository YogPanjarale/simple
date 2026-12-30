/* RP2040 (Pico) with an ILI9341 on SPI0, nothing read back: GP18 SCK, GP19 SDI, GP17 CS,
 * GP16 D/C. Commands go in frames of 8 bits, pixels in frames of 16. No SDK and no library.
 * Built with arm/programs/start.c and link.ld here. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define RESETS_RESET REG(0x4000C000)
#define CLK_PERI_CTRL REG(0x40008048)
#define CTRL(pad) REG(0x40014004 + 8 * (pad))
#define SIO_OUT_SET REG(0xD0000014)
#define SIO_OUT_CLR REG(0xD0000018)
#define SIO_OE_SET REG(0xD0000024)
#define SSPCR0 REG(0x4003C000)
#define SSPCR1 REG(0x4003C004)
#define SSPDR REG(0x4003C008)
#define SSPSR REG(0x4003C00C)
#define SSPCPSR REG(0x4003C010)

#define CS 17
#define DC 16

/* The second stage: reads with command 03h for the cache, as the SDK's generic one does, then
 * takes the vector table behind it. The ROM checks the sum at the end. */
__attribute__((section(".boot2"), used)) static const uint32_t boot2[64] = {
    0x20004B0A, 0x20046098, 0x48096158, 0x48096018, 0x505821F4, 0x60582000,
    0x60982001, 0x49074806, 0xC8066008, 0x8808F381, 0x00004710, 0x18000000,
    0x001F0300, 0x03000218, 0x10000100, 0xE000ED08,
    [63] = 0xBC682160,
};

static void pin(int n, int high) {
    if (high) SIO_OUT_SET = 1u << n;
    else SIO_OUT_CLR = 1u << n;
}

/* Nothing on the way, and what came in is thrown away. */
static void settle(void) {
    while (SSPSR & 1 << 4) {}
    while (SSPSR & 1 << 2) (void)SSPDR;
}

static void frame(uint32_t value) {
    while (!(SSPSR & 1 << 1)) {}
    SSPDR = value;
}

static void size(uint32_t bits, uint32_t mode) {
    settle();
    SSPCR1 = 0;
    SSPCR0 = (bits - 1) | mode;
    SSPCR1 = 2;
}

static void command(uint8_t code) {
    settle();
    pin(DC, 0);
    frame(code);
    settle();
    pin(DC, 1);
}

static void window(uint8_t code, uint32_t first, uint32_t last) {
    command(code);
    frame(first >> 8);
    frame(first & 0xff);
    frame(last >> 8);
    frame(last & 0xff);
}

int main(void) {
    RESETS_RESET = 0;
    CLK_PERI_CTRL = 1 << 11;
    pin(CS, 1);
    SIO_OE_SET = 1u << CS | 1u << DC;
    CTRL(CS) = 5;
    CTRL(DC) = 5;
    CTRL(18) = 1;
    CTRL(19) = 1;
    SSPCPSR = 4;
    size(8, 0);
    pin(CS, 0);
    command(0x11);
    command(0x29);
    settle();
    pin(CS, 1);
    /* Both modes that sample at rising edges: SPO and SPH both 0 or both 1. */
    for (uint32_t n = 0;; n++) {
        uint32_t row = 10 + 12 * (n % 20), colour = 0xF800 >> (n % 3 * 5), mode = n % 2 ? 3 << 6 : 0;
        size(8, mode);
        pin(CS, 0);
        window(0x2A, 20, 59);
        window(0x2B, row, row + 9);
        command(0x2C);
        size(16, mode);
        for (uint32_t i = 0; i < 400; i++) frame(colour + i);
        settle();
        pin(CS, 1);
    }
}
