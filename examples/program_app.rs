//! Writes an app into the MSeq board's chip flash, through its USB-C port alone, then starts it:
//! `cargo run --release --example program_app -- <the app's ELF>`, the ELF that cargo builds for
//! the board, such as mseq_rt's demo, `demo/target/thumbv7em-none-eabihf/board/demo`.
//!
//! An installer that also gives the app its data inserts it between `program_app` and `restart`,
//! as `preconfigure` does.

use std::time::{Duration, Instant};

use mseq_link::{Board, Error, Options};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("give the app's ELF: cargo run --release --example program_app -- <ELF>")?;
    let elf = std::fs::read(&path)?;

    let board = connect()?;
    let start = Instant::now();
    board.program_app(&elf)?;
    println!(
        "Wrote {} in {:.1} s: the board starts it.",
        path.to_string_lossy(),
        start.elapsed().as_secs_f32()
    );
    board.restart()?;
    Ok(())
}

/// The board: its bootloader or a server left running, else its bootloader once the user starts
/// it, asked only then, as `connect` then sends nothing that could mislead a bootloader starting.
fn connect() -> Result<Board, Error> {
    match Board::connect(&Options::default()) {
        Err(Error::NoBoard(_)) => {
            println!(
                "Start the board's bootloader: hold BOOT, press and release RESET, release BOOT."
            );
            println!("If nothing happens within 5 seconds, do it again.");
            Board::connect(&Options {
                wait: Duration::from_secs(60),
                ..Options::default()
            })
        }
        result => result,
    }
}
