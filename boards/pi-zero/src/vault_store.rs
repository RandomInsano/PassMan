//! The vault on the SD card: `sequential-storage`'s key-value map, wear-spreading and power-fail
//! safe, kept in one of two files in the boot partition's top directory, `VAULT.BIN` and
//! `VAULT2.BIN`.
//!
//! Each file is made once at its full size and never grows; [`FileFlash`] presents it as NOR flash
//! (erased bytes read 0xFF, erasing is in 64 KiB pages), so the same map would run on an ESP32's raw
//! flash. Values are the bytes `pass_man_core::vault` makes: the header, the failure counts and
//! one sealed item per entry. `sequential-storage` is async; [`embassy_futures::block_on`] runs it
//! here, where nothing else waits. Each call opens the file, does its map operations, and closes
//! it, so its directory entry is always current.
//!
//! The map only marks a replaced or removed value as stale: its bytes stay until the page is
//! reused. To get rid of them (an old header still sealing the key under a secret given up, a
//! deleted entry), the vault is written afresh into the other file ([`write_all`]), and the old
//! one's used pages are erased ([`purge`]). The session decides which file holds the vault.
//!
//! Pages are erased from their end back to their start, so a page whose first word reads erased
//! is erased throughout: that word is where the map marks a page in use, before writing items in
//! it. [`purge`] needs to read only that word to find the pages to erase.

use embassy_futures::block_on;
use embedded_storage_async::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};

use crate::storage::{Card, CardFile, StorageError};

/// Each vault file's size: room for the largest entry store several times over, as the map
/// rewrites items elsewhere and reclaims old pages as it goes.
pub const FILE_BYTES: u32 = 4 * 1024 * 1024;
/// The erase unit: a page must hold the largest sealed entry (about 33 KiB).
const PAGE_BYTES: u32 = 64 * 1024;
const PAGES: u32 = FILE_BYTES / PAGE_BYTES;
/// What erased flash reads as.
const ERASED: u8 = 0xFF;
/// Bytes written at a time while making a file or erasing a page.
const FILL_CHUNK_BYTES: usize = 512;

type Map<'file, 'card> =
    MapStorage<u32, FileFlash<'file, 'card>, Cache<Uncached, Uncached, Uncached, u32>>;

/// One of the two files the vault can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultFile {
    /// `VAULT.BIN`, the only one before vaults were written afresh: an old vault is here.
    First,
    /// `VAULT2.BIN`.
    Second,
}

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

impl VaultFile {
    /// Both files.
    pub const BOTH: [Self; 2] = [Self::First, Self::Second];

    /// The file's name in the top directory.
    pub const fn name(self) -> &'static str {
        match self {
            Self::First => "VAULT.BIN",
            Self::Second => "VAULT2.BIN",
        }
    }

    /// The file that isn't this one.
    pub const fn other(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }
}

/// Makes `vault`'s file, all erased, unless it is there; a file cut short (by a write that stopped
/// part way) is filled out with erased bytes to its full size, keeping what it holds: the map
/// can't be read past the end of a short file. `tick` is called between blocks, to feed the
/// watchdog while up to 4 MiB are written.
///
/// # Errors
/// [`StorageError`] if the card can't be read or written.
pub fn ensure_file(card: &Card, vault: VaultFile, tick: impl FnMut()) -> Result<(), StorageError> {
    let name = vault.name();
    let file = match card.open_file(name) {
        Ok(file) => file,
        Err(StorageError::Files(embedded_sdmmc::Error::NotFound)) => {
            return create_file(card, vault, tick);
        }
        Err(other) => return Err(other),
    };
    let length = file.length();
    let grown = if length < FILE_BYTES {
        log_line!("vault: {name} is {length} bytes, not {FILE_BYTES}; filling it out");
        file.grow_to(FILE_BYTES, ERASED, tick)
    } else {
        Ok(())
    };
    let closed = file.close();
    grown?;
    closed
}

/// Erases `vault`'s file in place: fills out a short one, then erases every page the map has
/// used ([`purge`]; the others are erased already), so a wipe that stops part way never leaves
/// the file short and takes a moment, not 4 MiB of writes. The card may keep old blocks under its
/// own wear levelling. Makes the file if it is missing. `tick` is called between blocks.
///
/// # Errors
/// [`StorageError`] if the card can't be written; the file may then be partly erased.
pub fn erase_file(
    card: &Card,
    vault: VaultFile,
    mut tick: impl FnMut(),
) -> Result<(), StorageError> {
    let file = match card.open_file(vault.name()) {
        Ok(file) => file,
        Err(StorageError::Files(embedded_sdmmc::Error::NotFound)) => {
            return create_file(card, vault, tick);
        }
        Err(other) => return Err(other),
    };
    let erased = file
        .grow_to(FILE_BYTES, ERASED, &mut tick)
        .and_then(|()| purge_pages(&file, &mut tick));
    let closed = file.close();
    erased?;
    closed
}

/// Erases every page of `vault`'s file that the map has used; returns how many. A page whose
/// first word reads erased is skipped: it is erased throughout. `tick` is called between blocks.
///
/// # Errors
/// [`StorageError`] if the card can't be read or written; the file may then be partly erased,
/// each page whole or not at all.
pub fn purge(card: &Card, vault: VaultFile, mut tick: impl FnMut()) -> Result<u32, StorageError> {
    let file = card.open_file(vault.name())?;
    let purged = purge_pages(&file, &mut tick);
    let closed = file.close();
    let pages = purged?;
    closed?;
    Ok(pages)
}

/// Writes values into `vault`'s file with one map, kept open throughout: `fill` is given a
/// function that stores a value under a key. The file should be erased first ([`purge`]).
///
/// # Errors
/// [`StoreError`] if the card or map fails, or what `fill` returns.
pub fn write_all<Error: From<StoreError>>(
    card: &Card,
    vault: VaultFile,
    buffer: &mut [u8],
    fill: impl FnOnce(&mut dyn FnMut(u32, &[u8]) -> Result<(), StoreError>) -> Result<(), Error>,
) -> Result<(), Error> {
    let card_file = card.open_file(vault.name()).map_err(StoreError::from)?;
    let written = match map_config() {
        Ok(config) => {
            let flash = FileFlash { file: &card_file };
            let mut map = MapStorage::new(flash, config, Cache::new_uncached());
            fill(&mut |key, value| {
                block_on(map.store_item(&mut *buffer, &key, &value)).map_err(StoreError::Map)
            })
        }
        Err(error) => Err(StoreError::Map(error).into()),
    };
    let closed = card_file.close().map_err(StoreError::from);
    written?;
    Ok(closed?)
}

/// Makes `vault`'s file at its full size, all erased.
fn create_file(card: &Card, vault: VaultFile, mut tick: impl FnMut()) -> Result<(), StorageError> {
    card.replace_file(vault.name(), FILE_BYTES, |_, block| {
        block.fill(ERASED);
        tick();
    })
}

/// The value stored under `key` in `vault`'s file, which the map leaves somewhere in `buffer`;
/// `None` if there is none.
///
/// # Errors
/// [`StoreError`] if the card or map fails, or `buffer` can't hold the value.
pub fn fetch<'buffer>(
    card: &Card,
    vault: VaultFile,
    key: u32,
    buffer: &'buffer mut [u8],
) -> Result<Option<&'buffer [u8]>, StoreError> {
    let file = card.open_file(vault.name())?;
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

/// Stores `value` under `key` in `vault`'s file, in place of any value there was.
///
/// # Errors
/// [`StoreError`] if the card or map fails, or the map is full.
pub fn store(
    card: &Card,
    vault: VaultFile,
    key: u32,
    value: &[u8],
    buffer: &mut [u8],
) -> Result<(), StoreError> {
    let file = card.open_file(vault.name())?;
    let stored = with_map(&file, |map| block_on(map.store_item(buffer, &key, &value)));
    file.close()?;
    stored.map_err(StoreError::Map)
}

/// Forgets the value under `key` in `vault`'s file (its bytes stay until the page is reused).
///
/// # Errors
/// [`StoreError`] if the card or map fails.
pub fn remove(
    card: &Card,
    vault: VaultFile,
    key: u32,
    buffer: &mut [u8],
) -> Result<(), StoreError> {
    let file = card.open_file(vault.name())?;
    let removed = with_map(&file, |map| block_on(map.remove_item(buffer, &key)));
    file.close()?;
    removed.map_err(StoreError::Map)
}

/// Calls `each` with every key in `vault`'s file and its current value. A key stored more than
/// once comes more than once, its current value last.
///
/// # Errors
/// [`StoreError`] if the card or map fails.
pub fn for_each(
    card: &Card,
    vault: VaultFile,
    buffer: &mut [u8],
    mut each: impl FnMut(u32, &[u8]),
) -> Result<(), StoreError> {
    let file = card.open_file(vault.name())?;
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
    let mut map = MapStorage::new(FileFlash { file }, map_config()?, Cache::new_uncached());
    operation(&mut map)
}

fn map_config()
-> Result<MapConfig<FileFlash<'static, 'static>>, sequential_storage::Error<FlashError>> {
    MapConfig::try_new(0..FILE_BYTES).map_err(|_| sequential_storage::Error::Corrupted {})
}

fn purge_pages(file: &CardFile<'_>, tick: &mut impl FnMut()) -> Result<u32, StorageError> {
    let mut purged: u32 = 0;
    for page in (0..PAGES).rev() {
        let start = page.saturating_mul(PAGE_BYTES);
        let mut marker = [0_u8; 4];
        file.read_at(start, &mut marker)?;
        if marker != [ERASED; 4] {
            erase_range(file, start, start.saturating_add(PAGE_BYTES), tick)?;
            purged = purged.saturating_add(1);
        }
    }
    Ok(purged)
}

/// Writes erased bytes from `from` up to `to`, last block first: an erase that stops part way
/// leaves the start of the range as it was, so a page's first word says whether it is erased.
fn erase_range(
    file: &CardFile<'_>,
    from: u32,
    to: u32,
    tick: &mut impl FnMut(),
) -> Result<(), StorageError> {
    let erased = [ERASED; FILL_CHUNK_BYTES];
    let chunk = u32::try_from(FILL_CHUNK_BYTES).unwrap_or(1);
    let mut end = to;
    while end > from {
        let start = end.saturating_sub(chunk).max(from);
        let size = usize::try_from(end.saturating_sub(start)).unwrap_or(0);
        file.write_at(start, erased.get(..size).unwrap_or_default())?;
        tick();
        end = start;
    }
    Ok(())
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
    const ERASE_SIZE: usize = 64 * 1024;

    /// Back to front, as [`erase_range`] explains.
    async fn erase(&mut self, from: u32, to: u32) -> Result<(), FlashError> {
        erase_range(self.file, from, to, &mut || {}).map_err(FlashError)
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
