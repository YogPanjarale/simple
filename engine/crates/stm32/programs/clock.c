/* STM32F103C8: clock switch, timer interrupt, input capture, flash programming, independent
 * watchdog and stop mode. Each check prints a line on PA9 at 115200 baud.
 *
 * Wire: PA8 (TIM1_CH1) to PA0 (TIM2_CH1). An edge on PB0 ends stop mode.
 * No library: each register is an address from the reference manual RM0008. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))

/* Clocks, flash and power, RM0008 chapters 7, 3 and 5. */
#define FLASH_ACR REG(0x40022000)
#define FLASH_KEYR REG(0x40022004)
#define FLASH_SR REG(0x4002200C)
#define FLASH_CR REG(0x40022010)
#define FLASH_AR REG(0x40022014)
#define RCC_CR REG(0x40021000)
#define RCC_CFGR REG(0x40021004)
#define RCC_APB2ENR REG(0x40021018)
#define RCC_APB1ENR REG(0x4002101C)
#define RCC_CSR REG(0x40021024)
#define PWR_CR REG(0x40007000)
/* Ports and external interrupts, chapters 9 and 10. */
#define GPIOA_CRL REG(0x40010800)
#define GPIOA_CRH REG(0x40010804)
#define GPIOB_CRL REG(0x40010C00)
#define GPIOB_ODR REG(0x40010C0C)
#define AFIO_EXTICR1 REG(0x40010008)
#define EXTI_IMR REG(0x40010400)
#define EXTI_RTSR REG(0x40010408)
#define EXTI_PR REG(0x40010414)
/* Serial port 1, chapter 27. */
#define USART1_SR REG(0x40013800)
#define USART1_DR REG(0x40013804)
#define USART1_BRR REG(0x40013808)
#define USART1_CR1 REG(0x4001380C)
/* Timers, chapters 14 and 15. */
#define TIM1_CR1 REG(0x40012C00)
#define TIM1_EGR REG(0x40012C14)
#define TIM1_CCMR1 REG(0x40012C18)
#define TIM1_CCER REG(0x40012C20)
#define TIM1_PSC REG(0x40012C28)
#define TIM1_ARR REG(0x40012C2C)
#define TIM1_CCR1 REG(0x40012C34)
#define TIM1_BDTR REG(0x40012C44)
#define TIM2_CR1 REG(0x40000000)
#define TIM2_SMCR REG(0x40000008)
#define TIM2_SR REG(0x40000010)
#define TIM2_EGR REG(0x40000014)
#define TIM2_CCMR1 REG(0x40000018)
#define TIM2_CCER REG(0x40000020)
#define TIM2_PSC REG(0x40000028)
#define TIM2_ARR REG(0x4000002C)
#define TIM2_CCR1 REG(0x40000034)
#define TIM2_CCR2 REG(0x40000038)
#define TIM3_CR1 REG(0x40000400)
#define TIM3_DIER REG(0x4000040C)
#define TIM3_SR REG(0x40000410)
#define TIM3_EGR REG(0x40000414)
#define TIM3_PSC REG(0x40000428)
#define TIM3_ARR REG(0x4000042C)
/* Independent watchdog, chapter 19. */
#define IWDG_KR REG(0x40003000)
#define IWDG_PR REG(0x40003004)
#define IWDG_RLR REG(0x40003008)
#define IWDG_SR REG(0x4000300C)
/* The core. */
#define STK_CTRL REG(0xE000E010)
#define STK_LOAD REG(0xE000E014)
#define STK_VAL REG(0xE000E018)
#define NVIC_ISER0 REG(0xE000E100)
#define SCB_SCR REG(0xE000ED10)

/* The last page of 64 KiB. */
#define PAGE 0x0800FC00u

/* A wait that gives up, so a broken check still reports. */
#define WAIT(condition) for (uint32_t n = 200000; !(condition) && n; n--) {}

static volatile uint32_t now, ticks, woke;

void systick(void) { now++; }

/* EXTI line 0 is IRQ 6, TIM3 is IRQ 29. */
void interrupt(void) {
    uint32_t number;
    __asm__ volatile("mrs %0, ipsr" : "=r"(number));
    if (number == 16 + 6) {
        EXTI_PR = 1;
        woke++;
    } else {
        TIM3_SR = 0;
        ticks++;
    }
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(USART1_SR & 1 << 7)) {}
        USART1_DR = (uint8_t)*text;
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

static void serial(uint32_t hz) {
    WAIT(USART1_SR & 1 << 6);
    USART1_BRR = (hz + 57600) / 115200;
    USART1_CR1 = 1 << 13 | 1 << 3;
}

static void delay(uint32_t ms) {
    for (uint32_t t = now; now - t < ms;) __asm__("wfi");
}

/* HSE times 9 as the system clock. */
static uint32_t pll(void) {
    if (RCC_CFGR & 0xC) return 1; /* HSI after reset */
    RCC_CR |= 1 << 16;
    WAIT(RCC_CR & 1 << 17);
    if (!(RCC_CR & 1 << 17)) return 2;
    FLASH_ACR = 0x12;
    RCC_CFGR = 7 << 18 | 1 << 16 | 4 << 8;
    RCC_CR |= 1 << 24;
    WAIT(RCC_CR & 1 << 25);
    if (!(RCC_CR & 1 << 25)) return 3;
    WAIT(USART1_SR & 1 << 6);
    RCC_CFGR |= 2;
    WAIT((RCC_CFGR & 0xC) == 0x8);
    return (RCC_CFGR & 0xC) == 0x8 ? 0 : 4;
}

/* TIM3 at 1 kHz over 100 ms of the core's tick. Fails as the count. */
static uint32_t timer(void) {
    TIM3_PSC = 72 - 1;
    TIM3_ARR = 1000 - 1;
    TIM3_EGR = 1;
    TIM3_SR = 0;
    TIM3_DIER = 1;
    NVIC_ISER0 = 1 << 29;
    delay(1);
    ticks = 0;
    TIM3_CR1 = 1;
    delay(100);
    uint32_t count = ticks;
    TIM3_CR1 = 0;
    return count >= 99 && count <= 101 ? 0 : count ? count : 1000;
}

/* TIM1 makes 1 kHz with 25 %; TIM2 measures period and high time in microseconds. */
static uint32_t capture(void) {
    TIM1_PSC = 72 - 1;
    TIM1_ARR = 1000 - 1;
    TIM1_CCR1 = 250;
    TIM1_CCMR1 = 6 << 4 | 1 << 3;
    TIM1_CCER = 1;
    TIM1_BDTR = 1 << 15;
    TIM1_EGR = 1;
    GPIOA_CRH = (GPIOA_CRH & ~0xFu) | 0xA;
    TIM2_PSC = 72 - 1;
    TIM2_ARR = 0xFFFF;
    TIM2_CCMR1 = 2 << 8 | 1;           /* both channels on TI1 */
    TIM2_CCER = 1 << 5 | 1 << 4 | 1;   /* channel 2 takes the falling edge */
    TIM2_SMCR = 5 << 4 | 4;            /* a rising edge of TI1 restarts the counter */
    TIM2_EGR = 1;
    TIM2_CR1 = 1;
    TIM1_CR1 = 1;
    delay(5);
    uint32_t period = TIM2_CCR1, high = TIM2_CCR2;
    TIM1_CR1 = 0;
    TIM2_CR1 = 0;
    if (period < 998 || period > 1001) return 10000 + period;
    if (high < 248 || high > 251) return 20000 + high;
    return 0;
}

static uint32_t flash(void) {
    volatile uint16_t *page = (volatile uint16_t *)PAGE;
    FLASH_KEYR = 0x45670123;
    FLASH_KEYR = 0xCDEF89AB;
    if (FLASH_CR & 1 << 7) return 1;
    FLASH_CR = 1 << 1; /* PER */
    FLASH_AR = PAGE;
    FLASH_CR |= 1 << 6;
    WAIT(!(FLASH_SR & 1));
    FLASH_CR = 0;
    for (uint32_t k = 0; k < 512; k++)
        if (page[k] != 0xFFFF) return 2;
    FLASH_CR = 1; /* PG */
    for (uint32_t k = 0; k < 8; k++) {
        page[k] = 0x1234 + k * 0x1111;
        WAIT(!(FLASH_SR & 1));
    }
    FLASH_CR = 1 << 7;
    if (FLASH_SR & (1 << 2 | 1 << 4)) return 3;
    for (uint32_t k = 0; k < 8; k++)
        if (page[k] != (uint16_t)(0x1234 + k * 0x1111)) return 4;
    return page[8] == 0xFFFF ? 0 : 5;
}

/* About 40 ms at the 40 kHz of the LSI, then a reset. */
static void watchdog(void) {
    IWDG_KR = 0xCCCC;
    IWDG_KR = 0x5555;
    IWDG_PR = 0;
    IWDG_RLR = 400;
    while (IWDG_SR) {}
    IWDG_KR = 0xAAAA;
    delay(200);
    report("iwdg", 1);
}

/* Stop mode until PB0 rises. The clock is HSI afterwards. */
static uint32_t stop(void) {
    RCC_APB1ENR |= 1 << 28; /* PWR */
    GPIOB_CRL = (GPIOB_CRL & ~0xFu) | 0x8;
    GPIOB_ODR &= ~1u;       /* pulled down */
    AFIO_EXTICR1 = 1;
    EXTI_RTSR = 1;
    EXTI_PR = 1;
    EXTI_IMR = 1;
    NVIC_ISER0 = 1 << 6;
    put("sleeping\r\n");
    WAIT(USART1_SR & 1 << 6);
    STK_CTRL = 0;
    PWR_CR &= ~2u;          /* stop, not standby */
    SCB_SCR = 1 << 2;       /* SLEEPDEEP */
    while (!woke) __asm__("wfi");
    SCB_SCR = 0;
    if ((RCC_CFGR & 0xC) != 0) return 1;
    if (RCC_CR & (1 << 16 | 1 << 24)) return 2;
    return woke == 1 ? 0 : 3;
}

int main(void) {
    uint32_t cause = RCC_CSR;
    RCC_APB2ENR = 1 << 14 | 1 << 11 | 1 << 3 | 1 << 2 | 1; /* USART1, TIM1, GPIOB, GPIOA, AFIO */
    RCC_APB1ENR = 3;                                      /* TIM2, TIM3 */
    serial(8000000);
    GPIOA_CRH = 0x444444A4;                               /* PA9 */
    GPIOA_CRL = 0x44444444;

    if (!(cause & 1u << 29)) {
        RCC_CSR |= 1 << 24; /* RMVF: forget the power-on reset */
        uint32_t bad = pll();
        serial(72000000);
        report("pll", bad);
        STK_LOAD = 72000 - 1;
        STK_VAL = 0;
        STK_CTRL = 7;
        report("timer", timer());
        report("capture", capture());
        report("flash", flash());
        WAIT(USART1_SR & 1 << 6);
        watchdog();
        for (;;) {}
    }

    /* Second start, after the watchdog. */
    RCC_CSR |= 1 << 24; /* RMVF */
    uint32_t bad = RCC_CSR & 1u << 29 ? 2 : 0;
    if (cause & 1u << 27) bad = 3; /* not a power-on reset */
    if (*(volatile uint16_t *)PAGE != 0x1234) bad = 4;
    report("iwdg", bad);
    STK_LOAD = 8000 - 1;
    STK_VAL = 0;
    STK_CTRL = 7;
    report("stop", stop());
    put("done\r\n");
    for (;;) __asm__("wfi");
}
