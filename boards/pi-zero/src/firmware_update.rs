//! Installing a new build of the app from the console: the image arrives in
//! `pass_man_core::image_transfer`'s format (magic, length, CRC-32, image) into a buffer in `.bss`,
//! is checked to be an app image (the marker word `boot.rs` puts at offset 4), and replaces
//! `APP.IMG` on the SD card, the old one kept as `APP.BAK`. The GPU firmware starts the new one at
//! the next boot.
//!
//! Anyone with a USB cable could install firmware this way, and firmware can read the vault the
//! next time it is opened; so the console offers `update` only while the vault is open or there is
//! none yet. A signature check is still to come.

use core::cell::RefCell;

use critical_section::Mutex;
use pass_man_core::image_transfer::{ImageReceiver, ImageSink, Progress, SinkError, TransferError};
use pass_man_core::platform::Clock;

use crate::boot::IMAGE_MARKER;
use crate::storage::{Card, StorageError};
use crate::timer::SystemTimer;

/// The file the GPU firmware loads (`kernel=app.img` in config.txt; FAT names ignore case).
pub const APP_FILE: &str = "APP.IMG";
/// Where the image an update replaces is kept, to put back by hand if the new one fails.
pub const BACKUP_FILE: &str = "APP.BAK";
/// The largest image accepted.
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// How long the transfer may go quiet before it is given up.
const QUIET_MICROS: u64 = 10_000_000;

/// The image as it arrives.
static IMAGE: Mutex<RefCell<[u8; MAX_IMAGE_BYTES]>> =
    Mutex::new(RefCell::new([0; MAX_IMAGE_BYTES]));

/// An update under way.
#[derive(Debug)]
pub struct Update {
    receiver: ImageReceiver,
    timer: SystemTimer,
    last_byte_at: u64,
}

/// Where an update stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateState {
    /// Bytes are still to come.
    Receiving,
    /// A whole image of this many bytes arrived and its checksum matched.
    Received(u32),
    /// The transfer failed.
    Failed(TransferError),
    /// Nothing arrived for 10 s.
    TimedOut,
}

/// Why a received image was not installed.
#[derive(Debug)]
pub enum InstallError {
    /// It is not an app image (no marker word at offset 4).
    NotAnApp,
    /// The card refused the backup or the new image.
    Storage(StorageError),
    /// The image buffer was in use (cannot happen while interrupts stay off).
    Busy,
}

/// Writes arriving image bytes into [`IMAGE`].
struct BufferSink;

impl Update {
    /// Waits for an image.
    pub fn start(timer: SystemTimer) -> Self {
        Self {
            receiver: ImageReceiver::new(u32::try_from(MAX_IMAGE_BYTES).unwrap_or(u32::MAX)),
            timer,
            last_byte_at: timer.now_micros(),
        }
    }

    /// Takes one byte from the console.
    pub fn take(&mut self, byte: u8) {
        self.last_byte_at = self.timer.now_micros();
        self.receiver.push(&[byte], &mut BufferSink);
    }

    /// Where the update stands.
    pub fn state(&self) -> UpdateState {
        match self.receiver.progress() {
            Progress::Complete { length } => UpdateState::Received(length),
            Progress::Failed(error) => UpdateState::Failed(error),
            Progress::Idle | Progress::Receiving => {
                let quiet = self.timer.now_micros().saturating_sub(self.last_byte_at);
                if quiet > QUIET_MICROS {
                    UpdateState::TimedOut
                } else {
                    UpdateState::Receiving
                }
            }
        }
    }
}

/// Saves the `length`-byte image received as [`APP_FILE`], the old one first copied to
/// [`BACKUP_FILE`]. `tick` is called between blocks, to feed the watchdog.
///
/// # Errors
/// [`InstallError`]; if writing the new image fails part way, [`BACKUP_FILE`] holds the old one.
pub fn install(card: &Card, length: u32, mut tick: impl FnMut()) -> Result<(), InstallError> {
    critical_section::with(|section| {
        let image = IMAGE
            .borrow(section)
            .try_borrow()
            .map_err(|_| InstallError::Busy)?;
        let marker = image.get(4..8).and_then(|word| word.try_into().ok());
        if marker.map(u32::from_le_bytes) != Some(IMAGE_MARKER) {
            return Err(InstallError::NotAnApp);
        }
        card.copy_file(APP_FILE, BACKUP_FILE, &mut tick)
            .map_err(InstallError::Storage)?;
        card.replace_file(APP_FILE, length, |offset, block| {
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let source = start
                .checked_add(block.len())
                .and_then(|end| image.get(start..end));
            match source {
                Some(source) => block.copy_from_slice(source),
                None => block.fill(0),
            }
            tick();
        })
        .map_err(InstallError::Storage)
    })
}

impl ImageSink for BufferSink {
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), SinkError> {
        critical_section::with(|section| {
            let mut image = IMAGE
                .borrow(section)
                .try_borrow_mut()
                .map_err(|_| SinkError)?;
            let start = usize::try_from(offset).map_err(|_| SinkError)?;
            let end = start.checked_add(bytes.len()).ok_or(SinkError)?;
            image
                .get_mut(start..end)
                .ok_or(SinkError)?
                .copy_from_slice(bytes);
            Ok(())
        })
    }
}
