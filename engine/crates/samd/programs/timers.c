/* SAMD21G18A: timers, waves on pins, one shot, events to the ADC, the real-time counter,
 * external interrupts and standby. Each check prints a line on PB08 (SERCOM4) at 115200 baud.
 *
 * Wires: PA08 (TCC0/WO0) to PA06, PA18 (TC3/WO0) to PA20.
 * No library: each register is an address from the datasheet DS40001882. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define REG16(address) (*(volatile uint16_t *)(address))
#define REG8(address) (*(volatile uint8_t *)(address))

/* Power, clocks and flash, chapters 16, 17, 15 and 22. */
#define PM_APBCMASK REG(0x40000420)
#define SYSCTRL_PCLKSR REG(0x4000080C)
#define SYSCTRL_DFLLCTRL REG16(0x40000824)
#define SYSCTRL_DFLLVAL REG(0x40000828)
#define GCLK_STATUS REG8(0x40000C01)
#define GCLK_CLKCTRL REG16(0x40000C02)
#define GCLK_GENCTRL REG(0x40000C04)
#define GCLK_GENDIV REG(0x40000C08)
#define NVMCTRL_CTRLB REG(0x41004004)
#define CALIBRATION1 REG(0x00806024)
/* Pins, chapter 23. */
#define PORT_DIRSET REG(0x41004408)
#define PORT_OUTCLR REG(0x41004414)
#define PORT_OUTSET REG(0x41004418)
#define PORTA_IN REG(0x41004420)
#define PMUX(group, pin) REG8(0x41004430 + (group) * 0x80 + (pin) / 2)
#define PINCFG(group, pin) REG8(0x41004440 + (group) * 0x80 + (pin))
/* SERCOM4 as serial port, chapter 26. */
#define UART_CTRLA REG(0x42001800)
#define UART_CTRLB REG(0x42001804)
#define UART_BAUD REG16(0x4200180C)
#define UART_INTFLAG REG8(0x42001818)
#define UART_SYNCBUSY REG(0x4200181C)
#define UART_DATA REG16(0x42001828)
/* TC3 and TC4, chapter 30. */
#define TC3 0x42002C00
#define TC4 0x42003000
#define TC_CTRLA(t) REG16(t)
#define TC_READREQ(t) REG16((t) + 0x02)
#define TC_CTRLBSET(t) REG8((t) + 0x05)
#define TC_EVCTRL(t) REG16((t) + 0x0A)
#define TC_INTENCLR(t) REG8((t) + 0x0C)
#define TC_INTENSET(t) REG8((t) + 0x0D)
#define TC_INTFLAG(t) REG8((t) + 0x0E)
#define TC_STATUS(t) REG8((t) + 0x0F)
#define TC_COUNT16(t) REG16((t) + 0x10)
#define TC_PER8(t) REG8((t) + 0x14)
#define TC_CC0_16(t) REG16((t) + 0x18)
#define TC_CC0_8(t) REG8((t) + 0x18)
/* TCC0, chapter 31. */
#define TCC0_CTRLA REG(0x42002000)
#define TCC0_SYNCBUSY REG(0x42002008)
#define TCC0_WAVE REG(0x4200203C)
#define TCC0_PER REG(0x42002040)
#define TCC0_CC0 REG(0x42002044)
/* Events, chapter 24. */
#define EVSYS_CHANNEL REG(0x42000404)
#define EVSYS_USER REG16(0x42000408)
/* ADC, chapter 33. */
#define ADC_CTRLA REG8(0x42004000)
#define ADC_REFCTRL REG8(0x42004001)
#define ADC_SAMPCTRL REG8(0x42004003)
#define ADC_CTRLB REG16(0x42004004)
#define ADC_SWTRIG REG8(0x4200400C)
#define ADC_INPUTCTRL REG(0x42004010)
#define ADC_EVCTRL REG8(0x42004014)
#define ADC_INTFLAG REG8(0x42004018)
#define ADC_STATUS REG8(0x42004019)
#define ADC_RESULT REG16(0x4200401A)
/* Real-time counter in mode 0, chapter 19. */
#define RTC_CTRL REG16(0x40001400)
#define RTC_READREQ REG16(0x40001402)
#define RTC_INTENSET REG8(0x40001407)
#define RTC_INTFLAG REG8(0x40001408)
#define RTC_STATUS REG8(0x4000140A)
#define RTC_COUNT REG(0x40001410)
#define RTC_COMP REG(0x40001418)
/* External interrupts, chapter 21. */
#define EIC_CTRL REG8(0x40001800)
#define EIC_STATUS REG8(0x40001801)
#define EIC_INTENSET REG(0x4000180C)
#define EIC_INTFLAG REG(0x40001810)
#define EIC_CONFIG0 REG(0x40001818)
/* The core. */
#define STK_CTRL REG(0xE000E010)
#define STK_LOAD REG(0xE000E014)
#define STK_VAL REG(0xE000E018)
#define NVIC_ISER REG(0xE000E100)
#define SCB_SCR REG(0xE000ED10)

/* A wait that gives up, so a broken check still reports. */
#define WAIT(condition) for (uint32_t n = 200000; !(condition) && n; n--) {}

static volatile uint32_t now, ticks, woke, edges;

void systick(void) { now++; }

/* RTC is IRQ 3, EIC IRQ 4, TC3 IRQ 18. */
void interrupt(void) {
    uint32_t number;
    __asm__ volatile("mrs %0, ipsr" : "=r"(number));
    number -= 16;
    if (number == 3) {
        RTC_INTFLAG = 1;
        woke++;
    } else if (number == 4) {
        EIC_INTFLAG = 1 << 4;
        edges++;
    } else {
        TC_INTFLAG(TC3) = 1;
        ticks++;
    }
}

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

/* A pin to a function: 0 for A, 4 for E. */
static void mux(uint32_t group, uint32_t pin, uint32_t function) {
    uint32_t shift = 4 * (pin & 1);
    PMUX(group, pin) = (PMUX(group, pin) & ~(15 << shift)) | function << shift;
    PINCFG(group, pin) = 3; /* PMUXEN, INEN */
}

static void tc_sync(uint32_t tc) {
    while (TC_STATUS(tc) & 0x80) {}
}

static void tc_reset(uint32_t tc) {
    TC_CTRLA(tc) = 1;
    WAIT(!(TC_CTRLA(tc) & 1));
    tc_sync(tc);
}

static void tc_enable(uint32_t tc) {
    TC_CTRLA(tc) |= 2;
    tc_sync(tc);
}

/* TC3 16-bit, match frequency at 1 kHz, over 100 ms of the core's tick. Fails as the count. */
static uint32_t timer(void) {
    tc_reset(TC3);
    TC_CTRLA(TC3) = 1 << 5; /* MFRQ */
    TC_CC0_16(TC3) = 48000 - 1;
    tc_sync(TC3);
    TC_INTENSET(TC3) = 1;
    NVIC_ISER = 1 << 18;
    delay(1);
    ticks = 0;
    tc_enable(TC3);
    delay(100);
    uint32_t count = ticks;
    TC_INTENCLR(TC3) = 1;
    tc_reset(TC3);
    return count >= 99 && count <= 101 ? 0 : count ? count : 1000;
}

/* TC4 counts on by itself and can always be read. */
static void stopwatch(uint32_t prescaler) {
    tc_reset(TC4);
    TC_CTRLA(TC4) = prescaler << 8;
    tc_enable(TC4);
    TC_READREQ(TC4) = 0xC010; /* RREQ, RCONT, COUNT */
    tc_sync(TC4);
}

static int level(uint32_t pin, uint32_t high) {
    WAIT((PORTA_IN >> pin & 1) == high);
    return (PORTA_IN >> pin & 1) == high;
}

/* Period and high time of the wave on a pin of port A, in ticks of the stopwatch. */
static int measure(uint32_t pin, uint32_t *period, uint32_t *high) {
    if (!level(pin, 0) || !level(pin, 1)) return 0;
    uint16_t rise = TC_COUNT16(TC4);
    if (!level(pin, 0)) return 0;
    uint16_t fall = TC_COUNT16(TC4);
    if (!level(pin, 1)) return 0;
    uint16_t again = TC_COUNT16(TC4);
    *high = (uint16_t)(fall - rise);
    *period = (uint16_t)(again - rise);
    return 1;
}

/* TCC0 makes 1 kHz with 25 % on PA08; PA06 reads it. The stopwatch runs at 750 kHz. */
static uint32_t pwm(void) {
    uint32_t period, high;
    PINCFG(0, 6) = 2; /* INEN */
    TCC0_CTRLA = 1;
    while (TCC0_SYNCBUSY & 1) {}
    TCC0_WAVE = 2; /* NPWM */
    TCC0_PER = 48000 - 1;
    TCC0_CC0 = 12000;
    while (TCC0_SYNCBUSY) {}
    mux(0, 8, 4);
    TCC0_CTRLA = 2;
    while (TCC0_SYNCBUSY & 2) {}
    stopwatch(5); /* 48 MHz / 64 */
    if (!measure(6, &period, &high)) return 1;
    TCC0_CTRLA = 0;
    if (period < 747 || period > 753) return 10000 + period;
    if (high < 184 || high > 191) return 20000 + high;
    return 0;
}

/* TC3 8-bit on PA18: 750 kHz, period 200, high 50; PA20 reads it. The stopwatch runs at 6 MHz. */
static uint32_t tc_pwm(void) {
    uint32_t period, high;
    PINCFG(0, 20) = 2;
    tc_reset(TC3);
    TC_CTRLA(TC3) = 5 << 8 | 2 << 5 | 1 << 2; /* /64, NPWM, 8-bit */
    TC_PER8(TC3) = 199;
    tc_sync(TC3);
    TC_CC0_8(TC3) = 50;
    tc_sync(TC3);
    mux(0, 18, 4);
    tc_enable(TC3);
    stopwatch(3); /* 48 MHz / 8 */
    if (!measure(20, &period, &high)) return 1;
    tc_reset(TC3);
    PINCFG(0, 18) = 0;
    if (period < 1592 || period > 1608) return 10000 + period;
    if (high < 392 || high > 408) return 20000 + high;
    return 0;
}

/* TC3 runs once to CC0 and stops. */
static uint32_t oneshot(void) {
    tc_reset(TC3);
    TC_CTRLA(TC3) = 1 << 5;
    TC_CC0_16(TC3) = 4800 - 1;
    tc_sync(TC3);
    TC_CTRLBSET(TC3) = 1 << 2; /* ONESHOT */
    tc_sync(TC3);
    tc_enable(TC3);
    WAIT(TC_INTFLAG(TC3) & 1);
    if (!(TC_INTFLAG(TC3) & 1)) return 1;
    tc_sync(TC3);
    if (!(TC_STATUS(TC3) & 1 << 3)) return 2; /* STOP */
    TC_READREQ(TC3) = 0x8010;
    tc_sync(TC3);
    if (TC_COUNT16(TC3) != 0) return 3;
    TC_INTFLAG(TC3) = 1;
    delay(2);
    return TC_INTFLAG(TC3) & 1 ? 4 : 0;
}

/* TC4 overflows at 1 kHz; each overflow starts a conversion of a quarter of the supply, against
 * half of it. */
static uint32_t event(void) {
    PM_APBCMASK |= 1 << 16 | 1 << 1; /* ADC, EVSYS */
    channel(30, 0);
    ADC_REFCTRL = 2;                 /* INTVCC1 */
    ADC_SAMPCTRL = 5;
    ADC_CTRLB = 3 << 8;              /* 48 MHz / 32 */
    ADC_INPUTCTRL = 0x18 << 8 | 0x1B;
    while (ADC_STATUS & 0x80) {}
    ADC_CTRLA = 2;
    while (ADC_STATUS & 0x80) {}
    ADC_SWTRIG = 2;                  /* the first result is not to be used */
    WAIT(ADC_INTFLAG & 1);
    if (!(ADC_INTFLAG & 1)) return 1;
    (void)ADC_RESULT;
    ADC_INTFLAG = 1;
    ADC_EVCTRL = 1;                  /* STARTEI */
    EVSYS_USER = 1 << 8 | 0x17;      /* ADC start takes channel 0 */
    EVSYS_CHANNEL = 2 << 24 | 0x36 << 16; /* asynchronous, TC4 overflow */

    tc_reset(TC4);
    TC_CTRLA(TC4) = 1 << 5;
    TC_CC0_16(TC4) = 48000 - 1;
    tc_sync(TC4);
    TC_EVCTRL(TC4) = 1 << 8;         /* OVFEO */
    delay(1);
    uint32_t from = now;
    tc_enable(TC4);
    for (uint32_t k = 0; k < 10; k++) {
        WAIT(ADC_INTFLAG & 1);
        if (!(ADC_INTFLAG & 1)) return 2;
        uint32_t value = ADC_RESULT;
        ADC_INTFLAG = 1;
        if (value < 2008 || value > 2088) return 10000 + value;
    }
    uint32_t took = now - from;
    tc_reset(TC4);
    ADC_CTRLA = 0;
    return took >= 9 && took <= 11 ? 0 : 100 + took;
}

static void rtc_sync(void) {
    while (RTC_STATUS & 0x80) {}
}

/* Starts the counter from zero with a compare after `count` ticks of 1024 Hz. */
static void rtc_start(uint32_t count) {
    RTC_CTRL = 0;
    rtc_sync();
    RTC_COUNT = 0;
    rtc_sync();
    RTC_COMP = count;
    rtc_sync();
    RTC_INTFLAG = 0x81;
    woke = 0;
    RTC_CTRL = 2; /* mode 0, no prescaler */
    rtc_sync();
}

static uint32_t rtc(void) {
    GCLK_GENDIV = 4 << 8 | 2; /* generator 2: OSCULP32K / 32, kept in standby */
    GCLK_GENCTRL = 1 << 21 | 1 << 20 | 1 << 16 | 3 << 8 | 2;
    while (GCLK_STATUS & 0x80) {}
    channel(4, 2);
    RTC_CTRL = 1;
    rtc_sync();
    RTC_INTENSET = 1;
    NVIC_ISER = 1 << 3;
    uint32_t from = now;
    rtc_start(1024);
    while (!woke && now - from < 1500) __asm__("wfi");
    uint32_t took = now - from;
    if (!woke) return 1;
    return took >= 900 && took <= 1100 ? 0 : took;
}

/* A rising edge made on PA18 arrives on PA20, external interrupt 4. */
static uint32_t eic(void) {
    PORT_OUTCLR = 1 << 18;
    PORT_DIRSET = 1 << 18;
    channel(5, 0);
    mux(0, 20, 0);
    EIC_CONFIG0 = 1 << 16; /* line 4: rising */
    EIC_CTRL = 2;
    while (EIC_STATUS & 0x80) {}
    delay(1);
    EIC_INTFLAG = 1 << 4;
    EIC_INTENSET = 1 << 4;
    NVIC_ISER = 1 << 4;
    edges = 0;
    PORT_OUTSET = 1 << 18;
    delay(2);
    if (edges != 1) return 1 + edges;
    PORT_OUTCLR = 1 << 18;
    delay(2);
    return edges == 1 ? 0 : 10;
}

/* Standby until the counter matches, 500 ms later. */
static uint32_t standby(void) {
    rtc_start(512);
    put("sleeping\r\n");
    WAIT(UART_INTFLAG & 2);
    STK_CTRL = 0;              /* errata: no SysTick interrupt around standby */
    NVMCTRL_CTRLB |= 3 << 8;   /* errata: the flash stays awake in sleep */
    SCB_SCR = 1 << 2;          /* SLEEPDEEP */
    __asm__("dsb");
    while (!woke) __asm__("wfi");
    SCB_SCR = 0;
    STK_CTRL = 7;
    RTC_READREQ = 0x8010;
    rtc_sync();
    uint32_t count = RTC_COUNT;
    if (woke != 1) return 1;
    return count >= 512 && count < 532 ? 0 : count;
}

int main(void) {
    clocks();
    PM_APBCMASK |= 1 << 12 | 1 << 11 | 1 << 8 | 1 << 6; /* TC4, TC3, TCC0, SERCOM4 */
    channel(24, 0); /* SERCOM4 */
    channel(26, 0); /* TCC0 */
    channel(27, 0); /* TC3 */
    channel(28, 0); /* TC4 */

    UART_CTRLA = 1 << 30 | 1 << 2;
    UART_CTRLB = 1 << 16;
    UART_BAUD = 63019;
    UART_CTRLA |= 2;
    while (UART_SYNCBUSY & 2) {}
    mux(1, 8, 3);

    STK_LOAD = 48000 - 1;
    STK_VAL = 0;
    STK_CTRL = 7;

    report("tc", timer());
    report("pwm", pwm());
    report("tc-pwm", tc_pwm());
    report("oneshot", oneshot());
    report("event", event());
    report("rtc", rtc());
    report("eic", eic());
    report("standby", standby());
    put("done\r\n");
    for (;;) __asm__("wfi");
}
