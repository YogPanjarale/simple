/* SAMD21G18A as a USB serial port (CDC-ACM) on PA24 (D-) and PA25 (D+). When a terminal opens
 * the port it sends "usb ok" and a line of 128 characters, then echoes in capitals.
 *
 * No library: each register is an address from the datasheet DS40001882. */
#include <stdint.h>

#define REG(address) (*(volatile uint32_t *)(address))
#define REG16(address) (*(volatile uint16_t *)(address))
#define REG8(address) (*(volatile uint8_t *)(address))

/* Clocks and flash, chapters 17, 15 and 22. The APB clock of the USB is on after reset. */
#define SYSCTRL_PCLKSR REG(0x4000080C)
#define SYSCTRL_DFLLCTRL REG16(0x40000824)
#define SYSCTRL_DFLLVAL REG(0x40000828)
#define SYSCTRL_DFLLMUL REG(0x4000082C)
#define GCLK_STATUS REG8(0x40000C01)
#define GCLK_CLKCTRL REG16(0x40000C02)
#define GCLK_GENCTRL REG(0x40000C04)
#define NVMCTRL_CTRLB REG(0x41004004)
/* The factory's calibration of the oscillator and the USB pads, table 10-5. */
#define CALIBRATION1 REG(0x00806024)
/* Pins, chapter 23. */
#define PMUX(group, pin) REG8(0x41004430 + (group) * 0x80 + (pin) / 2)
#define PINCFG(group, pin) REG8(0x41004440 + (group) * 0x80 + (pin))
/* USB device, chapter 32. */
#define USB_CTRLA REG8(0x41005000)
#define USB_SYNCBUSY REG8(0x41005002)
#define USB_CTRLB REG16(0x41005008)
#define USB_DADD REG8(0x4100500A)
#define USB_INTFLAG REG16(0x4100501C)
#define USB_DESCADD REG(0x41005024)
#define USB_PADCAL REG16(0x41005028)
#define EPCFG(n) REG8(0x41005100 + (n) * 0x20)
#define EPSTATUSCLR(n) REG8(0x41005104 + (n) * 0x20)
#define EPSTATUSSET(n) REG8(0x41005105 + (n) * 0x20)
#define EPSTATUS(n) REG8(0x41005106 + (n) * 0x20)
#define EPINTFLAG(n) REG8(0x41005107 + (n) * 0x20)

/* EPSTATUS and EPINTFLAG. */
#define STALLS 0x30
#define OUT_FULL 0x40
#define IN_FULL 0x80
#define OUT_DONE 0x01
#define IN_DONE 0x02
#define SETUP 0x10
/* PCKSIZE: packets of 64 bytes, and an empty one after a full last packet. */
#define SIZE_64 (3u << 28)
#define AUTO_ZLP (1u << 31)

/* A wait that gives up, so a lost host does not stop the program. */
#define WAIT(condition) for (uint32_t n = 200000; !(condition) && n; n--) {}

/* The descriptor of one bank of an endpoint, 32.8. */
struct bank {
    uint32_t address, sizes, extra, status;
};
static volatile struct bank banks[4][2] __attribute__((aligned(4)));

static uint8_t out0[64], in0[128], out2[64], in3[128], notice[8];
static uint32_t address_pending, configured, greeting;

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

/* 48 MHz from the DFLL, held to the frames of the computer (USBCRM, DS 17.6.7.2.2), with one
 * wait state of the flash. */
static void clocks(void) {
    NVMCTRL_CTRLB |= 1 << 1; /* RWS = 1 */
    SYSCTRL_DFLLCTRL = 2;    /* first without ONDEMAND, errata */
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    SYSCTRL_DFLLVAL = (CALIBRATION1 >> 26) << 10 | 512;
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    SYSCTRL_DFLLMUL = 31u << 26 | 511 << 16 | 48000; /* times the 1 kHz of the frames */
    SYSCTRL_DFLLCTRL = 1 << 8 | 1 << 5 | 1 << 2 | 1 << 1; /* CCDIS, USBCRM, MODE, ENABLE */
    while (!(SYSCTRL_PCLKSR & 1 << 4)) {}
    GCLK_GENCTRL = 1 << 16 | 7 << 8; /* generator 0 from the DFLL */
    while (GCLK_STATUS & 0x80) {}
}

/* Endpoint 0 is a control endpoint; it takes SETUP packets at any time. */
static void bus_reset(void) {
    USB_INTFLAG = 1 << 3; /* EORST */
    address_pending = configured = greeting = 0;
    EPCFG(0) = 1 | 1 << 4;
    banks[0][0].address = (uint32_t)out0;
    banks[0][0].sizes = SIZE_64;
    EPSTATUSCLR(0) = OUT_FULL;
}

static void usb_start(void) {
    GCLK_CLKCTRL = 1 << 14 | 6; /* generator 0 to the USB */
    while (GCLK_STATUS & 0x80) {}
    for (uint32_t pin = 24; pin < 26; pin++) PINCFG(0, pin) = 1;
    PMUX(0, 24) = 6 | 6 << 4; /* function G */
    USB_CTRLA = 1;
    while (USB_SYNCBUSY & 1) {}
    uint32_t calibration = CALIBRATION1;
    USB_PADCAL = (calibration >> 18 & 31) | (calibration >> 13 & 31) << 6 | (calibration >> 23 & 7) << 12;
    USB_DESCADD = (uint32_t)banks;
    USB_CTRLA = 2;
    while (USB_SYNCBUSY & 2) {}
    USB_CTRLB = 0; /* full speed, attached */
}

static void send(uint32_t n, const uint8_t *data, uint32_t count, uint32_t flags) {
    banks[n][1].address = (uint32_t)data;
    banks[n][1].sizes = SIZE_64 | flags | count;
    EPINTFLAG(n) = IN_DONE;
    EPSTATUSSET(n) = IN_FULL;
}

/* The empty packet that ends a request without data for the host. */
static void acknowledge(void) { send(0, in0, 0, 0); }

/* The data stage to the host, then its empty packet back. */
static void reply(const uint8_t *data, uint32_t count, uint32_t wanted) {
    uint32_t flags = 0;
    if (count < wanted) flags = AUTO_ZLP;
    else count = wanted;
    for (uint32_t k = 0; k < count; k++) in0[k] = data[k];
    EPINTFLAG(0) = OUT_DONE;
    send(0, in0, count, flags);
    EPSTATUSCLR(0) = OUT_FULL;
}

static void endpoints(void) {
    EPCFG(1) = 4 << 4; /* interrupt IN */
    EPCFG(2) = 3;      /* bulk OUT */
    EPCFG(3) = 3 << 4; /* bulk IN */
    banks[1][1].address = (uint32_t)notice;
    banks[1][1].sizes = 0;
    banks[2][0].address = (uint32_t)out2;
    banks[2][0].sizes = SIZE_64;
    for (uint32_t n = 1; n < 4; n++) EPSTATUSCLR(n) = 3 | STALLS | OUT_FULL | IN_FULL;
}

static void request(void) {
    uint32_t type = out0[0], code = out0[1], value = out0[2] | out0[3] << 8;
    uint32_t wanted = out0[6] | out0[7] << 8;
    EPINTFLAG(0) = SETUP | OUT_DONE;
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
        EPSTATUSCLR(0) = OUT_FULL;
        WAIT(EPINTFLAG(0) & (OUT_DONE | SETUP));
        if (EPINTFLAG(0) & OUT_DONE) {
            EPINTFLAG(0) = OUT_DONE;
            acknowledge();
        }
    } else if (type == 0x21 && code == 0x22) { /* SET_CONTROL_LINE_STATE: bit 0 is DTR */
        greeting = value & 1;
        acknowledge();
    } else {
        EPSTATUSSET(0) = STALLS;
    }
}

/* What the bulk IN endpoint sends next. */
static void data(void) {
    static const char hello[] = "usb ok\r\n";
    if (EPSTATUS(3) & IN_FULL) return;
    if (greeting == 1) {
        for (uint32_t k = 0; k < sizeof hello - 1; k++) in3[k] = hello[k];
        send(3, in3, sizeof hello - 1, AUTO_ZLP);
        greeting = 2;
    } else if (greeting == 2) {
        for (uint32_t k = 0; k < 126; k++) in3[k] = '0' + k % 10;
        in3[126] = '\r';
        in3[127] = '\n';
        send(3, in3, 128, AUTO_ZLP); /* two full packets and an empty one */
        greeting = 0;
    } else if (EPINTFLAG(2) & OUT_DONE) {
        uint32_t count = banks[2][0].sizes & 0x3FFF;
        for (uint32_t k = 0; k < count; k++) {
            uint8_t byte = out2[k];
            in3[k] = byte >= 'a' && byte <= 'z' ? byte - 32 : byte;
        }
        EPINTFLAG(2) = OUT_DONE;
        EPSTATUSCLR(2) = OUT_FULL;
        if (count) send(3, in3, count, AUTO_ZLP);
    }
}

int main(void) {
    clocks();
    usb_start();
    for (;;) {
        if (USB_INTFLAG & 1 << 3) bus_reset();
        if (EPINTFLAG(0) & SETUP) request();
        /* The new address counts after the status stage. */
        if (address_pending && EPINTFLAG(0) & IN_DONE) {
            USB_DADD = 0x80 | address_pending;
            address_pending = 0;
        }
        if (configured) data();
    }
}
