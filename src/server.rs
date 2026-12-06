//! The server, which [`Board::connect`](crate::Board::connect) uploads into the board's RAM through
//! the ROM bootloader, and starts.
//!
//! The crate ships it built, `server.elf`: building it needs the board's target, and the server's
//! own package, `server/`, which a published crate leaves out. `make server` rebuilds it from
//! `server/` and `protocol/`, and `make lint` checks that it was rebuilt after they changed.

use std::sync::LazyLock;

use crate::elf;

/// The server's ELF, as `make server` builds it: its release build, without symbols or debug
/// info.
static ELF: &[u8] = include_bytes!("server.elf");

/// The server's loaded segments, at their load addresses, as one block.
pub(crate) struct Image {
    /// Where it goes, and runs from: its vector table.
    pub(crate) address: u32,
    /// Its bytes.
    pub(crate) bytes: Vec<u8>,
}

/// The server's image, from its ELF.
pub(crate) static IMAGE: LazyLock<Image> = LazyLock::new(|| {
    let segments = elf::loaded_segments(ELF).expect("server.elf is an ELF");
    let start = segments.iter().map(|(address, _)| *address).min();
    let end = segments
        .iter()
        .map(|(address, bytes)| address + bytes.len() as u64)
        .max();
    let (Some(start), Some(end)) = (start, end) else {
        panic!("server.elf loads nothing");
    };
    let mut bytes = vec![0; (end - start) as usize];
    for (address, segment) in segments {
        let offset = (address - start) as usize;
        bytes[offset..offset + segment.len()].copy_from_slice(segment);
    }
    let address = u32::try_from(start).expect("server.elf loads past 4 GiB");
    Image { address, bytes }
});

#[cfg(test)]
mod tests {
    use super::IMAGE;

    #[test]
    fn the_server_leaves_the_bootloader_ram_alone() {
        // The bootloader's RAM: the first 12 KiB, rounded up.
        assert!(
            IMAGE.address >= 0x2000_4000,
            "the server loads at {:#x}, in the bootloader's RAM",
            IMAGE.address
        );
    }

    #[test]
    fn the_server_is_small() {
        // It is uploaded at 115200 baud.
        assert!(IMAGE.bytes.len() < 24 << 10, "{} bytes", IMAGE.bytes.len());
    }
}
