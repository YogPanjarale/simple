// Brake unit: RP2040 with an MCP2515 (16 MHz) on SPI0.
// GPIO0 text, GPIO14 wheel sensor (48 teeth), GPIO15 brake valve,
// GPIO16 to 19 SPI, GPIO26 pedal.
#include "hardware/adc.h"
#include "hardware/pwm.h"
#include "hardware/spi.h"
#include "hardware/sync.h"
#include "hardware/watchdog.h"
#include "pico/stdlib.h"
#include <stdio.h>
#include "../car.h"

enum { SENSOR = 14, VALVE = 15, MISO = 16, CS = 17, SCK = 18, MOSI = 19 };

// ---- MCP2515 ---------------------------------------------------------------

enum { CNF3 = 0x28, CANCTRL = 0x0f, CANSTAT = 0x0e, TXB0CTRL = 0x30 };

static void xfer(const uint8_t *out, uint8_t *in, int n)
{
    gpio_put(CS, 0);
    if (in) {
        spi_write_read_blocking(spi0, out, in, n);
    } else {
        spi_write_blocking(spi0, out, n);
    }
    gpio_put(CS, 1);
}
static uint8_t rd(uint8_t a)
{
    uint8_t o[3] = {3, a, 0}, i[3];
    xfer(o, i, 3);
    return i[2];
}
static void wr(uint8_t a, uint8_t v)
{
    uint8_t o[3] = {2, a, v};
    xfer(o, NULL, 3);
}
static bool can_start(void)
{
    uint8_t reset = 0xc0;
    xfer(&reset, NULL, 1);
    sleep_ms(1);
    if ((rd(CANSTAT) & 0xe0) != 0x80) {
        return false;
    }
    // 500 kbit/s from 16 MHz: 16 quanta, 1 + 5 + 6 + 4, read at 75 %.
    uint8_t cnf[5] = {2, CNF3, 3, 0xac, 0};
    xfer(cnf, NULL, 5);
    wr(CANCTRL, 0);
    for (int i = 0; i < 10; i++) {
        if (!(rd(CANSTAT) & 0xe0)) {
            return true;
        }
        sleep_ms(1);
    }
    return false;
}
// The higher buffer goes first. False while its last message still waits.
static bool send(int buffer, uint32_t id, const uint8_t *d, int n)
{
    uint8_t ctrl = TXB0CTRL + 0x10 * buffer;
    if (rd(ctrl) & 8) {
        return false;
    }
    uint8_t o[14] = {2, ctrl + 1, id >> 3, id << 5, 0, 0, n};
    for (int i = 0; i < n; i++) {
        o[7 + i] = d[i];
    }
    xfer(o, NULL, 7 + n);
    uint8_t rts = 0x80 | 1 << buffer;
    xfer(&rts, NULL, 1);
    return true;
}

// ---- wheel -----------------------------------------------------------------

static volatile uint32_t last, period;

static void tooth(uint gpio, uint32_t events)
{
    uint32_t t = time_us_32();
    period = t - last;
    last = t;
}
// 0.1 km/h. A tooth is 2 pi 0.3 m / 48 = 39.27 mm.
static int wheel_speed(void)
{
    uint32_t irq = save_and_disable_interrupts();
    uint32_t p = period, since = time_us_32() - last;
    restore_interrupts(irq);
    // The next tooth is late: the wheel is slower than the last one said.
    if (since > p) {
        p = since;
    }
    return p == 0 || p > 200000 ? 0 : 1413700 / p;
}

int main(void)
{
    stdio_init_all();
    spi_init(spi0, 8000000);
    gpio_set_function(MISO, GPIO_FUNC_SPI);
    gpio_set_function(SCK, GPIO_FUNC_SPI);
    gpio_set_function(MOSI, GPIO_FUNC_SPI);
    gpio_init(CS);
    gpio_put(CS, 1);
    gpio_set_dir(CS, GPIO_OUT);
    gpio_init(SENSOR);
    gpio_set_irq_enabled_with_callback(SENSOR, GPIO_IRQ_EDGE_FALL, true, tooth);
    adc_init();
    adc_gpio_init(26);
    adc_select_input(0);
    // The valve: 1 kHz, 0 to 1000.
    gpio_set_function(VALVE, GPIO_FUNC_PWM);
    uint slice = pwm_gpio_to_slice_num(VALVE);
    pwm_set_clkdiv(slice, 125);
    pwm_set_wrap(slice, 999);
    pwm_set_gpio_level(VALVE, 0);
    pwm_set_enabled(slice, true);

    printf("brake unit up\n");
    if (!can_start()) {
        printf("no answer from the CAN controller\n");
    }
    watchdog_enable(100, true);

    int car = 0;      // speed the car has at least, 0.1 km/h
    int press = 0;    // share of the demand that reaches the brake, 0 to 1000
    int top = 1000;   // the share at which the wheel last began to lock
    int before = 0;   // wheel speed one step ago
    bool letting = false;
    int silent = 0;   // steps without a tooth that cannot be explained
    bool broken = false;
    uint8_t n = 0, flags = 0;
    uint32_t step = 0;
    absolute_time_t next = get_absolute_time();
    for (;;) {
        next = delayed_by_ms(next, 5);
#ifdef FLOOD
        // As it was first written: tell the others about a broken sensor, and
        // do it whenever there is time.
        while (!time_reached(next)) {
            if (broken) {
                uint8_t f = FAULT_WHEEL_SENSOR;
                send(1, ID_FAULT, &f, 1);
                send(2, ID_FAULT, &f, 1);
            }
        }
#else
        sleep_until(next);
#endif
        watchdog_update();
        step++;

        int wheel = wheel_speed();
        // No road stops a car faster than 1 g: 0.18 km/h in 5 ms.
        car = wheel > car - 2 ? wheel : car - 2;
        int p = ((int)adc_read() - 410) * 1000 / (3686 - 410);
        p = p < 0 ? 0 : p > 1000 ? 1000 : p;

        flags = 0;
        if (p > 20) {
            flags |= BRAKE_PRESSED;
            // More than 14 % slip: let go, a fifth at a time, until the wheel
            // gains speed. Below 9 %: back to a little less than what locked
            // it, and slowly on from there.
            int slip = car > 0 ? (car - wheel) * 100 / car : 0;
            if (!broken && car > 70 && slip > 14) {
                if (!letting) {
                    letting = true;
                    top = press;
                }
                if (wheel <= before) {
                    press = press * 4 / 5;
                }
                flags |= BRAKE_ABS;
            } else if (slip < 9 || broken || car <= 70) {
                if (letting) {
                    letting = false;
                    press = press > top * 85 / 100 ? press : top * 85 / 100;
                } else if (broken || car <= 70) {
                    press = press < 960 ? press + 40 : 1000;
                } else {
                    press = press < 996 ? press + 4 : 1000;
                }
            }
        } else {
            press = 1000;
            letting = false;
        }
        before = wheel;
        pwm_set_gpio_level(VALVE, p * press / 1000);

        // Fast a moment ago, no brake (or an open one), and no teeth at all.
        silent = car > 150 && wheel < 10 && (p <= 20 || press < 100) ? silent + 1 : 0;
        if (silent > 20 && !broken) {
            broken = true;
            printf("wheel sensor gives no pulses, ABS off\n");
        }
        if (broken && wheel > 50) {
            broken = false;
            printf("wheel sensor back\n");
        }
        if (step % 2 == 0) {
            uint8_t d[4] = {wheel, wheel >> 8, flags, n++};
            send(0, ID_BRAKE, d, 4);
        }
#ifndef FLOOD
        if (broken && step % 20 == 1) {
            uint8_t f = FAULT_WHEEL_SENSOR;
            send(1, ID_FAULT, &f, 1);
        }
#endif
    }
}
