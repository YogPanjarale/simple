// Room climate: a DHT22 measures, a small display shows it, and a light warns above 26 degrees.
#include <stdio.h>
#include <string.h>
#include "driver/gpio.h"
#include "driver/i2c.h"
#include "esp_rom_sys.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define SENSOR 9
#define SDA 7
#define SCL 6
#define LIGHT 5
#define DISPLAY 0x3c

// How long the line stays at a level, in microseconds; -1 if it does not end.
static int stays(int level)
{
    int64_t from = esp_timer_get_time();
    while (gpio_get_level(SENSOR) == level) {
        if (esp_timer_get_time() - from > 200) {
            return -1;
        }
    }
    return esp_timer_get_time() - from;
}

// A long high part is a one, a short one a zero.
static bool sensor_read(float *degrees, float *humidity)
{
    static portMUX_TYPE lock = portMUX_INITIALIZER_UNLOCKED;
    uint8_t data[5] = { 0 };
    gpio_set_level(SENSOR, 0);
    esp_rom_delay_us(1100);
    portENTER_CRITICAL(&lock);
    gpio_set_level(SENSOR, 1);
    bool good = stays(1) >= 0 && stays(0) >= 0 && stays(1) >= 0;
    for (int bit = 0; good && bit < 40; bit++) {
        good = stays(0) >= 0;
        int high = stays(1);
        good = good && high >= 0;
        data[bit / 8] = data[bit / 8] << 1 | (high > 48);
    }
    portEXIT_CRITICAL(&lock);
    if (!good || (uint8_t)(data[0] + data[1] + data[2] + data[3]) != data[4]) {
        return false;
    }
    *humidity = (data[0] << 8 | data[1]) / 10.0f;
    *degrees = ((data[2] & 0x7f) << 8 | data[3]) / 10.0f;
    if (data[2] & 0x80) {
        *degrees = -*degrees;
    }
    return true;
}

// Letters of 3 by 5 dots, one digit per row.
static const struct { char letter; uint16_t dots; } font[] = {
    { '0', 075557 }, { '1', 026227 }, { '2', 071747 }, { '3', 071717 }, { '4', 055711 }, { '5', 074717 }, { '6', 074757 },
    { '7', 071222 }, { '8', 075757 }, { '9', 075717 }, { '.', 000002 }, { '-', 000700 }, { '%', 051245 }, { 'C', 074447 },
};
static uint8_t picture[1025];

static void write_text(int x, int y, const char *text)
{
    enum { SIZE = 5 };
    for (; *text; text++, x += 4 * SIZE) {
        for (int i = 0; i < sizeof font / sizeof *font; i++) {
            for (int dot = 0; font[i].letter == *text && dot < 15 * SIZE * SIZE; dot++) {
                int across = dot % (3 * SIZE), down = dot / (3 * SIZE);
                int px = x + across, py = y + down;
                if (font[i].dots >> (14 - down / SIZE * 3 - across / SIZE) & 1 && px < 128) {
                    picture[1 + py / 8 * 128 + px] |= 1 << py % 8;
                }
            }
        }
    }
}

static void display_send(const uint8_t *bytes, size_t count)
{
    ESP_ERROR_CHECK(i2c_master_write_to_device(I2C_NUM_0, DISPLAY, bytes, count, pdMS_TO_TICKS(200)));
}

static void display_start(void)
{
    i2c_config_t bus = { .mode = I2C_MODE_MASTER, .sda_io_num = SDA, .scl_io_num = SCL, .sda_pullup_en = true, .scl_pullup_en = true, .master.clk_speed = 400000 };
    ESP_ERROR_CHECK(i2c_param_config(I2C_NUM_0, &bus));
    ESP_ERROR_CHECK(i2c_driver_install(I2C_NUM_0, I2C_MODE_MASTER, 0, 0, 0));
    static const uint8_t start[] = { 0, 0xae, 0xd5, 0x80, 0xa8, 63, 0xd3, 0, 0x40, 0x8d, 0x14, 0x20, 0, 0xa1, 0xc8, 0xda, 0x12, 0x81, 0xcf, 0xd9, 0xf1, 0xdb, 0x40, 0xa4, 0xa6, 0xaf };
    display_send(start, sizeof start);
}

static void display_show(const char *above, const char *below)
{
    static const uint8_t whole[] = { 0, 0x21, 0, 127, 0x22, 0, 7 };
    memset(picture, 0, sizeof picture);
    picture[0] = 0x40;
    write_text(4, 3, above);
    write_text(4, 36, below);
    display_send(whole, sizeof whole);
    display_send(picture, sizeof picture);
}

void app_main(void)
{
    gpio_reset_pin(SENSOR);
    gpio_set_pull_mode(SENSOR, GPIO_PULLUP_ONLY);
    gpio_set_level(SENSOR, 1);
    gpio_set_direction(SENSOR, GPIO_MODE_INPUT_OUTPUT_OD);
    display_start();
    gpio_reset_pin(LIGHT);
    gpio_set_direction(LIGHT, GPIO_MODE_OUTPUT);
    for (;;) {
        // The sensor needs two seconds between two readings, and before the first.
        vTaskDelay(pdMS_TO_TICKS(2000));
        float degrees, humidity;
        if (!sensor_read(&degrees, &humidity)) {
            printf("no answer from the sensor\n");
            continue;
        }
        char above[12], below[12];
        snprintf(above, sizeof above, "%.1fC", degrees);
        snprintf(below, sizeof below, "%.0f%%", humidity);
        display_show(above, below);
        gpio_set_level(LIGHT, degrees > 26);
        printf("%s %s\n", above, below);
    }
}
