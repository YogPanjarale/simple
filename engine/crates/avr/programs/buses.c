// SPI: sends 0xA5 and 0x3C at 4 MHz and keeps what comes back. TWI: writes 0x55 to the address
// 0x42, reads one byte from it, then asks the address 0x11, where nobody is. All states and
// bytes go out on the serial port.
#include <avr/io.h>

static void put(unsigned char value) {
    while (!(UCSR0A & _BV(UDRE0))) {}
    UDR0 = value;
}

static unsigned char spi(unsigned char value) {
    SPDR = value;
    while (!(SPSR & _BV(SPIF))) {}
    return SPDR;
}

static void twi(unsigned char control) {
    TWCR = control | _BV(TWINT) | _BV(TWEN);
    while (!(TWCR & _BV(TWINT))) {}
    put(TWSR & 0xf8);
}

int main(void) {
    UBRR0 = 8;
    UCSR0B = _BV(TXEN0);
    PORTB = _BV(PB2);
    DDRB = _BV(PB2) | _BV(PB3) | _BV(PB5);
    SPCR = _BV(SPE) | _BV(MSTR);
    put(spi(0xa5));
    put(spi(0x3c));
    PORTC = _BV(PC4) | _BV(PC5);
    TWBR = 72; // 100 kHz
    twi(_BV(TWSTA));
    TWDR = 0x84;
    twi(0);
    TWDR = 0x55;
    twi(0);
    twi(_BV(TWSTA));
    TWDR = 0x85;
    twi(0);
    twi(0);
    put(TWDR);
    twi(_BV(TWSTA));
    TWDR = 0x22;
    twi(0);
    TWCR = _BV(TWINT) | _BV(TWEN) | _BV(TWSTO);
    for (;;) {}
}
