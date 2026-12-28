#include <Arduino.h>
#include <soc/soc.h>
#include <soc/timer_group_reg.h>

#ifndef SPIN_PIN_INTERRUPTS
#define SPIN_PIN_INTERRUPTS 0
#endif
#ifndef SPIN_SECOND_CORE
#define SPIN_SECOND_CORE 0
#endif
#ifndef SPIN_DELAY
#define SPIN_DELAY 0
#endif
#ifndef SPIN_LATCH
#define SPIN_LATCH 0
#endif

#ifndef SPIN_TOUCH
#define SPIN_TOUCH 0
#endif

volatile uint32_t edges;
volatile bool interrupted;

void IRAM_ATTR on_edge() {
    edges++;
    interrupted = true;
}

#if SPIN_SECOND_CORE
void busy(void *) {
    for (;;) {
        uint32_t start = micros();
        while (micros() - start < 3000) {
        }
        vTaskDelay(2);
    }
}
#endif

#if SPIN_TOUCH
// The touch driver measures all the time in a timer task on core 0 and waits
// for the sensor there. A task on core 1 wakes another one on core 0, at odd
// moments, by the interrupt from core to core; that one notes when it ran.
#include <driver/touch_pad.h>
volatile uint32_t woken, when;
TaskHandle_t sleeper;
void sleep_on_0(void *) {
    for (;;) {
        ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
        when = when * 31 + ESP.getCycleCount();
        woken++;
    }
}
void wake_from_1(void *) {
    for (uint32_t n = 0;; n++) {
        delayMicroseconds(37 + n * 61 % 211);
        xTaskNotifyGive(sleeper);
        if (n % 16 == 0) {
            vTaskDelay(1);
        }
    }
}
#endif

void setup() {
    Serial.begin(1000000);
#if SPIN_TOUCH
    xTaskCreatePinnedToCore(sleep_on_0, "sleeper", 2048, nullptr, 23, &sleeper, 0);
    xTaskCreatePinnedToCore(wake_from_1, "waker", 2048, nullptr, 2, nullptr, 1);
    touchRead(T0);
    touch_pad_set_filter_period(2);
#endif
#if SPIN_PIN_INTERRUPTS || SPIN_SECOND_CORE
    pinMode(4, INPUT);
    attachInterrupt(4, on_edge, RISING);
#endif
#if SPIN_SECOND_CORE
    xTaskCreatePinnedToCore(busy, "busy", 2048, nullptr, 1, nullptr, 0);
#endif
}

void loop() {
    static uint32_t sample;
#if SPIN_TOUCH
    delay(3);
    uint32_t sum = touchRead(T0);
    Serial.printf("SPIN %lu %lu %08lx %lu\n", (unsigned long)sample++, (unsigned long)woken, (unsigned long)when, (unsigned long)sum);
    return;
#endif
#if SPIN_LATCH
    REG_WRITE(TIMG_LACTUPDATE_REG(0), 1);
    uint32_t start = REG_READ(TIMG_LACTLO_REG(0));
    while (REG_READ(TIMG_LACTLO_REG(0)) - start < 4000) {
        REG_WRITE(TIMG_LACTUPDATE_REG(0), 1);
    }
#elif SPIN_DELAY
    delayMicroseconds(2000);
#else
    uint32_t start = micros();
#if SPIN_PIN_INTERRUPTS || SPIN_SECOND_CORE
    while (!interrupted) {
        if (micros() - start >= 2000) {
            break;
        }
    }
    interrupted = false;
#else
    while (micros() - start < 2000) {
    }
#endif
#endif
    uint32_t lo = REG_READ(TIMG_LACTLO_REG(0));
    uint32_t hi = REG_READ(TIMG_LACTHI_REG(0));
    Serial.printf("SPIN %lu %lu %08lx%08lx\n", (unsigned long)sample++, (unsigned long)edges, (unsigned long)hi, (unsigned long)lo);
}
