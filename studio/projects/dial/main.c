// Dial: a knob sets a number from 0 to 99, and two digits behind a shift register show it.
// The digits take turns, so fast that the eye sees both.
#include <stdio.h>
#include "driver/gpio.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define KNOB_CLK 0
#define KNOB_DT 1
#define KNOB_BUTTON 10
#define DATA 7
#define STORE 6
#define SHIFT 5

static const int digit_pin[2] = { 4, 8 };
static volatile int number = 42;

// Which output of the register lights which segment.
enum { F = 1 << 0, B = 1 << 1, G = 1 << 2, C = 1 << 3, DOT = 1 << 4, D = 1 << 5, E = 1 << 6, A = 1 << 7 };
static const uint8_t segments[10] = {
    A | B | C | D | E | F, B | C, A | B | D | E | G, A | B | C | D | G, B | C | F | G,
    A | C | D | F | G, A | C | D | E | F | G, A | B | C, A | B | C | D | E | F | G, A | B | C | D | F | G,
};

static void send(uint8_t bits)
{
    for (int bit = 7; bit >= 0; bit--) {
        gpio_set_level(DATA, bits >> bit & 1);
        gpio_set_level(SHIFT, 1);
        gpio_set_level(SHIFT, 0);
    }
    gpio_set_level(STORE, 1);
    gpio_set_level(STORE, 0);
}

static void next_digit(void *unused)
{
    static int now;
    // Both dark while the segments change; otherwise one digit shows a little of the other.
    gpio_set_level(digit_pin[now], 1);
    now = !now;
    int value = number;
    if (now == 0 && value < 10) {
        return;
    }
    send(segments[now == 0 ? value / 10 : value % 10]);
    gpio_set_level(digit_pin[now], 0);
}

static void turned(void *unused)
{
    // CLK has just gone low. DT follows it when the knob is turned to the right.
    int next = number + (gpio_get_level(KNOB_DT) ? 1 : -1);
    if (next >= 0 && next <= 99) {
        number = next;
    }
}

void app_main(void)
{
    const int outputs[] = { DATA, STORE, SHIFT, digit_pin[0], digit_pin[1] };
    for (int i = 0; i < 5; i++) {
        gpio_reset_pin(outputs[i]);
        gpio_set_direction(outputs[i], GPIO_MODE_OUTPUT);
    }
    gpio_set_level(digit_pin[0], 1);
    gpio_set_level(digit_pin[1], 1);
    gpio_config_t knob = { .pin_bit_mask = 1 << KNOB_CLK | 1 << KNOB_DT | 1 << KNOB_BUTTON, .mode = GPIO_MODE_INPUT, .pull_up_en = 1 };
    gpio_config(&knob);
    gpio_set_intr_type(KNOB_CLK, GPIO_INTR_NEGEDGE);
    gpio_install_isr_service(0);
    gpio_isr_handler_add(KNOB_CLK, turned, NULL);

    esp_timer_handle_t timer;
    esp_timer_create_args_t digits = { .callback = next_digit, .name = "digits" };
    esp_timer_create(&digits, &timer);
    esp_timer_start_periodic(timer, 3000);

    for (int shown = -1;;) {
        if (!gpio_get_level(KNOB_BUTTON)) {
            number = 0;
        }
        if (number != shown) {
            shown = number;
            printf("%d\n", shown);
        }
        vTaskDelay(pdMS_TO_TICKS(20));
    }
}
