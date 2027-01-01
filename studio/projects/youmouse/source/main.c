/* Micromouse on a Raspberry Pi Pico (RP2040): five VL53L0X distance sensors, two AS5600 wheel
 * angle sensors, an MPU6050 gyro, a DRV8833 motor driver, two LEDs and a buzzer. No SDK and no
 * library. Built with arm/programs/start.c and the link.ld of the RP2040 test programs.
 * Clocks: the 12 MHz crystal drives clk_ref, clk_sys and clk_peri; no PLL.
 * Register names and addresses: RP2040 datasheet, sections 2.3 (SIO), 2.14 (resets), 2.15
 * (clocks), 2.16 (crystal), 2.19 (GPIO and pads), 4.3 (I2C), 4.5 (PWM), 4.6 (timer) and
 * 4.7 (watchdog tick). */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define RESETS_RESET REG(0x4000C000)
#define RESETS_DONE REG(0x4000C008)
#define CLK_REF_CTRL REG(0x40008030)
#define CLK_SYS_CTRL REG(0x4000803C)
#define CLK_PERI_CTRL REG(0x40008048)
#define XOSC_CTRL REG(0x40024000)
#define XOSC_STATUS REG(0x40024004)
#define XOSC_STARTUP REG(0x4002400C)
#define WATCHDOG_TICK REG(0x4005802C)
#define TIMERAWL REG(0x40054028)
#define FUNCSEL(pin) REG(0x40014004 + 8 * (pin))
#define PAD(pin) REG(0x4001C004 + 4 * (pin))
#define SIO_OUT_SET REG(0xD0000014)
#define SIO_OUT_CLR REG(0xD0000018)
#define SIO_OE_SET REG(0xD0000024)
#define PWM(slice, offset) REG(0x40050000 + 0x14 * (slice) + (offset))
#define I2C(bus, offset) REG(0x40044000 + 0x4000 * (bus) + (offset))

enum { FUNC_I2C = 3, FUNC_PWM = 4, FUNC_SIO = 5 };
enum { LED1 = 13, LED2 = 14, BUZZ = 16, XSHUT = 17, IN1 = 28, IN2 = 27, IN3 = 26, IN4 = 22 };
/* The sensors on J1 to J5: left, front left, front, front right, right. */
enum { LEFT, FRONT_LEFT, FRONT, FRONT_RIGHT, RIGHT, RANGERS };

#define TOP 599            /* 12 MHz / 600 = 20 kHz */
#define FAR 2000           /* mm, nothing seen */
#define WALL 80            /* mm, stop and turn */
#define SIDE 90            /* mm, wanted distance to a single side wall */
#define CRUISE 200         /* wheel encoder counts in 20 ms */
#define SPIN 100

static uint32_t now(void) { return TIMERAWL; }
static void pause_us(uint32_t us) { for (uint32_t from = now(); now() - from < us;) {} }
static void pin(int n, int high) { if (high) SIO_OUT_SET = 1u << n; else SIO_OUT_CLR = 1u << n; }

/* The second stage, as in the screen test program of the RP2040 model. */
__attribute__((section(".boot2"), used)) static const uint32_t boot2[64] = {
    0x20004B0A, 0x20046098, 0x48096158, 0x48096018, 0x505821F4, 0x60582000,
    0x60982001, 0x49074806, 0xC8066008, 0x8808F381, 0x00004710, 0x18000000,
    0x001F0300, 0x03000218, 0x10000100, 0xE000ED08,
    [63] = 0xBC682160,
};

/* One transfer: `out` bytes written, then `in` bytes read after a repeated start. Every wait
 * ends after 2 ms. Answers 0 if the device did not answer. */
static int i2c(int bus, int address, const uint8_t *send, int out, uint8_t *got, int in) {
    I2C(bus, 0x6C) = 0;                       /* IC_ENABLE: the address is set while off */
    I2C(bus, 0x04) = address;                 /* IC_TAR */
    I2C(bus, 0x6C) = 1;
    (void)I2C(bus, 0x54);                     /* IC_CLR_TX_ABRT */
    (void)I2C(bus, 0x60);                     /* IC_CLR_STOP_DET */
    for (int i = 0; i < out; i++)
        I2C(bus, 0x10) = send[i] | (in == 0 && i == out - 1 ? 1u << 9 : 0);
    for (int i = 0; i < in; i++)              /* read, restart before the first, stop after the last */
        I2C(bus, 0x10) = 1u << 8 | (i == 0 ? 1u << 10 : 0) | (i == in - 1 ? 1u << 9 : 0);
    uint32_t from = now();
    while (!(I2C(bus, 0x34) & 1 << 9))        /* IC_RAW_INTR_STAT: stop seen */
        if (now() - from > 2000) return 0;
    if (I2C(bus, 0x34) & 1 << 6) return 0;    /* not acknowledged */
    for (int i = 0; i < in; i++) {
        while (!I2C(bus, 0x78))               /* IC_RXFLR */
            if (now() - from > 2000) return 0;
        got[i] = I2C(bus, 0x10);
    }
    return 1;
}

static int write_reg(int bus, int address, int reg, int value) {
    uint8_t bytes[2] = {reg, value};
    return i2c(bus, address, bytes, 2, 0, 0);
}

static int read_reg(int bus, int address, int reg, uint8_t *got, int count) {
    uint8_t first = reg;
    return i2c(bus, address, &first, 1, got, count);
}

static void i2c_start(int bus, int sda) {
    for (int n = sda; n < sda + 2; n++) {
        PAD(n) = 0x5A;                        /* input on, 4 mA, pull-up, Schmitt trigger */
        FUNCSEL(n) = FUNC_I2C;
    }
    I2C(bus, 0x6C) = 0;
    I2C(bus, 0x00) = 0x165;                   /* IC_CON: master, fast mode, restart */
    I2C(bus, 0x1C) = 12;                      /* SCL high and low counts for 400 kHz */
    I2C(bus, 0x20) = 18;
}

/* VL53L0X, single shot ranging only. ST's full start-up and tuning sequence (its API: reference
 * SPADs, calibration, timing budget) is left out. */
static uint16_t mm[RANGERS];
static int skip[RANGERS], found;

static void range_start(void) {
    for (int i = 0; i < RANGERS; i++) {
        SIO_OE_SET = 1u << (XSHUT + i);
        pin(XSHUT + i, 0);
        FUNCSEL(XSHUT + i) = FUNC_SIO;
    }
    pause_us(5000);
    for (int i = 0; i < RANGERS; i++) {       /* one after another off the shared address */
        pin(XSHUT + i, 1);
        pause_us(3000);
        if (write_reg(0, 0x29, 0x8A, 0x30 + i)) found |= 1 << i;
        mm[i] = FAR;
    }
    for (int i = 0; i < RANGERS; i++) write_reg(0, 0x30 + i, 0x00, 0x01);
}

static void range_poll(void) {
    for (int i = 0; i < RANGERS; i++) {
        uint8_t ready, result[12];
        if (!(found & 1 << i) || !read_reg(0, 0x30 + i, 0x13, &ready, 1) || !(ready & 7)) continue;
        if (read_reg(0, 0x30 + i, 0x14, result, 12)) {
            int good = (result[0] >> 3 & 15) == 11;
            if (skip[i]) skip[i]--;           /* measured while the robot was turning */
            else mm[i] = good ? result[10] << 8 | result[11] : FAR;
        }
        write_reg(0, 0x30 + i, 0x0B, 0x01);
        write_reg(0, 0x30 + i, 0x00, 0x01);
    }
}

/* PWM: GP28 slice 6 A, GP27 slice 5 B, GP26 slice 5 A, GP22 slice 3 A, GP16 slice 0 A. */
static void level(int n, uint32_t value) {
    int slice = n >> 1 & 7, shift = n & 1 ? 16 : 0;
    PWM(slice, 0x0C) = (PWM(slice, 0x0C) & ~(0xFFFFu << shift)) | value << shift;
}

static void pwm_start(int n, uint32_t top) {
    int slice = n >> 1 & 7;
    level(n, 0);
    PWM(slice, 0x10) = top;
    PWM(slice, 0x00) = 1;
    FUNCSEL(n) = FUNC_PWM;
}

/* Forward with a positive value, in slow decay: one input stays high and the other is pulsed low
 * for the part of the period that drives (DRV8833 data sheet, table 2). Both low: coasting. */
static void motor(int forward, int backward, int duty) {
    int full = TOP + 1;
    level(forward, duty > 0 ? full : duty < 0 ? full + duty : 0);
    level(backward, duty < 0 ? full : duty > 0 ? full - duty : 0);
}

/* Speed regulation of one wheel by its AS5600, angle of 12 bits. The motor turns 30 times for
 * one turn of the wheel and its magnet. */
struct wheel { int bus, angle, speed, sum, duty; };

static int angle_of(int bus, int last) {
    uint8_t got[2];
    return read_reg(bus, 0x36, 0x0E, got, 2) ? (got[0] << 8 | got[1]) & 0xFFF : last;
}

static int clamp(int value, int limit) {
    return value > limit ? limit : value < -limit ? -limit : value;
}

static void regulate(struct wheel *w, int target) {
    int angle = angle_of(w->bus, w->angle);
    int moved = ((angle - w->angle + 2048) & 0xFFF) - 2048;
    w->angle = angle;
    w->speed = moved;
    if (!target) w->sum = 0;
    else w->sum = clamp(w->sum + (target - moved) / 4, TOP);
    /* About 2 of duty for one count, then the correction of what is measured. */
    w->duty = target ? clamp(2 * target + w->sum + (target - moved) / 2, TOP) : 0;
}

/* The status line. No connector of this board brings out a free pin, so it stays in RAM, where a
 * debugger reads `status`. */
char status[96];
static char line[96];
static int used;

static void text(const char *s) {
    while (*s && used < 94) line[used++] = *s++;
}

static void number(int value) {
    char digits[12];
    int n = 0;
    if (value < 0) { text("-"); value = -value; }
    do digits[n++] = '0' + value % 10; while (value /= 10);
    while (n && used < 94) line[used++] = digits[--n];
}

static void publish(void) {
    for (int i = 0; i < 96; i++) *(volatile char *)&status[i] = i < used ? line[i] : 0;
    used = 0;
}

static void clocks_start(void) {
    XOSC_STARTUP = 47;                        /* about 1 ms */
    XOSC_CTRL = 0xFABAA0;                     /* enable, 1 to 15 MHz */
    while (!(XOSC_STATUS & 1u << 31)) {}
    CLK_REF_CTRL = 2;                         /* the crystal */
    CLK_SYS_CTRL = 0;                         /* clk_ref */
    CLK_PERI_CTRL = 1 << 11;                  /* clk_sys */
    RESETS_RESET = 0;
    while ((RESETS_DONE & 0x1FFFFFF) != 0x1FFFFFF) {}
    WATCHDOG_TICK = 1 << 9 | 12;              /* one microsecond from 12 MHz */
}

int main(void) {
    clocks_start();
    uint32_t started = now();

    SIO_OE_SET = 1u << LED1 | 1u << LED2;
    FUNCSEL(LED1) = FUNC_SIO;
    FUNCSEL(LED2) = FUNC_SIO;
    pwm_start(IN1, TOP);
    pwm_start(IN2, TOP);
    pwm_start(IN3, TOP);
    pwm_start(IN4, TOP);
    pwm_start(BUZZ, 5216);                    /* 2.3 kHz */

    i2c_start(0, 0);                          /* GP0, GP1: ranging sensors and left wheel */
    i2c_start(1, 10);                         /* GP10, GP11: gyro and right wheel */
    range_start();
    write_reg(1, 0x68, 0x6B, 0x00);           /* MPU6050 awake, gyro to 250 degrees a second */
    static struct wheel left = {.bus = 0}, right = {.bus = 1};
    left.angle = angle_of(0, 0);
    right.angle = angle_of(1, 0);

    while (now() - started < 1000000) range_poll();

    int turning = 0, side = 1, ticks = 0, turned = 0, rate = 0, goal_left = 0, goal_right = 0;
    uint32_t last = now(), beep = 0, turn_from = 0;
    for (;;) {
        while (now() - last < 10000) {}
        uint32_t step = now() - last;
        last += step;
        ticks++;

        uint8_t got[2];
        if (read_reg(1, 0x68, 0x47, got, 2)) rate = (int16_t)(got[0] << 8 | got[1]);  /* gyro Z */
        if (ticks % 2 == 0) range_poll();

        if (turning) {
            /* 131 counts for one degree a second: the sum is in thousandths of a degree. */
            turned += (rate < 0 ? -rate : rate) * (int)(step / 100) / 1310;
            if (turned >= 90000 || last - turn_from > 3000000) {
                turning = 0;
                for (int i = 0; i < RANGERS; i++) { mm[i] = FAR; skip[i] = 1; }
            }
        } else if (mm[FRONT] < WALL) {
            turning = 1;
            turned = 0;
            turn_from = beep = last;
            side = mm[LEFT] >= mm[RIGHT] ? 1 : -1;   /* 1 turns left */
            left.sum = right.sum = 0;
        }

        if (turning) {
            goal_left = -side * SPIN;
            goal_right = side * SPIN;
        } else {
            /* Centring: positive means the robot is closer to the right wall, so steer left. */
            int l = mm[LEFT], r = mm[RIGHT], error = 0;
            if (l < 200 && r < 200) error = l - r;
            else if (l < 200) error = 2 * (l - SIDE);
            else if (r < 200) error = 2 * (SIDE - r);
            int steer = clamp(error / 4, 40);
            goal_left = found == 31 ? CRUISE - steer : 0;    /* without all sensors it stays */
            goal_right = found == 31 ? CRUISE + steer : 0;
        }

        if (ticks % 2 == 0) {                 /* every 20 ms */
            regulate(&left, goal_left);
            regulate(&right, goal_right);
            motor(IN1, IN2, left.duty);
            motor(IN3, IN4, right.duty);
        }
        pin(LED1, !turning && goal_left);
        pin(LED2, turning);
        level(BUZZ, beep && last - beep < 100000 ? 2608 : 0);

        if (ticks % 20 == 0) {                /* every 200 ms */
            text(turning ? (side > 0 ? "turn left " : "turn right ") : "drive ");
            for (int i = 0; i < RANGERS; i++) { number(mm[i]); text(" "); }
            text("mm, wheels ");
            number(left.speed);
            text(" ");
            number(right.speed);
            text(", yaw rate ");
            number(rate / 131);
            publish();
        }
    }
}
