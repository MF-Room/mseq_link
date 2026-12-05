//! The library against the fake board: the bootloader, the server and the store, without hardware.

use std::sync::{Arc, Mutex};

use get_size2::GetSize;
use objshelf::ObjShelf;
use objshelf::backend::nor::{NorBackend, NorConfig};
use serde::{Deserialize, Serialize};

use crate::board::server;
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
    Board::connect_through(FakePort::new(board), BAUD)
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
    let info = board.info();
    assert_eq!(info.jedec_id, [0xEF, 0x40, 0x15]);
    assert_eq!(info.capacity, CAPACITY as u32);
    assert_eq!((info.sector_size, info.page_size), (4096, 256));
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
    let board = Board::connect_through(FakePort::new(&fake), BAUD).unwrap();
    assert_eq!(board.baud(), BAUD);
}

#[test]
fn connect_to_a_silent_board_fails() {
    let fake = FakeBoard::new();
    fake.lock().unwrap().state = State::App;
    assert!(matches!(connect(&fake), Err(Error::NoBoard(_))));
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
        Board::connect_through(FakePort::new(&fake), 4_000_000),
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
