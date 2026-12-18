//! Program the MSeq board from a PC, through its USB-C port alone: its app, into the chip's flash,
//! and the objects of its objshelf store, on its NOR flash.
//!
//! [`Board::connect`] uploads a small server into the board's RAM through the STM32's ROM
//! bootloader, and starts it: it runs nothing of the board's firmware. Then:
//!
//! - [`Board::program_app`] writes an app, the ELF that cargo builds for the board, into the
//!   chip's flash;
//! - [`Board::mount`] runs objshelf's NOR backend on the PC, over the server: the store is the one
//!   mseq_rt apps see, in objshelf's own format;
//! - [`Board::restart`] boots the app.
//!
//! ```no_run
//! use mseq_link::{Board, Options};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Serialize, Deserialize, get_size2::GetSize)]
//! struct Settings {
//!     tempo: u16,
//! }
//!
//! // Start the board's bootloader first: hold BOOT, press and release RESET, release BOOT.
//! let board = Board::connect(&Options::default())?;
//! // The ELF that cargo builds for the board: here, an mseq_app_template app's.
//! board.program_app(&std::fs::read("target/thumbv7em-none-eabihf/board/app")?)?;
//! let mut shelf = board.mount(None)?;
//! shelf.insert("settings", Settings { tempo: 120 })?;
//! let settings: Settings = shelf.read("settings")?;
//! shelf.unmount()?;
//! board.restart()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The types of the objects are the app's: an app reads an object with the type it was inserted
//! with, and objshelf tells them apart by name (see objshelf's `type_tag`).
//!
//! Writing an mseq_rt app? Start from
//! [mseq_app_template](https://github.com/MF-Room/mseq_app_template): its `cargo load` writes the
//! app and its data with this crate.

mod app;
mod board;
mod bootloader;
mod elf;
mod error;
mod flash;
mod link;
mod server;
mod shelf;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

pub use board::{Board, Options};
pub use error::{Error, LinkError};
pub use mseq_link_protocol::{Info, Nor};
pub use objshelf::backend::nor::NorError;
pub use objshelf::backend::{Usage, Wear};
pub use objshelf::{MAX_NAME_LEN, Storable};
pub use shelf::Shelf;
