//! The library on the MSeq board, through its USB-C port: ignored by `cargo test`, run by
//! `tests/hil/run.sh`, which sets the environment:
//!
//! - `HIL_MODE`: `probe` (`make hil`), where the board's app jumps into its bootloader at each reset;
//!   `usb` (`make hil_usb`), where the user presses BOOT and RESET when asked, as an end user does;
//! - `HIL_WAIT`: over USB alone, how long, in seconds, a connection waits for the bootloader, 120 by
//!   default;
//! - `HIL_APP`: the ELF that [`the_app_written_boots`] writes into the chip's flash, last.
//!
//! The tests share the board: run them one at a time (`--test-threads 1`). Their objects are
//! named `hil/…`, and removed: whatever else the store holds stays.

use std::time::{Duration, Instant};

use get_size2::GetSize;
use mseq_link::{Board, Error, Options, Shelf};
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

fn usb_mode() -> bool {
    std::env::var("HIL_MODE").is_ok_and(|mode| mode == "usb")
}

fn options(baud: u32, wait: Duration) -> Options {
    Options {
        baud,
        wait,
        ..Options::default()
    }
}

/// Over USB alone: asks the user to start the board's bootloader, and waits for it.
fn wait_for_the_bootloader(baud: u32, why: &str) -> Board {
    let wait = std::env::var("HIL_WAIT").map_or(120, |wait| wait.parse().unwrap());
    eprintln!(
        "\n>>> {why}Start the board's bootloader: hold BOOT, press and release RESET, release BOOT.\n\
         >>> If nothing happens within 5 seconds, do it again.\n"
    );
    Board::connect(&options(baud, Duration::from_secs(wait))).unwrap()
}

/// The board: its bootloader or the server an earlier test left running, else, over USB alone,
/// the bootloader once the user starts it.
fn connect(baud: u32) -> Board {
    let start = Instant::now();
    let board = match Board::connect(&options(baud, Duration::ZERO)) {
        Err(Error::NoBoard(_)) if usb_mode() => wait_for_the_bootloader(baud, ""),
        result => result.unwrap(),
    };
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
    let nor = board.info().nor.expect("the NOR flash answers");
    assert!(
        matches!(nor.jedec_id, [0xEF, 0x40 | 0x70, 0x15]),
        "{:02X?}",
        nor.jedec_id
    );
    assert_eq!(nor.capacity, 2 << 20);
    assert_eq!((nor.sector_size, nor.page_size), (4096, 256));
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

/// Run last, on its own: writes `HIL_APP` into the chip's flash, restarts the board into it, then
/// reaches the board's bootloader again, and the store, which kept its objects.
///
/// - With the probe, `HIL_APP` is `tests/hil/enter_bootloader`'s debug build, which jumps into the
///   bootloader as the release build that `tests/hil/run.sh` flashed does: the bootloader then
///   answers, and the script checks with the probe that the chip's flash holds the debug build.
/// - Over USB alone, it is an app that doesn't answer, mseq_rt's demo: the bootloader answers
///   once the user presses BOOT and RESET again, after checking that the app runs.
#[test]
#[ignore = "needs the board: make hil"]
fn the_app_written_boots() {
    let elf = std::fs::read(std::env::var("HIL_APP").expect("HIL_APP names the app")).unwrap();
    let board = connect(2_000_000);
    let mut shelf = mount(&board);
    clean(&mut shelf);
    shelf.insert("hil/settings", settings()).unwrap();
    shelf.unmount().unwrap();
    let start = Instant::now();
    board.program_app(&elf).unwrap();
    eprintln!(
        "Wrote the app, {} bytes of ELF, in {:?}",
        elf.len(),
        start.elapsed()
    );
    board.restart().unwrap();
    std::thread::sleep(Duration::from_millis(500));

    // A server still running would be at 2 Mbaud, or 115200: not found at 1 Mbaud. Only the
    // bootloader answers.
    let board = if usb_mode() {
        // Neither the bootloader nor the server: the app.
        let quick = options(1_000_000, Duration::ZERO);
        assert!(matches!(Board::connect(&quick), Err(Error::NoBoard(_))));
        wait_for_the_bootloader(
            1_000_000,
            "The board runs the app written: check its screen. ",
        )
    } else {
        connect(1_000_000)
    };
    assert_eq!(board.baud(), 1_000_000);
    let mut shelf = mount(&board);
    assert_eq!(shelf.read::<Settings>("hil/settings").unwrap(), settings());
    shelf.remove("hil/settings").unwrap();
    shelf.unmount().unwrap();
    board.restart().unwrap();
}
