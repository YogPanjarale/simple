/* Black Pill (STM32F411CE): reads the acceleration from an MPU6050 at I2C1 (PB6, PB7) and says
 * on PA9 at 115200 baud how far the board is tilted. The LED on PC13 shows a tilt beyond 45 degrees.
 *
 * No library: each register is an address from the reference manual RM0383. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))

/* Core voltage, clocks and flash, RM0383 chapters 5, 6 and 3. */
#define FLASH_ACR REG(0x40023C00)
#define PWR_CR REG(0x40007000)
#define RCC_CR REG(0x40023800)
#define RCC_PLLCFGR REG(0x40023804)
#define RCC_CFGR REG(0x40023808)
#define RCC_AHB1ENR REG(0x40023830)
#define RCC_APB1ENR REG(0x40023840)
#define RCC_APB2ENR REG(0x40023844)
/* Ports, chapter 8. */
#define GPIOA_MODER REG(0x40020000)
#define GPIOA_AFRH REG(0x40020024)
#define GPIOB_MODER REG(0x40020400)
#define GPIOB_OTYPER REG(0x40020404)
#define GPIOB_AFRL REG(0x40020420)
#define GPIOC_MODER REG(0x40020800)
#define GPIOC_BSRR REG(0x40020818)
/* I2C 1, chapter 18. */
#define I2C1_CR1 REG(0x40005400)
#define I2C1_CR2 REG(0x40005404)
#define I2C1_DR REG(0x40005410)
#define I2C1_SR1 REG(0x40005414)
#define I2C1_SR2 REG(0x40005418)
#define I2C1_CCR REG(0x4000541C)
#define I2C1_TRISE REG(0x40005420)
/* Serial port 1, chapter 19. */
#define USART1_SR REG(0x40011000)
#define USART1_DR REG(0x40011004)
#define USART1_BRR REG(0x40011008)
#define USART1_CR1 REG(0x4001100C)
/* The tick and the floating point unit of the core. */
#define STK_CTRL REG(0xE000E010)
#define STK_LOAD REG(0xE000E014)
#define STK_VAL REG(0xE000E018)
#define CPACR REG(0xE000ED88)

#define SENSOR 0x68

static volatile uint32_t now; /* milliseconds */

void systick(void) { now++; }

static void wait(uint32_t ms) {
    for (uint32_t t = now; now - t < ms;) __asm__("wfi");
}

/* 25 MHz crystal / 25 * 192 / 2 = 96 MHz, APB1 at half of it. */
static void clocks(void) {
    /* More than 84 MHz needs the highest core voltage. */
    RCC_APB1ENR = 1 << 28;
    PWR_CR |= 3 << 14;
    RCC_CR |= 1 << 16;
    while (!(RCC_CR & 1 << 17)) {}
    FLASH_ACR = 7 << 8 | 3;
    RCC_PLLCFGR = 4 << 24 | 1 << 22 | 0 << 16 | 192 << 6 | 25;
    RCC_CR |= 1 << 24;
    while (!(RCC_CR & 1 << 25)) {}
    RCC_CFGR = 4 << 10 | 2;
    while ((RCC_CFGR & 0xC) != 0x8) {}
    STK_LOAD = 96000 - 1;
    STK_VAL = 0;
    STK_CTRL = 7;
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(USART1_SR & 1 << 7)) {}
        USART1_DR = (uint8_t)*text;
    }
}

static void number(int32_t n) {
    char digits[12], *at = digits + 11;
    uint32_t rest = n < 0 ? -n : n;
    *at = 0;
    do *--at = '0' + rest % 10; while (rest /= 10);
    if (n < 0) *--at = '-';
    put(at);
}

/* START and the address. 0 if nobody answers. */
static int call(uint32_t reading) {
    I2C1_CR1 |= 1 << 10 | 1 << 8;
    while (!(I2C1_SR1 & 1)) {}
    I2C1_DR = SENSOR << 1 | reading;
    while (!(I2C1_SR1 & (1 << 1 | 1 << 10))) {}
    if (I2C1_SR1 & 1 << 10) {
        I2C1_SR1 = 0;
        I2C1_CR1 |= 1 << 9;
        return 0;
    }
    (void)I2C1_SR2;
    return 1;
}

static void send(uint8_t byte) {
    while (!(I2C1_SR1 & 1 << 7)) {}
    I2C1_DR = byte;
    while (!(I2C1_SR1 & 1 << 2)) {}
}

static int set(uint8_t reg, uint8_t value) {
    if (!call(0)) return 0;
    send(reg);
    send(value);
    I2C1_CR1 |= 1 << 9;
    return 1;
}

static int get(uint8_t reg, uint8_t *to, int count) {
    if (!call(0)) return 0;
    send(reg);
    if (!call(1)) return 0;
    while (count--) {
        /* The last byte is not acknowledged. */
        if (!count) I2C1_CR1 = (I2C1_CR1 & ~(1 << 10)) | 1 << 9;
        while (!(I2C1_SR1 & 1 << 6)) {}
        *to++ = I2C1_DR;
    }
    return 1;
}

static float root(float x) {
    __asm__("vsqrt.f32 %0, %0" : "+t"(x));
    return x;
}

/* Degrees of the angle whose tangent is y / x, x > 0; within 0.3 degrees. */
static float angle(float y, float x) {
    float size = y < 0 ? -y : y, turned = size > x;
    float t = turned ? x / size : size / x;
    float degrees = t * (45.0f + 15.64f * (1.0f - t));
    if (turned) degrees = 90.0f - degrees;
    return y < 0 ? -degrees : degrees;
}

int main(void) {
    CPACR |= 15 << 20;
    __asm__("dsb\n isb");
    clocks();
    RCC_AHB1ENR = 7;                                /* ports A, B and C */
    RCC_APB1ENR |= 1 << 21;                         /* I2C1 */
    RCC_APB2ENR = 1 << 4;                           /* USART1 */
    GPIOA_AFRH = 7 << 4;                            /* PA9 is TX */
    GPIOA_MODER = (GPIOA_MODER & ~(3 << 18)) | 2 << 18;
    GPIOB_AFRL = 4 << 24 | 4u << 28;                /* PB6 is SCL, PB7 SDA, */
    GPIOB_OTYPER = 1 << 6 | 1 << 7;                 /* open drain */
    GPIOB_MODER = (GPIOB_MODER & ~(15 << 12)) | 10 << 12;
    GPIOC_BSRR = 1 << 13;
    GPIOC_MODER = 1 << 26;

    USART1_BRR = 96000000 / 115200;
    USART1_CR1 = 1 << 13 | 1 << 3;

    I2C1_CR2 = 48;                                  /* APB1 in MHz */
    I2C1_CCR = 240;                                 /* 48 MHz / 480 = 100 kHz */
    I2C1_TRISE = 49;
    I2C1_CR1 = 1;

    put("Black Pill is running\r\n");
    while (!set(0x6B, 0)) {                         /* wakes the sensor */
        put("no answer from the sensor\r\n");
        wait(1000);
    }
    for (;;) {
        uint8_t raw[6];
        if (get(0x3B, raw, 6)) {
            float a[3];
            for (int i = 0; i < 3; i++) a[i] = (int16_t)(raw[2 * i] << 8 | raw[2 * i + 1]) / 16384.0f;
            float level = root(a[1] * a[1] + a[2] * a[2]);
            float tilt = angle(a[0], level > 0.001f ? level : 0.001f);
            put("tilt ");
            number((int32_t)(tilt + (tilt < 0 ? -0.5f : 0.5f)));
            put(" degrees\r\n");
            GPIOC_BSRR = tilt > 45 || tilt < -45 ? 1 << 29 : 1 << 13;
        }
        wait(500);
    }
}
