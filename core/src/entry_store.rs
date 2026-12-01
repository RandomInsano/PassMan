//! The password entries held in memory, packed into one fixed buffer and read through borrowed views.
//!
//! Each entry is a record of three little-endian 16-bit lengths (name, username, password) followed
//! by the three fields, so short entries take little room and the store needs no per-entry capacity. Fields are
//! bounded by the `MAX_*_BYTES` constants; an entry that doesn't fit is refused, never cut down. The
//! buffer is zeroed when the store is dropped.
//!
//! Until the encrypted vault on storage exists, the firmware fills the store with [`EXAMPLES`].

use zeroize::Zeroize;

/// Longest entry name, in bytes.
pub const MAX_NAME_BYTES: usize = 32;
/// Longest username, in bytes.
pub const MAX_USERNAME_BYTES: usize = 1024;
/// Longest password, in bytes.
pub const MAX_PASSWORD_BYTES: usize = 1024;

/// Bytes of one field length in a record header.
const LENGTH_BYTES: usize = 2;
/// Bytes before each record's fields: one length per field.
const HEADER_BYTES: usize = 3 * LENGTH_BYTES;

/// Made-up entries to try the menu with before there is a vault. None of them is a real account.
pub const EXAMPLES: [Entry<'static>; 3] = [
    Entry {
        name: "Example",
        username: "hello",
        password: "world",
    },
    Entry {
        name: "Mail",
        username: "hello@example.com",
        password: "correct-horse-battery-staple",
    },
    Entry {
        name: "Home router",
        username: "admin",
        password: "not-a-real-password",
    },
];

/// Why an entry was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddError {
    /// Every entry needs a name to be picked by.
    EmptyName,
    /// The name is longer than [`MAX_NAME_BYTES`].
    NameTooLong,
    /// The username is longer than [`MAX_USERNAME_BYTES`].
    UsernameTooLong,
    /// The password is longer than [`MAX_PASSWORD_BYTES`].
    PasswordTooLong,
    /// The store has no room left for the record.
    StoreFull,
}

/// One entry, borrowed from the store (or a constant, as in [`EXAMPLES`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Entry<'text> {
    /// What the entry is for, as shown in the menu.
    pub name: &'text str,
    /// The account's username.
    pub username: &'text str,
    /// The secret.
    pub password: &'text str,
}

/// Entries packed into `BYTES` bytes.
pub struct EntryStore<const BYTES: usize> {
    bytes: [u8; BYTES],
    used: usize,
    count: usize,
}

/// The store's entries in the order they were added.
#[derive(Debug, Clone)]
pub struct Entries<'store> {
    rest: &'store [u8],
}

impl<const BYTES: usize> EntryStore<BYTES> {
    /// An empty store.
    pub const fn new() -> Self {
        Self {
            bytes: [0; BYTES],
            used: 0,
            count: 0,
        }
    }

    /// Adds `entry` after the others.
    ///
    /// # Errors
    /// An [`AddError`] names the field that is empty or too long, or says the store is full; the
    /// store is unchanged.
    pub fn add(&mut self, entry: &Entry<'_>) -> Result<(), AddError> {
        let header = record_header(entry)?;
        let fields = [
            header.as_slice(),
            entry.name.as_bytes(),
            entry.username.as_bytes(),
            entry.password.as_bytes(),
        ];
        let record_bytes = fields.iter().map(|field| field.len()).sum::<usize>();
        let end = self
            .used
            .checked_add(record_bytes)
            .filter(|&end| end <= BYTES)
            .ok_or(AddError::StoreFull)?;
        let record = self
            .bytes
            .get_mut(self.used..end)
            .ok_or(AddError::StoreFull)?;
        copy_fields(record, &fields);
        self.used = end;
        self.count = self.count.saturating_add(1);
        Ok(())
    }

    /// Adds every entry in [`EXAMPLES`].
    ///
    /// # Errors
    /// As [`Self::add`]; entries before the refused one stay added.
    pub fn add_examples(&mut self) -> Result<(), AddError> {
        EXAMPLES.iter().try_for_each(|entry| self.add(entry))
    }

    /// The entry at `index` (0 is the first added), if there is one.
    pub fn get(&self, index: usize) -> Option<Entry<'_>> {
        self.entries().nth(index)
    }

    /// Every entry, first added first.
    pub fn entries(&self) -> Entries<'_> {
        Entries {
            rest: self.bytes.get(..self.used).unwrap_or_default(),
        }
    }

    /// How many entries are stored.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the store has no entries.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

impl<'store> Iterator for Entries<'store> {
    type Item = Entry<'store>;

    fn next(&mut self) -> Option<Entry<'store>> {
        let mut rest = self.rest;
        let lengths = [
            take_length(&mut rest)?,
            take_length(&mut rest)?,
            take_length(&mut rest)?,
        ];
        let [name_length, username_length, password_length] = lengths;
        let entry = Entry {
            name: take_field(&mut rest, name_length)?,
            username: take_field(&mut rest, username_length)?,
            password: take_field(&mut rest, password_length)?,
        };
        self.rest = rest;
        Some(entry)
    }
}

impl<const BYTES: usize> Default for EntryStore<BYTES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const BYTES: usize> Drop for EntryStore<BYTES> {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

impl<const BYTES: usize> core::fmt::Debug for EntryStore<BYTES> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("EntryStore")
            .field("count", &self.count)
            .field("used", &self.used)
            .finish_non_exhaustive()
    }
}

/// Shows only the name, so a password never reaches a log.
impl core::fmt::Debug for Entry<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("Entry")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The header of `entry`'s record, after checking every field.
fn record_header(entry: &Entry<'_>) -> Result<[u8; HEADER_BYTES], AddError> {
    if entry.name.is_empty() {
        return Err(AddError::EmptyName);
    }
    let [name_0, name_1] = field_length(entry.name, MAX_NAME_BYTES).ok_or(AddError::NameTooLong)?;
    let [username_0, username_1] =
        field_length(entry.username, MAX_USERNAME_BYTES).ok_or(AddError::UsernameTooLong)?;
    let [password_0, password_1] =
        field_length(entry.password, MAX_PASSWORD_BYTES).ok_or(AddError::PasswordTooLong)?;
    Ok([
        name_0, name_1, username_0, username_1, password_0, password_1,
    ])
}

/// `text`'s length as header bytes, if it is at most `max_bytes`.
fn field_length(text: &str, max_bytes: usize) -> Option<[u8; LENGTH_BYTES]> {
    u16::try_from(text.len())
        .ok()
        .filter(|&length| usize::from(length) <= max_bytes)
        .map(u16::to_le_bytes)
}

/// Splits the next field length off `rest`.
fn take_length(rest: &mut &[u8]) -> Option<u16> {
    let (length, tail) = rest.split_first_chunk::<LENGTH_BYTES>()?;
    *rest = tail;
    Some(u16::from_le_bytes(*length))
}

/// Writes `fields` one after another into `record`, which is exactly their total length.
fn copy_fields(record: &mut [u8], fields: &[&[u8]]) {
    let mut rest = record;
    for field in fields {
        let Some((target, tail)) = rest.split_at_mut_checked(field.len()) else {
            return;
        };
        target.copy_from_slice(field);
        rest = tail;
    }
}

/// Splits the next field of `length` bytes off `rest`. Fields were written from `&str`, so they are
/// valid UTF-8; `None` only if the buffer were corrupted.
fn take_field<'store>(rest: &mut &'store [u8], length: u16) -> Option<&'store str> {
    let (field, tail) = rest.split_at_checked(usize::from(length))?;
    *rest = tail;
    core::str::from_utf8(field).ok()
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::format;
    use std::vec::Vec;

    #[test]
    fn entries_come_back_in_the_order_they_were_added() {
        let mut store = EntryStore::<256>::new();
        store.add_examples().unwrap();
        assert_eq!(store.len(), EXAMPLES.len());
        assert_eq!(store.entries().collect::<Vec<_>>(), EXAMPLES);
        assert_eq!(store.get(0).unwrap().username, "hello");
        assert_eq!(store.get(0).unwrap().password, "world");
        assert_eq!(store.get(EXAMPLES.len()), None);
    }

    #[test]
    fn an_overlong_field_is_refused_and_leaves_the_store_unchanged() {
        let mut store = EntryStore::<256>::new();
        let long = "x".repeat(MAX_PASSWORD_BYTES + 1);
        let entry = |name, username, password| Entry {
            name,
            username,
            password,
        };
        assert_eq!(store.add(&entry("", "u", "p")), Err(AddError::EmptyName));
        assert_eq!(
            store.add(&entry(&long, "u", "p")),
            Err(AddError::NameTooLong)
        );
        assert_eq!(
            store.add(&entry("n", &long, "p")),
            Err(AddError::UsernameTooLong)
        );
        assert_eq!(
            store.add(&entry("n", "u", &long)),
            Err(AddError::PasswordTooLong)
        );
        assert!(store.is_empty());
    }

    #[test]
    fn a_full_store_refuses_the_entry_that_does_not_fit() {
        let mut store = EntryStore::<16>::new();
        let entry = Entry {
            name: "abc",
            username: "de",
            password: "fgh",
        };
        assert_eq!(store.add(&entry), Ok(()));
        assert_eq!(store.add(&entry), Err(AddError::StoreFull));
        assert_eq!(store.entries().collect::<Vec<_>>(), [entry]);
    }

    #[test]
    fn fields_up_to_their_limits_are_kept_whole() {
        let mut store = EntryStore::<4096>::new();
        let name = "n".repeat(MAX_NAME_BYTES);
        let username = "u".repeat(MAX_USERNAME_BYTES);
        let password = "p".repeat(MAX_PASSWORD_BYTES);
        let entry = Entry {
            name: &name,
            username: &username,
            password: &password,
        };
        store.add(&entry).unwrap();
        assert_eq!(store.get(0), Some(entry));
    }

    #[test]
    fn debug_output_never_shows_a_password() {
        let shown = format!("{:?}", EXAMPLES[0]);
        assert!(shown.contains("Example"));
        assert!(!shown.contains("world"));
    }
}
