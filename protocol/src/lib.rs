//! The protocol between mseq_objshelf_link, on the PC, and its NOR server, on the MSeq board: the
//! messages, how they travel on the serial link ([`frame`]), and what the server does with each
//! ([`serve`]).
//!
//! The PC sends a [`Request`], and the server answers it with a [`Response`] of the same `seq`,
//! one at a time. Every [`Op`] can be done again with the same result, so the PC resends a request
//! whose response is lost or damaged. The server doesn't answer a frame it can't decode.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod frame;
mod serve;

use core::ops::RangeInclusive;

use crc::{CRC_32_ISO_HDLC, Crc};
use serde::{Deserialize, Serialize};

pub use serve::{ServerFlash, serve};

/// The protocol's version, which [`Info`] gives: the PC refuses a server of another.
pub const VERSION: u16 = 2;
/// The most bytes an [`Op::Read`] or an [`Op::Program`] moves.
pub const MAX_DATA: usize = 4096;
/// The most sectors an [`Op::Erase`] erases: 6.4 s at the W25Q16JV's 400 ms a sector, at worst.
pub const MAX_ERASE_SECTORS: u16 = 16;
/// The baud rate the server starts at, the ROM bootloader's.
pub const START_BAUD: u32 = 115_200;
/// The baud rates an [`Op::Hello`] can switch to: the CP2102N's, from 9600 baud.
pub const BAUD_RATES: RangeInclusive<u32> = 9_600..=3_000_000;
/// A program writes within a page of this many bytes.
pub const PAGE_SIZE: u32 = 256;

/// CRC-32 (IEEE 802.3, as objshelf's): of each frame, and of what the flash holds after an
/// [`Op::Program`] or an [`Op::Erase`].
pub static CRC32: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);

/// What the PC asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request<'a> {
    /// The response carries it back: a response of another `seq` answers an earlier request.
    pub seq: u16,
    #[serde(borrow)]
    pub op: Op<'a>,
}

/// The operations of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op<'a> {
    /// Answered with [`Reply::Hello`], at the current baud rate. The server then switches to
    /// `baud`, one of [`BAUD_RATES`].
    Hello { baud: u32 },
    /// Answered with [`Reply::Data`]: `len` bytes, at most [`MAX_DATA`], from `addr`.
    Read { addr: u32, len: u16 },
    /// Answered with [`Reply::Data`]: `count` reads of `len` bytes, the first from `addr`, each
    /// `stride` bytes past the one before, at most [`MAX_DATA`] bytes in all. In one round trip,
    /// the first page of 16 sectors, which a mount reads alone, each.
    ReadStrided {
        addr: u32,
        len: u16,
        stride: u32,
        count: u16,
    },
    /// Programs `data`, at most [`MAX_DATA`] bytes, from `addr`: NOR programming only clears bits.
    /// Answered with [`Reply::Crc`], the CRC of the range read back after programming.
    Program {
        addr: u32,
        #[serde(borrow)]
        data: &'a [u8],
    },
    /// Erases `sectors` sectors, from 1 to [`MAX_ERASE_SECTORS`], from `addr`, aligned on a
    /// sector. Answered with [`Reply::Crc`], the CRC of the range read back after the erase.
    Erase { addr: u32, sectors: u16 },
    /// Answered with [`Reply::Done`]. The server then resets the chip, which boots its app.
    Restart,
}

/// What the server answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response<'a> {
    /// The request's.
    pub seq: u16,
    #[serde(borrow)]
    pub result: Result<Reply<'a>, Fault>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply<'a> {
    Hello(Info),
    Data(&'a [u8]),
    Crc(u32),
    Done,
}

/// The server, and the flash it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    /// The server's [`VERSION`].
    pub version: u16,
    /// The flash's JEDEC ID: manufacturer, memory type, capacity.
    pub jedec_id: [u8; 3],
    /// In bytes.
    pub capacity: u32,
    /// The size of an erase, in bytes.
    pub sector_size: u32,
    /// The size within which a program writes, in bytes.
    pub page_size: u32,
}

/// Why the server could not do a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fault {
    /// Out of the protocol's limits: too much data, too many sectors, an unsupported baud rate.
    BadRequest,
    /// Past the end of the flash.
    OutOfBounds,
    /// An erase not aligned on a sector.
    NotAligned,
    /// The flash failed.
    Flash,
}
