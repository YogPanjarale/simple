// Air organ: the distance of a hand from a laser sensor chooses the note, a loudspeaker plays it.
#include <math.h>
#include <stdio.h>
#include "driver/i2c.h"
#include "driver/i2s_std.h"
#include "freertos/FreeRTOS.h"

#define SDA 1
#define SCL 0
#define SENSOR 0x29
#define BIT_CLOCK 6
#define WORD_CLOCK 5
#define SOUND 4

#define RATE 16000
// 10 ms of sound at a time.
#define FRAMES 160
#define LOUD 9000.0f
// Each note is 50 mm wide. The first begins at 50 mm, beyond the last one it is quiet.
#define WIDTH 50

static const struct { const char *name; float hertz; } notes[] = {
    { "C4", 261.63f }, { "D4", 293.66f }, { "E4", 329.63f }, { "G4", 392.00f }, { "A4", 440.00f },
    { "C5", 523.25f }, { "D5", 587.33f }, { "E5", 659.26f }, { "G5", 783.99f }, { "A5", 880.00f },
};
#define NOTES ((int)(sizeof notes / sizeof notes[0]))

static void set(uint8_t name, uint8_t value)
{
    const uint8_t bytes[] = { name, value };
    ESP_ERROR_CHECK(i2c_master_write_to_device(I2C_NUM_0, SENSOR, bytes, sizeof bytes, pdMS_TO_TICKS(100)));
}

static void get(uint8_t name, uint8_t *bytes, size_t count)
{
    ESP_ERROR_CHECK(i2c_master_write_read_device(I2C_NUM_0, SENSOR, &name, 1, bytes, count, pdMS_TO_TICKS(100)));
}

static void start_sensor(void)
{
    i2c_config_t bus = { .mode = I2C_MODE_MASTER, .sda_io_num = SDA, .scl_io_num = SCL, .sda_pullup_en = true, .scl_pullup_en = true, .master.clk_speed = 400000 };
    ESP_ERROR_CHECK(i2c_param_config(I2C_NUM_0, &bus));
    ESP_ERROR_CHECK(i2c_driver_install(I2C_NUM_0, I2C_MODE_MASTER, 0, 0, 0));
    uint8_t model;
    get(0xc0, &model, 1);
    printf("sensor %02x\n", model);
    // Measure again and again, with the settings after power-on. The maker's library tunes it first;
    // for exact distances use that.
    set(0x0a, 4);
    set(0x00, 2);
}

// The note for a new distance, -1 for none; `before` while there is no new one.
static int listen(int before)
{
    uint8_t ready, result[12];
    get(0x13, &ready, 1);
    if (!(ready & 7)) {
        return before;
    }
    get(0x14, result, sizeof result);
    set(0x0b, 1);
    int distance = result[10] << 8 | result[11];
    // State 11 is a good distance.
    if ((result[0] >> 3 & 15) != 11 || distance < WIDTH || distance >= WIDTH * (NOTES + 1)) {
        return -1;
    }
    return distance / WIDTH - 1;
}

static i2s_chan_handle_t start_sound(void)
{
    i2s_chan_handle_t out;
    i2s_chan_config_t channel = I2S_CHANNEL_DEFAULT_CONFIG(I2S_NUM_0, I2S_ROLE_MASTER);
    channel.dma_desc_num = 3;
    channel.dma_frame_num = FRAMES;
    ESP_ERROR_CHECK(i2s_new_channel(&channel, &out, NULL));
    i2s_std_config_t config = {
        .clk_cfg = I2S_STD_CLK_DEFAULT_CONFIG(RATE),
        .slot_cfg = I2S_STD_PHILIPS_SLOT_DEFAULT_CONFIG(I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_STEREO),
        .gpio_cfg = { .mclk = I2S_GPIO_UNUSED, .bclk = BIT_CLOCK, .ws = WORD_CLOCK, .dout = SOUND, .din = I2S_GPIO_UNUSED },
    };
    ESP_ERROR_CHECK(i2s_channel_init_std_mode(out, &config));
    ESP_ERROR_CHECK(i2s_channel_enable(out));
    return out;
}

void app_main(void)
{
    static int16_t samples[2 * FRAMES], wave[256];
    for (int i = 0; i < 256; i++) {
        wave[i] = lroundf(32767 * sinf(2 * (float)M_PI * i / 256));
    }
    start_sensor();
    i2s_chan_handle_t out = start_sound();
    int note = -1, shown = -2;
    uint32_t phase = 0, step = 0;
    float loud = 0;
    while (1) {
        note = listen(note);
        if (note != shown) {
            shown = note;
            printf("%s\n", note < 0 ? "quiet" : notes[note].name);
        }
        if (note >= 0) {
            step = notes[note].hertz * (4294967296.0f / RATE);
        }
        // A note grows and fades within a few milliseconds, so that it does not click.
        for (int i = 0; i < FRAMES; i++) {
            loud += ((note < 0 ? 0 : LOUD) - loud) * 0.02f;
            phase += step;
            samples[2 * i] = samples[2 * i + 1] = wave[phase >> 24] * (int)loud >> 15;
        }
        size_t written;
        ESP_ERROR_CHECK(i2s_channel_write(out, samples, sizeof samples, &written, portMAX_DELAY));
    }
}
