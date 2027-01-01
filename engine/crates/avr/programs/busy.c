// PB5 changes every 500 ms, counted in loops.
#define F_CPU 16000000UL
#include <avr/io.h>
#include <util/delay.h>

int main(void) {
    DDRB = _BV(PB5);
    for (;;) {
        PINB = _BV(PB5);
        _delay_ms(500);
    }
}
