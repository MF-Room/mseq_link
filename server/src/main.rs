//! The NOR server: what mseq_objshelf_link uploads into the MSeq board's SRAM through the ROM
//! bootloader, and starts. It serves the board's NOR flash to the PC over USART1, the USB-C port's,
//! until the PC restarts the board: `mseq_objshelf_link_protocol::serve` does each request.
//!
//! It runs from RAM, at `0x2000_8000` (`memory.x`), and leaves the app in the internal flash
//! alone. It polls, with every interrupt off. The OLED, if the board has one, shows what it does
//! (`screen`).

#![no_std]
#![no_main]

mod board;
mod screen;
mod ssd1309;
mod uart;
mod w25q16jv;

use cortex_m_rt::entry;
use mseq_objshelf_link_protocol::{
    Fault, MAX_DATA, Op, Reply, Request, Response,
    frame::{self, MAX_FRAME, MAX_MESSAGE},
    serve,
};
use panic_halt as _;

use crate::uart::Received;

/// How long without a byte makes the link idle, in ms: the screen then shows what was left.
const IDLE_MS: u32 = 300;

#[entry]
fn main() -> ! {
    let mut board = board::init();
    let mut received = [0; MAX_FRAME];
    let mut data = [0; MAX_DATA];
    let mut scratch = [0; MAX_MESSAGE + 4];
    let mut sent = [0; MAX_FRAME];
    loop {
        let len = match board
            .uart
            .receive_frame(&mut received, board::SYSCLK_HZ / 1000 * IDLE_MS)
        {
            Received::Frame(len) => len,
            Received::Nothing => continue,
            Received::Idle => {
                board.screen.idle();
                continue;
            }
        };
        // Damaged: the PC sends it again.
        let Ok(request) = frame::decode::<Request>(&mut received[..len]) else {
            continue;
        };
        let response = match board.flash.as_mut() {
            Some(flash) => serve(flash, &request, &mut data),
            None => Response {
                seq: request.seq,
                result: Err(Fault::Flash),
            },
        };
        // While the PC waits for the response: it sends nothing meanwhile.
        board.screen.record(&request.op, &response.result);
        if let Ok(len) = frame::encode(&response, &mut scratch, &mut sent) {
            board.uart.send(&sent[..len]);
        }
        match (&request.op, &response.result) {
            (Op::Hello { baud }, Ok(Reply::Hello(_))) => board.uart.set_baud(*baud),
            (Op::Restart, _) => {
                // The response out first.
                board.uart.set_baud(mseq_objshelf_link_protocol::START_BAUD);
                board::restart();
            }
            _ => {}
        }
    }
}
