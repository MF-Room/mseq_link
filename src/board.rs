//! The board: its server, started through the ROM bootloader, and the link to it.

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use embedded_storage::nor_flash::NorFlash;
use mseq_objshelf_link_protocol::{BAUD_RATES, Info, Op, START_BAUD};

use crate::bootloader;
use crate::error::{Error, LinkError};
use crate::flash::RemoteFlash;
use crate::link::{Link, Parity, Port};
use crate::shelf::Shelf;

pub(crate) mod server {
    include!(concat!(env!("OUT_DIR"), "/server.rs"));
}

/// How to reach the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The board's serial port: its USB-C port's CP2102N.
    pub port: String,
    /// The link's baud rate, from 9600 to 3 000 000.
    pub baud: u32,
}

impl Default for Options {
    /// `$SERIAL`, else `/dev/ttyUSB0` on Linux and the first `/dev/cu.usbserial*` on macOS, at
    /// 2 Mbaud.
    fn default() -> Self {
        Self {
            port: std::env::var("SERIAL").unwrap_or_else(|_| default_port()),
            baud: 2_000_000,
        }
    }
}

fn default_port() -> String {
    if cfg!(target_os = "macos")
        && let Ok(entries) = std::fs::read_dir("/dev")
    {
        let mut ports: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.starts_with("cu.usbserial"))
            .collect();
        ports.sort();
        if let Some(port) = ports.first() {
            return format!("/dev/{port}");
        }
    }
    "/dev/ttyUSB0".into()
}

/// The MSeq board, its server running: its store can be mounted, then the board restarted into
/// its app.
///
/// The server runs from the board's RAM until the board restarts: the app in its flash stays as
/// it was.
pub struct Board {
    link: Arc<Mutex<Link>>,
    info: Info,
    /// Restarted: the server is gone.
    restarted: bool,
}

impl Board {
    /// Reaches the board through `options.port`: starts the server through the ROM bootloader, or
    /// reaches the server an earlier `Board` left running.
    ///
    /// For the bootloader, hold BOOT, press and release RESET, then release BOOT.
    pub fn connect(options: &Options) -> Result<Self, Error> {
        let port = serialport::new(&options.port, START_BAUD)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::Even)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .open()?;
        Self::connect_through(Box::new(port), options.baud).map_err(|error| match error {
            Error::NoBoard(_) => Error::NoBoard(options.port.clone()),
            error => error,
        })
    }

    pub(crate) fn connect_through(mut port: Box<dyn Port>, baud: u32) -> Result<Self, Error> {
        if !BAUD_RATES.contains(&baud) {
            return Err(Error::Baud(baud));
        }
        if bootloader::sync(&mut *port)? {
            bootloader::check_chip(&mut *port)?;
            bootloader::write(&mut *port, server::LOAD_ADDRESS, server::IMAGE)?;
            bootloader::go(&mut *port, server::LOAD_ADDRESS)?;
            port.configure(START_BAUD, Parity::None)?;
            let mut link = Link::new(port, START_BAUD);
            // The server sets its clocks and its flash up first: up to 500 ms when the flash is
            // still busy with an erase that a reset cut.
            for _ in 0..3 {
                match link.hello(baud) {
                    Err(LinkError::NoAnswer) => continue,
                    result => return Ok(Self::new(link, result?)),
                }
            }
            return Err(LinkError::NoAnswer.into());
        }
        // A server already running: at the rate asked, or at the start's, where a `Board` dropped
        // without a restart leaves it.
        let rates = if baud == START_BAUD {
            &[START_BAUD][..]
        } else {
            &[baud, START_BAUD][..]
        };
        for &rate in rates {
            port.configure(rate, Parity::None)?;
            port.discard_input()?;
            let mut link = Link::new(port, rate);
            match link.hello(baud) {
                Ok(info) => return Ok(Self::new(link, info)),
                Err(LinkError::NoAnswer) => port = link.into_port(),
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::NoBoard(String::new()))
    }

    fn new(link: Link, info: Info) -> Self {
        Self {
            link: Arc::new(Mutex::new(link)),
            info,
            restarted: false,
        }
    }

    /// The server, and the board's flash: its JEDEC ID, capacity, sector and page sizes.
    pub fn info(&self) -> Info {
        self.info
    }

    /// The link's baud rate.
    pub fn baud(&self) -> u32 {
        self.link().baud()
    }

    /// Mounts the board's store on `range` of its flash, all of it by default, as mseq_rt does:
    /// it must be the range the board's firmware mounts. Reads the store's sectors in use: a few
    /// seconds.
    ///
    /// [`Error::Mounted`] while another `Shelf` of this board is mounted.
    pub fn mount(&self, range: Option<Range<u32>>) -> Result<Shelf, Error> {
        if Arc::strong_count(&self.link) > 1 {
            return Err(Error::Mounted);
        }
        if self.info.sector_size as usize != RemoteFlash::ERASE_SIZE {
            return Err(Error::SectorSize(self.info.sector_size));
        }
        let range = range.unwrap_or(0..self.info.capacity);
        Shelf::mount(RemoteFlash::new(self.link.clone(), &self.info), range)
    }

    /// Restarts the board: with BOOT released, into the app in its flash.
    ///
    /// [`Error::Mounted`] while a `Shelf` of this board is mounted.
    pub fn restart(mut self) -> Result<(), Error> {
        if Arc::strong_count(&self.link) > 1 {
            return Err(Error::Mounted);
        }
        self.link().request(&Op::Restart)?;
        self.restarted = true;
        Ok(())
    }

    fn link(&self) -> std::sync::MutexGuard<'_, Link> {
        self.link.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Board {
    /// Without a restart, leaves the server at the start's rate, where the next
    /// [`connect`](Board::connect) finds it whatever its rate.
    fn drop(&mut self) {
        if !self.restarted && Arc::strong_count(&self.link) == 1 {
            let _ = self.link().hello(START_BAUD);
        }
    }
}
