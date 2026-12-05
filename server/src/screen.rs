//! The OLED, if the board has one: what the server does, for whoever looks at the board.
//!
//! ```text
//! mseq link 0.1.0
//! Flash EF 40 15 2 MiB
//! USB 2000000 baud
//! Writing 0x01A300
//! Read 412K Written 38K
//! Erased 9 sectors
//! ```
//!
//! The server polls USART1, so a byte that comes while it draws, over I2C, can be lost. It only
//! draws when the PC sends nothing: before a response, which the PC waits for, at most every
//! [`REFRESH_MS`], and once the link is idle.

use core::convert::Infallible;
use core::fmt::{self, Write};

use cortex_m::peripheral::DWT;
use embedded_graphics::{
    Drawable, Pixel,
    draw_target::DrawTarget,
    geometry::{OriginDimensions, Point, Size},
    mono_font::{MonoTextStyle, ascii::FONT_6X10},
    pixelcolor::BinaryColor,
    text::{Baseline, Text},
};
use mseq_link_protocol::{CHIP_FLASH, Fault, Op, Reply};

use crate::board::{Panel, SYSCLK_HZ};
use crate::ssd1309::{Frame, PAGES, WIDTH};

/// How often the screen follows the requests, at most, in ms.
pub const REFRESH_MS: u32 = 200;
/// The characters of a line, in the 6 × 10 font.
const LINE: usize = 21;
const LINE_HEIGHT: i32 = 10;

/// What the server is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doing {
    Waiting,
    Reading(u32),
    Writing(u32),
    Erasing(u32),
    /// The chip's flash, at this address in the chip's memory.
    WritingApp(u32),
    /// The chip's flash, this sector.
    ErasingApp(u8),
    Failed(Fault),
    Restarting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Status {
    /// The flash's JEDEC ID and capacity: `None` if it doesn't answer.
    flash: Option<([u8; 3], u32)>,
    baud: u32,
    doing: Doing,
    read: u64,
    written: u64,
    erased: u32,
}

pub struct Screen {
    /// `None` without an OLED.
    panel: Option<Panel>,
    canvas: Canvas,
    status: Status,
    /// What the panel shows.
    shown: Option<Status>,
    /// When it was drawn, on the cycle counter.
    drawn_at: u32,
    /// [`REFRESH_MS`] on the cycle counter.
    refresh_cycles: u32,
}

impl Screen {
    /// The screen of a server whose flash has this JEDEC ID and capacity (`None` if it doesn't
    /// answer), at `baud`, drawn at once.
    pub fn new(panel: Option<Panel>, flash: Option<([u8; 3], u32)>, baud: u32) -> Self {
        let mut screen = Self {
            panel,
            canvas: Canvas::new(),
            status: Status {
                flash,
                baud,
                doing: Doing::Waiting,
                read: 0,
                written: 0,
                erased: 0,
            },
            shown: None,
            drawn_at: 0,
            refresh_cycles: SYSCLK_HZ / 1000 * REFRESH_MS,
        };
        screen.draw();
        screen
    }

    /// Takes a request done, before its response goes: draws it, if the screen wasn't drawn for
    /// [`REFRESH_MS`], or at once for a new baud rate and a restart.
    pub fn record(&mut self, op: &Op, result: &Result<Reply, Fault>) {
        let status = &mut self.status;
        status.doing = match (op, result) {
            (_, Err(fault)) => Doing::Failed(*fault),
            (Op::Hello { baud }, _) => {
                status.baud = *baud;
                Doing::Waiting
            }
            (Op::Read { addr, len }, _) => {
                status.read += u64::from(*len);
                Doing::Reading(*addr)
            }
            (
                Op::ReadStrided {
                    addr, len, count, ..
                },
                _,
            ) => {
                status.read += u64::from(*len) * u64::from(*count);
                Doing::Reading(*addr)
            }
            (Op::Program { addr, data }, _) => {
                status.written += data.len() as u64;
                Doing::Writing(*addr)
            }
            (Op::Erase { addr, sectors }, _) => {
                status.erased += u32::from(*sectors);
                Doing::Erasing(*addr)
            }
            (Op::Restart, _) => Doing::Restarting,
            (Op::ProgramChip { addr, data }, _) => {
                status.written += data.len() as u64;
                Doing::WritingApp(CHIP_FLASH + addr)
            }
            (Op::EraseChip { sector }, _) => {
                status.erased += 1;
                Doing::ErasingApp(*sector)
            }
        };
        let now_due = matches!(op, Op::Hello { .. } | Op::Restart)
            || DWT::cycle_count().wrapping_sub(self.drawn_at) >= self.refresh_cycles;
        if now_due {
            self.draw();
        }
    }

    /// The link is idle: shows what was left to show, and that the server waits.
    pub fn idle(&mut self) {
        if !matches!(self.status.doing, Doing::Failed(_)) {
            self.status.doing = Doing::Waiting;
        }
        self.draw();
    }

    /// Draws the status, if the panel doesn't show it already.
    fn draw(&mut self) {
        let Some(panel) = self.panel.as_mut() else {
            return;
        };
        if self.shown == Some(self.status) {
            return;
        }
        self.canvas.draw_lines(&lines(&self.status));
        // A failed send leaves the panel's RAM unknown: the next draw sends it all.
        self.shown = panel.show(self.canvas.frame()).ok().map(|_| self.status);
        self.drawn_at = DWT::cycle_count();
    }
}

/// The screen's lines.
fn lines(status: &Status) -> [Line; 6] {
    let mut lines: [Line; 6] = Default::default();
    let _ = write!(lines[0], "mseq link {}", env!("CARGO_PKG_VERSION"));
    let _ = match status.flash {
        Some(([a, b, c], capacity)) => write!(
            lines[1],
            "Flash {a:02X} {b:02X} {c:02X} {} MiB",
            capacity >> 20
        ),
        None => write!(lines[1], "Flash: no answer"),
    };
    let _ = write!(lines[2], "USB {} baud", status.baud);
    let _ = match status.doing {
        Doing::Waiting => write!(lines[3], "Waiting"),
        Doing::Reading(addr) => write!(lines[3], "Reading {addr:#08X}"),
        Doing::Writing(addr) => write!(lines[3], "Writing {addr:#08X}"),
        Doing::Erasing(addr) => write!(lines[3], "Erasing {addr:#08X}"),
        Doing::WritingApp(addr) => write!(lines[3], "Writing app {addr:#X}"),
        Doing::ErasingApp(sector) => write!(lines[3], "Erasing app sector {sector}"),
        Doing::Failed(fault) => write!(lines[3], "Failed: {fault:?}"),
        Doing::Restarting => write!(lines[3], "Restarting"),
    };
    let _ = write!(
        lines[4],
        "Read {}K Written {}K",
        status.read >> 10,
        status.written >> 10
    );
    let _ = write!(lines[5], "Erased {} sectors", status.erased);
    lines
}

/// A line of the screen: what fits is kept, the rest cut.
#[derive(Default)]
struct Line {
    bytes: [u8; LINE],
    len: usize,
}

impl Line {
    fn as_str(&self) -> &str {
        // Only whole ASCII characters go in.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes().filter(u8::is_ascii) {
            if self.len < LINE {
                self.bytes[self.len] = byte;
                self.len += 1;
            }
        }
        Ok(())
    }
}

/// The frame, in the layout of the SSD1309's RAM: mseq_rt's canvas.
struct Canvas {
    frame: Frame,
}

impl Canvas {
    const fn new() -> Self {
        Self {
            frame: [[0; WIDTH]; PAGES],
        }
    }

    fn frame(&self) -> &Frame {
        &self.frame
    }

    fn draw_lines(&mut self, lines: &[Line]) {
        let Ok(()) = self.clear(BinaryColor::Off);
        let style = MonoTextStyle::new(&FONT_6X10, BinaryColor::On);
        for (row, line) in (0..).zip(lines) {
            let origin = Point::new(0, LINE_HEIGHT * row);
            let Ok(_) = Text::with_baseline(line.as_str(), origin, style, Baseline::Top).draw(self);
        }
    }
}

impl OriginDimensions for Canvas {
    fn size(&self) -> Size {
        Size::new(WIDTH as u32, (PAGES * 8) as u32)
    }
}

impl DrawTarget for Canvas {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Infallible>
    where
        I: IntoIterator<Item = Pixel<BinaryColor>>,
    {
        for Pixel(point, color) in pixels {
            let (Ok(x), Ok(y)) = (usize::try_from(point.x), usize::try_from(point.y)) else {
                continue;
            };
            if x >= WIDTH || y >= PAGES * 8 {
                continue;
            }
            let byte = &mut self.frame[y / 8][x];
            let bit = 1 << (y % 8);
            match color {
                BinaryColor::On => *byte |= bit,
                BinaryColor::Off => *byte &= !bit,
            }
        }
        Ok(())
    }

    fn clear(&mut self, color: BinaryColor) -> Result<(), Infallible> {
        let byte = match color {
            BinaryColor::On => 0xFF,
            BinaryColor::Off => 0x00,
        };
        self.frame = [[byte; WIDTH]; PAGES];
        Ok(())
    }
}
