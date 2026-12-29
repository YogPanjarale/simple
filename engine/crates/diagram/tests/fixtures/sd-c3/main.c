// Mounts the card, lists it, reads a file with a long name, writes another, and reads that one
// again after a second mount. Every result is a line on the serial port.
// Built by scripts/sd-card-c3.sh.
#include <dirent.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include "driver/sdspi_host.h"
#include "driver/spi_common.h"
#include "esp_vfs_fat.h"
#include "sdmmc_cmd.h"

#define GIVEN "/sd/a file with a long name.txt"
#define OWN "/sd/written by the program.txt"

static sdmmc_card_t *card;

static int mount(const sdmmc_host_t *host)
{
    sdspi_device_config_t slot = SDSPI_DEVICE_CONFIG_DEFAULT();
    slot.gpio_cs = 7;
    slot.host_id = host->slot;
    // A card that cannot be mounted stays as it is.
    esp_vfs_fat_sdmmc_mount_config_t config = { .format_if_mount_failed = false, .max_files = 4 };
    esp_err_t result = esp_vfs_fat_sdspi_mount("/sd", host, &slot, &config, &card);
    printf("mount: %s\n", esp_err_to_name(result));
    return result == ESP_OK;
}

static void show(const char *path)
{
    char line[80] = "";
    FILE *file = fopen(path, "r");
    if (!file) {
        printf("open %s: %s\n", path + 4, strerror(errno));
        return;
    }
    if (!fgets(line, sizeof line, file))
        line[0] = 0;
    fclose(file);
    line[strcspn(line, "\r\n")] = 0;
    printf("read %s: %s\n", path + 4, line);
}

void app_main(void)
{
    sdmmc_host_t host = SDSPI_HOST_DEFAULT();
    spi_bus_config_t bus = {
        .sclk_io_num = 4, .miso_io_num = 5, .mosi_io_num = 6,
        .quadwp_io_num = -1, .quadhd_io_num = -1, .max_transfer_sz = 4096,
    };
    printf("bus: %s\n", esp_err_to_name(spi_bus_initialize(host.slot, &bus, SPI_DMA_CH_AUTO)));
    if (!mount(&host))
        return;

    DIR *root = opendir("/sd");
    for (struct dirent *entry; root && (entry = readdir(root));)
        printf("file: %s\n", entry->d_name);
    if (root)
        closedir(root);
    show(GIVEN);

    FILE *file = fopen(OWN, "w");
    int written = file && fputs("kept over a second mount\n", file) >= 0;
    written = file && fclose(file) == 0 && written;
    printf("write: %s\n", written ? "done" : strerror(errno));

    printf("unmount: %s\n", esp_err_to_name(esp_vfs_fat_sdcard_unmount("/sd", card)));
    if (!mount(&host))
        return;
    show(OWN);
    printf("end\n");
}
