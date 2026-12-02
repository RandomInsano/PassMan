//! Receiving a firmware image over a byte stream, as the app's `update` does over its console.
//!
//! The sender writes a 12-byte header, then the image:
//!
//! | Bytes | Meaning |
//! | --- | --- |
//! | 0-3 | `PMLD` |
//! | 4-7 | image length in bytes, little-endian |
//! | 8-11 | CRC-32 ([`crate::crc32`]) of the image, little-endian |
//!
//! [`ImageReceiver`] checks the header, passes the image to an [`ImageSink`] as it arrives, and
//! checks the length and checksum at the end. Everything from the sender is untrusted: the length
//! is refused before any byte is written if it is zero or larger than the receiver's limit.

use crate::crc32::Crc32;

/// The four bytes that start every transfer.
pub const MAGIC: [u8; 4] = *b"PMLD";
/// Header length in bytes.
pub const HEADER_BYTES: usize = 12;

/// Where received image bytes go.
pub trait ImageSink {
    /// Stores `bytes` at `offset` from the start of the image. The receiver never passes an offset
    /// and length that end past the limit it was built with.
    ///
    /// # Errors
    /// [`SinkError`] if the bytes can't be stored; the transfer then fails.
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), SinkError>;
}

/// The sink could not store the bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkError;

/// Why a transfer failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferError {
    /// The header did not start with [`MAGIC`].
    BadMagic,
    /// The header announced an empty image.
    Empty,
    /// The header announced more bytes than the receiver accepts.
    TooLarge {
        /// The announced length.
        length: u32,
        /// The receiver's limit.
        limit: u32,
    },
    /// The image arrived whole but its checksum differs from the header's.
    ChecksumMismatch {
        /// From the header.
        expected: u32,
        /// Of the bytes received.
        actual: u32,
    },
    /// The sink refused bytes.
    SinkFailed,
}

/// Where a transfer stands after the latest bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Nothing has arrived yet.
    Idle,
    /// Part of the header or image has arrived.
    Receiving,
    /// The whole image arrived and its checksum matched.
    Complete {
        /// Image length in bytes.
        length: u32,
    },
    /// The transfer failed; later bytes are ignored until [`ImageReceiver::restart`].
    Failed(TransferError),
}

/// Receives one image of at most `limit` bytes.
#[derive(Debug)]
pub struct ImageReceiver {
    limit: u32,
    state: State,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Header {
        bytes: [u8; HEADER_BYTES],
        received: usize,
    },
    Image {
        length: u32,
        expected: u32,
        received: u32,
        crc: Crc32,
    },
    Finished(Progress),
}

impl ImageReceiver {
    /// A receiver that refuses images longer than `limit` bytes.
    pub const fn new(limit: u32) -> Self {
        Self {
            limit,
            state: State::Header {
                bytes: [0; HEADER_BYTES],
                received: 0,
            },
        }
    }

    /// Forgets the current transfer and waits for a new header.
    pub fn restart(&mut self) {
        *self = Self::new(self.limit);
    }

    /// Where the transfer stands.
    pub fn progress(&self) -> Progress {
        match self.state {
            State::Header { received: 0, .. } => Progress::Idle,
            State::Header { .. } | State::Image { .. } => Progress::Receiving,
            State::Finished(progress) => progress,
        }
    }

    /// Takes the next bytes from the sender, storing image bytes in `sink`. Bytes after the end of
    /// the image are ignored.
    pub fn push(&mut self, mut bytes: &[u8], sink: &mut impl ImageSink) -> Progress {
        while !bytes.is_empty() {
            bytes = match self.state {
                State::Header { .. } => self.take_header(bytes),
                State::Image { .. } => self.take_image(bytes, sink),
                State::Finished(_) => &[],
            };
        }
        self.progress()
    }

    fn take_header<'bytes>(&mut self, bytes: &'bytes [u8]) -> &'bytes [u8] {
        let State::Header {
            bytes: mut header,
            received,
        } = self.state
        else {
            return &[];
        };
        let wanted = HEADER_BYTES.saturating_sub(received);
        let (taken, rest) = bytes.split_at(bytes.len().min(wanted));
        if let Some(destination) = header.get_mut(received..received.saturating_add(taken.len())) {
            destination.copy_from_slice(taken);
        }
        let received = received.saturating_add(taken.len());
        self.state = match received {
            HEADER_BYTES => self.parse_header(header),
            _ => State::Header {
                bytes: header,
                received,
            },
        };
        rest
    }

    fn parse_header(&self, header: [u8; HEADER_BYTES]) -> State {
        let [m0, m1, m2, m3, l0, l1, l2, l3, c0, c1, c2, c3] = header;
        let length = u32::from_le_bytes([l0, l1, l2, l3]);
        let expected = u32::from_le_bytes([c0, c1, c2, c3]);
        let failure = match ([m0, m1, m2, m3] == MAGIC, length) {
            (false, _) => Some(TransferError::BadMagic),
            (true, 0) => Some(TransferError::Empty),
            (true, length) if length > self.limit => Some(TransferError::TooLarge {
                length,
                limit: self.limit,
            }),
            (true, _) => None,
        };
        match failure {
            Some(error) => State::Finished(Progress::Failed(error)),
            None => State::Image {
                length,
                expected,
                received: 0,
                crc: Crc32::new(),
            },
        }
    }

    fn take_image<'bytes>(
        &mut self,
        bytes: &'bytes [u8],
        sink: &mut impl ImageSink,
    ) -> &'bytes [u8] {
        let State::Image {
            length,
            expected,
            received,
            mut crc,
        } = self.state
        else {
            return &[];
        };
        let remaining = usize::try_from(length.saturating_sub(received)).unwrap_or(usize::MAX);
        let (taken, rest) = bytes.split_at(bytes.len().min(remaining));
        if sink.write(received, taken).is_err() {
            self.state = State::Finished(Progress::Failed(TransferError::SinkFailed));
            return &[];
        }
        crc.update(taken);
        let received = received.saturating_add(u32::try_from(taken.len()).unwrap_or(u32::MAX));
        self.state = match received >= length {
            true => Self::verify(length, expected, crc.finish()),
            false => State::Image {
                length,
                expected,
                received,
                crc,
            },
        };
        rest
    }

    fn verify(length: u32, expected: u32, actual: u32) -> State {
        match expected == actual {
            true => State::Finished(Progress::Complete { length }),
            false => State::Finished(Progress::Failed(TransferError::ChecksumMismatch {
                expected,
                actual,
            })),
        }
    }
}

/// The header for an image of `length` bytes with checksum `crc` (what a sender writes first).
pub fn header(length: u32, crc: u32) -> [u8; HEADER_BYTES] {
    let [l0, l1, l2, l3] = length.to_le_bytes();
    let [c0, c1, c2, c3] = crc.to_le_bytes();
    let [m0, m1, m2, m3] = MAGIC;
    [m0, m1, m2, m3, l0, l1, l2, l3, c0, c1, c2, c3]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crc32::checksum;

    struct Memory([u8; 32]);

    impl ImageSink for Memory {
        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), SinkError> {
            let start = usize::try_from(offset).map_err(|_| SinkError)?;
            let destination = self
                .0
                .get_mut(start..start + bytes.len())
                .ok_or(SinkError)?;
            destination.copy_from_slice(bytes);
            Ok(())
        }
    }

    fn transfer(image: &[u8]) -> [u8; 44] {
        let mut stream = [0; 44];
        let header = header(image.len().try_into().unwrap(), checksum(image));
        stream[..12].copy_from_slice(&header);
        stream[12..12 + image.len()].copy_from_slice(image);
        stream
    }

    #[test]
    fn an_image_sent_in_small_pieces_arrives_whole() {
        let image = b"hello, loader";
        let stream = transfer(image);
        let mut receiver = ImageReceiver::new(32);
        let mut memory = Memory([0; 32]);
        assert_eq!(receiver.progress(), Progress::Idle);
        for piece in stream[..12 + image.len()].chunks(5) {
            receiver.push(piece, &mut memory);
        }
        assert_eq!(receiver.progress(), Progress::Complete { length: 13 });
        assert_eq!(&memory.0[..13], image);
    }

    #[test]
    fn a_corrupted_image_fails_its_checksum() {
        let mut stream = transfer(b"hello");
        stream[14] ^= 0xFF;
        let mut receiver = ImageReceiver::new(32);
        let progress = receiver.push(&stream[..17], &mut Memory([0; 32]));
        assert!(matches!(
            progress,
            Progress::Failed(TransferError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn an_oversized_length_is_refused_before_any_write() {
        let mut receiver = ImageReceiver::new(32);
        let progress = receiver.push(&header(33, 0), &mut Memory([0; 32]));
        assert_eq!(
            progress,
            Progress::Failed(TransferError::TooLarge {
                length: 33,
                limit: 32
            })
        );
    }

    #[test]
    fn a_wrong_magic_or_empty_image_is_refused_and_restart_recovers() {
        let mut receiver = ImageReceiver::new(32);
        let mut memory = Memory([0; 32]);
        assert_eq!(
            receiver.push(b"NOPE00000000", &mut memory),
            Progress::Failed(TransferError::BadMagic)
        );
        receiver.restart();
        assert_eq!(
            receiver.push(&header(0, 0), &mut memory),
            Progress::Failed(TransferError::Empty)
        );
    }
}
