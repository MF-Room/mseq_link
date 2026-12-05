//! Writes an app's settings to the MSeq board's store, then shows what the store holds:
//! `cargo run --release --example preconfigure`, once the board is in its ROM bootloader (hold
//! BOOT, press and release RESET, release BOOT). `SERIAL` names the board's port if it isn't
//! `/dev/ttyUSB0`.
//!
//! The types are the app's: the board's firmware reads `settings` as a `Settings`, of the same
//! crate and module, as objshelf tells types apart by name.

use get_size2::GetSize;
use mseq_objshelf_link::{Board, Error, Options};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, GetSize)]
struct Settings {
    tempo: u16,
    swing: u8,
}

fn main() -> Result<(), Error> {
    let board = Board::connect(&Options::default())?;
    let info = board.info();
    println!(
        "Board's flash: JEDEC ID {:02X?}, {} KiB, at {} baud",
        info.jedec_id,
        info.capacity / 1024,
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
