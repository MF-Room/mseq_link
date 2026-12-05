//! The library on the MSeq board, through its USB-C port: ignored by `cargo test`, run by
//! `make hil` (`scripts/hil.sh`), which puts the board in its ROM bootloader first.
//!
//! The tests share the board: run them one at a time (`--test-threads 1`). Their objects are
//! named `hil/…`, and removed: whatever else the store holds stays.

use std::time::Instant;

use get_size2::GetSize;
use mseq_objshelf_link::{Board, Error, Options, Shelf};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, GetSize)]
struct Settings {
    tempo: u16,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, GetSize)]
struct Pattern {
    steps: Vec<u32>,
}

fn settings() -> Settings {
    Settings {
        tempo: 120,
        name: "hil".into(),
    }
}

/// About 38 KiB: many pages, across sectors.
fn pattern() -> Pattern {
    Pattern {
        steps: (0..7680u32)
            .map(|i| i.wrapping_mul(2_654_435_761))
            .collect(),
    }
}

fn connect(baud: u32) -> Board {
    let start = Instant::now();
    let board = Board::connect(&Options {
        baud,
        ..Options::default()
    })
    .unwrap();
    eprintln!("Connected at {baud} baud in {:?}", start.elapsed());
    board
}

fn mount(board: &Board) -> Shelf {
    let start = Instant::now();
    let mut shelf = board.mount(None).unwrap();
    let usage = shelf.usage();
    eprintln!(
        "Mounted in {:?}: {} objects, {} of {} bytes used",
        start.elapsed(),
        usage.objects,
        usage.used,
        usage.capacity
    );
    shelf
}

/// Removes the tests' objects, left by a test that failed.
fn clean(shelf: &mut Shelf) {
    for name in shelf.list() {
        if name.starts_with("hil/") {
            shelf.remove(&name).unwrap();
        }
    }
}

#[test]
#[ignore = "needs the board: make hil"]
fn the_flash_is_a_w25q16jv() {
    let board = connect(2_000_000);
    let info = board.info();
    assert!(
        matches!(info.jedec_id, [0xEF, 0x40 | 0x70, 0x15]),
        "{:02X?}",
        info.jedec_id
    );
    assert_eq!(info.capacity, 2 << 20);
    assert_eq!((info.sector_size, info.page_size), (4096, 256));
    let mut shelf = mount(&board);
    eprintln!("Objects: {:?}", shelf.list());
    shelf.unmount().unwrap();
}

#[test]
#[ignore = "needs the board: make hil"]
fn objects_round_trip() {
    let board = connect(2_000_000);
    let mut shelf = mount(&board);
    clean(&mut shelf);
    let start = Instant::now();
    shelf.insert("hil/settings", settings()).unwrap();
    shelf.insert("hil/pattern", pattern()).unwrap();
    eprintln!("Inserted in {:?}", start.elapsed());
    shelf.unmount().unwrap();
    drop(board);

    let board = connect(2_000_000);
    let mut shelf = mount(&board);
    let names = shelf.list();
    assert!(names.contains(&"hil/settings".into()), "{names:?}");
    assert!(names.contains(&"hil/pattern".into()), "{names:?}");
    assert_eq!(shelf.read::<Settings>("hil/settings").unwrap(), settings());
    assert_eq!(shelf.read::<Pattern>("hil/pattern").unwrap(), pattern());
    shelf.remove("hil/settings").unwrap();
    shelf.remove("hil/pattern").unwrap();
    shelf.unmount().unwrap();

    let mut shelf = mount(&board);
    assert!(!shelf.list().iter().any(|name| name.starts_with("hil/")));
    shelf.unmount().unwrap();
}

#[test]
#[ignore = "needs the board: make hil"]
fn errors_are_objshelf_s() {
    let board = connect(2_000_000);
    let mut shelf = mount(&board);
    clean(&mut shelf);
    shelf.insert("hil/settings", settings()).unwrap();
    assert!(matches!(
        shelf.read::<Settings>("hil/none"),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        shelf.insert("hil/settings", settings()),
        Err(Error::AlreadyExists)
    ));
    assert!(matches!(
        shelf.read::<Pattern>("hil/settings"),
        Err(Error::WrongType)
    ));
    shelf.remove("hil/settings").unwrap();
    shelf.unmount().unwrap();
}

#[test]
#[ignore = "needs the board: make hil"]
fn every_baud_rate() {
    for baud in [115_200, 1_000_000, 2_000_000, 3_000_000] {
        let board = connect(baud);
        assert_eq!(board.baud(), baud);
        let mut shelf = mount(&board);
        clean(&mut shelf);
        shelf.insert("hil/pattern", pattern()).unwrap();
        assert_eq!(shelf.read::<Pattern>("hil/pattern").unwrap(), pattern());
        shelf.remove("hil/pattern").unwrap();
        shelf.unmount().unwrap();
    }
}

/// Run last, on its own: the board then runs its app, which `scripts/hil.sh` made the jump into
/// the bootloader.
#[test]
#[ignore = "needs the board: make hil"]
fn restart_boots_the_app() {
    let board = connect(2_000_000);
    board.restart().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    // A server still running would be at 2 Mbaud, or 115200: not found at 1 Mbaud. Only the
    // bootloader, from the app's jump, answers.
    let board = connect(1_000_000);
    assert_eq!(board.baud(), 1_000_000);
}
