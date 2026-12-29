// A code lock: the keypad takes 1234 and #, the servo opens the door for five seconds.
#include <stdio.h>
#include <string.h>
#include "driver/gpio.h"
#include "driver/ledc.h"
#include "esp_rom_sys.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define CODE "1234"
#define SERVO 21
#define TEXT 1 // high for a letter, low for a command
#define ENABLE 2

static const int rows[4] = { 18, 17, 16, 15 }, columns[4] = { 7, 6, 5, 4 };
static const int data[4] = { 42, 41, 40, 39 }; // D4 to D7 of the display
static const char keys[4][5] = { "123A", "456B", "789C", "*0#D" };

// The display takes what is on its four data lines when ENABLE falls.
static void lcd_half(int bits)
{
    for (int i = 0; i < 4; i++) {
        gpio_set_level(data[i], bits >> i & 1);
    }
    gpio_set_level(ENABLE, 1);
    esp_rom_delay_us(1);
    gpio_set_level(ENABLE, 0);
    esp_rom_delay_us(1);
}

static void lcd_send(uint8_t value, bool text)
{
    gpio_set_level(TEXT, text);
    lcd_half(value >> 4);
    lcd_half(value & 15);
    esp_rom_delay_us(50);
}

static void lcd_line(int line, const char *text)
{
    char padded[17];
    snprintf(padded, sizeof padded, "%-16s", text);
    lcd_send(line ? 0xc0 : 0x80, false);
    for (int i = 0; i < 16; i++) {
        lcd_send(padded[i], true);
    }
}

static void lcd_start(void)
{
    const int pins[] = { TEXT, ENABLE, data[0], data[1], data[2], data[3] };
    for (int i = 0; i < 6; i++) {
        gpio_reset_pin(pins[i]);
        gpio_set_direction(pins[i], GPIO_MODE_OUTPUT);
        gpio_set_level(pins[i], 0);
    }
    vTaskDelay(pdMS_TO_TICKS(50));
    // Three times "eight lines", then "four lines": it finds its way from any state.
    static const uint8_t wake[] = { 3, 3, 3, 2 };
    for (int i = 0; i < 4; i++) {
        lcd_half(wake[i]);
        vTaskDelay(pdMS_TO_TICKS(10));
    }
    lcd_send(0x28, false); // two lines
    lcd_send(0x0c, false); // on, no cursor
    lcd_send(0x06, false); // write to the right
    lcd_send(0x01, false); // clear
    vTaskDelay(pdMS_TO_TICKS(10));
}

static void servo_start(void)
{
    ledc_timer_config_t timer = { .speed_mode = LEDC_LOW_SPEED_MODE, .duty_resolution = LEDC_TIMER_14_BIT, .timer_num = LEDC_TIMER_0, .freq_hz = 50, .clk_cfg = LEDC_AUTO_CLK };
    ESP_ERROR_CHECK(ledc_timer_config(&timer));
    ledc_channel_config_t channel = { .gpio_num = SERVO, .speed_mode = LEDC_LOW_SPEED_MODE, .channel = LEDC_CHANNEL_0, .timer_sel = LEDC_TIMER_0 };
    ESP_ERROR_CHECK(ledc_channel_config(&channel));
}

static void servo_turn(int degrees)
{
    int us = 500 + degrees * 1900 / 180;
    ledc_set_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0, us * 16384 / 20000);
    ledc_update_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0);
}

// One row after the other is pulled low; a held key pulls its column along.
static char keypad_read(void)
{
    char found = 0;
    for (int r = 0; r < 4; r++) {
        gpio_set_level(rows[r], 0);
        esp_rom_delay_us(20);
        for (int c = 0; c < 4; c++) {
            if (!gpio_get_level(columns[c])) {
                found = keys[r][c];
            }
        }
        gpio_set_level(rows[r], 1);
    }
    return found;
}

void app_main(void)
{
    for (int i = 0; i < 4; i++) {
        gpio_reset_pin(rows[i]);
        gpio_set_direction(rows[i], GPIO_MODE_OUTPUT_OD);
        gpio_set_level(rows[i], 1);
        gpio_reset_pin(columns[i]);
        gpio_set_direction(columns[i], GPIO_MODE_INPUT);
        gpio_set_pull_mode(columns[i], GPIO_PULLUP_ONLY);
    }
    servo_start();
    servo_turn(0);
    lcd_start();
    lcd_line(0, "Enter the code");
    printf("locked, the code is " CODE " and then #\n");

    char typed[5] = "", last = 0;
    int message = 0; // the time a message still stays, in steps of 20 ms
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(20));
        if (message && --message == 0) {
            servo_turn(0);
            lcd_line(0, "Enter the code");
            lcd_line(1, "");
            printf("locked\n");
        }
        char key = keypad_read();
        bool pressed = key && key != last;
        last = key;
        if (!pressed || message) {
            continue;
        }
        size_t length = strlen(typed);
        if (key == '#') {
            bool right = strcmp(typed, CODE) == 0;
            servo_turn(right ? 90 : 0);
            lcd_line(0, right ? "Open" : "Wrong code");
            lcd_line(1, "");
            printf("%s\n", right ? "open" : "wrong code");
            message = right ? 250 : 75;
            typed[0] = 0;
        } else if (key == '*') {
            typed[0] = 0;
            lcd_line(1, "");
        } else if (length < 4) {
            typed[length] = key;
            typed[length + 1] = 0;
            lcd_line(1, &"****"[3 - length]);
            printf("key %c\n", key);
        }
    }
}
