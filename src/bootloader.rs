//! The STM32 ROM bootloader, over USART1 (ST's AN3155): enough of it to load the server into RAM
//! and start it. 8E1, at [`START_BAUD`], which the bootloader detects from the sync byte.

use std::time::Duration;

use mseq_objshelf_link_protocol::START_BAUD;

use crate::error::Error;
use crate::link::{Parity, Port};

const SYNC: u8 = 0x7F;
const ACK: u8 = 0x79;
const NACK: u8 = 0x1F;
const GET_ID: u8 = 0x02;
const WRITE_MEMORY: u8 = 0x31;
const GO: u8 = 0x21;
/// The STM32F413's and F423's product ID.
const PRODUCT_ID: u16 = 0x0463;
/// The most bytes a Write Memory writes.
const BLOCK: usize = 256;
/// How long the bootloader takes to answer: writing to RAM is quick.
const ANSWER: Duration = Duration::from_millis(500);
/// How long to wait for the answer to a sync byte, which nothing may answer.
const SYNC_ANSWER: Duration = Duration::from_millis(200);

/// Whether the bootloader answers. Sends the sync byte twice: a bootloader synced already, by an
/// earlier connection, takes the first one for a command, and refuses the pair.
pub(crate) fn sync(port: &mut dyn Port) -> Result<bool, Error> {
    port.configure(START_BAUD, Parity::Even)?;
    port.discard_input()?;
    for _ in 0..2 {
        port.send(&[SYNC])?;
        if let Some(ACK | NACK) = receive_byte(port, SYNC_ANSWER)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Checks that the chip is an STM32F413 or F423, the MSeq board's.
pub(crate) fn check_chip(port: &mut dyn Port) -> Result<(), Error> {
    command(port, GET_ID)?;
    let len = receive(port, 1)?[0];
    if len != 1 {
        return Err(Error::Bootloader(format!("Get ID gave {} bytes", len + 1)));
    }
    let id = receive(port, 2)?;
    acknowledged(port, "Get ID")?;
    match u16::from_be_bytes([id[0], id[1]]) {
        PRODUCT_ID => Ok(()),
        other => Err(Error::UnsupportedChip(other)),
    }
}

/// Writes `image` to the RAM at `address`.
pub(crate) fn write(port: &mut dyn Port, address: u32, image: &[u8]) -> Result<(), Error> {
    for (block, start) in image.chunks(BLOCK).zip((address..).step_by(BLOCK)) {
        command(port, WRITE_MEMORY)?;
        send_address(port, start)?;
        // Whole words: the bootloader writes 4 bytes at a time.
        let mut data = block.to_vec();
        data.resize(block.len().next_multiple_of(4), 0xFF);
        let mut message = vec![(data.len() - 1) as u8];
        message.extend_from_slice(&data);
        message.push(checksum(&message));
        port.send(&message)?;
        acknowledged(port, "Write Memory's data")?;
    }
    Ok(())
}

/// Starts the code at `address`: its vector table, whose stack pointer and reset handler the
/// bootloader takes.
pub(crate) fn go(port: &mut dyn Port, address: u32) -> Result<(), Error> {
    command(port, GO)?;
    send_address(port, address)
}

/// Sends `command` with its complement, and checks it is acknowledged.
fn command(port: &mut dyn Port, command: u8) -> Result<(), Error> {
    port.send(&[command, !command])?;
    acknowledged(port, &format!("command {command:#04x}"))
}

fn send_address(port: &mut dyn Port, address: u32) -> Result<(), Error> {
    let mut message = address.to_be_bytes().to_vec();
    message.push(checksum(&message));
    port.send(&message)?;
    acknowledged(port, &format!("address {address:#010x}"))
}

fn acknowledged(port: &mut dyn Port, what: &str) -> Result<(), Error> {
    match receive_byte(port, ANSWER)? {
        Some(ACK) => Ok(()),
        Some(NACK) => Err(Error::Bootloader(format!("refused {what}"))),
        Some(other) => Err(Error::Bootloader(format!(
            "answered {what} with {other:#04x}"
        ))),
        None => Err(Error::Bootloader(format!("didn't answer {what}"))),
    }
}

/// The XOR of the bytes.
fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum ^ byte)
}

fn receive_byte(port: &mut dyn Port, timeout: Duration) -> Result<Option<u8>, Error> {
    let mut byte = [0];
    Ok((port.receive(&mut byte, timeout)? == 1).then_some(byte[0]))
}

/// `len` bytes, each in [`ANSWER`].
fn receive(port: &mut dyn Port, len: usize) -> Result<Vec<u8>, Error> {
    (0..len)
        .map(|_| {
            receive_byte(port, ANSWER)?.ok_or_else(|| Error::Bootloader("stopped answering".into()))
        })
        .collect()
}
