/* STM32F103C8 with its CAN on PB8 (RX) and PB9 (TX) through a transceiver, at 500 kbit/s from the
 * 8 MHz of HSI. A second node on the bus answers to PB0 and PB1. Each check prints a line on PA9
 * at 115200 baud.
 *
 * No library: each register is an address from the reference manual RM0008. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))

/* Clocks, RM0008 chapter 7. */
#define RCC_APB2ENR REG(0x40021018)
#define RCC_APB1ENR REG(0x4002101C)
/* Ports and remapping, chapter 9. */
#define GPIOA_CRH REG(0x40010804)
#define GPIOB_CRL REG(0x40010C00)
#define GPIOB_CRH REG(0x40010C04)
#define GPIOB_BSRR REG(0x40010C10)
#define AFIO_MAPR REG(0x40010004)
/* Serial port, chapter 27. */
#define USART1_SR REG(0x40013800)
#define USART1_DR REG(0x40013804)
#define USART1_BRR REG(0x40013808)
#define USART1_CR1 REG(0x4001380C)
/* bxCAN, chapter 24. */
#define CAN_MCR REG(0x40006400)
#define CAN_MSR REG(0x40006404)
#define CAN_TSR REG(0x40006408)
#define CAN_RFR(f) REG(0x4000640C + 4 * (f))
#define CAN_IER REG(0x40006414)
#define CAN_ESR REG(0x40006418)
#define CAN_BTR REG(0x4000641C)
#define CAN_TIR(m) REG(0x40006580 + 16 * (m))
#define CAN_TDTR(m) REG(0x40006584 + 16 * (m))
#define CAN_TDLR(m) REG(0x40006588 + 16 * (m))
#define CAN_TDHR(m) REG(0x4000658C + 16 * (m))
#define CAN_RIR(f) REG(0x400065B0 + 16 * (f))
#define CAN_RDTR(f) REG(0x400065B4 + 16 * (f))
#define CAN_RDLR(f) REG(0x400065B8 + 16 * (f))
#define CAN_RDHR(f) REG(0x400065BC + 16 * (f))
#define CAN_FMR REG(0x40006600)
#define CAN_FM1R REG(0x40006604)
#define CAN_FS1R REG(0x4000660C)
#define CAN_FFA1R REG(0x40006614)
#define CAN_FA1R REG(0x4000661C)
#define CAN_FR1(b) REG(0x40006640 + 8 * (b))
#define CAN_FR2(b) REG(0x40006644 + 8 * (b))
/* USB, chapter 23: it shares its RAM with CAN. */
#define USB_CNTR REG(0x40005C40)
/* Interrupt enables of the core. */
#define NVIC_ISER0 REG(0xE000E100)

/* A wait that gives up, so a broken check still reports. */
#define WAIT(condition) for (uint32_t n = 200000; !(condition) && n; n--) {}

/* 16 quanta of 125 ns: sample after 14, jump 1. */
#define TIMING (1u << 20 | 12u << 16)

static volatile uint32_t errors_seen, state_at_error;

/* CAN status change and error, IRQ 22. */
void interrupt(void) {
    uint32_t number;
    __asm__ volatile("mrs %0, ipsr" : "=r"(number));
    if (number - 16 != 22) return;
    state_at_error = CAN_ESR;
    errors_seen++;
    CAN_MSR = 1 << 2; /* ERRI */
}

static void put(const char *text) {
    for (; *text; text++) {
        while (!(USART1_SR & 1 << 7)) {}
        USART1_DR = (uint8_t)*text;
    }
}

static void hex(uint32_t value) {
    char text[10], *at = text + 9;
    *at = 0;
    do *--at = "0123456789abcdef"[value & 15]; while (value >>= 4);
    *--at = ' ';
    put(at);
}

static void delay(uint32_t loops) {
    for (volatile uint32_t n = loops; n; n--) {}
}

static void send(uint32_t mailbox, uint32_t id, uint32_t length, uint32_t low) {
    CAN_TDTR(mailbox) = length;
    CAN_TDLR(mailbox) = low;
    CAN_TDHR(mailbox) = 0;
    CAN_TIR(mailbox) = id << 21 | 1;
}

/* Into initialisation, set, and out again; 0 if the bus never let it. */
static int restart(uint32_t mcr, uint32_t btr) {
    CAN_MCR = mcr | 1;
    WAIT(CAN_MSR & 1);
    CAN_BTR = btr;
    CAN_MCR = mcr;
    WAIT(!(CAN_MSR & 1));
    return !(CAN_MSR & 1);
}

/* Takes the oldest message of a FIFO into four words. */
static void take(uint32_t fifo, uint32_t *to) {
    to[0] = CAN_RIR(fifo);
    to[1] = CAN_RDTR(fifo);
    to[2] = CAN_RDLR(fifo);
    to[3] = CAN_RDHR(fifo);
    CAN_RFR(fifo) = 1 << 5;
}

/* Frame 0x123 of eight bytes to itself, without the bus. */
static uint32_t self_test(void) {
    uint32_t got[4];
    if (!restart(0, TIMING | 3u << 30)) return 1;
    CAN_TDTR(0) = 8;
    CAN_TDLR(0) = 0x04030201;
    CAN_TDHR(0) = 0x08070605;
    CAN_TIR(0) = 0x123u << 21 | 1;
    WAIT(CAN_TSR & 1);
    if ((CAN_TSR & 0xF) != 3) return 2; /* RQCP and TXOK */
    WAIT(CAN_RFR(0) & 3);
    if ((CAN_RFR(0) & 3) != 1) return 3;
    take(0, got);
    if (got[0] != 0x123u << 21 || got[1] != (8 | 3 << 8)) return 4;
    if (got[2] != 0x04030201 || got[3] != 0x08070605) return 5;
    if (CAN_RFR(0) & 3) return 6;
    CAN_TSR = 1;
    return 0;
}

static void filters(void) {
    CAN_FMR = 1;
    CAN_FA1R = 0;
    CAN_FM1R = 1 << 0 | 1 << 3;  /* lists: banks 0 and 3 */
    CAN_FS1R = 1 << 0 | 1 << 2;  /* one of 32 bits: banks 0 and 2 */
    CAN_FFA1R = 1 << 1;          /* bank 1 to FIFO 1 */
    /* Bank 0: 0x100 and the extended 0x1ABCDEF, numbers 0 and 1 of FIFO 0. */
    CAN_FR1(0) = 0x100u << 21;
    CAN_FR2(0) = 0x1ABCDEFu << 3 | 4;
    /* Bank 1: 0x200 to 0x20F and 0x300 alone, numbers 0 and 1 of FIFO 1. */
    CAN_FR1(1) = (0x7F0u << 5 | 1 << 3) << 16 | 0x200u << 5;
    CAN_FR2(1) = (0x7FFu << 5 | 1 << 3) << 16 | 0x300u << 5;
    /* Bank 2: 0x400 to 0x4FF, number 2 of FIFO 0. */
    CAN_FR1(2) = 0x400u << 21;
    CAN_FR2(2) = 0x700u << 21 | 4;
    /* Bank 3: 0x123 in a list of four of 16 bits, numbers 3 to 6 of FIFO 0. */
    CAN_FR1(3) = (0x123u << 5) << 16 | 0x123u << 5;
    CAN_FR2(3) = (0x123u << 5) << 16 | 0x123u << 5;
    CAN_FA1R = 0xF;
    CAN_FMR = 0;
}

int main(void) {
    RCC_APB2ENR = 1 << 14 | 1 << 3 | 1 << 2 | 1;
    RCC_APB1ENR = 1 << 25;
    GPIOA_CRH = 0x444444B4;                 /* PA9 alternate push-pull */
    GPIOB_CRL = 0x44444422;                 /* PB0, PB1 outputs */
    GPIOB_CRH = 0x444444B4;                 /* PB8 input, PB9 alternate push-pull */
    AFIO_MAPR = 2 << 13;                    /* CAN on PB8 and PB9 */
    USART1_BRR = 69;
    USART1_CR1 = 1 << 13 | 1 << 3;
    NVIC_ISER0 = 1 << 22;

    put("sleeps");
    hex(CAN_MSR & 3);
    put("\r\n");

    filters();
    put("loop");
    hex(self_test());
    put("\r\n");

    /* On the bus: the seven frames of the other node, then an answer. */
    put("join");
    hex(restart(0, TIMING));
    put("\r\n");
    GPIOB_BSRR = 1;
    static uint32_t in[5][4], from[5];
    uint32_t count = 0;
    for (uint32_t n = 100000; count < 5 && n; n--)
        for (uint32_t f = 0; f < 2; f++)
            if (CAN_RFR(f) & 3 && count < 5) {
                from[count] = f;
                take(f, in[count++]);
            }
    for (uint32_t k = 0; k < count; k++) {
        put("got");
        hex(from[k]);
        hex(in[k][1] >> 8 & 0xFF);
        hex(in[k][0]);
        hex(in[k][1] & 15);
        hex(in[k][2]);
        put("\r\n");
    }
    delay(2000);
    send(0, 0x321, 2, 0xADDE);
    WAIT(CAN_TSR & 1);
    put("sent");
    hex(CAN_TSR & 0xF);
    put("\r\n");
    CAN_TSR = 1;

    /* Three mailboxes behind one that is already under way: by identifier, then by order. */
    for (uint32_t order = 0; order < 2; order++) {
        CAN_MCR = order << 2;
        send(0, 0x700, 0, 0);
        send(1, 0x500, 0, 0);
        send(2, 0x300, 0, 0);
        uint32_t taken = CAN_TSR;
        WAIT((CAN_TSR & 0x1C000000) == 0x1C000000);
        put("three");
        hex(taken);
        hex(CAN_TSR);
        put("\r\n");
        CAN_TSR = 0x010101;
        delay(500);
    }
    /* The second of two is taken back before its turn. */
    send(0, 0x600, 0, 0);
    send(1, 0x601, 0, 0);
    CAN_TSR = 1 << 15;                      /* ABRQ1 */
    uint32_t aborted = CAN_TSR;
    WAIT(CAN_TSR & 1);
    put("abort");
    hex(aborted >> 8 & 0xF);
    hex(aborted >> 27 & 1);
    put("\r\n");
    CAN_TSR = 0x0101;

    /* Five frames into a FIFO of three that nobody empties. */
    delay(2000);
    GPIOB_BSRR = 2;
    WAIT(CAN_RFR(0) & 1 << 4);
    put("full");
    hex(CAN_RFR(0));
    while (CAN_RFR(0) & 3) {
        uint32_t message[4];
        take(0, message);
        hex(message[2]);
    }
    put("\r\n");
    CAN_RFR(0) = 1 << 3 | 1 << 4;

    /* Bus-off by a shorted bus, and back: first by hand, then by itself (ABOM). */
    CAN_IER = 1 << 15 | 1 << 10;            /* ERRIE, BOFIE */
    for (uint32_t abom = 0; abom < 2; abom++) {
        CAN_MCR = abom << 6;
        errors_seen = 0;
        put("short\r\n");
        delay(8000);
        send(0, 0x124 + abom, 1, 0x5A);
        WAIT(errors_seen);
        uint32_t esr = state_at_error, tsr = CAN_TSR;
        put("off");
        hex(esr);
        hex(tsr >> 26 & 1);
        put("\r\n");
        if (!abom) {
            delay(8000);                    /* the short is gone by now */
            put("stays");
            hex(CAN_ESR & 7);
            put("\r\n");
            restart(0, TIMING);
        }
        WAIT(CAN_TSR & 1);
        put("back");
        hex(CAN_ESR);
        hex(CAN_TSR & 0xF);
        hex(errors_seen > 1);
        put("\r\n");
        CAN_TSR = 1;
    }

    RCC_APB1ENR |= 1 << 23;
    USB_CNTR = 0;
    put("done\r\n");
    for (;;) {}
}
