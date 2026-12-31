// Dashboard: ESP32-C3 with an SSD1306 display.
// GPIO4/GPIO5 CAN, GPIO6 SDA, GPIO7 SCL.
#include <stdio.h>
#include <string.h>
#include "driver/i2c.h"
#include "driver/twai.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "car.h"

#define OLED 0x3c

static uint8_t fb[8][128];

// 5 x 7 dots, columns, lowest bit on top.
static const struct { char c; uint8_t col[5]; } font[] = {
    {'0', {0x3e, 0x51, 0x49, 0x45, 0x3e}}, {'1', {0x00, 0x42, 0x7f, 0x40, 0x00}}, {'2', {0x42, 0x61, 0x51, 0x49, 0x46}},
    {'3', {0x21, 0x41, 0x45, 0x4b, 0x31}}, {'4', {0x18, 0x14, 0x12, 0x7f, 0x10}}, {'5', {0x27, 0x45, 0x45, 0x45, 0x39}},
    {'6', {0x3c, 0x4a, 0x49, 0x49, 0x30}}, {'7', {0x01, 0x71, 0x09, 0x05, 0x03}}, {'8', {0x36, 0x49, 0x49, 0x49, 0x36}},
    {'9', {0x06, 0x49, 0x49, 0x29, 0x1e}}, {'A', {0x7e, 0x11, 0x11, 0x11, 0x7e}}, {'B', {0x7f, 0x49, 0x49, 0x49, 0x36}},
    {'C', {0x3e, 0x41, 0x41, 0x41, 0x22}}, {'E', {0x7f, 0x49, 0x49, 0x49, 0x41}}, {'G', {0x3e, 0x41, 0x49, 0x49, 0x7a}},
    {'H', {0x7f, 0x08, 0x08, 0x08, 0x7f}}, {'I', {0x00, 0x41, 0x7f, 0x41, 0x00}}, {'K', {0x7f, 0x08, 0x14, 0x22, 0x41}},
    {'L', {0x7f, 0x40, 0x40, 0x40, 0x40}}, {'M', {0x7f, 0x02, 0x0c, 0x02, 0x7f}}, {'N', {0x7f, 0x04, 0x08, 0x10, 0x7f}},
    {'O', {0x3e, 0x41, 0x41, 0x41, 0x3e}}, {'P', {0x7f, 0x09, 0x09, 0x09, 0x06}}, {'R', {0x7f, 0x09, 0x19, 0x29, 0x46}},
    {'S', {0x46, 0x49, 0x49, 0x49, 0x31}}, {'T', {0x01, 0x01, 0x7f, 0x01, 0x01}}, {'W', {0x3f, 0x40, 0x38, 0x40, 0x3f}},
};

static void text(int x, int row, int size, const char *s)
{
    for (; *s; s++, x += 6 * size) {
        for (size_t k = 0; k < sizeof font / sizeof *font; k++) {
            if (font[k].c != *s) {
                continue;
            }
            for (int c = 0; c < 5 * size; c++) {
                for (int y = 0; y < 7 * size; y++) {
                    int px = x + c, py = row * 8 + y;
                    if (px < 128 && py < 64 && font[k].col[c / size] >> (y / size) & 1) {
                        fb[py / 8][px] |= 1 << py % 8;
                    }
                }
            }
        }
    }
}

static esp_err_t oled(const uint8_t *d, size_t n)
{
    return i2c_master_write_to_device(I2C_NUM_0, OLED, d, n, pdMS_TO_TICKS(50));
}
static void show(void)
{
    static uint8_t line[129];
    static const uint8_t home[] = {0x00, 0x21, 0, 127, 0x22, 0, 7};
    oled(home, sizeof home);
    for (int r = 0; r < 8; r++) {
        line[0] = 0x40;
        memcpy(line + 1, fb[r], 128);
        oled(line, sizeof line);
    }
}

static volatile int speed, rpm, throttle, limp, abs_on, fault;
static volatile int64_t brake_at, engine_at, fault_at;

static void listen(void *arg)
{
    for (;;) {
        twai_message_t m;
        if (twai_receive(&m, pdMS_TO_TICKS(100)) == ESP_OK) {
            int64_t t = esp_timer_get_time();
            switch (m.identifier) {
            case ID_BRAKE:
                speed = m.data[0] | m.data[1] << 8;
                abs_on = m.data[2] & BRAKE_ABS;
                brake_at = t;
                break;
            case ID_ENGINE:
                rpm = m.data[0] | m.data[1] << 8;
                throttle = m.data[2];
                limp = m.data[3] & ENGINE_LIMP;
                engine_at = t;
                break;
            case ID_FAULT:
                fault = m.data[0];
                fault_at = t;
                break;
            }
        }
        twai_status_info_t s;
        if (twai_get_status_info(&s) == ESP_OK && s.state == TWAI_STATE_BUS_OFF) {
            printf("off the bus, coming back\n");
            twai_initiate_recovery();
        } else if (s.state == TWAI_STATE_STOPPED) {
            twai_start();
        }
    }
}

void app_main(void)
{
    i2c_config_t bus = {
        .mode = I2C_MODE_MASTER, .sda_io_num = 6, .scl_io_num = 7, .master.clk_speed = 400000,
    };
    ESP_ERROR_CHECK(i2c_param_config(I2C_NUM_0, &bus));
    ESP_ERROR_CHECK(i2c_driver_install(I2C_NUM_0, I2C_MODE_MASTER, 0, 0, 0));
    static const uint8_t init[] = {
        0x00, 0xae, 0xd5, 0x80, 0xa8, 0x3f, 0xd3, 0x00, 0x40, 0x8d, 0x14, 0x20, 0x00, 0xa1, 0xc8,
        0xda, 0x12, 0x81, 0xcf, 0xd9, 0xf1, 0xdb, 0x40, 0xa4, 0xa6, 0xaf,
    };
    if (oled(init, sizeof init) != ESP_OK) {
        printf("no display\n");
    }
    twai_general_config_t g = TWAI_GENERAL_CONFIG_DEFAULT(4, 5, TWAI_MODE_NORMAL);
    g.rx_queue_len = 20;
    twai_timing_config_t t = TWAI_TIMING_CONFIG_500KBITS();
    twai_filter_config_t f = TWAI_FILTER_CONFIG_ACCEPT_ALL();
    ESP_ERROR_CHECK(twai_driver_install(&g, &t, &f));
    ESP_ERROR_CHECK(twai_start());
    xTaskCreate(listen, "listen", 3072, NULL, 10, NULL);
    printf("dashboard up\n");

    const char *was = "";
    TickType_t wake = xTaskGetTickCount();
    for (uint8_t n = 0;; n++) {
        int64_t now = esp_timer_get_time();
        // The first second belongs to the others' start.
        bool up = now > 1000000;
        bool brake = now - brake_at < LOST_MS * 1000, engine = now - engine_at < LOST_MS * 1000;
        const char *warn = !up ? "" : !brake && !engine ? "NO CAN" : !brake ? "NO BRAKE UNIT" : !engine ? "NO ENGINE UNIT"
            : fault && now - fault_at < 500000 ? "WHEEL SENSOR" : abs_on ? "ABS" : "";
        if (strcmp(warn, was)) {
            printf("[%s]\n", warn);
            was = warn;
        }
        char s[24];
        memset(fb, 0, sizeof fb);
        if (brake) {
            snprintf(s, sizeof s, "%3d", (speed + 5) / 10);
            text(0, 0, 4, s);
        }
        text(78, 2, 1, "KMH");
        if (engine) {
            snprintf(s, sizeof s, "%4d RPM", rpm);
            text(0, 4, 1, s);
        }
        text(0, 6, 1, warn);
        show();
        twai_message_t m = {.identifier = ID_DASH, .data_length_code = 1, .data = {n}};
        twai_transmit(&m, 0);
        vTaskDelayUntil(&wake, pdMS_TO_TICKS(100));
    }
}
