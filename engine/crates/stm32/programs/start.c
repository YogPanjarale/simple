/* Start of a program for a Cortex-M: vector table, .data and .bss. No library is needed. */
#include <stdint.h>

extern uint32_t stack_top, data_from, data_start, data_end, bss_start, bss_end;
int main(void);

__attribute__((noreturn)) void reset(void) {
    uint32_t *from = &data_from;
    for (uint32_t *to = &data_start; to < &data_end;) *to++ = *from++;
    for (uint32_t *to = &bss_start; to < &bss_end;) *to++ = 0;
    main();
    for (;;) {}
}

void halt(void) { for (;;) {} }
__attribute__((weak)) void systick(void) { halt(); }
__attribute__((weak)) void interrupt(void) { halt(); }

__attribute__((section(".vectors"), used)) const void *const vectors[16 + 86] = {
    &stack_top, reset, halt, halt, halt, halt, halt, 0, 0, 0, 0, halt, halt, 0, halt, systick,
    [16 ... 16 + 85] = interrupt,
};
