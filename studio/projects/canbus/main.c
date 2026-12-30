// Two nodes on a CAN bus, both with this program: a press or release of the button goes out as a
// frame, and a frame that comes in sets the LED.
#include <stdbool.h>
#include <stdio.h>
#include "driver/gpio.h"
#include "driver/twai.h"
#include "esp_log.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define BUTTON 3 // to ground
#define LED 6
#define CTX 4
#define CRX 5
#define ID 0x120

static void send(bool pressed)
{
    twai_message_t frame = { .identifier = ID, .data_length_code = 1, .data = { pressed } };
    if (twai_transmit(&frame, pdMS_TO_TICKS(10)) != ESP_OK) {
        printf("tx queue full\n");
    }
}

void app_main(void)
{
    // Without a note for every pin that is set up.
    esp_log_level_set("gpio", ESP_LOG_WARN);
    gpio_reset_pin(LED);
    gpio_set_direction(LED, GPIO_MODE_OUTPUT);
    gpio_reset_pin(BUTTON);
    gpio_set_direction(BUTTON, GPIO_MODE_INPUT);
    gpio_set_pull_mode(BUTTON, GPIO_PULLUP_ONLY);

    twai_general_config_t general = TWAI_GENERAL_CONFIG_DEFAULT(CTX, CRX, TWAI_MODE_NORMAL);
    general.alerts_enabled = TWAI_ALERT_TX_SUCCESS | TWAI_ALERT_BUS_OFF | TWAI_ALERT_BUS_RECOVERED;
    twai_timing_config_t timing = TWAI_TIMING_CONFIG_500KBITS();
    twai_filter_config_t filter = TWAI_FILTER_CONFIG_ACCEPT_ALL();
    ESP_ERROR_CHECK(twai_driver_install(&general, &timing, &filter));
    ESP_ERROR_CHECK(twai_start());
    printf("CAN node ready, 500 kbit/s\n");

    bool was = false;
    // Ticks a frame has been waiting for its acknowledgement; -1 when none waits.
    int waiting = -1;
    for (;;) {
        bool pressed = !gpio_get_level(BUTTON);
        if (pressed != was) {
            was = pressed;
            printf("tx %03x %s\n", ID, pressed ? "pressed" : "released");
            send(pressed);
            waiting = 0;
        }
        twai_message_t frame;
        while (twai_receive(&frame, 0) == ESP_OK) {
            bool set = frame.data_length_code > 0 && frame.data[0];
            gpio_set_level(LED, set);
            printf("rx %03x %s\n", (unsigned)frame.identifier, set ? "pressed" : "released");
        }
        uint32_t alerts = 0;
        twai_read_alerts(&alerts, 0);
        if (alerts & TWAI_ALERT_TX_SUCCESS) {
            printf("tx acknowledged\n");
            waiting = -1;
        }
        if (alerts & TWAI_ALERT_BUS_OFF) {
            printf("bus off\n");
            twai_initiate_recovery();
        }
        if (alerts & TWAI_ALERT_BUS_RECOVERED) {
            twai_start();
        }
        if (waiting >= 0 && ++waiting == pdMS_TO_TICKS(100)) {
            printf("no acknowledgement: check CANH, CANL and termination\n");
        }
        vTaskDelay(1);
    }
}
