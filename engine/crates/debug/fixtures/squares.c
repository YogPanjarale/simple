// A program for the debugger tests, linked for RAM:
// arm-none-eabi-gcc -mcpu=cortex-m0plus -mthumb -g -O0 -nostdlib -Wl,-Ttext=0x20000000 -Wl,-e,main
//     -ffile-prefix-map=$PWD=. squares.c -o squares.elf
volatile unsigned sum;
volatile unsigned crash;

static unsigned square(unsigned n) {
    unsigned result = n * n;
    return result;
}

int main(void) {
    sum = 0;
    crash = 0;
    for (unsigned i = 1;; i++) {
        sum += square(i);
        if (crash)
            *(volatile unsigned *)0xF0000000 = i;
    }
}
