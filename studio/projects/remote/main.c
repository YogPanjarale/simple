// Remote and motor: the keys of an infrared remote turn a stepper motor by quarter turns.
#include <stdio.h>
#include "driver/gpio.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"

#define INFRARED 0
#define STEP 5
#define DIRECTION 4
// Full steps of a quarter turn of a motor with 200 steps.
#define QUARTER 50
// Commands of the keys, as the remote sends them.
enum { PREVIOUS = 224, NEXT = 144, ZERO = 104 };

static QueueHandle_t keys;
static esp_timer_handle_t stepping;
static volatile int position, target;

// NEC frames: the time from one falling edge to the next says what was sent. 13.5 ms starts
// a frame, 1.125 ms is a 0 and 2.25 ms a 1; bytes come with the lowest bit first.
static void edge(void *unused)
{
    static int64_t last;
    static uint32_t word;
    static int count = -1;
    int64_t now = esp_timer_get_time(), gap = now - last;
    last = now;
    if (gap > 13000 && gap < 14000) {
        word = 0;
        count = 0;
    } else if (count >= 0 && gap > 900 && gap < 2500) {
        word |= (uint32_t)(gap > 1700) << count;
        if (++count == 32) {
            count = -1;
            // The command and its complement must agree.
            uint8_t command = word >> 16, inverse = word >> 24;
            if (command == (uint8_t)~inverse) {
                xQueueSendFromISR(keys, &command, NULL);
            }
        }
    } else {
        count = -1;
    }
}

// One step towards the target; the timer rests when the motor is there.
static void step(void *unused)
{
    if (position == target) {
        esp_timer_stop(stepping);
        printf("at %d degrees\n", position * 90 / QUARTER);
        return;
    }
    int forward = target > position;
    gpio_set_level(DIRECTION, forward);
    gpio_set_level(STEP, 1);
    position += forward ? 1 : -1;
    gpio_set_level(STEP, 0);
}

void app_main(void)
{
    // Low from the first moment: gpio_reset_pin would pull the pin up, and the driver counts
    // every rise as a step.
    gpio_config_t driver = { .pin_bit_mask = 1 << STEP | 1 << DIRECTION, .mode = GPIO_MODE_OUTPUT };
    ESP_ERROR_CHECK(gpio_config(&driver));
    keys = xQueueCreate(4, 1);
    esp_timer_create_args_t timer = { .callback = step, .name = "step" };
    ESP_ERROR_CHECK(esp_timer_create(&timer, &stepping));

    gpio_config_t receiver = { .pin_bit_mask = 1 << INFRARED, .mode = GPIO_MODE_INPUT, .pull_up_en = 1, .intr_type = GPIO_INTR_NEGEDGE };
    ESP_ERROR_CHECK(gpio_config(&receiver));
    ESP_ERROR_CHECK(gpio_install_isr_service(0));
    ESP_ERROR_CHECK(gpio_isr_handler_add(INFRARED, edge, NULL));
    printf("keys: previous turns left, next turns right, 0 goes home\n");

    for (;;) {
        uint8_t command;
        xQueueReceive(keys, &command, portMAX_DELAY);
        if (command == PREVIOUS) {
            target -= QUARTER;
            printf("left\n");
        } else if (command == NEXT) {
            target += QUARTER;
            printf("right\n");
        } else if (command == ZERO) {
            target = 0;
            printf("home\n");
        } else {
            printf("key %u does nothing\n", command);
            continue;
        }
        // 4 ms a step: slow enough for the motor to follow from rest.
        if (!esp_timer_is_active(stepping)) {
            ESP_ERROR_CHECK(esp_timer_start_periodic(stepping, 4000));
        }
    }
}
