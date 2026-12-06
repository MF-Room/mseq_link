//! Writes an app's settings to the MSeq board's store, then shows what the store holds:
//! `cargo run --release --example preconfigure`, with the board's USB-C port plugged in.
//!
//! The types are the app's: the board's firmware reads `settings` as a `Settings`, of the same
//! crate and module, as objshelf tells types apart by name.

use std::time::Duration;

use get_size2::GetSize;
use mseq_link::{Board, Error, Options};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, GetSize)]
struct Settings {
    tempo: u16,
    swing: u8,
}

fn main() -> Result<(), Error> {
    let board = connect()?;
    let nor = board.info().nor.ok_or(Error::NoNor)?;
    println!(
        "Board's flash: JEDEC ID {:02X?}, {} KiB, at {} baud",
        nor.jedec_id,
        nor.capacity / 1024,
        board.baud()
    );

    let mut shelf = board.mount(None)?;
    // To change an object, remove it, then insert it.
    match shelf.remove("settings") {
        Ok(()) | Err(Error::NotFound) => {}
        Err(error) => return Err(error),
    }
    shelf.insert(
        "settings",
        Settings {
            tempo: 120,
            swing: 54,
        },
    )?;
    println!("settings: {:?}", shelf.read::<Settings>("settings")?);

    println!("Objects: {:?}", shelf.list());
    println!("{:?}", shelf.usage());
    println!("{:?}", shelf.wear());
    shelf.unmount()?;
    // Boots the board's app, which finds its settings.
    board.restart()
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
