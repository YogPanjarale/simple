/* STM32F103C8 with an ILI9341 on SPI1, transmit only: PA5 SCK, PA7 SDI, PA4 CS, PA3 D/C.
 * Commands go in frames of 8 bits, pixels in frames of 16, in all four SPI modes' first and last.
 * No library: each register is an address from the reference manual RM0008. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define RCC_APB2ENR REG(0x40021018)
#define GPIOA_CRL REG(0x40010800)
#define GPIOA_BSRR REG(0x40010810)
#define SPI1_CR1 REG(0x40013000)
#define SPI1_SR REG(0x40013008)
#define SPI1_DR REG(0x4001300C)

#define CS 4
#define DC 3
/* One line, sending; master with software select, clock of 8 MHz / 4. */
#define SETUP (1 << 15 | 1 << 14 | 1 << 9 | 1 << 8 | 1 << 2 | 1 << 3)

static void pin(int n, int high) { GPIOA_BSRR = 1u << (high ? n : n + 16); }

static void settle(void) {
    while (!(SPI1_SR & 1 << 1)) {}
    while (SPI1_SR & 1 << 7) {}
}

static void frame(uint32_t value) {
    while (!(SPI1_SR & 1 << 1)) {}
    SPI1_DR = value;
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

static void block(uint32_t row, uint32_t colour, uint32_t mode) {
    settle();
    SPI1_CR1 = SETUP | mode;
    SPI1_CR1 = SETUP | mode | 1 << 6;
    pin(CS, 0);
    window(0x2A, 20, 59);
    window(0x2B, row, row + 9);
    command(0x2C);
    settle();
    /* The size of a frame changes with the SPI off, so with the display not selected. */
    pin(CS, 1);
    SPI1_CR1 = SETUP | mode;
    SPI1_CR1 = SETUP | mode | 1 << 11 | 1 << 6;
    pin(CS, 0);
    for (uint32_t i = 0; i < 400; i++) frame(colour + i);
    settle();
    pin(CS, 1);
    SPI1_CR1 = SETUP | mode;
}

int main(void) {
    RCC_APB2ENR = 1 << 12 | 1 << 2;
    pin(CS, 1);
    /* PA3 and PA4 outputs, PA5 and PA7 driven by the SPI, PA6 as it was. */
    GPIOA_CRL = 0xB4B33444;
    SPI1_CR1 = SETUP | 1 << 6;
    pin(CS, 0);
    command(0x11);
    command(0x29);
    settle();
    pin(CS, 1);
    /* Mode 0 (CPOL 0, CPHA 0) and mode 3 (both 1): both sample at rising edges. */
    for (uint32_t n = 0;; n++) block(10 + 12 * (n % 20), 0xF800 >> (n % 3 * 5), n % 2 ? 3 : 0);
}
