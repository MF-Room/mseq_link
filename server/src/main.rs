//! The server: what mseq_link uploads into the MSeq board's SRAM through the ROM bootloader, and
//! starts. It serves the board's flashes to the PC over USART1, the USB-C port's, until the PC
//! restarts the board: the NOR flash, which holds the app's store, and the chip's own, which holds
//! the app. `mseq_link_protocol::serve` does each request.
//!
//! It runs from RAM, at `0x2000_8000` (`memory.x`): the chip's flash can be erased and programmed
//! under it. It polls, with every interrupt off. The OLED, if the board has one, shows what it does
//! (`screen`).

#![no_std]
#![no_main]

mod board;
mod chip_flash;
mod screen;
mod uart;

use cortex_m_rt::entry;
use mseq_link_protocol::{
    MAX_DATA, Op, Reply, Request,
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
        let nor = board.flash.as_mut().map(|flash| {
            let jedec_id = flash.jedec_id();
            (flash, jedec_id)
        });
        let response = serve(nor, &mut board.chip, &request, &mut data);
        // While the PC waits for the response: it sends nothing meanwhile.
        board.screen.record(&request.op, &response.result);
        if let Ok(len) = frame::encode(&response, &mut scratch, &mut sent) {
            board.uart.send(&sent[..len]);
        }
        match (&request.op, &response.result) {
            (Op::Hello { baud }, Ok(Reply::Hello(_))) => board.uart.set_baud(*baud),
            (Op::Restart, _) => {
                // The response out first.
                board.uart.set_baud(mseq_link_protocol::START_BAUD);
                board::restart();
            }
            _ => {}
        }
    }
}
