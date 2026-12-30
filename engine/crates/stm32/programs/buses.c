/* STM32F103C8 talking to itself over wires between its own pins: SPI1 to SPI2, I2C1 to I2C2,
 * USART2 to USART1, and DMA. Each check prints a line on PA9 at 115200 baud.
 *
 * Wires: PA5-PB13, PA6-PB14, PA7-PB15, PB6-PB10, PB7-PB11 (both with pull-ups), PA2-PA10.
 * No library: each register is an address from the reference manual RM0008. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))

/* Clocks and flash, RM0008 chapters 7 and 3. */
#define FLASH_ACR REG(0x40022000)
#define RCC_CR REG(0x40021000)
#define RCC_CFGR REG(0x40021004)
#define RCC_AHBENR REG(0x40021014)
#define RCC_APB2ENR REG(0x40021018)
#define RCC_APB1ENR REG(0x4002101C)
/* Ports, chapter 9. */
#define GPIOA_CRL REG(0x40010800)
#define GPIOA_CRH REG(0x40010804)
#define GPIOB_CRL REG(0x40010C00)
#define GPIOB_CRH REG(0x40010C04)
/* Serial ports, chapter 27. */
#define USART1_SR REG(0x40013800)
#define USART1_DR REG(0x40013804)
#define USART1_BRR REG(0x40013808)
#define USART1_CR1 REG(0x4001380C)
#define USART1_CR3 REG(0x40013814)
#define USART2_SR REG(0x40004400)
#define USART2_DR REG(0x40004404)
#define USART2_BRR REG(0x40004408)
#define USART2_CR1 REG(0x4000440C)
/* SPI, chapter 25. */
#define SPI1_CR1 REG(0x40013000)
#define SPI1_SR REG(0x40013008)
#define SPI1_DR REG(0x4001300C)
#define SPI2_CR1 REG(0x40003800)
#define SPI2_SR REG(0x40003808)
#define SPI2_DR REG(0x4000380C)
/* I2C, chapter 26. */
#define I2C1_CR1 REG(0x40005400)
#define I2C1_CR2 REG(0x40005404)
#define I2C1_DR REG(0x40005410)
#define I2C1_SR1 REG(0x40005414)
#define I2C1_SR2 REG(0x40005418)
#define I2C1_CCR REG(0x4000541C)
#define I2C1_TRISE REG(0x40005420)
#define I2C2_CR1 REG(0x40005800)
#define I2C2_CR2 REG(0x40005804)
#define I2C2_OAR1 REG(0x40005808)
#define I2C2_DR REG(0x40005810)
#define I2C2_SR1 REG(0x40005814)
#define I2C2_SR2 REG(0x40005818)
#define I2C2_CCR REG(0x4000581C)
#define I2C2_TRISE REG(0x40005820)
/* DMA 1, chapter 13. */
#define DMA_ISR REG(0x40020000)
#define DMA_IFCR REG(0x40020004)
#define DMA_CCR1 REG(0x40020008)
#define DMA_CNDTR1 REG(0x4002000C)
#define DMA_CPAR1 REG(0x40020010)
#define DMA_CMAR1 REG(0x40020014)
#define DMA_CCR4 REG(0x40020044)
#define DMA_CNDTR4 REG(0x40020048)
#define DMA_CPAR4 REG(0x4002004C)
#define DMA_CMAR4 REG(0x40020050)
/* Interrupt enables of the core. */
#define NVIC_ISER1 REG(0xE000E104)

/* A wait that gives up, so a broken check still reports. */
#define WAIT(condition) for (uint32_t n = 200000; !(condition) && n; n--) {}

static volatile uint8_t heard[4], got[16];
static volatile uint32_t heard_count, sent_count, got_count;

/* I2C2 as target (IRQ 33 and 34) and USART1 receive (IRQ 37). */
void interrupt(void) {
    uint32_t number;
    __asm__ volatile("mrs %0, ipsr" : "=r"(number));
    number -= 16;
    if (number == 37) {
        uint32_t byte = USART1_DR;
        if (got_count < sizeof got) got[got_count++] = byte;
        return;
    }
    uint32_t status = I2C2_SR1;
    if (status & 1 << 1) { /* ADDR */
        if (I2C2_SR2 & 1 << 2) sent_count = 0;
        else heard_count = 0;
    }
    if (status & 1 << 6) { /* RXNE */
        uint32_t byte = I2C2_DR;
        if (heard_count < 4) heard[heard_count++] = byte;
    }
    if (status & 1 << 7 && !(status & 1 << 10)) /* TXE */
        I2C2_DR = sent_count < 4 ? heard[sent_count++] + 1 : 0xFF;
    if (status & 1 << 4) I2C2_CR1 |= 0; /* STOPF: read SR1, then write CR1 */
    if (status & 1 << 10) I2C2_SR1 = ~(1u << 10); /* AF after the last byte */
}

/* 8 MHz crystal times 9: 72 MHz, APB1 at half of it. */
static void clocks(void) {
    RCC_CR |= 1 << 16;
    while (!(RCC_CR & 1 << 17)) {}
    FLASH_ACR = 0x12;
    RCC_CFGR = 7 << 18 | 1 << 16 | 4 << 8;
    RCC_CR |= 1 << 24;
    while (!(RCC_CR & 1 << 25)) {}
    RCC_CFGR |= 2;
    while ((RCC_CFGR & 0xC) != 0x8) {}
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(USART1_SR & 1 << 7)) {}
        USART1_DR = (uint8_t)*text;
    }
}

/* "name ok", or "name bad N" with the number of the first failed step. */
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

/* All four modes, four bytes each way. Fails as 10 * (mode + 1) + byte. */
static uint32_t spi(void) {
    for (uint32_t mode = 0; mode < 4; mode++) {
        SPI1_CR1 = 0;
        SPI2_CR1 = 0;
        /* Master at PCLK2 / 64 with software select; the slave is selected by SSI = 0. */
        SPI1_CR1 = 1 << 9 | 1 << 8 | 5 << 3 | 1 << 2 | mode;
        SPI1_CR1 |= 1 << 6;
        SPI2_CR1 = 1 << 9 | mode;
        SPI2_CR1 |= 1 << 6;
        for (uint32_t k = 0; k < 4; k++) {
            uint8_t out = 0xA5 ^ (k * 0x37 + mode), back = 0x3C ^ (k * 0x59 + mode * 7);
            SPI2_DR = back;
            SPI1_DR = out;
            WAIT(SPI1_SR & 1);
            WAIT(SPI2_SR & 1);
            uint8_t at_master = SPI1_DR, at_slave = SPI2_DR;
            if (at_master != back || at_slave != out) return 10 * (mode + 1) + k;
        }
        WAIT(!(SPI1_SR & 1 << 7));
        SPI2_CR1 = 0;
        SPI1_CR1 = 0;
    }
    return 0;
}

static int flag(uint32_t bit) {
    WAIT(I2C1_SR1 & bit);
    return (I2C1_SR1 & bit) != 0;
}

/* START and an address; 0 if the target does not acknowledge. */
static int address(uint32_t byte) {
    I2C1_CR1 |= 1 << 8;
    if (!flag(1)) return 0;
    I2C1_DR = byte;
    WAIT(I2C1_SR1 & (1 << 1 | 1 << 10));
    return (I2C1_SR1 & 1 << 1) != 0;
}

static uint32_t i2c(void) {
    static const uint8_t data[4] = {0x11, 0x5A, 0x80, 0xFE};
    uint8_t back[4];
    I2C1_CR1 |= 1 << 10;                    /* ACK */
    if (!address(0x42 << 1)) return 1;
    (void)I2C1_SR2;
    for (uint32_t k = 0; k < 4; k++) {
        if (!flag(1 << 7)) return 2;
        I2C1_DR = data[k];
    }
    if (!flag(1 << 2)) return 3;            /* BTF */
    if (!address(0x42 << 1 | 1)) return 4;  /* repeated start */
    (void)I2C1_SR2;
    /* Reception of more than two bytes, RM0008 26.3.3. */
    if (!flag(1 << 6)) return 5;
    back[0] = I2C1_DR;
    if (!flag(1 << 2)) return 6;
    I2C1_CR1 &= ~(1u << 10);
    back[1] = I2C1_DR;
    if (!flag(1 << 2)) return 7;
    I2C1_CR1 |= 1 << 9;                     /* STOP */
    back[2] = I2C1_DR;
    if (!flag(1 << 6)) return 8;
    back[3] = I2C1_DR;
    WAIT(!(I2C1_SR2 & 2));
    for (uint32_t k = 0; k < 4; k++) {
        if (heard[k] != data[k]) return 10 + k;
        if (back[k] != (uint8_t)(data[k] + 1)) return 20 + k;
    }
    return 0;
}

static uint32_t nobody(void) {
    if (address(0x17 << 1)) return 1;
    if (!(I2C1_SR1 & 1 << 10)) return 2;
    I2C1_CR1 |= 1 << 9;
    I2C1_SR1 = ~(1u << 10);
    WAIT(!(I2C1_SR2 & 2));
    return I2C1_SR2 & 2 ? 3 : 0;
}

static uint32_t usart(void) {
    static const char text[] = "loop";
    USART2_BRR = 36000000 / 115200;
    USART2_CR1 = 1 << 13 | 1 << 3;
    GPIOA_CRL = (GPIOA_CRL & ~0xF00u) | 0xA00; /* PA2 */
    got_count = 0;
    (void)USART1_SR;
    (void)USART1_DR;
    USART1_CR1 |= 1 << 5 | 1 << 2;             /* RXNEIE, RE */
    NVIC_ISER1 = 1 << (37 - 32);
    for (uint32_t k = 0; k < 4; k++) {
        WAIT(USART2_SR & 1 << 7);
        USART2_DR = text[k];
    }
    WAIT(got_count == 4);
    USART1_CR1 &= ~(1u << 5 | 1u << 2);
    if (got_count != 4) return 1;
    for (uint32_t k = 0; k < 4; k++)
        if (got[k] != text[k]) return 2 + k;
    return 0;
}

static uint32_t copy(void) {
    static uint32_t from[64], to[64];
    for (uint32_t k = 0; k < 64; k++) from[k] = k * 0x01020305 + 7;
    DMA_CPAR1 = (uint32_t)from;
    DMA_CMAR1 = (uint32_t)to;
    DMA_CNDTR1 = 64;
    /* Memory to memory, words, both addresses counting. */
    DMA_CCR1 = 1 << 14 | 2 << 10 | 2 << 8 | 1 << 7 | 1 << 6 | 1;
    WAIT(DMA_ISR & 1 << 1);
    if (!(DMA_ISR & 1 << 1)) return 1;
    DMA_IFCR = 0xF;
    DMA_CCR1 = 0;
    for (uint32_t k = 0; k < 64; k++)
        if (to[k] != from[k]) return 2 + k;
    return 0;
}

/* The line "dma ok" goes out by channel 4. */
static void send_by_dma(void) {
    static const char line[] = "dma ok\r\n";
    WAIT(USART1_SR & 1 << 6);
    USART1_CR3 = 1 << 7; /* DMAT */
    DMA_CPAR4 = 0x40013804;
    DMA_CMAR4 = (uint32_t)line;
    DMA_CNDTR4 = sizeof line - 1;
    DMA_CCR4 = 1 << 7 | 1 << 4 | 1;
    WAIT(DMA_ISR & 1 << 13);
    if (!(DMA_ISR & 1 << 13)) report("dma", 1);
    DMA_IFCR = 0xF << 12;
    DMA_CCR4 = 0;
    USART1_CR3 = 0;
}

int main(void) {
    clocks();
    RCC_AHBENR |= 1;                                        /* DMA1 */
    RCC_APB2ENR = 1 << 14 | 1 << 12 | 1 << 3 | 1 << 2 | 1;  /* USART1, SPI1, GPIOB, GPIOA, AFIO */
    RCC_APB1ENR = 1 << 22 | 1 << 21 | 1 << 17 | 1 << 14;    /* I2C2, I2C1, USART2, SPI2 */

    USART1_BRR = 72000000 / 115200;
    USART1_CR1 = 1 << 13 | 1 << 3;
    GPIOA_CRH = 0x444444A4;                    /* PA9 serial out, PA10 input */

    GPIOA_CRL = 0xA4A44444;                    /* PA5 and PA7 driven by SPI1, PA6 input */
    GPIOB_CRH = 0x4A444444;                    /* PB14 driven by SPI2 */
    report("spi", spi());

    I2C2_CR2 = 36 | 7 << 8;                    /* 36 MHz; event, error and buffer interrupts */
    I2C2_CCR = 180;                            /* 100 kHz */
    I2C2_TRISE = 37;
    I2C2_OAR1 = 1 << 14 | 0x42 << 1;
    I2C2_CR1 = 1;
    I2C2_CR1 = 1 | 1 << 10;
    I2C1_CR2 = 36;
    I2C1_CCR = 180;
    I2C1_TRISE = 37;
    I2C1_CR1 = 1;
    NVIC_ISER1 = 1 << (33 - 32) | 1 << (34 - 32);
    GPIOB_CRL = 0xEE444444;                    /* PB6, PB7 open drain */
    GPIOB_CRH = (GPIOB_CRH & ~0xFF00u) | 0xEE00; /* PB10, PB11 open drain */
    report("i2c", i2c());
    report("nack", nobody());

    report("usart", usart());
    report("mem", copy());
    send_by_dma();
    put("done\r\n");
    for (;;) __asm__("wfi");
}
