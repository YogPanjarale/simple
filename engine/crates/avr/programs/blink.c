// PB5 changes every 500 ms by timer 1 with its interrupt, and the processor sleeps between.
#include <avr/interrupt.h>
#include <avr/io.h>
#include <avr/sleep.h>

ISR(TIMER1_COMPA_vect) { PINB = _BV(PB5); }

int main(void) {
    DDRB = _BV(PB5);
    OCR1A = 31249; // 500 ms of 16 MHz / 256
    TCCR1B = _BV(WGM12) | _BV(CS12);
    TIMSK1 = _BV(OCIE1A);
    sei();
    for (;;) sleep_mode();
}
