// Crashes on purpose, one way per boot, to check what a crash report says.
#include <stdio.h>
#include <string.h>
#include "esp_attr.h"
#include "esp_system.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

RTC_NOINIT_ATTR static int round_nr;

static __attribute__((noinline)) int read_sensor(const int *calibration)
{
    return calibration[3] * 2;
}

static __attribute__((noinline)) int eat_stack(int n)
{
    volatile char page[256];
    memset((char *)page, n, sizeof page);
    return n ? eat_stack(n - 1) + page[7] : 0;
}

static void small_task(void *arg)
{
    printf("deep: %d\n", eat_stack(40));
    vTaskDelete(NULL);
}

void app_main(void)
{
    if (esp_reset_reason() == ESP_RST_POWERON) {
        round_nr = 0;
    }
    int now = round_nr++;
    printf("round %d, reset reason %d\n", now, esp_reset_reason());
    vTaskDelay(pdMS_TO_TICKS(20));
    switch (now) {
    case 0:
        printf("%d\n", read_sensor(NULL));
        break;
    case 1:
        abort();
    case 2:
        xTaskCreate(small_task, "small", 2048, NULL, 5, NULL);
        break;
    default:
        printf("survived\n");
    }
    while (1) {
        vTaskDelay(1000);
    }
}
