/* SAMD21G18A: watchdog, flash, ADC, calendar and DAC. Each check prints a line on PB08
 * (SERCOM4) at 115200 baud.
 *
 * PA02 carries 1.65 V from outside; at the end the DAC drives it.
 * No library: each register is an address from the datasheet DS40001882. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define REG16(address) (*(volatile uint16_t *)(address))
#define REG8(address) (*(volatile uint8_t *)(address))

/* Power, clocks and flash, chapters 16, 17, 15 and 22. */
#define PM_APBCMASK REG(0x40000420)
#define PM_RCAUSE REG8(0x40000438)
#define SYSCTRL_PCLKSR REG(0x4000080C)
#define SYSCTRL_DFLLCTRL REG16(0x40000824)
#define SYSCTRL_DFLLVAL REG(0x40000828)
#define GCLK_STATUS REG8(0x40000C01)
#define GCLK_CLKCTRL REG16(0x40000C02)
#define GCLK_GENCTRL REG(0x40000C04)
#define GCLK_GENDIV REG(0x40000C08)
#define NVMCTRL_CTRLA REG16(0x41004000)
#define NVMCTRL_CTRLB REG(0x41004004)
#define NVMCTRL_INTFLAG REG8(0x41004014)
#define NVMCTRL_ADDR REG(0x4100401C)
/* The factory's calibration, table 10-5. */
#define CALIBRATION0 REG(0x00806020)
#define CALIBRATION1 REG(0x00806024)
/* Pins, chapter 23. */
#define PMUX(group, pin) REG8(0x41004430 + (group) * 0x80 + (pin) / 2)
#define PINCFG(group, pin) REG8(0x41004440 + (group) * 0x80 + (pin))
/* SERCOM4 as serial port, chapter 26. */
#define UART_CTRLA REG(0x42001800)
#define UART_CTRLB REG(0x42001804)
#define UART_BAUD REG16(0x4200180C)
#define UART_INTFLAG REG8(0x42001818)
#define UART_SYNCBUSY REG(0x4200181C)
#define UART_DATA REG16(0x42001828)
/* Watchdog, chapter 18. */
#define WDT_CTRL REG8(0x40001000)
#define WDT_CONFIG REG8(0x40001001)
#define WDT_STATUS REG8(0x40001007)
/* Real-time counter in mode 2, chapter 19. */
#define RTC_CTRL REG16(0x40001400)
#define RTC_READREQ REG16(0x40001402)
#define RTC_STATUS REG8(0x4000140A)
#define RTC_CLOCK REG(0x40001410)
/* ADC, chapter 33. */
#define ADC_CTRLA REG8(0x42004000)
#define ADC_REFCTRL REG8(0x42004001)
#define ADC_AVGCTRL REG8(0x42004002)
#define ADC_SAMPCTRL REG8(0x42004003)
#define ADC_CTRLB REG16(0x42004004)
#define ADC_SWTRIG REG8(0x4200400C)
#define ADC_INPUTCTRL REG(0x42004010)
#define ADC_INTFLAG REG8(0x42004018)
#define ADC_STATUS REG8(0x42004019)
#define ADC_RESULT REG16(0x4200401A)
#define ADC_CALIB REG16(0x42004028)
/* DAC, chapter 35. */
#define DAC_CTRLA REG8(0x42004800)
#define DAC_CTRLB REG8(0x42004801)
#define DAC_STATUS REG8(0x42004807)
#define DAC_DATA REG16(0x42004808)
/* The core. */
#define STK_CTRL REG(0xE000E010)
#define STK_LOAD REG(0xE000E014)
#define STK_VAL REG(0xE000E018)

/* A row of the flash far behind the program. */
#define ROW 0x0003F000u

/* A wait that gives up, so a broken check still reports. */
#define WAIT(condition) for (uint32_t n = 200000; !(condition) && n; n--) {}

static volatile uint32_t now;

void systick(void) { now++; }

static void put(const char *text) {
    for (; *text; text++) {
        while (!(UART_INTFLAG & 1)) {}
        UART_DATA = (uint8_t)*text;
    }
}

/* "name ok", or "name bad N" with the number of the failed step. */
static void report(const char *name, uint32_t bad) {
    put(name);
    if (bad) {
        char digits[11], *at = digits + 10;
        *at = 0;
        do *--at = '0' + bad % 10; while (bad /= 10);
        put(" bad ");
        put(at);
    } else {
        put(" ok");
    }
    put("\r\n");
}

static void delay(uint32_t ms) {
    for (uint32_t t = now; now - t < ms;) __asm__("wfi");
}

static void clocks(void) {
    NVMCTRL_CTRLB |= 1 << 1; /* RWS = 1 */
    SYSCTRL_DFLLCTRL = 2;    /* first without ONDEMAND, errata */
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    SYSCTRL_DFLLVAL = (CALIBRATION1 >> 26) << 10 | 512;
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    GCLK_GENCTRL = 1 << 16 | 7 << 8;
    while (GCLK_STATUS & 0x80) {}
}

static void channel(uint32_t id, uint32_t generator) {
    GCLK_CLKCTRL = 1 << 14 | generator << 8 | id;
    while (GCLK_STATUS & 0x80) {}
}

static void mux(uint32_t group, uint32_t pin, uint32_t function) {
    uint32_t shift = 4 * (pin & 1);
    PMUX(group, pin) = (PMUX(group, pin) & ~(15 << shift)) | function << shift;
    PINCFG(group, pin) = 1; /* PMUXEN */
}

/* 128 clocks of 1024 Hz, then a reset. */
static void watchdog(void) {
    channel(3, 2);
    WDT_CONFIG = 4;
    while (WDT_STATUS & 0x80) {}
    WDT_CTRL = 2;
    while (WDT_STATUS & 0x80) {}
    delay(500);
    report("watchdog", 1);
}

static void flash_command(uint32_t command) {
    NVMCTRL_CTRLA = 0xA500 | command;
    while (!(NVMCTRL_INTFLAG & 1)) {}
}

/* One page from the page buffer, which starts as all ones. */
static void write_page(uint32_t pattern) {
    volatile uint32_t *page = (volatile uint32_t *)ROW;
    flash_command(0x44); /* page buffer clear */
    for (uint32_t k = 0; k < 16; k++) page[k] = pattern + k * 0x11111111;
    NVMCTRL_ADDR = ROW / 2;
    flash_command(0x04); /* write page */
    flash_command(0x46); /* drop the cache */
}

static uint32_t flash(void) {
    volatile uint32_t *row = (volatile uint32_t *)ROW;
    NVMCTRL_CTRLB |= 1 << 7; /* MANW */
    NVMCTRL_ADDR = ROW / 2;
    flash_command(0x02);     /* erase row */
    flash_command(0x46);
    for (uint32_t k = 0; k < 64; k++)
        if (row[k] != 0xFFFFFFFF) return 1;
    write_page(0x0F1E2D3C);
    for (uint32_t k = 0; k < 16; k++)
        if (row[k] != 0x0F1E2D3C + k * 0x11111111) return 2;
    if (row[16] != 0xFFFFFFFF) return 3;
    write_page(0x55AA33CC); /* without erasing: only ones turn to zeros */
    for (uint32_t k = 0; k < 16; k++)
        if (row[k] != ((0x0F1E2D3C + k * 0x11111111) & (0x55AA33CC + k * 0x11111111))) return 4;
    return 0;
}

static uint32_t convert(void) {
    ADC_SWTRIG = 2;
    WAIT(ADC_INTFLAG & 1);
    if (!(ADC_INTFLAG & 1)) return 0xFFFF;
    uint32_t value = ADC_RESULT;
    ADC_INTFLAG = 1;
    return value;
}

/* AIN0 with a gain of 1/2 against half the supply: 1.65 V is half of the range. */
static uint32_t adc(void) {
    PM_APBCMASK |= 1 << 16;
    channel(30, 0);
    mux(0, 2, 1); /* function B */
    /* Linearity is bits 27 to 34 of the calibration, bias bits 35 to 37. */
    uint32_t linearity = (CALIBRATION0 >> 27 | CALIBRATION1 << 5) & 0xFF;
    ADC_CALIB = (CALIBRATION1 >> 3 & 7) << 8 | linearity;
    ADC_REFCTRL = 2;                  /* INTVCC1 */
    ADC_SAMPCTRL = 5;
    ADC_CTRLB = 3 << 8;               /* 48 MHz / 32, 12 bits */
    ADC_INPUTCTRL = 0xFu << 24 | 0x18 << 8 | 0; /* gain 1/2, ground, AIN0 */
    while (ADC_STATUS & 0x80) {}
    ADC_CTRLA = 2;
    while (ADC_STATUS & 0x80) {}
    convert();                        /* the first result is not to be used */
    uint32_t value = convert();
    if (value < 2008 || value > 2088) return 10000 + value;
    ADC_AVGCTRL = 4 << 4 | 4;         /* 16 samples, divided by 16 */
    ADC_CTRLB = 3 << 8 | 1 << 4;      /* 16-bit result for averaging */
    while (ADC_STATUS & 0x80) {}
    value = convert();
    ADC_CTRLA = 0;
    return value >= 2008 && value <= 2088 ? 0 : 20000 + value;
}

static void rtc_sync(void) {
    while (RTC_STATUS & 0x80) {}
}

/* Year, month, day and time as the clock register holds them. */
#define DATE(year, month, day, hour, minute, second)                                          \
    ((uint32_t)(year) << 26 | (month) << 22 | (day) << 17 | (hour) << 12 | (minute) << 6 |    \
     (second))

static uint32_t clock_now(void) {
    RTC_READREQ = 0x8010;
    rtc_sync();
    return RTC_CLOCK;
}

/* The last second of February 28 in year 24, a leap year. */
static uint32_t calendar(void) {
    channel(4, 2);
    RTC_CTRL = 1;
    rtc_sync();
    RTC_CTRL = 10 << 8 | 2 << 2; /* mode 2, 1024 Hz / 1024, 24 hours */
    rtc_sync();
    RTC_CLOCK = DATE(24, 2, 28, 23, 59, 59);
    rtc_sync();
    RTC_CTRL |= 2;
    rtc_sync();
    if (clock_now() != DATE(24, 2, 28, 23, 59, 59)) return 1;
    uint32_t from = now;
    while (clock_now() == DATE(24, 2, 28, 23, 59, 59) && now - from < 1500) __asm__("wfi");
    return clock_now() == DATE(24, 2, 29, 0, 0, 0) ? 0 : 2;
}

/* Half of the supply on PA02. */
static uint32_t dac(void) {
    PM_APBCMASK |= 1 << 18;
    channel(33, 0);
    DAC_CTRLB = 1 << 6 | 1; /* reference AVCC, output to the pin */
    while (DAC_STATUS & 0x80) {}
    DAC_CTRLA = 2;
    while (DAC_STATUS & 0x80) {}
    DAC_DATA = 512;
    while (DAC_STATUS & 0x80) {}
    return 0;
}

int main(void) {
    uint32_t cause = PM_RCAUSE;
    clocks();
    PM_APBCMASK |= 1 << 6; /* SERCOM4 */
    channel(24, 0);
    UART_CTRLA = 1 << 30 | 1 << 2;
    UART_CTRLB = 1 << 16;
    UART_BAUD = 63019;
    UART_CTRLA |= 2;
    while (UART_SYNCBUSY & 2) {}
    mux(1, 8, 3);
    STK_LOAD = 48000 - 1;
    STK_VAL = 0;
    STK_CTRL = 7;

    GCLK_GENDIV = 4 << 8 | 2; /* generator 2: OSCULP32K / 32 */
    GCLK_GENCTRL = 1 << 20 | 1 << 16 | 3 << 8 | 2;
    while (GCLK_STATUS & 0x80) {}

    if (cause & 1) { /* power on: let the watchdog reset the chip */
        watchdog();
        for (;;) {}
    }
    report("watchdog", cause == 0x20 ? 0 : cause);
    report("flash", flash());
    report("adc", adc());
    report("calendar", calendar());
    report("dac", dac());
    put("done\r\n");
    for (;;) __asm__("wfi");
}
