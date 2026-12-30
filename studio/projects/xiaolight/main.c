/* Seeed XIAO SAMD21: a photoresistor on D0 is measured ten times a second. An SSD1306 display on
 * D4 (SDA) and D5 (SCL) shows the reading as a number and a bar, the serial port on D6 prints it
 * at 115200 baud, and the LED of the board lights in the dark.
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
/* Pins, chapter 23. */
#define PORT_DIRSET R32(0x41004408)
#define PORT_OUTCLR R32(0x41004414)
#define PORT_OUTSET R32(0x41004418)
#define PMUX(group, pin) R8(0x41004430 + 0x80 * (group) + (pin) / 2)
#define PINCFG(group, pin) R8(0x41004440 + 0x80 * (group) + (pin))
/* Serial blocks, chapters 25 to 28: 2 is the I2C bus, 4 the serial port. */
#define SERCOM(n) (0x42000800 + 0x400 * (n))
#define CTRLA(n) R32(SERCOM(n))
#define CTRLB(n) R32(SERCOM(n) + 0x04)
#define BAUD(n) R16(SERCOM(n) + 0x0C)
#define INTFLAG(n) R8(SERCOM(n) + 0x18)
#define STATUS(n) R16(SERCOM(n) + 0x1A)
#define SYNCBUSY(n) R32(SERCOM(n) + 0x1C)
#define ADDR(n) R32(SERCOM(n) + 0x24)
#define DATA(n) R8(SERCOM(n) + 0x28)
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

#define LED (1u << 17)
#define DISPLAY 0x3C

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

static void function(uint32_t group, uint32_t pin, uint32_t letter) {
    uint32_t shift = pin % 2 * 4;
    PMUX(group, pin) = (PMUX(group, pin) & ~(15 << shift)) | letter << shift;
    PINCFG(group, pin) = 1;
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(INTFLAG(4) & 1)) {}
        DATA(4) = (uint8_t)*text;
    }
}

static void number(uint32_t n) {
    char digits[11], *at = digits + 10;
    *at = 0;
    do *--at = (char)('0' + n % 10); while (n /= 10);
    put(at);
}

static void bus_wait(void) { while (!(INTFLAG(2) & 1)) {} }

static void bus_start(void) {
    ADDR(2) = DISPLAY << 1;
    bus_wait();
}

static void bus_send(uint8_t value) {
    DATA(2) = value;
    bus_wait();
}

static void bus_stop(void) {
    CTRLB(2) = 3 << 16;
    while (SYNCBUSY(2)) {}
}

/* SSD1306 datasheet, chapter 10: clock, height, charge pump, rows from left to right, on. */
static const uint8_t setup[] = {
    0xAE, 0xD5, 0x80, 0xA8, 0x3F, 0xD3, 0x00, 0x40, 0x8D, 0x14, 0x20, 0x00, 0xA1, 0xC8,
    0xDA, 0x12, 0x81, 0xCF, 0xD9, 0xF1, 0xDB, 0x40, 0xA4, 0xA6, 0xAF,
};

static void command(const uint8_t *bytes, uint32_t count) {
    bus_start();
    bus_send(0x00);
    while (count--) bus_send(*bytes++);
    bus_stop();
}

/* Digits of three columns and five rows, top row in the lowest bits. */
static const uint16_t digits[10] = {
    0x7B6F, 0x7493, 0x73E7, 0x79E7, 0x49ED, 0x79CF, 0x7BCF, 0x4927, 0x7BEF, 0x79EF,
};

/* The byte of column x on page y: a number of four digits, each dot eight pixels wide, over a bar. */
static uint8_t picture(uint32_t x, uint32_t y, uint32_t percent) {
    if (y < 5) {
        uint32_t place = x / 32, column = x % 32 / 8;
        uint32_t digit = place == 1 ? percent / 100 : place == 2 ? percent / 10 % 10 : percent % 10;
        int shown = place == 3 || (place == 2 && percent >= 10) || (place == 1 && percent >= 100);
        return shown && column < 3 && digits[digit] >> (3 * y + column) & 1 ? 0xFF : 0;
    }
    if (y != 7) return 0;
    if (x < 14 || x > 114) return 0;
    return x == 14 || x == 114 || x - 14 < percent ? 0xFF : 0x81;
}

static void show(uint32_t percent) {
    static const uint8_t whole[] = {0x21, 0, 127, 0x22, 0, 7};
    command(whole, sizeof whole);
    bus_start();
    bus_send(0x40);
    for (uint32_t y = 0; y < 8; y++)
        for (uint32_t x = 0; x < 128; x++) bus_send(picture(x, y, percent));
    bus_stop();
}

static uint32_t measure(void) {
    ADC_SWTRIG = 2;
    while (!(ADC_INTFLAG & 1)) {}
    return ADC_RESULT;
}

int main(void) {
    clocks();
    PM_APBCMASK |= 1 << 16 | 1 << 6 | 1 << 4; /* converter, serial blocks 4 and 2 */
    clock_for(20 + 2);
    clock_for(20 + 4);
    clock_for(30);

    PORT_OUTSET = LED;
    PORT_DIRSET = LED;
    function(0, 2, 1);  /* D0: analog */
    function(0, 8, 3);  /* D4: SDA */
    function(0, 9, 3);  /* D5: SCL */
    function(1, 8, 3);  /* D6: serial output */

    /* 115200 baud from 48 MHz with sixteen samples a bit: 65536 * (1 - 16 * 115200 / 48 MHz). */
    BAUD(4) = 63019;
    CTRLB(4) = 1 << 16;
    CTRLA(4) = 1 << 30 | 1 << 20 | 1 << 2;
    CTRLA(4) |= 2;
    while (SYNCBUSY(4)) {}

    /* About 400 kHz: 48 MHz / (10 + 2 * 55). */
    BAUD(2) = 55;
    CTRLA(2) = 5 << 2;
    CTRLA(2) |= 2;
    while (SYNCBUSY(2)) {}
    STATUS(2) = 1 << 4;

    /* Half of the input against half of the supply, mean of 16, 48 MHz / 32. */
    ADC_REFCTRL = 2;
    ADC_AVGCTRL = 4 << 4 | 4;
    ADC_CTRLB = 3 << 8 | 1 << 4;
    ADC_INPUTCTRL = 0x0F001800;
    ADC_CTRLA = 2;
    while (ADC_STATUS & 0x80) {}

    put("XIAO is running\r\n");
    command(setup, sizeof setup);
    uint32_t next = 0, turn = 0, shown = ~0u;
    for (;;) {
        /* More light pulls the output of the sensor down. */
        uint32_t reading = measure(), percent = (4095 - reading) * 100 / 4095;
        if (percent < 30) PORT_OUTCLR = LED;
        else PORT_OUTSET = LED;
        if (percent != shown) show(shown = percent);
        if (turn++ % 5 == 0) {
            put("light ");
            number(percent);
            put(" %\r\n");
        }
        next += 100;
        while ((int32_t)(now - next) < 0) __asm__("wfi");
    }
}
