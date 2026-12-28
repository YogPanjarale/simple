/* Runs every generated case with pseudo-random registers and reports the
 * complete state after it through semihosting. */
#include <stdint.h>
typedef struct { uint32_t r[13], sp, psr, memory, s[32], fpscr; } State;
State state;
uint32_t scratch[1024];
extern void (*const cases[])(void);
extern const uint32_t case_count;
void run_case(void (*code)(void));
static uint32_t seed = 0x2545F491;
static uint32_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed; }
static int semi(int op, const void *arg) {
  register int r0 __asm("r0") = op; register const void *r1 __asm("r1") = arg;
  __asm volatile("bkpt 0xab" : "+r"(r0) : "r"(r1) : "memory"); return r0;
}
static uint32_t value(void) {
  uint32_t v = rnd(), k = rnd() >> 28;
  switch (k) {
    case 0: return 0;
    case 1: return 1;
    case 2: return ~0u;
    case 3: return 0x7fffffff;
    case 4: return 0x80000000;
    case 5: return v & 63;
    case 6: return v & 255;
    case 7: return -(v & 255);
    case 8: return v & 0xffff;
    case 9: return v & 0x80008000;
    default: return v;
  }
}
#ifdef __ARM_FP
static const uint32_t special[] = { 0, 0x80000000, 0x3f800000, 0xbf800000, 0x3f000000, 0x3fc00000, 0xc0200000, 0x7f800000, 0xff800000,
  0x7fc00000, 0xffc12345, 0x7f800001, 0xffa5a5a5, 1, 0x807fffff, 0x00400000, 0x00800000, 0x80800001, 0x7f7fffff, 0xff7fffff,
  0x4f000000, 0xcf000000, 0x4effffff, 0x4f800000, 0x477fe000, 0x477ff000, 0x38800000, 0x33800000, 0x33000000, 0x4b000001, 0x34000000, 0x7e967699 };
static uint32_t fvalue(void) {
  uint32_t v = rnd(), k = rnd() >> 29;
  if (k < 2) return special[v & 31];
  if (k < 5) return (v & 0x807fffff) | ((100 + (rnd() >> 24) % 56) << 23);
  if (k == 5) return (v & 0x807fffff) | ((rnd() & 3) << 23);
  if (k == 6) return (v & 0x80700000) | (127 + (v & 7)) << 23;
  return v;
}
#endif
int main(void) {
  static const char tt[] = ":tt";
  const uint32_t open[3] = { (uint32_t)tt, 4, 3 };
  int out = semi(1, open);
#ifdef __ARM_FP
  *(volatile uint32_t *)0xE000ED88 |= 0xf << 20;
  __asm volatile("dsb\nisb");
#endif
  for (uint32_t i = 0; i < case_count; i++) {
    for (int j = 0; j < 1024; j++) scratch[j] = rnd();
    for (int j = 0; j < 13; j++) state.r[j] = value();
    state.r[5] = (rnd() & 63) * 4;
    state.r[6] = (uint32_t)&scratch[256];
#if __ARM_ARCH_ISA_THUMB == 2
    state.r[7] = (uint32_t)&scratch[320] + (rnd() & 255);
#else
    state.r[7] = (uint32_t)&scratch[320] + (rnd() & 63) * 4;
#endif
    state.r[11] = (uint32_t)&scratch[288];
    state.sp = (uint32_t)&scratch[384];
    state.psr = rnd() & (__ARM_ARCH_ISA_THUMB == 2 ? 0xf80f0000 : 0xf0000000);
#ifdef __ARM_FP
    for (int j = 0; j < 32; j++) state.s[j] = fvalue();
    state.fpscr = rnd() & 0xf0000000;
    uint32_t k = rnd() >> 24;
    if (k < 60) state.fpscr |= (k & 3) << 22;
    if (k & 64) state.fpscr |= 1 << 24;
    if ((k & 0x84) == 0x80) state.fpscr |= 1 << 25;
    if ((k & 0x88) == 0x88) state.fpscr |= 1 << 26;
    if (k & 16) state.fpscr |= 16;
#endif
    run_case(cases[i]);
    uint32_t h = 0;
    for (int j = 0; j < 1024; j++) h = (h << 5 | h >> 27) ^ scratch[j];
    state.memory = h;
#ifdef __ARM_FP
    const uint32_t w[3] = { out, (uint32_t)&state, sizeof state };
#else
    const uint32_t w[3] = { out, (uint32_t)&state, 64 };
#endif
    semi(5, w);
  }
  semi(0x18, (void *)0x20026);
  for (;;) ;
}
