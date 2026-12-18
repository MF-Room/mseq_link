# mseq_link

[![crates.io](https://img.shields.io/crates/v/mseq_link.svg)](https://crates.io/crates/mseq_link)
[![docs.rs](https://img.shields.io/docsrs/mseq_link)](https://docs.rs/mseq_link)
[![CI](https://github.com/MF-Room/mseq_link/actions/workflows/ci.yml/badge.svg)](https://github.com/MF-Room/mseq_link/actions/workflows/ci.yml)
[![License: LGPL v2.1](https://img.shields.io/badge/License-LGPL_v2.1-blue.svg)](LICENSE)

Program the [MSeq board](https://github.com/MF-Room/mseq_pcb) from a PC, through its USB-C port
alone, with no debug probe:

- its **app**, the firmware, into the STM32's own flash;
- its **data**, the objects of its [objshelf](https://crates.io/crates/objshelf) store, on its NOR
  flash, where [mseq_rt](https://github.com/MF-Room/mseq_rt) apps keep them.

**Writing an mseq_rt app?** Start from
[mseq_app_template](https://github.com/MF-Room/mseq_app_template): its `cargo load` writes the app
and its data with this crate, so you don't need to call it yourself.

<p align="center">
  <img src="docs/architecture.svg"
       alt="mseq_link: your program on the PC starts a server on the board through its ROM bootloader, then writes your app into the chip's flash and its objects into the NOR flash through that server" width="100%">
</p>

## Usage

```toml
[dependencies]
mseq_link = "0.1.0"
serde = { version = "1", features = ["derive"] }
get-size2 = { version = "0.11", features = ["derive"] }
```

```rust
use std::time::Duration;

use mseq_link::{Board, Error, Options};
use serde::{Deserialize, Serialize};

// An object of the app: insert it with the type the app reads it as, from the app's crate.
#[derive(Serialize, Deserialize, get_size2::GetSize)]
struct Settings {
    tempo: u16,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The bootloader, or a server left running; else ask for the buttons, then wait.
    let board = match Board::connect(&Options::default()) {
        Err(Error::NoBoard(_)) => {
            println!("Hold BOOT, press and release RESET, release BOOT.");
            println!("If nothing happens within 5 seconds, do it again.");
            Board::connect(&Options { wait: Duration::from_secs(60), ..Options::default() })?
        }
        result => result?,
    };
    // The ELF that cargo builds for the board.
    let elf = std::fs::read("target/thumbv7em-none-eabihf/board/app")?;
    board.program_app(&elf)?;

    let mut shelf = board.mount(None)?;
    // To change an object, remove it, then insert it.
    match shelf.remove("settings") {
        Ok(()) | Err(Error::NotFound) => {}
        Err(error) => return Err(error.into()),
    }
    shelf.insert("settings", Settings { tempo: 120 })?;
    shelf.unmount()?;
    board.restart()?;
    Ok(())
}
```

Two examples are whole programs, which run from a clone of this repository:

- [`examples/program_app.rs`](examples/program_app.rs) writes an app:
  `cargo run --release --example program_app -- <the app's ELF>`.
- [`examples/preconfigure.rs`](examples/preconfigure.rs) writes an object, and shows the store:
  `cargo run --release --example preconfigure`.

### What the user does

- **Plugs the board's USB-C port in with a data cable**, and switches the board on. A charge-only
  cable powers the board but shows no port (`Error::NoPort`).
- **Starts the board's bootloader when asked:** hold BOOT, press and release RESET, release BOOT.
  The program asks only once a first try fails: while it waits (`Options::wait`), it sends nothing
  but the bootloader's sync byte, the only byte a bootloader just starting takes well. Pressed
  during that first try, in the program's first second, the bootloader may lock on a wrong baud
  rate (4 times in 4 on the board): pressed again, it starts afresh, and the program, still
  waiting, finds it. Pressed after the prompt, it connected 60 times in 60.
- **Names no port.** The board's is found by the USB ID of its CP2102N, 10C4:EA60. Every CP210x
  bridge has that ID, as on many ESP32 boards: with another one plugged in, name the board's port
  with `SERIAL` or `Options::port` (`Error::SeveralPorts` lists them).
- **On Linux, is in the `dialout` group**, `uucp` on Arch (`Error::PortDenied` says so). macOS and
  Windows: supported by the code, untested.
- If a program stops before `restart`, RESET starts the app again.

The board can't be bricked: an app written in part doesn't start, but BOOT and RESET still start the
ROM bootloader, which nothing erases. Write the app again.

### Times

Measured on the board, at 2 Mbaud:

| Step | Time |
|---|---|
| Connecting through the bootloader, uploading the server at 115200 baud | 2.8 s |
| Connecting to a server still running from an earlier `Board` | 0.7 s |
| Writing an app into the chip's flash: mseq_rt's demo, 161 KB | 3.9 s (stm32flash: about 25 s) |
| Inserting one object of 38 KiB | 1.1 s |
| Mounting the store | 6 s, more as the store gets written |

## The API

| Function | What it does |
|---|---|
| `Board::connect(&Options)` | starts the server through the bootloader, or reaches the one an earlier `Board` left running; with `Options::wait`, waits for the bootloader |
| `Board::info()`, `Board::baud()` | the server and the NOR flash (JEDEC ID, capacity, sector and page sizes), the link's rate |
| `Board::program_app(elf)` | writes the app into the chip's flash, checking each block |
| `Board::mount(None)` | mounts the store: the whole NOR flash, as mseq_rt does, or `Some(range)` of it |
| `Board::restart()` | boots the board's app |
| `Shelf::list()` | the objects' names, sorted |
| `Shelf::read::<T>(name)` | the object, a copy: objshelf's `with` |
| `Shelf::insert(name, value)` | adds an object, written before this returns |
| `Shelf::remove(name)` | removes an object, written before this returns |
| `Shelf::usage()`, `Shelf::wear()` | objshelf's |
| `Shelf::unmount()` | unmounts the store, before a restart |

The `Shelf` functions are objshelf's, by name, without handles, flushes or `Ok(None)`: on the PC,
nothing else uses the store. To change an object, `remove` it, then `insert` it. The errors are
objshelf's too: `NotFound`, `AlreadyExists`, `NameTooLong`, `WrongType`, `TooBig`, and `Busy`,
which never comes on the PC.

**Types:** objshelf stores each object with a tag of its type's name (its crate and module path),
and reads it only as that type. Insert an app's objects with the app's own types, from its own
crates, as its firmware reads them.

## Development

```bash
make lint      # rustfmt and clippy: the library, the protocol, the server, the HIL helper
make test      # against a fake board: its bootloader, then the server over flashes in RAM
make server    # rebuilds the server's image, src/server.elf
make hil       # on the board, with an STLink, unattended (tests/hil/run.sh)
make hil_usb   # on the board, through its USB-C port alone, as an end user
```

The library embeds the server already built, `src/server.elf`, so that the crate builds without the
board's target. Its source is [`server/`](server), with [`protocol/`](protocol). After changing
`server/` or `protocol/`, rebuild it with `make server`: until then, `make lint` and the HIL runs
fail. Building the server and linting need the `thumbv7em-none-eabihf` target. Both HIL runs need the board's USB-C port on the host.

- **`make hil`** also needs an STLink on the board, for the setup only: it flashes
  [`tests/hil/enter_bootloader`](tests/hil/enter_bootloader) in place of the board's app, which
  jumps into the bootloader at each reset, so that the tests run with no one at the board. The last
  test writes its debug build over USB, which the probe then verifies. Flash the app back
  afterwards.
- **`make hil_usb`** needs someone at the board, to press BOOT and RESET when asked, twice. The last
  test writes mseq_rt's demo (`MSEQ_RT`, `../mseq_rt` by default) and leaves it running.

A debug probe arms the chip's reset catch, which survives RESET and stops the bootloader: after a
probe was attached, switch the board off and on before starting its bootloader by hand.

## License

Licensed under the GNU Lesser General Public License, version 2.1 only (`LGPL-2.1-only`). See
[LICENSE](LICENSE).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
mseq_link by you shall be licensed as LGPL-2.1-only, without any additional terms or
conditions.
