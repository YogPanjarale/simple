/* Safety controller, the same program in both chips. STM32F103C8 with an 8 MHz crystal. Each chip
 * reads both contacts of the emergency stop and both relay feedbacks, drives one of the two relays
 * that lie in series, and listens to the other chip.
 *
 *   PA0, PA1  contacts A and B, low: closed     PB0  own relay, high: on
 *   PA4, PA5  feedback A and B, low: released   PB12 low: chip A, high: chip B
 *   PA6       start button, low: pressed        PA9, PA10 to the other chip
 *   PA2       text, 115200 baud                 PB1  coil voltage of the own relay, high: driver off
 *
 * Off is the safe state. A stop is over with the next start; a fault stays until the chip restarts.
 * With HANG the program stands still 300 ms after a start, for the test of the other chip.
 *
 * No library: each register is an address from the reference manual RM0008. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))

#define RCC_CR REG(0x40021000)
#define RCC_CFGR REG(0x40021004)
#define RCC_APB2ENR REG(0x40021018)
#define RCC_APB1ENR REG(0x4002101C)
#define RCC_CSR REG(0x40021024)
#define GPIOA_CRL REG(0x40010800)
#define GPIOA_CRH REG(0x40010804)
#define GPIOA_IDR REG(0x40010808)
#define GPIOA_BSRR REG(0x40010810)
#define GPIOB_CRL REG(0x40010C00)
#define GPIOB_IDR REG(0x40010C08)
#define GPIOB_BSRR REG(0x40010C10)
#define USART1_SR REG(0x40013800)
#define USART1_DR REG(0x40013804)
#define USART1_BRR REG(0x40013808)
#define USART1_CR1 REG(0x4001380C)
#define USART2_DR REG(0x40004404)
#define USART2_BRR REG(0x40004408)
#define USART2_CR1 REG(0x4000440C)
#define IWDG_KR REG(0x40003000)
#define IWDG_PR REG(0x40003004)
#define IWDG_RLR REG(0x40003008)
#define SYSTICK_CSR REG(0xE000E010)
#define SYSTICK_LOAD REG(0xE000E014)
#define NVIC_ISER1 REG(0xE000E104)

#define CR_HSEON (1u << 16)
#define CR_HSERDY (1u << 17)
#define CSR_RMVF (1u << 24)
#define CSR_IWDGRSTF (1u << 29)
#define SR_RXNE (1u << 5)
#define SR_TXE (1u << 7)
#define CR1_TXEIE (1u << 7)
#define CR1_UE_TE (1u << 13 | 1u << 3)
#define CR1_RE_RXNEIE (1u << 2 | 1u << 5)

/* Milliseconds. From an event to PB0 low it takes 10 at most:
 *   contact opens          OPEN + 1
 *   other chip silent      SILENT + 1
 *   own output stuck       TEST + 1, then SEND + 1 until the other chip knows */
#define OPEN 2    /* a contact counts as open after so many readings */
#define CLOSED 20 /* and as closed: longer than it bounces */
#define SEND 2    /* a message to the other chip */
#define SILENT 6  /* three messages missing */
#define TEST 4    /* own output off for some microseconds and read back */
#define DIFFER 50 /* contacts, chips or a relay may disagree for so long */
#define SKEW 20   /* between the starts of the two chips */

enum { A = 1, B = 2, READY = 4, RUN = 8, FAULT = 16 };

static volatile uint32_t ms;
static uint32_t me;       /* 0: chip A, 1: chip B */
static const char *fault; /* why it is off for good */

/* Text for the terminal. */
static char text[256];
static volatile uint8_t text_in, text_out;
static void say(const char *s) {
    while (*s) text[text_in++] = *s++;
    USART2_CR1 |= CR1_TXEIE;
}
static void text_interrupt(void) {
    if (text_out == text_in) USART2_CR1 &= ~CR1_TXEIE;
    else USART2_DR = text[text_out++];
}

/* The other chip. A message is: sender, count, flags, flags inverted, CRC-8 (x^8 + x^2 + x + 1). */
static const uint8_t NAME[2] = {0xa5, 0x5a};
static uint8_t out[5], in[5];
static volatile uint8_t out_at = 5;
static volatile uint8_t heard;     /* anything yet */
static volatile uint8_t its;       /* its flags */
static volatile uint32_t its_time; /* when they came */

static uint8_t crc(const uint8_t *p) {
    uint8_t c = 0;
    for (int i = 0; i < 4; i++) {
        c ^= p[i];
        for (int k = 0; k < 8; k++) c = c & 0x80 ? c << 1 ^ 7 : c << 1;
    }
    return c;
}
static void tell(uint8_t flags) {
    static uint8_t count;
    if (out_at < 5) return;
    out[0] = NAME[me];
    out[1] = count++;
    out[2] = flags;
    out[3] = ~flags;
    out[4] = crc(out);
    out_at = 0;
    USART1_CR1 |= CR1_TXEIE;
}
static void link_interrupt(void) {
    uint32_t sr = USART1_SR;
    if (sr & (SR_RXNE | 1u << 3)) {
        static uint8_t last;
        for (int i = 0; i < 4; i++) in[i] = in[i + 1];
        in[4] = USART1_DR;
        /* A count that stands still is no sign of life. */
        if (in[0] == NAME[!me] && in[2] == (uint8_t)~in[3] && in[4] == crc(in) && (!heard || in[1] != last)) {
            last = in[1];
            its = in[2];
            its_time = ms;
            heard = 1;
        }
    }
    if ((USART1_CR1 & CR1_TXEIE) && (sr & SR_TXE)) {
        if (out_at < 5) USART1_DR = out[out_at++];
        if (out_at == 5) USART1_CR1 &= ~CR1_TXEIE;
    }
}

void systick(void) { ms++; }
/* All interrupts come here; the number says which one it is. */
void interrupt(void) {
    uint32_t number;
    __asm volatile("mrs %0, ipsr" : "=r"(number));
    if (number == 16 + 37) link_interrupt();
    if (number == 16 + 38) text_interrupt();
}

/* The own relay. */
static void relay(int on) { GPIOB_BSRR = on ? 1u : 1u << 16; }
/* Some microseconds after switching: the ULN2003A needs 1, the pin 0.1. */
static uint32_t relay_pins(void) {
    for (volatile int i = 0; i < 10; i++) {}
    return GPIOB_IDR & 3;
}
/* Pin low and coil at 24 V: this is off. */
static int is_off(uint32_t pins) { return pins == 2; }
static void stop_for_good(const char *why) {
    relay(0);
    if (!fault) {
        fault = why;
        say("fault: ");
        say(why);
        say("\r\n");
    }
}

static int clocks(void) {
    RCC_CR |= CR_HSEON;
    for (int i = 0; !(RCC_CR & CR_HSERDY); i++)
        if (i > 100000) return 0;
    RCC_CFGR = 1; /* SW: the crystal */
    while ((RCC_CFGR & 0xc) != 4) {}
    return 1;
}
static void pins(void) {
    RCC_APB2ENR |= 1u << 0 | 1u << 2 | 1u << 3 | 1u << 14; /* AFIO, GPIOA, GPIOB, USART1 */
    RCC_APB1ENR |= 1u << 17;                                /* USART2 */
    /* The reset leaves PB0 low, so the relay stays off when it becomes an output. */
    GPIOB_CRL = 0x44444442;
    GPIOA_CRL = 0x44444a44;
    GPIOA_CRH = 0x444448a4;
    GPIOA_BSRR = 1u << 10; /* pull-up: a missing chip is a quiet line */
    me = GPIOB_IDR >> 12 & 1;
    USART1_BRR = USART2_BRR = 8000000 / 115200;
    USART1_CR1 = CR1_UE_TE | CR1_RE_RXNEIE;
    USART2_CR1 = CR1_UE_TE;
    NVIC_ISER1 = 1u << (37 - 32) | 1u << (38 - 32);
}

/* Is x true for longer than DIFFER? */
static int lasts(uint32_t *since, uint32_t now, int x) {
    if (!x) *since = now;
    return now - *since > DIFFER;
}

int main(void) {
    int clock = clocks();
    uint32_t why = RCC_CSR;
    RCC_CSR |= CSR_RMVF;
    pins();
    SYSTICK_LOAD = 8000 - 1;
    SYSTICK_CSR = 7;
    /* 40 kHz / 4, 150 ticks: 15 ms, 10 to 20 with the tolerance of the LSI. */
    IWDG_KR = 0x5555;
    IWDG_PR = 0;
    IWDG_RLR = 150;
    IWDG_KR = 0xcccc;
    say(me ? "chip B up\r\n" : "chip A up\r\n");
    if (!clock) stop_for_good("no clock");
    if (why & CSR_IWDGRSTF) stop_for_good("the watchdog bit");

    uint32_t now = ms, started = 0, tested = 0, sent = 0, pressed = 0;
    uint32_t contacts = 0, chips = 0, stuck = 0, relays[2] = {0, 0};
    uint8_t open[2] = {0, 0}, shut[2] = {0, 0}, closed = 0;
    int run = 0;
    for (;;) {
        while (ms == now) __asm volatile("wfi");
        now = ms;
        IWDG_KR = 0xaaaa;

        uint32_t pin = GPIOA_IDR;
        for (int i = 0; i < 2; i++) {
            if (pin >> i & 1) {
                shut[i] = 0;
                if (++open[i] >= OPEN) {
                    open[i] = OPEN;
                    closed &= ~(1 << i);
                }
            } else {
                open[i] = 0;
                if (++shut[i] >= CLOSED) {
                    shut[i] = CLOSED;
                    closed |= 1 << i;
                }
            }
        }
        __asm volatile("cpsid i" ::: "memory");
        uint8_t it = its;
        uint32_t quiet = now - its_time;
        __asm volatile("cpsie i" ::: "memory");
        int there = heard && (int32_t)quiet <= SILENT;

        /* Faults that stay. */
        if (heard && !there) stop_for_good("the other chip is silent");
        if (there && (it & FAULT)) stop_for_good("the other chip has a fault");
        if (lasts(&contacts, now, closed == A || closed == B)) stop_for_good("the contacts differ");
        if (lasts(&chips, now, there && ((it ^ closed) & (A | B)))) stop_for_good("the chips read different contacts");
        for (uint32_t i = 0; i < 2; i++) {
            int on = i == me ? run : there && (it & RUN);
            if (lasts(&relays[i], now, (pin >> (4 + i) & 1) != (uint32_t)on))
                stop_for_good(i ? "relay B does not follow" : "relay A does not follow");
        }

        /* Run or not. */
        int good = !fault && closed == (A | B) && there && (it & (A | B)) == (A | B);
        /* The button counts when it is let go, so that a stuck one starts nothing. */
        int go = 0;
        if (!(pin >> 6 & 1)) {
            pressed++;
        } else {
            go = pressed > 20 && pressed < 3000;
            pressed = 0;
        }
        if (run && (!good || (!(it & RUN) && now - started > SKEW))) {
            run = 0;
            relay(0);
            say("stop\r\n");
        } else if (!run && go && good && (it & (READY | RUN))) {
            run = 1;
            started = now;
            relay(1);
            say("run\r\n");
        }

        /* Does the own output do what it is told? */
        if (!run) {
            if (lasts(&stuck, now, !is_off(relay_pins()))) stop_for_good("own output does not switch off");
        } else if (now - tested >= TEST) {
            tested = now;
            relay(0);
            uint32_t off = relay_pins();
            relay(1);
            uint32_t on = relay_pins();
            if (!is_off(off)) stop_for_good("own output does not switch off");
            else if (is_off(on) || !(on & 1)) stop_for_good("own output does not switch on");
        }
        if (fault) {
            run = 0;
            /* Let go of a pin that something else holds; the board pulls it down. */
            GPIOB_CRL = 0x44444444;
        }
#ifdef HANG
        /* A program that stands still with its relay on and its watchdog fed: only the other
         * chip can help. */
        if (run && now - started > 300) {
            __asm volatile("cpsid i" ::: "memory");
            for (;;) IWDG_KR = 0xaaaa;
        }
#endif

        if (now - sent >= SEND) {
            sent = now;
            tell(closed | (good && !run ? READY : 0) | (run ? RUN : 0) | (fault ? FAULT : 0));
        }
    }
}
