// Engine unit: STM32F103C8 with an 8 MHz crystal.
// PA0 pedal, PA1 crank sensor (36 teeth), PA6 throttle, PA9 text,
// PA11/PA12 CAN.
#include "stm32f1xx.h"
#include "../car.h"

static volatile uint32_t ms;
static volatile uint32_t teeth;

void SysTick_Handler(void) { ms++; }
void EXTI1_IRQHandler(void)
{
    EXTI->PR = EXTI_PR_PR1;
    teeth++;
}

static void say(const char *s)
{
    while (*s) {
        while (!(USART1->SR & USART_SR_TXE)) {}
        USART1->DR = *s++;
    }
}

static void clocks(void)
{
    RCC->CR |= RCC_CR_HSEON;
    while (!(RCC->CR & RCC_CR_HSERDY)) {}
    FLASH->ACR = FLASH_ACR_PRFTBE | FLASH_ACR_LATENCY_2;
    // APB1 stands 36 MHz and the ADC 14: dividers first, then 72 MHz.
    RCC->CFGR = RCC_CFGR_PPRE1_DIV2 | RCC_CFGR_ADCPRE_DIV6 | RCC_CFGR_PLLSRC | RCC_CFGR_PLLMULL9;
    RCC->CR |= RCC_CR_PLLON;
    while (!(RCC->CR & RCC_CR_PLLRDY)) {}
    RCC->CFGR |= RCC_CFGR_SW_PLL;
    while ((RCC->CFGR & RCC_CFGR_SWS) != RCC_CFGR_SWS_PLL) {}
    SysTick_Config(72000);
}

static void pins(void)
{
    RCC->APB2ENR |= RCC_APB2ENR_IOPAEN | RCC_APB2ENR_AFIOEN | RCC_APB2ENR_USART1EN | RCC_APB2ENR_ADC1EN;
    RCC->APB1ENR |= RCC_APB1ENR_TIM3EN | RCC_APB1ENR_CAN1EN;
    // PA0 analog, PA1 input (pull-up on the board), PA6 timer output 2 MHz.
    GPIOA->CRL = 0x4a444440;
    // PA9 and PA12 driven by their blocks, PA11 input with pull-up.
    GPIOA->CRH = 0x444b84b4;
    GPIOA->BSRR = GPIO_BSRR_BS11;
    AFIO->EXTICR[0] = AFIO_EXTICR1_EXTI1_PA;
    EXTI->FTSR = EXTI_FTSR_TR1;
    EXTI->IMR = EXTI_IMR_MR1;
    NVIC_EnableIRQ(EXTI1_IRQn);
    USART1->BRR = 72000000 / 115200;
    USART1->CR1 = USART_CR1_UE | USART_CR1_TE;
    // 1 kHz, 0 to 1000.
    TIM3->PSC = 71;
    TIM3->ARR = 999;
    TIM3->CCMR1 = TIM_CCMR1_OC1M_2 | TIM_CCMR1_OC1M_1 | TIM_CCMR1_OC1PE;
    TIM3->CCER = TIM_CCER_CC1E;
    TIM3->EGR = TIM_EGR_UG;
    TIM3->CR1 = TIM_CR1_CEN | TIM_CR1_ARPE;
}

static void adc(void)
{
    ADC1->SMPR2 = 7; // 239.5 clocks for channel 0
    ADC1->CR2 = ADC_CR2_ADON;
    for (volatile int i = 0; i < 100; i++) {}
    ADC1->CR2 |= ADC_CR2_RSTCAL;
    while (ADC1->CR2 & ADC_CR2_RSTCAL) {}
    ADC1->CR2 |= ADC_CR2_CAL;
    while (ADC1->CR2 & ADC_CR2_CAL) {}
}
static uint32_t pedal(void)
{
    ADC1->CR2 |= ADC_CR2_ADON;
    while (!(ADC1->SR & ADC_SR_EOC)) {}
    return ADC1->DR;
}

static void can(void)
{
    CAN1->MCR = CAN_MCR_INRQ | CAN_MCR_ABOM;
    while (!(CAN1->MSR & CAN_MSR_INAK)) {}
    // 36 MHz / 4 / (1 + 13 + 4) = 500 kbit/s, read at 78 %.
    CAN1->BTR = (3 << 20) | (12 << 16) | 3;
    // One filter: everything.
    CAN1->FMR |= CAN_FMR_FINIT;
    CAN1->FS1R = 1;
    CAN1->sFilterRegister[0].FR1 = 0;
    CAN1->sFilterRegister[0].FR2 = 0;
    CAN1->FA1R = 1;
    CAN1->FMR &= ~CAN_FMR_FINIT;
    CAN1->MCR &= ~CAN_MCR_INRQ;
}
static void send(uint32_t id, const uint8_t *d, int n)
{
    if (!(CAN1->TSR & CAN_TSR_TME0)) {
        // The last one never got out. What it says is old: take it back.
        CAN1->TSR = CAN_TSR_ABRQ0;
        return;
    }
    uint32_t w[2] = {0, 0};
    for (int i = 0; i < n; i++) {
        w[i / 4] |= (uint32_t)d[i] << 8 * (i % 4);
    }
    CAN1->sTxMailBox[0].TDTR = n;
    CAN1->sTxMailBox[0].TDLR = w[0];
    CAN1->sTxMailBox[0].TDHR = w[1];
    CAN1->sTxMailBox[0].TIR = id << 21 | CAN_TI0R_TXRQ;
}

// There is no C library here, and no C++ that wants to be set up. ST's
// start-up file calls this.
void __libc_init_array(void) {}

int main(void)
{
    clocks();
    pins();
    adc();
    can();
    // Watchdog: 40 kHz / 32, 125 ticks: 100 ms.
    IWDG->KR = 0x5555;
    IWDG->PR = 3;
    IWDG->RLR = 125;
    IWDG->KR = 0xcccc;
    say("engine unit up\r\n");

    uint32_t next = ms, heard = ms, window = ms, count = 0, rpm = 0;
    uint8_t brake = 0, n = 0, limp = 0;
    for (;;) {
        while (CAN1->RF0R & CAN_RF0R_FMP0) {
            uint32_t id = CAN1->sFIFOMailBox[0].RIR >> 21, lo = CAN1->sFIFOMailBox[0].RDLR;
            CAN1->RF0R = CAN_RF0R_RFOM0;
            if (id == ID_BRAKE) {
                heard = ms;
                brake = lo >> 16;
            }
            // The register clears the bit when the next one is there.
            while (CAN1->RF0R & CAN_RF0R_RFOM0) {}
        }
        if ((int32_t)(ms - next) < 0) {
            __WFI();
            continue;
        }
        next += 10;
        IWDG->KR = 0xaaaa;

        // 36 teeth a turn, counted over 100 ms.
        if (ms - window >= 100) {
            uint32_t t = teeth;
            rpm = (t - count) * 60000 / 36 / (ms - window);
            count = t;
            window = ms;
        }
        uint8_t was = limp;
        limp = ms - heard > LOST_MS;
        if (limp != was) {
            say(limp ? "brake unit lost, throttle closed\r\n" : "brake unit back\r\n");
        }
        // The pedal rests at 10 % of the supply and ends at 90 %.
        int32_t p = ((int32_t)pedal() - 410) * 100 / (3686 - 410);
        p = p < 0 ? 0 : p > 100 ? 100 : p;
        if (limp || (brake & BRAKE_PRESSED)) {
            p = 0;
        }
        TIM3->CCR1 = p * 10;
        uint8_t d[5] = {rpm, rpm >> 8, p, limp ? ENGINE_LIMP : 0, n++};
        send(ID_ENGINE, d, sizeof d);
    }
}
