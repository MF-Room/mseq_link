//! The board: its server, started through the ROM bootloader, and the link to it.

use std::io;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use embedded_storage::nor_flash::NorFlash;
use mseq_link_protocol::{BAUD_RATES, Info, Op, START_BAUD};
use serialport::{SerialPortInfo, SerialPortType};

use crate::app;
use crate::bootloader;
use crate::error::{Error, LinkError};
use crate::flash::RemoteFlash;
use crate::link::{Link, Parity, Port};
use crate::shelf::Shelf;

pub(crate) mod server {
    include!(concat!(env!("OUT_DIR"), "/server.rs"));
}

/// The USB vendor and product IDs of the board's CP2102N, behind its USB-C port.
const USB_ID: (u16, u16) = (0x10C4, 0xEA60);

/// How to reach the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The board's serial port: `None` finds it by the USB ID of its CP2102N.
    pub port: Option<String>,
    /// The link's baud rate, from 9600 to 3 000 000.
    pub baud: u32,
    /// How long [`Board::connect`] waits for the board's bootloader, while the user presses BOOT
    /// and RESET. Meanwhile it only polls the bootloader, which resets a server left running.
    ///
    /// Zero tries once, the bootloader, then a server an earlier `Board` left running: first try
    /// that, then ask the user to press the buttons, and wait.
    pub wait: Duration,
}

impl Default for Options {
    /// The port `$SERIAL` names, else the board's found by USB ID, at 2 Mbaud, without waiting.
    fn default() -> Self {
        Self {
            port: std::env::var("SERIAL").ok(),
            baud: 2_000_000,
            wait: Duration::ZERO,
        }
    }
}

/// The board's port among `ports`: the one of a CP2102N. macOS lists each port twice, as
/// `/dev/cu.*` and `/dev/tty.*`, which waits for a carrier: the first is kept.
pub(crate) fn find_port(ports: Vec<SerialPortInfo>) -> Result<String, Error> {
    let names: Vec<String> = ports
        .into_iter()
        .filter(|port| {
            matches!(&port.port_type, SerialPortType::UsbPort(usb) if (usb.vid, usb.pid) == USB_ID)
        })
        .map(|port| port.port_name)
        .collect();
    let mut boards: Vec<String> = names
        .iter()
        .filter(|name| {
            !name
                .strip_prefix("/dev/tty.")
                .is_some_and(|device| names.contains(&format!("/dev/cu.{device}")))
        })
        .cloned()
        .collect();
    match boards.len() {
        0 => Err(Error::NoPort),
        1 => Ok(boards.remove(0)),
        _ => Err(Error::SeveralPorts(boards)),
    }
}

/// The MSeq board, its server running: its app can be written, its store mounted, then the board
/// restarted into its app.
///
/// The server runs from the board's RAM until the board restarts: the board's flashes change only
/// as asked.
pub struct Board {
    link: Arc<Mutex<Link>>,
    info: Info,
    /// Restarted: the server is gone.
    restarted: bool,
}

impl Board {
    /// Reaches the board: starts the server through the ROM bootloader, or reaches the server an
    /// earlier `Board` left running. With `options.wait`, waits for the bootloader alone (see
    /// [`Options::wait`]).
    ///
    /// The user starts the bootloader: hold BOOT, press and release RESET, then release BOOT.
    pub fn connect(options: &Options) -> Result<Self, Error> {
        let name = match &options.port {
            Some(name) => name.clone(),
            None => find_port(serialport::available_ports()?)?,
        };
        let port = serialport::new(&name, START_BAUD)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::Even)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .open()
            .map_err(|error| match error.kind() {
                serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied) => {
                    Error::PortDenied(name.clone())
                }
                _ => error.into(),
            })?;
        Self::connect_through(Box::new(port), options.baud, options.wait).map_err(|error| {
            match error {
                Error::NoBoard(_) => Error::NoBoard(name),
                error => error,
            }
        })
    }

    pub(crate) fn connect_through(
        mut port: Box<dyn Port>,
        baud: u32,
        wait: Duration,
    ) -> Result<Self, Error> {
        if !BAUD_RATES.contains(&baud) {
            return Err(Error::Baud(baud));
        }
        if !wait.is_zero() {
            // Until the user starts the bootloader: its sync byte alone, which the app doesn't
            // hear, and which a bootloader just starting takes well. Any other byte, a server's
            // frame, would mislead its baud rate detection until the next reset.
            let deadline = Instant::now() + wait;
            loop {
                if bootloader::sync(&mut *port)? {
                    return Self::start(port, baud);
                }
                if Instant::now() >= deadline {
                    return Err(Error::NoBoard(String::new()));
                }
            }
        }
        if bootloader::sync(&mut *port)? {
            return Self::start(port, baud);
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

    /// Uploads the server through the bootloader, synced on `port`, and starts it at `baud`.
    fn start(mut port: Box<dyn Port>, baud: u32) -> Result<Self, Error> {
        bootloader::check_chip(&mut *port)?;
        bootloader::write(&mut *port, server::LOAD_ADDRESS, server::IMAGE)?;
        bootloader::go(&mut *port, server::LOAD_ADDRESS)?;
        port.configure(START_BAUD, Parity::None)?;
        let mut link = Link::new(port, START_BAUD);
        // The server sets its clocks and its flash up first: up to 500 ms when the flash is still
        // busy with an erase that a reset cut.
        for _ in 0..3 {
            match link.hello(baud) {
                Err(LinkError::NoAnswer) => continue,
                result => return Ok(Self::new(link, result?)),
            }
        }
        Err(LinkError::NoAnswer.into())
    }

    fn new(link: Link, info: Info) -> Self {
        Self {
            link: Arc::new(Mutex::new(link)),
            info,
            restarted: false,
        }
    }

    /// The server, and the board's NOR flash: its JEDEC ID, capacity, sector and page sizes.
    pub fn info(&self) -> Info {
        self.info
    }

    /// The link's baud rate.
    pub fn baud(&self) -> u32 {
        self.link().baud()
    }

    /// Writes the app `elf` into the chip's flash, in place of the one there: the ELF that cargo
    /// builds for the board. The board boots it at its [`restart`](Board::restart).
    ///
    /// Erases the sectors the app covers, then writes it, checking each block: about 5 s for
    /// 160 KB. If it stops before the end, the board starts no app, but its bootloader still
    /// starts with BOOT and RESET: write it again.
    pub fn program_app(&self, elf: &[u8]) -> Result<(), Error> {
        let image = app::image(elf)?;
        app::program(&mut self.link(), &image)
    }

    /// Mounts the board's store on `range` of its NOR flash, all of it by default, as mseq_rt
    /// does: it must be the range the board's firmware mounts. Reads the store's sectors in use: a
    /// few seconds.
    ///
    /// [`Error::Mounted`] while another `Shelf` of this board is mounted.
    pub fn mount(&self, range: Option<Range<u32>>) -> Result<Shelf, Error> {
        if Arc::strong_count(&self.link) > 1 {
            return Err(Error::Mounted);
        }
        let nor = self.info.nor.ok_or(Error::NoNor)?;
        if nor.sector_size as usize != RemoteFlash::ERASE_SIZE {
            return Err(Error::SectorSize(nor.sector_size));
        }
        let range = range.unwrap_or(0..nor.capacity);
        Shelf::mount(RemoteFlash::new(self.link.clone(), &nor), range)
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
