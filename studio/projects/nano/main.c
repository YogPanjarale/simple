/* Arduino Nano: a potentiometer on A0 (PC0) sets the angle of a servo on pin 9 (PB1). Timer 1
 * makes 50 pulses a second on OC1A, 0.5 ms long for 0 degrees to 2.4 ms for 180 degrees. The
 * serial port at 9600 baud prints the angle when it has changed.
 *
 * No library: the registers of the ATmega328P, data sheet 7810D. */
#include <avr/io.h>
#include <avr/pgmspace.h>
#include <stdint.h>

/* The timer counts at 2 MHz. */
#define PERIOD 40000u
#define SHORTEST 1000u
#define LONGEST 4800u

static void put(char c) {
    while (!(UCSR0A & _BV(UDRE0))) {}
    UDR0 = c;
}

static void text(PGM_P s) {
    for (char c; (c = pgm_read_byte(s)); s++) put(c);
}

static void number(uint8_t value) {
    if (value >= 100) put('0' + value / 100);
    if (value >= 10) put('0' + value / 10 % 10);
    put('0' + value % 10);
}

static uint16_t measure(void) {
    ADCSRA |= _BV(ADSC);
    while (ADCSRA & _BV(ADSC)) {}
    return ADC;
}

int main(void) {
    UBRR0 = 103; /* 9600 baud */
    UCSR0B = _BV(TXEN0);

    /* AVcc as the reference, input ADC0; 16 MHz / 128 for the converter. */
    ADMUX = _BV(REFS0);
    ADCSRA = _BV(ADEN) | _BV(ADPS2) | _BV(ADPS1) | _BV(ADPS0);

    /* Fast PWM with ICR1 as the top, OC1A high from the start of the period to the compare. */
    ICR1 = PERIOD - 1;
    OCR1A = SHORTEST;
    DDRB = _BV(PB1);
    TCCR1A = _BV(COM1A1) | _BV(WGM11);
    TCCR1B = _BV(WGM13) | _BV(WGM12) | _BV(CS11);

    text(PSTR("Nano is running\r\n"));
    uint8_t shown = 255, periods = 0;
    for (;;) {
        uint16_t value = measure();
        OCR1A = SHORTEST + (uint16_t)((uint32_t)value * (LONGEST - SHORTEST) / 1023);
        uint8_t angle = (uint8_t)(((uint32_t)value * 180 + 511) / 1023);
        /* The angle is printed five times a second at most. */
        if (periods) periods--;
        else if (angle != shown) {
            shown = angle;
            periods = 9;
            text(PSTR("angle "));
            number(angle);
            text(PSTR("\r\n"));
        }
        while (!(TIFR1 & _BV(TOV1))) {}
        TIFR1 = _BV(TOV1);
    }
}
