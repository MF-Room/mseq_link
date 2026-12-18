//! Writes an object to the MSeq board's store, then shows what the store holds:
//! `cargo run --release --example preconfigure`, from a clone of mseq_link, with the board's USB-C
//! port plugged in.
//!
//! objshelf tells types apart by name, their crate and module included: an app reads an object
//! only as the type it was inserted as. This example's `Settings` is its own, so no app reads
//! `example/settings`. A real loader inserts the app's objects with the app's own types, from the
//! app's crate, as the `load/` of mseq_app_template does.

use std::time::Duration;

use get_size2::GetSize;
use mseq_link::{Board, Error, Options};
use serde::{Deserialize, Serialize};

/// The object's name: under `example/`, away from an app's own objects.
const NAME: &str = "example/settings";

/// The object: in a real loader, a type of the app's crate.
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
    match shelf.remove(NAME) {
        Ok(()) | Err(Error::NotFound) => {}
        Err(error) => return Err(error),
    }
    shelf.insert(
        NAME,
        Settings {
            tempo: 120,
            swing: 54,
        },
    )?;
    println!("{NAME}: {:?}", shelf.read::<Settings>(NAME)?);

    println!("Objects: {:?}", shelf.list());
    println!("{:?}", shelf.usage());
    println!("{:?}", shelf.wear());
    shelf.unmount()?;
    // Boots the board's app.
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
