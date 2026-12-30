/* SAMD21G18A talking to itself over wires between its own pins: SERCOM5 to itself as a serial
 * port, SERCOM0 to SERCOM1 over SPI, SERCOM3 to SERCOM2 over I2C, and DMA. Each check prints a
 * line on PB08 (SERCOM4) at 115200 baud.
 *
 * Wires: PB02-PB03, PA08-PA16, PA09-PA17, PA10-PA18, PA11-PA19, PA22-PA12 and PA23-PA13 (both
 * with pull-ups).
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
#define NVMCTRL_CTRLB REG(0x41004004)
/* The factory's calibration of the oscillator, table 10-5. */
#define CALIBRATION1 REG(0x00806024)
/* Pins, chapter 23: group 0 is port A, group 1 port B. */
#define PMUX(group, pin) REG8(0x41004430 + (group) * 0x80 + (pin) / 2)
#define PINCFG(group, pin) REG8(0x41004440 + (group) * 0x80 + (pin))
#define PORTA_IN REG(0x41004420)
/* Serial blocks, chapters 26 to 28. */
#define SERCOM(n) (0x42000800 + (n) * 0x400)
#define CTRLA(n) REG(SERCOM(n))
#define CTRLB(n) REG(SERCOM(n) + 0x04)
#define BAUD(n) REG16(SERCOM(n) + 0x0C)
#define BAUD32(n) REG(SERCOM(n) + 0x0C)
#define INTENCLR(n) REG8(SERCOM(n) + 0x14)
#define INTENSET(n) REG8(SERCOM(n) + 0x16)
#define INTFLAG(n) REG8(SERCOM(n) + 0x18)
#define STATUS(n) REG16(SERCOM(n) + 0x1A)
#define SYNCBUSY(n) REG(SERCOM(n) + 0x1C)
#define ADDR(n) REG(SERCOM(n) + 0x24)
#define DATA(n) REG16(SERCOM(n) + 0x28)
/* DMA, chapter 20. */
#define DMAC_CTRL REG16(0x41004800)
#define DMAC_SWTRIGCTRL REG(0x41004810)
#define DMAC_BASEADDR REG(0x41004834)
#define DMAC_WRBADDR REG(0x41004838)
#define DMAC_CHID REG8(0x4100483F)
#define DMAC_CHCTRLA REG8(0x41004840)
#define DMAC_CHCTRLB REG(0x41004844)
#define DMAC_CHINTFLAG REG8(0x4100484E)
/* Interrupt enables of the core. */
#define NVIC_ISER REG(0xE000E100)

/* A wait that gives up, so a broken check still reports. */
#define WAIT(condition) for (uint32_t n = 200000; !(condition) && n; n--) {}

struct descriptor {
    uint16_t control, count;
    uint32_t source, destination, next;
};
static struct descriptor first[2] __attribute__((aligned(16)));
static volatile struct descriptor back[2] __attribute__((aligned(16)));

static volatile uint8_t heard[4], got[16];
static volatile uint32_t heard_count, sent_count, got_count;

/* SERCOM2 as I2C slave (IRQ 11) and SERCOM5 receive (IRQ 14). */
void interrupt(void) {
    uint32_t number;
    __asm__ volatile("mrs %0, ipsr" : "=r"(number));
    number -= 16;
    if (number == 14) {
        uint8_t byte = DATA(5);
        if (got_count < sizeof got) got[got_count++] = byte;
        return;
    }
    uint32_t flags = INTFLAG(2), status = STATUS(2);
    if (flags & 1) INTFLAG(2) = 1;              /* PREC */
    if (flags & 2) {                            /* AMATCH */
        if (status & 1 << 3) sent_count = 0;    /* DIR: the master reads */
        else heard_count = 0;
        CTRLB(2) = 3 << 16;                     /* acknowledge and go on */
    } else if (flags & 4) {                     /* DRDY */
        if (!(status & 1 << 3)) {
            uint8_t byte = DATA(2);
            if (heard_count < 4) heard[heard_count++] = byte;
            CTRLB(2) = 3 << 16;
        } else if (sent_count && status & 1 << 2) {
            CTRLB(2) = 2 << 16;                 /* RXNACK: wait for the next START */
        } else {
            DATA(2) = sent_count < 3 ? heard[sent_count] + 1 : 0xFF;
            sent_count++;
            CTRLB(2) = 3 << 16;
        }
    }
}

/* 48 MHz from the DFLL, open loop, with one wait state of the flash. */
static void clocks(void) {
    NVMCTRL_CTRLB |= 1 << 1; /* RWS = 1 */
    SYSCTRL_DFLLCTRL = 2;    /* first without ONDEMAND, errata */
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    SYSCTRL_DFLLVAL = (CALIBRATION1 >> 26) << 10 | 512;
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    GCLK_GENCTRL = 1 << 16 | 7 << 8; /* generator 0 from the DFLL */
    while (GCLK_STATUS & 0x80) {}
}

/* Generator 0 to a peripheral channel. */
static void channel(uint32_t id) {
    GCLK_CLKCTRL = 1 << 14 | id;
    while (GCLK_STATUS & 0x80) {}
}

/* A pin to a function: 1 for B, 2 for C, 3 for D. */
static void mux(uint32_t group, uint32_t pin, uint32_t function) {
    uint32_t shift = 4 * (pin & 1);
    PMUX(group, pin) = (PMUX(group, pin) & ~(15 << shift)) | function << shift;
    PINCFG(group, pin) = 3; /* PMUXEN, INEN */
}

static void reset_sercom(uint32_t n) {
    CTRLA(n) = 1;
    while (SYNCBUSY(n) & 1) {}
}

static void enable(uint32_t n) {
    CTRLA(n) |= 2;
    while (SYNCBUSY(n) & 2) {}
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(INTFLAG(4) & 1)) {}
        DATA(4) = (uint8_t)*text;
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

/* SERCOM5 from its pad 0 to its pad 1; `form` 1 adds parity, `lsb` turns the order. */
static void loop_port(uint32_t form, uint32_t lsb) {
    reset_sercom(5);
    CTRLA(5) = lsb << 30 | form << 24 | 1 << 20 | 1 << 2; /* RXPO 1, TXPO 0 */
    CTRLB(5) = 1 << 17 | 1 << 16;                         /* RXEN, TXEN, even, 8 bits */
    BAUD(5) = 63019;
    enable(5);
    mux(1, 2, 3); /* PB02 */
    mux(1, 3, 3); /* PB03 */
}

/* One byte out and back; 0 if it does not arrive as sent. */
static int echo(uint8_t byte) {
    WAIT(INTFLAG(5) & 1);
    DATA(5) = byte;
    WAIT(INTFLAG(5) & 4);
    if (!(INTFLAG(5) & 4)) return 0;
    int good = !(STATUS(5) & 3); /* no parity or frame error */
    return DATA(5) == byte && good;
}

static uint32_t usart(void) {
    static const char text[] = "loop";
    loop_port(0, 1);
    for (uint32_t k = 0; k < 4; k++)
        if (!echo(text[k])) return 1 + k;
    got_count = 0;
    INTENSET(5) = 4; /* RXC */
    NVIC_ISER = 1 << 14;
    for (uint32_t k = 0; k < 4; k++) {
        WAIT(INTFLAG(5) & 1);
        DATA(5) = text[k];
    }
    WAIT(got_count == 4);
    INTENCLR(5) = 4;
    if (got_count != 4) return 10;
    for (uint32_t k = 0; k < 4; k++)
        if (got[k] != text[k]) return 11 + k;
    loop_port(1, 0); /* even parity, most significant bit first */
    for (uint32_t k = 0; k < 4; k++)
        if (!echo(0x91 + k * 0x2B)) return 20 + k;
    return 0;
}

/* SERCOM0 master on PA08 (out), PA09 (clock), PA10 (select), PA11 (in); SERCOM1 slave on PA16
 * (in), PA17 (clock), PA18 (select), PA19 (out). Modes 0 and 3, four bytes each way. Fails as
 * 10 * (mode + 1) + byte. */
static uint32_t spi(void) {
    for (uint32_t mode = 0; mode < 4; mode += 3) {
        reset_sercom(0);
        reset_sercom(1);
        uint32_t clocking = (mode >> 1) << 29 | (mode & 1) << 28;
        CTRLA(0) = clocking | 3 << 20 | 3 << 2;       /* master, DIPO 3, DOPO 0 */
        CTRLB(0) = 1 << 17 | 1 << 13;                 /* RXEN, MSSEN */
        BAUD(0) = 23;                                 /* 1 MHz */
        enable(0);
        for (uint32_t pin = 8; pin < 12; pin++) mux(0, pin, 2);
        CTRLA(1) = clocking | 2 << 16 | 2 << 2;       /* slave, DIPO 0, DOPO 2 */
        CTRLB(1) = 1 << 17 | 1 << 6;                  /* RXEN, PLOADEN */
        for (uint32_t pin = 16; pin < 20; pin++) mux(0, pin, 2);
        enable(1);
        for (uint32_t k = 0; k < 4; k++) {
            uint8_t out = 0xA5 ^ (k * 0x37 + mode), in = 0x3C ^ (k * 0x59 + mode * 7);
            WAIT(PORTA_IN & 1 << 10);                 /* deselected */
            DATA(1) = in;
            DATA(0) = out;
            WAIT(INTFLAG(0) & 4);
            WAIT(INTFLAG(1) & 4);
            if (!(INTFLAG(0) & 4) || !(INTFLAG(1) & 4)) return 10 * (mode + 1) + k;
            uint8_t at_master = DATA(0), at_slave = DATA(1);
            if (at_master != in || at_slave != out) return 10 * (mode + 1) + 4 + k;
        }
        WAIT(PORTA_IN & 1 << 10);
    }
    reset_sercom(1);
    reset_sercom(0);
    return 0;
}

/* Waits for a flag of the I2C master; 0 if it does not come or the bus failed. */
static int flag(uint32_t bit) {
    WAIT(INTFLAG(3) & (bit | 0x80));
    return (INTFLAG(3) & bit) && !(STATUS(3) & 3);
}

static void command(uint32_t value) {
    CTRLB(3) = value;
    while (SYNCBUSY(3) & 4) {}
}

/* START and an address; 0 if no answer comes. A write ends with MB, a read with SB. */
static int address(uint32_t byte) {
    ADDR(3) = byte;
    while (SYNCBUSY(3) & 4) {}
    return flag(byte & 1 ? 2 : 1);
}

static void i2c_start(void) {
    reset_sercom(2);
    reset_sercom(3);
    ADDR(2) = 0x42 << 1;
    CTRLA(2) = 4 << 2;            /* slave */
    INTENSET(2) = 7;              /* PREC, AMATCH, DRDY */
    enable(2);
    CTRLA(3) = 5 << 2;            /* master */
    BAUD32(3) = 235;              /* 100 kHz */
    enable(3);
    STATUS(3) = 1 << 4;           /* bus state idle */
    while (SYNCBUSY(3) & 4) {}
    mux(0, 22, 2);
    mux(0, 23, 2);
    mux(0, 12, 2);
    mux(0, 13, 2);
    NVIC_ISER = 1 << 11;
}

static uint32_t i2c(void) {
    static const uint8_t data[3] = {0x11, 0x5A, 0xFE};
    uint8_t in[3];
    if (!address(0x42 << 1) || STATUS(3) & 4) return 1;
    for (uint32_t k = 0; k < 3; k++) {
        DATA(3) = data[k];
        while (SYNCBUSY(3) & 4) {}
        if (!flag(1) || STATUS(3) & 4) return 2 + k;
    }
    if (!address(0x42 << 1 | 1)) return 5; /* repeated start */
    in[0] = DATA(3);
    command(2 << 16);                      /* ACK, next byte */
    if (!flag(2)) return 6;
    in[1] = DATA(3);
    command(2 << 16);
    if (!flag(2)) return 7;
    command(1 << 18 | 3 << 16);            /* NACK, STOP */
    in[2] = DATA(3);
    WAIT((STATUS(3) >> 4 & 3) == 1);
    for (uint32_t k = 0; k < 3; k++) {
        if (heard[k] != data[k]) return 10 + k;
        if (in[k] != (uint8_t)(data[k] + 1)) return 20 + k;
    }
    return 0;
}

static uint32_t nobody(void) {
    if (!address(0x17 << 1)) return 1;
    if (!(STATUS(3) & 4)) return 2; /* RXNACK */
    command(3 << 16);
    WAIT((STATUS(3) >> 4 & 3) == 1);
    return (STATUS(3) >> 4 & 3) == 1 ? 0 : 3;
}

/* Channel 0 sends a string to SERCOM5 itself, one beat for each TX trigger; channel 1 copies a
 * block on a software trigger. */
static uint32_t dma(void) {
    static const char text[] = "by dma";
    static uint32_t from[64], to[64];
    const uint32_t length = sizeof text - 1;
    for (uint32_t k = 0; k < 64; k++) from[k] = k * 0x01020305 + 7;
    DMAC_BASEADDR = (uint32_t)first;
    DMAC_WRBADDR = (uint32_t)back;
    DMAC_CTRL = 0xF << 8 | 2;

    loop_port(0, 1);
    got_count = 0;
    INTENSET(5) = 4;
    /* Valid, bytes, source counts; its address is the one after the last byte. */
    first[0] = (struct descriptor){1 << 10 | 1, length, (uint32_t)text + length, SERCOM(5) + 0x28, 0};
    DMAC_CHID = 0;
    DMAC_CHCTRLB = 2 << 22 | 0x0C << 8; /* a beat for each trigger of SERCOM5 TX */
    DMAC_CHCTRLA = 2;
    WAIT(DMAC_CHINTFLAG & 2);
    if (!(DMAC_CHINTFLAG & 2)) return 1;
    WAIT(got_count == length);
    INTENCLR(5) = 4;
    if (got_count != length) return 2;
    for (uint32_t k = 0; k < length; k++)
        if (got[k] != text[k]) return 3;

    first[1] = (struct descriptor){1 << 11 | 1 << 10 | 2 << 8 | 1, 64,
                                   (uint32_t)(from + 64), (uint32_t)(to + 64), 0};
    DMAC_CHID = 1;
    DMAC_CHCTRLB = 0;
    DMAC_CHCTRLA = 2;
    DMAC_SWTRIGCTRL = 1 << 1;
    WAIT(DMAC_CHINTFLAG & 2);
    if (!(DMAC_CHINTFLAG & 2)) return 4;
    for (uint32_t k = 0; k < 64; k++)
        if (to[k] != from[k]) return 5;
    return 0;
}

int main(void) {
    clocks();
    PM_APBCMASK |= 0x3F << 2; /* SERCOM0 to SERCOM5 */
    for (uint32_t n = 0; n < 6; n++) channel(20 + n);

    CTRLA(4) = 1 << 30 | 1 << 2; /* LSB first, TX on pad 0 */
    CTRLB(4) = 1 << 16;
    BAUD(4) = 63019;             /* 115200 at 48 MHz */
    enable(4);
    mux(1, 8, 3);                /* PB08 */

    report("usart", usart());
    report("spi", spi());
    i2c_start();
    report("i2c", i2c());
    report("nack", nobody());
    report("dma", dma());
    put("done\r\n");
    for (;;) __asm__("wfi");
}
