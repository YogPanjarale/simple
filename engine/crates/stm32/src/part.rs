//! What distinguishes one part from another: memories, limits, and the list of
//! peripherals with their clock gates. Everything about registers and pins
//! comes from the generated tables.

use crate::data::Data;
use crate::regs::*;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    F1,
    F4,
}

/// Peripheral types with a model. `None` stands for hardware that exists but is
/// not modelled: accesses raise a finding and read as the reset value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    None,
    Tim,
    Usart,
    Spi,
    I2c,
    Adc,
    AdcCommon,
    Dac,
    Can,
    Dma,
    Rcc,
    Flash,
    Gpio,
    Afio,
    Syscfg,
    Exti,
    Crc,
    Pwr,
    Bkp,
    Rtc,
    Iwdg,
    Wwdg,
    Rng,
    Usb,
    UsbPma,
    Otg,
    Dbg,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dom {
    Ahb1,
    Ahb2,
    Ahb3,
    Apb1,
    Apb2,
}

/// One register block. `en` and `rst` are masks in the domain's ENR and RSTR;
/// `en == 0` means the block is always clocked.
#[derive(Clone, Copy, Debug)]
pub struct DevInfo {
    pub block: &'static str,
    pub kind: Kind,
    pub n: u8,
    pub dom: Dom,
    pub en: u32,
    pub rst: u32,
}

const fn dev(block: &'static str, kind: Kind, n: u8, dom: Dom, en: u32) -> DevInfo {
    DevInfo {
        block,
        kind,
        n,
        dom,
        en,
        rst: en,
    }
}

pub struct Part {
    pub name: &'static str,
    pub package: &'static str,
    pub family: Family,
    /// Which generated table.
    text: &'static str,
    cell: OnceLock<Data>,
    pub devs: &'static [DevInfo],
    pub flash: u32,
    pub sram: u32,
    /// Core-coupled RAM at 0x1000_0000.
    pub ccm: u32,
    pub sysmem: (u32, u32),
    /// DBGMCU_IDCODE.
    pub idcode: u32,
    pub max_hclk: u32,
    pub max_pclk1: u32,
    pub max_pclk2: u32,
    pub max_adc: u32,
    pub irqs: usize,
    /// Pins that are not 5 V tolerant (datasheet pin table, I/O level column).
    pub not_ft: &'static [&'static str],
    /// EXTI lines implemented.
    pub exti: u32,
    /// ADC channel of the temperature sensor.
    pub temp_ch: u8,
}

impl Part {
    pub fn data(&'static self) -> &'static Data {
        self.cell.get_or_init(|| {
            let maps: &[&str] = match self.name {
                "STM32F411CE" => &["f4", "f411"],
                _ if self.f4() => &["f4"],
                _ => &["f1"],
            };
            Data::parse(self.text, maps)
        })
    }
    pub fn f4(&self) -> bool {
        self.family == Family::F4
    }
}

use Dom::*;
use Kind as K;

pub static F1_DEVS: &[DevInfo] = &[
    dev("TIM2", K::Tim, 2, Apb1, RCC_APB1ENR_TIM2EN),
    dev("TIM3", K::Tim, 3, Apb1, RCC_APB1ENR_TIM3EN),
    dev("TIM4", K::Tim, 4, Apb1, RCC_APB1ENR_TIM4EN),
    dev("RTC", K::Rtc, 1, Apb1, 0),
    dev("WWDG", K::Wwdg, 1, Apb1, RCC_APB1ENR_WWDGEN),
    dev("IWDG", K::Iwdg, 1, Apb1, 0),
    dev("SPI2", K::Spi, 2, Apb1, RCC_APB1ENR_SPI2EN),
    dev("USART2", K::Usart, 2, Apb1, RCC_APB1ENR_USART2EN),
    dev("USART3", K::Usart, 3, Apb1, RCC_APB1ENR_USART3EN),
    dev("I2C1", K::I2c, 1, Apb1, RCC_APB1ENR_I2C1EN),
    dev("I2C2", K::I2c, 2, Apb1, RCC_APB1ENR_I2C2EN),
    dev("USB", K::Usb, 1, Apb1, RCC_APB1ENR_USBEN),
    dev("CAN", K::Can, 1, Apb1, RCC_APB1ENR_CAN1EN),
    dev("BKP", K::Bkp, 1, Apb1, RCC_APB1ENR_BKPEN),
    dev("PWR", K::Pwr, 1, Apb1, RCC_APB1ENR_PWREN),
    dev("AFIO", K::Afio, 1, Apb2, RCC_APB2ENR_AFIOEN),
    dev("EXTI", K::Exti, 1, Apb2, 0),
    dev("GPIOA", K::Gpio, 0, Apb2, RCC_APB2ENR_IOPAEN),
    dev("GPIOB", K::Gpio, 1, Apb2, RCC_APB2ENR_IOPBEN),
    dev("GPIOC", K::Gpio, 2, Apb2, RCC_APB2ENR_IOPCEN),
    dev("GPIOD", K::Gpio, 3, Apb2, RCC_APB2ENR_IOPDEN),
    dev("GPIOE", K::Gpio, 4, Apb2, RCC_APB2ENR_IOPEEN),
    dev("ADC1", K::Adc, 1, Apb2, f1::RCC_APB2ENR_ADC1EN),
    dev("ADC2", K::Adc, 2, Apb2, f1::RCC_APB2ENR_ADC2EN),
    dev("TIM1", K::Tim, 1, Apb2, f1::RCC_APB2ENR_TIM1EN),
    dev("SPI1", K::Spi, 1, Apb2, RCC_APB2ENR_SPI1EN),
    dev("USART1", K::Usart, 1, Apb2, f1::RCC_APB2ENR_USART1EN),
    DevInfo {
        block: "DMA1",
        kind: K::Dma,
        n: 1,
        dom: Ahb1,
        en: f1::RCC_AHBENR_DMA1EN,
        rst: 0,
    },
    dev("RCC", K::Rcc, 1, Ahb1, 0),
    dev("FLASH", K::Flash, 1, Ahb1, 0),
    DevInfo {
        block: "CRC",
        kind: K::Crc,
        n: 1,
        dom: Ahb1,
        en: f1::RCC_AHBENR_CRCEN,
        rst: 0,
    },
];

pub static F4_DEVS: &[DevInfo] = &[
    dev("TIM2", K::Tim, 2, Apb1, RCC_APB1ENR_TIM2EN),
    dev("TIM3", K::Tim, 3, Apb1, RCC_APB1ENR_TIM3EN),
    dev("TIM4", K::Tim, 4, Apb1, RCC_APB1ENR_TIM4EN),
    dev("TIM5", K::Tim, 5, Apb1, RCC_APB1ENR_TIM5EN),
    dev("TIM6", K::Tim, 6, Apb1, RCC_APB1ENR_TIM6EN),
    dev("TIM7", K::Tim, 7, Apb1, RCC_APB1ENR_TIM7EN),
    dev("TIM12", K::Tim, 12, Apb1, RCC_APB1ENR_TIM12EN),
    dev("TIM13", K::Tim, 13, Apb1, RCC_APB1ENR_TIM13EN),
    dev("TIM14", K::Tim, 14, Apb1, RCC_APB1ENR_TIM14EN),
    dev("RTC", K::Rtc, 1, Apb1, 0),
    dev("WWDG", K::Wwdg, 1, Apb1, RCC_APB1ENR_WWDGEN),
    dev("IWDG", K::Iwdg, 1, Apb1, 0),
    dev("I2S2ext", K::None, 0, Apb1, RCC_APB1ENR_SPI2EN),
    dev("SPI2", K::Spi, 2, Apb1, RCC_APB1ENR_SPI2EN),
    dev("SPI3", K::Spi, 3, Apb1, RCC_APB1ENR_SPI3EN),
    dev("I2S3ext", K::None, 0, Apb1, RCC_APB1ENR_SPI3EN),
    dev("USART2", K::Usart, 2, Apb1, RCC_APB1ENR_USART2EN),
    dev("USART3", K::Usart, 3, Apb1, RCC_APB1ENR_USART3EN),
    dev("UART4", K::Usart, 4, Apb1, RCC_APB1ENR_UART4EN),
    dev("UART5", K::Usart, 5, Apb1, RCC_APB1ENR_UART5EN),
    dev("I2C1", K::I2c, 1, Apb1, RCC_APB1ENR_I2C1EN),
    dev("I2C2", K::I2c, 2, Apb1, RCC_APB1ENR_I2C2EN),
    dev("I2C3", K::I2c, 3, Apb1, RCC_APB1ENR_I2C3EN),
    dev("CAN1", K::Can, 1, Apb1, RCC_APB1ENR_CAN1EN),
    dev("CAN2", K::Can, 2, Apb1, RCC_APB1ENR_CAN2EN),
    dev("PWR", K::Pwr, 1, Apb1, RCC_APB1ENR_PWREN),
    dev("DAC", K::Dac, 1, Apb1, RCC_APB1ENR_DACEN),
    dev("TIM1", K::Tim, 1, Apb2, f4::RCC_APB2ENR_TIM1EN),
    dev("TIM8", K::Tim, 8, Apb2, f4::RCC_APB2ENR_TIM8EN),
    dev("USART1", K::Usart, 1, Apb2, f4::RCC_APB2ENR_USART1EN),
    dev("USART6", K::Usart, 6, Apb2, RCC_APB2ENR_USART6EN),
    DevInfo {
        block: "ADC1",
        kind: K::Adc,
        n: 1,
        dom: Apb2,
        en: f4::RCC_APB2ENR_ADC1EN,
        rst: RCC_APB2RSTR_ADCRST,
    },
    DevInfo {
        block: "ADC2",
        kind: K::Adc,
        n: 2,
        dom: Apb2,
        en: f4::RCC_APB2ENR_ADC2EN,
        rst: RCC_APB2RSTR_ADCRST,
    },
    DevInfo {
        block: "ADC3",
        kind: K::Adc,
        n: 3,
        dom: Apb2,
        en: f4::RCC_APB2ENR_ADC3EN,
        rst: RCC_APB2RSTR_ADCRST,
    },
    DevInfo {
        block: "ADC_Common",
        kind: K::AdcCommon,
        n: 0,
        dom: Apb2,
        en: 0,
        rst: RCC_APB2RSTR_ADCRST,
    },
    dev("SDIO", K::None, 0, Apb2, RCC_APB2ENR_SDIOEN),
    dev("SPI1", K::Spi, 1, Apb2, RCC_APB2ENR_SPI1EN),
    dev("SPI4", K::Spi, 4, Apb2, RCC_APB2ENR_SPI4EN),
    dev("SYSCFG", K::Syscfg, 1, Apb2, RCC_APB2ENR_SYSCFGEN),
    dev("EXTI", K::Exti, 1, Apb2, 0),
    dev("TIM9", K::Tim, 9, Apb2, f4::RCC_APB2ENR_TIM9EN),
    dev("TIM10", K::Tim, 10, Apb2, f4::RCC_APB2ENR_TIM10EN),
    dev("TIM11", K::Tim, 11, Apb2, f4::RCC_APB2ENR_TIM11EN),
    dev("SPI5", K::Spi, 5, Apb2, RCC_APB2ENR_SPI5EN),
    dev("GPIOA", K::Gpio, 0, Ahb1, RCC_AHB1ENR_GPIOAEN),
    dev("GPIOB", K::Gpio, 1, Ahb1, RCC_AHB1ENR_GPIOBEN),
    dev("GPIOC", K::Gpio, 2, Ahb1, RCC_AHB1ENR_GPIOCEN),
    dev("GPIOD", K::Gpio, 3, Ahb1, RCC_AHB1ENR_GPIODEN),
    dev("GPIOE", K::Gpio, 4, Ahb1, RCC_AHB1ENR_GPIOEEN),
    dev("GPIOF", K::Gpio, 5, Ahb1, RCC_AHB1ENR_GPIOFEN),
    dev("GPIOG", K::Gpio, 6, Ahb1, RCC_AHB1ENR_GPIOGEN),
    dev("GPIOH", K::Gpio, 7, Ahb1, RCC_AHB1ENR_GPIOHEN),
    dev("GPIOI", K::Gpio, 8, Ahb1, RCC_AHB1ENR_GPIOIEN),
    dev("CRC", K::Crc, 1, Ahb1, RCC_AHB1ENR_CRCEN),
    dev("RCC", K::Rcc, 1, Ahb1, 0),
    dev("FLASH", K::Flash, 1, Ahb1, 0),
    dev("DMA1", K::Dma, 1, Ahb1, RCC_AHB1ENR_DMA1EN),
    dev("DMA2", K::Dma, 2, Ahb1, RCC_AHB1ENR_DMA2EN),
    dev("Ethernet_MAC", K::None, 0, Ahb1, RCC_AHB1ENR_ETHMACEN),
    dev("Ethernet_MMC", K::None, 0, Ahb1, RCC_AHB1ENR_ETHMACEN),
    dev("Ethernet_PTP", K::None, 0, Ahb1, RCC_AHB1ENR_ETHMACEN),
    dev("Ethernet_DMA", K::None, 0, Ahb1, RCC_AHB1ENR_ETHMACEN),
    dev("DCMI", K::None, 0, Ahb2, RCC_AHB2ENR_DCMIEN),
    dev("RNG", K::Rng, 1, Ahb2, RCC_AHB2ENR_RNGEN),
];

const MHZ: u32 = 1_000_000;

/// STM32F103x8/xB, medium density. Limits: DS5319 table 9.
const fn f103(name: &'static str, package: &'static str, flash: u32) -> Part {
    Part {
        name,
        package,
        family: Family::F1,
        text: include_str!("data/f103.txt"),
        cell: OnceLock::new(),
        devs: F1_DEVS,
        flash,
        sram: 20 * 1024,
        ccm: 0,
        sysmem: (0x1fff_f000, 0x800),
        idcode: 0x2003_6410,
        max_hclk: 72 * MHZ,
        max_pclk1: 36 * MHZ,
        max_pclk2: 72 * MHZ,
        max_adc: 14 * MHZ,
        irqs: 43,
        not_ft: &[
            "PA0", "PA1", "PA2", "PA3", "PA4", "PA5", "PA6", "PA7", "PB0", "PB1", "PB5", "PC0", "PC1", "PC2", "PC3",
            "PC4", "PC5", "PC13", "PC14", "PC15",
        ],
        exti: 0x7_ffff,
        temp_ch: 16,
    }
}

pub static F103C8: Part = f103("STM32F103C8", "LQFP48", 64 * 1024);
pub static F103CB: Part = f103("STM32F103CB", "LQFP48", 128 * 1024);
pub static F103RB: Part = f103("STM32F103RB", "LQFP64", 128 * 1024);
pub static F103VB: Part = f103("STM32F103VB", "LQFP100", 128 * 1024);

pub static F411CE: Part = Part {
    name: "STM32F411CE",
    package: "UFQFPN48",
    family: Family::F4,
    text: include_str!("data/f411.txt"),
    cell: OnceLock::new(),
    devs: F4_DEVS,
    flash: 512 * 1024,
    sram: 128 * 1024,
    ccm: 0,
    sysmem: (0x1fff_0000, 0x7800),
    idcode: 0x1000_6431,
    max_hclk: 100 * MHZ,
    max_pclk1: 50 * MHZ,
    max_pclk2: 100 * MHZ,
    max_adc: 36 * MHZ,
    irqs: 86,
    not_ft: &["PA0", "PB5"],
    exti: 0x7f_ffff & !(1 << 19 | 1 << 20),
    temp_ch: 18,
};

pub static F407VG: Part = Part {
    name: "STM32F407VG",
    package: "LQFP100",
    family: Family::F4,
    text: include_str!("data/f407.txt"),
    cell: OnceLock::new(),
    devs: F4_DEVS,
    flash: 1024 * 1024,
    sram: 128 * 1024,
    ccm: 64 * 1024,
    sysmem: (0x1fff_0000, 0x7800),
    idcode: 0x1007_6413,
    max_hclk: 168 * MHZ,
    max_pclk1: 42 * MHZ,
    max_pclk2: 84 * MHZ,
    max_adc: 36 * MHZ,
    irqs: 82,
    not_ft: &["PA4", "PA5"],
    exti: 0x7f_ffff,
    temp_ch: 16,
};

/// The F405 is an F407 without Ethernet and camera interface.
pub static F405RG: Part = Part {
    name: "STM32F405RG",
    package: "LQFP64",
    family: Family::F4,
    text: include_str!("data/f405.txt"),
    cell: OnceLock::new(),
    devs: F4_DEVS,
    flash: 1024 * 1024,
    sram: 128 * 1024,
    ccm: 64 * 1024,
    sysmem: (0x1fff_0000, 0x7800),
    idcode: 0x1007_6413,
    max_hclk: 168 * MHZ,
    max_pclk1: 42 * MHZ,
    max_pclk2: 84 * MHZ,
    max_adc: 36 * MHZ,
    irqs: 82,
    not_ft: &["PA4", "PA5"],
    exti: 0x7f_ffff,
    temp_ch: 16,
};
