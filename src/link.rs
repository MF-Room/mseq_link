//! The link to the board's server: requests and their responses, framed (see the protocol's
//! `frame`), over the serial port.

use std::io;
use std::time::{Duration, Instant};

use mseq_link_protocol::{
    CHIP_WORD, Info, MAX_DATA, Op, PAGE_SIZE, Reply, Request, Response, VERSION, chip_sector,
    frame::{self, DELIMITER, MAX_FRAME, MAX_MESSAGE},
};
use serialport::{ClearBuffer, SerialPort};

use crate::error::LinkError;

/// Tries of a request before giving up: a response lost or damaged gets the request sent again.
const TRIES: usize = 3;
/// Above the time a request and its response take on the wire, and the server's work: the USB
/// round trip, and the host's scheduling.
const MARGIN: Duration = Duration::from_millis(100);
/// The W25Q16JV's longest sector erase and page program.
const SECTOR_ERASE: Duration = Duration::from_millis(400);
const PAGE_PROGRAM: Duration = Duration::from_millis(3);
/// The STM32F413's longest erase, 32 bits at a time, per 16 KiB of a sector: 500 ms for 16 KiB,
/// 1.1 s for 64 KiB, 2 s for 128 KiB, here 4 s. And its longest word program.
const CHIP_ERASE_PER_16K: Duration = Duration::from_millis(500);
const CHIP_WORD_PROGRAM: Duration = Duration::from_micros(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Parity {
    None,
    /// The ROM bootloader's.
    Even,
}

/// A serial port: the board's, or a fake one in the tests.
pub(crate) trait Port: Send {
    fn configure(&mut self, baud: u32, parity: Parity) -> io::Result<()>;
    fn send(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Receives what has come, waiting up to `timeout` for something: 0 bytes once it is over.
    fn receive(&mut self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize>;
    /// Drops what was received and not read yet.
    fn discard_input(&mut self) -> io::Result<()>;
}

impl Port for Box<dyn SerialPort> {
    fn configure(&mut self, baud: u32, parity: Parity) -> io::Result<()> {
        self.set_baud_rate(baud)?;
        self.set_parity(match parity {
            Parity::None => serialport::Parity::None,
            Parity::Even => serialport::Parity::Even,
        })?;
        Ok(())
    }

    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_all(bytes)?;
        self.flush()
    }

    fn receive(&mut self, buffer: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.set_timeout(timeout.max(Duration::from_millis(1)))?;
        match self.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(0),
            result => result,
        }
    }

    fn discard_input(&mut self) -> io::Result<()> {
        Ok(self.clear(ClearBuffer::Input)?)
    }
}

/// A reply, owning its data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    Hello(Info),
    Data(Vec<u8>),
    Crc(u32),
    Done,
}

pub(crate) struct Link {
    port: Box<dyn Port>,
    baud: u32,
    seq: u16,
    /// Bytes received after the last delimiter.
    received: Vec<u8>,
}

impl Link {
    /// The link over `port`, already set to `baud`, 8N1.
    pub(crate) fn new(port: Box<dyn Port>, baud: u32) -> Self {
        Self {
            port,
            baud,
            seq: 0,
            received: Vec::new(),
        }
    }

    pub(crate) fn into_port(self) -> Box<dyn Port> {
        self.port
    }

    pub(crate) fn baud(&self) -> u32 {
        self.baud
    }

    /// Greets the server, and switches the link to `baud`: the server's description.
    pub(crate) fn hello(&mut self, baud: u32) -> Result<Info, LinkError> {
        let info = match self.request(&Op::Hello { baud })? {
            Answer::Hello(info) => info,
            _ => return Err(LinkError::UnexpectedReply),
        };
        if info.version != VERSION {
            return Err(LinkError::Version(info.version));
        }
        if baud != self.baud {
            // The server switches once its response is out, as it is now.
            self.port.configure(baud, Parity::None)?;
            self.baud = baud;
            self.received.clear();
            // Through at the new rate.
            self.request(&Op::Hello { baud })?;
        }
        Ok(info)
    }

    /// Sends `op` and returns the server's reply, sending it again up to [`TRIES`] times while no
    /// valid response comes.
    pub(crate) fn request(&mut self, op: &Op) -> Result<Answer, LinkError> {
        self.seq = self.seq.wrapping_add(1);
        let request = Request {
            seq: self.seq,
            op: op.clone(),
        };
        let mut scratch = vec![0; MAX_MESSAGE + 4];
        // A delimiter first, ending whatever the server received before as a frame of its own.
        let mut sent = vec![DELIMITER; MAX_FRAME + 1];
        let len =
            frame::encode(&request, &mut scratch, &mut sent[1..]).expect("requests fit a frame");
        let sent = &sent[..len + 1];
        let timeout = self.timeout(op, sent.len());
        for _ in 0..TRIES {
            self.port.send(sent)?;
            if let Some(result) = self.response(self.seq, timeout)? {
                return result.map_err(LinkError::Fault);
            }
        }
        Err(LinkError::NoAnswer)
    }

    /// The response `seq`, waiting up to `timeout` for it: `None` if it doesn't come. Frames that
    /// don't decode, and the responses of earlier requests, are dropped.
    fn response(
        &mut self,
        seq: u16,
        timeout: Duration,
    ) -> Result<Option<Result<Answer, mseq_link_protocol::Fault>>, LinkError> {
        let deadline = Instant::now() + timeout;
        loop {
            while let Some(end) = self.received.iter().position(|&byte| byte == DELIMITER) {
                let mut frame: Vec<u8> = self.received.drain(..=end).collect();
                frame.pop();
                if let Ok(response) = frame::decode::<Response>(&mut frame)
                    && response.seq == seq
                {
                    return Ok(Some(response.result.map(|reply| match reply {
                        Reply::Hello(info) => Answer::Hello(info),
                        Reply::Data(data) => Answer::Data(data.to_vec()),
                        Reply::Crc(crc) => Answer::Crc(crc),
                        Reply::Done => Answer::Done,
                    })));
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let mut buffer = [0; 4096];
            let len = self.port.receive(&mut buffer, left)?;
            if len == 0 {
                return Ok(None);
            }
            self.received.extend_from_slice(&buffer[..len]);
            // A frame never gets this long: what came is not frames.
            if self.received.len() > 2 * MAX_FRAME {
                self.received.clear();
            }
        }
    }

    /// How long a response to `op` can take: the request and the response on the wire, the
    /// server's work, and [`MARGIN`].
    fn timeout(&self, op: &Op, request_len: usize) -> Duration {
        let (response_len, work) = match op {
            Op::Read { len, .. } => (usize::from(*len), Duration::ZERO),
            Op::ReadStrided { len, count, .. } => {
                (usize::from(*len) * usize::from(*count), Duration::ZERO)
            }
            Op::Program { data, .. } => (
                0,
                PAGE_PROGRAM * (data.len().div_ceil(PAGE_SIZE as usize) as u32 + 1),
            ),
            Op::Erase { sectors, .. } => (0, SECTOR_ERASE * u32::from(*sectors)),
            Op::EraseChip { sector } => (
                0,
                CHIP_ERASE_PER_16K
                    * chip_sector(*sector).map_or(0, |range| range.len() as u32 >> 14),
            ),
            Op::ProgramChip { data, .. } => {
                (0, CHIP_WORD_PROGRAM * (data.len() as u32 / CHIP_WORD))
            }
            Op::Hello { .. } | Op::Restart => (0, Duration::ZERO),
        };
        // Headers, the CRC and COBS, at most.
        let response_len = response_len + response_len / 254 + 32;
        let bits = 10 * (request_len + response_len.min(MAX_DATA + 64)) as u64;
        let wire = Duration::from_micros(bits * 1_000_000 / u64::from(self.baud));
        wire + work + MARGIN
    }
}
