//! The MSeq PCB: all the server needs to know of it, so that another board would only need another
//! of this module.
//!
//! | Function | Pins | Peripheral |
//! |---|---|---|
//! | Link to the PC: USB-C, through the CP2102N | PA9 TX, PA10 RX | USART1 |
//! | The app's flash: the STM32F413's own, 1.5 MiB | | FLASH |
//! | NOR flash (W25Q16JV, 2 MiB) | PB13 SCK, PB14 MISO, PB15 MOSI, PB12 CS | SPI2 |
//! | FRAM, kept deselected | PB10 CS, pulled up | SPI2 |
//! | Screen (SSD1309 OLED, 128 × 64, header J1), if plugged in | PB6 SCL, PB7 SDA | I2C1, 400 kHz, pulled up on the module |

use embedded_hal::delay::DelayNs;
use embedded_hal_bus::spi::{ExclusiveDevice, NoDelay};
use embedded_storage::nor_flash::ReadNorFlash;
use mseq_drivers::i2c::free_bus;
use mseq_drivers::ssd1309::Ssd1309;
use mseq_drivers::w25q16jv::W25q16jv;
use mseq_link_protocol::START_BAUD;
use stm32f4xx_hal::{
    dwt::DwtExt,
    gpio::{Output, PB6, PB7, PB12, PinState, Pull, Speed},
    i2c::I2c,
    pac::{self, I2C1, SPI2, USART1},
    prelude::*,
    rcc::{self, Enable, Rcc, Reset},
    spi::{Mode, Phase, Polarity, Spi},
};

use crate::chip_flash::ChipFlash;
use crate::screen::Screen;
use crate::uart::Uart;

/// The system clock, mseq_rt's, which the cycle counter counts: USART1 gets it too, on APB2.
pub const SYSCLK_HZ: u32 = 96_000_000;

/// The NOR flash, a W25Q16JV on SPI2.
pub type Flash = W25q16jv<ExclusiveDevice<Spi<SPI2>, PB12<Output>, NoDelay>>;
/// The OLED.
pub type Panel = Ssd1309<I2c<I2C1>>;

pub struct Board {
    /// USART1 at [`START_BAUD`].
    pub uart: Uart,
    /// `None` if the flash didn't answer, or its write protection could not be cleared.
    pub flash: Option<Flash>,
    /// The chip's own flash, the app's.
    pub chip: ChipFlash,
    /// Shows that the server waits, at [`START_BAUD`].
    pub screen: Screen,
}

/// Sets the chip up as the server needs it, whatever the ROM bootloader left: no interrupts, the
/// clocks, the link, the flashes and the screen.
pub fn init() -> Board {
    // The server polls: no interrupt may reach its vector table, the default handlers' only.
    cortex_m::interrupt::disable();
    let mut cp = cortex_m::Peripherals::take().unwrap();
    let dp = pac::Peripherals::take().unwrap();
    cp.SYST.disable_interrupt();
    cp.SYST.disable_counter();

    back_to_hsi(&dp.RCC);
    let mut rcc = dp
        .RCC
        .freeze(rcc::Config::hse(25.MHz()).sysclk(SYSCLK_HZ.Hz()));
    let gpioa = dp.GPIOA.split(&mut rcc);
    let gpiob = dp.GPIOB.split(&mut rcc);

    gpioa.pa9.into_alternate::<7>();
    gpioa.pa10.into_alternate::<7>();
    USART1::enable(&mut rcc);
    USART1::reset(&mut rcc);
    let uart = Uart::new(dp.USART1, rcc.clocks.pclk2().raw(), START_BAUD);

    // As mseq_rt's `shelf::mount`.
    let sck = gpiob.pb13.into_alternate::<5>().speed(Speed::High);
    let miso = gpiob.pb14.into_alternate::<5>();
    let mosi = gpiob.pb15.into_alternate::<5>().speed(Speed::High);
    let cs = gpiob.pb12.into_push_pull_output_in_state(PinState::High);
    let mode = Mode {
        polarity: Polarity::IdleLow,
        phase: Phase::CaptureOnFirstTransition,
    };
    // APB1 / 2, 24 MHz.
    let spi = Spi::new(
        dp.SPI2,
        (Some(sck), Some(miso), Some(mosi)),
        mode,
        25.MHz(),
        &mut rcc,
    );
    let Ok(spi) = ExclusiveDevice::new_no_delay(spi, cs);
    // Also starts the cycle counter, which times the screen's refreshes.
    let mut delay = cp.DWT.constrain(cp.DCB, &rcc.clocks).delay();
    let flash = W25q16jv::new(spi, &mut delay).ok();

    // The module powered up long before: the board went through its bootloader since.
    let panel = i2c(dp.I2C1, gpiob.pb6, gpiob.pb7, &mut rcc, &mut delay)
        .and_then(|i2c| Ssd1309::new(i2c).ok());
    let screen = Screen::new(
        panel,
        flash
            .as_ref()
            .map(|flash| (flash.jedec_id(), flash.capacity() as u32)),
        START_BAUD,
    );

    Board {
        uart,
        flash,
        chip: ChipFlash::new(dp.FLASH),
        screen,
    }
}

/// I2C1, if both lines are idle high, as the OLED module's pull-ups hold them, once [`free_bus`]
/// ended a transfer that a reset cut: `None` without the module, as the HAL's I2C would wait on the
/// bus forever. As mseq_rt's `oled::bus`.
fn i2c(
    i2c1: I2C1,
    scl: PB6,
    sda: PB7,
    rcc: &mut Rcc,
    delay: &mut impl DelayNs,
) -> Option<I2c<I2C1>> {
    // Released, against the internal pull-downs, which only the module's pull-ups overcome.
    let mut scl = scl
        .into_open_drain_output_in_state(PinState::High)
        .internal_resistor(Pull::Down);
    let mut sda = sda
        .into_open_drain_output_in_state(PinState::High)
        .internal_resistor(Pull::Down);
    free_bus(&mut scl, &mut sda, delay).ok()?;
    // A change of mode keeps the pull-downs, which would weaken the high level.
    let scl = scl
        .into_alternate::<4>()
        .set_open_drain()
        .internal_resistor(Pull::None);
    let sda = sda
        .into_alternate::<4>()
        .set_open_drain()
        .internal_resistor(Pull::None);
    Some(I2c::new(i2c1, (scl, sda), 400.kHz(), rcc))
}

/// Resets the chip: with BOOT released, it boots the app in its flash.
pub fn restart() -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}

/// Runs the system clock from the HSI with the PLL off, as after a reset, which the HAL's clock
/// setup expects: the bootloader may have left the PLL running.
fn back_to_hsi(rcc: &pac::RCC) {
    rcc.cr().modify(|_, w| w.hsion().set_bit());
    while rcc.cr().read().hsirdy().bit_is_clear() {}
    rcc.cfgr().modify(|_, w| w.sw().hsi());
    while !rcc.cfgr().read().sws().is_hsi() {}
    rcc.cr().modify(|_, w| w.pllon().clear_bit());
    while rcc.cr().read().pllrdy().bit_is_set() {}
}
