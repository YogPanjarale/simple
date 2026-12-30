/* SAMD21G18A (XIAO) with an ILI9341 on SERCOM0, receiver off: PA07 SCK, PA06 SDI, PA10 CS,
 * PA11 D/C. No library: each register is an address from the datasheet DS40001882. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define REG16(address) (*(volatile uint16_t *)(address))
#define REG8(address) (*(volatile uint8_t *)(address))
#define PM_APBCMASK REG(0x40000420)
#define GCLK_CLKCTRL REG16(0x40000C02)
#define DIRSET REG(0x41004408)
#define OUTCLR REG(0x41004414)
#define OUTSET REG(0x41004418)
#define PMUX(pin) REG8(0x41004430 + (pin) / 2)
#define PINCFG(pin) REG8(0x41004440 + (pin))
#define CTRLA REG(0x42000800)
#define CTRLB REG(0x42000804)
#define BAUD REG8(0x4200080C)
#define INTFLAG REG8(0x42000818)
#define DATA REG16(0x42000828)

#define CS 10
#define DC 11

static void pin(int n, int high) {
    if (high) OUTSET = 1u << n;
    else OUTCLR = 1u << n;
}

static void settle(void) {
    while (!(INTFLAG & 2)) {}
}

static void byte(uint32_t value) {
    while (!(INTFLAG & 1)) {}
    INTFLAG = 2;
    DATA = value;
}

static void command(uint8_t code) {
    pin(DC, 0);
    byte(code);
    settle();
    pin(DC, 1);
}

static void window(uint8_t code, uint32_t first, uint32_t last) {
    command(code);
    byte(first >> 8);
    byte(first & 0xff);
    byte(last >> 8);
    byte(last & 0xff);
    settle();
}

int main(void) {
    PM_APBCMASK |= 1 << 2;
    GCLK_CLKCTRL = 1 << 14 | 0x14;
    DIRSET = 1u << CS | 1u << DC;
    pin(CS, 1);
    /* Function D (SERCOM0 alternate) on PA06 and PA07. */
    PMUX(6) = 0x33;
    PINCFG(6) = 1;
    PINCFG(7) = 1;
    /* Master, data on pad 2 and clock on pad 3, mode 0. */
    CTRLA = 3 << 2 | 1 << 16;
    BAUD = 0;
    CTRLA |= 2;
    pin(CS, 0);
    command(0x11);
    command(0x29);
    pin(CS, 1);
    for (uint32_t n = 0;; n++) {
        uint32_t row = 10 + 12 * (n % 20), colour = 0xF800 >> (n % 3 * 5);
        pin(CS, 0);
        window(0x2A, 20, 59);
        window(0x2B, row, row + 9);
        command(0x2C);
        for (uint32_t i = 0; i < 400; i++) {
            byte((colour + i) >> 8);
            byte((colour + i) & 0xff);
        }
        settle();
        pin(CS, 1);
    }
}
