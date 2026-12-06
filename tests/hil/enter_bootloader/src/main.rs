//! For the hardware tests (`tests/hil/run.sh`): at each reset, jumps into the STM32's ROM
//! bootloader, as holding BOOT during RESET does. Flashed in place of the board's app, it lets the
//! tests start the server through the bootloader without anyone at the board, and again after each
//! restart.

#![no_std]
#![no_main]

use cortex_m_rt::entry;
use panic_halt as _;
use stm32f4xx_hal::pac;

/// The system memory, which holds the ROM bootloader: its vector table.
const SYSTEM_MEMORY: u32 = 0x1FFF_0000;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();
    // The system memory at address 0, as when BOOT0 is high: the bootloader expects it there.
    dp.RCC.apb2enr().modify(|_, w| w.syscfgen().set_bit());
    dp.SYSCFG
        .memrmp()
        .modify(|_, w| unsafe { w.mem_mode().bits(0b01) });
    // Its stack pointer and its reset handler, from its vector table.
    unsafe { cortex_m::asm::bootload(SYSTEM_MEMORY as *const u32) }
}
