//! What the server does with each request: on the board, over the W25Q16JV and the STM32F413's
//! flash; in the PC's tests, over flashes in RAM.

use embedded_storage::nor_flash::{NorFlash, NorFlashError, NorFlashErrorKind};

use crate::{
    BAUD_RATES, CHIP_CAPACITY, CHIP_WORD, CRC32, Fault, Info, MAX_DATA, MAX_ERASE_SECTORS, Nor, Op,
    PAGE_SIZE, Reply, Request, Response, VERSION, chip_sector,
};

/// A NOR flash the server can serve: any `NorFlash` with 1-byte reads and writes, that knows its
/// JEDEC ID.
pub trait ServerFlash: NorFlash {
    fn jedec_id(&self) -> [u8; 3];
}

/// The chip's own flash, which holds the app. [`serve`] checks each request's range first.
pub trait ServerChipFlash {
    /// Erases sector `sector`, one of [`chip_sector`]'s.
    fn erase_sector(&mut self, sector: u8) -> Result<(), Fault>;
    /// Programs `data` from `offset`, counted from the flash's start: in whole words, within the
    /// flash. Programming only clears bits.
    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), Fault>;
    /// Reads `bytes` from `offset`, within the flash.
    fn read(&mut self, offset: u32, bytes: &mut [u8]);
}

/// Does `request` on the NOR flash, `None` if it doesn't answer, or on the chip's flash, and
/// returns the response to send. `buffer` holds the data a read answers with, and what is read
/// back after a program or an erase.
///
/// The caller does the rest once the response is sent: switches to the baud rate of an
/// [`Op::Hello`] answered with [`Reply::Hello`], and resets after an [`Op::Restart`].
pub fn serve<'b, F: ServerFlash, C: ServerChipFlash>(
    nor: Option<&mut F>,
    chip: &mut C,
    request: &Request,
    buffer: &'b mut [u8; MAX_DATA],
) -> Response<'b> {
    let result = match (request.op.clone(), nor) {
        (Op::Hello { baud }, nor) => hello(nor.as_deref(), baud),
        (Op::Restart, _) => Ok(Reply::Done),
        (Op::EraseChip { sector }, _) => erase_chip(chip, sector, buffer),
        (Op::ProgramChip { addr, data }, _) => program_chip(chip, addr, data, buffer),
        (_, None) => Err(Fault::Flash),
        (Op::Read { addr, len }, Some(nor)) => read(nor, addr, len.into(), buffer),
        (
            Op::ReadStrided {
                addr,
                len,
                stride,
                count,
            },
            Some(nor),
        ) => read_strided(nor, addr, len.into(), stride, count.into(), buffer),
        (Op::Program { addr, data }, Some(nor)) => program(nor, addr, data, buffer),
        (Op::Erase { addr, sectors }, Some(nor)) => erase(nor, addr, sectors, buffer),
    };
    Response {
        seq: request.seq,
        result,
    }
}

fn hello<'b, F: ServerFlash>(nor: Option<&F>, baud: u32) -> Result<Reply<'b>, Fault> {
    if !BAUD_RATES.contains(&baud) {
        return Err(Fault::BadRequest);
    }
    Ok(Reply::Hello(Info {
        version: VERSION,
        nor: nor.map(|nor| Nor {
            jedec_id: nor.jedec_id(),
            capacity: nor.capacity() as u32,
            sector_size: F::ERASE_SIZE as u32,
            page_size: PAGE_SIZE,
        }),
    }))
}

fn read<'b, F: ServerFlash>(
    flash: &mut F,
    addr: u32,
    len: usize,
    buffer: &'b mut [u8; MAX_DATA],
) -> Result<Reply<'b>, Fault> {
    let data = buffer.get_mut(..len).ok_or(Fault::BadRequest)?;
    flash.read(addr, data).map_err(fault)?;
    Ok(Reply::Data(data))
}

fn read_strided<'b, F: ServerFlash>(
    flash: &mut F,
    addr: u32,
    len: usize,
    stride: u32,
    count: usize,
    buffer: &'b mut [u8; MAX_DATA],
) -> Result<Reply<'b>, Fault> {
    let total = len.checked_mul(count).ok_or(Fault::BadRequest)?;
    let data = buffer.get_mut(..total).ok_or(Fault::BadRequest)?;
    if len > 0 {
        for (chunk, i) in data.chunks_exact_mut(len).zip(0..) {
            let start = stride
                .checked_mul(i)
                .and_then(|offset| addr.checked_add(offset))
                .ok_or(Fault::OutOfBounds)?;
            flash.read(start, chunk).map_err(fault)?;
        }
    }
    Ok(Reply::Data(data))
}

fn program<'b, F: ServerFlash>(
    flash: &mut F,
    addr: u32,
    data: &[u8],
    buffer: &mut [u8; MAX_DATA],
) -> Result<Reply<'b>, Fault> {
    if data.len() > MAX_DATA {
        return Err(Fault::BadRequest);
    }
    flash.write(addr, data).map_err(fault)?;
    let read_back = &mut buffer[..data.len()];
    flash.read(addr, read_back).map_err(fault)?;
    Ok(Reply::Crc(CRC32.checksum(read_back)))
}

fn erase<'b, F: ServerFlash>(
    flash: &mut F,
    addr: u32,
    sectors: u16,
    buffer: &mut [u8; MAX_DATA],
) -> Result<Reply<'b>, Fault> {
    if !(1..=MAX_ERASE_SECTORS).contains(&sectors) {
        return Err(Fault::BadRequest);
    }
    let len = u32::from(sectors) * F::ERASE_SIZE as u32;
    let end = addr.checked_add(len).ok_or(Fault::OutOfBounds)?;
    flash.erase(addr, end).map_err(fault)?;
    let mut digest = CRC32.digest();
    for start in (addr..end).step_by(MAX_DATA) {
        let chunk = &mut buffer[..MAX_DATA.min((end - start) as usize)];
        flash.read(start, chunk).map_err(fault)?;
        digest.update(chunk);
    }
    Ok(Reply::Crc(digest.finalize()))
}

fn erase_chip<'b, C: ServerChipFlash>(
    chip: &mut C,
    sector: u8,
    buffer: &mut [u8; MAX_DATA],
) -> Result<Reply<'b>, Fault> {
    let range = chip_sector(sector).ok_or(Fault::OutOfBounds)?;
    chip.erase_sector(sector)?;
    let mut digest = CRC32.digest();
    for start in range.clone().step_by(MAX_DATA) {
        let chunk = &mut buffer[..MAX_DATA.min((range.end - start) as usize)];
        chip.read(start, chunk);
        digest.update(chunk);
    }
    Ok(Reply::Crc(digest.finalize()))
}

fn program_chip<'b, C: ServerChipFlash>(
    chip: &mut C,
    addr: u32,
    data: &[u8],
    buffer: &mut [u8; MAX_DATA],
) -> Result<Reply<'b>, Fault> {
    if data.len() > MAX_DATA {
        return Err(Fault::BadRequest);
    }
    if !addr.is_multiple_of(CHIP_WORD) || !(data.len() as u32).is_multiple_of(CHIP_WORD) {
        return Err(Fault::NotAligned);
    }
    match addr.checked_add(data.len() as u32) {
        Some(end) if end <= CHIP_CAPACITY => {}
        _ => return Err(Fault::OutOfBounds),
    }
    chip.program(addr, data)?;
    let read_back = &mut buffer[..data.len()];
    chip.read(addr, read_back);
    Ok(Reply::Crc(CRC32.checksum(read_back)))
}

fn fault(error: impl NorFlashError) -> Fault {
    match error.kind() {
        NorFlashErrorKind::NotAligned => Fault::NotAligned,
        NorFlashErrorKind::OutOfBounds => Fault::OutOfBounds,
        _ => Fault::Flash,
    }
}

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use embedded_storage::nor_flash::{
        ErrorType, ReadNorFlash, check_erase, check_read, check_write,
    };

    use super::*;
    use crate::CHIP_SECTORS;

    /// 64 KiB that program like NOR flash: only clearing bits.
    struct RamFlash(Vec<u8>);

    impl ErrorType for RamFlash {
        type Error = NorFlashErrorKind;
    }

    impl ReadNorFlash for RamFlash {
        const READ_SIZE: usize = 1;

        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
            check_read(self, offset, bytes.len())?;
            let start = offset as usize;
            bytes.copy_from_slice(&self.0[start..start + bytes.len()]);
            Ok(())
        }

        fn capacity(&self) -> usize {
            self.0.len()
        }
    }

    impl NorFlash for RamFlash {
        const WRITE_SIZE: usize = 1;
        const ERASE_SIZE: usize = 4096;

        fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
            check_erase(self, from, to)?;
            self.0[from as usize..to as usize].fill(0xFF);
            Ok(())
        }

        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            check_write(self, offset, bytes.len())?;
            let start = offset as usize;
            for (cell, byte) in self.0[start..start + bytes.len()].iter_mut().zip(bytes) {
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

    /// The STM32F413's flash, in RAM.
    struct RamChip(Vec<u8>);

    impl RamChip {
        fn new() -> Self {
            Self(vec![0xFF; CHIP_CAPACITY as usize])
        }
    }

    impl ServerChipFlash for RamChip {
        fn erase_sector(&mut self, sector: u8) -> Result<(), Fault> {
            let range = chip_sector(sector).unwrap();
            self.0[range.start as usize..range.end as usize].fill(0xFF);
            Ok(())
        }

        fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), Fault> {
            let start = offset as usize;
            for (cell, byte) in self.0[start..start + data.len()].iter_mut().zip(data) {
                *cell &= byte;
            }
            Ok(())
        }

        fn read(&mut self, offset: u32, bytes: &mut [u8]) {
            let start = offset as usize;
            bytes.copy_from_slice(&self.0[start..start + bytes.len()]);
        }
    }

    fn run<'b>(
        flash: &mut RamFlash,
        op: Op,
        buffer: &'b mut [u8; MAX_DATA],
    ) -> Result<Reply<'b>, Fault> {
        let response = serve(
            Some(flash),
            &mut RamChip::new(),
            &Request { seq: 9, op },
            buffer,
        );
        assert_eq!(response.seq, 9);
        response.result
    }

    fn run_chip<'b>(
        chip: &mut RamChip,
        op: Op,
        buffer: &'b mut [u8; MAX_DATA],
    ) -> Result<Reply<'b>, Fault> {
        serve::<RamFlash, _>(None, chip, &Request { seq: 9, op }, buffer).result
    }

    #[test]
    fn hello_describes_the_flash() {
        let mut flash = RamFlash(vec![0xFF; 64 << 10]);
        let buffer = &mut [0; MAX_DATA];
        assert_eq!(
            run(&mut flash, Op::Hello { baud: 2_000_000 }, buffer),
            Ok(Reply::Hello(Info {
                version: VERSION,
                nor: Some(Nor {
                    jedec_id: [0xEF, 0x40, 0x15],
                    capacity: 64 << 10,
                    sector_size: 4096,
                    page_size: 256,
                }),
            }))
        );
        assert_eq!(
            run(&mut flash, Op::Hello { baud: 4_000_000 }, buffer),
            Err(Fault::BadRequest)
        );
    }

    #[test]
    fn without_the_nor_only_the_chip_s_flash_is_served() {
        let mut chip = RamChip::new();
        let buffer = &mut [0; MAX_DATA];
        assert_eq!(
            run_chip(&mut chip, Op::Hello { baud: 2_000_000 }, buffer),
            Ok(Reply::Hello(Info {
                version: VERSION,
                nor: None,
            }))
        );
        assert_eq!(
            run_chip(&mut chip, Op::Read { addr: 0, len: 4 }, buffer),
            Err(Fault::Flash)
        );
        assert_eq!(
            run_chip(
                &mut chip,
                Op::ProgramChip {
                    addr: 0,
                    data: &[1, 2, 3, 4]
                },
                buffer
            ),
            Ok(Reply::Crc(CRC32.checksum(&[1, 2, 3, 4])))
        );
    }

    #[test]
    fn the_chip_s_sectors_tile_its_flash() {
        let sectors: Vec<_> = (0..CHIP_SECTORS).map(|s| chip_sector(s).unwrap()).collect();
        assert_eq!(sectors[0], 0..16 << 10);
        assert_eq!(sectors[4], 64 << 10..128 << 10);
        assert_eq!(sectors[5], 128 << 10..256 << 10);
        for pair in sectors.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        assert_eq!(sectors[15].end, CHIP_CAPACITY);
        assert_eq!(chip_sector(CHIP_SECTORS), None);
    }

    #[test]
    fn program_and_erase_the_chip() {
        let mut chip = RamChip::new();
        let buffer = &mut [0; MAX_DATA];
        let data: Vec<u8> = (0..MAX_DATA).map(|i| i as u8).collect();
        // The last bytes of sector 4, then the first of sector 5.
        let addr = (128 << 10) - 2048;
        assert_eq!(
            run_chip(&mut chip, Op::ProgramChip { addr, data: &data }, buffer),
            Ok(Reply::Crc(CRC32.checksum(&data)))
        );
        // Programming only clears bits: the CRC tells what the flash holds.
        assert_eq!(
            run_chip(
                &mut chip,
                Op::ProgramChip {
                    addr,
                    data: &[0xFF, 0x0F, 0xFF, 0xFF]
                },
                buffer
            ),
            Ok(Reply::Crc(CRC32.checksum(&[0x00, 0x01, 0x02, 0x03])))
        );
        assert_eq!(
            run_chip(&mut chip, Op::EraseChip { sector: 4 }, buffer),
            Ok(Reply::Crc(CRC32.checksum(&[0xFF; 64 << 10])))
        );
        assert_eq!(&chip.0[addr as usize..][..2048], &[0xFF; 2048]);
        assert_eq!(&chip.0[128 << 10..][..2048], &data[2048..]);
        assert_eq!(
            run_chip(&mut chip, Op::EraseChip { sector: 5 }, buffer),
            Ok(Reply::Crc(CRC32.checksum(&[0xFF; 128 << 10])))
        );
    }

    #[test]
    fn chip_requests_out_of_limits_fail() {
        let mut chip = RamChip::new();
        let buffer = &mut [0; MAX_DATA];
        let too_long = [0; MAX_DATA + 4];
        let cases = [
            (Op::EraseChip { sector: 16 }, Fault::OutOfBounds),
            (
                Op::ProgramChip {
                    addr: 2,
                    data: &[0; 4],
                },
                Fault::NotAligned,
            ),
            (
                Op::ProgramChip {
                    addr: 0,
                    data: &[0; 3],
                },
                Fault::NotAligned,
            ),
            (
                Op::ProgramChip {
                    addr: CHIP_CAPACITY - 4,
                    data: &[0; 8],
                },
                Fault::OutOfBounds,
            ),
            (
                Op::ProgramChip {
                    addr: u32::MAX - 3,
                    data: &[0; 8],
                },
                Fault::OutOfBounds,
            ),
            (
                Op::ProgramChip {
                    addr: 0,
                    data: &too_long,
                },
                Fault::BadRequest,
            ),
        ];
        for (op, fault) in cases {
            assert_eq!(
                run_chip(&mut chip, op.clone(), buffer),
                Err(fault),
                "{op:?}"
            );
        }
        assert!(chip.0.iter().all(|&byte| byte == 0xFF));
    }

    #[test]
    fn program_read_and_erase() {
        let mut flash = RamFlash(vec![0xFF; 64 << 10]);
        let buffer = &mut [0; MAX_DATA];
        let data: Vec<u8> = (0..300).map(|i| i as u8).collect();
        assert_eq!(
            run(
                &mut flash,
                Op::Program {
                    addr: 4000,
                    data: &data
                },
                buffer
            ),
            Ok(Reply::Crc(CRC32.checksum(&data)))
        );
        // Programming only clears bits: the CRC tells what the flash holds.
        assert_eq!(
            run(
                &mut flash,
                Op::Program {
                    addr: 4000,
                    data: &[0xFF, 0x0F]
                },
                buffer
            ),
            Ok(Reply::Crc(CRC32.checksum(&[0x00, 0x01])))
        );
        assert_eq!(
            run(&mut flash, Op::Read { addr: 4002, len: 3 }, buffer),
            Ok(Reply::Data(&[2, 3, 4]))
        );
        // 2 bytes at offset 4000 of 3 sectors: the first's programmed above.
        assert_eq!(
            run(
                &mut flash,
                Op::ReadStrided {
                    addr: 4000,
                    len: 2,
                    stride: 4096,
                    count: 3,
                },
                buffer
            ),
            Ok(Reply::Data(&[0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFF]))
        );
        let blank = CRC32.checksum(&[0xFF; 8192]);
        assert_eq!(
            run(
                &mut flash,
                Op::Erase {
                    addr: 0,
                    sectors: 2
                },
                buffer
            ),
            Ok(Reply::Crc(blank))
        );
        assert_eq!(
            run(&mut flash, Op::Read { addr: 4000, len: 2 }, buffer),
            Ok(Reply::Data(&[0xFF, 0xFF]))
        );
    }

    #[test]
    fn requests_out_of_limits_fail() {
        let mut flash = RamFlash(vec![0xFF; 64 << 10]);
        let buffer = &mut [0; MAX_DATA];
        let cases = [
            (Op::Read { addr: 0, len: 4097 }, Fault::BadRequest),
            (
                Op::Read {
                    addr: 65535,
                    len: 2,
                },
                Fault::OutOfBounds,
            ),
            (
                Op::Erase {
                    addr: 0,
                    sectors: 17,
                },
                Fault::BadRequest,
            ),
            (
                Op::Erase {
                    addr: 0,
                    sectors: 0,
                },
                Fault::BadRequest,
            ),
            (
                Op::Erase {
                    addr: 256,
                    sectors: 1,
                },
                Fault::NotAligned,
            ),
            (
                Op::Erase {
                    addr: 61440,
                    sectors: 2,
                },
                Fault::OutOfBounds,
            ),
            (
                Op::Program {
                    addr: 65535,
                    data: &[0, 0],
                },
                Fault::OutOfBounds,
            ),
            // 17 pages: past MAX_DATA.
            (
                Op::ReadStrided {
                    addr: 0,
                    len: 256,
                    stride: 4096,
                    count: 17,
                },
                Fault::BadRequest,
            ),
            // The 16th sector from the second: past the end.
            (
                Op::ReadStrided {
                    addr: 4096,
                    len: 256,
                    stride: 4096,
                    count: 16,
                },
                Fault::OutOfBounds,
            ),
        ];
        for (op, fault) in cases {
            assert_eq!(run(&mut flash, op.clone(), buffer), Err(fault), "{op:?}");
        }
    }
}
