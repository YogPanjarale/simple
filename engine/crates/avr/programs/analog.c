// Reads A0 and the band gap against AVCC and A1 against 1.1 V, sends them, then sets PWM on PD6
// from A0 and a servo pulse of 1.5 ms on PB1.
#define F_CPU 16000000UL
#include <avr/io.h>
#include <avr/sleep.h>
#include <avr/interrupt.h>
#include <util/delay.h>

EMPTY_INTERRUPT(ADC_vect);

static void put(char c) {
    while (!(UCSR0A & _BV(UDRE0))) {}
    UDR0 = c;
}

static void number(unsigned value) {
    for (int shift = 12; shift >= 0; shift -= 4) put("0123456789ABCDEF"[value >> shift & 15]);
    put(' ');
}

static unsigned convert(unsigned char mux) {
    ADMUX = mux;
    ADCSRA = _BV(ADEN) | _BV(ADSC) | 7;
    while (ADCSRA & _BV(ADSC)) {}
    return ADC;
}

int main(void) {
    UBRR0 = 8; // 111111 baud
    UCSR0B = _BV(TXEN0);
    unsigned a0 = convert(_BV(REFS0));
    number(a0);
    number(convert(_BV(REFS0) | 14));
    number(convert(_BV(REFS1) | _BV(REFS0) | 1));
    // One more while the processor sleeps for less noise, once the line is quiet: sleeping
    // stops the serial port.
    _delay_ms(1);
    ADMUX = _BV(REFS0);
    ADCSRA = _BV(ADEN) | _BV(ADIE) | _BV(ADIF) | 7;
    set_sleep_mode(SLEEP_MODE_ADC);
    sei();
    sleep_mode();
    number(ADC);
    DDRD = _BV(PD6);
    OCR0A = a0 >> 2;
    TCCR0A = _BV(COM0A1) | _BV(WGM01) | _BV(WGM00);
    TCCR0B = _BV(CS01) | _BV(CS00);
    DDRB = _BV(PB1);
    ICR1 = 39999;
    OCR1A = 2999;
    TCCR1A = _BV(COM1A1) | _BV(WGM11);
    TCCR1B = _BV(WGM13) | _BV(WGM12) | _BV(CS11);
    for (;;) {}
}
