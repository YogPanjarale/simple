/* Arduino Uno: a traffic light with a button for pedestrians. Red, yellow and green LEDs are on
 * pins 10, 9 and 8 (PB2 to PB0), the button from pin 2 (PD2) to ground with the pull-up of the
 * pin. Green stays until the button was pressed and for three seconds at least; then yellow for
 * one second, red for three, red with yellow for one. Timer 0 counts the milliseconds. The
 * serial port at 9600 baud names each phase.
 *
 * No library: the registers of the ATmega328P, data sheet 7810D. */
#include <avr/interrupt.h>
#include <avr/io.h>
#include <avr/pgmspace.h>
#include <avr/sleep.h>
#include <util/atomic.h>
#include <stdint.h>

#define RED _BV(PB2)
#define YELLOW _BV(PB1)
#define GREEN _BV(PB0)
#define BUTTON _BV(PD2)

static volatile uint32_t now; /* milliseconds */
static volatile uint8_t asked;

ISR(TIMER0_COMPA_vect) {
    static uint8_t held;
    now++;
    /* A press counts once it has lasted 20 ms. */
    if (PIND & BUTTON) held = 0;
    else if (held < 20 && ++held == 20) asked = 1;
}

static uint32_t millis(void) {
    uint32_t value;
    ATOMIC_BLOCK(ATOMIC_RESTORESTATE) { value = now; }
    return value;
}

static void put(PGM_P text) {
    for (char c; (c = pgm_read_byte(text)); text++) {
        while (!(UCSR0A & _BV(UDRE0))) {}
        UDR0 = c;
    }
}

static void show(uint8_t lamps, PGM_P name) {
    PORTB = (PORTB & ~(RED | YELLOW | GREEN)) | lamps;
    put(name);
}

static void wait(uint32_t from, uint32_t length) {
    while (millis() - from < length) sleep_mode();
}

int main(void) {
    DDRB = RED | YELLOW | GREEN;
    PORTD = BUTTON;

    /* Clear on compare: 16 MHz / 64 / 250 is one interrupt each millisecond. */
    TCCR0A = _BV(WGM01);
    OCR0A = 249;
    TIMSK0 = _BV(OCIE0A);
    TCCR0B = _BV(CS01) | _BV(CS00);

    UBRR0 = 103; /* 9600 baud */
    UCSR0B = _BV(TXEN0);
    set_sleep_mode(SLEEP_MODE_IDLE);
    sei();

    for (;;) {
        uint32_t since = millis();
        show(GREEN, PSTR("green\r\n"));
        wait(since, 3000);
        while (!asked) sleep_mode();

        since = millis();
        show(YELLOW, PSTR("yellow\r\n"));
        wait(since, 1000);
        since += 1000;
        show(RED, PSTR("red\r\n"));
        /* A press during red is served by this one. */
        wait(since, 3000);
        asked = 0;
        since += 3000;
        show(RED | YELLOW, PSTR("red yellow\r\n"));
        wait(since, 1000);
    }
}
