// SPI master through the ESP-IDF driver: polling from registers, DMA full
// duplex, command and address phases, half duplex read, and mode 3.
#include <stdio.h>
#include <string.h>
#include "driver/spi_master.h"
#include "esp_heap_caps.h"
#include "esp_timer.h"

#define PIN_MISO 2
#define PIN_CLK 6
#define PIN_MOSI 7
#define PIN_CS 10

static uint32_t sum(const uint8_t *p, int n)
{
    uint32_t s = 2166136261u;
    while (n--) {
        s = (s ^ *p++) * 16777619u;
    }
    return s;
}

void app_main(void)
{
    spi_bus_config_t bus = { .miso_io_num = PIN_MISO, .mosi_io_num = PIN_MOSI, .sclk_io_num = PIN_CLK, .quadwp_io_num = -1, .quadhd_io_num = -1, .max_transfer_sz = 8000 };
    ESP_ERROR_CHECK(spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_CH_AUTO));
    spi_device_handle_t full, half;
    spi_device_interface_config_t dev = { .clock_speed_hz = 10 * 1000 * 1000, .mode = 0, .spics_io_num = PIN_CS, .queue_size = 2 };
    ESP_ERROR_CHECK(spi_bus_add_device(SPI2_HOST, &dev, &full));
    spi_device_interface_config_t dev2 = { .command_bits = 8, .address_bits = 24, .dummy_bits = 8, .clock_speed_hz = 1000 * 1000, .mode = 3, .spics_io_num = 3, .queue_size = 2, .flags = SPI_DEVICE_HALFDUPLEX };
    ESP_ERROR_CHECK(spi_bus_add_device(SPI2_HOST, &dev2, &half));

    spi_transaction_t t = { .length = 32, .flags = SPI_TRANS_USE_TXDATA | SPI_TRANS_USE_RXDATA, .tx_data = { 0x9f, 0x01, 0x80, 0xfe } };
    ESP_ERROR_CHECK(spi_device_polling_transmit(full, &t));
    printf("short %02x %02x %02x %02x\n", t.rx_data[0], t.rx_data[1], t.rx_data[2], t.rx_data[3]);

    uint8_t *tx = heap_caps_malloc(6000, MALLOC_CAP_DMA), *rx = heap_caps_calloc(1, 6000, MALLOC_CAP_DMA);
    for (int i = 0; i < 6000; i++) {
        tx[i] = i * 7 + (i >> 8);
    }
    memset(&t, 0, sizeof t);
    t.length = 6000 * 8;
    t.tx_buffer = tx;
    t.rx_buffer = rx;
    int64_t t0 = esp_timer_get_time();
    ESP_ERROR_CHECK(spi_device_transmit(full, &t));
    int us = esp_timer_get_time() - t0;
    printf("dma tx %08lx rx %08lx, %s us\n", (unsigned long)sum(tx, 6000), (unsigned long)sum(rx, 6000), us > 4800 && us < 5200 ? "about 4800" : "wrong");

    memset(&t, 0, sizeof t);
    t.cmd = 0x0b;
    t.addr = 0x123456;
    t.rxlength = 5 * 8;
    t.rx_buffer = rx;
    ESP_ERROR_CHECK(spi_device_polling_transmit(half, &t));
    printf("read %02x %02x %02x %02x %02x\n", rx[0], rx[1], rx[2], rx[3], rx[4]);
    printf("done\n");
}
