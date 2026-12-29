// A parking sensor: the closer the wall, the redder the light and the faster the beeps.
#include <stdio.h>
#include <stdlib.h>
#include "driver/gpio.h"
#include "driver/ledc.h"
#include "esp_rom_sys.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define TRIGGER 0
#define ECHO 3
#define RED 7
#define YELLOW 6
#define GREEN 5
#define BUZZER 4

static volatile int64_t rose;
static volatile int echo_us;

static void echo_changed(void *unused)
{
    int64_t now = esp_timer_get_time();
    if (gpio_get_level(ECHO)) {
        rose = now;
    } else {
        echo_us = now - rose;
    }
}

static void beep(bool on)
{
    ledc_set_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0, on ? 512 : 0);
    ledc_update_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0);
}

void app_main(void)
{
    static const int outputs[] = { TRIGGER, RED, YELLOW, GREEN };
    for (int i = 0; i < 4; i++) {
        gpio_reset_pin(outputs[i]);
        gpio_set_direction(outputs[i], GPIO_MODE_OUTPUT);
    }
    gpio_config_t input = { .pin_bit_mask = 1ULL << ECHO, .mode = GPIO_MODE_INPUT, .intr_type = GPIO_INTR_ANYEDGE };
    ESP_ERROR_CHECK(gpio_config(&input));
    ESP_ERROR_CHECK(gpio_install_isr_service(0));
    ESP_ERROR_CHECK(gpio_isr_handler_add(ECHO, echo_changed, NULL));
    ledc_timer_config_t timer = { .speed_mode = LEDC_LOW_SPEED_MODE, .duty_resolution = LEDC_TIMER_10_BIT, .timer_num = LEDC_TIMER_0, .freq_hz = 2000, .clk_cfg = LEDC_AUTO_CLK };
    ESP_ERROR_CHECK(ledc_timer_config(&timer));
    ledc_channel_config_t channel = { .gpio_num = BUZZER, .speed_mode = LEDC_LOW_SPEED_MODE, .channel = LEDC_CHANNEL_0, .timer_sel = LEDC_TIMER_0 };
    ESP_ERROR_CHECK(ledc_channel_config(&channel));

    int told = -10;
    for (int step = 0;; step++) {
        echo_us = 0;
        gpio_set_level(TRIGGER, 1);
        esp_rom_delay_us(10);
        gpio_set_level(TRIGGER, 0);
        vTaskDelay(pdMS_TO_TICKS(50));

        // Sound goes there and back at 343 m/s; without an echo nothing is near.
        int cm = echo_us ? echo_us * 343 / 20000 : 400;
        gpio_set_level(RED, cm < 30);
        gpio_set_level(YELLOW, cm >= 30 && cm < 80);
        gpio_set_level(GREEN, cm >= 80);
        // Silent from 80 cm on, a steady tone below 10 cm.
        int pause = cm / 10;
        beep(cm < 10 || (cm < 80 && step % (2 * pause) < pause));
        if (abs(cm - told) > 1) {
            printf("%d cm, %s\n", cm, cm < 30 ? "stop" : cm < 80 ? "slowly" : "free");
            told = cm;
        }
    }
}
