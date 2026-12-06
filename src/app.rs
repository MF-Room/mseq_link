//! The app, in the chip's flash: what [`Board::program_app`](crate::Board::program_app) writes.

use std::ops::RangeInclusive;

use mseq_link_protocol::{
    CHIP_CAPACITY, CHIP_FLASH, CHIP_SECTORS, CHIP_WORD, CRC32, MAX_DATA, Op, chip_sector,
};

use crate::elf;
use crate::error::{Error, LinkError};
use crate::link::{Answer, Link};

/// Where an app's stack can start: the chip's RAM, 320 KiB, up to its end.
const STACK: RangeInclusive<u32> = 0x2000_0000..=0x2005_0000;

/// The bytes `elf` loads into the chip's flash, from its start, in whole words: 0xFF where it loads
/// none, as the flash erased.
pub(crate) fn image(elf: &[u8]) -> Result<Vec<u8>, Error> {
    let segments = elf::loaded_segments(elf)
        .map_err(|error| Error::NotAnApp(format!("not an ELF file ({error})")))?;
    let flash = u64::from(CHIP_FLASH)..u64::from(CHIP_FLASH) + u64::from(CHIP_CAPACITY);
    let mut image = Vec::new();
    for (address, bytes) in segments {
        if !flash.contains(&address) {
            return Err(Error::NotAnApp(format!(
                "it loads bytes at {address:#x}, out of the chip's flash"
            )));
        }
        let start = (address - flash.start) as usize;
        let end = start + bytes.len();
        if end as u64 > u64::from(CHIP_CAPACITY) {
            return Err(Error::AppTooBig(end as u64));
        }
        if image.len() < end {
            image.resize(end, 0xFF);
        }
        image[start..end].copy_from_slice(bytes);
    }
    image.resize(image.len().next_multiple_of(CHIP_WORD as usize), 0xFF);
    check_vector_table(&image)?;
    Ok(image)
}

/// The vector table, at the flash's start, where the chip boots: a stack in RAM, and a reset
/// handler in the app, in Thumb code.
fn check_vector_table(image: &[u8]) -> Result<(), Error> {
    let (words, _) = image.as_chunks::<4>();
    let (Some(stack), Some(reset)) = (words.first(), words.get(1)) else {
        return Err(Error::NotAnApp(
            "it loads nothing at the start of the chip's flash, where its vector table goes".into(),
        ));
    };
    let (stack, reset) = (u32::from_le_bytes(*stack), u32::from_le_bytes(*reset));
    let app = CHIP_FLASH..CHIP_FLASH + image.len() as u32;
    if !STACK.contains(&stack) || reset & 1 == 0 || !app.contains(&(reset & !1)) {
        return Err(Error::NotAnApp(format!(
            "its vector table gives a stack at {stack:#010x} and a reset handler at {reset:#010x}"
        )));
    }
    Ok(())
}

/// Writes `image` into the chip's flash, through `link`: erases the sectors it covers, then
/// programs it a block at a time, the first last, so that an app written in part doesn't start.
/// Each sector and block is checked against the board's CRC of what its flash then holds.
pub(crate) fn program(link: &mut Link, image: &[u8]) -> Result<(), Error> {
    for sector in 0..CHIP_SECTORS {
        let Some(range) = chip_sector(sector).filter(|range| range.start < image.len() as u32)
        else {
            break;
        };
        let mut blank = CRC32.digest();
        blank.update(&vec![0xFF; range.len()]);
        if crc(link, &Op::EraseChip { sector })? != blank.finalize() {
            return Err(Error::ProgramApp(CHIP_FLASH + range.start));
        }
    }
    let blocks = (0..image.len()).step_by(MAX_DATA);
    for start in blocks.clone().skip(1).chain(blocks.take(1)) {
        let data = &image[start..image.len().min(start + MAX_DATA)];
        // Erased already.
        if data.iter().all(|&byte| byte == 0xFF) {
            continue;
        }
        let addr = start as u32;
        if crc(link, &Op::ProgramChip { addr, data })? != CRC32.checksum(data) {
            return Err(Error::ProgramApp(CHIP_FLASH + addr));
        }
    }
    Ok(())
}

/// The CRC the server answers `op` with.
fn crc(link: &mut Link, op: &Op) -> Result<u32, Error> {
    match link.request(op)? {
        Answer::Crc(crc) => Ok(crc),
        _ => Err(LinkError::UnexpectedReply.into()),
    }
}
