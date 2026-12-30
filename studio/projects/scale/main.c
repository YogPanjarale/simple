// Kitchen scale: an HX711 reads a load cell, a text display shows grams, a button tares.
#include <math.h>
#include <stdbool.h>
#include <stdio.h>
#include "driver/gpio.h"
#include "esp_rom_sys.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define TEXT 1 // high for a letter, low for a command
#define ENABLE 2
#define DATA 6
#define CLOCK 7
#define TARE 18
// Counts of the converter for a kilogram. A real cell is calibrated with a known weight.
#define PER_KILOGRAM 420

static const int data[4] = { 42, 41, 40, 39 }; // D4 to D7 of the display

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

// One sample of 24 bits; a 25th pulse keeps the gain at 128 for the next one.
static int32_t weigh(void)
{
    static portMUX_TYPE lock = portMUX_INITIALIZER_UNLOCKED;
    // DATA falls when a sample is ready, ten times a second.
    while (gpio_get_level(DATA)) {
        vTaskDelay(pdMS_TO_TICKS(10));
    }
    uint32_t word = 0;
    // A clock that stays high for 60 us switches the converter off.
    portENTER_CRITICAL(&lock);
    for (int i = 0; i < 25; i++) {
        gpio_set_level(CLOCK, 1);
        esp_rom_delay_us(1);
        gpio_set_level(CLOCK, 0);
        esp_rom_delay_us(1);
        if (i < 24) {
            word = word << 1 | gpio_get_level(DATA);
        }
    }
    portEXIT_CRITICAL(&lock);
    return (int32_t)(word << 8) >> 8;
}

void app_main(void)
{
    gpio_reset_pin(CLOCK);
    gpio_set_direction(CLOCK, GPIO_MODE_OUTPUT);
    gpio_reset_pin(DATA);
    gpio_set_direction(DATA, GPIO_MODE_INPUT);
    gpio_reset_pin(TARE);
    gpio_set_direction(TARE, GPIO_MODE_INPUT);
    gpio_set_pull_mode(TARE, GPIO_PULLUP_ONLY);
    lcd_start();
    lcd_line(0, "Kitchen scale");

    int32_t empty = weigh();
    long shown = -1000000;
    for (;;) {
        int32_t raw = weigh();
        // Held while a sample is read, which is within a tenth of a second.
        if (!gpio_get_level(TARE)) {
            empty = raw;
            printf("tare\n");
        }
        long grams = lroundf((raw - empty) * 1000.0f / PER_KILOGRAM);
        if (grams != shown) {
            shown = grams;
            char text[17];
            snprintf(text, sizeof text, "%10ld g", grams);
            lcd_line(1, text);
            printf("%ld g\n", grams);
        }
    }
}
