/* Flight computer for a hobby rocket: ATSAMD21G18A at 8 MHz.
 *
 * On the pad it measures the air pressure of the ground and checks that both igniters conduct.
 * In flight it follows the height, lets the small parachute out at the top (PYRO1) and the large
 * one 150 m above the ground (PYRO2). It keeps the heights in the EEPROM and sends them by LoRa.
 *
 * No library: each register is an address from the datasheet DS40001882. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define REG16(address) (*(volatile uint16_t *)(address))
#define REG8(address) (*(volatile uint8_t *)(address))

/* Power and clocks, chapters 16, 17 and 15. */
#define PM_APBCMASK REG(0x40000420)
#define SYSCTRL_OSC8M REG(0x40000820)
#define GCLK_STATUS REG8(0x40000C01)
#define GCLK_CLKCTRL REG16(0x40000C02)
/* Pins, chapter 23: group 0 is port A, group 1 port B. */
#define PORT_DIRCLR REG(0x41004404)
#define PORT_DIRSET REG(0x41004408)
#define PORT_OUTCLR REG(0x41004414)
#define PORT_OUTSET REG(0x41004418)
#define PORT_OUTTGL REG(0x4100441C)
#define PORT_IN REG(0x41004420)
#define PMUX(group, pin) REG8(0x41004430 + (group) * 0x80 + (pin) / 2)
#define PINCFG(group, pin) REG8(0x41004440 + (group) * 0x80 + (pin))
/* SERCOM4 as SPI master (27), SERCOM3 as I2C master (28). */
#define SPI_CTRLA REG(0x42001800)
#define SPI_CTRLB REG(0x42001804)
#define SPI_BAUD REG8(0x4200180C)
#define SPI_INTFLAG REG8(0x42001818)
#define SPI_SYNCBUSY REG(0x4200181C)
#define SPI_DATA REG16(0x42001828)
#define I2C_CTRLA REG(0x42001400)
#define I2C_CTRLB REG(0x42001404)
#define I2C_BAUD REG(0x4200140C)
#define I2C_INTFLAG REG8(0x42001418)
#define I2C_STATUS REG16(0x4200141A)
#define I2C_SYNCBUSY REG(0x4200141C)
#define I2C_ADDR REG(0x42001424)
#define I2C_DATA REG8(0x42001428)
/* The core's tick. */
#define STK_CTRL REG(0xE000E010)
#define STK_LOAD REG(0xE000E014)

/* The pins as printed on the back of the board. */
#define PIN(n) (1u << (n))
#define NSS 6
#define RF_RST 8
#define RF_DIO0 9
#define TEST1 10 /* feeds igniter 1 through R5 */
#define TEST2 11
#define FIRE1 15
#define SENSE1 16
#define SENSE2 17
#define LED 19
#define FIRE2 20
#define SDA 22
#define SCL 23

static volatile uint32_t ms;

void systick(void) { ms++; }

static void delay(uint32_t time) {
    for (uint32_t from = ms; ms - from <= time;) __asm__("wfi");
}

/* About 5 us at 8 MHz: half a period of a hand-made I2C clock. */
static void pause(void) {
    for (volatile uint32_t n = 0; n < 5; n++) {}
}

/* A line of text is put together in one place. */
static char line[64];
static uint32_t length;

static void add(const char *text) {
    while (*text && length < sizeof line - 1) line[length++] = *text++;
    line[length] = 0;
}

static void add_number(int32_t value, uint32_t least) {
    char digits[12], *at = digits + sizeof digits - 1;
    uint32_t rest = value < 0 ? -(uint32_t)value : (uint32_t)value, count = 0;
    *at = 0;
    do {
        *--at = '0' + rest % 10;
        rest /= 10;
        count++;
    } while (rest || count < least);
    if (value < 0) *--at = '-';
    add(at);
}

/* ---- I2C ------------------------------------------------------------------- */

#define MB 0x01
#define SB 0x02
#define ERROR 0x80
#define RXNACK 0x04

/* Done, no acknowledge from the device, or the bus itself failed. */
enum { OK, NACK, BUS };

static void i2c_init(void) {
    I2C_CTRLA = 1; /* reset */
    while (I2C_SYNCBUSY & 1) {}
    I2C_CTRLA = 5 << 2; /* master */
    I2C_BAUD = 35;      /* 100 kHz from 8 MHz */
    I2C_CTRLA |= 2;
    while (I2C_SYNCBUSY & 2) {}
    I2C_STATUS = 1 << 4; /* bus state idle */
    while (I2C_SYNCBUSY & 4) {}
    for (uint32_t pin = SDA; pin <= SCL; pin++) {
        PMUX(0, pin) = (PMUX(0, pin) & ~(15 << 4 * (pin & 1))) | 2 << 4 * (pin & 1); /* C */
        PINCFG(0, pin) = 3;                                                          /* PMUXEN, INEN */
    }
}

/* Every wait ends: after 5 ms, or when the block reports a lost arbitration or a bus error. */
static int i2c_wait(uint32_t flag) {
    for (uint32_t from = ms; !(I2C_INTFLAG & (flag | ERROR));)
        if (ms - from > 5) return BUS;
    if (I2C_STATUS & 3 || !(I2C_INTFLAG & flag)) {
        /* A lost arbitration raises MB, also in a read. */
        return BUS;
    }
    return I2C_STATUS & RXNACK ? NACK : OK;
}

static int i2c_start(uint32_t address) {
    I2C_ADDR = address;
    return i2c_wait(address & 1 ? SB : MB);
}

static void i2c_idle(void) {
    for (uint32_t from = ms; (I2C_STATUS >> 4 & 3) != 1 && ms - from <= 5;) {}
}

static void i2c_command(uint32_t value) {
    I2C_CTRLB = value;
    while (I2C_SYNCBUSY & 4) {}
}

/* Frees a bus that a device holds: clocks until it lets SDA go, a STOP, and the block anew. */
static void i2c_recover(void) {
    I2C_CTRLA = 1;
    while (I2C_SYNCBUSY & 1) {}
    PORT_DIRCLR = PIN(SDA) | PIN(SCL);
    PORT_OUTCLR = PIN(SDA) | PIN(SCL); /* a pin is low when it is an output */
    PINCFG(0, SDA) = 2;
    PINCFG(0, SCL) = 2;
    for (uint32_t n = 0; n < 9 && !(PORT_IN & PIN(SDA)); n++) {
        PORT_DIRSET = PIN(SCL);
        pause();
        PORT_DIRCLR = PIN(SCL);
        pause();
    }
    PORT_DIRSET = PIN(SDA);
    pause();
    PORT_DIRCLR = PIN(SDA);
    pause();
    i2c_init();
}

/* Writes `head`, then writes or reads `count` bytes. */
static int i2c_transfer(uint32_t device, const uint8_t *head, uint32_t heads, uint8_t *data,
                        uint32_t count, int read) {
    int result = i2c_start(device << 1);
    for (uint32_t k = 0; k < heads && result == OK; k++) {
        I2C_DATA = head[k];
        result = i2c_wait(MB);
    }
    if (!read) {
        for (uint32_t k = 0; k < count && result == OK; k++) {
            I2C_DATA = data[k];
            result = i2c_wait(MB);
        }
    } else if (result == OK) {
        result = i2c_start(device << 1 | 1); /* repeated start */
        for (uint32_t k = 0; k < count && result == OK; k++) {
            data[k] = I2C_DATA;
            if (k + 1 < count) {
                i2c_command(2 << 16); /* acknowledge, next byte */
                result = i2c_wait(SB);
            }
        }
    }
    if (result == BUS) {
        i2c_recover();
        return BUS;
    }
    i2c_command((read && result == OK ? 1 << 18 : 0) | 3 << 16); /* STOP, after a read with NACK */
    i2c_idle();
    return result;
}

/* ---- pressure sensor BMP280 at J2 -------------------------------------------- */

#define BMP 0x76

static uint16_t t1, p1;
static int16_t t2, t3, p2, p3, p4, p5, p6, p7, p8, p9;

/* 125 readings a second, temperature once and pressure twice a reading, a filter of 4. */
static uint8_t mode[3] = {0x2B, 0xF5, 0x08};

static int bmp_init(void) {
    uint8_t at = 0x88, raw[24];
    if (i2c_transfer(BMP, &at, 1, raw, sizeof raw, 1) != OK) return 0;
    static int16_t *const to[] = {(int16_t *)&t1, &t2, &t3, (int16_t *)&p1, &p2, &p3, &p4, &p5, &p6, &p7, &p8, &p9};
    for (uint32_t k = 0; k < 12; k++) *to[k] = (int16_t)(raw[2 * k] | raw[2 * k + 1] << 8);
    at = 0xF4;
    return i2c_transfer(BMP, &at, 1, mode, 3, 0) == OK;
}

/* Pascal, or 0 without an answer: the floating point formulas of the data sheet, section 8.1. */
static float pressure(void) {
    uint8_t at = 0xF7, raw[6];
    if (i2c_transfer(BMP, &at, 1, raw, 6, 1) != OK) return 0;
    float up = raw[0] << 12 | raw[1] << 4 | raw[2] >> 4, ut = raw[3] << 12 | raw[4] << 4 | raw[5] >> 4;
    float a = (ut / 16384 - t1 / 1024.0f) * t2, b = ut / 131072 - t1 / 8192.0f;
    float fine = (a + b * b * t3) / 2 - 64000;
    a = fine * fine * p6 / 32768 + fine * p5 * 2;
    a = a / 4 + p4 * 65536.0f;
    b = (1 + (p3 * fine * fine / 524288 + p2 * fine) / 524288 / 32768) * p1;
    if (b == 0) return 0;
    float p = (1048576 - up - a / 4096) * 6250 / b;
    return p + (p9 * p * p / 2147483648.0f + p * p8 / 32768 + p7) / 16;
}

static float ground;

/* Metres above the pad: h = 44330 m * (1 - (p / p0)^0.1903) as a series, good to 1 m at 1 km. */
static int32_t height(float p) {
    float x = 1 - p / ground;
    return (int32_t)(44330 * x * (0.1903f + x * (0.0770f + x * 0.0465f)));
}

/* ---- EEPROM CAT24C256 --------------------------------------------------------- */

/* One flight: a height each 100 ms, 16 bits in metres. A write takes up to 5 ms inside the chip. */
static void record(uint32_t n, int32_t metres) {
    uint8_t head[2] = {n >> 7, n << 1}, data[2] = {metres >> 8, metres};
    if (n < 16384) i2c_transfer(0x50, head, 2, data, 2, 0);
}

/* ---- radio Ra-02 -------------------------------------------------------------- */

static uint8_t spi(uint8_t byte) {
    while (!(SPI_INTFLAG & 1)) {}
    SPI_DATA = byte;
    while (!(SPI_INTFLAG & 4)) {}
    return SPI_DATA;
}

static uint8_t radio(uint8_t reg, uint8_t value) {
    PORT_OUTCLR = PIN(NSS);
    spi(reg);
    value = spi(value);
    PORT_OUTSET = PIN(NSS);
    return value;
}

static void radio_write(uint8_t reg, uint8_t value) { radio(reg | 0x80, value); }

/* LoRa, 433 MHz, SF7, 125 kHz, 4/5, header and CRC, +17 dBm on PA_BOOST. */
static void radio_init(void) {
    PORT_OUTCLR = PIN(RF_RST);
    delay(1);
    PORT_OUTSET = PIN(RF_RST);
    delay(10);
    radio_write(0x01, 0x00); /* sleep, then the LoRa bit */
    radio_write(0x01, 0x80);
    radio_write(0x06, 0x6C);
    radio_write(0x07, 0x40);
    radio_write(0x08, 0x00);
    radio_write(0x09, 0x8F);
    radio_write(0x0E, 0x00); /* packets to send start at 0 of its memory, not at 0x80 */
    radio_write(0x1D, 0x72);
    radio_write(0x1E, 0x74);
    radio_write(0x40, 0x40); /* DIO0 tells when a packet is out */
}

/* Sends the line and does not wait for the end: the flight goes on. */
static void send(void) {
    radio_write(0x01, 0x81); /* standby */
    radio_write(0x12, 0xFF);
    radio_write(0x0D, 0);
    for (uint32_t k = 0; k < length; k++) radio_write(0x00, line[k]);
    radio_write(0x22, length);
    radio_write(0x01, 0x83);
}

/* ---- igniters ------------------------------------------------------------------ */

/* A whole igniter pulls its test point to ground, whatever R4 and R5 feed into it. */
static int conducts(uint32_t test, uint32_t sense) {
    PORT_DIRSET = PIN(test);
    PORT_OUTSET = PIN(test);
    delay(2);
    int whole = !(PORT_IN & PIN(sense));
    PORT_OUTCLR = PIN(test);
    PORT_DIRCLR = PIN(test);
    return whole;
}

/* ---- start and flight ----------------------------------------------------------- */

static void setup(void) {
    SYSCTRL_OSC8M &= ~(3u << 8); /* 8 MHz, undivided */
    STK_LOAD = 8000 - 1;
    STK_CTRL = 7;

    PORT_OUTSET = PIN(NSS) | PIN(RF_RST);
    PORT_DIRSET = PIN(LED) | PIN(NSS) | PIN(RF_RST) | PIN(FIRE1) | PIN(FIRE2);
    PINCFG(0, RF_DIO0) = 2; /* INEN */
    PINCFG(0, SENSE1) = 2;
    PINCFG(0, SENSE2) = 2;

    PM_APBCMASK |= 1 << 5 | 1 << 6; /* SERCOM3 and 4 */
    static const uint8_t clocked[] = {23, 24};
    for (uint32_t k = 0; k < sizeof clocked; k++) {
        GCLK_CLKCTRL = 1 << 14 | clocked[k];
        while (GCLK_STATUS & 0x80) {}
    }

    SPI_CTRLA = 1 << 16 | 3 << 2; /* master, in on pad 0, out on pads 2 and 3 */
    SPI_CTRLB = 1 << 17;
    SPI_BAUD = 3; /* 1 MHz */
    SPI_CTRLA |= 2;
    while (SPI_SYNCBUSY & 2) {}
    PMUX(0, 12) = 3; /* PA12, PB10 and PB11, function D */
    PMUX(1, 10) = 3 | 3 << 4;
    PINCFG(0, 12) = 3;
    PINCFG(1, 10) = 1;
    PINCFG(1, 11) = 1;

    i2c_init();
}

enum { PAD, UP, DOWN, MAIN, LANDED };
static const char *const names[] = {"PAD", "UP", "DROGUE", "MAIN", "LANDED"};

int main(void) {
    setup();
    delay(10);
    radio_init();
    int sensor = bmp_init(), whole = conducts(TEST1, SENSE1) | conducts(TEST2, SENSE2) << 1;
    delay(100);
    for (uint32_t k = 0; k < 8; k++) {
        ground += pressure() / 8;
        delay(20);
    }

    uint32_t next = ms, round = 0, state = PAD, fired = 0, start = 0;
    int32_t top = 0;
    for (;;) {
        while ((int32_t)(ms - next) < 0) __asm__("wfi");
        next += 50;
        round++;

        float p = sensor ? pressure() : 0;
        int32_t h = p > 0 ? height(p) : 0;
        if (h > top) top = h;
        uint32_t was = state;
        if (state == PAD && h > 20) state = UP, start = round;
        else if (state == UP && h < top - 5) state = DOWN, PORT_OUTSET = PIN(FIRE1), fired = ms;
        else if (state == DOWN && h < 150) state = MAIN, PORT_OUTSET = PIN(FIRE2), fired = ms;
        else if (state == MAIN && h < 5) state = LANDED;
        if (ms - fired >= 200) PORT_OUTCLR = PIN(FIRE1) | PIN(FIRE2);
        if (state != PAD && state != LANDED && round % 2 == 0) record((round - start) / 2, h);

        /* Blinks slowly when all is well on the pad, fast with an open igniter or no sensor. */
        uint32_t half = state == PAD && (!sensor || whole != 3) ? 2 : 10;
        if (round / half & 1) PORT_OUTSET = PIN(LED);
        else PORT_OUTCLR = PIN(LED);

        if (state != was || round % 20 == 0) {
            length = 0;
            add(names[state]);
            add(" h ");
            add_number(h, 1);
            add(" top ");
            add_number(top, 1);
            add(whole == 3 ? " ign ok" : " ign OPEN");
            if (!sensor) add(" no BMP280");
            send();
        }
    }
}
