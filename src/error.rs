use std::io;

use embedded_storage::nor_flash::{NorFlashError, NorFlashErrorKind};
use mseq_objshelf_link_protocol::{Fault, VERSION};
use objshelf::backend::nor::NorError;

/// Errors of the board and of its store.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("serial port: {0}")]
    SerialPort(#[from] serialport::Error),
    /// Out of the CP2102N's rates.
    #[error("unsupported baud rate {0}: from 9600 to 3 000 000")]
    Baud(u32),
    /// Neither the ROM bootloader nor a server answered.
    #[error(
        "the board doesn't answer on {0}: check that its USB-C port is plugged in, then start its \
         bootloader: hold BOOT, press and release RESET, release BOOT. If a debug probe was \
         attached since the board was powered on, power-cycle it first: the probe's reset catch \
         survives RESET."
    )]
    NoBoard(String),
    /// The ROM bootloader refused a command, or didn't answer it.
    #[error("the ROM bootloader: {0}")]
    Bootloader(String),
    /// The chip isn't an STM32F413 or F423: not an MSeq board.
    #[error("not an MSeq board: its chip's product ID is {0:#05x}, not an STM32F413's (0x463)")]
    UnsupportedChip(u16),
    #[error(transparent)]
    Link(#[from] LinkError),
    /// The board's flash isn't erased in 4 KiB sectors, as the W25Q16JV.
    #[error("the board's flash has {0}-byte sectors, not 4096")]
    SectorSize(u32),
    /// A store is mounted: only one can be, and the board restarts once it is unmounted.
    #[error("a store is mounted: unmount it first")]
    Mounted,
    /// No object with this name.
    #[error("no object with this name")]
    NotFound,
    /// An object with this name exists.
    #[error("an object with this name exists")]
    AlreadyExists,
    /// The name is longer than [`objshelf::MAX_NAME_LEN`] bytes.
    #[error("the name is longer than {} bytes", objshelf::MAX_NAME_LEN)]
    NameTooLong,
    /// The object is of another type.
    #[error("the object is of another type")]
    WrongType,
    /// The object is bigger than the RAM the store keeps objects in.
    #[error("the object is too big")]
    TooBig,
    /// objshelf could not do it now. Never expected: on the PC, nothing else uses the store.
    #[error("the store is busy")]
    Busy,
    /// The store, on the flash: no space, a damaged object, a flash that failed.
    #[error("the store: {0:?}")]
    Store(NorError<LinkError>),
    #[error("serialization: {0}")]
    Serialization(#[from] postcard::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Link(LinkError::Io(error))
    }
}

impl From<objshelf::Error<NorError<LinkError>>> for Error {
    fn from(error: objshelf::Error<NorError<LinkError>>) -> Self {
        match error {
            objshelf::Error::NotFound => Self::NotFound,
            objshelf::Error::AlreadyExists => Self::AlreadyExists,
            objshelf::Error::NameTooLong => Self::NameTooLong,
            objshelf::Error::WrongType => Self::WrongType,
            objshelf::Error::TooBig => Self::TooBig,
            objshelf::Error::Backend(NorError::Flash(error)) => Self::Link(error),
            objshelf::Error::Backend(error) => Self::Store(error),
        }
    }
}

/// Errors of the link to the board's server: what its flash fails with, in objshelf's eyes.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("serial port: {0}")]
    Io(#[from] io::Error),
    /// No valid response after every try.
    #[error("the board stopped answering")]
    NoAnswer,
    /// The server could not do the request.
    #[error("the board refused the request: {0:?}")]
    Fault(Fault),
    /// The server speaks another version of the protocol.
    #[error("the board's server speaks version {0} of the protocol, this library {VERSION}")]
    Version(u16),
    /// A response to another kind of request.
    #[error("the board's server answered another request")]
    UnexpectedReply,
}

impl NorFlashError for LinkError {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            Self::Fault(Fault::NotAligned) => NorFlashErrorKind::NotAligned,
            Self::Fault(Fault::OutOfBounds) => NorFlashErrorKind::OutOfBounds,
            _ => NorFlashErrorKind::Other,
        }
    }
}
