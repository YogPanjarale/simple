// A 440 Hz sine on both channels through the ESP-IDF driver: 48 kHz, 16 bits, Philips format,
// for a MAX98357A on the pins below. 4800 frames hold exactly 44 periods, so the buffer is
// written over and over.
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include "driver/i2s_std.h"
#include "freertos/FreeRTOS.h"
#include "esp_check.h"

#if CONFIG_IDF_TARGET_ESP32
#define PIN_BCLK 26
#define PIN_WS 25
#define PIN_DOUT 22
#else
#define PIN_BCLK 4
#define PIN_WS 5
#define PIN_DOUT 6
#endif

#define RATE 48000
#define FRAMES 4800
#define AMPLITUDE 16000

void app_main(void)
{
    i2s_chan_handle_t tx;
    i2s_chan_config_t channel = I2S_CHANNEL_DEFAULT_CONFIG(I2S_NUM_0, I2S_ROLE_MASTER);
    ESP_ERROR_CHECK(i2s_new_channel(&channel, &tx, NULL));
    i2s_std_config_t config = {
        .clk_cfg = I2S_STD_CLK_DEFAULT_CONFIG(RATE),
        .slot_cfg = I2S_STD_PHILIPS_SLOT_DEFAULT_CONFIG(I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_STEREO),
        .gpio_cfg = {
            .mclk = I2S_GPIO_UNUSED,
            .bclk = PIN_BCLK,
            .ws = PIN_WS,
            .dout = PIN_DOUT,
            .din = I2S_GPIO_UNUSED,
        },
    };
    ESP_ERROR_CHECK(i2s_channel_init_std_mode(tx, &config));

    int16_t *samples = malloc(FRAMES * 4);
    assert(samples);
    for (int i = 0; i < FRAMES; i++) {
        int16_t value = lround(AMPLITUDE * sin(2 * M_PI * 440 * i / RATE));
        samples[2 * i] = samples[2 * i + 1] = value;
    }
    ESP_ERROR_CHECK(i2s_channel_enable(tx));
    printf("playing\n");
    while (1) {
        size_t written;
        ESP_ERROR_CHECK(i2s_channel_write(tx, samples, FRAMES * 4, &written, portMAX_DELAY));
    }
}
