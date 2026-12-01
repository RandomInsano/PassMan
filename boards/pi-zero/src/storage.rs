//! The SD card's files: `embedded-sdmmc`'s FAT volume manager over [`crate::emmc::SdCard`].
//!
//! The boot partition (the card's first, FAT) holds the GPU firmware, the loader and `app.img`;
//! pass_man keeps its own files beside them.

use core::ops::ControlFlow;

use embedded_sdmmc::{Mode, RawFile, RawVolume, TimeSource, Timestamp, VolumeIdx, VolumeManager};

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
