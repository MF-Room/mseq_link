//! The protocol between mseq_link, on the PC, and its server, on the MSeq board: the messages, how
//! they travel on the serial link ([`frame`]), and what the server does with each ([`serve`]).
//!
//! The server reaches the board's two flash memories: the NOR flash, which holds the app's store,
//! and the chip's own flash, which holds the app.
//!
//! The PC sends a [`Request`], and the server answers it with a [`Response`] of the same `seq`,
//! one at a time. Every [`Op`] can be done again with the same result, so the PC resends a request
//! whose response is lost or damaged. The server doesn't answer a frame it can't decode.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod frame;
mod serve;

use core::ops::{Range, RangeInclusive};

use crc::{CRC_32_ISO_HDLC, Crc};
use serde::{Deserialize, Serialize};

pub use serve::{ServerChipFlash, serve};

/// The protocol's version, which [`Info`] gives: the PC refuses a server of another.
pub const VERSION: u16 = 3;
/// The most bytes an [`Op::Read`], an [`Op::Program`] or an [`Op::ProgramChip`] moves.
pub const MAX_DATA: usize = 4096;
/// The most sectors an [`Op::Erase`] erases: 6.4 s at the W25Q16JV's 400 ms a sector, at worst.
pub const MAX_ERASE_SECTORS: u16 = 16;
/// The baud rate the server starts at, the ROM bootloader's.
pub const START_BAUD: u32 = 115_200;
/// The baud rates an [`Op::Hello`] can switch to: the CP2102N's, from 9600 baud.
pub const BAUD_RATES: RangeInclusive<u32> = 9_600..=3_000_000;
/// A program writes within a page of this many bytes.
pub const PAGE_SIZE: u32 = 256;

/// Where the chip's flash, the app's, starts in the chip's memory: the app's vector table.
pub const CHIP_FLASH: u32 = 0x0800_0000;
/// The chip's flash, the STM32F413's: 1.5 MiB.
pub const CHIP_CAPACITY: u32 = 1536 << 10;
/// The sectors of the chip's flash: 4 of 16 KiB, 1 of 64 KiB, 11 of 128 KiB.
pub const CHIP_SECTORS: u8 = 16;
/// An [`Op::ProgramChip`] writes whole words of this many bytes: the chip programs 32 bits at a
/// time.
pub const CHIP_WORD: u32 = 4;

/// Sector `sector` of the chip's flash, from its start: `None` past the last.
pub const fn chip_sector(sector: u8) -> Option<Range<u32>> {
    const KIB: u32 = 1024;
    let sector = sector as u32;
    let (start, size) = match sector {
        0..=3 => (sector * 16 * KIB, 16 * KIB),
        4 => (64 * KIB, 64 * KIB),
        5..=15 => ((sector - 4) * 128 * KIB, 128 * KIB),
        _ => return None,
    };
    Some(start..start + size)
}

/// CRC-32 (IEEE 802.3, as objshelf's): of each frame, and of what a flash holds after a program or
/// an erase.
pub static CRC32: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);

/// What the PC asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request<'a> {
    /// The response carries it back: a response of another `seq` answers an earlier request.
    pub seq: u16,
    /// What to do.
    #[serde(borrow)]
    pub op: Op<'a>,
}

/// The operations of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op<'a> {
    /// Answered with [`Reply::Hello`], at the current baud rate. The server then switches to
    /// `baud`, one of [`BAUD_RATES`].
    Hello {
        /// The baud rate to switch to.
        baud: u32,
    },
    /// Answered with [`Reply::Data`]: `len` bytes, at most [`MAX_DATA`], from `addr`.
    Read {
        /// Where the read starts, in the NOR flash.
        addr: u32,
        /// How many bytes to read.
        len: u16,
    },
    /// Answered with [`Reply::Data`]: `count` reads of `len` bytes, the first from `addr`, each
    /// `stride` bytes past the one before, at most [`MAX_DATA`] bytes in all. In one round trip,
    /// the first page of 16 sectors, which a mount reads alone, each.
    ReadStrided {
        /// Where the first read starts, in the NOR flash.
        addr: u32,
        /// How many bytes each read reads.
        len: u16,
        /// How far each read starts from the one before, in bytes.
        stride: u32,
        /// How many reads.
        count: u16,
    },
    /// Programs `data`, at most [`MAX_DATA`] bytes, from `addr`: NOR programming only clears bits.
    /// Answered with [`Reply::Crc`], the CRC of the range read back after programming.
    Program {
        /// Where the program starts, in the NOR flash.
        addr: u32,
        /// The bytes to program.
        #[serde(borrow)]
        data: &'a [u8],
    },
    /// Erases `sectors` sectors, from 1 to [`MAX_ERASE_SECTORS`], from `addr`, aligned on a
    /// sector. Answered with [`Reply::Crc`], the CRC of the range read back after the erase.
    Erase {
        /// Where the erase starts, in the NOR flash.
        addr: u32,
        /// How many sectors to erase.
        sectors: u16,
    },
    /// Answered with [`Reply::Done`]. The server then resets the chip, which boots its app.
    Restart,
    /// Erases sector `sector` of the chip's flash (see [`chip_sector`]). Answered with
    /// [`Reply::Crc`], the CRC of the sector read back after the erase.
    EraseChip {
        /// The sector to erase, from 0 to [`CHIP_SECTORS`] - 1.
        sector: u8,
    },
    /// Programs `data`, at most [`MAX_DATA`] bytes, into the chip's flash from `addr`, counted from
    /// its start ([`CHIP_FLASH`]): both in whole words ([`CHIP_WORD`]). Programming only clears
    /// bits. Answered with [`Reply::Crc`], the CRC of the range read back after programming.
    ProgramChip {
        /// Where the program starts, from the chip flash's start.
        addr: u32,
        /// The bytes to program.
        #[serde(borrow)]
        data: &'a [u8],
    },
}

/// What the server answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response<'a> {
    /// The request's.
    pub seq: u16,
    /// The reply, or why the server could not do the request.
    #[serde(borrow)]
    pub result: Result<Reply<'a>, Fault>,
}

/// What the server answers a request it did with: each [`Op`] says which.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply<'a> {
    /// The server, and the NOR flash it serves.
    Hello(Info),
    /// The bytes read.
    Data(&'a [u8]),
    /// The [`CRC32`] of the range read back.
    Crc(u32),
    /// Done, with nothing to report.
    Done,
}

/// The server, and the NOR flash it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    /// The server's [`VERSION`].
    pub version: u16,
    /// `None` if the NOR flash doesn't answer: the chip's flash can still be programmed.
    pub nor: Option<Nor>,
}

/// The NOR flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nor {
    /// Its JEDEC ID: manufacturer, memory type, capacity.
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
    /// An erase not aligned on a sector, a chip program not in whole words.
    NotAligned,
    /// The flash failed, or the NOR flash doesn't answer.
    Flash,
}
