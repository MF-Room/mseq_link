//! Messages on the serial link: each one serialized with postcard, followed by its CRC-32 (little
//! endian), COBS-encoded, then a [`DELIMITER`]. COBS leaves no zero byte in the encoded frame, so a
//! receiver finds each frame between two delimiters.
//!
//! The PC also sends a delimiter before each request: whatever the server received before it, such
//! as the bootloader's sync byte or a frame cut short, then ends as a frame of its own, which fails
//! to decode, instead of spoiling the request.

use cobs::max_encoding_length;
use serde::{Deserialize, Serialize};

use crate::{CRC32, MAX_DATA};

/// Ends each frame.
pub const DELIMITER: u8 = 0;
/// The longest message, serialized: [`MAX_DATA`] bytes and their header.
pub const MAX_MESSAGE: usize = MAX_DATA + 32;
/// The longest frame: a message and its CRC, COBS-encoded, and the delimiter.
pub const MAX_FRAME: usize = max_encoding_length(MAX_MESSAGE + 4) + 1;

/// Why a message could not be encoded, or a frame decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// The message doesn't fit the buffers.
    TooLong,
    /// Not COBS.
    Cobs,
    /// The CRC doesn't match: the frame was damaged.
    Crc,
    /// Not a message of the expected type.
    Message,
}

/// Encodes `message` into `frame`, delimiter included, and returns the frame's length. `scratch`
/// holds the serialized message meanwhile: [`MAX_MESSAGE`] + 4 bytes are enough for any message.
pub fn encode<T: Serialize>(
    message: &T,
    scratch: &mut [u8],
    frame: &mut [u8],
) -> Result<usize, FrameError> {
    let len = postcard::to_slice(message, scratch)
        .map_err(|_| FrameError::TooLong)?
        .len();
    let crc = CRC32.checksum(&scratch[..len]);
    scratch
        .get_mut(len..len + 4)
        .ok_or(FrameError::TooLong)?
        .copy_from_slice(&crc.to_le_bytes());
    let encoded = cobs::try_encode(&scratch[..len + 4], frame).map_err(|_| FrameError::TooLong)?;
    *frame.get_mut(encoded).ok_or(FrameError::TooLong)? = DELIMITER;
    Ok(encoded + 1)
}

/// Decodes a frame received without its delimiter, in place: the message borrows its bytes from
/// `frame`.
pub fn decode<'a, T: Deserialize<'a>>(frame: &'a mut [u8]) -> Result<T, FrameError> {
    let len = cobs::decode_in_place(frame).map_err(|_| FrameError::Cobs)?;
    let frame: &'a [u8] = frame;
    let (message, crc) = frame[..len]
        .split_at_checked(len.checked_sub(4).ok_or(FrameError::Cobs)?)
        .ok_or(FrameError::Cobs)?;
    if crc != CRC32.checksum(message).to_le_bytes() {
        return Err(FrameError::Crc);
    }
    postcard::from_bytes(message).map_err(|_| FrameError::Message)
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::{Fault, Info, Nor, Op, Reply, Request, Response};

    fn frame<T: Serialize>(message: &T) -> Vec<u8> {
        let mut scratch = [0; MAX_MESSAGE + 4];
        let mut frame = [0; MAX_FRAME];
        let len = encode(message, &mut scratch, &mut frame).unwrap();
        frame[..len].to_vec()
    }

    /// The frame without its delimiter, which has none before it.
    fn body(frame: &[u8]) -> Vec<u8> {
        assert_eq!(frame.last(), Some(&DELIMITER));
        let body = &frame[..frame.len() - 1];
        assert!(!body.contains(&DELIMITER));
        body.to_vec()
    }

    #[test]
    fn requests_round_trip() {
        let data = [0u8; MAX_DATA];
        for op in [
            Op::Hello { baud: 2_000_000 },
            Op::Read {
                addr: 0x1F_F000,
                len: 4096,
            },
            Op::Program {
                addr: 0x100,
                data: &data,
            },
            Op::ReadStrided {
                addr: 0,
                len: 256,
                stride: 4096,
                count: 16,
            },
            Op::Erase {
                addr: 0x1000,
                sectors: 16,
            },
            Op::Restart,
            Op::EraseChip { sector: 15 },
            Op::ProgramChip {
                addr: 0x17_F000,
                data: &data,
            },
        ] {
            let request = Request { seq: 65535, op };
            let mut body = body(&frame(&request));
            assert_eq!(decode::<Request>(&mut body), Ok(request));
        }
    }

    #[test]
    fn responses_round_trip() {
        let data: Vec<u8> = (0..MAX_DATA).map(|i| i as u8).collect();
        let info = Info {
            version: 1,
            nor: Some(Nor {
                jedec_id: [0xEF, 0x40, 0x15],
                capacity: 2 << 20,
                sector_size: 4096,
                page_size: 256,
            }),
        };
        for result in [
            Ok(Reply::Hello(info)),
            Ok(Reply::Hello(Info {
                version: 1,
                nor: None,
            })),
            Ok(Reply::Data(&data)),
            Ok(Reply::Crc(0xDEAD_BEEF)),
            Ok(Reply::Done),
            Err(Fault::OutOfBounds),
        ] {
            let response = Response { seq: 7, result };
            let mut body = body(&frame(&response));
            assert_eq!(decode::<Response>(&mut body), Ok(response));
        }
    }

    #[test]
    fn a_damaged_frame_fails_its_crc() {
        let request = Request {
            seq: 1,
            op: Op::Read { addr: 4, len: 8 },
        };
        let body = body(&frame(&request));
        for i in 0..body.len() {
            for bit in 0..8 {
                let mut damaged = body.clone();
                damaged[i] ^= 1 << bit;
                assert!(
                    decode::<Request>(&mut damaged).is_err(),
                    "byte {i} bit {bit}"
                );
            }
        }
    }

    #[test]
    fn frames_are_found_after_garbage() {
        let request = Request {
            seq: 3,
            op: Op::Hello { baud: 115_200 },
        };
        let mut stream = vec![0x7F, 0x13, 0xFF, 0x42, DELIMITER];
        stream.extend(frame(&request));
        let mut frames = stream.split_mut(|&byte| byte == DELIMITER);
        assert!(decode::<Request>(frames.next().unwrap()).is_err());
        assert_eq!(decode::<Request>(frames.next().unwrap()), Ok(request));
    }

    #[test]
    fn the_longest_messages_fit() {
        let data = [0xFFu8; MAX_DATA];
        let program = Request {
            seq: u16::MAX,
            op: Op::Program {
                addr: u32::MAX,
                data: &data,
            },
        };
        let response = Response {
            seq: u16::MAX,
            result: Ok(Reply::Data(&data)),
        };
        let program_chip = Request {
            seq: u16::MAX,
            op: Op::ProgramChip {
                addr: u32::MAX,
                data: &data,
            },
        };
        assert!(frame(&program).len() <= MAX_FRAME);
        assert!(frame(&program_chip).len() <= MAX_FRAME);
        assert!(frame(&response).len() <= MAX_FRAME);
    }

    use std::vec;
}
