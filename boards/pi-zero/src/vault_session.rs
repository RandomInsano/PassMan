//! The vault on this board: the SD card's `VAULT.BIN` ([`crate::vault_store`]), the keys and
//! formats of `pass_man_core::vault`, the hardware RNG, and the memory Argon2id works in.
//!
//! While the vault is open the session holds its key and the entries are decrypted in the
//! caller's store; locking drops the key and zeroes the store. Each change to an entry is sealed
//! and written at once. A PIN attempt is recorded as a failure on the card before it is checked,
//! and the record cleared only if it was right, so cutting the power can't buy extra tries.

use core::cell::RefCell;

use argon2::Block;
use critical_section::Mutex;
use pass_man_core::entropy::Conditioned;
use pass_man_core::entry_store::{EntryId, EntryStore, FIRST_ENTRY_ID};
use pass_man_core::platform::Clock;
use pass_man_core::vault::{
    self, HEADER_ID, Header, KdfCost, Key, MAX_PIN_FAILURES, MAX_SEALED_BYTES,
    PASSPHRASE_FAILURES_ID, PIN_FAILURES_ID, decode_failures, encode_failures, failure_wait_micros,
    open_entry, seal_entry,
};

use crate::rng::HardwareRng;
use crate::storage::Card;
use crate::timer::SystemTimer;
use crate::vault_store::{self, StoreError};
use crate::watchdog::Watchdog;

/// Argon2id's memory, in 1 KiB blocks: [`KdfCost::DEVICE`]'s.
const KDF_BLOCKS: usize = 8 * 1024;
const _: () = assert!(KdfCost::DEVICE.memory_kib == 8 * 1024);
/// A map item: the largest sealed entry, plus the map's key and item header.
const ITEM_BUFFER_BYTES: usize = MAX_SEALED_BYTES + 64;
/// The watchdog's longest timeout (about 16.7 s), for Argon2id runs.
const KDF_WATCHDOG_MICROS: u32 = 16_000_000;

/// Argon2id's working memory (8 MiB), in `.bss`.
static KDF_MEMORY: Mutex<RefCell<[Block; KDF_BLOCKS]>> =
    Mutex::new(RefCell::new([const { Block::new() }; KDF_BLOCKS]));
/// Map items in and out, and sealed entries being opened.
static BUFFERS: Mutex<RefCell<Buffers>> = Mutex::new(RefCell::new(Buffers {
    item: [0; ITEM_BUFFER_BYTES],
    open: [0; ITEM_BUFFER_BYTES],
}));

struct Buffers {
    item: [u8; ITEM_BUFFER_BYTES],
    open: [u8; ITEM_BUFFER_BYTES],
}

/// Where the vault stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No SD card (or it failed): nothing can be kept.
    NoCard,
    /// The card has no vault yet.
    NoVault,
    /// The card has a vault file this firmware can't read (damaged, or another format): only
    /// wiping it is possible.
    Unreadable,
    /// The vault is locked.
    Locked,
    /// The vault is open: its entries are in the store.
    Open,
}

/// Why a vault operation failed.
#[derive(Debug)]
pub enum SessionError {
    /// No SD card to keep a vault on.
    NoCard,
    /// The operation needs a vault in another state (open, say).
    WrongState(State),
    /// The card or the map in the vault file.
    Store(StoreError),
    /// The cryptography: a wrong passphrase, a damaged record, no randomness.
    Vault(vault::Error),
    /// A buffer or the Argon2 memory was already in use (cannot happen while interrupts stay off).
    Busy,
    /// Too soon after wrong passphrases: not tried. This many seconds remain.
    TooSoon {
        /// Seconds until the next try.
        seconds: u32,
    },
}

/// How a PIN attempt went.
#[derive(Debug)]
pub enum PinOutcome {
    /// Right: the vault is open, with this many entries.
    Opened(usize),
    /// Wrong.
    Wrong {
        /// Tries before the PIN turns off; `None` when it can't (no passphrase).
        tries_left: Option<u8>,
    },
    /// Too soon after wrong PINs: not tried. This many seconds remain.
    Wait {
        /// Seconds until the next try.
        seconds: u32,
    },
    /// The PIN is off (too many wrong ones): only the passphrase opens the vault.
    Off,
    /// The attempt could not be made.
    Failed(SessionError),
}

/// The vault and what it needs.
#[derive(Debug)]
pub struct VaultSession {
    card: Option<Card>,
    header: Option<Header>,
    key: Option<Key>,
    /// The chip's generator, health-checked and hashed: keys, salts and nonces come from here.
    rng: Conditioned<HardwareRng>,
    timer: SystemTimer,
    /// Whether the vault file could be read at start (or since a wipe).
    readable: Readable,
    pin: Throttle,
    passphrase: Throttle,
}

/// Whether the vault file could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readable {
    Yes,
    No,
}

/// A secret that can be guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Guess {
    Pin,
    Passphrase,
}

/// Wrong tries of one secret cost a wait, counted from boot after a restart, so cutting the power
/// can't skip it.
#[derive(Debug, Clone, Copy)]
struct Throttle {
    /// The vault record counting wrong tries.
    record: u32,
    /// When the next try may be made (system timer microseconds).
    ready_at: u64,
}

impl VaultSession {
    /// Opens the card, makes the vault file if it is missing, and reads the vault's header.
    /// `tick` is called while the file is made, to feed the watchdog.
    pub fn start(timer: SystemTimer, tick: impl FnMut()) -> Self {
        let mut session = Self {
            card: None,
            header: None,
            key: None,
            rng: Conditioned::new(HardwareRng::start(timer)),
            timer,
            readable: Readable::Yes,
            pin: Throttle::new(PIN_FAILURES_ID),
            passphrase: Throttle::new(PASSPHRASE_FAILURES_ID),
        };
        match Card::open(timer) {
            Ok(card) => {
                if let Err(error) = card.log_summary() {
                    log_line!("sd: can't list the card: {error:?}");
                }
                session.card = Some(card);
            }
            Err(error) => log_line!("vault: no SD card ({error:?}); nothing will be kept"),
        }
        if let Err(error) = session.read_header(tick) {
            log_line!("vault: can't read the vault ({error:?}); wipe erases it");
            session.readable = Readable::No;
        }
        session.restart_waits();
        session
    }

    /// A locked vault's waits after wrong tries run again from boot, as long as they were.
    fn restart_waits(&mut self) {
        if self.state() != State::Locked {
            return;
        }
        for guess in [Guess::Pin, Guess::Passphrase] {
            let failures = self.read_failures(guess).unwrap_or(MAX_PIN_FAILURES);
            let now = self.timer.now_micros();
            self.throttle(guess).start_wait(now, failures);
        }
    }

    /// Opens a vault made without any secret (it needs none) and loads its entries; `None` if the
    /// vault is not locked or has a secret.
    pub fn open_unprotected<const BYTES: usize>(
        &mut self,
        entries: &mut EntryStore<BYTES>,
    ) -> Option<Result<usize, SessionError>> {
        if self.state() != State::Locked {
            return None;
        }
        let key = self.header.as_ref()?.unlock_unprotected()?;
        Some(self.open_with(key, entries))
    }

    /// Seconds before the next PIN may be tried; 0 when it may now.
    pub fn pin_wait_seconds(&self) -> u32 {
        self.pin.wait_seconds(self.timer.now_micros())
    }

    /// Where the vault stands.
    pub const fn state(&self) -> State {
        match (&self.card, self.readable, &self.header, &self.key) {
            (None, _, _, _) => State::NoCard,
            (Some(_), Readable::No, _, _) => State::Unreadable,
            (Some(_), Readable::Yes, None, _) => State::NoVault,
            (Some(_), Readable::Yes, Some(_), None) => State::Locked,
            (Some(_), Readable::Yes, Some(_), Some(_)) => State::Open,
        }
    }

    /// The SD card, if there is one.
    pub const fn card(&self) -> Option<&Card> {
        self.card.as_ref()
    }

    /// Whether the PIN still opens the vault.
    pub fn pin_enabled(&self) -> bool {
        self.header.as_ref().is_some_and(Header::has_pin)
    }

    /// Makes the vault under each secret given (none for an empty one) and opens it, empty.
    ///
    /// # Errors
    /// [`SessionError`] if there is a vault already, or making or writing it fails.
    pub fn setup<const BYTES: usize>(
        &mut self,
        passphrase: &[u8],
        pin: &[u8],
        entries: &mut EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> Result<(), SessionError> {
        self.expect_state(State::NoVault)?;
        let rng = &mut self.rng;
        let (header, key) = derive(self.timer, watchdog, "making the vault", |memory| {
            vault::create(given(passphrase), given(pin), KdfCost::DEVICE, rng, memory)
        })?;
        self.clear_failures()?;
        self.write(HEADER_ID, &header.encode())?;
        entries.clear();
        self.header = Some(header);
        self.key = Some(key);
        Ok(())
    }

    /// Opens the vault with the recovery passphrase and loads its entries into `entries`; returns
    /// how many. Each try is counted as wrong on the card before it is checked, and wrong ones
    /// cost a growing wait; a right one clears both failure counts.
    ///
    /// # Errors
    /// [`SessionError`]; [`vault::Error::WrongSecret`] inside it for a wrong passphrase,
    /// [`SessionError::TooSoon`] while a wait runs.
    pub fn unlock_with_passphrase<const BYTES: usize>(
        &mut self,
        passphrase: &[u8],
        entries: &mut EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> Result<usize, SessionError> {
        self.expect_state(State::Locked)?;
        let header = self
            .header
            .clone()
            .ok_or(SessionError::WrongState(State::NoVault))?;
        if !header.has_passphrase() {
            return Err(SessionError::Vault(vault::Error::NoPassphrase));
        }
        let failures = self.read_failures(Guess::Passphrase)?;
        let seconds = self.passphrase.wait_seconds(self.timer.now_micros());
        if seconds > 0 {
            return Err(SessionError::TooSoon { seconds });
        }
        self.record_attempt(Guess::Passphrase, failures)?;
        let key = derive(self.timer, watchdog, "checking the passphrase", |memory| {
            header.unlock_with_passphrase(passphrase, memory)
        })?;
        self.clear_failures()?;
        self.open_with(key, entries)
    }

    /// Tries `pin`: records a failure first, then opens the vault and loads its entries if it is
    /// right, or turns the PIN off once [`MAX_PIN_FAILURES`] wrong ones are reached.
    pub fn unlock_with_pin<const BYTES: usize>(
        &mut self,
        pin: &[u8],
        entries: &mut EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> PinOutcome {
        match self.try_pin(pin, entries, watchdog) {
            Ok(outcome) => outcome,
            Err(error) => PinOutcome::Failed(error),
        }
    }

    /// Seals `pin` as the new PIN (turning it back on), or drops the PIN for an empty one, and
    /// clears the failure count. Dropping the last secret leaves the vault opening by itself.
    ///
    /// # Errors
    /// [`SessionError`] if the vault isn't open or writing fails.
    pub fn set_pin(&mut self, pin: &[u8], watchdog: &mut Watchdog) -> Result<(), SessionError> {
        let (header, key) = self.open_header_and_key()?;
        let rng = &mut self.rng;
        let header = derive(self.timer, watchdog, "sealing the PIN", |memory| {
            header.with_pin(&key, given(pin), rng, memory)
        })?;
        self.write(HEADER_ID, &header.encode())?;
        self.clear_failures()?;
        self.header = Some(header);
        Ok(())
    }

    /// Seals `passphrase` as the new recovery passphrase, or drops it for an empty one.
    ///
    /// # Errors
    /// [`SessionError`] if the vault isn't open, the passphrase is too short, or writing fails.
    pub fn set_passphrase(
        &mut self,
        passphrase: &[u8],
        watchdog: &mut Watchdog,
    ) -> Result<(), SessionError> {
        let (header, key) = self.open_header_and_key()?;
        let rng = &mut self.rng;
        let header = derive(self.timer, watchdog, "sealing the passphrase", |memory| {
            header.with_passphrase(&key, given(passphrase), rng, memory)
        })?;
        self.write(HEADER_ID, &header.encode())?;
        self.header = Some(header);
        Ok(())
    }

    /// Whether the vault, as it now stands, opens without any secret.
    pub fn is_unprotected(&self) -> bool {
        self.header
            .as_ref()
            .is_some_and(|header| !header.has_pin() && !header.has_passphrase())
    }

    fn open_header_and_key(&self) -> Result<(Header, Key), SessionError> {
        self.expect_state(State::Open)?;
        match (self.header.clone(), self.key.as_ref().map(Key::duplicate)) {
            (Some(header), Some(key)) => Ok((header, key)),
            (None, _) | (_, None) => Err(SessionError::WrongState(self.state())),
        }
    }

    /// Locks the vault: drops the key and zeroes the entries.
    pub fn lock<const BYTES: usize>(&mut self, entries: &mut EntryStore<BYTES>) {
        self.key = None;
        entries.clear();
    }

    /// Erases the vault: drops the key, zeroes the entries and overwrites the vault file, so there
    /// is no vault any more (as on a fresh card). Works locked or open. `tick` is called while the
    /// 4 MiB are written, to feed the watchdog.
    ///
    /// # Errors
    /// [`SessionError`] if there is no card or writing fails; the memory is cleared anyway, and
    /// the file may be partly overwritten.
    pub fn wipe<const BYTES: usize>(
        &mut self,
        entries: &mut EntryStore<BYTES>,
        tick: impl FnMut(),
    ) -> Result<(), SessionError> {
        self.key = None;
        entries.clear();
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        vault_store::erase_file(card, tick).map_err(|error| SessionError::Store(error.into()))?;
        self.header = None;
        self.readable = Readable::Yes;
        self.pin.ready_at = 0;
        self.passphrase.ready_at = 0;
        Ok(())
    }

    /// Seals the entry with `id` from `entries` and writes it to the card.
    ///
    /// # Errors
    /// [`SessionError`] if the vault isn't open, the entry is gone, or sealing or writing fails.
    pub fn save<const BYTES: usize>(
        &mut self,
        id: EntryId,
        entries: &EntryStore<BYTES>,
    ) -> Result<(), SessionError> {
        let entry = entries
            .position_of(id)
            .and_then(|index| entries.nth(index))
            .ok_or(SessionError::WrongState(self.state()))?;
        let (Some(card), Some(key)) = (self.card.as_ref(), self.key.as_ref()) else {
            return Err(SessionError::WrongState(self.state()));
        };
        let rng = &mut self.rng;
        with_buffers(|buffers| {
            let length =
                seal_entry(key, id, &entry, rng, &mut buffers.open).map_err(SessionError::Vault)?;
            let sealed = buffers.open.get(..length).unwrap_or_default();
            vault_store::store(card, id.0, sealed, &mut buffers.item).map_err(SessionError::Store)
        })?
    }

    /// Removes the entry with `id` from the card.
    ///
    /// # Errors
    /// [`SessionError`] if the vault isn't open or writing fails.
    pub fn forget(&mut self, id: EntryId) -> Result<(), SessionError> {
        self.expect_state(State::Open)?;
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        with_buffers(|buffers| vault_store::remove(card, id.0, &mut buffers.item))?
            .map_err(SessionError::Store)
    }

    fn try_pin<const BYTES: usize>(
        &mut self,
        pin: &[u8],
        entries: &mut EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> Result<PinOutcome, SessionError> {
        self.expect_state(State::Locked)?;
        let header = self
            .header
            .clone()
            .ok_or(SessionError::WrongState(State::NoVault))?;
        let failures = self.read_failures(Guess::Pin)?;
        if let Some(refusal) = self.pin_refusal(&header, failures) {
            return Ok(refusal);
        }
        let failures = self.record_attempt(Guess::Pin, failures)?;
        let opened = derive(self.timer, watchdog, "checking the PIN", |memory| {
            header.unlock_with_pin(pin, memory)
        });
        self.pin_checked(opened, &header, failures, entries)
    }

    /// Why no PIN may be tried now, if so: none set, turned off, or a wait running.
    fn pin_refusal(&self, header: &Header, failures: u8) -> Option<PinOutcome> {
        if !header.has_pin() || (header.has_passphrase() && failures >= MAX_PIN_FAILURES) {
            return Some(PinOutcome::Off);
        }
        let seconds = self.pin_wait_seconds();
        (seconds > 0).then_some(PinOutcome::Wait { seconds })
    }

    /// Counts the attempt as wrong on the card before it is checked, and starts the wait that
    /// follows a wrong one; returns the new count.
    fn record_attempt(&mut self, guess: Guess, failures: u8) -> Result<u8, SessionError> {
        let failures = failures.saturating_add(1);
        let record = self.throttle(guess).record;
        self.write(record, &encode_failures(failures))?;
        let now = self.timer.now_micros();
        self.throttle(guess).start_wait(now, failures);
        Ok(failures)
    }

    /// A right secret: no wrong tries of either, and no wait.
    fn clear_failures(&mut self) -> Result<(), SessionError> {
        for guess in [Guess::Pin, Guess::Passphrase] {
            let record = self.throttle(guess).record;
            self.write(record, &encode_failures(0))?;
            self.throttle(guess).ready_at = 0;
        }
        Ok(())
    }

    const fn throttle(&mut self, guess: Guess) -> &mut Throttle {
        match guess {
            Guess::Pin => &mut self.pin,
            Guess::Passphrase => &mut self.passphrase,
        }
    }

    /// Acts on a checked PIN: opens the vault, or reports it wrong (turning the PIN off at the
    /// limit when a passphrase can stand in).
    fn pin_checked<const BYTES: usize>(
        &mut self,
        opened: Result<Key, SessionError>,
        header: &Header,
        failures: u8,
        entries: &mut EntryStore<BYTES>,
    ) -> Result<PinOutcome, SessionError> {
        let turns_off = header.has_passphrase();
        match opened {
            Ok(key) => {
                self.clear_failures()?;
                Ok(PinOutcome::Opened(self.open_with(key, entries)?))
            }
            Err(SessionError::Vault(vault::Error::WrongSecret))
                if turns_off && failures >= MAX_PIN_FAILURES =>
            {
                self.turn_pin_off(header)?;
                Ok(PinOutcome::Off)
            }
            Err(SessionError::Vault(vault::Error::WrongSecret)) => Ok(PinOutcome::Wrong {
                tries_left: turns_off.then(|| MAX_PIN_FAILURES.saturating_sub(failures)),
            }),
            Err(other) => Err(other),
        }
    }

    fn turn_pin_off(&mut self, header: &Header) -> Result<(), SessionError> {
        let header = header.without_pin().map_err(SessionError::Vault)?;
        self.write(HEADER_ID, &header.encode())?;
        self.header = Some(header);
        log_line!("vault: too many wrong PINs; the PIN is off until the passphrase sets a new one");
        Ok(())
    }

    /// Keeps `key` and loads every entry it opens into `entries`; returns how many.
    fn open_with<const BYTES: usize>(
        &mut self,
        key: Key,
        entries: &mut EntryStore<BYTES>,
    ) -> Result<usize, SessionError> {
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        entries.clear();
        let mut unreadable: u32 = 0;
        let loaded = with_buffers(|buffers| {
            let Buffers { item, open } = buffers;
            vault_store::for_each(card, item, |id, sealed| {
                if id >= FIRST_ENTRY_ID && !load_entry(&key, id, sealed, open, entries) {
                    unreadable = unreadable.saturating_add(1);
                }
            })
        })
        .and_then(|walked| walked.map_err(SessionError::Store));
        if let Err(error) = loaded {
            // Some entries may be open in the store already: a locked vault holds none.
            entries.clear();
            return Err(error);
        }
        if unreadable > 0 {
            log_line!("vault: {unreadable} stored entries could not be opened and were skipped");
        }
        self.key = Some(key);
        Ok(entries.len())
    }

    fn read_header(&mut self, tick: impl FnMut()) -> Result<(), SessionError> {
        let Some(card) = self.card.as_ref() else {
            return Ok(());
        };
        vault_store::ensure_file(card, tick).map_err(|error| SessionError::Store(error.into()))?;
        let header = with_buffers(|buffers| {
            match vault_store::fetch(card, HEADER_ID, &mut buffers.item) {
                Ok(Some(bytes)) => Header::decode(bytes).map(Some).map_err(SessionError::Vault),
                Ok(None) => Ok(None),
                Err(error) => Err(SessionError::Store(error)),
            }
        })??;
        self.header = header;
        Ok(())
    }

    fn read_failures(&mut self, guess: Guess) -> Result<u8, SessionError> {
        let record = self.throttle(guess).record;
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        with_buffers(
            |buffers| match vault_store::fetch(card, record, &mut buffers.item) {
                Ok(Some(bytes)) => Ok(decode_failures(bytes)),
                Ok(None) => Ok(0),
                Err(error) => Err(SessionError::Store(error)),
            },
        )?
    }

    fn write(&self, key: u32, value: &[u8]) -> Result<(), SessionError> {
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        with_buffers(|buffers| vault_store::store(card, key, value, &mut buffers.item))?
            .map_err(SessionError::Store)
    }

    fn expect_state(&self, wanted: State) -> Result<(), SessionError> {
        let state = self.state();
        if state == wanted {
            return Ok(());
        }
        match state {
            State::NoCard => Err(SessionError::NoCard),
            State::NoVault | State::Unreadable | State::Locked | State::Open => {
                Err(SessionError::WrongState(state))
            }
        }
    }
}

impl Throttle {
    const fn new(record: u32) -> Self {
        Self {
            record,
            ready_at: 0,
        }
    }

    /// Seconds before the next try may be made; 0 when it may now.
    fn wait_seconds(self, now_micros: u64) -> u32 {
        let micros = self.ready_at.saturating_sub(now_micros);
        u32::try_from(micros.div_ceil(1_000_000)).unwrap_or(u32::MAX)
    }

    /// Starts the wait that `failures` wrong tries in a row cost.
    fn start_wait(&mut self, now_micros: u64, failures: u8) {
        self.ready_at = now_micros.saturating_add(failure_wait_micros(failures));
    }
}

/// Runs an Argon2id `operation` in the shared memory with the watchdog at its longest, logging how
/// long it took (unmeasured on hardware so far).
fn derive<Output>(
    timer: SystemTimer,
    watchdog: &mut Watchdog,
    what: &str,
    operation: impl FnOnce(&mut [Block]) -> Result<Output, vault::Error>,
) -> Result<Output, SessionError> {
    watchdog.feed(KDF_WATCHDOG_MICROS);
    let started = timer.now_micros();
    let result = critical_section::with(|section| {
        let mut memory = KDF_MEMORY
            .borrow(section)
            .try_borrow_mut()
            .map_err(|_| SessionError::Busy)?;
        operation(memory.as_mut_slice()).map_err(SessionError::Vault)
    });
    let millis = timer.now_micros().saturating_sub(started).div_ceil(1_000);
    log_line!("vault: {what} took {millis} ms");
    watchdog.feed(crate::HANG_TIMEOUT_MICROS);
    result
}

/// A secret as typed: empty means none.
const fn given(secret: &[u8]) -> Option<&[u8]> {
    if secret.is_empty() {
        None
    } else {
        Some(secret)
    }
}

/// Opens one stored entry and puts it in `entries`; whether that worked. The map gives an entry's
/// copies oldest first, so the newest decides: if it can't be opened, an older copy loaded before
/// it is dropped rather than shown as if it were current.
fn load_entry<const BYTES: usize>(
    key: &Key,
    id: u32,
    sealed: &[u8],
    open: &mut [u8; ITEM_BUFFER_BYTES],
    entries: &mut EntryStore<BYTES>,
) -> bool {
    let Some(copy) = open.get_mut(..sealed.len()) else {
        return false;
    };
    copy.copy_from_slice(sealed);
    let loaded = open_entry(key, EntryId(id), copy)
        .ok()
        .is_some_and(|entry| entries.insert(EntryId(id), &entry).is_ok());
    zeroize::Zeroize::zeroize(open.as_mut_slice());
    if !loaded && let Some(index) = entries.position_of(EntryId(id)) {
        let _ = entries.remove(index);
    }
    loaded
}

/// Runs `action` with the shared buffers, zeroing them after.
fn with_buffers<Output>(
    action: impl FnOnce(&mut Buffers) -> Output,
) -> Result<Output, SessionError> {
    critical_section::with(|section| {
        let mut buffers = BUFFERS
            .borrow(section)
            .try_borrow_mut()
            .map_err(|_| SessionError::Busy)?;
        let output = action(&mut buffers);
        zeroize::Zeroize::zeroize(buffers.item.as_mut_slice());
        zeroize::Zeroize::zeroize(buffers.open.as_mut_slice());
        Ok(output)
    })
}
