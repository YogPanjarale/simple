/* Arduino Zero: a potentiometer on A0 (PA02) sets how many of four LEDs on pins 7, 6, 5 and 4
 * are lit, and the LED of the board on pin 13 changes every 500 ms. The serial port on pin 1
 * prints the number of lit LEDs at 115200 baud.
 *
 * No library: each register is an address from the SAM D21 datasheet, DS40001882. */
#include <stdint.h>

#define R8(address) (*(volatile uint8_t *)(address))
#define R16(address) (*(volatile uint16_t *)(address))
#define R32(address) (*(volatile uint32_t *)(address))

/* Clocks and flash, chapters 15 to 17 and 22. */
#define PM_APBCMASK R32(0x40000420)
#define SYSCTRL_PCLKSR R32(0x4000080C)
#define SYSCTRL_DFLLCTRL R16(0x40000824)
#define SYSCTRL_DFLLVAL R32(0x40000828)
#define GCLK_STATUS R8(0x40000C01)
#define GCLK_CLKCTRL R16(0x40000C02)
#define GCLK_GENCTRL R32(0x40000C04)
#define NVMCTRL_CTRLB R32(0x41004004)
#define DFLL_COARSE (R32(0x00806024) >> 26)
/* Pins of port A, chapter 23. */
#define PORT_DIRSET R32(0x41004408)
#define PORT_OUTCLR R32(0x41004414)
#define PORT_OUTSET R32(0x41004418)
#define PORT_OUTTGL R32(0x4100441C)
#define PMUX(pin) R8(0x41004430 + (pin) / 2)
#define PINCFG(pin) R8(0x41004440 + (pin))
/* Serial block 0 as a serial port, chapters 25 and 26. */
#define CTRLA R32(0x42000800)
#define CTRLB R32(0x42000804)
#define BAUD R16(0x4200080C)
#define INTFLAG R8(0x42000818)
#define SYNCBUSY R32(0x4200081C)
#define DATA R8(0x42000828)
/* Converter, chapter 33. */
#define ADC_CTRLA R8(0x42004000)
#define ADC_REFCTRL R8(0x42004001)
#define ADC_AVGCTRL R8(0x42004002)
#define ADC_CTRLB R16(0x42004004)
#define ADC_SWTRIG R8(0x4200400C)
#define ADC_INPUTCTRL R32(0x42004010)
#define ADC_INTFLAG R8(0x42004018)
#define ADC_STATUS R8(0x42004019)
#define ADC_RESULT R16(0x4200401A)
/* The tick of the core. */
#define SYST_CSR R32(0xE000E010)
#define SYST_RVR R32(0xE000E014)
#define SYST_CVR R32(0xE000E018)

#define LED (1u << 17) /* pin 13 */

/* The four LEDs from the left: pins 7 (PA21), 6 (PA20), 5 (PA15) and 4 (PA08). */
static const uint8_t bar[4] = {21, 20, 15, 8};

static volatile uint32_t now; /* milliseconds */

void systick(void) { now++; }

static void clock_for(uint32_t channel) {
    GCLK_CLKCTRL = 1 << 14 | channel;
    while (GCLK_STATUS & 0x80) {}
}

/* The digital oscillator runs freely at 48 MHz and drives everything. */
static void clocks(void) {
    NVMCTRL_CTRLB |= 1 << 1;
    SYSCTRL_DFLLCTRL = 2;
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    SYSCTRL_DFLLVAL = DFLL_COARSE << 10 | 512;
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    GCLK_GENCTRL = 1 << 16 | 7 << 8;
    while (GCLK_STATUS & 0x80) {}
    SYST_RVR = 48000 - 1;
    SYST_CVR = 0;
    SYST_CSR = 7;
}

static void function(uint32_t pin, uint32_t letter) {
    uint32_t shift = pin % 2 * 4;
    PMUX(pin) = (PMUX(pin) & ~(15 << shift)) | letter << shift;
    PINCFG(pin) = 1;
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(INTFLAG & 1)) {}
        DATA = (uint8_t)*text;
    }
}

static uint32_t measure(void) {
    ADC_SWTRIG = 2;
    while (!(ADC_INTFLAG & 1)) {}
    return ADC_RESULT;
}

int main(void) {
    clocks();
    PM_APBCMASK |= 1 << 16 | 1 << 2; /* converter, serial block 0 */
    clock_for(20);
    clock_for(30);

    uint32_t outputs = LED;
    for (uint32_t i = 0; i < 4; i++) outputs |= 1u << bar[i];
    PORT_DIRSET = outputs;
    function(2, 1);  /* A0: analog */
    function(10, 2); /* pin 1: serial output */

    /* 115200 baud from 48 MHz with sixteen samples a bit; data leaves on pad 2. */
    BAUD = 63019;
    CTRLB = 1 << 16;
    CTRLA = 1 << 30 | 3 << 20 | 1 << 16 | 1 << 2;
    CTRLA |= 2;
    while (SYNCBUSY) {}

    /* Half of the input against half of the supply, mean of 16, 48 MHz / 32. */
    ADC_REFCTRL = 2;
    ADC_AVGCTRL = 4 << 4 | 4;
    ADC_CTRLB = 3 << 8 | 1 << 4;
    ADC_INPUTCTRL = 0x0F001800;
    ADC_CTRLA = 2;
    while (ADC_STATUS & 0x80) {}

    put("Zero is running\r\n");
    uint32_t next = 0, blink = 500, shown = ~0u;
    for (;;) {
        /* Five equal steps of the range: none to four. */
        uint32_t level = measure() * 5 / 4096;
        for (uint32_t i = 0; i < 4; i++) {
            if (i < level) PORT_OUTSET = 1u << bar[i];
            else PORT_OUTCLR = 1u << bar[i];
        }
        if (level != shown) {
            shown = level;
            static char text[] = "level 0\r\n";
            text[6] = (char)('0' + level);
            put(text);
        }
        if ((int32_t)(now - blink) >= 0) {
            PORT_OUTTGL = LED;
            blink += 500;
        }
        next += 10;
        while ((int32_t)(now - next) < 0) __asm__("wfi");
    }
}
