// The three ways to save power: deep sleep until the RTC alarm, dormant on
// the crystal until a pin changes, dormant on the ring oscillator.
#include <stdio.h>
#include "hardware/clocks.h"
#include "hardware/gpio.h"
#include "hardware/pll.h"
#include "hardware/rtc.h"
#include "hardware/structs/rosc.h"
#include "hardware/structs/scb.h"
#include "hardware/sync.h"
#include "hardware/xosc.h"
#include "pico/stdlib.h"

#define WAKE 3
static volatile bool rang;
static void ring(void) { rang = true; }

static void say(const char *s) {
    puts(s);
    uart_default_tx_wait_blocking();
}

// Everything from the 12 MHz crystal, both PLLs off.
static void slow(void) {
    clock_configure(clk_ref, CLOCKS_CLK_REF_CTRL_SRC_VALUE_XOSC_CLKSRC, 0, 12 * MHZ, 12 * MHZ);
    clock_configure(clk_sys, CLOCKS_CLK_SYS_CTRL_SRC_VALUE_CLK_REF, 0, 12 * MHZ, 12 * MHZ);
    clock_stop(clk_usb);
    clock_stop(clk_adc);
    clock_configure(clk_rtc, 0, CLOCKS_CLK_RTC_CTRL_AUXSRC_VALUE_XOSC_CLKSRC, 12 * MHZ, 46875);
    clock_configure(clk_peri, 0, CLOCKS_CLK_PERI_CTRL_AUXSRC_VALUE_CLK_SYS, 12 * MHZ, 12 * MHZ);
    pll_deinit(pll_sys);
    pll_deinit(pll_usb);
    stdio_init_all();
}

int main(void) {
    stdio_init_all();
    say("awake");
    slow();
    rtc_init();
    datetime_t t = {.year = 2024, .month = 2, .day = 28, .dotw = 3, .hour = 23, .min = 59, .sec = 58};
    rtc_set_datetime(&t);
    sleep_us(100);
    datetime_t a = {.year = -1, .month = 2, .day = 29, .dotw = -1, .hour = 0, .min = 0, .sec = 1};
    rtc_set_alarm(&a, ring);
    say("sleep until the alarm");
    uint32_t en0 = clocks_hw->sleep_en0, en1 = clocks_hw->sleep_en1;
    clocks_hw->sleep_en0 = CLOCKS_SLEEP_EN0_CLK_RTC_RTC_BITS;
    clocks_hw->sleep_en1 = 0;
    scb_hw->scr |= M0PLUS_SCR_SLEEPDEEP_BITS;
    while (!rang) __wfi();
    scb_hw->scr &= ~M0PLUS_SCR_SLEEPDEEP_BITS;
    clocks_hw->sleep_en0 = en0;
    clocks_hw->sleep_en1 = en1;
    rtc_get_datetime(&t);
    printf("alarm at %d-%02d-%02d %02d:%02d:%02d\n", t.year, t.month, t.day, t.hour, t.min, t.sec);
    say("crystal dormant");

    gpio_init(WAKE);
    gpio_set_dormant_irq_enabled(WAKE, GPIO_IRQ_EDGE_RISE, true);
    xosc_dormant();
    gpio_acknowledge_irq(WAKE, GPIO_IRQ_EDGE_RISE);
    say("pin woke the crystal");

    // The same on the ring oscillator, with the crystal off.
    clock_configure(clk_ref, CLOCKS_CLK_REF_CTRL_SRC_VALUE_ROSC_CLKSRC_PH, 0, 6500000, 6500000);
    clock_configure(clk_sys, CLOCKS_CLK_SYS_CTRL_SRC_VALUE_CLK_REF, 0, 6500000, 6500000);
    xosc_disable();
    rosc_hw->dormant = ROSC_DORMANT_VALUE_DORMANT;
    while (!(rosc_hw->status & ROSC_STATUS_STABLE_BITS)) {
    }
    gpio_acknowledge_irq(WAKE, GPIO_IRQ_EDGE_RISE);
    gpio_set_dormant_irq_enabled(WAKE, GPIO_IRQ_EDGE_RISE, false);
    clocks_init();
    stdio_init_all();
    say("pin woke the ring oscillator");
    while (1) __wfi();
}
