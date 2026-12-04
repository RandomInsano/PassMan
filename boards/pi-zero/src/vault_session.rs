//! The vault on this board: one of the SD card's two vault files ([`crate::vault_store`]), the
//! keys and formats of `pass_man_core::vault`, the hardware RNG, and the memory Argon2id works in.
//!
//! While the vault is open the session holds its key and the entries are decrypted in the
//! caller's store; locking drops the key and zeroes the store. Each change to an entry is sealed
//! and written at once. A PIN or passphrase attempt is recorded as a failure on the card before it
//! is checked, and the record cleared only if it was right, so cutting the power can't buy extra
//! tries.
//!
//! The map keeps a replaced value's bytes until their page is reused, so an old header (sealing
//! the key under a secret given up, or holding it in the clear) and deleted entries would stay on
//! the card. A change of secret therefore makes a new vault key, and it, deleting an entry, and
//! finding old copies of the header when the vault opens all write the vault afresh into the other
//! file ([`VaultSession::rewrite`]), header last, then erase the old file's used pages. At start
//! the newer complete file (the one with a header, of the higher generation) is the vault, and the
//! other is erased: an older vault, or a rewrite that a power cut stopped.

use core::cell::RefCell;

use argon2::Block;
use critical_section::Mutex;
use pass_man_core::entropy::Conditioned;
use pass_man_core::entry_store::{EntryId, EntryStore, FIRST_ENTRY_ID};
use pass_man_core::platform::Clock;
use pass_man_core::shell::{Presence, Protection};
use pass_man_core::vault::{
    self, HEADER_ID, Header, KdfCost, Key, MAX_PIN_FAILURES, MAX_SEALED_BYTES,
    PASSPHRASE_FAILURES_ID, PIN_FAILURES_ID, decode_failures, decode_header_record,
    encode_failures, encode_header_record, failure_wait_micros, open_entry, seal_entry,
};

use crate::rng::HardwareRng;
use crate::storage::Card;
use crate::timer::SystemTimer;
use crate::vault_store::{self, StoreError, VaultFile};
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
    /// The vault can't be written afresh: stored entries that could not be opened would be lost.
    /// Nothing was changed.
    WouldLoseEntries,
}

/// A change of secret, with the other secret as it is now (empty if the vault has none), which
/// proves it is known and is sealed again under the new vault key.
#[derive(Clone, Copy)]
pub enum SecretChange<'secret> {
    /// A new PIN, or none for an empty one.
    Pin {
        /// The new PIN.
        new: &'secret [u8],
        /// The vault's passphrase now.
        passphrase: &'secret [u8],
    },
    /// A new passphrase, or none for an empty one.
    Passphrase {
        /// The new passphrase.
        new: &'secret [u8],
        /// The vault's PIN now.
        pin: &'secret [u8],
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
    /// The file the vault is in, and that file's generation.
    file: VaultFile,
    generation: u32,
    /// Whether stored entries could not be opened when the vault last opened.
    unopened: Unopened,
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

/// What [`VaultSession::rewrite`] writes.
struct Fresh<'contents, const BYTES: usize> {
    header: &'contents Header,
    key: &'contents Key,
    entries: &'contents EntryStore<BYTES>,
    generation: u32,
    /// Each failure record and its count.
    failures: [(u32, u8); 2],
}

/// Whether every stored entry opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unopened {
    None,
    /// Some could not: writing the vault afresh would lose them.
    Some,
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
            file: VaultFile::First,
            generation: 0,
            unopened: Unopened::None,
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
        if let Err(error) = session.find_vault(tick) {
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
        watchdog: &mut Watchdog,
    ) -> Option<Result<usize, SessionError>> {
        if self.state() != State::Locked {
            return None;
        }
        let key = self.header.as_ref()?.unlock_unprotected()?;
        Some(self.open_with(key, entries, watchdog))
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

    /// Which secrets the vault has, for the console.
    pub fn protection(&self) -> Protection {
        let presence = |has: fn(&Header) -> bool| match self.header.as_ref().map(has) {
            Some(true) => Presence::Present,
            Some(false) | None => Presence::Absent,
        };
        Protection {
            passphrase: presence(Header::has_passphrase),
            pin: presence(Header::has_pin),
        }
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
        self.write(HEADER_ID, &encode_header_record(self.generation, &header))?;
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
        let key = self.check_secret(&header, Guess::Passphrase, passphrase, watchdog)?;
        self.open_with(key, entries, watchdog)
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

    /// Changes a secret: checks the other one as it is now (with the same counted tries and waits
    /// as opening the vault), makes a new vault key sealed under the secrets as they will be, and
    /// writes the vault afresh with it. Dropping the last secret leaves the vault opening by
    /// itself.
    ///
    /// # Errors
    /// [`SessionError`] if the vault isn't open, the other secret is wrong
    /// ([`vault::Error::WrongSecret`]) or waiting, the new one is refused, or writing fails; the
    /// vault is then as it was.
    pub fn change_secret<const BYTES: usize>(
        &mut self,
        change: SecretChange<'_>,
        entries: &EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> Result<(), SessionError> {
        let (header, _key) = self.open_header_and_key()?;
        if self.unopened == Unopened::Some {
            return Err(SessionError::WouldLoseEntries);
        }
        let (passphrase, pin) = match change {
            SecretChange::Pin { new, passphrase } => {
                let kept = self.keep_secret(&header, Guess::Passphrase, passphrase, watchdog)?;
                (kept, given(new))
            }
            SecretChange::Passphrase { new, pin } => {
                let kept = self.keep_secret(&header, Guess::Pin, pin, watchdog)?;
                (given(new), kept)
            }
        };
        let rng = &mut self.rng;
        let (header, key) = derive(self.timer, watchdog, "sealing a new vault key", |memory| {
            vault::create(passphrase, pin, KdfCost::DEVICE, rng, memory)
        })?;
        self.rewrite(&header, &key, entries, watchdog)?;
        self.header = Some(header);
        self.key = Some(key);
        Ok(())
    }

    /// The vault's `guess` secret as it is now, checked, to seal again; `None` if it has none.
    fn keep_secret<'secret>(
        &mut self,
        header: &Header,
        guess: Guess,
        secret: &'secret [u8],
        watchdog: &mut Watchdog,
    ) -> Result<Option<&'secret [u8]>, SessionError> {
        let present = match guess {
            Guess::Pin => header.has_pin(),
            Guess::Passphrase => header.has_passphrase(),
        };
        if !present {
            return Ok(None);
        }
        self.check_secret(header, guess, secret, watchdog)?;
        Ok(Some(secret))
    }

    /// Checks `secret` against the header's `guess` slot: counted as wrong on the card first,
    /// refused while a wait runs, and both counts cleared if it is right.
    fn check_secret(
        &mut self,
        header: &Header,
        guess: Guess,
        secret: &[u8],
        watchdog: &mut Watchdog,
    ) -> Result<Key, SessionError> {
        let failures = self.read_failures(guess)?;
        let seconds = self.throttle(guess).wait_seconds(self.timer.now_micros());
        if seconds > 0 {
            return Err(SessionError::TooSoon { seconds });
        }
        self.record_attempt(guess, failures)?;
        let key = derive(
            self.timer,
            watchdog,
            guess.checking(),
            |memory| match guess {
                Guess::Pin => header.unlock_with_pin(secret, memory),
                Guess::Passphrase => header.unlock_with_passphrase(secret, memory),
            },
        )?;
        self.clear_failures()?;
        Ok(key)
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

    /// Erases the vault: drops the key, zeroes the entries and overwrites both vault files, so
    /// there is no vault any more (as on a fresh card). Works locked or open. `tick` is called
    /// while the 8 MiB are written, to feed the watchdog.
    ///
    /// # Errors
    /// [`SessionError`] if there is no card or writing fails; the memory is cleared anyway, and
    /// the file may be partly overwritten.
    pub fn wipe<const BYTES: usize>(
        &mut self,
        entries: &mut EntryStore<BYTES>,
        mut tick: impl FnMut(),
    ) -> Result<(), SessionError> {
        self.key = None;
        entries.clear();
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        for file in VaultFile::BOTH {
            vault_store::erase_file(card, file, &mut tick).map_err(StoreError::from)?;
        }
        self.header = None;
        self.file = VaultFile::First;
        self.generation = 0;
        self.unopened = Unopened::None;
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
            vault_store::store(card, self.file, id.0, sealed, &mut buffers.item)
                .map_err(SessionError::Store)
        })?
    }

    /// Removes the entry with `id`, already gone from `entries`, from the card: the vault is
    /// written afresh without it, so its sealed copies are erased too. If that can't be done (some
    /// stored entries could not be opened), the entry is only marked removed.
    ///
    /// # Errors
    /// [`SessionError`] if the vault isn't open or writing fails.
    pub fn forget<const BYTES: usize>(
        &mut self,
        id: EntryId,
        entries: &EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> Result<(), SessionError> {
        let (header, key) = self.open_header_and_key()?;
        match self.rewrite(&header, &key, entries, watchdog) {
            Err(SessionError::WouldLoseEntries) => {
                log_line!(
                    "vault: entry {} only marked removed: some entries can't be opened",
                    id.0
                );
                let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
                with_buffers(|buffers| {
                    vault_store::remove(card, self.file, id.0, &mut buffers.item)
                })?
                .map_err(SessionError::Store)
            }
            other => other,
        }
    }

    /// Writes the vault afresh into the other file: the failure counts, every entry in `entries`
    /// sealed under `key`, and `header` last (with the next generation), which makes that file the
    /// vault. Then erases the old file's used pages, and with them every stale copy.
    ///
    /// # Errors
    /// [`SessionError::WouldLoseEntries`] if stored entries could not be opened (nothing is
    /// written), or the card's error; until the header is written the vault stays where it was.
    fn rewrite<const BYTES: usize>(
        &mut self,
        header: &Header,
        key: &Key,
        entries: &EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> Result<(), SessionError> {
        if self.unopened == Unopened::Some {
            return Err(SessionError::WouldLoseEntries);
        }
        let fresh = Fresh {
            header,
            key,
            entries,
            generation: self
                .generation
                .checked_add(1)
                .ok_or(SessionError::Vault(vault::Error::Corrupt))?,
            failures: [
                (PIN_FAILURES_ID, self.read_failures(Guess::Pin)?),
                (
                    PASSPHRASE_FAILURES_ID,
                    self.read_failures(Guess::Passphrase)?,
                ),
            ],
        };
        let mut tick = || watchdog.feed(crate::HANG_TIMEOUT_MICROS);
        let old = self.file;
        self.fill(old.other(), &fresh, &mut tick)?;
        self.file = old.other();
        self.generation = fresh.generation;
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        match vault_store::purge(card, old, &mut tick) {
            Ok(pages) => log_line!("vault: written afresh; {pages} old pages erased"),
            Err(error) => log_line!("vault: written afresh, but the old file remains: {error:?}"),
        }
        Ok(())
    }

    /// Erases `file`, then writes `fresh` into it, header last.
    fn fill<const BYTES: usize>(
        &mut self,
        file: VaultFile,
        fresh: &Fresh<'_, BYTES>,
        tick: &mut impl FnMut(),
    ) -> Result<(), SessionError> {
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        vault_store::purge(card, file, &mut *tick).map_err(StoreError::from)?;
        let rng = &mut self.rng;
        with_buffers(|buffers| {
            let Buffers { item, open } = buffers;
            vault_store::write_all(card, file, item, |put| {
                for (record, count) in fresh.failures {
                    put(record, &encode_failures(count))?;
                }
                for (id, entry) in fresh.entries.records() {
                    let length = seal_entry(fresh.key, id, &entry, rng, open.as_mut_slice())
                        .map_err(SessionError::Vault)?;
                    put(id.0, open.get(..length).unwrap_or_default())?;
                    tick();
                }
                put(
                    HEADER_ID,
                    &encode_header_record(fresh.generation, fresh.header),
                )?;
                Ok::<(), SessionError>(())
            })
        })?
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
        match opened {
            Ok(key) => {
                self.clear_failures()?;
                Ok(PinOutcome::Opened(self.open_with(key, entries, watchdog)?))
            }
            Err(SessionError::Vault(vault::Error::WrongSecret)) => {
                self.pin_wrong(&header, failures)
            }
            Err(other) => Err(other),
        }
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

    /// Reports a wrong PIN, turning the PIN off at the limit when a passphrase can stand in.
    fn pin_wrong(&mut self, header: &Header, failures: u8) -> Result<PinOutcome, SessionError> {
        let turns_off = header.has_passphrase();
        if turns_off && failures >= MAX_PIN_FAILURES {
            self.turn_pin_off(header)?;
            return Ok(PinOutcome::Off);
        }
        Ok(PinOutcome::Wrong {
            tries_left: turns_off.then(|| MAX_PIN_FAILURES.saturating_sub(failures)),
        })
    }

    fn turn_pin_off(&mut self, header: &Header) -> Result<(), SessionError> {
        let header = header.without_pin().map_err(SessionError::Vault)?;
        self.write(HEADER_ID, &encode_header_record(self.generation, &header))?;
        self.header = Some(header);
        log_line!("vault: too many wrong PINs; the PIN is off until the passphrase sets a new one");
        Ok(())
    }

    /// Keeps `key` and loads every entry it opens into `entries`; returns how many. If the file
    /// holds old copies of the header, writes the vault afresh to be rid of them.
    fn open_with<const BYTES: usize>(
        &mut self,
        key: Key,
        entries: &mut EntryStore<BYTES>,
        watchdog: &mut Watchdog,
    ) -> Result<usize, SessionError> {
        let (headers, failed) = match self.load_entries(&key, entries) {
            Ok(counts) => counts,
            Err(error) => {
                // Some entries may be open in the store already: a locked vault holds none.
                entries.clear();
                return Err(error);
            }
        };
        self.unopened = if failed > 0 {
            self.count_unopened(entries)?
        } else {
            Unopened::None
        };
        let header = self.header.clone();
        if headers > 1
            && let Some(header) = header
            && let Err(error) = self.rewrite(&header, &key, entries, watchdog)
        {
            log_line!("vault: old copies of the header are still on the card: {error:?}");
        }
        self.key = Some(key);
        Ok(entries.len())
    }

    /// Loads every entry `key` opens into `entries`; returns how many copies of the header the
    /// file holds (old ones stay until their page is reused) and how many entry copies failed.
    fn load_entries<const BYTES: usize>(
        &self,
        key: &Key,
        entries: &mut EntryStore<BYTES>,
    ) -> Result<(u32, u32), SessionError> {
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        entries.clear();
        let mut headers: u32 = 0;
        let mut failed: u32 = 0;
        with_buffers(|buffers| {
            let Buffers { item, open } = buffers;
            vault_store::for_each(card, self.file, item, |id, sealed| {
                if id == HEADER_ID {
                    headers = headers.saturating_add(1);
                } else if id >= FIRST_ENTRY_ID && !load_entry(key, id, sealed, open, entries) {
                    failed = failed.saturating_add(1);
                }
            })
        })?
        .map_err(SessionError::Store)?;
        Ok((headers, failed))
    }

    /// Whether some stored entry is not in `entries` (its newest copy could not be opened, not
    /// just an older one).
    fn count_unopened<const BYTES: usize>(
        &self,
        entries: &EntryStore<BYTES>,
    ) -> Result<Unopened, SessionError> {
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        let mut missing: u32 = 0;
        with_buffers(|buffers| {
            vault_store::for_each(card, self.file, &mut buffers.item, |id, _| {
                if id >= FIRST_ENTRY_ID && entries.position_of(EntryId(id)).is_none() {
                    missing = missing.saturating_add(1);
                }
            })
        })?
        .map_err(SessionError::Store)?;
        if missing == 0 {
            return Ok(Unopened::None);
        }
        log_line!("vault: some stored entries could not be opened and were skipped");
        Ok(Unopened::Some)
    }

    /// Finds the vault: makes both files if missing, takes the newer complete one, and erases the
    /// other (an older vault, or a rewrite cut short).
    fn find_vault(&mut self, mut tick: impl FnMut()) -> Result<(), SessionError> {
        let Some(card) = self.card.as_ref() else {
            return Ok(());
        };
        for file in VaultFile::BOTH {
            vault_store::ensure_file(card, file, &mut tick).map_err(StoreError::from)?;
        }
        let first = read_header_record(card, VaultFile::First)?;
        let second = read_header_record(card, VaultFile::Second)?;
        let (file, found) = match (first, second) {
            (Some(first), Some(second)) if second.0 > first.0 => (VaultFile::Second, Some(second)),
            (Some(first), _) => (VaultFile::First, Some(first)),
            (None, second) => (VaultFile::Second, second),
        };
        let file = if found.is_some() {
            file
        } else {
            VaultFile::First
        };
        let pages = vault_store::purge(card, file.other(), &mut tick).map_err(StoreError::from)?;
        if pages > 0 {
            log_line!("vault: erased {pages} pages of {}", file.other().name());
        }
        self.file = file;
        if let Some((generation, header)) = found {
            self.generation = generation;
            self.header = Some(header);
        }
        Ok(())
    }

    fn read_failures(&mut self, guess: Guess) -> Result<u8, SessionError> {
        let record = self.throttle(guess).record;
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        let file = self.file;
        with_buffers(
            |buffers| match vault_store::fetch(card, file, record, &mut buffers.item) {
                Ok(Some(bytes)) => Ok(decode_failures(bytes)),
                Ok(None) => Ok(0),
                Err(error) => Err(SessionError::Store(error)),
            },
        )?
    }

    fn write(&self, key: u32, value: &[u8]) -> Result<(), SessionError> {
        let card = self.card.as_ref().ok_or(SessionError::NoCard)?;
        with_buffers(|buffers| vault_store::store(card, self.file, key, value, &mut buffers.item))?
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

/// Never shows the secrets.
impl core::fmt::Debug for SecretChange<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(match self {
            Self::Pin { .. } => "SecretChange::Pin(..)",
            Self::Passphrase { .. } => "SecretChange::Passphrase(..)",
        })
    }
}

impl Guess {
    /// What checking it is called in the log.
    const fn checking(self) -> &'static str {
        match self {
            Self::Pin => "checking the PIN",
            Self::Passphrase => "checking the passphrase",
        }
    }
}

impl From<StoreError> for SessionError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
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

/// The generation and header in `file`, if it has a header (it is then complete).
fn read_header_record(card: &Card, file: VaultFile) -> Result<Option<(u32, Header)>, SessionError> {
    with_buffers(
        |buffers| match vault_store::fetch(card, file, HEADER_ID, &mut buffers.item) {
            Ok(Some(bytes)) => decode_header_record(bytes)
                .map(Some)
                .map_err(SessionError::Vault),
            Ok(None) => Ok(None),
            Err(error) => Err(SessionError::Store(error)),
        },
    )?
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
