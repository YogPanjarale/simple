// One mistake per letter received on UART0.
#include <stdio.h>
#include "hardware/adc.h"
#include "hardware/flash.h"
#include "hardware/pio.h"
#include "hardware/resets.h"
#include "hardware/structs/sio.h"
#include "hardware/sync.h"
#include "pico/multicore.h"
#include "pico/stdlib.h"

static volatile uint32_t sink;
static volatile bool holding;

static void __noinline read_nowhere(void) {
    sink = *(volatile uint32_t *)0x30000000; // the fault is reported here
}
static uint32_t __noinline deeper(uint32_t n) {
    volatile uint32_t room[32];
    room[n & 31] = n;
    return deeper(n + 1) + room[n & 31];
}
static void core1_deeper(void) { sink = deeper(0); }
static void core1_locks(void) {
    save_and_disable_interrupts();
    spin_lock_unsafe_blocking(spin_lock_instance(17));
    holding = true;
    spin_lock_unsafe_blocking(spin_lock_instance(16));
}
static void core1_reads_flash(void) {
    // Past the cache, as an uncached line would.
    while (1) sink = *(volatile uint32_t *)(XIP_NOCACHE_NOALLOC_BASE + 0x100);
}

int main(void) {
    stdio_init_all();
    puts("ready");
    switch (getchar()) {
        case 'r':
            reset_block(RESETS_RESET_ADC_BITS);
            sink = adc_hw->cs;
            break;
        case 'b':
            read_nowhere();
            break;
        case 's':
            multicore_launch_core1(core1_deeper);
            break;
        case 'f':
            for (int i = 0; i < 9; i++) sio_hw->fifo_wr = i;
            break;
        case 'p':
            for (int i = 0; i < 5; i++) pio0->txf[0] = i;
            break;
        case 'l':
            multicore_launch_core1(core1_locks);
            save_and_disable_interrupts();
            spin_lock_unsafe_blocking(spin_lock_instance(16));
            while (!holding) tight_loop_contents();
            spin_lock_unsafe_blocking(spin_lock_instance(17));
            break;
        case 'u':
            sink = *(volatile uint32_t *)(ADC_BASE + 0x24);
            break;
        case 'x':
            multicore_launch_core1(core1_reads_flash);
            sleep_ms(1);
            flash_range_erase(1024 * 1024, FLASH_SECTOR_SIZE);
            break;
        case 'w':
            save_and_disable_interrupts();
            irq_set_mask_enabled(0xffffffff, false);
            __wfi();
            break;
    }
    puts("done");
    while (1) tight_loop_contents();
}
