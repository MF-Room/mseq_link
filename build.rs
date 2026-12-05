//! Builds the NOR server, `server/`, for the board, and embeds it: the library uploads it into the
//! board's RAM through the ROM bootloader.
//!
//! The server is built by cargo, in `server/` so that its `.cargo/config.toml` (target, linker
//! script) applies, into a target directory of its own under `OUT_DIR`. Its ELF's loaded segments
//! become one image, from its load address: `$OUT_DIR/server.bin`, which `$OUT_DIR/server.rs` names.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use object::read::elf::ProgramHeader;
use object::{Object, ObjectSegment};

/// The bootloader's RAM, which the server must leave alone: the first 12 KiB, rounded up.
const LOWEST_LOAD_ADDRESS: u64 = 0x2000_4000;

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for path in [
        "server/src",
        "server/Cargo.toml",
        "server/Cargo.lock",
        "server/build.rs",
        "server/memory.x",
        "server/.cargo/config.toml",
        "protocol/src",
        "protocol/Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }

    let elf = build_server(&root.join("server"), &out.join("server"));
    let (address, image) = load_image(&elf);
    fs::write(out.join("server.bin"), &image).unwrap();
    fs::write(
        out.join("server.rs"),
        format!(
            "/// Where the server's image goes, and runs from: its vector table.\n\
             pub const LOAD_ADDRESS: u32 = {address:#010x};\n\
             /// The server, {} bytes.\n\
             pub static IMAGE: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/server.bin\"));\n",
            image.len()
        ),
    )
    .unwrap();
}

/// Builds the server, and returns its ELF.
fn build_server(dir: &Path, target_dir: &Path) -> PathBuf {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .current_dir(dir)
        .args(["build", "--release", "--target-dir"])
        .arg(target_dir)
        // This build's settings are for the host: the server's come from its own config.
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET")
        // Under `cargo clippy`: the server is linted on its own (`make lint`).
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .status()
        .expect("running cargo for the server");
    assert!(status.success(), "building the server (server/) failed");
    target_dir.join("thumbv7em-none-eabihf/release/mseq_objshelf_link_server")
}

/// The ELF's loaded segments, at their load addresses, as one image: its start and its bytes.
fn load_image(elf: &Path) -> (u32, Vec<u8>) {
    let data = fs::read(elf).unwrap();
    let file = object::File::parse(&*data).unwrap();
    let segments: Vec<_> = file
        .segments()
        .filter_map(|segment| {
            let bytes = segment.data().unwrap();
            let (address, _) = segment.file_range();
            (!bytes.is_empty()).then(|| (load_address(&file, address, segment.address()), bytes))
        })
        .collect();
    let start = segments.iter().map(|(address, _)| *address).min().unwrap();
    let end = segments
        .iter()
        .map(|(address, bytes)| address + bytes.len() as u64)
        .max()
        .unwrap();
    assert!(
        start >= LOWEST_LOAD_ADDRESS,
        "the server loads at {start:#x}, in the bootloader's RAM"
    );
    let mut image = vec![0; (end - start) as usize];
    for (address, bytes) in segments {
        let offset = (address - start) as usize;
        image[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
    (start as u32, image)
}

/// The physical (load) address of the segment at `file_offset`: `.data`'s is in the image, past
/// the code, while its virtual address is where it is copied to at startup.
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
