//! The vault's cryptography and record formats. Sans-IO: the board stores and fetches the bytes.
//!
//! A random 256-bit vault key seals every entry with XChaCha20-Poly1305: a fresh random 192-bit
//! nonce each time, and the entry's id in the authenticated data, so a sealed entry can't be passed
//! off as another. The vault key is kept in the [`Header`] once for each secret the owner chose,
//! sealed under a key that Argon2id derives from it: the recovery passphrase, the PIN pressed on the
//! device's buttons, both, or neither. With neither, the header holds the key in the clear and the
//! vault opens by itself: the encryption then only keeps entries from being read as plain text.
//! Wrong PINs cost a growing wait ([`failure_wait_micros`]); with a passphrase to fall back on, the
//! PIN's copy is dropped after [`MAX_PIN_FAILURES`]. Keys derived from secrets are zeroed once used;
//! [`Key`] zeroes itself when dropped.
//!
//! A PIN has few possible values, so its strength rests on the attempt limit, which only holds
//! while the card stays in the device: someone with a copy of the card can try PINs offline at the
//! cost of one Argon2id run each. The passphrase has no such limit to lean on.

use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::{Zeroize, Zeroizing};

use crate::entry_store::{
    AddError, Entry, EntryId, MAX_ENCODED_BYTES, copy_pieces, decode, encode,
};
use crate::platform::{Entropy, NoEntropy};

/// The vault's own record ids; entries start at `entry_store::FIRST_ENTRY_ID`.
pub const HEADER_ID: u32 = 0;
/// The header's record is written last whenever a vault file is written afresh, so a file with
/// one is complete. It holds the header behind the file's generation ([`encode_header_record`]):
/// of two complete files, the higher generation is the vault.
pub const HEADER_RECORD_BYTES: usize = GENERATION_BYTES + HEADER_BYTES;
const GENERATION_BYTES: usize = 4;
/// The record counting wrong PINs since the last right one.
pub const PIN_FAILURES_ID: u32 = 1;
/// The record counting wrong passphrases since the last right one: each costs the same growing
/// wait as a wrong PIN ([`failure_wait_micros`]), but never turns the passphrase off.
pub const PASSPHRASE_FAILURES_ID: u32 = 2;
/// Wrong PINs in a row after which the PIN no longer opens a vault that has a passphrase to fall
/// back on. A vault with only a PIN keeps it, behind [`failure_wait_micros`].
pub const MAX_PIN_FAILURES: u8 = 10;
/// Wrong PINs in a row that cost no wait.
pub const FREE_PIN_TRIES: u8 = 2;
const FIRST_PIN_WAIT_MICROS: u64 = 2_000_000;
const LONGEST_PIN_WAIT_MICROS: u64 = 3_600_000_000;
/// The shortest passphrase [`create`] and [`Header::with_passphrase`] accept.
pub const MIN_PASSPHRASE_BYTES: usize = 12;
/// Presses in a PIN.
pub const PIN_LENGTH: usize = 8;
/// What a PIN is made of: the letters printed beside the device's four keys, in the order of
/// `quick_menu::Key` (up, down, select, back). On the console a PIN is typed as these letters.
pub const PIN_SYMBOLS: [u8; 4] = *b"ABXY";

const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 24;
const TAG_BYTES: usize = 16;
const SALT_BYTES: usize = 16;
/// A sealed vault key: nonce, key, tag.
const WRAPPED_BYTES: usize = NONCE_BYTES + KEY_BYTES + TAG_BYTES;
/// A key slot: salt, then the sealed vault key.
const SLOT_BYTES: usize = SALT_BYTES + WRAPPED_BYTES;
const FORMAT_VERSION: u8 = 2;
/// Bytes of an encoded [`Header`]: version, memory, iterations, which secrets there are, two
/// slots, and the key for a vault with neither.
pub const HEADER_BYTES: usize = 1 + 4 + 4 + 1 + 2 * SLOT_BYTES + KEY_BYTES;
/// What sealing adds to an encoded entry: the nonce in front, the tag behind.
pub const SEAL_OVERHEAD: usize = NONCE_BYTES + TAG_BYTES;
/// The longest sealed entry.
pub const MAX_SEALED_BYTES: usize = MAX_ENCODED_BYTES + SEAL_OVERHEAD;

const PASSPHRASE_CONTEXT: &[u8] = b"pass_man vault key under passphrase v1";
const PIN_CONTEXT: &[u8] = b"pass_man vault key under PIN v1";
const ENTRY_CONTEXT: &[u8] = b"pass_man entry v1";

/// How much work Argon2id does per secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfCost {
    /// Memory in KiB: the number of [`Block`]s the caller lends.
    pub memory_kib: u32,
    /// Passes over that memory.
    pub iterations: u32,
}

/// The key every entry is sealed with. Zeroed when dropped.
pub struct Key([u8; KEY_BYTES]);

/// The vault's description: the Argon2id cost and the key slots. With neither secret set, the key
/// itself is kept in it, unprotected.
#[derive(Clone, PartialEq, Eq)]
pub struct Header {
    cost: KdfCost,
    passphrase: Option<Slot>,
    pin: Option<Slot>,
    /// The vault key in the clear: present exactly when neither secret is.
    unprotected: Option<[u8; KEY_BYTES]>,
}

/// One sealed copy of the vault key, and the salt its sealing key was derived with.
#[derive(Clone, PartialEq, Eq)]
struct Slot {
    salt: [u8; SALT_BYTES],
    wrapped: [u8; WRAPPED_BYTES],
}

/// Argon2id's cost and the memory lent for it.
struct Kdf<'memory> {
    cost: KdfCost,
    memory: &'memory mut [Block],
}

/// Which secret a slot answers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Secret {
    Passphrase,
    Pin,
}

/// Why a vault operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The passphrase or PIN is wrong (or the slot was tampered with: the two can't be told apart).
    WrongSecret,
    /// The vault has no PIN (never set, removed, or turned off after wrong ones).
    PinDisabled,
    /// The vault has no passphrase.
    NoPassphrase,
    /// Dropping the PIN would leave no secret, which needs the open key ([`Header::with_pin`]).
    LastSecret,
    /// The passphrase is shorter than [`MIN_PASSPHRASE_BYTES`].
    PassphraseTooShort,
    /// The PIN is empty.
    EmptyPin,
    /// Stored bytes are not a header, or a sealed entry fails its check (tampered or damaged).
    Corrupt,
    /// The cost is out of Argon2's range or more than the memory lent.
    BadCost,
    /// The output buffer is too short.
    BufferTooSmall,
    /// The entry itself was refused (a field too long, say).
    Entry(AddError),
    /// No randomness for a key, salt or nonce: nothing was made.
    NoEntropy,
}

impl KdfCost {
    /// The device's setting: 8 MiB, three passes. Its time on hardware is unmeasured; the cost is
    /// stored in the header, so a vault keeps working if this changes.
    pub const DEVICE: Self = Self {
        memory_kib: 8 * 1024,
        iterations: 3,
    };
}

/// Makes a vault: a fresh vault key, sealed under each secret given. With neither, the vault opens
/// without one: its key is kept in the header in the clear.
///
/// # Errors
/// [`Error::PassphraseTooShort`], [`Error::EmptyPin`], [`Error::NoEntropy`], or
/// [`Error::BadCost`] if `memory` holds fewer blocks than `cost` asks for.
pub fn create(
    passphrase: Option<&[u8]>,
    pin: Option<&[u8]>,
    cost: KdfCost,
    entropy: &mut impl Entropy,
    memory: &mut [Block],
) -> Result<(Header, Key), Error> {
    let mut key = Key([0; KEY_BYTES]);
    entropy.fill(&mut key.0)?;
    let header = Header {
        cost,
        passphrase: None,
        pin: None,
        unprotected: Some(key.0),
    }
    .with_passphrase(&key, passphrase, entropy, memory)?
    .with_pin(&key, pin, entropy, memory)?;
    Ok((header, key))
}

/// How long to wait before the next PIN or passphrase after `failures` wrong ones in a row: nothing
/// after the first [`FREE_PIN_TRIES`], then 2 s, doubling with each further wrong one, up to an
/// hour.
pub fn failure_wait_micros(failures: u8) -> u64 {
    let Some(extra) = failures.checked_sub(FREE_PIN_TRIES) else {
        return 0;
    };
    let doubling = 1_u64.checked_shl(u32::from(extra)).unwrap_or(u64::MAX);
    FIRST_PIN_WAIT_MICROS
        .saturating_mul(doubling)
        .min(LONGEST_PIN_WAIT_MICROS)
}

impl Header {
    /// Opens the vault with the recovery passphrase.
    ///
    /// # Errors
    /// [`Error::NoPassphrase`], [`Error::WrongSecret`], or [`Error::BadCost`].
    pub fn unlock_with_passphrase(
        &self,
        passphrase: &[u8],
        memory: &mut [Block],
    ) -> Result<Key, Error> {
        let slot = self.passphrase.as_ref().ok_or(Error::NoPassphrase)?;
        slot.open(Secret::Passphrase, passphrase, self.kdf(memory))
    }

    /// Opens the vault with the PIN. The caller has already recorded this attempt as a failure,
    /// and clears that record only when this succeeds (see [`MAX_PIN_FAILURES`]).
    ///
    /// # Errors
    /// [`Error::PinDisabled`], [`Error::WrongSecret`], or [`Error::BadCost`].
    pub fn unlock_with_pin(&self, pin: &[u8], memory: &mut [Block]) -> Result<Key, Error> {
        let slot = self.pin.as_ref().ok_or(Error::PinDisabled)?;
        slot.open(Secret::Pin, pin, self.kdf(memory))
    }

    /// The key of a vault with neither secret; `None` if it has one.
    pub fn unlock_unprotected(&self) -> Option<Key> {
        self.unprotected.map(Key)
    }

    /// Whether the PIN opens the vault.
    pub fn has_pin(&self) -> bool {
        self.pin.is_some()
    }

    /// Whether the passphrase opens the vault.
    pub fn has_passphrase(&self) -> bool {
        self.passphrase.is_some()
    }

    /// The header with the PIN's copy of the key dropped, for after too many wrong PINs.
    ///
    /// # Errors
    /// [`Error::LastSecret`] if there is no passphrase to fall back on.
    pub fn without_pin(&self) -> Result<Self, Error> {
        if self.passphrase.is_none() {
            return Err(Error::LastSecret);
        }
        let mut header = self.clone();
        header.pin = None;
        Ok(header)
    }

    /// The header with the key (open, so the caller knows it) sealed under `pin`, or with no PIN
    /// for `None`.
    ///
    /// # Errors
    /// [`Error::EmptyPin`], [`Error::NoEntropy`] or [`Error::BadCost`].
    pub fn with_pin(
        &self,
        key: &Key,
        pin: Option<&[u8]>,
        entropy: &mut impl Entropy,
        memory: &mut [Block],
    ) -> Result<Self, Error> {
        let slot = match pin {
            Some([]) => return Err(Error::EmptyPin),
            Some(pin) => Some(Slot::seal(
                key,
                Secret::Pin,
                pin,
                self.kdf(memory),
                entropy,
            )?),
            None => None,
        };
        let mut header = self.clone();
        header.pin = slot;
        Ok(header.keeping_key_when_unprotected(key))
    }

    /// The header with the key sealed under `passphrase`, or with no passphrase for `None`.
    ///
    /// # Errors
    /// [`Error::PassphraseTooShort`], [`Error::NoEntropy`] or [`Error::BadCost`].
    pub fn with_passphrase(
        &self,
        key: &Key,
        passphrase: Option<&[u8]>,
        entropy: &mut impl Entropy,
        memory: &mut [Block],
    ) -> Result<Self, Error> {
        let slot = match passphrase {
            Some(passphrase) => {
                check_passphrase(passphrase)?;
                let kdf = self.kdf(memory);
                Some(Slot::seal(
                    key,
                    Secret::Passphrase,
                    passphrase,
                    kdf,
                    entropy,
                )?)
            }
            None => None,
        };
        let mut header = self.clone();
        header.passphrase = slot;
        Ok(header.keeping_key_when_unprotected(key))
    }

    /// Keeps the key in the clear exactly when no secret protects it.
    fn keeping_key_when_unprotected(mut self, key: &Key) -> Self {
        self.unprotected = (self.passphrase.is_none() && self.pin.is_none()).then_some(key.0);
        self
    }

    fn kdf<'memory>(&self, memory: &'memory mut [Block]) -> Kdf<'memory> {
        Kdf {
            cost: self.cost,
            memory,
        }
    }

    /// The header's stored form.
    pub fn encode(&self) -> [u8; HEADER_BYTES] {
        let mut out = [0_u8; HEADER_BYTES];
        let flags = [u8::from(self.passphrase.is_some()) | (u8::from(self.pin.is_some()) << 1)];
        let passphrase = Slot::bytes(self.passphrase.as_ref());
        let pin = Slot::bytes(self.pin.as_ref());
        let unprotected = self.unprotected.unwrap_or([0; KEY_BYTES]);
        let pieces: [&[u8]; 7] = [
            &[FORMAT_VERSION],
            &self.cost.memory_kib.to_le_bytes(),
            &self.cost.iterations.to_le_bytes(),
            &flags,
            &passphrase,
            &pin,
            &unprotected,
        ];
        copy_pieces(&mut out, &pieces);
        out
    }

    /// Reads a header's stored form.
    ///
    /// # Errors
    /// [`Error::Corrupt`] if `bytes` are not one.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let bytes: &[u8; HEADER_BYTES] = bytes.try_into().map_err(|_| Error::Corrupt)?;
        let (&[version], rest) = bytes.split_first_chunk::<1>().ok_or(Error::Corrupt)?;
        let (memory, rest) = rest.split_first_chunk::<4>().ok_or(Error::Corrupt)?;
        let (iterations, rest) = rest.split_first_chunk::<4>().ok_or(Error::Corrupt)?;
        let (&[flags], rest) = rest.split_first_chunk::<1>().ok_or(Error::Corrupt)?;
        let (passphrase, rest) = Slot::decode(rest)?;
        let (pin, rest) = Slot::decode(rest)?;
        let unprotected = rest.first_chunk::<KEY_BYTES>().ok_or(Error::Corrupt)?;
        let (passphrase, pin, unprotected) = match (version, flags) {
            (FORMAT_VERSION, 0b00) => (None, None, Some(*unprotected)),
            (FORMAT_VERSION, 0b01) => (Some(passphrase), None, None),
            (FORMAT_VERSION, 0b10) => (None, Some(pin), None),
            (FORMAT_VERSION, 0b11) => (Some(passphrase), Some(pin), None),
            _ => return Err(Error::Corrupt),
        };
        let cost = KdfCost {
            memory_kib: u32::from_le_bytes(*memory),
            iterations: u32::from_le_bytes(*iterations),
        };
        Ok(Self {
            cost,
            passphrase,
            pin,
            unprotected,
        })
    }
}

impl Drop for Header {
    fn drop(&mut self) {
        if let Some(key) = self.unprotected.as_mut() {
            key.zeroize();
        }
    }
}

impl Slot {
    /// A slot's stored form; zeros for none.
    fn bytes(slot: Option<&Self>) -> [u8; SLOT_BYTES] {
        let mut out = [0_u8; SLOT_BYTES];
        if let Some(slot) = slot {
            copy_pieces(&mut out, &[&slot.salt, &slot.wrapped]);
        }
        out
    }

    /// Seals `key` under the key `secret` derives with a fresh salt.
    fn seal(
        key: &Key,
        kind: Secret,
        secret: &[u8],
        kdf: Kdf<'_>,
        entropy: &mut impl Entropy,
    ) -> Result<Self, Error> {
        let mut salt = [0_u8; SALT_BYTES];
        entropy.fill(&mut salt)?;
        let sealing_key = kdf.derive(secret, &salt)?;
        let mut wrapped = [0_u8; WRAPPED_BYTES];
        seal_into(&sealing_key, kind.context(), &key.0, entropy, &mut wrapped)?;
        Ok(Self { salt, wrapped })
    }

    /// The vault key, if `secret` is the one this slot was sealed under.
    fn open(&self, kind: Secret, secret: &[u8], kdf: Kdf<'_>) -> Result<Key, Error> {
        let sealing_key = kdf.derive(secret, &self.salt)?;
        let mut sealed = self.wrapped;
        let opened = open_in_place(&sealing_key, kind.context(), &mut sealed)
            .map_err(|_| Error::WrongSecret)?;
        let mut key = Key([0; KEY_BYTES]);
        key.0
            .copy_from_slice(opened.get(..KEY_BYTES).ok_or(Error::Corrupt)?);
        sealed.zeroize();
        Ok(key)
    }

    fn decode(bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        let (salt, rest) = bytes
            .split_first_chunk::<SALT_BYTES>()
            .ok_or(Error::Corrupt)?;
        let (wrapped, rest) = rest
            .split_first_chunk::<WRAPPED_BYTES>()
            .ok_or(Error::Corrupt)?;
        let slot = Self {
            salt: *salt,
            wrapped: *wrapped,
        };
        Ok((slot, rest))
    }
}

impl Secret {
    const fn context(self) -> &'static [u8] {
        match self {
            Self::Passphrase => PASSPHRASE_CONTEXT,
            Self::Pin => PIN_CONTEXT,
        }
    }
}

/// Seals `entry` under `key` and `id` into the start of `out`: nonce, ciphertext, tag. Returns how
/// many bytes that took (at most [`MAX_SEALED_BYTES`]).
///
/// # Errors
/// [`Error::Entry`] if the entry is refused, [`Error::BufferTooSmall`] if `out` is short.
pub fn seal_entry(
    key: &Key,
    id: EntryId,
    entry: &Entry<'_>,
    entropy: &mut impl Entropy,
    out: &mut [u8],
) -> Result<usize, Error> {
    let body = out.get_mut(NONCE_BYTES..).ok_or(Error::BufferTooSmall)?;
    let length = encode(entry, body).map_err(|error| match error {
        AddError::StoreFull => Error::BufferTooSmall,
        refused @ (AddError::EmptyName
        | AddError::NameTooLong
        | AddError::UsernameTooLong
        | AddError::PasswordTooLong
        | AddError::TextTooLong
        | AddError::NoSuchEntry
        | AddError::OutOfIds) => Error::Entry(refused),
    })?;
    let sealed_length = NONCE_BYTES.saturating_add(length).saturating_add(TAG_BYTES);
    let sealed = out.get_mut(..sealed_length).ok_or(Error::BufferTooSmall)?;
    seal_in_place(&key.0, &entry_context(id), entropy, sealed)?;
    Ok(sealed_length)
}

/// Opens an entry [`seal_entry`] sealed under `key` and `id`, decrypting `sealed` in place.
///
/// # Errors
/// [`Error::Corrupt`] if it was sealed under another key or id, or changed since.
pub fn open_entry<'sealed>(
    key: &Key,
    id: EntryId,
    sealed: &'sealed mut [u8],
) -> Result<Entry<'sealed>, Error> {
    let plain = open_in_place(&key.0, &entry_context(id), sealed)?;
    decode(plain).ok_or(Error::Corrupt)
}

/// The header record's stored form: the vault file's generation, then the header.
pub fn encode_header_record(generation: u32, header: &Header) -> [u8; HEADER_RECORD_BYTES] {
    let mut out = [0_u8; HEADER_RECORD_BYTES];
    copy_pieces(&mut out, &[&generation.to_le_bytes(), &header.encode()]);
    out
}

/// Reads a header record: the generation and the header. A record from before generations (a
/// bare header) is generation 0.
///
/// # Errors
/// [`Error::Corrupt`] if `bytes` are neither form.
pub fn decode_header_record(bytes: &[u8]) -> Result<(u32, Header), Error> {
    if bytes.len() == HEADER_BYTES {
        return Ok((0, Header::decode(bytes)?));
    }
    let (generation, header) = bytes
        .split_first_chunk::<GENERATION_BYTES>()
        .ok_or(Error::Corrupt)?;
    Ok((u32::from_le_bytes(*generation), Header::decode(header)?))
}

/// A failure record's stored form (wrong PINs or wrong passphrases).
pub const fn encode_failures(failures: u8) -> [u8; 1] {
    [failures]
}

/// Reads a failure record; anything unreadable counts as [`MAX_PIN_FAILURES`].
pub fn decode_failures(bytes: &[u8]) -> u8 {
    match bytes {
        [failures] => *failures,
        _ => MAX_PIN_FAILURES,
    }
}

fn check_passphrase(passphrase: &[u8]) -> Result<(), Error> {
    if passphrase.len() < MIN_PASSPHRASE_BYTES {
        return Err(Error::PassphraseTooShort);
    }
    Ok(())
}

impl From<NoEntropy> for Error {
    fn from(_: NoEntropy) -> Self {
        Self::NoEntropy
    }
}

impl Kdf<'_> {
    /// The key Argon2id derives from `secret` and `salt`, zeroed when dropped. The memory is zeroed
    /// afterwards too: it holds values derived from the secret.
    fn derive(
        self,
        secret: &[u8],
        salt: &[u8; SALT_BYTES],
    ) -> Result<Zeroizing<[u8; KEY_BYTES]>, Error> {
        let blocks = usize::try_from(self.cost.memory_kib).map_err(|_| Error::BadCost)?;
        let memory = self.memory.get_mut(..blocks).ok_or(Error::BadCost)?;
        let params = Params::new(
            self.cost.memory_kib,
            self.cost.iterations,
            1,
            Some(KEY_BYTES),
        )
        .map_err(|_| Error::BadCost)?;
        let mut key = Zeroizing::new([0_u8; KEY_BYTES]);
        let result = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(secret, salt, key.as_mut_slice(), &mut *memory);
        memory.iter_mut().for_each(|block| *block = Block::new());
        result.map_err(|_| Error::BadCost)?;
        Ok(key)
    }
}

/// The associated data binding a sealed entry to its id.
fn entry_context(id: EntryId) -> [u8; ENTRY_CONTEXT.len() + 4] {
    let mut context = [0_u8; ENTRY_CONTEXT.len() + 4];
    let (text, number) = context.split_at_mut(ENTRY_CONTEXT.len());
    text.copy_from_slice(ENTRY_CONTEXT);
    number.copy_from_slice(&id.0.to_le_bytes());
    context
}

/// Copies `plain` into `out` behind a nonce and seals it there; `out` is exactly nonce, plaintext
/// and tag long.
fn seal_into(
    key: &[u8; KEY_BYTES],
    context: &[u8],
    plain: &[u8],
    entropy: &mut impl Entropy,
    out: &mut [u8],
) -> Result<(), Error> {
    let body = out
        .get_mut(NONCE_BYTES..NONCE_BYTES.saturating_add(plain.len()))
        .ok_or(Error::BufferTooSmall)?;
    body.copy_from_slice(plain);
    seal_in_place(key, context, entropy, out)
}

/// Seals `buffer` (nonce space, plaintext, tag space) in place under `key`, with a fresh nonce.
fn seal_in_place(
    key: &[u8; KEY_BYTES],
    context: &[u8],
    entropy: &mut impl Entropy,
    buffer: &mut [u8],
) -> Result<(), Error> {
    let (nonce, rest) = buffer
        .split_first_chunk_mut::<NONCE_BYTES>()
        .ok_or(Error::BufferTooSmall)?;
    let (body, tag) = rest
        .split_last_chunk_mut::<TAG_BYTES>()
        .ok_or(Error::BufferTooSmall)?;
    entropy.fill(nonce)?;
    let cipher = XChaCha20Poly1305::new(key.into());
    let made = cipher
        .encrypt_inout_detached(&XNonce::from(*nonce), context, body.into())
        .map_err(|_| Error::BufferTooSmall)?;
    tag.copy_from_slice(&made);
    Ok(())
}

/// Checks and decrypts `buffer` (nonce, ciphertext, tag) in place; returns the plaintext.
fn open_in_place<'buffer>(
    key: &[u8; KEY_BYTES],
    context: &[u8],
    buffer: &'buffer mut [u8],
) -> Result<&'buffer [u8], Error> {
    let (nonce, rest) = buffer
        .split_first_chunk_mut::<NONCE_BYTES>()
        .ok_or(Error::Corrupt)?;
    let (body, tag) = rest
        .split_last_chunk_mut::<TAG_BYTES>()
        .ok_or(Error::Corrupt)?;
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt_inout_detached(&XNonce::from(*nonce), context, body.into(), &(*tag).into())
        .map_err(|_| Error::Corrupt)?;
    Ok(body)
}

impl Key {
    /// Copies the key: for the caller that keeps it while the vault is open.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self(self.0)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Never shows the key.
impl core::fmt::Debug for Key {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str("Key(..)")
    }
}

/// Shows the cost and which slots there are, never their contents.
impl core::fmt::Debug for Header {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("Header")
            .field("cost", &self.cost)
            .field("has_pin", &self.pin.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::entry_store::EXAMPLES;
    use std::vec;
    use std::vec::Vec;

    /// Not random: a counter, so tests repeat exactly.
    struct Counter(u8);

    impl Entropy for Counter {
        fn fill(&mut self, buffer: &mut [u8]) -> Result<(), NoEntropy> {
            for byte in buffer {
                self.0 = self.0.wrapping_add(1);
                *byte = self.0;
            }
            Ok(())
        }
    }

    struct Broken;

    impl Entropy for Broken {
        fn fill(&mut self, _buffer: &mut [u8]) -> Result<(), NoEntropy> {
            Err(NoEntropy)
        }
    }

    #[test]
    fn without_randomness_nothing_is_made() {
        let refused = create(None, None, CHEAP, &mut Broken, &mut memory());
        assert_eq!(refused.unwrap_err(), Error::NoEntropy);
        let (_, key) = made();
        let sealed = seal_entry(&key, EntryId(16), &EXAMPLES[0], &mut Broken, &mut [0; 128]);
        assert_eq!(sealed, Err(Error::NoEntropy));
    }

    const CHEAP: KdfCost = KdfCost {
        memory_kib: 8,
        iterations: 1,
    };

    fn memory() -> Vec<Block> {
        vec![Block::new(); 8]
    }

    fn made() -> (Header, Key) {
        create(
            Some(b"correct horse battery"),
            Some(b"ABXYABXYAB"),
            CHEAP,
            &mut Counter(0),
            &mut memory(),
        )
        .unwrap()
    }

    #[test]
    fn either_secret_opens_the_same_key_and_wrong_ones_do_not() {
        let (header, key) = made();
        let mut memory = memory();
        let by_passphrase = header
            .unlock_with_passphrase(b"correct horse battery", &mut memory)
            .unwrap();
        let by_pin = header.unlock_with_pin(b"ABXYABXYAB", &mut memory).unwrap();
        assert_eq!(by_passphrase.0, key.0);
        assert_eq!(by_pin.0, key.0);
        assert_eq!(
            header
                .unlock_with_pin(b"ABXYABXYAX", &mut memory)
                .unwrap_err(),
            Error::WrongSecret
        );
        assert_eq!(
            header
                .unlock_with_passphrase(b"ABXYABXYAB", &mut memory)
                .unwrap_err(),
            Error::WrongSecret,
            "the PIN does not open the passphrase's slot"
        );
    }

    #[test]
    fn the_header_round_trips_and_dropping_the_pin_disables_it() {
        let (header, _) = made();
        assert_eq!(Header::decode(&header.encode()).unwrap(), header);
        let no_pin = header.without_pin().unwrap();
        let decoded = Header::decode(&no_pin.encode()).unwrap();
        assert!(!decoded.has_pin());
        assert_eq!(
            decoded
                .unlock_with_pin(b"ABXYABXYAB", &mut memory())
                .unwrap_err(),
            Error::PinDisabled
        );
        assert!(
            decoded
                .unlock_with_passphrase(b"correct horse battery", &mut memory())
                .is_ok()
        );
    }

    #[test]
    fn a_damaged_header_is_corrupt_or_does_not_open() {
        let (header, _) = made();
        let mut bytes = header.encode();
        assert_eq!(Header::decode(&bytes[1..]).unwrap_err(), Error::Corrupt);
        bytes[9] = 4;
        assert_eq!(
            Header::decode(&bytes).unwrap_err(),
            Error::Corrupt,
            "unknown secrets"
        );
        bytes[9] = 3;
        bytes[HEADER_BYTES - 1 - KEY_BYTES] ^= 1;
        let damaged = Header::decode(&bytes).unwrap();
        assert_eq!(
            damaged
                .unlock_with_pin(b"ABXYABXYAB", &mut memory())
                .unwrap_err(),
            Error::WrongSecret
        );
    }

    #[test]
    fn a_new_pin_or_passphrase_replaces_the_old_one() {
        let (header, key) = made();
        let mut memory = memory();
        let changed = header
            .with_pin(&key, Some(b"XXXX"), &mut Counter(50), &mut memory)
            .unwrap()
            .with_passphrase(
                &key,
                Some(b"a much longer phrase"),
                &mut Counter(90),
                &mut memory,
            )
            .unwrap();
        assert!(changed.unlock_with_pin(b"ABXYABXYAB", &mut memory).is_err());
        assert_eq!(
            changed.unlock_with_pin(b"XXXX", &mut memory).unwrap().0,
            key.0
        );
        assert!(
            changed
                .unlock_with_passphrase(b"a much longer phrase", &mut memory)
                .is_ok()
        );
    }

    #[test]
    fn weak_secrets_and_too_little_memory_are_refused() {
        let mut memory = memory();
        let short = create(Some(b"short"), None, CHEAP, &mut Counter(0), &mut memory);
        assert_eq!(short.unwrap_err(), Error::PassphraseTooShort);
        let empty_pin = create(None, Some(b""), CHEAP, &mut Counter(0), &mut memory);
        assert_eq!(empty_pin.unwrap_err(), Error::EmptyPin);
        let big = KdfCost {
            memory_kib: 16,
            iterations: 1,
        };
        let starved = create(None, Some(b"A"), big, &mut Counter(0), &mut memory);
        assert_eq!(starved.unwrap_err(), Error::BadCost);
    }

    /// Opens a copy of `sealed` under `key` and `id`.
    fn open_copy(key: &Key, id: u32, sealed: &[u8]) -> Result<Entry<'static>, Error> {
        let copy: &'static mut [u8] = sealed.to_vec().leak();
        open_entry(key, EntryId(id), copy)
    }

    #[test]
    fn entries_seal_and_open_only_under_their_own_key_and_id() {
        let (_, key) = made();
        let other = create(None, Some(b"B"), CHEAP, &mut Counter(200), &mut memory());
        let (_, other_key) = other.unwrap();
        for entry in &EXAMPLES {
            let mut buffer = vec![0_u8; 256];
            let length =
                seal_entry(&key, EntryId(20), entry, &mut Counter(7), &mut buffer).unwrap();
            let sealed = &buffer[..length];
            assert_eq!(open_copy(&key, 20, sealed), Ok(*entry));
            assert_eq!(open_copy(&key, 21, sealed), Err(Error::Corrupt), "moved");
            assert_eq!(
                open_copy(&other_key, 20, sealed),
                Err(Error::Corrupt),
                "foreign"
            );
            let mut flipped = sealed.to_vec();
            flipped[30] ^= 1;
            assert_eq!(
                open_copy(&key, 20, &flipped),
                Err(Error::Corrupt),
                "flipped"
            );
        }
    }

    #[test]
    fn sealing_hides_the_entry_and_uses_a_fresh_nonce_each_time() {
        let (_, key) = made();
        let mut entropy = Counter(9);
        let mut first = vec![0_u8; 128];
        let mut second = vec![0_u8; 128];
        let length = seal_entry(&key, EntryId(16), &EXAMPLES[0], &mut entropy, &mut first).unwrap();
        seal_entry(&key, EntryId(16), &EXAMPLES[0], &mut entropy, &mut second).unwrap();
        assert_ne!(first[..length], second[..length]);
        assert!(!first.windows(5).any(|window| window == b"world"));
        assert_eq!(
            length,
            encode(&EXAMPLES[0], &mut [0; 64]).unwrap() + SEAL_OVERHEAD
        );
        assert_eq!(
            seal_entry(&key, EntryId(16), &EXAMPLES[0], &mut entropy, &mut [0; 40]),
            Err(Error::BufferTooSmall)
        );
    }

    #[test]
    fn either_secret_may_be_left_out() {
        let mut memory = memory();
        let (pin_only, key) =
            create(None, Some(b"AB"), CHEAP, &mut Counter(3), &mut memory).unwrap();
        assert!(pin_only.has_pin() && !pin_only.has_passphrase());
        assert_eq!(
            pin_only.unlock_with_pin(b"AB", &mut memory).unwrap().0,
            key.0
        );
        assert_eq!(
            pin_only
                .unlock_with_passphrase(b"anything at all", &mut memory)
                .unwrap_err(),
            Error::NoPassphrase
        );
        assert_eq!(pin_only.without_pin().unwrap_err(), Error::LastSecret);
        assert!(pin_only.unlock_unprotected().is_none());
        let phrase = Some(&b"a passphrase only"[..]);
        let (phrase_only, _) = create(phrase, None, CHEAP, &mut Counter(4), &mut memory).unwrap();
        assert_eq!(
            phrase_only.unlock_with_pin(b"AB", &mut memory).unwrap_err(),
            Error::PinDisabled
        );
        assert_eq!(Header::decode(&phrase_only.encode()).unwrap(), phrase_only);
    }

    #[test]
    fn with_neither_secret_the_key_is_kept_in_the_clear_until_one_is_set() {
        let mut memory = memory();
        let (open, key) = create(None, None, CHEAP, &mut Counter(5), &mut memory).unwrap();
        let stored = open.encode();
        assert!(stored.windows(KEY_BYTES).any(|window| window == key.0));
        let decoded = Header::decode(&stored).unwrap();
        assert_eq!(decoded.unlock_unprotected().unwrap().0, key.0);
        let protected = decoded
            .with_pin(&key, Some(b"XYXY"), &mut Counter(6), &mut memory)
            .unwrap();
        assert!(protected.unlock_unprotected().is_none());
        assert!(
            !protected
                .encode()
                .windows(KEY_BYTES)
                .any(|window| window == key.0)
        );
        let opened_again = protected
            .with_pin(&key, None, &mut Counter(7), &mut memory)
            .unwrap();
        assert_eq!(opened_again.unlock_unprotected().unwrap().0, key.0);
    }

    #[test]
    fn wrong_pins_cost_a_growing_wait_after_the_first_two() {
        let seconds = |failures| failure_wait_micros(failures) / 1_000_000;
        assert_eq!(
            [seconds(0), seconds(1), seconds(2), seconds(3), seconds(4)],
            [0, 0, 2, 4, 8]
        );
        assert_eq!(seconds(13), 3600);
        assert_eq!(seconds(u8::MAX), 3600);
    }

    #[test]
    fn header_records_carry_a_generation_and_old_bare_headers_are_generation_0() {
        let (header, _key) = create(None, None, CHEAP, &mut Counter(0), &mut memory()).unwrap();
        let record = encode_header_record(7, &header);
        assert_eq!(decode_header_record(&record), Ok((7, header.clone())));
        assert_eq!(decode_header_record(&header.encode()), Ok((0, header)));
        assert_eq!(decode_header_record(&record[1..]), Err(Error::Corrupt));
        assert_eq!(decode_header_record(&[]), Err(Error::Corrupt));
    }

    #[test]
    fn unreadable_pin_failure_records_count_as_the_limit() {
        assert_eq!(decode_failures(&encode_failures(3)), 3);
        assert_eq!(decode_failures(&[]), MAX_PIN_FAILURES);
        assert_eq!(decode_failures(&[1, 2]), MAX_PIN_FAILURES);
    }
}
