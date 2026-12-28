/* Exceptions, priorities, faults, MPU, stacks and lazy FP state. Everything a
 * handler can see is logged through semihosting. */
#include <stdint.h>
#define W(a) (*(volatile uint32_t *)(a))
#define V7 (__ARM_ARCH_ISA_THUMB == 2)
#define V8 (__ARM_ARCH >= 8)
#define SPECIAL(name) ({ uint32_t v_; __asm volatile("mrs %0, " #name : "=r"(v_)); v_; })
#define SET(name, v) __asm volatile("msr " #name ", %0\nisb" : : "r"(v) : "memory", "cc")
#define SYNC() __asm volatile("dsb\nisb" : : : "memory")
#if V7
#define ICSR W(0xE000ED04)
#define PEND ICSR
#else
/* RETTOBASE does not exist on ARMv6-M, QEMU shows it. */
#define ICSR (W(0xE000ED04) & ~0x800u)
#define PEND W(0xE000ED04)
#endif
#define CCR W(0xE000ED14)
#define SHCSR W(0xE000ED24)
#define CFSR W(0xE000ED28)
#define HFSR W(0xE000ED2C)

/* UFRDY (bit 10) is new in ARMv8-M, QEMU shows it on the M4. */
#define FPCCR (W(0xE000EF34) & (V8 ? ~0u : ~0x400u))

extern uint32_t _stack[];
static uint32_t log_[256], used, out, resume, budget, touch, bad_return, demote[3];
static const void *table[48] __attribute__((aligned(256)));
static uint32_t process[512] __attribute__((aligned(8)));
static uint32_t zone[4096] __attribute__((aligned(16384)));
static uint32_t seed = 0x1234567;
static uint32_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed; }

static int semi(int op, const void *arg) {
  register int r0 __asm("r0") = op; register const void *r1 __asm("r1") = arg;
  __asm volatile("bkpt 0xab" : "+r"(r0) : "r"(r1) : "memory"); return r0;
}
static void flush(void) {
  const uint32_t w[3] = { out, (uint32_t)log_, used * 4 };
  semi(5, w); used = 0;
}
static void put(uint32_t v) { log_[used++] = v; if (used == 256) flush(); }

static void action(void);

uint32_t __attribute__((used)) handler(uint32_t *msp, uint32_t lr) {
  uint32_t n = SPECIAL(IPSR), *f = lr & 4 ? (uint32_t *)SPECIAL(PSP) : msp, cause = 0;
#if V8
  if (!(lr & 1 << 6)) f = msp;
#endif
  put(0xEE000000 | n); put(lr);
#if V7
  /* After a refused return the link register names no usable frame. */
  if (n < 8 && (CFSR & 1 << 18)) { lr = 0xFFFFFFF9; f = msp; }
#endif
  put((uint32_t)f);
  for (int i = 0; i < 6; i++) put(f[i]);
  /* An interrupt pended by a store is taken a few instructions later on QEMU
   * (at the end of its translated block): only synchronous ones have an exact
   * return address. */
  if (n < 14 && n != 12) put(f[6]);
  put(f[7]); put(ICSR); put(SPECIAL(CONTROL)); put(SPECIAL(PRIMASK));
#if V7
  put(SPECIAL(BASEPRI)); put(SPECIAL(FAULTMASK)); put(SHCSR);
  if (n < 8) {
    uint32_t c = CFSR;
    cause = c;     /* bit 20: the stack limit left no room for a frame */
    put(c); put(HFSR);
    if (c & 0x80) put(W(0xE000ED34));
    if (c & 0x8000) put(W(0xE000ED38));
    CFSR = c; HFSR = ~0u; put(CFSR); put(HFSR);
  }
#endif
  if (n >= 3 && n < 11) {
    if (resume) { f[6] = resume & ~1u; f[7] = (cause & 1 << 20 ? 0 : f[7] & ~0x0600FC00u) | 1 << 24; resume = 0; }
    else if (n == 3 && !(f[6] & 1)) { }
  }
#ifdef __ARM_FP
  put(FPCCR); put(W(0xE000EF38));
  if (touch & 1) {
    uint32_t x;
    __asm volatile("vmov s3, %1\nvmrs %0, fpscr\nvmov s30, %1" : "=r"(x) : "r"(n) : "s3", "s30");
    put(x); put(FPCCR);
    if (!(lr & 16)) for (int i = 8; i < 25; i++) put(f[i]);
  }
#endif
  if (demote[0]) { demote[0] = 0; SET(CONTROL, 0); }
  if (budget) { budget--; action(); }
  put(0xEF000000 | n);
  if (bad_return) { lr = bad_return; bad_return = 0; }
  return lr;
}
void __attribute__((naked, used)) entry(void) {
  __asm volatile("mov r1, lr\nmrs r0, MSP\npush {r1, r2}\nbl handler\nadd sp, #8\nbx r0");
}
void start(void);
__attribute__((section(".vectors"), used)) const void *vectors[48] = { _stack, start, [2 ... 47] = entry };

static void svc(void) { __asm volatile("svc 1" : : : "memory"); }

/* One random thing that may cause, mask or cancel exceptions. */
static void action(void) {
  uint32_t k = rnd() >> 28, v = rnd();
  put(0xAC000000 | k);
  switch (k) {
    case 0: case 1: case 2: W(0xE000E200) = 1u << (v & 31); break;
    case 3: W(0xE000E200) = v & rnd() & 0x00ff00ff; break;
    case 4: PEND = 1 << 28; break;
    case 5: PEND = 1 << 26; break;
    case 6: PEND = 1 << 27 | 1 << 25; break;
    case 7: W(0xE000E280) = v; break;
    case 8: W(0xE000E180) = v & rnd(); break;
    case 9: W(0xE000E100) = v; break;
    case 10: SET(PRIMASK, v & 1); break;
#if V7
    case 11: SET(BASEPRI, v & 0xff); break;
    case 12: SET(BASEPRI_MAX, v & 0xff); break;
    case 13: if (SPECIAL(IPSR) != 2 && SPECIAL(IPSR) != 3) SET(FAULTMASK, v & 1); break;
    case 14: W(0xE000EF00) = v & 31; break;
#else
    case 11: __asm volatile("cpsid i\nisb"); break;
    case 12: __asm volatile("cpsie i\nisb"); break;
#endif
    default: if (!SPECIAL(PRIMASK)
#if V7
      && !SPECIAL(BASEPRI) && !SPECIAL(FAULTMASK)
#endif
      && !SPECIAL(IPSR)) svc(); break;
  }
  SYNC();
}

static void priorities(void) {
  for (int round = 0; round < 60; round++) {
#if V7
    W(0xE000ED0C) = 0x05FA0000 | (rnd() & 7) << 8;
    W(0xE000ED18) = rnd();
#endif
    for (int i = 0; i < 8; i++) W(0xE000E400 + 4 * i) = rnd();
    W(0xE000ED1C) = rnd(); W(0xE000ED20) = rnd();
    W(0xE000E100) = ~0u; W(0xE000E280) = ~0u;
    SYNC();
    touch = rnd();
    for (int i = 0; i < 12; i++) { budget = 3; action(); }
    budget = 0;
    SET(PRIMASK, 0);
#if V7
    SET(FAULTMASK, 0); SET(BASEPRI, 0);
#endif
    SYNC();
    put(W(0xE000E200)); put(W(0xE000E100)); put(W(0xE000ED18)); put(W(0xE000ED0C));
    W(0xE000E180) = ~0u;
  }
  for (int i = 0; i < 8; i++) { put(W(0xE000E400 + 4 * i)); W(0xE000E400 + 4 * i) = 0; }
  W(0xE000ED1C) = 0; W(0xE000ED20) = 0;
#if V7
  W(0xE000ED18) = 0; W(0xE000ED0C) = 0x05FA0000;
#endif
  touch = 0;
}

/* Runs one instruction that may fault; the handler continues after it. */
#define TRY(insn, a, b) TRY_THEN(insn, "nop", a, b)
#define TRY_THEN(insn, then, a, b) do { put(0x77000000 | __LINE__); \
  __asm volatile("ldr r3, =9f\nstr r3, [%2]\nmovs r4, %0\nmovs r5, %1\n" insn "\nnop\nb 9f\n.pool\n.balign 4\n9: " then "\nmov %0, r4\nmov %1, r5" \
    : "+l"(a), "+l"(b) : "l"(&resume) : "r3", "r4", "r5", "r6", "r7", "lr", "memory", "cc"); \
  resume = 0; put(a); put(b); } while (0)

static void faults(void) {
  uint32_t a = 0, b = 0;
  TRY("udf #3", a, b);
  a = 0xB0000000; TRY("ldr r5, [r4]", a, b);
  a = 0xB0000000; b = 5; TRY("str r5, [r4]", a, b);
  a = 0xB0000001; TRY("bx r4", a, b);
#if !V7       /* both a refused fetch and no Thumb state: either may win */
  a = 0xE0000000; TRY("bx r4", a, b);
#endif
  a = (uint32_t)faults & ~1u; TRY("bx r4", a, b);
#if V7
  a = 0xF0000001; TRY("bx r4", a, b);
  /* On ARMv6-M QEMU executes from the peripheral region, which is wrong. */
  a = 0x40080001; TRY("blx r4", a, b);
  a = 0xB0000004; b = 7; TRY("ldmia r4!, {r5, r6, r7}", a, b);
  a = (uint32_t)process + 1; TRY("ldmia r4!, {r5, r6, r7}", a, b);
  a = (uint32_t)process + 2; TRY("ldrd r5, r6, [r4]", a, b);
  a = (uint32_t)process + 2; TRY("ldrex r5, [r4]", a, b);
  a = 100; b = 0; TRY("udiv r4, r4, r5", a, b);
  /* isb: QEMU loses register writes of the same block when a division traps. */
  CCR |= 1 << 4; a = 100; TRY("isb\nudiv r4, r4, r5", a, b); a = 100; TRY("isb\nsdiv r4, r4, r5", a, b); CCR &= ~(1u << 4);
  a = (uint32_t)process + 1; TRY("ldr r5, [r4]", a, b);
  CCR |= 1 << 3; SYNC();
  a = (uint32_t)process + 1; TRY("ldr r5, [r4]", a, b); TRY("strh r5, [r4, #2]", a, b); TRY("ldrh r5, [r4, #1]", a, b);
  CCR &= ~(1u << 3); SYNC();
  TRY("mrc p5, 0, r5, c1, c2, 3", a, b);
  TRY("mcrr p6, 1, r4, r5, c2", a, b);
  TRY("cdp p7, 1, c1, c2, c3, 4", a, b);
  a = 0xB0000000; TRY("ldr r5, [r4, #4]!", a, b); TRY("str r5, [r4], #4", a, b); TRY("ldrd r5, r6, [r4, #8]!", a, b);
  /* A fault inside an IT block records its state. */
  a = 0; TRY("cmp r4, #0\nittet eq\nmoveq r5, #1\nudfeq #1\nmovne r5, #3\nmoveq r5, #4", a, b);
  a = 0xB0000000; TRY("cmp r4, #0\nitte ne\nldrne r5, [r4]\nmovne r5, #3\nmoveq r5, #4", a, b);
#endif
}

static void stacks(void) {
  for (int i = 0; i < 24; i++) {
    uint32_t sp = (uint32_t)&process[400] - 4 * (i >> 2 & 1);
#if V7
    if (i >= 16) CCR ^= 1 << 9;
#endif
    SET(PSP, sp);
    /* Unprivileged code cannot get its rights back: the last handler does it. */
    demote[1] = i & (V7 ? 3 : 2);     /* QEMU's M0 has no unprivileged mode, the M0+ does */
    __asm volatile("mov r4, %0\nldr r3, [r4, #4]\nmsr CONTROL, r3\nisb\ncmp r1, r1\nmovs r0, #5\nmovs r1, #6\nmovs r2, #7\n"
#if V7
      "ittee eq\nsvceq 2\naddeq r0, #1\naddne r0, #2\nsvcne 3\n"
#else
      "svc 2\n"
#endif
      "mrs r1, CONTROL\nmsr PRIMASK, r0\nmrs r0, PRIMASK\nstr r0, [r4, #4]\nstr r1, [r4, #8]\ncpsie i\nmovs r0, #1\nstr r0, [r4]\nsvc 4\nmovs r0, #0\nmsr CONTROL, r0\nisb"
      : : "r"(demote) : "r0", "r1", "r2", "r3", "r4", "cc", "memory");
    put(demote[1]); put(demote[2]); put(SPECIAL(PSP)); put(SPECIAL(CONTROL));
    SET(PRIMASK, 0);
  }
}

/* ARMv6-M has no DebugMonitor whose priority could be set; QEMU keeps one.
 * NSACR has bits for coprocessors 0 to 7 here, for the RP2350. */
#define READ(r) (W(0xE000E000 + (r)) & ~((r) == 0xD20 && !V7 ? 0xFFu : (r) == 0xD8C ? 0xFFu : 0u))
static void registers(void) {
  /* Not CPUID and ID_ISAR: revisions differ on purpose, and QEMU gives the M4
   * the instruction set registers of the M3. CCR.STKALIGN resets to 0 on the
   * M3 r1p1 that the STM32F1 has. */
  static const uint16_t at[] = { 0xD04, 0xD0C, 0xD10, 0xD14, 0xD1C, 0xD20,
#if V7 && !V8
    0x004,      /* the number of interrupts of the an505 is another one */
#endif
#if V7
    0xD18, 0xD24, 0xD28, 0xD2C, 0xD40, 0xD44, 0xD48, 0xD4C, 0xD50, 0xD54, 0xD58, 0xD5C, 0xD88, 0xD90,
    0xF34, 0xF3C, 0xF40, 0xF44, 0xF48,
#endif
  };
  for (unsigned i = 0; i < sizeof at / 2; i++) { put(at[i]); put(at[i] == 0xD04 ? ICSR : W(0xE000E000 + at[i]) | (at[i] == 0xD14) << 9); }
  static const uint16_t rw[] = { 0xD14, 0xD1C, 0xD20, 0x100, 0x180, 0x400, 0x41C,
#if !V8
    0x420,
#endif
#if V7
    0xD18, 0xD24, 0xD94, 0xD9C, 0xDA0, 0xF34, 0xF38, 0xF3C,
#endif
#if V8
    0xDC0, 0xDC4, 0xD8C, 0x380,
#endif
  };
  for (unsigned i = 0; i < sizeof rw / 2; i++) {
    uint32_t a = 0xE000E000 + rw[i], old = W(a);
    if (rw[i] == 0xD94) old = 0;
    put(rw[i]);
    /* Ones that would change how this very test runs are kept. */
    uint32_t keep = rw[i] == 0xD14 ? (V8 ? ~0x31Au : ~0x31Bu) : rw[i] == 0xD94 ? ~0u : rw[i] == 0xD24 ? ~0x70000u : rw[i] == 0xD9C && !V8 ? 0x10 : 0;
    W(a) = ~keep | old; SYNC(); put(READ(rw[i])); W(a) = keep & old; SYNC(); put(READ(rw[i])); W(a) = old;
  }
  W(0xE000E180) = ~0u; W(0xE000E280) = ~0u;
  SET(PSP, ~0u); put(SPECIAL(PSP));
#if V7
  SET(BASEPRI, ~0u); put(SPECIAL(BASEPRI)); SET(BASEPRI_MAX, 0); put(SPECIAL(BASEPRI)); SET(BASEPRI, 0);
#endif
}

#if V7
static void mpu(void) {
  if (!W(0xE000ED90)) return;
  for (int i = 0; i < 4096; i++) zone[i] = 0x47704770;
  for (int round = 0; round < 80; round++) {
    W(0xE000ED94) = 0;
    for (int i = 0; i < 8; i++) {
      W(0xE000ED98) = i;
#if V8
      uint32_t a = (uint32_t)zone + (rnd() & 0x3fe0), b = a + (rnd() & 0x1fe0), top = (uint32_t)zone + 0x3fe0;
      if (b > top) b = top;
      W(0xE000ED9C) = a | (rnd() & 7); W(0xE000EDA0) = b | ((rnd() & 3) != 0);
#else
      uint32_t bits = 5 + rnd() % 10, size = 1u << bits;
      W(0xE000ED9C) = (uint32_t)zone + (rnd() & 0x3fff & ~(size - 1));
      W(0xE000EDA0) = ((rnd() & 3) == 0) << 28 | "\0\1\2\3\5\6\7"[rnd() % 7] << 24 | (rnd() >> 16 & 7) << 16 | (bits >= 8 && (rnd() & 1) ? rnd() & 0xff00 : 0) | (bits - 1) << 1 | ((rnd() & 3) != 0);
#endif
    }
    for (int i = 0; i < 8; i++) { W(0xE000ED98) = i; put(W(0xE000ED9C)); put(W(0xE000EDA0)); }
    W(0xE000ED94) = 5 | (rnd() & 2); SYNC();
    for (int i = 0; i < 16; i++) {
      uint32_t a = (uint32_t)zone + (rnd() & 0x3ffc), b = 0x47704770;
      /* Empties the TLB of QEMU, which mixes up subregions of one page. */
      W(0xE000ED94) = W(0xE000ED94); SYNC();
      switch (rnd() & 7) {
        case 0: TRY("ldr r5, [r4]", a, b); break;
        case 1: TRY("str r5, [r4]", a, b); break;
        case 2: TRY("ldrt r5, [r4]", a, b); break;
        case 3: TRY("strt r5, [r4]", a, b); break;
        case 4: TRY("ldrsht r5, [r4, #2]", a, b); break;
        case 5: a |= 1; TRY("blx r4", a, b); break;
        case 6: TRY("ldmia r4!, {r5, r6}", a, b); break;
#if V8
        default: TRY("tt r5, r4", a, b); TRY("ttt r5, r4", a, b); TRY("tta r5, r4", a, b); TRY("ttat r5, r4", a, b); break;
#else
        default: TRY("strb r5, [r4]", a, b); break;
#endif
      }
    }
  }
  W(0xE000ED94) = 0; SYNC();
}
#endif

#ifdef __ARM_FP
static void floating(void) {
  uint32_t a = 1, b = 2;
  W(0xE000ED88) = 0; SYNC();
  TRY("vmov s0, r4", a, b); TRY("vldr s0, [sp]", a, b); TRY("vmrs r5, fpscr", a, b);
  W(0xE000ED88) = 0xf << 20; SYNC();
  for (int i = 0; i < 64; i++) {
    static uint32_t s[33];
    uint32_t sp = (uint32_t)&process[400] - 4 * (i & 1);
    W(0xE000EF34) = (W(0xE000EF34) & ~(3u << 30)) | (uint32_t)(i >> 1 & 3) << 30;
    W(0xE000EF3C) = rnd() & 0x07c00000;
    SET(CONTROL, 0);
    put(SPECIAL(CONTROL));
    for (int j = 0; j < 32; j++) s[j] = rnd();
    s[32] = rnd() & 0xf7c0009f;
    touch = i >> 3 & 1; budget = i >> 4 & 3;
    SET(PSP, sp);
    /* Half of the rounds on the process stack; back to the main one before C goes on. */
    uint32_t c = i >> 4 & 2, *s_ = s;
    __asm volatile("msr CONTROL, %1\nisb\nvldmia %0!, {s0-s31}\nldr r1, [%0]\nvmsr fpscr, r1\nsvc 9\nvmrs r1, fpscr\nstr r1, [%0]\nvstmdb %0!, {s0-s31}\n"
      "mrs %1, CONTROL\nbic r1, %1, #2\nmsr CONTROL, r1\nisb" : "+l"(s_), "+l"(c) : : "r1", "memory");
    put(c);
    for (int j = 0; j < 33; j++) put(s[j]);
    put(FPCCR); put(W(0xE000EF38));
    /* A handler that starts with a clean FP context of its own. */
    __asm volatile("vldmia %0, {s0-s31}\nsvc 10\nvstmia %0, {s0-s31}" : : "l"(s) : "memory");
    for (int j = 0; j < 32; j++) put(s[j]);
    SET(PRIMASK, 0); SET(BASEPRI, 0); SET(FAULTMASK, 0);
    W(0xE000E180) = ~0u; W(0xE000E280) = ~0u;
  }
  budget = touch = 0;
}
#endif

#if V7
static void returns(void) {
  static const uint32_t bad[] = { 0xFFFFFFF5, 0xFFFFFFF1, 0xFFFFFFFF, 0xFFFFFFE0, 0xFFFFFFF0 };
  uint32_t a = 0, b = 0;
  for (unsigned i = 0; i < sizeof bad / 4; i++) {
    if (V8 && i > 1) break;
    bad_return = bad[i];
    TRY("svc 6", a, b);
    bad_return = 0;
  }
}
#endif

#if V8
/* Local variables live on the main stack: back to it before C goes on. */
#define BACK "mov r6, #0\nmsr CONTROL, r6\nisb"
static void limits(void) {
  uint32_t a, b = 0;
  SET(PSPLIM, 0xffffffff); put(SPECIAL(PSPLIM)); SET(MSPLIM, 0x1003); put(SPECIAL(MSPLIM));
  /* Room for the frame of the fault, but not for more than 32 bytes below it. */
  SET(PSPLIM, (uint32_t)&process[384]); SET(PSP, (uint32_t)&process[400]);
  for (int i = 0; i < 2; i++) {
    a = SPECIAL(PSP);
    TRY_THEN("mov r6, #2\nmsr CONTROL, r6\nisb\nsub sp, #32\nmov r5, sp\nsub sp, #40\n", BACK, a, b);
    SET(PSP, (uint32_t)&process[400]);
    TRY_THEN("mov r6, #2\nmsr CONTROL, r6\nisb\nsub sp, #32\npush.w {r0, r1, r2, r3, r4, r5, r6, r7, r8}\n", BACK, a, b);
    SET(PSP, (uint32_t)&process[400]);
    TRY_THEN("mov r6, #2\nmsr CONTROL, r6\nisb\nsub sp, #32\nstr r4, [sp, #-36]!\n", BACK, a, b);
    SET(PSP, (uint32_t)&process[400]);
    TRY_THEN("mov r6, #2\nmsr CONTROL, r6\nisb\nsub sp, #32\nstrd r4, r5, [sp, #-40]!\n", BACK, a, b);
    SET(PSP, (uint32_t)&process[400]);
    /* No room for the frame itself: nothing is stacked, so r0-r3 and r12 come back as they may. */
    __asm volatile("ldr r3, =9f\nstr r3, [%0]\nmov r6, #2\nmsr CONTROL, r6\nisb\nsub sp, #48\nsvc 7\nb 9f\n.pool\n.balign 4\n9: " BACK
      : : "r"(&resume) : "r0", "r1", "r2", "r3", "r6", "r12", "lr", "memory", "cc");
    resume = 0;
    SET(PSP, (uint32_t)&process[400]);
    put(CFSR); CFSR = ~0u;
  }
  SET(PSPLIM, 0); SET(MSPLIM, 0);
}
#endif

void start(void) {
  static const char tt[] = ":tt";
  const uint32_t open[3] = { (uint32_t)tt, 4, 3 };
  out = semi(1, open);
  registers();
  /* Loads and stores report exactly: QEMU has no write buffer. */
#if V7
  W(0xE000E008) = 2;
  for (int i = 0; i < 48; i++) table[i] = vectors[i];
  W(0xE000ED08) = (uint32_t)table; SYNC();
  CCR = (CCR & ~0x118u) | 1 << 9;
#endif
#ifdef __ARM_FP
  W(0xE000ED88) = 0xf << 20; SYNC();
#endif
  priorities();
#if V7
  /* First with every fault escalated to HardFault, then with its own handler. */
  faults();
  SHCSR |= 7 << 16 | V8 << 19; SYNC();
#endif
  faults();
#if V7
  returns();
  mpu();
#endif
  stacks();
#ifdef __ARM_FP
  floating();
#endif
#if V8
  limits();
#endif
  flush();
  semi(0x18, (void *)0x20026);
  for (;;) ;
}
