/* Vectors, start-up and the state switch around each case. Thumb-1 only, so
 * that it serves every core. */
.syntax unified
.thumb
.section .vectors, "a"
  .word _stack
  .word _start + 1
  .rept 14
  .word dead + 1
  .endr
.text
/* A fault ends the run, so that the script can name the case. */
.thumb_func
dead: ldr r1, =0x20023
  movs r0, #0x18
  bkpt 0xab
  b dead
.pool
.globl _start
.thumb_func
_start: bl main
  b dead

.globl run_case
.thumb_func
run_case:
  push {r4-r7, lr}
  mov r4, r8
  mov r5, r9
  mov r6, r10
  mov r7, r11
  push {r4-r7}
  mov r1, sp
  ldr r2, =saved
  str r1, [r2]
  adds r0, #0
  str r0, [r2, #4]
  ldr r0, =state
#ifdef __ARM_FP
  add.w r3, r0, #64
  vldmia r3!, {s0-s31}
  ldr r1, [r3]
  vmsr fpscr, r1
#endif
  ldr r1, [r0, #32]
  mov r8, r1
  ldr r1, [r0, #36]
  mov r9, r1
  ldr r1, [r0, #40]
  mov r10, r1
  ldr r1, [r0, #44]
  mov r11, r1
  ldr r1, [r0, #48]
  mov r12, r1
  ldr r1, [r0, #52]
  mov sp, r1
  ldr r1, [r2, #4]
  movs r3, #1
  orrs r1, r3
  mov lr, r1
  ldr r1, [r0, #56]
#ifdef __ARM_FEATURE_DSP
  msr APSR_nzcvqg, r1
#else
  msr APSR_nzcvq, r1
#endif
  ldr r1, [r0, #4]
  ldr r2, [r0, #8]
  ldr r3, [r0, #12]
  ldr r4, [r0, #16]
  ldr r5, [r0, #20]
  ldr r6, [r0, #24]
  ldr r7, [r0, #28]
  ldr r0, [r0]
  bx lr
.pool

.globl case_end
.thumb_func
case_end:
  push {r0-r7}
  mrs r7, APSR
  ldr r0, =state
  mov r1, sp
  adds r1, #32
  str r1, [r0, #52]
  str r7, [r0, #56]
  mov r2, r8
  str r2, [r0, #32]
  mov r2, r9
  str r2, [r0, #36]
  mov r2, r10
  str r2, [r0, #40]
  mov r2, r11
  str r2, [r0, #44]
  mov r2, r12
  str r2, [r0, #48]
  pop {r4-r7}
  stmia r0!, {r4-r7}
  pop {r4-r7}
  stmia r0!, {r4-r7}
#ifdef __ARM_FP
  adds r0, #32
  vstmia r0!, {s0-s31}
  vmrs r1, fpscr
  str r1, [r0]
  movs r1, #0
  vmsr fpscr, r1
#endif
  ldr r0, =saved
  ldr r0, [r0]
  mov sp, r0
  pop {r4-r7}
  mov r8, r4
  mov r9, r5
  mov r10, r6
  mov r11, r7
  pop {r4-r7, pc}
.pool
.bss
saved: .space 8
