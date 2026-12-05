//! USART1, polled: the link to the PC, through the CP2102N of the USB-C port.
//!
//! Straight on the registers, for the baud rate changes the HAL's `Serial` doesn't make.

use cortex_m::peripheral::DWT;
use mseq_objshelf_link_protocol::frame::DELIMITER;
use stm32f4xx_hal::pac::USART1;

/// What [`Uart::receive_frame`] got.
pub enum Received {
    /// A frame, of this length.
    Frame(usize),
    /// An empty frame, or one too long, which is dropped.
    Nothing,
    /// No byte came in the time given.
    Idle,
}

pub struct Uart {
    usart: USART1,
    /// The clock of USART1, APB2's, in Hz.
    clock: u32,
}

impl Uart {
    /// Takes USART1, reset, with its clock and its pins set up, and starts it at `baud`, 8N1.
    pub fn new(usart: USART1, clock: u32, baud: u32) -> Self {
        let mut uart = Self { usart, clock };
        uart.set_baud(baud);
        uart
    }

    /// Switches to `baud`, once the bytes sent so far are out.
    pub fn set_baud(&mut self, baud: u32) {
        if self.usart.cr1().read().ue().bit_is_set() {
            self.flush();
        }
        self.usart.cr1().write(|w| w.ue().clear_bit());
        // Oversampling by 16: the divider is the clock over the baud rate, in sixteenths. At
        // 96 MHz, 2 and 3 Mbaud are exact.
        let divider = (self.clock + baud / 2) / baud;
        self.usart
            .brr()
            .write(|w| unsafe { w.bits(divider as u16) });
        self.usart
            .cr1()
            .write(|w| w.ue().set_bit().te().set_bit().re().set_bit());
    }

    /// Receives bytes up to the next delimiter into `frame`: [`Received::Idle`] if none comes in
    /// `idle_cycles` of the cycle counter.
    pub fn receive_frame(&mut self, frame: &mut [u8], idle_cycles: u32) -> Received {
        let start = DWT::cycle_count();
        while self.usart.sr().read().rxne().bit_is_clear() {
            if DWT::cycle_count().wrapping_sub(start) >= idle_cycles {
                return Received::Idle;
            }
        }
        let mut len = 0;
        let mut too_long = false;
        loop {
            let byte = self.receive();
            if byte == DELIMITER {
                return match len {
                    0 => Received::Nothing,
                    _ if too_long => Received::Nothing,
                    len => Received::Frame(len),
                };
            }
            match frame.get_mut(len) {
                Some(slot) => {
                    *slot = byte;
                    len += 1;
                }
                None => too_long = true,
            }
        }
    }

    /// The next byte. A byte received with a framing or noise error, or after an overrun lost
    /// some, is kept: the frame's CRC then fails, and the PC sends it again.
    fn receive(&mut self) -> u8 {
        while self.usart.sr().read().rxne().bit_is_clear() {
            // Reading SR then DR also clears an overrun, which would otherwise keep RXNE clear.
            if self.usart.sr().read().ore().bit_is_set() {
                self.usart.dr().read();
            }
        }
        self.usart.dr().read().dr().bits() as u8
    }

    pub fn send(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            while self.usart.sr().read().txe().bit_is_clear() {}
            self.usart
                .dr()
                .write(|w| unsafe { w.dr().bits(byte.into()) });
        }
    }

    /// Waits until the last byte is out.
    fn flush(&mut self) {
        while self.usart.sr().read().tc().bit_is_clear() {}
    }
}
