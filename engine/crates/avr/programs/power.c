// Counts its starts in the EEPROM and lets the watchdog reset it twice. Then it sleeps in
// power-down: a low level on INT0 and a change on PC0 wake it, and the watchdog's interrupt
// every 125 ms. Each wake-up is told on PD4 to PD7.
#include <avr/eeprom.h>
#include <avr/interrupt.h>
#include <avr/io.h>
#include <avr/sleep.h>
#include <avr/wdt.h>

static volatile unsigned char why;

ISR(INT0_vect) {
    why |= 0x10;
    EIMSK = 0;
}
ISR(PCINT1_vect) { why |= 0x20; }
ISR(WDT_vect) { why |= 0x40; }

int main(void) {
    unsigned char cause = MCUSR;
    MCUSR = 0;
    wdt_disable();
    unsigned char starts = eeprom_read_byte((void *)5);
    starts = starts == 0xff ? 1 : starts + 1;
    eeprom_write_byte((void *)5, starts);
    eeprom_write_byte((void *)(6 + starts), cause);
    DDRD = 0xf0;
    if (starts < 3) {
        wdt_enable(WDTO_30MS);
        for (;;) {}
    }
    PORTD = _BV(PD2);
    PORTC = _BV(PC0);
    EIMSK = _BV(INT0);
    PCICR = _BV(PCIE1);
    PCMSK1 = _BV(PCINT8);
    cli();
    wdt_reset();
    WDTCSR = _BV(WDCE) | _BV(WDE);
    WDTCSR = _BV(WDIE) | _BV(WDP1) | _BV(WDP0); // 125 ms
    sei();
    set_sleep_mode(SLEEP_MODE_PWR_DOWN);
    for (;;) {
        sleep_mode();
        PORTD = _BV(PD2) | why;
        why = 0;
        PORTD = _BV(PD2);
    }
}
