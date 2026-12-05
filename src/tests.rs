//! The library against the fake board: the bootloader, the server and the store, without hardware.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use get_size2::GetSize;
use objshelf::ObjShelf;
use objshelf::backend::nor::{NorBackend, NorConfig};
use serde::{Deserialize, Serialize};

use mseq_link_protocol::{CHIP_CAPACITY, CHIP_FLASH};
use serialport::{SerialPortInfo, SerialPortType, UsbPortInfo};

use crate::board::{find_port, server};
use crate::fake::{CAPACITY, FakeBoard, FakePort, RamFlash, State};
use crate::{Board, Error, Shelf};

const BAUD: u32 = 2_000_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, GetSize)]
struct Settings {
    tempo: u16,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, GetSize)]
struct Pattern {
    steps: Vec<u32>,
}

fn connect(board: &Arc<Mutex<FakeBoard>>) -> Result<Board, Error> {
    Board::connect_through(FakePort::new(board), BAUD, Duration::ZERO)
}

/// The fake board's store, mounted: connected through its bootloader first if it is there.
fn mount(board: &Arc<Mutex<FakeBoard>>) -> (Board, Shelf) {
    let link = connect(board).unwrap();
    let shelf = link.mount(None).unwrap();
    (link, shelf)
}

fn settings() -> Settings {
    Settings {
        tempo: 120,
        name: "warehouse".into(),
    }
}

/// 30 KiB: over 100 pages, across sectors.
fn pattern() -> Pattern {
    Pattern {
        steps: (0..7680u32)
            .map(|i| i.wrapping_mul(2_654_435_761))
            .collect(),
    }
}

#[test]
fn connect_starts_the_server_through_the_bootloader() {
    let fake = FakeBoard::new();
    let board = connect(&fake).unwrap();
    let nor = board.info().nor.unwrap();
    assert_eq!(nor.jedec_id, [0xEF, 0x40, 0x15]);
    assert_eq!(nor.capacity, CAPACITY as u32);
    assert_eq!((nor.sector_size, nor.page_size), (4096, 256));
    assert_eq!(board.baud(), BAUD);
    assert_eq!(fake.lock().unwrap().state, State::Server { baud: BAUD });
    assert!(
        server::IMAGE.len() < 24 << 10,
        "{} bytes",
        server::IMAGE.len()
    );
}

#[test]
fn connect_reaches_a_server_left_running() {
    let fake = FakeBoard::new();
    let board = connect(&fake).unwrap();
    // Dropped without a restart: at the start's rate, where the next connection finds it.
    drop(board);
    assert_eq!(fake.lock().unwrap().state, State::Server { baud: 115_200 });
    let board = connect(&fake).unwrap();
    assert_eq!(board.baud(), BAUD);
    assert_eq!(fake.lock().unwrap().state, State::Server { baud: BAUD });
    // Left at the asked rate, by a `Board` that couldn't switch it back.
    std::mem::forget(board);
    let board = Board::connect_through(FakePort::new(&fake), BAUD, Duration::ZERO).unwrap();
    assert_eq!(board.baud(), BAUD);
}

#[test]
fn connect_to_a_silent_board_fails() {
    let fake = FakeBoard::new();
    fake.lock().unwrap().state = State::App;
    assert!(matches!(connect(&fake), Err(Error::NoBoard(_))));
    let wait = Duration::from_millis(20);
    assert!(matches!(
        Board::connect_through(FakePort::new(&fake), BAUD, wait),
        Err(Error::NoBoard(_))
    ));
    assert_eq!(fake.lock().unwrap().state, State::App);
}

/// The user presses BOOT and RESET while `connect` waits: the bootloader then answers its sync.
#[test]
fn connect_waits_for_the_bootloader() {
    let fake = FakeBoard::new();
    fake.lock().unwrap().state = State::App;
    fake.lock().unwrap().syncs_until_bootloader = Some(5);
    let board =
        Board::connect_through(FakePort::new(&fake), BAUD, Duration::from_secs(10)).unwrap();
    assert_eq!(board.baud(), BAUD);
    assert_eq!(fake.lock().unwrap().state, State::Server { baud: BAUD });
}

/// While it waits, `connect` only polls the bootloader: a server left running isn't reached.
#[test]
fn connect_waiting_sends_only_the_sync_byte() {
    let fake = FakeBoard::new();
    drop(connect(&fake).unwrap());
    let requests = fake.lock().unwrap().requests;
    let wait = Duration::from_millis(20);
    assert!(matches!(
        Board::connect_through(FakePort::new(&fake), BAUD, wait),
        Err(Error::NoBoard(_))
    ));
    assert_eq!(fake.lock().unwrap().requests, requests);
    // Without waiting, it is.
    connect(&fake).unwrap();
}

fn usb_port(name: &str, vid: u16, pid: u16) -> SerialPortInfo {
    SerialPortInfo {
        port_name: name.into(),
        port_type: SerialPortType::UsbPort(UsbPortInfo {
            vid,
            pid,
            serial_number: None,
            manufacturer: None,
            product: None,
        }),
    }
}

#[test]
fn the_port_is_found_by_usb_id() {
    let other = || {
        vec![
            usb_port("/dev/ttyACM0", 0x0483, 0x3748),
            SerialPortInfo {
                port_name: "/dev/ttyS0".into(),
                port_type: SerialPortType::PciPort,
            },
        ]
    };
    assert!(matches!(find_port(other()), Err(Error::NoPort)));

    let mut ports = other();
    ports.push(usb_port("/dev/ttyUSB0", 0x10C4, 0xEA60));
    assert_eq!(find_port(ports).unwrap(), "/dev/ttyUSB0");

    // macOS: the callout device, of the pair.
    let mut ports = other();
    ports.push(usb_port("/dev/tty.usbserial-0001", 0x10C4, 0xEA60));
    ports.push(usb_port("/dev/cu.usbserial-0001", 0x10C4, 0xEA60));
    assert_eq!(find_port(ports).unwrap(), "/dev/cu.usbserial-0001");

    let mut ports = other();
    ports.push(usb_port("/dev/ttyUSB0", 0x10C4, 0xEA60));
    ports.push(usb_port("/dev/ttyUSB1", 0x10C4, 0xEA60));
    assert!(matches!(
        find_port(ports),
        Err(Error::SeveralPorts(names)) if names == ["/dev/ttyUSB0", "/dev/ttyUSB1"]
    ));
}

#[test]
fn connect_refuses_other_chips() {
    let fake = FakeBoard::new();
    fake.lock().unwrap().product_id = 0x0413;
    assert!(matches!(
        connect(&fake),
        Err(Error::UnsupportedChip(0x0413))
    ));
    assert!(matches!(
        Board::connect_through(FakePort::new(&fake), 4_000_000, Duration::ZERO),
        Err(Error::Baud(4_000_000))
    ));
}

#[test]
fn objects_survive_a_restart() {
    let fake = FakeBoard::new();
    let (board, mut shelf) = mount(&fake);
    shelf.insert("settings", settings()).unwrap();
    shelf.insert("pattern", pattern()).unwrap();
    assert_eq!(shelf.read::<Settings>("settings").unwrap(), settings());
    shelf.unmount().unwrap();
    board.restart().unwrap();
    assert_eq!(fake.lock().unwrap().state, State::App);

    fake.lock().unwrap().enter_bootloader();
    let (_board, mut shelf) = mount(&fake);
    assert_eq!(shelf.list(), ["pattern", "settings"]);
    assert_eq!(shelf.read::<Settings>("settings").unwrap(), settings());
    assert_eq!(shelf.read::<Pattern>("pattern").unwrap(), pattern());
    assert_eq!(shelf.usage().objects, 2);
    assert!(shelf.wear().is_some());
}

#[test]
fn remove_then_insert_replaces() {
    let fake = FakeBoard::new();
    let (board, mut shelf) = mount(&fake);
    shelf.insert("settings", settings()).unwrap();
    shelf.remove("settings").unwrap();
    let faster = Settings {
        tempo: 140,
        ..settings()
    };
    shelf.insert("settings", faster.clone()).unwrap();
    drop(shelf);
    drop(board);

    let (_board, mut shelf) = mount(&fake);
    assert_eq!(shelf.read::<Settings>("settings").unwrap(), faster);
    shelf.remove("settings").unwrap();
    assert!(shelf.list().is_empty());
}

#[test]
fn errors_are_objshelf_s() {
    let fake = FakeBoard::new();
    let (_board, mut shelf) = mount(&fake);
    shelf.insert("settings", settings()).unwrap();
    assert!(matches!(
        shelf.read::<Settings>("tempo"),
        Err(Error::NotFound)
    ));
    assert!(matches!(shelf.remove("tempo"), Err(Error::NotFound)));
    assert!(matches!(
        shelf.insert("settings", settings()),
        Err(Error::AlreadyExists)
    ));
    assert!(matches!(
        shelf.read::<Pattern>("settings"),
        Err(Error::WrongType)
    ));
    assert!(matches!(
        shelf.insert(&"n".repeat(65), 0u8),
        Err(Error::NameTooLong)
    ));
}

#[test]
fn one_store_mounted_at_a_time() {
    let fake = FakeBoard::new();
    let board = connect(&fake).unwrap();
    let shelf = board.mount(None).unwrap();
    assert!(matches!(board.mount(None), Err(Error::Mounted)));
    shelf.unmount().unwrap();
    let shelf = board.mount(None).unwrap();
    drop(shelf);
    board.restart().unwrap();
}

#[test]
fn restart_waits_for_the_store() {
    let fake = FakeBoard::new();
    let board = connect(&fake).unwrap();
    let _shelf = board.mount(None).unwrap();
    assert!(matches!(board.restart(), Err(Error::Mounted)));
}

#[test]
fn lost_responses_are_asked_again() {
    let fake = FakeBoard::new();
    let (_board, mut shelf) = mount(&fake);
    fake.lock().unwrap().lost_responses = 2;
    shelf.insert("settings", settings()).unwrap();
    assert_eq!(shelf.read::<Settings>("settings").unwrap(), settings());
    assert_eq!(fake.lock().unwrap().lost_responses, 0);
}

/// A program that reads back wrong gets its page forgotten by `RemoteFlash`, so that objshelf's
/// read-back sees it and writes the page again: 2 in a row, as objshelf gives up after 3.
#[test]
fn failed_programs_are_caught_by_objshelf() {
    let fake = FakeBoard::new();
    let (board, mut shelf) = mount(&fake);
    *fake.lock().unwrap().flash.failing_programs.lock().unwrap() = 2;
    shelf.insert("pattern", pattern()).unwrap();
    assert_eq!(
        *fake.lock().unwrap().flash.failing_programs.lock().unwrap(),
        0
    );
    shelf.unmount().unwrap();
    drop(board);
    let (_board, mut shelf) = mount(&fake);
    assert_eq!(shelf.read::<Pattern>("pattern").unwrap(), pattern());
}

/// What the board's firmware writes, through objshelf on its own flash, the PC reads, and the
/// other way round.
#[test]
fn the_store_is_the_firmware_s() {
    let fake = FakeBoard::new();
    let flash: RamFlash = fake.lock().unwrap().flash.clone();
    let config = || NorConfig {
        flash: flash.clone(),
        range: 0..CAPACITY as u32,
    };

    let mut firmware = ObjShelf::<NorBackend<RamFlash>>::mount(config(), 32 << 10, || {}).unwrap();
    objshelf::insert(&mut firmware, "demo/key", 5u8).unwrap();
    firmware.unmount().unwrap();

    let (board, mut shelf) = mount(&fake);
    assert_eq!(shelf.read::<u8>("demo/key").unwrap(), 5);
    shelf.insert("settings", settings()).unwrap();
    shelf.unmount().unwrap();
    board.restart().unwrap();

    let mut firmware = ObjShelf::<NorBackend<RamFlash>>::mount(config(), 32 << 10, || {}).unwrap();
    let handle = objshelf::get::<Settings, _>(&mut firmware, "settings").unwrap();
    let read = objshelf::with(&mut firmware, &handle, Settings::clone).unwrap();
    assert_eq!(read, Some(settings()));
}

/// Mounting reads the sectors' headers 16 at a time, then the rest of each sector in use, in a
/// request each.
#[test]
fn mount_takes_few_round_trips() {
    let fake = FakeBoard::new();
    let (board, mut shelf) = mount(&fake);
    shelf.insert("pattern", pattern()).unwrap();
    shelf.unmount().unwrap();
    drop(board);

    let board = connect(&fake).unwrap();
    let before = fake.lock().unwrap().requests;
    let _shelf = board.mount(None).unwrap();
    let requests = fake.lock().unwrap().requests - before;
    let header_requests = CAPACITY / 4096 / 16;
    // The pattern takes about 10 sectors: their rest, a request each.
    assert!(requests <= header_requests + 12, "{requests} requests");
}

/// A 32-bit ARM ELF, as cargo builds for the board, of the segments `(load address, virtual
/// address, bytes)`.
fn elf(segments: &[(u32, u32, &[u8])]) -> Vec<u8> {
    const HEADER: usize = 52;
    const PROGRAM_HEADER: usize = 32;
    let mut elf = Vec::new();
    elf.extend(b"\x7FELF\x01\x01\x01");
    elf.resize(16, 0);
    // Executable, ARM, version 1, the entry, the program headers' offset, no sections, flags.
    for half in [2u16, 40] {
        elf.extend(half.to_le_bytes());
    }
    for word in [1u32, 0, HEADER as u32, 0, 0x0500_0400] {
        elf.extend(word.to_le_bytes());
    }
    let counts = [HEADER, PROGRAM_HEADER, segments.len(), 40, 0, 0];
    for half in counts {
        elf.extend((half as u16).to_le_bytes());
    }
    let mut offset = HEADER + PROGRAM_HEADER * segments.len();
    for (load, virtual_address, bytes) in segments {
        let len = bytes.len() as u32;
        // Loaded, read and execute, 4-byte aligned.
        for word in [1, offset as u32, *virtual_address, *load, len, len, 5, 4] {
            elf.extend(word.to_le_bytes());
        }
        offset += bytes.len();
    }
    for (_, _, bytes) in segments {
        elf.extend(*bytes);
    }
    elf
}

/// An app's code, `len` bytes: a vector table, then bytes that are never 0xFF, but for a blank
/// block of 4 KiB at 64 KiB, which is never programmed.
fn code(len: usize) -> Vec<u8> {
    let mut code: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    code[..8].copy_from_slice(&[0x00, 0x00, 0x05, 0x20, 0x01, 0x10, 0x00, 0x08]);
    code[64 << 10..68 << 10].fill(0xFF);
    code
}

#[test]
fn program_app_writes_the_elf_s_bytes() {
    let fake = FakeBoard::new();
    // An app of 100 KiB, then its `.data`, 10 bytes, stored past it: the first 5 sectors. The 6th
    // stays as it was.
    let code = code(100 << 10);
    let data = [7; 10];
    let elf = elf(&[
        (CHIP_FLASH, CHIP_FLASH, &code),
        (CHIP_FLASH + code.len() as u32, 0x2000_0000, &data),
    ]);
    fake.lock().unwrap().chip.data[..256 << 10].fill(0);

    let board = connect(&fake).unwrap();
    board.program_app(&elf).unwrap();
    board.restart().unwrap();

    let fake = fake.lock().unwrap();
    let chip = &fake.chip;
    assert_eq!(&chip.data[..code.len()], &code[..]);
    let end = code.len() + data.len();
    assert_eq!(&chip.data[code.len()..end], &data);
    assert!(chip.data[end..128 << 10].iter().all(|&byte| byte == 0xFF));
    assert!(
        chip.data[128 << 10..256 << 10]
            .iter()
            .all(|&byte| byte == 0)
    );
    assert_eq!(chip.erased, [0, 1, 2, 3, 4]);
    // The vector table's block last, and the blank block skipped.
    assert_eq!(chip.programmed.last(), Some(&0));
    assert!(!chip.programmed.contains(&(64 << 10)));
    assert_eq!(chip.programmed.len(), 25);
    assert_eq!(fake.state, State::App);
}

#[test]
fn program_app_refuses_what_isn_t_an_app() {
    let fake = FakeBoard::new();
    let board = connect(&fake).unwrap();
    let requests = fake.lock().unwrap().requests;
    let code = code(100 << 10);
    let mut no_stack = code.clone();
    no_stack[..4].fill(0);
    for (elf, what) in [
        (b"not an elf".to_vec(), "not an ELF file"),
        // The bytes of a `.bin`, as objcopy makes.
        (code.clone(), "not an ELF file"),
        (
            elf(&[(0x2000_8000, 0x2000_8000, &code)]),
            "it loads bytes at 0x20008000",
        ),
        (
            elf(&[(CHIP_FLASH, CHIP_FLASH, &no_stack)]),
            "a stack at 0x00000000",
        ),
        (
            elf(&[(CHIP_FLASH + 0x100, CHIP_FLASH + 0x100, &code)]),
            "its vector table gives a stack at 0xffffffff",
        ),
    ] {
        match board.program_app(&elf) {
            Err(Error::NotAnApp(reason)) => assert!(reason.contains(what), "{reason}"),
            result => panic!("{what}: {result:?}"),
        }
    }
    let past_the_end = CHIP_FLASH + CHIP_CAPACITY - 4;
    assert!(matches!(
        board.program_app(&elf(&[
            (CHIP_FLASH, CHIP_FLASH, &code),
            (past_the_end, past_the_end, &[0; 8]),
        ])),
        Err(Error::AppTooBig(len)) if len == u64::from(CHIP_CAPACITY) + 4
    ));
    // Nothing was sent.
    assert_eq!(fake.lock().unwrap().requests, requests);
}

#[test]
fn a_failed_app_program_is_reported() {
    let fake = FakeBoard::new();
    let board = connect(&fake).unwrap();
    fake.lock().unwrap().chip.failing_programs = 1;
    let code = code(100 << 10);
    let elf = elf(&[(CHIP_FLASH, CHIP_FLASH, &code)]);
    // The first block written, the second.
    assert!(matches!(
        board.program_app(&elf),
        Err(Error::ProgramApp(addr)) if addr == CHIP_FLASH + 4096
    ));
    // Writing it again mends it.
    board.program_app(&elf).unwrap();
    assert_eq!(&fake.lock().unwrap().chip.data[..code.len()], &code[..]);
}

/// The chip's flash can be written while the NOR flash doesn't answer.
#[test]
fn without_the_nor_the_app_can_still_be_written() {
    let fake = FakeBoard::new();
    fake.lock().unwrap().nor_answers = false;
    let board = connect(&fake).unwrap();
    assert_eq!(board.info().nor, None);
    assert!(matches!(board.mount(None), Err(Error::NoNor)));
    let code = code(100 << 10);
    board
        .program_app(&elf(&[(CHIP_FLASH, CHIP_FLASH, &code)]))
        .unwrap();
    assert_eq!(&fake.lock().unwrap().chip.data[..code.len()], &code[..]);
}
