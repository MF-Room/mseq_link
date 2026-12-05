# mseq_objshelf_link

[![CI](https://github.com/MF-Room/mseq_objshelf_link/actions/workflows/ci.yml/badge.svg)](https://github.com/MF-Room/mseq_objshelf_link/actions/workflows/ci.yml)
[![License: LGPL v2.1](https://img.shields.io/badge/License-LGPL_v2.1-blue.svg)](LICENSE)

Read and write the objects of the [MSeq board](https://github.com/MF-Room/mseq_pcb)'s
[objshelf](https://crates.io/crates/objshelf) store from a PC, through the board's USB-C port: to
preconfigure it with an app's data, or to see what it holds.

The store sits on the board's NOR flash, where [mseq_rt](https://github.com/MF-Room/mseq_rt) apps
keep their objects. This crate reaches it with nothing of the board's firmware, and leaves the app in
the board's flash as it was:

1. `Board::connect` uploads a small NOR server, 18 KiB, into the board's RAM through the STM32's ROM
   bootloader, and starts it.
2. `Board::mount` runs objshelf's own NOR backend on the PC, over that server: the store is the one
   the board's firmware sees, object for object.
3. `Board::restart` boots the board's app again.

## Usage

```toml
[dependencies]
mseq_objshelf_link = { git = "https://github.com/MF-Room/mseq_objshelf_link" }
serde = { version = "1", features = ["derive"] }
get-size2 = { version = "0.11", features = ["derive"] }
```

```rust
use mseq_objshelf_link::{Board, Options};

let board = Board::connect(&Options::default())?;
let mut shelf = board.mount(None)?;
shelf.insert("settings", Settings { tempo: 120 })?;
let settings: Settings = shelf.read("settings")?;
shelf.unmount()?;
board.restart()?;
```

First, put the board in its bootloader: **hold BOOT, press and release RESET, release BOOT**. If a
debug probe was attached since the board was powered on, power-cycle it first: the probe's reset
catch survives RESET, and would stop the bootloader.

`Options::default()` takes the port from `SERIAL`, else `/dev/ttyUSB0` on Linux and the first
`/dev/cu.usbserial*` on macOS, at 2 Mbaud. On Linux, the user needs the `dialout` group.

On the board, at 2 Mbaud: connecting takes 2.4 s through the bootloader (the upload of the server,
18 KiB, at 115200 baud), 0.7 s to a server already running; inserting 38 KiB, 1.1 s. Mounting reads
each sector's header, then every page of the sectors the store has formatted, replaced objects
included, at about 200 KB/s: 6 s for a store that held 415 KB of replaced objects. Each request
also costs about 1 ms of round trip.

While the server runs, the board's OLED, if it has one, shows what it does: the flash, the link's
baud rate, the request under way, and the bytes read and written so far.
[`examples/preconfigure.rs`](examples/preconfigure.rs) is a whole program:
`cargo run --release --example preconfigure`.

## The API

| Function | What it does |
|---|---|
| `Board::connect(&Options)` | starts the server through the bootloader, or reaches the one an earlier `Board` left running |
| `Board::info()`, `Board::baud()` | the flash (JEDEC ID, capacity, sector and page sizes), the link's rate |
| `Board::mount(range)` | mounts the store: the whole flash by default, as mseq_rt does |
| `Board::restart()` | boots the board's app |
| `Shelf::list()` | the objects' names, sorted |
| `Shelf::read::<T>(name)` | the object, a copy: objshelf's `with` |
| `Shelf::insert(name, value)` | adds an object, written before this returns |
| `Shelf::remove(name)` | removes an object, written before this returns |
| `Shelf::usage()`, `Shelf::wear()` | objshelf's |
| `Shelf::unmount()` | unmounts the store, before a restart |

These are objshelf's functions, by name, without handles, flushes or `Ok(None)`: on the PC, nothing
else uses the store. To change an object, `remove` it, then `insert` it. The errors are objshelf's
too: `NotFound`, `AlreadyExists`, `NameTooLong`, `WrongType`.

**Types:** objshelf stores each object with a tag of its type's name (its crate and module path),
and reads it only as that type. Insert an app's objects with the app's own types, from its own
crates, as its firmware reads them.

## How it works

```text
PC                                              MSeq board (STM32F413)
Shelf ─ objshelf NorBackend ─ RemoteFlash ─┐    ┌─ server, in RAM ─ W25Q16JV (SPI2)
                                           USB-C (CP2102N) ─ USART1
Board::connect ─ ROM bootloader protocol ──┘    └─ ROM bootloader: loads the server, starts it
```

* **The server** ([`server/`](server)) polls USART1 and serves 5 requests: hello, read, program, erase,
  restart. It runs from RAM at `0x2000_8000`, past the bootloader's own RAM, and knows nothing of
  objshelf. Its board specifics are in [`server/src/board.rs`](server/src/board.rs). The build
  script builds it, and the library embeds it.
* **The protocol** ([`protocol/`](protocol)): postcard messages with a CRC-32, in COBS frames. Every
  request can be done again, so a lost or damaged response gets its request sent again. The link
  starts at 115200 baud, the bootloader's, then switches to the rate asked: up to 3 Mbaud, the
  CP2102N's most.
* **`RemoteFlash`**, the `NorFlash` that objshelf runs on, keeps a copy of the pages it read, so
  that objshelf's page reads don't each cost a round trip: mounting reads the sectors' headers 16
  at a time, then the rest of each sector in use, a request each. A program or an erase goes to the board,
  which answers with the CRC of what the flash then holds; a page whose CRC doesn't match is
  forgotten, so that objshelf's own read-back sees the failure and writes it again elsewhere.

## Development

```bash
make lint   # rustfmt and clippy: the library, the protocol, the server, the HIL helper
make test   # against a fake board: its bootloader, then the server over a flash in RAM
make hil    # on the board (scripts/hil.sh)
```

The server needs the `thumbv7em-none-eabihf` target. `make hil` also needs an STLink on the board,
for the setup only, and the board's USB-C port on the host: it flashes
[`hil/enter_bootloader`](hil/enter_bootloader) in place of the board's app, which jumps into the
bootloader at each reset, so that the tests run with no one at the board. Flash the app back
afterwards.

## License

Licensed under the GNU Lesser General Public License, version 2.1 only (`LGPL-2.1-only`). See
[LICENSE](LICENSE).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
mseq_objshelf_link by you shall be licensed as LGPL-2.1-only, without any additional terms or
conditions.
