//! The bytes an ELF loads, at their load addresses: an app's, which the library writes into the
//! chip's flash, and the server's, which the build script embeds. Shared by both, with `#[path]`.

use object::read::elf::ProgramHeader;
use object::{Object, ObjectSegment};

/// `elf`'s segments that hold bytes, each with its load address.
pub(crate) fn loaded_segments(elf: &[u8]) -> object::Result<Vec<(u64, &[u8])>> {
    let file = object::File::parse(elf)?;
    let mut segments = Vec::new();
    for segment in file.segments() {
        let bytes = segment.data()?;
        if !bytes.is_empty() {
            let (offset, _) = segment.file_range();
            segments.push((load_address(&file, offset, segment.address()), bytes));
        }
    }
    Ok(segments)
}

/// The physical (load) address of the segment at `file_offset`: `.data`'s is in the flash or the
/// image, past the code, while its virtual address is where it is copied to at startup.
fn load_address(file: &object::File, file_offset: u64, virtual_address: u64) -> u64 {
    match file {
        object::File::Elf32(elf) => {
            let endian = elf.endian();
            elf.elf_program_headers()
                .iter()
                .find(|header| u64::from(header.p_offset(endian)) == file_offset)
                .map_or(virtual_address, |header| header.p_paddr(endian).into())
        }
        _ => virtual_address,
    }
}
