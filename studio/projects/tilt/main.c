// Tilt and level: an MPU-6050 measures gravity, a small display shows a bubble level.
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "driver/i2c.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define SDA 6
#define SCL 7
#define DISPLAY 0x3c
#define SENSOR 0x68
// The middle of the circle, its radius, and how many degrees take the bubble to the rim.
#define MIDDLE_X 31
#define MIDDLE_Y 31
#define RADIUS 30
#define FULL 30.0f

static void send(uint8_t device, const uint8_t *bytes, size_t count)
{
    ESP_ERROR_CHECK(i2c_master_write_to_device(I2C_NUM_0, device, bytes, count, pdMS_TO_TICKS(100)));
}

static void start(void)
{
    i2c_config_t bus = { .mode = I2C_MODE_MASTER, .sda_io_num = SDA, .scl_io_num = SCL, .sda_pullup_en = true, .scl_pullup_en = true, .master.clk_speed = 400000 };
    ESP_ERROR_CHECK(i2c_param_config(I2C_NUM_0, &bus));
    ESP_ERROR_CHECK(i2c_driver_install(I2C_NUM_0, I2C_MODE_MASTER, 0, 0, 0));
    // The sensor starts asleep.
    static const uint8_t wake[] = { 0x6b, 0 };
    send(SENSOR, wake, sizeof wake);
    static const uint8_t setup[] = { 0, 0xae, 0xd5, 0x80, 0xa8, 63, 0xd3, 0, 0x40, 0x8d, 0x14, 0x20, 0, 0xa1, 0xc8, 0xda, 0x12, 0x81, 0xcf, 0xd9, 0xf1, 0xdb, 0x40, 0xa4, 0xa6, 0xaf };
    send(DISPLAY, setup, sizeof setup);
}

// Acceleration along the three axes, in units of g (16384 a g in the range after power-on).
static void measure(float g[3])
{
    const uint8_t from = 0x3b;
    uint8_t data[6];
    ESP_ERROR_CHECK(i2c_master_write_read_device(I2C_NUM_0, SENSOR, &from, 1, data, sizeof data, pdMS_TO_TICKS(100)));
    for (int axis = 0; axis < 3; axis++) {
        g[axis] = (int16_t)(data[2 * axis] << 8 | data[2 * axis + 1]) / 16384.0f;
    }
}

static uint8_t picture[8][128];

static void dot(int x, int y)
{
    if (x >= 0 && x < 128 && y >= 0 && y < 64) {
        picture[y / 8][x] |= 1 << y % 8;
    }
}

// Signs of 3 by 5 dots, one digit of the number per row.
static const struct { char letter; uint16_t dots; } font[] = {
    { '0', 075557 }, { '1', 026227 }, { '2', 071747 }, { '3', 071717 }, { '4', 055711 }, { '5', 074717 }, { '6', 074757 },
    { '7', 071222 }, { '8', 075757 }, { '9', 075717 }, { '-', 000700 }, { 'P', 075744 }, { 'R', 075765 },
};

static void write_text(int x, int y, const char *text)
{
    enum { SIZE = 3 };
    for (; *text; text++, x += 4 * SIZE) {
        for (int i = 0; i < sizeof font / sizeof *font; i++) {
            for (int point = 0; font[i].letter == *text && point < 15 * SIZE * SIZE; point++) {
                int across = point % (3 * SIZE), down = point / (3 * SIZE);
                if (font[i].dots >> (14 - down / SIZE * 3 - across / SIZE) & 1) {
                    dot(x + across, y + down);
                }
            }
        }
    }
}

// The circle with its cross, the bubble, and the two angles beside it.
static void draw(float pitch, float roll)
{
    memset(picture, 0, sizeof picture);
    for (int i = 0; i < 180; i++) {
        float a = i * (float)M_PI / 90;
        dot(MIDDLE_X + lroundf(RADIUS * cosf(a)), MIDDLE_Y + lroundf(RADIUS * sinf(a)));
    }
    for (int i = -8; i <= 8; i += 2) {
        dot(MIDDLE_X + i, MIDDLE_Y);
        dot(MIDDLE_X, MIDDLE_Y + i);
    }
    // A bubble rises: it goes to the side that is higher.
    float x = -pitch / FULL, y = -roll / FULL, far = sqrtf(x * x + y * y);
    if (far > 1) {
        x /= far;
        y /= far;
    }
    int bx = MIDDLE_X + lroundf(x * (RADIUS - 6)), by = MIDDLE_Y + lroundf(y * (RADIUS - 6));
    for (int dy = -5; dy <= 5; dy++) {
        for (int dx = -5; dx <= 5; dx++) {
            if (dx * dx + dy * dy <= 27) {
                dot(bx + dx, by + dy);
            }
        }
    }
    char text[8];
    snprintf(text, sizeof text, "P%4ld", lroundf(pitch));
    write_text(68, 10, text);
    snprintf(text, sizeof text, "R%4ld", lroundf(roll));
    write_text(68, 39, text);
}

// Only the rows of eight pixels that changed go to the display.
static void show(void)
{
    static uint8_t shown[8][128];
    static bool filled;
    for (int page = 0; page < 8; page++) {
        if (filled && !memcmp(shown[page], picture[page], 128)) {
            continue;
        }
        const uint8_t window[] = { 0, 0x21, 0, 127, 0x22, page, page };
        uint8_t data[129] = { 0x40 };
        memcpy(data + 1, picture[page], 128);
        send(DISPLAY, window, sizeof window);
        send(DISPLAY, data, sizeof data);
        memcpy(shown[page], picture[page], 128);
    }
    filled = true;
}

void app_main(void)
{
    start();
    long told_pitch = 1000, told_roll = 1000;
    for (;;) {
        float g[3];
        measure(g);
        const float degrees = 180 / (float)M_PI;
        float pitch = atan2f(-g[0], sqrtf(g[1] * g[1] + g[2] * g[2])) * degrees;
        float roll = atan2f(g[1], g[2]) * degrees;
        if (lroundf(pitch) != told_pitch || lroundf(roll) != told_roll) {
            told_pitch = lroundf(pitch);
            told_roll = lroundf(roll);
            draw(told_pitch, told_roll);
            show();
            printf("pitch %ld roll %ld degrees\n", told_pitch, told_roll);
        }
        vTaskDelay(pdMS_TO_TICKS(100));
    }
}
