/* On-board computer of a small satellite: ATSAMD21G18A at 8 MHz.
 *
 * Every 100 ms it reads the settings, the battery and the magnetometer, every second it puts a
 * record into the FRAM, every beacon period it sends a LoRa beacon. The external watchdog U4 is
 * fed once a whole round has run.
 *
 * obc.elf is this file. obc-first.elf is the same with -DFIRST: the program as first written,
 * with one copy of the settings, I2C waits without an end and no safe mode.
 *
 * No library: each register is an address from the datasheet DS40001882. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define REG16(address) (*(volatile uint16_t *)(address))
#define REG8(address) (*(volatile uint8_t *)(address))

/* Power and clocks, chapters 16, 17 and 15. */
#define PM_APBCMASK REG(0x40000420)
#define PM_RCAUSE REG8(0x40000438)
#define SYSCTRL_PCLKSR REG(0x4000080C)
#define SYSCTRL_OSC8M REG(0x40000820)
#define SYSCTRL_BOD33 REG(0x40000834)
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
/* SERCOM1 as SPI master (27), SERCOM3 as I2C master (28), SERCOM5 as serial port (26). */
#define SPI_CTRLA REG(0x42000C00)
#define SPI_CTRLB REG(0x42000C04)
#define SPI_BAUD REG8(0x42000C0C)
#define SPI_INTFLAG REG8(0x42000C18)
#define SPI_SYNCBUSY REG(0x42000C1C)
#define SPI_DATA REG16(0x42000C28)
#define I2C_CTRLA REG(0x42001400)
#define I2C_CTRLB REG(0x42001404)
#define I2C_BAUD REG(0x4200140C)
#define I2C_INTFLAG REG8(0x42001418)
#define I2C_STATUS REG16(0x4200141A)
#define I2C_SYNCBUSY REG(0x4200141C)
#define I2C_ADDR REG(0x42001424)
#define I2C_DATA REG8(0x42001428)
#define UART_CTRLA REG(0x42001C00)
#define UART_CTRLB REG(0x42001C04)
#define UART_BAUD REG16(0x42001C0C)
#define UART_INTFLAG REG8(0x42001C18)
#define UART_SYNCBUSY REG(0x42001C1C)
#define UART_DATA REG16(0x42001C28)
/* ADC, chapter 33, and the factory's calibration of it, table 10-5. */
#define ADC_CTRLA REG8(0x42004000)
#define ADC_REFCTRL REG8(0x42004001)
#define ADC_SAMPCTRL REG8(0x42004003)
#define ADC_CTRLB REG16(0x42004004)
#define ADC_SWTRIG REG8(0x4200400C)
#define ADC_INPUTCTRL REG(0x42004010)
#define ADC_INTFLAG REG8(0x42004018)
#define ADC_STATUS REG8(0x42004019)
#define ADC_RESULT REG16(0x4200401A)
#define ADC_CALIB REG16(0x42004028)
#define CALIBRATION0 REG(0x00806020)
#define CALIBRATION1 REG(0x00806024)
/* The core's tick. */
#define STK_CTRL REG(0xE000E010)
#define STK_LOAD REG(0xE000E014)

#define PIN(n) (1u << (n))
#define LED 10
#define WDI 14
#define NSS 18
#define RF_DIO0 20
#define RF_RST 21
#define SDA 22
#define SCL 23

/* ---- time ------------------------------------------------------------------ */

static volatile uint32_t ms;

void systick(void) { ms++; }

static void delay(uint32_t time) {
    for (uint32_t from = ms; ms - from <= time;) __asm__("wfi");
}

/* About 5 us at 8 MHz: half a period of a hand-made I2C clock. */
static void pause(void) {
    for (volatile uint32_t n = 0; n < 5; n++) {}
}

/* ---- serial port ------------------------------------------------------------ */

static void put(const char *text) {
    for (; *text; text++) {
        while (!(UART_INTFLAG & 1)) {}
        UART_DATA = (uint8_t)*text;
    }
}

/* A line of text is put together in one place, for the port and for the radio. */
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

static void add_volts(uint32_t millivolts) {
    add_number(millivolts / 1000, 1);
    add(".");
    add_number(millivolts % 1000 / 10, 2);
    add(" V");
}

static void begin(const char *text) {
    length = 0;
    add(text);
}

static void print(void) {
    put(line);
    put("\r\n");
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

#ifdef FIRST
/* As first written: the flag that the step should raise is waited for, however long it takes.
 * Writing the bus state to idle before each start was meant to unstick a bus. A device that
 * holds SDA low makes the block lose arbitration instead: a read then never raises SB, and a
 * byte written afterwards never raises MB. */
static int i2c_wait(uint32_t flag) {
    while (!(I2C_INTFLAG & flag)) {}
    return I2C_STATUS & RXNACK ? NACK : OK;
}

static int i2c_start(uint32_t address) {
    if ((I2C_STATUS >> 4 & 3) != 2) { /* not for a repeated start */
        I2C_STATUS = 1 << 4;
        while (I2C_SYNCBUSY & 4) {}
    }
    I2C_ADDR = address;
    return i2c_wait(address & 1 ? SB : MB);
}

static void i2c_idle(void) {
    while ((I2C_STATUS >> 4 & 3) != 1) {}
}
#else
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
#endif

static void i2c_command(uint32_t value) {
    I2C_CTRLB = value;
    while (I2C_SYNCBUSY & 4) {}
}

/* Frees a bus that a device holds: clocks until it lets SDA go, a STOP, and the block anew. */
static int i2c_recover(void) {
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
    int free = (PORT_IN & (PIN(SDA) | PIN(SCL))) == (PIN(SDA) | PIN(SCL));
    i2c_init();
    return free;
}

static int bus_down;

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
        int free = i2c_recover();
        if (!bus_down) put(free ? "i2c: timeout, bus recovered\r\n" : "i2c: bus stuck\r\n");
        bus_down = 1;
        return BUS;
    }
    i2c_command((read && result == OK ? 1 << 18 : 0) | 3 << 16); /* STOP, after a read with NACK */
    i2c_idle();
    if (bus_down) put("i2c: bus free\r\n");
    bus_down = 0;
    return result;
}

/* ---- FRAM FM24CL64B --------------------------------------------------------- */

#define FRAM 0x50

static int fram(uint32_t at, void *data, uint32_t count, int read) {
    uint8_t head[2] = {at >> 8, at};
    return i2c_transfer(FRAM, head, 2, data, count, read);
}

/* What has to survive a reset. */
struct settings {
    uint32_t magic, starts;
    uint32_t khz;     /* carrier of the beacon */
    uint16_t period;  /* rounds of 100 ms from beacon to beacon */
    uint16_t crc;
};
#define MAGIC 0x3143424F /* "OBC1" */
#define COPY(n) ((n) * 0x20)

static struct settings settings = {MAGIC, 0, 868100, 20, 0};

#ifdef FIRST
/* As first written: one copy, taken as it is. */
static void load_settings(void) {
    struct settings read;
    if (fram(COPY(0), &read, sizeof read, 1) == OK && read.magic == MAGIC) settings = read;
}

static void store_settings(void) {
    fram(COPY(0), &settings, sizeof settings, 0);
}
#else
/* CRC-16/CCITT of all but the checksum itself. */
static uint16_t crc(const struct settings *s) {
    const uint8_t *byte = (const uint8_t *)s;
    uint16_t sum = 0xFFFF;
    for (uint32_t k = 0; k < sizeof *s - 2; k++) {
        sum ^= byte[k] << 8;
        for (int bit = 0; bit < 8; bit++) sum = sum & 0x8000 ? sum << 1 ^ 0x1021 : sum << 1;
    }
    return sum;
}

static int same(const struct settings *a, const struct settings *b) {
    const uint32_t *x = (const uint32_t *)a, *y = (const uint32_t *)b;
    return x[0] == y[0] && x[1] == y[1] && x[2] == y[2] && x[3] == y[3];
}

static void store_settings(void) {
    settings.crc = crc(&settings);
    for (uint32_t n = 0; n < 3; n++) fram(COPY(n), &settings, sizeof settings, 0);
}

/* Three copies vote. A copy that loses, or whose checksum fails, is written anew. With no good
 * copy at all, what is in RAM stays. A copy that cannot be read is left alone. */
static void load_settings(void) {
    struct settings copy[3];
    int read[3], good[3], best = -1, votes = 0;
    for (uint32_t n = 0; n < 3; n++) {
        read[n] = fram(COPY(n), &copy[n], sizeof copy[n], 1) == OK;
        good[n] = read[n] && copy[n].magic == MAGIC && copy[n].crc == crc(&copy[n]);
    }
    for (int n = 0; n < 3; n++) {
        int count = 0;
        for (int k = 0; k < 3; k++) count += good[n] && good[k] && same(&copy[n], &copy[k]);
        if (count > votes) best = n, votes = count;
    }
    if (best < 0) return;
    settings = copy[best];
    for (uint32_t n = 0; n < 3; n++) {
        if (!read[n] || same(&copy[n], &settings)) continue;
        if (fram(COPY(n), &settings, sizeof settings, 0) != OK) continue;
        begin("fram: copy ");
        add_number(n + 1, 1);
        add(" repaired");
        print();
    }
}
#endif

/* ---- battery ---------------------------------------------------------------- */

static uint32_t convert(uint32_t reference, uint32_t input) {
    ADC_REFCTRL = reference;
    ADC_INPUTCTRL = 0x18 << 8 | input; /* against ground, gain 1 */
    while (ADC_STATUS & 0x80) {}
    uint32_t value = 0;
    /* The first result after a change of reference is not to be used. */
    for (int n = 0; n < 2; n++) {
        ADC_SWTRIG = 2;
        while (!(ADC_INTFLAG & 1)) {}
        value = ADC_RESULT;
    }
    return value;
}

/* The supply falls with the cell, so it is measured first, against the 1.0 V reference. The
 * cell, halved by R5 and R6, is then measured against VDDANA / 1.48. */
static uint32_t battery(void) {
    uint32_t supply = convert(0, 0x1B) * 4000 / 4096; /* a quarter of the supply */
    uint32_t reference = supply * 100 / 148;
    return convert(1, 0) * reference * 2 / 4096;
}

/* ---- magnetometer LIS3MDL ---------------------------------------------------- */

#define MAG 0x1E

static int mag_state; /* 0 to be set up, 1 in use, -1 left out */
static int16_t field[3]; /* milligauss */

static int mag(uint8_t reg, uint8_t *data, uint32_t count, int read) {
    int result = i2c_transfer(MAG, &reg, 1, data, count, read);
    if (result == NACK) {
        put("mag: no answer, left out\r\n");
        mag_state = -1;
    }
    return result;
}

static void measure_field(void) {
    if (mag_state == 0) {
        /* 10 Hz, high performance in X, Y and Z, continuous, +-4 gauss. */
        uint8_t setup[4] = {0x70, 0x00, 0x00, 0x0C};
        uint8_t id = 0;
        if (mag(0x0F, &id, 1, 1) == OK && id == 0x3D && mag(0xA0, setup, 4, 0) == OK) mag_state = 1;
    }
    if (mag_state != 1) return;
    uint8_t raw[6];
    if (mag(0xA8, raw, 6, 1) != OK) return; /* bit 7: the address counts up */
    for (int k = 0; k < 3; k++)
        field[k] = (int16_t)(raw[2 * k] | raw[2 * k + 1] << 8) * 1000 / 6842;
}

/* ---- radio RFM95W ------------------------------------------------------------ */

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

/* LoRa, SF7, 125 kHz, 4/5, header and CRC, +17 dBm on PA_BOOST. The reset pulse also stops
 * a transmission that a reset of this chip left running. */
static void radio_init(void) {
    PORT_OUTCLR = PIN(RF_RST);
    delay(1);
    PORT_OUTSET = PIN(RF_RST);
    delay(10);
    if (radio(0x42, 0) != 0x12) put("radio: no answer\r\n");
    radio_write(0x01, 0x00); /* sleep, then the LoRa bit */
    radio_write(0x01, 0x80);
    radio_write(0x09, 0x8F);
    radio_write(0x1D, 0x72);
    radio_write(0x1E, 0x74);
    radio_write(0x40, 0x40); /* DIO0 tells when a packet is out */
}

static void send(const char *text, uint32_t count) {
    /* FRF = f * 2^19 / 32 MHz */
    uint32_t frf = settings.khz * 2048 / 125;
    radio_write(0x01, 0x81); /* standby */
    radio_write(0x06, frf >> 16);
    radio_write(0x07, frf >> 8);
    radio_write(0x08, frf);
    radio_write(0x0D, 0);
    for (uint32_t k = 0; k < count; k++) radio_write(0x00, text[k]);
    radio_write(0x22, count);
    radio_write(0x12, 0xFF);
    PORT_OUTSET = PIN(LED);
    radio_write(0x01, 0x83);
    for (uint32_t from = ms; !(PORT_IN & PIN(RF_DIO0)) && ms - from < 200;) __asm__("wfi");
    PORT_OUTCLR = PIN(LED);
    radio_write(0x12, 0xFF);
    radio_write(0x01, 0x80); /* sleep */
}

/* ---- safe mode --------------------------------------------------------------- */

static int safe;

#ifdef FIRST
/* As first written: the radio sends whatever the cell holds. */
static void watch_battery(uint32_t millivolts) { (void)millivolts; }
#else
/* Below 3.45 V nothing is sent; sending starts again above 3.6 V. */
static void watch_battery(uint32_t millivolts) {
    if (safe ? millivolts <= 3600 : millivolts >= 3450) return;
    safe = !safe;
    begin(safe ? "obc: safe mode, battery " : "obc: normal mode, battery ");
    add_volts(millivolts);
    print();
}
#endif

/* ---- start and rounds -------------------------------------------------------- */

static void setup(void) {
    SYSCTRL_OSC8M &= ~(3u << 8); /* 8 MHz, undivided */
    STK_LOAD = 8000 - 1;
    STK_CTRL = 7;

    PORT_OUTSET = PIN(NSS) | PIN(RF_RST);
    PORT_DIRSET = PIN(LED) | PIN(WDI) | PIN(NSS) | PIN(RF_RST);
    PINCFG(0, RF_DIO0) = 2; /* INEN */

    PM_APBCMASK |= 1 << 3 | 1 << 5 | 1 << 7 | 1 << 16; /* SERCOM1, 3, 5 and the ADC */
    static const uint8_t clocked[] = {21, 23, 25, 30};
    for (uint32_t k = 0; k < sizeof clocked; k++) {
        GCLK_CLKCTRL = 1 << 14 | clocked[k];
        while (GCLK_STATUS & 0x80) {}
    }

    UART_CTRLA = 1 << 30 | 3 << 20 | 1 << 16 | 1 << 2; /* LSB first, RX pad 3, TX pad 2 */
    UART_CTRLB = 1 << 17 | 1 << 16;
    UART_BAUD = 50436; /* 115200 at 8 MHz */
    UART_CTRLA |= 2;
    while (UART_SYNCBUSY & 2) {}
    PMUX(1, 22) = 3 | 3 << 4; /* PB22 and PB23, function D */
    PINCFG(1, 22) = 1;
    PINCFG(1, 23) = 3;

    SPI_CTRLA = 3 << 20 | 3 << 2; /* master, in on pad 3, out on pads 0 and 1 */
    SPI_CTRLB = 1 << 17;
    SPI_BAUD = 3; /* 1 MHz */
    SPI_CTRLA |= 2;
    while (SPI_SYNCBUSY & 2) {}
    for (uint32_t pin = 16; pin < 20; pin++) {
        if (pin == NSS) continue;
        PMUX(0, pin) = (PMUX(0, pin) & ~(15 << 4 * (pin & 1))) | 2 << 4 * (pin & 1); /* C */
        PINCFG(0, pin) = 3;
    }

    i2c_init();

    uint32_t linearity = (CALIBRATION0 >> 27 | CALIBRATION1 << 5) & 0xFF;
    ADC_CALIB = (CALIBRATION1 >> 3 & 7) << 8 | linearity;
    PMUX(0, 2) = 1; /* PA02, function B: AIN0 */
    PINCFG(0, 2) = 1;
    ADC_SAMPCTRL = 5;
    ADC_CTRLB = 0; /* 8 MHz / 4, 12 bits */
    ADC_CTRLA = 2;
    while (ADC_STATUS & 0x80) {}

    /* Brown-out reset at 2.77 V (level 39), above the 2.7 V that the FRAM needs. */
    SYSCTRL_BOD33 = 0;
    while (!(SYSCTRL_PCLKSR & 1 << 11)) {}
    SYSCTRL_BOD33 = 39 << 16 | 1 << 3 | 1 << 2; /* reset, with hysteresis */
    SYSCTRL_BOD33 |= 1 << 1;
}

/* On this board only the WDO of U4 drives RESET (and a debugger at J5, which reads the same). */
static const char *cause_of(uint32_t cause) {
    if (cause & 0x04) return "brown-out";
    if (cause & 0x10) return "watchdog";
    if (cause & 0x20) return "internal watchdog";
    if (cause & 0x40) return "software";
    return "power on";
}

int main(void) {
    uint32_t cause = PM_RCAUSE;
    setup();
    delay(2); /* the FRAM answers 1 ms after its supply is back */

    load_settings();
    settings.starts++;
    store_settings();
    begin("obc: start ");
    add_number(settings.starts, 1);
    add(", cause ");
    add(cause_of(cause));
    print();
    radio_init();

    uint32_t next = ms, round = 0, records = 0, beacon_in = 5, volts = 0;
    for (;;) {
        while ((int32_t)(ms - next) < 0) __asm__("wfi");
        next += 100;

        load_settings();
        volts = battery();
        watch_battery(volts);
        measure_field();

        if (++round % 10 == 0) { /* a record each second, in a ring of 64 */
            uint16_t record[8] = {settings.starts, round, volts, field[0], field[1], field[2]};
            fram(0x100 + records++ % 64 * sizeof record, record, sizeof record, 0);
        }

        if (--beacon_in == 0) {
            beacon_in = settings.period;
            if (!safe) {
                begin("beacon: start ");
                add_number(settings.starts, 1);
                add(", ");
                add_volts(volts);
                add(", field ");
                for (int k = 0; k < 3; k++) {
                    if (k) add(" ");
                    add_number(field[k], 1);
                }
                add(" mG");
                print();
                send(line, length);
            }
        }

        PORT_OUTTGL = PIN(WDI); /* the whole round has run */
    }
}
