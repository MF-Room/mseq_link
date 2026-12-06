//! The STM32F413's own flash, which holds the app: erased by sector, programmed a word at a time,
//! straight on the registers (RM0430, section 3.6).
//!
//! The server runs from RAM, so it goes on while the flash is busy. The HAL's `flash` doesn't fit:
//! it erases and programs 8 bits at a time, twice as slow as 32 bits, which the board's 3.3 V
//! allows; it numbers sectors 12 to 15 as a 2 MiB chip's second bank; and it leaves the flags of an
//! earlier error, which fail every operation after.

use core::ptr;

use mseq_link_protocol::{CHIP_FLASH, Fault, ServerChipFlash};
use stm32f4xx_hal::pac::FLASH;

/// Written to KEYR in turn, they unlock the control register.
const KEY_1: u32 = 0x4567_0123;
const KEY_2: u32 = 0xCDEF_89AB;

pub struct ChipFlash {
    flash: FLASH,
}

impl ChipFlash {
    pub fn new(flash: FLASH) -> Self {
        Self { flash }
    }

    /// Unlocks the control register, and clears the flags of earlier errors.
    fn unlock(&self) {
        if self.flash.cr().read().lock().bit_is_set() {
            self.flash.keyr().write(|w| w.key().set(KEY_1));
            self.flash.keyr().write(|w| w.key().set(KEY_2));
        }
        self.flash.sr().write(|w| {
            w.eop().clear();
            w.operr().clear();
            w.wrperr().clear();
            w.pgaerr().clear();
            w.pgperr().clear();
            w.pgserr().clear();
            w.rderr().clear()
        });
    }

    /// Waits for the operation under way to end: whether it failed.
    fn wait(&self) -> bool {
        loop {
            let sr = self.flash.sr().read();
            if sr.bsy().bit_is_clear() {
                return sr.operr().bit_is_set()
                    || sr.wrperr().bit_is_set()
                    || sr.pgaerr().bit_is_set()
                    || sr.pgperr().bit_is_set()
                    || sr.pgserr().bit_is_set();
            }
        }
    }

    /// Locks the control register again, and empties the caches of what the flash held before.
    fn lock(&self, failed: bool) -> Result<(), Fault> {
        self.flash.cr().modify(|_, w| {
            w.pg().clear_bit();
            w.ser().clear_bit();
            w.lock().set_bit()
        });
        // The caches only reset while disabled.
        let acr = self.flash.acr().read();
        let (icen, dcen) = (acr.icen().bit(), acr.dcen().bit());
        self.flash
            .acr()
            .modify(|_, w| w.icen().clear_bit().dcen().clear_bit());
        self.flash
            .acr()
            .modify(|_, w| w.icrst().set_bit().dcrst().set_bit());
        self.flash
            .acr()
            .modify(|_, w| w.icrst().clear_bit().dcrst().clear_bit());
        self.flash
            .acr()
            .modify(|_, w| w.icen().bit(icen).dcen().bit(dcen));
        if failed { Err(Fault::Flash) } else { Ok(()) }
    }
}

impl ServerChipFlash for ChipFlash {
    fn erase_sector(&mut self, sector: u8) -> Result<(), Fault> {
        self.unlock();
        self.flash.cr().modify(|_, w| {
            w.psize().psize32();
            w.pg().clear_bit();
            w.ser().set_bit();
            // Sectors 0 to 15: the F413 has one bank.
            unsafe { w.snb().bits(sector) }
        });
        self.flash.cr().modify(|_, w| w.strt().set_bit());
        let failed = self.wait();
        self.lock(failed)
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), Fault> {
        self.unlock();
        self.flash.cr().modify(|_, w| {
            w.psize().psize32();
            w.ser().clear_bit();
            w.pg().set_bit()
        });
        let mut failed = false;
        // Whole words: `serve` checked it.
        let (words, _) = data.as_chunks::<4>();
        for (word, address) in words.iter().zip((CHIP_FLASH + offset..).step_by(4)) {
            // In the flash, which `serve` checked.
            unsafe { ptr::write_volatile(address as *mut u32, u32::from_le_bytes(*word)) };
            failed = self.wait();
            if failed {
                break;
            }
        }
        self.lock(failed)
    }

    fn read(&mut self, offset: u32, bytes: &mut [u8]) {
        for (byte, address) in bytes.iter_mut().zip(CHIP_FLASH + offset..) {
            // In the flash, which `serve` checked; volatile, as programs change it.
            *byte = unsafe { ptr::read_volatile(address as *const u8) };
        }
    }
}
