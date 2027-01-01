// A line at 9600 baud, then every byte that comes in goes back one higher.
#include <avr/interrupt.h>
#include <avr/io.h>
#include <avr/pgmspace.h>

static const char hello[] PROGMEM = "ATmega328P\n";
static volatile int got = -1;

ISR(USART_RX_vect) { got = UDR0; }

static void put(char c) {
    while (!(UCSR0A & _BV(UDRE0))) {}
    UDR0 = c;
}

int main(void) {
    UBRR0 = 103;
    UCSR0B = _BV(RXCIE0) | _BV(RXEN0) | _BV(TXEN0);
    for (const char *p = hello; pgm_read_byte(p); p++) put(pgm_read_byte(p));
    sei();
    for (;;) {
        cli();
        int c = got;
        got = -1;
        sei();
        if (c >= 0) put(c + 1);
    }
}
