//! Read and write the objects of the MSeq board's objshelf store from a PC, through the board's
//! USB-C port.
//!
//! The board's store is an [objshelf](https://crates.io/crates/objshelf) store on its NOR flash,
//! which mseq_rt apps read and write. This crate reaches it without any of the board's firmware:
//! [`Board::connect`] uploads a small NOR server into the board's RAM through the STM32's ROM
//! bootloader and starts it, and [`Board::mount`] runs objshelf's NOR backend on the PC, over that
//! server. The store's format is objshelf's own, as the board's firmware sees it, and the app in
//! the board's flash stays as it was. [`Board::restart`] then boots it.
//!
//! ```no_run
//! use mseq_objshelf_link::{Board, Options};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Serialize, Deserialize, get_size2::GetSize)]
//! struct Settings {
//!     tempo: u16,
//! }
//!
//! // Start the board's bootloader first: hold BOOT, press and release RESET, release BOOT.
//! let board = Board::connect(&Options::default())?;
//! let mut shelf = board.mount(None)?;
//! shelf.insert("settings", Settings { tempo: 120 })?;
//! let settings: Settings = shelf.read("settings")?;
//! shelf.unmount()?;
//! board.restart()?;
//! # Ok::<(), mseq_objshelf_link::Error>(())
//! ```
//!
//! The types of the objects are the app's: an app reads an object with the type it was inserted
//! with, and objshelf tells them apart by name (see objshelf's `type_tag`).

mod board;
mod bootloader;
mod error;
mod flash;
mod link;
mod shelf;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

pub use board::{Board, Options};
pub use error::{Error, LinkError};
pub use flash::RemoteFlash;
pub use mseq_objshelf_link_protocol::Info;
pub use objshelf::backend::{Usage, Wear};
pub use objshelf::{MAX_NAME_LEN, Storable};
pub use shelf::Shelf;
