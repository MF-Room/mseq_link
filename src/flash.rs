//! The board's NOR flash, as a `NorFlash` on the PC: each operation is a request to the board's
//! server. objshelf's NOR backend runs on it as it runs on the board.

use std::sync::{Arc, Mutex, PoisonError};

use embedded_storage::nor_flash::{
    ErrorType, NorFlash, ReadNorFlash, check_erase, check_read, check_write,
};
use mseq_objshelf_link_protocol::{CRC32, Info, MAX_DATA, MAX_ERASE_SECTORS, Op};

use crate::error::LinkError;
use crate::link::{Answer, Link};

/// The flash, through the link it shares with its [`Board`](crate::Board).
///
/// It keeps a copy of the pages it read, so that objshelf's reads, a page at a time, don't each
/// cost a round trip: nothing else writes the flash while the server runs. A read fetches the
/// pages it lacks, and in the same request what objshelf reads next:
///
/// - for a sector's first page alone, its header, which a mount reads for every sector: the
///   headers of the following sectors that the copy lacks too, up to 16 in all;
/// - past a sector's first page: the rest of the sector.
///
/// Programs and erases go to the board, and the copy takes what the board's CRC of the range
/// confirms: when it doesn't, the copy forgets those pages, so that objshelf's read-back gets the
/// flash's bytes and its checks see the failure.
pub struct RemoteFlash {
    link: Arc<Mutex<Link>>,
    sector_size: usize,
    page_size: usize,
    /// The flash's bytes, as far as `known` tells.
    copy: Vec<u8>,
    /// Per page, whether `copy` holds it.
    known: Vec<bool>,
}

impl RemoteFlash {
    pub(crate) fn new(link: Arc<Mutex<Link>>, info: &Info) -> Self {
        let capacity = info.capacity as usize;
        let page_size = info.page_size as usize;
        Self {
            link,
            sector_size: info.sector_size as usize,
            page_size,
            copy: vec![0xFF; capacity],
            known: vec![false; capacity / page_size],
        }
    }

    fn request(&self, op: &Op) -> Result<Answer, LinkError> {
        self.link
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .request(op)
    }

    /// Fetches the pages of `pages` that the copy lacks, with what objshelf reads next (see
    /// [`RemoteFlash`]).
    fn fetch(&mut self, pages: std::ops::Range<usize>) -> Result<(), LinkError> {
        let per_sector = self.sector_size / self.page_size;
        let mut page = pages.start;
        while page < pages.end {
            if self.known[page] {
                page += 1;
                continue;
            }
            let mut end = page + 1;
            while end < pages.end && !self.known[end] {
                end += 1;
            }
            if page.is_multiple_of(per_sector) && end == page + 1 {
                self.read_headers(page / per_sector)?;
            } else {
                if !page.is_multiple_of(per_sector) {
                    end = end.max(page.next_multiple_of(per_sector));
                }
                self.read_pages(page..end)?;
            }
            page = end;
        }
        Ok(())
    }

    /// Fetches the first page of `sector`, and of the sectors after it whose first page the copy
    /// lacks too, as many as a request carries: in one round trip.
    fn read_headers(&mut self, sector: usize) -> Result<(), LinkError> {
        let per_sector = self.sector_size / self.page_size;
        let sectors = (sector..self.known.len() / per_sector)
            .take(MAX_DATA / self.page_size)
            .take_while(|&sector| !self.known[sector * per_sector])
            .count();
        let data = match self.request(&Op::ReadStrided {
            addr: (sector * self.sector_size) as u32,
            len: self.page_size as u16,
            stride: self.sector_size as u32,
            count: sectors as u16,
        })? {
            Answer::Data(data) if data.len() == sectors * self.page_size => data,
            _ => return Err(LinkError::UnexpectedReply),
        };
        for (header, sector) in data.chunks_exact(self.page_size).zip(sector..) {
            let start = sector * self.sector_size;
            self.copy[start..start + self.page_size].copy_from_slice(header);
            self.known[sector * per_sector] = true;
        }
        Ok(())
    }

    fn read_pages(&mut self, pages: std::ops::Range<usize>) -> Result<(), LinkError> {
        let bytes = pages.start * self.page_size..pages.end * self.page_size;
        for start in bytes.clone().step_by(MAX_DATA) {
            let len = MAX_DATA.min(bytes.end - start);
            let data = match self.request(&Op::Read {
                addr: start as u32,
                len: len as u16,
            })? {
                Answer::Data(data) if data.len() == len => data,
                _ => return Err(LinkError::UnexpectedReply),
            };
            self.copy[start..start + len].copy_from_slice(&data);
        }
        self.known[pages].fill(true);
        Ok(())
    }

    /// Programs `data` at `offset`, within a page.
    fn program_page(&mut self, offset: usize, data: &[u8]) -> Result<(), LinkError> {
        let page = offset / self.page_size;
        let range = offset..offset + data.len();
        // NOR programming only clears bits.
        let expected: Option<Vec<u8>> = self.known[page].then(|| {
            self.copy[range.clone()]
                .iter()
                .zip(data)
                .map(|(old, new)| old & new)
                .collect()
        });
        // Unknown until the board's CRC confirms it.
        self.known[page] = false;
        let crc = match self.request(&Op::Program {
            addr: offset as u32,
            data,
        })? {
            Answer::Crc(crc) => crc,
            _ => return Err(LinkError::UnexpectedReply),
        };
        if let Some(expected) = expected
            && crc == CRC32.checksum(&expected)
        {
            self.copy[range].copy_from_slice(&expected);
            self.known[page] = true;
        }
        Ok(())
    }
}

impl ErrorType for RemoteFlash {
    type Error = LinkError;
}

impl ReadNorFlash for RemoteFlash {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        check_read(self, offset, bytes.len()).map_err(kind_error)?;
        if bytes.is_empty() {
            return Ok(());
        }
        let start = offset as usize;
        let end = start + bytes.len();
        self.fetch(start / self.page_size..end.div_ceil(self.page_size))?;
        bytes.copy_from_slice(&self.copy[start..end]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.copy.len()
    }
}

impl NorFlash for RemoteFlash {
    const WRITE_SIZE: usize = 1;
    /// The W25Q16JV's sector: objshelf needs it as a constant. [`Board::mount`](crate::Board::mount)
    /// checks that the board's flash has it.
    const ERASE_SIZE: usize = 4096;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        check_erase(self, from, to).map_err(kind_error)?;
        let chunk = MAX_ERASE_SECTORS as usize * self.sector_size;
        for start in (from as usize..to as usize).step_by(chunk) {
            let end = (start + chunk).min(to as usize);
            let pages = start / self.page_size..end / self.page_size;
            self.known[pages.clone()].fill(false);
            let crc = match self.request(&Op::Erase {
                addr: start as u32,
                sectors: ((end - start) / self.sector_size) as u16,
            })? {
                Answer::Crc(crc) => crc,
                _ => return Err(LinkError::UnexpectedReply),
            };
            let mut blank = CRC32.digest();
            blank.update(&vec![0xFF; end - start]);
            if crc == blank.finalize() {
                self.copy[start..end].fill(0xFF);
                self.known[pages].fill(true);
            }
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        check_write(self, offset, bytes.len()).map_err(kind_error)?;
        let mut offset = offset as usize;
        let mut rest = bytes;
        while !rest.is_empty() {
            let len = rest.len().min(self.page_size - offset % self.page_size);
            let (data, after) = rest.split_at(len);
            self.program_page(offset, data)?;
            offset += len;
            rest = after;
        }
        Ok(())
    }
}

/// The `check_*` helpers' errors: out of bounds, or not aligned.
fn kind_error(kind: embedded_storage::nor_flash::NorFlashErrorKind) -> LinkError {
    use embedded_storage::nor_flash::NorFlashErrorKind;
    use mseq_objshelf_link_protocol::Fault;
    LinkError::Fault(match kind {
        NorFlashErrorKind::NotAligned => Fault::NotAligned,
        _ => Fault::OutOfBounds,
    })
}
