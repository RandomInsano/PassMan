//! The vault on the SD card: `sequential-storage`'s key-value map, wear-spreading and power-fail
//! safe, kept in `VAULT.BIN` in the boot partition's top directory.
//!
//! The file is made once at its full size and never grows; [`FileFlash`] presents it as NOR flash
//! (erased bytes read 0xFF, erasing is in 64 KiB pages), so the same map would run on an ESP32's raw
//! flash. Values are the bytes `pass_man_core::vault` makes: the header, the PIN failure count and
//! one sealed item per entry. `sequential-storage` is async; [`embassy_futures::block_on`] runs it
//! here, where nothing else waits. Each call opens the file, does one map operation, and closes it,
//! so its directory entry is always current.

use embassy_futures::block_on;
use embedded_storage_async::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};

use crate::storage::{Card, CardFile, StorageError};

/// The vault's file.
pub const FILE_NAME: &str = "VAULT.BIN";
/// The file's size: room for the largest entry store several times over, as the map rewrites
/// items elsewhere and reclaims old pages as it goes.
pub const FILE_BYTES: u32 = 4 * 1024 * 1024;
/// The erase unit: a page must hold the largest sealed entry (about 33 KiB).
const PAGE_BYTES: usize = 64 * 1024;
/// What erased flash reads as.
const ERASED: u8 = 0xFF;
/// Bytes written at a time while making the file or erasing a page.
const FILL_CHUNK_BYTES: usize = 512;

type Map<'file, 'card> =
    MapStorage<u32, FileFlash<'file, 'card>, Cache<Uncached, Uncached, Uncached, u32>>;

/// The vault file seen as NOR flash.
#[derive(Debug)]
pub struct FileFlash<'file, 'card> {
    file: &'file CardFile<'card>,
}

/// Why the file failed as flash.
#[derive(Debug)]
pub struct FlashError(pub StorageError);

/// Why a vault operation on the card failed.
#[derive(Debug)]
pub enum StoreError {
    /// The card or its files.
    Storage(StorageError),
    /// The map (its file damaged, full, or a value too big).
    Map(sequential_storage::Error<FlashError>),
}

/// Makes the vault file, all erased, unless it is there; a file cut short (by a write that
/// stopped part way) is filled out with erased bytes to its full size, keeping what it holds:
/// the map can't be read past the end of a short file. `tick` is called between blocks, to feed
/// the watchdog while up to 4 MiB are written.
///
/// # Errors
/// [`StorageError`] if the card can't be read or written.
pub fn ensure_file(card: &Card, tick: impl FnMut()) -> Result<(), StorageError> {
    let file = match card.open_file(FILE_NAME) {
        Ok(file) => file,
        Err(StorageError::Files(embedded_sdmmc::Error::NotFound)) => {
            return create_file(card, tick);
        }
        Err(other) => return Err(other),
    };
    let length = file.length();
    let grown = if length < FILE_BYTES {
        log_line!("vault: {FILE_NAME} is {length} bytes, not {FILE_BYTES}; filling it out");
        file.grow_to(FILE_BYTES, ERASED, tick)
    } else {
        Ok(())
    };
    let closed = file.close();
    grown?;
    closed
}

/// Erases the vault file: overwrites all of it in place, so a wipe that stops part way never
/// leaves the file short (the card may keep old blocks under its own wear levelling). Makes the
/// file if it is missing. `tick` is called between blocks.
///
/// # Errors
/// [`StorageError`] if the card can't be written; the file may then be partly overwritten.
pub fn erase_file(card: &Card, mut tick: impl FnMut()) -> Result<(), StorageError> {
    let file = match card.open_file(FILE_NAME) {
        Ok(file) => file,
        Err(StorageError::Files(embedded_sdmmc::Error::NotFound)) => {
            return create_file(card, tick);
        }
        Err(other) => return Err(other),
    };
    let erased = [ERASED; FILL_CHUNK_BYTES];
    let mut written = Ok(());
    let length = file.length().min(FILE_BYTES);
    for offset in (0..length).step_by(FILL_CHUNK_BYTES) {
        let size = usize::try_from(length.saturating_sub(offset)).unwrap_or(FILL_CHUNK_BYTES);
        written = file.write_at(offset, erased.get(..size).unwrap_or(&erased));
        tick();
        if written.is_err() {
            break;
        }
    }
    let grown = written.and_then(|()| file.grow_to(FILE_BYTES, ERASED, &mut tick));
    let closed = file.close();
    grown?;
    closed
}

/// Makes the vault file at its full size, all erased.
fn create_file(card: &Card, mut tick: impl FnMut()) -> Result<(), StorageError> {
    card.replace_file(FILE_NAME, FILE_BYTES, |_, block| {
        block.fill(ERASED);
        tick();
    })
}

/// The value stored under `key`, which the map leaves somewhere in `buffer`; `None` if there is
/// none.
///
/// # Errors
/// [`StoreError`] if the card or map fails, or `buffer` can't hold the value.
pub fn fetch<'buffer>(
    card: &Card,
    key: u32,
    buffer: &'buffer mut [u8],
) -> Result<Option<&'buffer [u8]>, StoreError> {
    let file = card.open_file(FILE_NAME)?;
    let found = with_map(&file, |map| {
        let value = block_on(map.fetch_item::<&[u8]>(buffer, &key))?;
        Ok(value.map(|value| (value.as_ptr().addr(), value.len())))
    });
    file.close()?;
    let Some((address, length)) = found.map_err(StoreError::Map)? else {
        return Ok(None);
    };
    let start = address.checked_sub(buffer.as_ptr().addr());
    let range = start.and_then(|start| Some(start..start.checked_add(length)?));
    Ok(range.and_then(|range| buffer.get(range)))
}

/// Stores `value` under `key`, in place of any value there was.
///
/// # Errors
/// [`StoreError`] if the card or map fails, or the map is full.
pub fn store(card: &Card, key: u32, value: &[u8], buffer: &mut [u8]) -> Result<(), StoreError> {
    let file = card.open_file(FILE_NAME)?;
    let stored = with_map(&file, |map| block_on(map.store_item(buffer, &key, &value)));
    file.close()?;
    stored.map_err(StoreError::Map)
}

/// Forgets the value under `key`.
///
/// # Errors
/// [`StoreError`] if the card or map fails.
pub fn remove(card: &Card, key: u32, buffer: &mut [u8]) -> Result<(), StoreError> {
    let file = card.open_file(FILE_NAME)?;
    let removed = with_map(&file, |map| block_on(map.remove_item(buffer, &key)));
    file.close()?;
    removed.map_err(StoreError::Map)
}

/// Calls `each` with every key and its current value. A key stored more than once comes more than
/// once, its current value last.
///
/// # Errors
/// [`StoreError`] if the card or map fails.
pub fn for_each(
    card: &Card,
    buffer: &mut [u8],
    mut each: impl FnMut(u32, &[u8]),
) -> Result<(), StoreError> {
    let file = card.open_file(FILE_NAME)?;
    let walked = with_map(&file, |map| {
        block_on(async {
            let mut items = map.fetch_all_items(buffer).await?;
            while let Some((key, value)) = items.next::<&[u8]>(buffer).await? {
                each(key, value);
            }
            Ok(())
        })
    });
    file.close()?;
    walked.map_err(StoreError::Map)
}

/// Runs `operation` on the map in `file`.
fn with_map<Output>(
    file: &CardFile<'_>,
    operation: impl FnOnce(&mut Map<'_, '_>) -> Result<Output, sequential_storage::Error<FlashError>>,
) -> Result<Output, sequential_storage::Error<FlashError>> {
    let config =
        MapConfig::try_new(0..FILE_BYTES).map_err(|_| sequential_storage::Error::Corrupted {})?;
    let mut map = MapStorage::new(FileFlash { file }, config, Cache::new_uncached());
    operation(&mut map)
}

impl NorFlashError for FlashError {
    fn kind(&self) -> NorFlashErrorKind {
        match self.0 {
            StorageError::PastEnd => NorFlashErrorKind::OutOfBounds,
            StorageError::Card(_) | StorageError::Files(_) => NorFlashErrorKind::Other,
        }
    }
}

impl ErrorType for FileFlash<'_, '_> {
    type Error = FlashError;
}

impl ReadNorFlash for FileFlash<'_, '_> {
    const READ_SIZE: usize = 1;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), FlashError> {
        self.file.read_at(offset, bytes).map_err(FlashError)
    }

    fn capacity(&self) -> usize {
        usize::try_from(self.file.length()).unwrap_or(0)
    }
}

impl NorFlash for FileFlash<'_, '_> {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = PAGE_BYTES;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), FlashError> {
        let erased = [0xFF_u8; FILL_CHUNK_BYTES];
        let chunk = u32::try_from(FILL_CHUNK_BYTES).unwrap_or(1);
        let mut offset = from;
        while offset < to {
            let size = to.saturating_sub(offset).min(chunk);
            let bytes = erased
                .get(..usize::try_from(size).unwrap_or(0))
                .unwrap_or_default();
            self.file.write_at(offset, bytes).map_err(FlashError)?;
            offset = offset.saturating_add(size);
        }
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), FlashError> {
        self.file.write_at(offset, bytes).map_err(FlashError)
    }
}

/// A file's bytes can be rewritten at will, so writing the same word again (which the map only
/// does to clear bits) behaves as NOR flash would.
impl MultiwriteNorFlash for FileFlash<'_, '_> {}

impl From<StorageError> for StoreError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}
