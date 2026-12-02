//! The SD card's files: `embedded-sdmmc`'s FAT volume manager over [`crate::emmc::SdCard`].
//!
//! The boot partition (the card's first, FAT) holds the GPU firmware, `config.txt` and `app.img`;
//! pass_man keeps its own files beside them.

use core::ops::ControlFlow;

use embedded_sdmmc::{
    Mode, RawDirectory, RawFile, RawVolume, TimeSource, Timestamp, VolumeIdx, VolumeManager,
};

use crate::emmc::{SdCard, SdError};
use crate::timer::SystemTimer;

/// At most two directories and two files open at once, on one volume.
pub type Files = VolumeManager<SdCard, NoClock, 2, 2, 1>;

/// File times for a board with no real-time clock: one fixed date.
#[derive(Debug, Clone, Copy)]
pub struct NoClock;

/// Why the card's files can't be used.
#[derive(Debug)]
pub enum StorageError {
    /// The card didn't come up.
    Card(SdError),
    /// The card's files can't be read or written.
    Files(embedded_sdmmc::Error<SdError>),
    /// A read or write would go past the end of the file.
    PastEnd,
}

/// A file in the card's top directory, open for reading and writing anywhere in it. Close it with
/// [`CardFile::close`]; dropping it leaves the card's handles in use.
#[derive(Debug)]
pub struct CardFile<'card> {
    card: &'card Card,
    directory: RawDirectory,
    file: RawFile,
    length: u32,
}

/// The card's files, and its boot partition open.
#[derive(Debug)]
pub struct Card {
    files: Files,
    boot: RawVolume,
}

impl Card {
    /// Brings the card up and opens its first partition.
    ///
    /// # Errors
    /// [`StorageError`] if the card or the partition can't be used.
    pub fn open(timer: SystemTimer) -> Result<Self, StorageError> {
        let files = Files::new_with_limits(SdCard::init(timer)?, NoClock, 1);
        let boot = files.open_raw_volume(VolumeIdx(0))?;
        Ok(Self { files, boot })
    }

    /// Logs the boot partition's label and how many files its top directory holds.
    ///
    /// # Errors
    /// [`StorageError`] if the directory can't be read.
    pub fn log_summary(&self) -> Result<(), StorageError> {
        let label = self.files.get_root_volume_label(self.boot)?;
        let root = self.files.open_root_dir(self.boot)?;
        let mut count: u32 = 0;
        let listed = self.files.iterate_dir(root, |_| {
            count = count.saturating_add(1);
            ControlFlow::Continue(())
        });
        self.files.close_dir(root)?;
        listed?;
        match label {
            Some(label) => log_line!("sd: card ready; volume {label}, {count} entries at the top"),
            None => log_line!("sd: card ready; unlabelled volume, {count} entries at the top"),
        }
        Ok(())
    }

    /// Opens the existing file `name` in the top directory.
    ///
    /// # Errors
    /// [`StorageError::Files`] with `embedded_sdmmc::Error::NotFound` if there is none.
    pub fn open_file(&self, name: &str) -> Result<CardFile<'_>, StorageError> {
        let directory = self.files.open_root_dir(self.boot)?;
        match self
            .files
            .open_file_in_dir(directory, name, Mode::ReadWriteAppend)
        {
            Ok(file) => Ok(CardFile {
                card: self,
                directory,
                file,
                length: self.files.file_length(file)?,
            }),
            Err(error) => {
                let _ = self.files.close_dir(directory);
                Err(error.into())
            }
        }
    }

    /// Copies the top directory's file `from` over `to`; `false` if there is no `from`. `tick` is
    /// called between blocks.
    ///
    /// # Errors
    /// [`StorageError`] if either file can't be read or written.
    pub fn copy_file(
        &self,
        from: &str,
        to: &str,
        mut tick: impl FnMut(),
    ) -> Result<bool, StorageError> {
        let source = match self.open_file(from) {
            Ok(source) => source,
            Err(StorageError::Files(embedded_sdmmc::Error::NotFound)) => return Ok(false),
            Err(other) => return Err(other),
        };
        let mut failure = None;
        let copied = self.replace_file(to, source.length(), |offset, block| {
            if let Err(error) = source.read_at(offset, block) {
                failure.get_or_insert(error);
            }
            tick();
        });
        let closed = source.close();
        copied?;
        closed?;
        failure.map_or(Ok(true), Err)
    }

    /// Makes `name` in the top directory a file of `length` bytes, which `supply` provides a block
    /// at a time: it gets each block's offset and a buffer to fill completely.
    ///
    /// # Errors
    /// [`StorageError`] if the file can't be created or written; it may then be partly written.
    pub fn replace_file(
        &self,
        name: &str,
        length: u32,
        supply: impl FnMut(u32, &mut [u8]),
    ) -> Result<(), StorageError> {
        let root = self.files.open_root_dir(self.boot)?;
        let file = self
            .files
            .open_file_in_dir(root, name, Mode::ReadWriteCreateOrTruncate);
        let written = file.map(|file| {
            let written = self.write_blocks(file, length, supply);
            let closed = self.files.close_file(file);
            written.and(closed)
        });
        let closed = self.files.close_dir(root);
        written??;
        closed?;
        Ok(())
    }

    fn write_blocks(
        &self,
        file: RawFile,
        length: u32,
        mut supply: impl FnMut(u32, &mut [u8]),
    ) -> Result<(), embedded_sdmmc::Error<SdError>> {
        let mut block = [0_u8; 512];
        let mut offset: u32 = 0;
        while offset < length {
            let size = length.saturating_sub(offset).min(512);
            let chunk = block
                .get_mut(..usize::try_from(size).unwrap_or(512))
                .unwrap_or_default();
            supply(offset, chunk);
            self.files.write(file, chunk)?;
            offset = offset.saturating_add(size);
        }
        Ok(())
    }
}

impl CardFile<'_> {
    /// The file's length in bytes.
    pub const fn length(&self) -> u32 {
        self.length
    }

    /// Reads `bytes.len()` bytes from `offset`.
    ///
    /// # Errors
    /// [`StorageError::PastEnd`] if that runs past the end; otherwise the card's error.
    pub fn read_at(&self, offset: u32, bytes: &mut [u8]) -> Result<(), StorageError> {
        self.seek(offset, bytes.len())?;
        let mut done = 0_usize;
        while let Some(rest) = bytes.get_mut(done..).filter(|rest| !rest.is_empty()) {
            let read = self.card.files.read(self.file, rest)?;
            if read == 0 {
                return Err(StorageError::PastEnd);
            }
            done = done.saturating_add(read);
        }
        Ok(())
    }

    /// Overwrites `bytes.len()` bytes from `offset`; the file never grows.
    ///
    /// # Errors
    /// [`StorageError::PastEnd`] if that runs past the end; otherwise the card's error.
    pub fn write_at(&self, offset: u32, bytes: &[u8]) -> Result<(), StorageError> {
        self.seek(offset, bytes.len())?;
        self.card.files.write(self.file, bytes)?;
        Ok(())
    }

    /// Grows the file to `length` bytes with `fill`, keeping what it holds (nothing if it is that
    /// long already). `tick` is called between blocks.
    ///
    /// # Errors
    /// The card's error; the file may then have grown part of the way.
    pub fn grow_to(
        &self,
        length: u32,
        fill: u8,
        mut tick: impl FnMut(),
    ) -> Result<(), StorageError> {
        const BLOCK: u32 = 512;
        let block = [fill; 512];
        self.card
            .files
            .file_seek_from_start(self.file, self.length)?;
        let mut end = self.length;
        while end < length {
            // Up to the next block boundary, so later writes go a whole block at a time.
            let to_boundary = BLOCK.saturating_sub(end.checked_rem(BLOCK).unwrap_or(0));
            let size = to_boundary.min(length.saturating_sub(end));
            let chunk = block
                .get(..usize::try_from(size).unwrap_or(512))
                .unwrap_or_default();
            self.card.files.write(self.file, chunk)?;
            end = end.saturating_add(size);
            tick();
        }
        Ok(())
    }

    /// Closes the file and its directory, saving the file's directory entry.
    ///
    /// # Errors
    /// The card's error; both are closed anyway.
    pub fn close(self) -> Result<(), StorageError> {
        let file = self.card.files.close_file(self.file);
        let directory = self.card.files.close_dir(self.directory);
        file?;
        directory?;
        Ok(())
    }

    fn seek(&self, offset: u32, length: usize) -> Result<(), StorageError> {
        let end = u32::try_from(length)
            .ok()
            .and_then(|length| offset.checked_add(length))
            .ok_or(StorageError::PastEnd)?;
        if end > self.length {
            return Err(StorageError::PastEnd);
        }
        self.card.files.file_seek_from_start(self.file, offset)?;
        Ok(())
    }
}

impl TimeSource for NoClock {
    fn get_timestamp(&self) -> Timestamp {
        Timestamp {
            year_since_1970: 56,
            zero_indexed_month: 0,
            zero_indexed_day: 0,
            hours: 0,
            minutes: 0,
            seconds: 0,
        }
    }
}

impl From<SdError> for StorageError {
    fn from(error: SdError) -> Self {
        Self::Card(error)
    }
}

impl From<embedded_sdmmc::Error<SdError>> for StorageError {
    fn from(error: embedded_sdmmc::Error<SdError>) -> Self {
        Self::Files(error)
    }
}
