/* Blue Pill (STM32F103C8): a potentiometer on PA0 sets the brightness of an LED on PA8, a button
 * on PB12 switches it on and off, and the readings go out on PA9 at 115200 baud.
 *
 * No library: each register is an address from the reference manual RM0008. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))

/* Clocks and flash, RM0008 chapters 7 and 3. */
#define FLASH_ACR REG(0x40022000)
#define RCC_CR REG(0x40021000)
#define RCC_CFGR REG(0x40021004)
#define RCC_APB2ENR REG(0x40021018)
/* Ports, chapter 9. */
#define GPIOA_CRL REG(0x40010800)
#define GPIOA_CRH REG(0x40010804)
#define GPIOB_CRH REG(0x40010C04)
#define GPIOB_IDR REG(0x40010C08)
#define GPIOB_BSRR REG(0x40010C10)
#define GPIOC_CRH REG(0x40011004)
#define GPIOC_ODR REG(0x4001100C)
/* Serial port 1, chapter 27. */
#define USART1_SR REG(0x40013800)
#define USART1_DR REG(0x40013804)
#define USART1_BRR REG(0x40013808)
#define USART1_CR1 REG(0x4001380C)
/* Timer 1, chapter 14. */
#define TIM1_CR1 REG(0x40012C00)
#define TIM1_EGR REG(0x40012C14)
#define TIM1_CCMR1 REG(0x40012C18)
#define TIM1_CCER REG(0x40012C20)
#define TIM1_PSC REG(0x40012C28)
#define TIM1_ARR REG(0x40012C2C)
#define TIM1_CCR1 REG(0x40012C34)
#define TIM1_BDTR REG(0x40012C44)
/* Converter 1, chapter 11. */
#define ADC1_SR REG(0x40012400)
#define ADC1_CR2 REG(0x40012408)
#define ADC1_SMPR2 REG(0x40012410)
#define ADC1_SQR3 REG(0x40012434)
#define ADC1_DR REG(0x4001244C)
/* The tick of the core. */
#define STK_CTRL REG(0xE000E010)
#define STK_LOAD REG(0xE000E014)
#define STK_VAL REG(0xE000E018)

static volatile uint32_t now; /* milliseconds */

void systick(void) { now++; }

/* 8 MHz crystal times 9: 72 MHz, APB1 at half of it, the converter at a sixth. */
static void clocks(void) {
    RCC_CR |= 1 << 16;
    while (!(RCC_CR & 1 << 17)) {}
    FLASH_ACR = 0x12;
    RCC_CFGR = 7 << 18 | 1 << 16 | 2 << 14 | 4 << 8;
    RCC_CR |= 1 << 24;
    while (!(RCC_CR & 1 << 25)) {}
    RCC_CFGR |= 2;
    while ((RCC_CFGR & 0xC) != 0x8) {}
    STK_LOAD = 72000 - 1;
    STK_VAL = 0;
    STK_CTRL = 7;
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(USART1_SR & 1 << 7)) {}
        USART1_DR = (uint8_t)*text;
    }
}

static void number(uint32_t n) {
    char digits[11], *at = digits + 10;
    *at = 0;
    do *--at = '0' + n % 10; while (n /= 10);
    put(at);
}

static uint32_t measure(void) {
    ADC1_CR2 |= 1;
    while (!(ADC1_SR & 2)) {}
    return ADC1_DR;
}

int main(void) {
    clocks();
    /* Timer 1, USART1, converter 1 and the ports A, B and C. */
    RCC_APB2ENR = 1 << 14 | 1 << 11 | 1 << 9 | 1 << 4 | 1 << 3 | 1 << 2;
    GPIOA_CRL = 0x44444440;                    /* PA0 analog */
    GPIOA_CRH = 0x444444AA;                    /* PA8 and PA9 driven by timer and serial port */
    GPIOB_CRH = 0x44484444;                    /* PB12 input with a pull */
    GPIOB_BSRR = 1 << 12;                      /* upwards */
    GPIOC_CRH = 0x44244444;                    /* PC13 output */

    USART1_BRR = 72000000 / 115200;
    USART1_CR1 = 1 << 13 | 1 << 3;

    TIM1_PSC = 72 - 1;                         /* counts microseconds */
    TIM1_ARR = 1000 - 1;                       /* 1 kHz */
    TIM1_CCMR1 = 6 << 4 | 1 << 3;              /* PWM */
    TIM1_CCER = 1;
    TIM1_BDTR = 1 << 15;
    TIM1_EGR = 1;
    TIM1_CR1 = 1;

    ADC1_SMPR2 = 7;                            /* 239.5 cycles */
    ADC1_SQR3 = 0;                             /* channel 0 */
    ADC1_CR2 = 1;
    for (uint32_t t = now; now - t < 2;) {}

    put("Blue Pill is running\r\n");
    uint32_t next = 0, on = 1, held = 0, last = ~0u;
    for (;;) {
        uint32_t down = !(GPIOB_IDR & 1 << 12);
        if (down && !held) on = !on;
        held = down;

        uint32_t reading = measure();
        TIM1_CCR1 = on ? reading * 1000 / 4095 : 0;

        if ((int32_t)(now - next) >= 0) {
            next += 250;
            GPIOC_ODR ^= 1 << 13;
            uint32_t state = reading << 1 | on;
            if (state != last) {
                last = state;
                put("knob ");
                number(reading);
                put(on ? ", LED " : ", LED off");
                if (on) {
                    number(reading * 100 / 4095);
                    put(" %");
                }
                put("\r\n");
            }
        }
        for (uint32_t t = now; now - t < 10;) __asm__("wfi");
    }
}
