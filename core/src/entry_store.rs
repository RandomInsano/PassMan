//! The entries held in memory, packed into one fixed buffer and read through borrowed views.
//!
//! An entry is a login (username and password) or a text item: multi-line text to read on screen or
//! type out. Each is encoded as a kind byte, three little-endian 16-bit lengths and three fields
//! (name, username, password; or name, text and an empty field), so short entries take little room
//! and the store needs no per-entry capacity. Fields are bounded by the `MAX_*_BYTES` constants; an
//! entry that doesn't fit is refused, never cut down. The buffer is zeroed when the store is dropped.
//!
//! Each stored record starts with the entry's [`EntryId`], which outlasts edits and is what the
//! vault files the entry under; the store keeps records in order of id. [`encode`] and [`decode`]
//! give an entry's canonical form without the id, which the vault seals. [`EXAMPLES`] are made-up
//! entries for tests and demonstrations.

use zeroize::Zeroize;

/// Longest entry name, in bytes.
pub const MAX_NAME_BYTES: usize = 32;
/// Longest username, in bytes.
pub const MAX_USERNAME_BYTES: usize = 1024;
/// Longest password, in bytes.
pub const MAX_PASSWORD_BYTES: usize = 1024;
/// Longest text item, in bytes.
pub const MAX_TEXT_BYTES: usize = 32 * 1024;

/// Bytes of one field length in a record header.
const LENGTH_BYTES: usize = 2;
/// Fields in every record.
const FIELDS: usize = 3;
/// Bytes before an encoded entry's fields: the kind, then one length per field.
const HEADER_BYTES: usize = 1 + FIELDS * LENGTH_BYTES;
/// Bytes of an entry's id at the start of each stored record.
const ID_BYTES: usize = 4;
/// The longest encoded entry (see [`encode`]): a text item at its limit.
pub const MAX_ENCODED_BYTES: usize = HEADER_BYTES + MAX_NAME_BYTES + MAX_TEXT_BYTES;
/// The first id [`EntryStore::add`] hands out; lower ones are left for the vault's own records.
pub const FIRST_ENTRY_ID: u32 = 16;

/// Made-up entries to try the menu with before there is a vault. None of them is a real account.
pub const EXAMPLES: [Entry<'static>; 5] = [
    Entry::login("Example", "hello", "world"),
    Entry::login("Mail", "hello@example.com", "correct-horse-battery-staple"),
    Entry::login("Home router", "admin", "not-a-real-password"),
    Entry {
        name: "Typing test",
        content: Content::Text(
            "Dear pass_man,\n\tplease type this.\n\nSymbols: !\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~\n",
        ),
    },
    Entry {
        name: "Shopping list",
        content: Content::Text("eggs\nflour\nmilk\n"),
    },
];

/// The two entries of demo mode, shown while there is no vault so the menu can be tried. Made up
/// like [`EXAMPLES`]; the console's `setup` clears them.
pub const DEMO: [Entry<'static>; 2] = [
    Entry::login("Example", "demo@example.com", "not-a-real-password"),
    Entry {
        name: "Demo note",
        content: Content::Text(
            "Hello from pass_man!\n\nOpening a text item and pressing the top right button \
             types all of it into the computer.\n",
        ),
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
    /// The text is longer than [`MAX_TEXT_BYTES`].
    TextTooLong,
    /// The store has no room left for the record.
    StoreFull,
    /// There is no entry at the index given.
    NoSuchEntry,
    /// Every entry id has been used.
    OutOfIds,
}

/// An entry's lasting identity: kept through edits, never reused while the store lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EntryId(pub u32);

/// The kinds of entry, each listed on its own in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A username and password.
    Login,
    /// Multi-line text.
    Text,
}

/// One entry, borrowed from the store (or a constant, as in [`EXAMPLES`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Entry<'text> {
    /// What the entry is for, as shown in the menu.
    pub name: &'text str,
    /// What it holds.
    pub content: Content<'text>,
}

/// What an entry holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Content<'text> {
    /// An account.
    Login {
        /// The account's username.
        username: &'text str,
        /// The secret.
        password: &'text str,
    },
    /// Text of any number of lines (`\n` between them).
    Text(&'text str),
}

/// Bytes from `start` up to `end`.
#[derive(Debug, Clone, Copy)]
struct RecordSpan {
    start: usize,
    end: usize,
}

/// Entries packed into `BYTES` bytes, in order of id.
pub struct EntryStore<const BYTES: usize> {
    bytes: [u8; BYTES],
    used: usize,
    count: usize,
    /// The next id [`Self::add`] hands out, or less (0 when new: a store that starts as all zeros
    /// goes in `.bss` rather than in the firmware image); ids start at [`FIRST_ENTRY_ID`].
    next_id: u32,
}

/// The store's entries with their ids, in order of id.
#[derive(Debug, Clone)]
pub struct Records<'store> {
    rest: &'store [u8],
}

impl<'text> Entry<'text> {
    /// A login entry.
    pub const fn login(name: &'text str, username: &'text str, password: &'text str) -> Self {
        Self {
            name,
            content: Content::Login { username, password },
        }
    }

    /// A text entry.
    pub const fn text(name: &'text str, text: &'text str) -> Self {
        Self {
            name,
            content: Content::Text(text),
        }
    }

    /// Which kind of entry this is.
    pub const fn kind(&self) -> Kind {
        match self.content {
            Content::Login { .. } => Kind::Login,
            Content::Text(_) => Kind::Text,
        }
    }

    /// The fields as stored: name, then the content's two fields.
    const fn fields(&self) -> [&'text str; FIELDS] {
        match self.content {
            Content::Login { username, password } => [self.name, username, password],
            Content::Text(text) => [self.name, text, ""],
        }
    }
}

impl Kind {
    const fn code(self) -> u8 {
        match self {
            Self::Login => 0,
            Self::Text => 1,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Login),
            1 => Some(Self::Text),
            _ => None,
        }
    }

    /// The longest each field after the name may be.
    const fn content_limits(self) -> [(usize, AddError); 2] {
        match self {
            Self::Login => [
                (MAX_USERNAME_BYTES, AddError::UsernameTooLong),
                (MAX_PASSWORD_BYTES, AddError::PasswordTooLong),
            ],
            Self::Text => [
                (MAX_TEXT_BYTES, AddError::TextTooLong),
                (0, AddError::TextTooLong),
            ],
        }
    }
}

impl<const BYTES: usize> EntryStore<BYTES> {
    /// An empty store.
    pub const fn new() -> Self {
        Self {
            bytes: [0; BYTES],
            used: 0,
            count: 0,
            next_id: 0,
        }
    }

    /// Adds `entry` after the others, with a new id.
    ///
    /// # Errors
    /// An [`AddError`] names the field that is empty or too long, or says the store is full; the
    /// store is unchanged.
    pub fn add(&mut self, entry: &Entry<'_>) -> Result<EntryId, AddError> {
        let id = EntryId(self.next_id.max(FIRST_ENTRY_ID));
        let next_id = id.0.checked_add(1).ok_or(AddError::OutOfIds)?;
        let header = record_header(entry)?;
        let id_bytes = id.0.to_le_bytes();
        let pieces = record_pieces(&id_bytes, &header, entry);
        self.splice(self.used, self.used, &pieces)?;
        self.count = self.count.saturating_add(1);
        self.next_id = next_id;
        Ok(id)
    }

    /// Puts `entry` under `id`: in place of the entry with that id, or among the others in order
    /// of id. For loading a store back; later ids from [`Self::add`] follow it.
    ///
    /// # Errors
    /// As [`Self::add`]; the store is unchanged.
    pub fn insert(&mut self, id: EntryId, entry: &Entry<'_>) -> Result<(), AddError> {
        if let Some(index) = self.position_of(id) {
            return self.replace(index, entry);
        }
        let header = record_header(entry)?;
        let next_id = self
            .next_id
            .max(id.0.checked_add(1).ok_or(AddError::OutOfIds)?);
        let at = self
            .spans()
            .find(|(later, _)| *later > id)
            .map_or(self.used, |(_, span)| span.start);
        let id_bytes = id.0.to_le_bytes();
        self.splice(at, at, &record_pieces(&id_bytes, &header, entry))?;
        self.count = self.count.saturating_add(1);
        self.next_id = next_id;
        Ok(())
    }

    /// Puts `entry` in place of the entry at `index` (in the order of [`Self::entries`]), keeping
    /// its id.
    ///
    /// # Errors
    /// As [`Self::add`], or [`AddError::NoSuchEntry`]; the store is unchanged.
    pub fn replace(&mut self, index: usize, entry: &Entry<'_>) -> Result<(), AddError> {
        let header = record_header(entry)?;
        let (id, span) = self.spans().nth(index).ok_or(AddError::NoSuchEntry)?;
        let id_bytes = id.0.to_le_bytes();
        self.splice(
            span.start,
            span.end,
            &record_pieces(&id_bytes, &header, entry),
        )
    }

    /// Removes the entry at `index` (in the order of [`Self::entries`]) and returns its id; its
    /// bytes are zeroed.
    ///
    /// # Errors
    /// [`AddError::NoSuchEntry`]; the store is unchanged.
    pub fn remove(&mut self, index: usize) -> Result<EntryId, AddError> {
        let (id, span) = self.spans().nth(index).ok_or(AddError::NoSuchEntry)?;
        self.splice(span.start, span.end, &[])?;
        self.count = self.count.saturating_sub(1);
        Ok(id)
    }

    /// Removes every entry, zeroing the buffer; ids carry on from where they were.
    pub fn clear(&mut self) {
        self.bytes.zeroize();
        self.used = 0;
        self.count = 0;
    }

    /// The entry at `index` among all entries, in the order of [`Self::entries`].
    pub fn nth(&self, index: usize) -> Option<Entry<'_>> {
        self.entries().nth(index)
    }

    /// The id of the entry at `index`.
    pub fn id_of(&self, index: usize) -> Option<EntryId> {
        self.records().nth(index).map(|(id, _)| id)
    }

    /// Where the entry with `id` is, in the order of [`Self::entries`].
    pub fn position_of(&self, id: EntryId) -> Option<usize> {
        self.records().position(|(other, _)| other == id)
    }

    /// Every entry with its id, in order of id.
    pub fn records(&self) -> Records<'_> {
        Records {
            rest: self.bytes.get(..self.used).unwrap_or_default(),
        }
    }

    /// Each record's id and where it lies in the buffer.
    fn spans(&self) -> impl Iterator<Item = (EntryId, RecordSpan)> + '_ {
        let used = self.bytes.get(..self.used).unwrap_or_default();
        let mut start = 0_usize;
        core::iter::from_fn(move || {
            let rest = used.get(start..)?;
            let (id, _) = rest.split_first_chunk::<ID_BYTES>()?;
            let end = start.checked_add(record_length(rest)?)?;
            let span = RecordSpan { start, end };
            start = end;
            Some((EntryId(u32::from_le_bytes(*id)), span))
        })
    }

    /// Replaces the bytes from `start` up to `end` with `pieces`, moving later records to fit and
    /// zeroing bytes freed at the end.
    fn splice(&mut self, start: usize, end: usize, pieces: &[&[u8]]) -> Result<(), AddError> {
        let inserted = pieces.iter().map(|piece| piece.len()).sum::<usize>();
        let new_end = start.checked_add(inserted).ok_or(AddError::StoreFull)?;
        let new_used = end
            .checked_sub(start)
            .and_then(|removed| self.used.checked_sub(removed))
            .and_then(|kept| kept.checked_add(inserted))
            .filter(|&new_used| new_used <= BYTES)
            .ok_or(AddError::StoreFull)?;
        let tail_fits =
            self.bytes.get(end..self.used).is_some() && self.bytes.get(new_end..new_used).is_some();
        if !tail_fits {
            return Err(AddError::StoreFull);
        }
        self.bytes.copy_within(end..self.used, new_end);
        copy_pieces(
            self.bytes.get_mut(start..new_end).unwrap_or_default(),
            pieces,
        );
        if let Some(freed) = self.bytes.get_mut(new_used..self.used) {
            freed.zeroize();
        }
        self.used = new_used;
        Ok(())
    }

    /// Adds every entry in [`EXAMPLES`].
    ///
    /// # Errors
    /// As [`Self::add`]; entries before the refused one stay added.
    pub fn add_examples(&mut self) -> Result<(), AddError> {
        EXAMPLES
            .iter()
            .try_for_each(|entry| self.add(entry).map(|_| ()))
    }

    /// Adds the entries of [`DEMO`].
    ///
    /// # Errors
    /// As [`Self::add`]; entries before the refused one stay added.
    pub fn add_demo(&mut self) -> Result<(), AddError> {
        DEMO.iter()
            .try_for_each(|entry| self.add(entry).map(|_| ()))
    }

    /// Every entry, in order of id (the order they were added).
    pub fn entries(&self) -> impl Iterator<Item = Entry<'_>> + Clone {
        self.records().map(|(_, entry)| entry)
    }

    /// Entries of one kind, first added first.
    pub fn of_kind(&self, kind: Kind) -> impl Iterator<Item = Entry<'_>> + Clone {
        self.entries().filter(move |entry| entry.kind() == kind)
    }

    /// The entry at `index` among those of `kind` (0 is the first added), if there is one.
    pub fn get(&self, kind: Kind, index: usize) -> Option<Entry<'_>> {
        self.of_kind(kind).nth(index)
    }

    /// How many entries of `kind` are stored.
    pub fn count_of(&self, kind: Kind) -> usize {
        self.of_kind(kind).count()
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

impl<'store> Iterator for Records<'store> {
    type Item = (EntryId, Entry<'store>);

    fn next(&mut self) -> Option<(EntryId, Entry<'store>)> {
        let (id, rest) = self.rest.split_first_chunk::<ID_BYTES>()?;
        let length = encoded_length(rest)?;
        let (encoded, tail) = rest.split_at_checked(length)?;
        let entry = decode(encoded)?;
        self.rest = tail;
        Some((EntryId(u32::from_le_bytes(*id)), entry))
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
            .field("next_id", &self.next_id)
            .finish_non_exhaustive()
    }
}

/// Shows only the name and kind, so a secret never reaches a log.
impl core::fmt::Debug for Entry<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("Entry")
            .field("name", &self.name)
            .field("kind", &self.kind())
            .finish_non_exhaustive()
    }
}

/// Shows only which kind of content it is, so a secret never reaches a log.
impl core::fmt::Debug for Content<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Login { .. } => formatter.write_str("Login { .. }"),
            Self::Text(_) => formatter.write_str("Text(..)"),
        }
    }
}

/// Writes `entry` into the start of `out` in its canonical form: the kind, three little-endian
/// 16-bit field lengths, then the fields. Returns how many bytes that took.
///
/// # Errors
/// As [`EntryStore::add`] for the fields; [`AddError::StoreFull`] if `out` is too short.
pub fn encode(entry: &Entry<'_>, out: &mut [u8]) -> Result<usize, AddError> {
    let header = record_header(entry)?;
    let [name, first, second] = entry.fields();
    let pieces = [
        header.as_slice(),
        name.as_bytes(),
        first.as_bytes(),
        second.as_bytes(),
    ];
    let length = pieces.iter().map(|piece| piece.len()).sum::<usize>();
    copy_pieces(out.get_mut(..length).ok_or(AddError::StoreFull)?, &pieces);
    Ok(length)
}

/// The entry `bytes` hold in the form [`encode`] writes, if they hold exactly one valid entry
/// within every limit.
pub fn decode(bytes: &[u8]) -> Option<Entry<'_>> {
    let (&kind_code, mut rest) = bytes.split_first()?;
    let kind = Kind::from_code(kind_code)?;
    let lengths = [
        take_length(&mut rest)?,
        take_length(&mut rest)?,
        take_length(&mut rest)?,
    ];
    let [name_length, first_length, second_length] = lengths;
    let name = take_field(&mut rest, name_length)?;
    let first = take_field(&mut rest, first_length)?;
    let second = take_field(&mut rest, second_length)?;
    let entry = match kind {
        Kind::Login => Entry::login(name, first, second),
        Kind::Text if second.is_empty() => Entry::text(name, first),
        Kind::Text => return None,
    };
    (rest.is_empty() && record_header(&entry).is_ok()).then_some(entry)
}

/// The header of `entry`'s record, after checking every field.
fn record_header(entry: &Entry<'_>) -> Result<[u8; HEADER_BYTES], AddError> {
    if entry.name.is_empty() {
        return Err(AddError::EmptyName);
    }
    let [name, first, second] = entry.fields();
    let [(first_limit, first_error), (second_limit, second_error)] = entry.kind().content_limits();
    let [name_0, name_1] = field_length(name, MAX_NAME_BYTES).ok_or(AddError::NameTooLong)?;
    let [first_0, first_1] = field_length(first, first_limit).ok_or(first_error)?;
    let [second_0, second_1] = field_length(second, second_limit).ok_or(second_error)?;
    Ok([
        entry.kind().code(),
        name_0,
        name_1,
        first_0,
        first_1,
        second_0,
        second_1,
    ])
}

/// The pieces of a stored record, in order: id, header, fields.
fn record_pieces<'piece>(
    id: &'piece [u8; ID_BYTES],
    header: &'piece [u8; HEADER_BYTES],
    entry: &Entry<'piece>,
) -> [&'piece [u8]; 5] {
    let [name, first, second] = entry.fields();
    [
        id.as_slice(),
        header.as_slice(),
        name.as_bytes(),
        first.as_bytes(),
        second.as_bytes(),
    ]
}

/// The length of the stored record (id and encoded entry) at the start of `bytes`.
fn record_length(bytes: &[u8]) -> Option<usize> {
    ID_BYTES.checked_add(encoded_length(bytes.get(ID_BYTES..)?)?)
}

/// The length of the encoded entry at the start of `bytes`, from its header.
fn encoded_length(bytes: &[u8]) -> Option<usize> {
    let mut rest = bytes.get(1..)?;
    let lengths = [
        take_length(&mut rest)?,
        take_length(&mut rest)?,
        take_length(&mut rest)?,
    ];
    lengths.iter().try_fold(HEADER_BYTES, |total, &length| {
        total.checked_add(usize::from(length))
    })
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

/// Writes `pieces` one after another into `record`, which is exactly their total length.
pub(crate) fn copy_pieces(record: &mut [u8], pieces: &[&[u8]]) {
    let mut rest = record;
    for piece in pieces {
        let Some((target, tail)) = rest.split_at_mut_checked(piece.len()) else {
            return;
        };
        target.copy_from_slice(piece);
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
        let mut store = EntryStore::<512>::new();
        store.add_examples().unwrap();
        assert_eq!(store.len(), EXAMPLES.len());
        assert_eq!(store.entries().collect::<Vec<_>>(), EXAMPLES);
        assert_eq!(
            store.get(Kind::Login, 0).unwrap().content,
            Content::Login {
                username: "hello",
                password: "world"
            }
        );
        assert_eq!(store.get(Kind::Login, 3), None);
    }

    #[test]
    fn each_kind_is_counted_and_indexed_on_its_own() {
        let mut store = EntryStore::<128>::new();
        store.add(&Entry::text("note", "a\nb")).unwrap();
        store.add(&Entry::login("site", "me", "pw")).unwrap();
        store.add(&Entry::text("other", "")).unwrap();
        assert_eq!(store.count_of(Kind::Login), 1);
        assert_eq!(store.count_of(Kind::Text), 2);
        assert_eq!(store.get(Kind::Login, 0).unwrap().name, "site");
        assert_eq!(store.get(Kind::Text, 1).unwrap(), Entry::text("other", ""));
    }

    #[test]
    fn an_overlong_field_is_refused_and_leaves_the_store_unchanged() {
        let mut store = EntryStore::<256>::new();
        let long = "x".repeat(MAX_PASSWORD_BYTES + 1);
        let long_text = "x".repeat(MAX_TEXT_BYTES + 1);
        let refusals = [
            (Entry::login("", "u", "p"), AddError::EmptyName),
            (Entry::login(&long, "u", "p"), AddError::NameTooLong),
            (Entry::login("n", &long, "p"), AddError::UsernameTooLong),
            (Entry::login("n", "u", &long), AddError::PasswordTooLong),
            (Entry::text("n", &long_text), AddError::TextTooLong),
        ];
        for (entry, error) in refusals {
            assert_eq!(store.add(&entry), Err(error));
        }
        assert!(store.is_empty());
    }

    #[test]
    fn a_full_store_refuses_the_entry_that_does_not_fit() {
        let mut store = EntryStore::<20>::new();
        let entry = Entry::login("abc", "de", "fgh");
        assert_eq!(store.add(&entry), Ok(EntryId(FIRST_ENTRY_ID)));
        assert_eq!(store.add(&entry), Err(AddError::StoreFull));
        assert_eq!(store.entries().collect::<Vec<_>>(), [entry]);
    }

    #[test]
    fn fields_up_to_their_limits_are_kept_whole() {
        let mut store = EntryStore::<{ 40 * 1024 }>::new();
        let name = "n".repeat(MAX_NAME_BYTES);
        let username = "u".repeat(MAX_USERNAME_BYTES);
        let password = "p".repeat(MAX_PASSWORD_BYTES);
        let text = "t\n".repeat(MAX_TEXT_BYTES / 2);
        let login = Entry::login(&name, &username, &password);
        let note = Entry::text(&name, &text);
        store.add(&login).unwrap();
        store.add(&note).unwrap();
        assert_eq!(store.entries().collect::<Vec<_>>(), [login, note]);
    }

    #[test]
    fn replacing_and_removing_keep_the_other_entries_in_order() {
        let mut store = EntryStore::<512>::new();
        store.add_examples().unwrap();
        store
            .replace(1, &Entry::text("Mail", "now a note"))
            .unwrap();
        store
            .replace(0, &Entry::login("Ex", "a-much-longer-username", "pw"))
            .unwrap();
        store.remove(2).unwrap();
        let names: Vec<_> = store.entries().map(|entry| entry.name).collect();
        assert_eq!(names, ["Ex", "Mail", "Typing test", "Shopping list"]);
        assert_eq!(store.len(), 4);
        assert_eq!(store.nth(1), Some(Entry::text("Mail", "now a note")));
        assert_eq!(store.remove(4), Err(AddError::NoSuchEntry));
        assert_eq!(store.replace(9, &EXAMPLES[0]), Err(AddError::NoSuchEntry));
    }

    #[test]
    fn a_replacement_that_does_not_fit_leaves_the_store_unchanged() {
        let mut store = EntryStore::<32>::new();
        store.add(&Entry::login("a", "b", "c")).unwrap();
        store.add(&Entry::login("d", "e", "f")).unwrap();
        let big = Entry::login("a", "bbbbbbbbbbbbbbbbbbbb", "c");
        assert_eq!(store.replace(0, &big), Err(AddError::StoreFull));
        assert_eq!(store.nth(0), Some(Entry::login("a", "b", "c")));
        assert_eq!(store.nth(1), Some(Entry::login("d", "e", "f")));
    }

    #[test]
    fn removing_zeroes_the_freed_bytes() {
        let mut store = EntryStore::<64>::new();
        store.add(&Entry::login("a", "b", "secret")).unwrap();
        store.remove(0).unwrap();
        assert!(store.bytes.iter().all(|&byte| byte == 0));
        assert!(store.is_empty());
    }

    #[test]
    fn ids_last_through_edits_and_loading_keeps_them_in_order() {
        let mut store = EntryStore::<512>::new();
        store.add_examples().unwrap();
        assert_eq!(store.id_of(0), Some(EntryId(16)));
        store
            .replace(0, &Entry::login("Changed", "u", "p"))
            .unwrap();
        assert_eq!(store.id_of(0), Some(EntryId(16)));
        assert_eq!(store.remove(1), Ok(EntryId(17)));
        assert_eq!(store.position_of(EntryId(18)), Some(1));

        let mut loaded = EntryStore::<512>::new();
        for (id, entry) in store.records().collect::<Vec<_>>().into_iter().rev() {
            loaded.insert(id, &entry).unwrap();
        }
        assert_eq!(
            loaded.records().collect::<Vec<_>>(),
            store.records().collect::<Vec<_>>()
        );
        assert_eq!(loaded.add(&EXAMPLES[0]), Ok(EntryId(21)));
    }

    #[test]
    fn inserting_an_id_that_is_there_replaces_it() {
        let mut store = EntryStore::<256>::new();
        store.insert(EntryId(40), &Entry::text("old", "a")).unwrap();
        store.insert(EntryId(40), &Entry::text("new", "b")).unwrap();
        assert_eq!(store.len(), 1);
        assert_eq!(store.nth(0), Some(Entry::text("new", "b")));
    }

    #[test]
    fn encode_and_decode_round_trip_and_decode_refuses_anything_else() {
        let mut buffer = [0_u8; 128];
        for entry in &EXAMPLES {
            let length = encode(entry, &mut buffer).unwrap();
            assert_eq!(decode(&buffer[..length]), Some(*entry));
            assert_eq!(decode(&buffer[..length - 1]), None);
        }
        let length = encode(&EXAMPLES[0], &mut buffer).unwrap();
        buffer[length] = 0;
        assert_eq!(decode(&buffer[..=length]), None, "trailing bytes");
        buffer[0] = 7;
        assert_eq!(decode(&buffer[..length]), None, "unknown kind");
        assert_eq!(encode(&EXAMPLES[3], &mut [0; 8]), Err(AddError::StoreFull));
    }

    #[test]
    fn debug_output_never_shows_a_secret() {
        let shown = format!("{:?}", EXAMPLES[0]);
        assert!(shown.contains("Example"));
        assert!(!shown.contains("world"));
        assert!(!format!("{:?}", EXAMPLES[4]).contains("eggs"));
    }
}
