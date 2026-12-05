//! A board on the PC, behind a fake serial port: its ROM bootloader (AN3155, the commands this
//! crate sends), then the server's `serve` over flashes in RAM, as the board runs them.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashErrorKind, ReadNorFlash, check_erase, check_read, check_write,
};
use mseq_link_protocol::{
    CHIP_CAPACITY, Fault, Op, Reply, Request, START_BAUD, ServerChipFlash, ServerFlash,
    chip_sector,
    frame::{self, DELIMITER, MAX_FRAME, MAX_MESSAGE},
    serve,
};

use crate::board::server;
use crate::link::{Parity, Port};

const RAM_START: u32 = 0x2000_0000;
const RAM_SIZE: usize = 320 << 10;
pub(crate) const CAPACITY: usize = 2 << 20;

/// The W25Q16JV, in RAM, shared so that a test can mount objshelf on it directly too.
#[derive(Clone)]
pub(crate) struct RamFlash {
    pub(crate) data: Arc<Mutex<Vec<u8>>>,
    /// Programs left that fail: their first byte stays as it was.
    pub(crate) failing_programs: Arc<Mutex<usize>>,
}

impl RamFlash {
    pub(crate) fn new() -> Self {
        Self {
            data: Arc::new(Mutex::new(vec![0xFF; CAPACITY])),
            failing_programs: Arc::default(),
        }
    }
}

impl ErrorType for RamFlash {
    type Error = NorFlashErrorKind;
}

impl ReadNorFlash for RamFlash {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        check_read(self, offset, bytes.len())?;
        let start = offset as usize;
        bytes.copy_from_slice(
            &self.data.lock().unwrap_or_else(PoisonError::into_inner)[start..start + bytes.len()],
        );
        Ok(())
    }

    fn capacity(&self) -> usize {
        CAPACITY
    }
}

impl NorFlash for RamFlash {
    const WRITE_SIZE: usize = 1;
    const ERASE_SIZE: usize = 4096;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        check_erase(self, from, to)?;
        self.data.lock().unwrap_or_else(PoisonError::into_inner)[from as usize..to as usize]
            .fill(0xFF);
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        check_write(self, offset, bytes.len())?;
        let mut skip = 0;
        let mut failing = self
            .failing_programs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *failing > 0 && !bytes.is_empty() {
            *failing -= 1;
            skip = 1;
        }
        let start = offset as usize;
        let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        let cells = &mut data[start..start + bytes.len()];
        for (cell, byte) in cells.iter_mut().zip(bytes).skip(skip) {
            *cell &= byte;
        }
        Ok(())
    }
}

impl ServerFlash for RamFlash {
    fn jedec_id(&self) -> [u8; 3] {
        [0xEF, 0x40, 0x15]
    }
}

/// The STM32F413's flash, in RAM, with what was done to it.
pub(crate) struct RamChip {
    pub(crate) data: Vec<u8>,
    /// The sectors erased, in order.
    pub(crate) erased: Vec<u8>,
    /// Where each program started, in order.
    pub(crate) programmed: Vec<u32>,
    /// Programs left that fail: their first word stays as it was.
    pub(crate) failing_programs: usize,
}

impl ServerChipFlash for RamChip {
    fn erase_sector(&mut self, sector: u8) -> Result<(), Fault> {
        let range = chip_sector(sector).unwrap();
        self.data[range.start as usize..range.end as usize].fill(0xFF);
        self.erased.push(sector);
        Ok(())
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), Fault> {
        let skip = if self.failing_programs > 0 {
            self.failing_programs -= 1;
            4
        } else {
            0
        };
        let start = offset as usize;
        let cells = &mut self.data[start..start + data.len()];
        for (cell, byte) in cells.iter_mut().zip(data).skip(skip) {
            *cell &= byte;
        }
        self.programmed.push(offset);
        Ok(())
    }

    fn read(&mut self, offset: u32, bytes: &mut [u8]) {
        let start = offset as usize;
        bytes.copy_from_slice(&self.data[start..start + bytes.len()]);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// Running its app: deaf to the link.
    App,
    /// In the ROM bootloader, `synced` once it got the sync byte.
    Bootloader { synced: bool },
    /// The server runs, at `baud`.
    Server { baud: u32 },
}

pub(crate) struct FakeBoard {
    pub(crate) state: State,
    pub(crate) flash: RamFlash,
    /// Whether the NOR flash answers.
    pub(crate) nor_answers: bool,
    pub(crate) chip: RamChip,
    /// Running its app, the bootloader's sync bytes it gets until the user presses BOOT and
    /// RESET: the last is lost, sent as the bootloader starts.
    pub(crate) syncs_until_bootloader: Option<usize>,
    pub(crate) product_id: u16,
    pub(crate) ram: Vec<u8>,
    /// Responses left that the server sends, but the PC doesn't get.
    pub(crate) lost_responses: usize,
    /// The requests the server decoded.
    pub(crate) requests: usize,
    /// What the board received of the command or frame under way.
    received: Vec<u8>,
    /// What the board sent, that the PC didn't read yet.
    sent: VecDeque<u8>,
}

impl FakeBoard {
    /// A board in its bootloader, with a blank flash.
    pub(crate) fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            state: State::Bootloader { synced: false },
            flash: RamFlash::new(),
            nor_answers: true,
            chip: RamChip {
                data: vec![0xFF; CHIP_CAPACITY as usize],
                erased: Vec::new(),
                programmed: Vec::new(),
                failing_programs: 0,
            },
            syncs_until_bootloader: None,
            product_id: 0x0463,
            ram: vec![0; RAM_SIZE],
            lost_responses: 0,
            requests: 0,
            received: Vec::new(),
            sent: VecDeque::new(),
        }))
    }

    /// Restarted into its bootloader, as with BOOT and RESET.
    pub(crate) fn enter_bootloader(&mut self) {
        self.state = State::Bootloader { synced: false };
        self.received.clear();
    }

    fn receive(&mut self, bytes: &[u8], baud: u32, parity: Parity) {
        match self.state {
            State::App if (baud, parity) == (START_BAUD, Parity::Even) => {
                for _ in bytes.iter().filter(|&&byte| byte == 0x7F) {
                    match &mut self.syncs_until_bootloader {
                        Some(0 | 1) => {
                            self.syncs_until_bootloader = None;
                            self.enter_bootloader();
                            return;
                        }
                        Some(left) => *left -= 1,
                        None => {}
                    }
                }
            }
            State::App => {}
            State::Bootloader { .. } if (baud, parity) == (START_BAUD, Parity::Even) => {
                for &byte in bytes {
                    self.bootloader(byte);
                }
            }
            State::Server { baud: rate } if (baud, parity) == (rate, Parity::None) => {
                for &byte in bytes {
                    self.server(byte);
                }
            }
            // Garbled: another rate or parity.
            _ => {}
        }
    }

    /// The bootloader's commands, a byte at a time.
    fn bootloader(&mut self, byte: u8) {
        const ACK: u8 = 0x79;
        const NACK: u8 = 0x1F;
        let State::Bootloader { synced } = self.state else {
            return;
        };
        if !synced {
            if byte == 0x7F {
                self.state = State::Bootloader { synced: true };
                self.sent.push_back(ACK);
            }
            return;
        }
        self.received.push(byte);
        let message = self.received.clone();
        match message.as_slice() {
            [command, complement] if *complement != !*command => {
                self.received.clear();
                self.sent.push_back(NACK);
            }
            [0x02, 0xFD] => {
                self.received.clear();
                let [high, low] = self.product_id.to_be_bytes();
                self.sent.extend([ACK, 1, high, low, ACK]);
            }
            [0x31, 0xCE] | [0x21, 0xDE] => self.sent.push_back(ACK),
            [_, _] => {
                self.received.clear();
                self.sent.push_back(NACK);
            }
            [command, _, address @ .., sum] if address.len() == 4 => {
                if address.iter().fold(0, |x, b| x ^ b) != *sum {
                    self.received.clear();
                    self.sent.push_back(NACK);
                    return;
                }
                self.sent.push_back(ACK);
                if *command == 0x21 {
                    self.received.clear();
                    self.go(u32::from_be_bytes(address.try_into().unwrap()));
                }
            }
            [0x31, _, a0, a1, a2, a3, _, len, rest @ ..] if rest.len() == usize::from(*len) + 2 => {
                let (data, sum) = rest.split_at(rest.len() - 1);
                let check = data.iter().fold(*len, |x, b| x ^ b);
                let address = u32::from_be_bytes([*a0, *a1, *a2, *a3]);
                let start = (address - RAM_START) as usize;
                self.ram[start..start + data.len()].copy_from_slice(data);
                self.received.clear();
                self.sent
                    .push_back(if check == sum[0] { ACK } else { NACK });
            }
            _ => {}
        }
    }

    /// Jumps to `address`: the server, if it is what the RAM holds there.
    fn go(&mut self, address: u32) {
        let start = (address - RAM_START) as usize;
        assert_eq!(address, server::LOAD_ADDRESS);
        assert_eq!(&self.ram[start..start + server::IMAGE.len()], server::IMAGE);
        self.state = State::Server { baud: START_BAUD };
    }

    /// The server's main loop, a byte at a time.
    fn server(&mut self, byte: u8) {
        if byte != DELIMITER {
            self.received.push(byte);
            return;
        }
        let mut frame = std::mem::take(&mut self.received);
        let Ok(request) = frame::decode::<Request>(&mut frame) else {
            return;
        };
        self.requests += 1;
        let mut data = [0; mseq_link_protocol::MAX_DATA];
        let nor = self.nor_answers.then_some(&mut self.flash);
        let response = serve(nor, &mut self.chip, &request, &mut data);
        if self.lost_responses > 0 {
            self.lost_responses -= 1;
        } else {
            let mut scratch = vec![0; MAX_MESSAGE + 4];
            let mut sent = vec![0; MAX_FRAME];
            let len = frame::encode(&response, &mut scratch, &mut sent).unwrap();
            self.sent.extend(&sent[..len]);
        }
        match (request.op, response.result) {
            (Op::Hello { baud }, Ok(Reply::Hello(_))) => self.state = State::Server { baud },
            (Op::Restart, _) => self.state = State::App,
            _ => {}
        }
    }
}

/// The PC's side of the board's USB-C port.
pub(crate) struct FakePort {
    board: Arc<Mutex<FakeBoard>>,
    baud: u32,
    parity: Parity,
}

impl FakePort {
    pub(crate) fn new(board: &Arc<Mutex<FakeBoard>>) -> Box<Self> {
        Box::new(Self {
            board: board.clone(),
            baud: START_BAUD,
            parity: Parity::Even,
        })
    }
}

impl Port for FakePort {
    fn configure(&mut self, baud: u32, parity: Parity) -> io::Result<()> {
        self.baud = baud;
        self.parity = parity;
        Ok(())
    }

    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.board
            .lock()
            .unwrap()
            .receive(bytes, self.baud, self.parity);
        Ok(())
    }

    /// What the board sent: nothing at once, as if the timeout passed.
    fn receive(&mut self, buffer: &mut [u8], _: Duration) -> io::Result<usize> {
        let mut board = self.board.lock().unwrap_or_else(PoisonError::into_inner);
        let len = buffer.len().min(board.sent.len());
        for (slot, byte) in buffer.iter_mut().zip(board.sent.drain(..len)) {
            *slot = byte;
        }
        Ok(len)
    }

    fn discard_input(&mut self) -> io::Result<()> {
        self.board
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sent
            .clear();
        Ok(())
    }
}
