/* STM32F103C8 as a USB serial port (CDC-ACM) on PA11 (D-) and PA12 (D+). When a terminal opens
 * the port it sends "usb ok" and a line of 128 characters, then echoes in capitals.
 *
 * No library: each register is an address from the reference manual RM0008. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))

/* Clocks and flash, RM0008 chapters 7 and 3. */
#define FLASH_ACR REG(0x40022000)
#define RCC_CR REG(0x40021000)
#define RCC_CFGR REG(0x40021004)
#define RCC_APB1ENR REG(0x4002101C)
/* USB, chapter 23. */
#define EPR(n) REG(0x40005C00 + (n) * 4)
#define USB_CNTR REG(0x40005C40)
#define USB_ISTR REG(0x40005C44)
#define USB_DADDR REG(0x40005C4C)
#define USB_BTABLE REG(0x40005C50)
/* The packet memory holds 16-bit words, one in each 32 bits of the address space. `at` is the
 * address the USB sees. */
#define PMA(at) REG(0x40006000 + (at) * 2)
/* The buffer table, four words for each endpoint. */
#define ADDR_TX(n) PMA((n) * 8)
#define COUNT_TX(n) PMA((n) * 8 + 2)
#define ADDR_RX(n) PMA((n) * 8 + 4)
#define COUNT_RX(n) PMA((n) * 8 + 6)

/* Buffers in the packet memory, after the table. */
#define TX0 0x40
#define RX0 0x80
#define TX1 0xC0
#define RX2 0x100
#define TX3 0x140
/* 64 bytes: BL_SIZE and one block. */
#define ROOM_64 0x8400

/* EPnR: the states of a direction, and the types. */
#define STALL 1
#define NAK 2
#define VALID 3
#define CONTROL 0x200
#define INTERRUPT 0x600

/* One direction of an endpoint that is being sent. */
struct stream {
    const uint8_t *data;
    uint32_t left, more;
};
static struct stream control_in, bulk_in;

static uint8_t setup[8], out2[64], in3[128];
static uint32_t address_pending, configured, greeting, line_coding, received;

static const uint8_t device[18] = {
    18, 1, 0x00, 0x02, 2, 0, 0, 64, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 1,
};
static const uint8_t configuration[67] = {
    9, 2, 67, 0, 2, 1, 0, 0x80, 50,
    9, 4, 0, 0, 1, 2, 2, 0, 0,          /* interface 0: communication, ACM */
    5, 0x24, 0x00, 0x10, 0x01,          /* header */
    5, 0x24, 0x01, 0x00, 1,             /* call management */
    4, 0x24, 0x02, 0x02,                /* abstract control */
    5, 0x24, 0x06, 0, 1,                /* union */
    7, 5, 0x81, 3, 8, 0, 16,            /* interrupt IN 1 */
    9, 4, 1, 0, 2, 10, 0, 0, 0,         /* interface 1: data */
    7, 5, 0x02, 2, 64, 0, 0,            /* bulk OUT 2 */
    7, 5, 0x83, 2, 64, 0, 0,            /* bulk IN 3 */
};

/* 8 MHz crystal times 9: 72 MHz, APB1 at half of it, the USB at 72 / 1.5 = 48 MHz. */
static void clocks(void) {
    RCC_CR |= 1 << 16;
    while (!(RCC_CR & 1 << 17)) {}
    FLASH_ACR = 0x12;
    RCC_CFGR = 7 << 18 | 1 << 16 | 4 << 8; /* USBPRE = 0 */
    RCC_CR |= 1 << 24;
    while (!(RCC_CR & 1 << 25)) {}
    RCC_CFGR |= 2;
    while ((RCC_CFGR & 0xC) != 0x8) {}
}

static void usb_start(void) {
    RCC_APB1ENR |= 1 << 23;
    USB_CNTR = 1; /* FRES, with the transceiver on */
    for (volatile uint32_t n = 0; n < 100; n++) {} /* more than tSTARTUP, 1 us */
    USB_CNTR = 0;
    USB_ISTR = 0;
}

/* The state bits of EPnR toggle where 1 is written; the CTR bits stay where 1 is written. */
static void state(uint32_t n, uint32_t shift, uint32_t value) {
    uint32_t now = EPR(n);
    EPR(n) = (now & 0x070F) | 0x8080 | ((now ^ value << shift) & 3 << shift);
}
static void receive_state(uint32_t n, uint32_t value) { state(n, 12, value); }
static void send_state(uint32_t n, uint32_t value) { state(n, 4, value); }

/* A fresh endpoint: both toggles 0, the two states as given. */
static void open(uint32_t n, uint32_t type, uint32_t rx, uint32_t tx) {
    uint32_t now = EPR(n);
    EPR(n) = type | n | ((now ^ (rx << 12 | tx << 4)) & 0x3030) | (now & 0x4040);
}

static void copy_out(uint32_t at, const uint8_t *data, uint32_t count) {
    for (uint32_t k = 0; k < count; k += 2)
        PMA(at + k) = data[k] | (k + 1 < count ? data[k + 1] << 8 : 0);
}

static void copy_in(uint8_t *data, uint32_t at, uint32_t count) {
    for (uint32_t k = 0; k < count; k++) data[k] = PMA(at + (k & ~1u)) >> 8 * (k & 1);
}

/* The next packet of a stream. A full last packet is followed by an empty one if asked. */
static void packet(uint32_t n, uint32_t at, struct stream *s) {
    uint32_t count = s->left < 64 ? s->left : 64;
    copy_out(at, s->data, count);
    COUNT_TX(n) = count;
    s->data += count;
    s->left -= count;
    if (count < 64) s->more = 0;
    send_state(n, VALID);
}

static void start(uint32_t n, uint32_t at, struct stream *s, const uint8_t *data, uint32_t count, uint32_t zlp) {
    s->data = data;
    s->left = count;
    s->more = zlp;
    packet(n, at, s);
}

/* The empty packet that ends a request without data for the host. */
static void acknowledge(void) { start(0, TX0, &control_in, device, 0, 0); }

/* The data stage to the host, then its empty packet back. */
static void reply(const uint8_t *data, uint32_t count, uint32_t wanted) {
    uint32_t zlp = count < wanted;
    if (count > wanted) count = wanted;
    start(0, TX0, &control_in, data, count, zlp);
    receive_state(0, VALID);
}

static void bus_reset(void) {
    USB_ISTR = ~(1u << 10); /* RESET */
    USB_BTABLE = 0;
    ADDR_TX(0) = TX0;
    ADDR_RX(0) = RX0;
    COUNT_RX(0) = ROOM_64;
    address_pending = configured = greeting = line_coding = received = 0;
    control_in.left = control_in.more = 0;
    bulk_in.left = bulk_in.more = 0;
    open(0, CONTROL, VALID, NAK);
    USB_DADDR = 0x80;
}

static void endpoints(void) {
    ADDR_TX(1) = TX1;
    COUNT_TX(1) = 0;
    ADDR_RX(2) = RX2;
    COUNT_RX(2) = ROOM_64;
    ADDR_TX(3) = TX3;
    received = 0;
    bulk_in.left = bulk_in.more = 0;
    open(1, INTERRUPT, 0, NAK);
    open(2, 0, VALID, 0); /* bulk OUT */
    open(3, 0, 0, NAK);   /* bulk IN */
}

static void request(void) {
    uint32_t type = setup[0], code = setup[1], value = setup[2] | setup[3] << 8;
    uint32_t wanted = setup[6] | setup[7] << 8;
    line_coding = 0;
    control_in.left = control_in.more = 0;
    if (type == 0x80 && code == 6 && value == 0x100) {
        reply(device, sizeof device, wanted);
    } else if (type == 0x80 && code == 6 && value == 0x200) {
        reply(configuration, sizeof configuration, wanted);
    } else if (type == 0 && code == 5) { /* SET_ADDRESS */
        address_pending = value & 0x7F;
        acknowledge();
    } else if (type == 0 && code == 9) { /* SET_CONFIGURATION */
        configured = value & 0xFF;
        if (configured) endpoints();
        acknowledge();
    } else if (type == 0x21 && code == 0x20 && wanted == 7) { /* SET_LINE_CODING */
        line_coding = 1;
        receive_state(0, VALID);
    } else if (type == 0x21 && code == 0x22) { /* SET_CONTROL_LINE_STATE: bit 0 is DTR */
        greeting = value & 1;
        acknowledge();
    } else {
        receive_state(0, STALL);
        send_state(0, STALL);
    }
}

/* A finished packet of the last request comes before the next SETUP. */
static void endpoint0(void) {
    uint32_t now = EPR(0);
    if (now & 0x0080) { /* CTR_TX */
        EPR(0) = (now & 0x070F) | 0x8000;
        if (control_in.left || control_in.more) {
            packet(0, TX0, &control_in);
        } else if (address_pending) {
            /* The new address counts after the status stage. */
            USB_DADDR = 0x80 | address_pending;
            address_pending = 0;
        }
    }
    now = EPR(0);
    if (now & 0x8000) { /* CTR_RX */
        uint32_t is_setup = now & 0x800;
        if (is_setup) copy_in(setup, RX0, 8);
        EPR(0) = (now & 0x070F) | 0x0080;
        if (is_setup) {
            request();
        } else if (line_coding) {
            line_coding = 0;
            acknowledge();
        }
    }
}

/* What the bulk IN endpoint sends next. */
static void data(void) {
    static const char hello[] = "usb ok\r\n";
    if ((EPR(3) >> 4 & 3) == VALID) return;
    if (bulk_in.left || bulk_in.more) {
        packet(3, TX3, &bulk_in);
    } else if (greeting == 1) {
        start(3, TX3, &bulk_in, (const uint8_t *)hello, sizeof hello - 1, 1);
        greeting = 2;
    } else if (greeting == 2) {
        for (uint32_t k = 0; k < 126; k++) in3[k] = '0' + k % 10;
        in3[126] = '\r';
        in3[127] = '\n';
        start(3, TX3, &bulk_in, in3, 128, 1); /* two full packets and an empty one */
        greeting = 0;
    } else if (received) {
        uint32_t count = COUNT_RX(2) & 0x3FF;
        copy_in(out2, RX2, count);
        for (uint32_t k = 0; k < count; k++) {
            uint8_t byte = out2[k];
            in3[k] = byte >= 'a' && byte <= 'z' ? byte - 32 : byte;
        }
        received = 0;
        receive_state(2, VALID);
        if (count) start(3, TX3, &bulk_in, in3, count, 1);
    }
}

int main(void) {
    clocks();
    usb_start();
    for (;;) {
        if (USB_ISTR & 1 << 10) bus_reset();
        uint32_t status = USB_ISTR;
        if (status & 0x8000) { /* CTR */
            uint32_t n = status & 15;
            if (n == 0) {
                endpoint0();
            } else {
                uint32_t now = EPR(n);
                if (now & 0x8000 && n == 2) received = 1;
                EPR(n) = (now & 0x070F) | (~now & 0x8080); /* clears the CTR bits seen */
            }
        }
        if (configured) data();
    }
}
