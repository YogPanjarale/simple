// A colour display on an ILI9341: rectangles, a gradient and a ball that moves.
// Wiring: SCK 4, D/C 5, MOSI 6, CS 7. The commands are those of the ILI9341 datasheet.
#include <stdint.h>
#include <stdio.h>
#include "driver/gpio.h"
#include "driver/spi_master.h"
#include "esp_attr.h"
#include "esp_err.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define PIN_SCK 4
#define PIN_DC 5
#define PIN_MOSI 6
#define PIN_CS 7

// Landscape.
#define WIDTH 320
#define HEIGHT 240

// Red, green and blue in 5, 6 and 5 bits.
#define NAVY 0x000f
#define RED 0xf800
#define GREEN 0x07e0
#define BLUE 0x001f
#define YELLOW 0xffe0
#define WHITE 0xffff
#define GREY 0x2124

static spi_device_handle_t display;
static DMA_ATTR uint16_t pixels[1024];

// The D/C line says whether a transfer is a command or what belongs to it.
static void IRAM_ATTR set_dc(spi_transaction_t *transaction)
{
    gpio_set_level(PIN_DC, (int)(intptr_t)transaction->user);
}

static void send(int dc, const void *bytes, size_t count)
{
    spi_transaction_t transaction = {
        .length = 8 * count,
        .tx_buffer = bytes,
        .user = (void *)(intptr_t)dc,
    };
    ESP_ERROR_CHECK(spi_device_transmit(display, &transaction));
}

static void command(uint8_t code, const uint8_t *parameters, size_t count)
{
    static DMA_ATTR uint8_t buffer[8];
    buffer[0] = code;
    send(0, buffer, 1);
    if (count) {
        for (size_t k = 0; k < count; k++)
            buffer[k] = parameters[k];
        send(1, buffer, count);
    }
}

static void start_display(void)
{
    command(0x01, NULL, 0); // software reset
    vTaskDelay(pdMS_TO_TICKS(120));
    command(0x11, NULL, 0); // sleep out
    vTaskDelay(pdMS_TO_TICKS(120));
    command(0x3a, (const uint8_t[]){0x55}, 1); // 16 bits for each pixel
    // MADCTL: exchange rows and columns and mirror both, with the pins at the left; BGR filter.
    command(0x36, (const uint8_t[]){0xe8}, 1);
    command(0x29, NULL, 0); // display on
}

// Where the pixels that follow go.
static void window(int x, int y, int w, int h)
{
    int right = x + w - 1, bottom = y + h - 1;
    command(0x2a, (const uint8_t[]){x >> 8, x, right >> 8, right}, 4);
    command(0x2b, (const uint8_t[]){y >> 8, y, bottom >> 8, bottom}, 4);
    command(0x2c, NULL, 0);
}

// The high byte of a pixel goes first.
static void fill(int x, int y, int w, int h, uint16_t colour)
{
    window(x, y, w, h);
    int left = w * h, most = sizeof pixels / sizeof pixels[0];
    for (int k = 0; k < left && k < most; k++)
        pixels[k] = __builtin_bswap16(colour);
    for (; left > 0; left -= most)
        send(1, pixels, 2 * (left < most ? left : most));
}

// From blue over to red.
static void gradient(int x, int y, int w, int h)
{
    window(x, y, w, h);
    for (int k = 0; k < w; k++) {
        int red = 31 * k / (w - 1);
        pixels[k] = __builtin_bswap16(red << 11 | (31 - red));
    }
    for (int row = 0; row < h; row++)
        send(1, pixels, 2 * w);
}

void app_main(void)
{
    // Pin 5 belongs to the debug port after a reset: this makes it an ordinary pin.
    gpio_reset_pin(PIN_DC);
    gpio_set_direction(PIN_DC, GPIO_MODE_OUTPUT);
    spi_bus_config_t bus = {
        .mosi_io_num = PIN_MOSI,
        .miso_io_num = -1,
        .sclk_io_num = PIN_SCK,
        .quadwp_io_num = -1,
        .quadhd_io_num = -1,
        .max_transfer_sz = sizeof pixels,
    };
    ESP_ERROR_CHECK(spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_CH_AUTO));
    spi_device_interface_config_t device = {
        .clock_speed_hz = 40 * 1000 * 1000,
        .mode = 0,
        .spics_io_num = PIN_CS,
        .queue_size = 1,
        .pre_cb = set_dc,
    };
    ESP_ERROR_CHECK(spi_bus_add_device(SPI2_HOST, &device, &display));

    start_display();
    // The background has a colour, so that one sees it being drawn.
    fill(0, 0, WIDTH, HEIGHT, NAVY);
    printf("cleared\n");
    fill(20, 20, 80, 50, RED);
    fill(120, 20, 80, 50, GREEN);
    fill(220, 20, 80, 50, BLUE);
    gradient(20, 90, 280, 30);
    // A field with a white edge for the ball.
    fill(20, 140, 280, 80, WHITE);
    fill(22, 142, 276, 76, GREY);
    printf("drawn\n");

    const int size = 12;
    int x = 30, y = 150, dx = 7, dy = 5;
    for (;;) {
        fill(x, y, size, size, YELLOW);
        vTaskDelay(pdMS_TO_TICKS(50));
        fill(x, y, size, size, GREY);
        if (x + dx < 22 || x + dx + size > 298)
            dx = -dx;
        if (y + dy < 142 || y + dy + size > 218)
            dy = -dy;
        x += dx;
        y += dy;
    }
}
