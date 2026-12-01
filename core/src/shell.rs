//! The console's text interface: a line terminal in the style of the 1980s for listing, reading,
//! adding, editing and deleting entries.
//!
//! Sans-IO: [`Shell::input`] takes one typed byte, writes the echo and any reply to a [`Terminal`],
//! and says what the board must do. Line editing: backspace or delete erases a character, Ctrl-U
//! the line, Ctrl-C abandons what is under way; CR, LF and CRLF each end a line once; escape
//! sequences (arrow keys) are ignored. Passwords are never echoed. A field that is full rings the
//! bell and takes nothing more, so nothing is ever cut short. A text item is typed line by line and
//! ends with a line holding only `.`, as in `mail` and `ed`.

use core::fmt::{self, Write};

use zeroize::Zeroize;

use crate::entry_store::{
    AddError, Content, Entry, EntryId, EntryStore, Kind, MAX_NAME_BYTES, MAX_PASSWORD_BYTES,
    MAX_TEXT_BYTES, MAX_USERNAME_BYTES,
};
use crate::vault::{MIN_PASSPHRASE_BYTES, PIN_LENGTH, PIN_SYMBOLS};

/// Longest command line, in bytes.
const COMMAND_BYTES: usize = 64;
const PROMPT: &str = "> ";
const BELL: &[u8] = b"\x07";
/// Back one column, blank it, back again.
const ERASE: &[u8] = b"\x08 \x08";
const HIDDEN_PASSWORD: &str = "********";

const HELP: &str = "\
commands (N is an entry's number from list):
  list          every entry
  show N        an entry, its password hidden
  reveal N      an entry, its password shown
  add login     a new username and password
  add text      a new text item
  edit N        change an entry
  delete N      remove an entry
  lock          lock the vault
  pin           set a new PIN for the device's buttons
  setup         make the vault (once)
  unlock        open the vault with the recovery passphrase
  reboot        restart the device
keys: backspace erases a character, ctrl-U the line, ctrl-C abandons
";

/// Where the shell's output goes.
pub trait Terminal {
    /// Shows `bytes` (UTF-8 text with `\n` line ends, the bell, and backspaces).
    fn write(&mut self, bytes: &[u8]);
}

/// What the board must do after a byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing.
    Nothing,
    /// Restart the device.
    Reboot,
    /// The entry with this id was added or changed: save it. Anything holding an index into the
    /// entries is out of date.
    Saved(EntryId),
    /// The entry with this id was deleted: forget it. Indexes are out of date, as for `Saved`.
    Removed(EntryId),
    /// Make the vault from [`Shell::secrets`], then call [`Shell::board_done`].
    Setup,
    /// Open the vault with the passphrase in [`Shell::secrets`], then call [`Shell::board_done`].
    Unlock,
    /// Seal the PIN in [`Shell::secrets`] as the new PIN, then call [`Shell::board_done`].
    NewPin,
    /// Lock the vault, then call [`Shell::board_done`] and [`Shell::set_access`].
    Lock,
}

/// What the console may do, as the vault allows; the board sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// There is no vault yet: only `setup`.
    NoVault,
    /// The vault is locked: only `unlock`.
    Locked,
    /// The vault is open: everything.
    Open,
    /// There is nowhere to keep a vault (no SD card): everything, and nothing is kept.
    Unsaved,
}

/// The secrets typed for the board, borrowed from the shell until [`Shell::board_done`].
#[derive(Clone, Copy)]
pub struct Secrets<'shell> {
    /// The passphrase typed for `setup` or `unlock`.
    pub passphrase: &'shell [u8],
    /// The PIN typed for `setup` or `pin`, as button letters.
    pub pin: &'shell [u8],
}

/// The console's state: what is being typed and what it is for.
pub struct Shell {
    mode: Mode,
    access: Access,
    command: Field<COMMAND_BYTES>,
    draft: Draft,
    filter: InputFilter,
}

/// What the line being typed is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Command,
    Name,
    Username,
    Password,
    Text,
    /// Waiting for y or n before deleting the entry at this index.
    ConfirmDelete(usize),
    /// Typing a secret, not echoed.
    Secret(SecretStep),
    /// The board is acting on the secrets; typing is ignored until [`Shell::board_done`].
    AwaitingBoard,
}

/// Which secret is being typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecretStep {
    SetupPassphrase,
    ConfirmPassphrase,
    SetupPin,
    ConfirmSetupPin,
    UnlockPassphrase,
    NewPin,
    ConfirmNewPin,
}

/// An entry being added or edited.
struct Draft {
    kind: Kind,
    target: Target,
    name: Field<MAX_NAME_BYTES>,
    /// The username of a login, or the text of a text item.
    body: Field<MAX_TEXT_BYTES>,
    password: Field<MAX_PASSWORD_BYTES>,
    /// Where the text's current line starts in `body`.
    line_start: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    New,
    Existing(usize),
}

/// Bytes typed into one field, up to `CAPACITY`.
struct Field<const CAPACITY: usize> {
    bytes: [u8; CAPACITY],
    length: usize,
}

/// A byte, once terminal noise is filtered out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Typed {
    Byte(u8),
    LineEnd,
    Erase,
    EraseLine,
    Cancel,
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputFilter {
    Plain,
    /// After CR: an LF next is the same line end.
    AfterCarriageReturn,
    /// After ESC.
    Escape,
    /// Inside `ESC [ ...`, until its final byte.
    ControlSequence,
}

/// The field a byte goes into, and its limits.
struct Editing<'field> {
    field: &'field mut dyn LineEdit,
    limit: usize,
    /// Erasing stops here: the start of the current line of a text.
    floor: usize,
    echo: Echo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Echo {
    Shown,
    Hidden,
}

/// Whether the password is shown by `show`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reveal {
    No,
    Yes,
}

/// A typed field, whatever its capacity.
trait LineEdit {
    /// Appends `byte` if the field holds fewer than `limit` bytes; whether it did.
    fn push(&mut self, byte: u8, limit: usize) -> bool;
    /// Removes the last character, but nothing before `floor`; whether it did.
    fn erase_character(&mut self, floor: usize) -> bool;
}

/// After a secret: the next to ask for, or `None` to hand them to the board; or what was wrong
/// and which to ask for again.
type StepResult = Result<Option<SecretStep>, (&'static str, SecretStep)>;

/// Shown before `setup` asks for anything.
const SETUP_INTRO: &str = "\
The vault is opened two ways: a recovery passphrase, typed here, and a PIN pressed on the
device's keys. Ten wrong PINs in a row turn the PIN off until the passphrase sets a new one.
Keep the passphrase somewhere safe: without it and the PIN, nothing can open the vault.
";

/// Formatted output to a terminal.
struct Out<'terminal, Output: Terminal>(&'terminal mut Output);

impl Shell {
    /// A shell waiting for a command. It holds a whole text item as it is typed (over 32 KiB), so
    /// it is a constant for initialising a `static`, never built on the stack.
    pub const IDLE: Self = Self {
        mode: Mode::Command,
        access: Access::Locked,
        command: Field::new(),
        draft: Draft::EMPTY,
        filter: InputFilter::Plain,
    };

    /// Greets the user, says what the vault allows, and shows the prompt.
    pub fn start(&mut self, terminal: &mut impl Terminal) {
        terminal.write(b"\npass_man console; type help\n");
        terminal.write(access_note(self.access).as_bytes());
        terminal.write(PROMPT.as_bytes());
    }

    /// Sets what the console may do.
    pub fn set_access(&mut self, access: Access) {
        self.access = access;
    }

    /// The secrets typed for [`Action::Setup`], [`Action::Unlock`] or [`Action::NewPin`].
    pub fn secrets(&self) -> Secrets<'_> {
        Secrets {
            passphrase: self.draft.password.as_bytes(),
            pin: self.draft.name.as_bytes(),
        }
    }

    /// The board has acted on the secrets: zeroes them, shows `message`, and takes commands again.
    pub fn board_done(&mut self, message: &str, terminal: &mut impl Terminal) {
        let _ = writeln!(Out(terminal), "{message}");
        self.back_to_commands(terminal);
    }

    /// Takes one typed byte.
    pub fn input<const BYTES: usize>(
        &mut self,
        byte: u8,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let typed = self.filter.classify(byte);
        if self.mode == Mode::AwaitingBoard {
            return Action::Nothing;
        }
        match typed {
            Typed::Byte(byte) => self.type_byte(byte, terminal),
            Typed::Erase => {
                self.erase(terminal);
            }
            Typed::EraseLine => while self.erase(terminal) {},
            Typed::Cancel => self.cancel(terminal),
            Typed::LineEnd => {
                terminal.write(b"\n");
                return self.finish_line(entries, terminal);
            }
            Typed::Ignored => {}
        }
        Action::Nothing
    }

    fn type_byte(&mut self, byte: u8, terminal: &mut impl Terminal) {
        let tab_allowed = self.mode == Mode::Text;
        let editing = self.editing();
        let accepted = (byte != b'\t' || tab_allowed) && editing.field.push(byte, editing.limit);
        match (accepted, editing.echo) {
            (true, Echo::Shown) => terminal.write(&[byte]),
            (true, Echo::Hidden) => {}
            (false, _) => terminal.write(BELL),
        }
    }

    /// Erases the last character of the line; whether there was one.
    fn erase(&mut self, terminal: &mut impl Terminal) -> bool {
        let editing = self.editing();
        let erased = editing.field.erase_character(editing.floor);
        if erased && editing.echo == Echo::Shown {
            terminal.write(ERASE);
        }
        erased
    }

    fn cancel(&mut self, terminal: &mut impl Terminal) {
        terminal.write(b"^C\n");
        self.back_to_commands(terminal);
    }

    fn editing(&mut self) -> Editing<'_> {
        let shown = |field, limit| Editing {
            field,
            limit,
            floor: 0,
            echo: Echo::Shown,
        };
        match self.mode {
            Mode::Command | Mode::ConfirmDelete(_) | Mode::AwaitingBoard => {
                shown(&mut self.command, COMMAND_BYTES)
            }
            Mode::Secret(step) => Editing {
                echo: Echo::Hidden,
                ..self.draft.secret_field(step)
            },
            Mode::Name => shown(&mut self.draft.name, MAX_NAME_BYTES),
            Mode::Username => shown(&mut self.draft.body, MAX_USERNAME_BYTES),
            Mode::Password => Editing {
                echo: Echo::Hidden,
                ..shown(&mut self.draft.password, MAX_PASSWORD_BYTES)
            },
            Mode::Text => Editing {
                floor: self.draft.line_start,
                ..shown(&mut self.draft.body, MAX_TEXT_BYTES)
            },
        }
    }

    fn finish_line<const BYTES: usize>(
        &mut self,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        match self.mode {
            Mode::Command => return self.run_command(entries, terminal),
            Mode::Name => self.name_entered(entries, terminal),
            Mode::Username => {
                self.draft.keep_if_empty(Part::Username, entries);
                self.ask(Mode::Password, entries, terminal);
            }
            Mode::Password => {
                self.draft.keep_if_empty(Part::Password, entries);
                return self.commit(entries, terminal);
            }
            Mode::Text => return self.text_line_entered(entries, terminal),
            Mode::ConfirmDelete(index) => return self.delete_answered(index, entries, terminal),
            Mode::Secret(step) => return self.secret_entered(step, terminal),
            Mode::AwaitingBoard => {}
        }
        Action::Nothing
    }

    /// A secret was typed: checks it, then asks for the next or hands them to the board.
    fn secret_entered(&mut self, step: SecretStep, terminal: &mut impl Terminal) -> Action {
        let (next, action) = match step {
            SecretStep::SetupPassphrase => (self.draft.passphrase_checked(), Action::Nothing),
            SecretStep::ConfirmPassphrase => (self.draft.passphrase_confirmed(), Action::Nothing),
            SecretStep::SetupPin | SecretStep::NewPin => {
                (self.draft.pin_checked(step), Action::Nothing)
            }
            SecretStep::ConfirmSetupPin => (self.draft.pin_confirmed(step), Action::Setup),
            SecretStep::ConfirmNewPin => (self.draft.pin_confirmed(step), Action::NewPin),
            SecretStep::UnlockPassphrase => (Ok(None), Action::Unlock),
        };
        match next {
            Ok(Some(next)) => {
                self.ask_secret(next, terminal);
                Action::Nothing
            }
            Ok(None) => {
                terminal.write(b"working...\n");
                self.mode = Mode::AwaitingBoard;
                action
            }
            Err((problem, again)) => {
                let _ = writeln!(Out(terminal), "{problem}");
                self.ask_secret(again, terminal);
                Action::Nothing
            }
        }
    }

    fn ask_secret(&mut self, step: SecretStep, terminal: &mut impl Terminal) {
        self.mode = Mode::Secret(step);
        let prompt = match step {
            SecretStep::SetupPassphrase => {
                "recovery passphrase (12 characters or more; not shown): "
            }
            SecretStep::ConfirmPassphrase
            | SecretStep::ConfirmSetupPin
            | SecretStep::ConfirmNewPin => "again: ",
            SecretStep::SetupPin | SecretStep::NewPin => {
                "PIN: 8 of the letters A, B, X, Y, as the device's keys are marked (not shown): "
            }
            SecretStep::UnlockPassphrase => "passphrase (not shown): ",
        };
        terminal.write(prompt.as_bytes());
    }

    fn run_command<const BYTES: usize>(
        &mut self,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let mut line = [0_u8; COMMAND_BYTES];
        let typed = self.command.take_into(&mut line);
        let text = core::str::from_utf8(typed).unwrap_or("?");
        let mut words = text.split_ascii_whitespace();
        let action = match (words.next(), words.next(), words.next()) {
            (None, _, _) => Action::Nothing,
            (Some("help"), None, _) => {
                terminal.write(HELP.as_bytes());
                Action::Nothing
            }
            (Some("reboot"), None, _) => return Action::Reboot,
            (Some(verb), argument, None) => match allowed(self.access, verb) {
                Ok(()) => self.run_verb(verb, argument, entries, terminal),
                Err(refusal) => {
                    let _ = writeln!(Out(terminal), "{refusal}");
                    Action::Nothing
                }
            },
            (Some(_), _, Some(_)) => unknown(terminal),
        };
        if self.mode == Mode::Command {
            terminal.write(PROMPT.as_bytes());
        }
        action
    }

    fn run_verb<const BYTES: usize>(
        &mut self,
        verb: &str,
        argument: Option<&str>,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        match (verb, argument) {
            ("setup", None) => {
                terminal.write(SETUP_INTRO.as_bytes());
                self.ask_secret(SecretStep::SetupPassphrase, terminal);
            }
            ("unlock", None) => self.ask_secret(SecretStep::UnlockPassphrase, terminal),
            ("pin", None) => self.ask_secret(SecretStep::NewPin, terminal),
            ("lock", None) => {
                self.mode = Mode::AwaitingBoard;
                return Action::Lock;
            }
            ("list", None) => list(entries, terminal),
            ("add", Some("login")) => self.start_add(Kind::Login, entries, terminal),
            ("add", Some("text")) => self.start_add(Kind::Text, entries, terminal),
            ("show", Some(number)) => show(number, Reveal::No, entries, terminal),
            ("reveal", Some(number)) => show(number, Reveal::Yes, entries, terminal),
            ("edit", Some(number)) => self.start_edit(number, entries, terminal),
            ("delete", Some(number)) => self.ask_delete(number, entries, terminal),
            _ => {
                unknown(terminal);
            }
        }
        Action::Nothing
    }

    fn start_add<const BYTES: usize>(
        &mut self,
        kind: Kind,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        self.draft.start(kind, Target::New);
        self.ask(Mode::Name, entries, terminal);
    }

    fn start_edit<const BYTES: usize>(
        &mut self,
        number: &str,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        let Some((index, entry)) = numbered(number, entries, terminal) else {
            return;
        };
        let _ = writeln!(
            Out(terminal),
            "editing {number} {}; an empty answer keeps what is there",
            entry.name
        );
        self.draft.start(entry.kind(), Target::Existing(index));
        self.ask(Mode::Name, entries, terminal);
    }

    fn ask_delete<const BYTES: usize>(
        &mut self,
        number: &str,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        if let Some((index, entry)) = numbered(number, entries, terminal) {
            let _ = write!(Out(terminal), "delete {number} {}? (y/n) ", entry.name);
            self.mode = Mode::ConfirmDelete(index);
        }
    }

    fn delete_answered<const BYTES: usize>(
        &mut self,
        index: usize,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let answer = self.command.as_bytes().trim_ascii();
        let confirmed = answer == b"y" || answer == b"yes";
        let action = match confirmed.then(|| entries.remove(index)) {
            Some(Ok(id)) => {
                terminal.write(b"deleted\n");
                Action::Removed(id)
            }
            Some(Err(error)) => {
                refused(error, terminal);
                Action::Nothing
            }
            None => {
                terminal.write(b"kept\n");
                Action::Nothing
            }
        };
        self.back_to_commands(terminal);
        action
    }

    fn name_entered<const BYTES: usize>(
        &mut self,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        self.draft.keep_if_empty(Part::Name, entries);
        if self.draft.name.length == 0 {
            terminal.write(b"a name is needed\n");
            self.ask(Mode::Name, entries, terminal);
            return;
        }
        let next = match self.draft.kind {
            Kind::Login => Mode::Username,
            Kind::Text => Mode::Text,
        };
        self.ask(next, entries, terminal);
    }

    /// A line of text ended: a lone `.` finishes it, anything else starts the next line.
    fn text_line_entered<const BYTES: usize>(
        &mut self,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let draft = &mut self.draft;
        let line = draft
            .body
            .as_bytes()
            .get(draft.line_start..)
            .unwrap_or_default();
        if line == b"." {
            draft.body.truncate(draft.line_start);
            draft.keep_if_empty(Part::Text, entries);
            return self.commit(entries, terminal);
        }
        if draft.body.push(b'\n', MAX_TEXT_BYTES) {
            draft.line_start = draft.body.length;
        } else {
            terminal.write(b"the text is full; end it with a line holding only '.'\n");
        }
        Action::Nothing
    }

    fn commit<const BYTES: usize>(
        &mut self,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let result = match (self.draft.entry(), self.draft.target) {
            (Some(entry), Target::New) => entries.add(&entry),
            (Some(entry), Target::Existing(index)) => entries
                .replace(index, &entry)
                .and_then(|()| entries.id_of(index).ok_or(AddError::NoSuchEntry)),
            (None, _) => {
                terminal.write(b"not saved: it is not valid UTF-8\n");
                self.back_to_commands(terminal);
                return Action::Nothing;
            }
        };
        let action = match result {
            Ok(id) => {
                terminal.write(b"saved\n");
                Action::Saved(id)
            }
            Err(error) => {
                refused(error, terminal);
                Action::Nothing
            }
        };
        self.back_to_commands(terminal);
        action
    }

    /// Switches to `mode` and asks for its line.
    fn ask<const BYTES: usize>(
        &mut self,
        mode: Mode,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        self.mode = mode;
        let current = match self.draft.target {
            Target::Existing(index) => entries.nth(index),
            Target::New => None,
        };
        let mut out = Out(terminal);
        let _ = match (mode, current.map(|entry| (entry.name, entry.content))) {
            (Mode::Name, Some((name, _))) => write!(out, "name [{name}]: "),
            (Mode::Name, None) => write!(out, "name: "),
            (Mode::Username, Some((_, Content::Login { username, .. }))) => {
                write!(out, "user [{username}]: ")
            }
            (Mode::Username, _) => write!(out, "user: "),
            (Mode::Password, Some(_)) => write!(out, "password (not shown; empty keeps it): "),
            (Mode::Password, None) => write!(out, "password (not shown): "),
            (Mode::Text, Some(_)) => out.write_str(
                "new text, ending with a line holding only '.' ('.' alone keeps the old text):\n",
            ),
            (Mode::Text, None) => out.write_str("text, ending with a line holding only '.':\n"),
            (Mode::Command | Mode::ConfirmDelete(_) | Mode::Secret(_) | Mode::AwaitingBoard, _) => {
                out.write_str(PROMPT)
            }
        };
    }

    fn back_to_commands(&mut self, terminal: &mut impl Terminal) {
        self.draft.clear();
        self.command.clear();
        self.mode = Mode::Command;
        terminal.write(PROMPT.as_bytes());
    }
}

/// Never shows the secrets.
impl fmt::Debug for Secrets<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secrets(..)")
    }
}

/// Shows only the mode: the fields may hold secrets.
impl fmt::Debug for Shell {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Shell")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

/// A part of a draft that an empty answer keeps from the entry being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Name,
    Username,
    Password,
    Text,
}

impl Draft {
    const EMPTY: Self = Self {
        kind: Kind::Login,
        target: Target::New,
        name: Field::new(),
        body: Field::new(),
        password: Field::new(),
        line_start: 0,
    };

    fn start(&mut self, kind: Kind, target: Target) {
        self.clear();
        self.kind = kind;
        self.target = target;
    }

    fn clear(&mut self) {
        self.name.clear();
        self.body.clear();
        self.password.clear();
        self.line_start = 0;
        self.target = Target::New;
    }

    /// When editing and `part` was left empty, copies it from the entry being edited.
    fn keep_if_empty<const BYTES: usize>(&mut self, part: Part, entries: &EntryStore<BYTES>) {
        let Target::Existing(index) = self.target else {
            return;
        };
        let Some(entry) = entries.nth(index) else {
            return;
        };
        let (field, current): (&mut dyn LineEdit, &str) = match (part, entry.content) {
            (Part::Name, _) if self.name.length == 0 => (&mut self.name, entry.name),
            (Part::Username, Content::Login { username, .. }) if self.body.length == 0 => {
                (&mut self.body, username)
            }
            (Part::Password, Content::Login { password, .. }) if self.password.length == 0 => {
                (&mut self.password, password)
            }
            (Part::Text, Content::Text(text)) if self.body.length == 0 => (&mut self.body, text),
            (Part::Name | Part::Username | Part::Password | Part::Text, _) => return,
        };
        for &byte in current.as_bytes() {
            field.push(byte, usize::MAX);
        }
    }

    /// The field a secret is typed into, and its limit: the passphrase, the PIN, or (to confirm
    /// either) `body`.
    fn secret_field(&mut self, step: SecretStep) -> Editing<'_> {
        let (field, limit): (&mut dyn LineEdit, usize) = match step {
            SecretStep::SetupPassphrase | SecretStep::UnlockPassphrase => {
                (&mut self.password, MAX_PASSWORD_BYTES)
            }
            SecretStep::ConfirmPassphrase => (&mut self.body, MAX_PASSWORD_BYTES),
            SecretStep::SetupPin | SecretStep::NewPin => (&mut self.name, MAX_NAME_BYTES),
            SecretStep::ConfirmSetupPin | SecretStep::ConfirmNewPin => {
                (&mut self.body, MAX_NAME_BYTES)
            }
        };
        Editing {
            field,
            limit,
            floor: 0,
            echo: Echo::Hidden,
        }
    }

    fn passphrase_checked(&mut self) -> StepResult {
        if self.password.length < MIN_PASSPHRASE_BYTES {
            self.password.clear();
            return Err(("that is too short", SecretStep::SetupPassphrase));
        }
        Ok(Some(SecretStep::ConfirmPassphrase))
    }

    fn passphrase_confirmed(&mut self) -> StepResult {
        let same = self.body.as_bytes() == self.password.as_bytes();
        self.body.clear();
        if !same {
            self.password.clear();
            return Err((
                "the two differ; again from the start",
                SecretStep::SetupPassphrase,
            ));
        }
        Ok(Some(SecretStep::SetupPin))
    }

    /// The PIN typed (upper-cased) must be [`PIN_LENGTH`] letters from [`PIN_SYMBOLS`].
    fn pin_checked(&mut self, step: SecretStep) -> StepResult {
        self.name.bytes.make_ascii_uppercase();
        let pin = self.name.as_bytes();
        let valid =
            pin.len() == PIN_LENGTH && pin.iter().all(|letter| PIN_SYMBOLS.contains(letter));
        if !valid {
            self.name.clear();
            return Err(("a PIN is exactly 8 of A, B, X and Y", step));
        }
        Ok(Some(match step {
            SecretStep::NewPin => SecretStep::ConfirmNewPin,
            SecretStep::SetupPassphrase
            | SecretStep::ConfirmPassphrase
            | SecretStep::SetupPin
            | SecretStep::ConfirmSetupPin
            | SecretStep::UnlockPassphrase
            | SecretStep::ConfirmNewPin => SecretStep::ConfirmSetupPin,
        }))
    }

    /// The PIN typed again must match; then the secrets go to the board.
    fn pin_confirmed(&mut self, step: SecretStep) -> StepResult {
        self.body.bytes.make_ascii_uppercase();
        let same = self.body.as_bytes() == self.name.as_bytes();
        self.body.clear();
        if same {
            return Ok(None);
        }
        self.name.clear();
        let again = match step {
            SecretStep::ConfirmNewPin => SecretStep::NewPin,
            SecretStep::SetupPassphrase
            | SecretStep::ConfirmPassphrase
            | SecretStep::SetupPin
            | SecretStep::ConfirmSetupPin
            | SecretStep::UnlockPassphrase
            | SecretStep::NewPin => SecretStep::SetupPin,
        };
        Err(("the two differ; again", again))
    }

    /// The entry as typed; `None` if a field is not valid UTF-8.
    fn entry(&self) -> Option<Entry<'_>> {
        let name = self.name.as_str()?;
        match self.kind {
            Kind::Login => Some(Entry::login(
                name,
                self.body.as_str()?,
                self.password.as_str()?,
            )),
            Kind::Text => Some(Entry::text(name, self.body.as_str()?)),
        }
    }
}

impl<const CAPACITY: usize> Field<CAPACITY> {
    const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            length: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.length).unwrap_or_default()
    }

    fn as_str(&self) -> Option<&str> {
        core::str::from_utf8(self.as_bytes()).ok()
    }

    fn truncate(&mut self, length: usize) {
        if let Some(dropped) = self.bytes.get_mut(length..self.length) {
            dropped.zeroize();
            self.length = length;
        }
    }

    fn clear(&mut self) {
        self.truncate(0);
    }

    /// Copies the field into `line` and clears it; returns the copied part of `line`.
    fn take_into<'line>(&mut self, line: &'line mut [u8; CAPACITY]) -> &'line [u8] {
        let length = self.length;
        line.copy_from_slice(&self.bytes);
        self.clear();
        line.get(..length).unwrap_or_default()
    }
}

impl<const CAPACITY: usize> LineEdit for Field<CAPACITY> {
    fn push(&mut self, byte: u8, limit: usize) -> bool {
        if self.length >= limit {
            return false;
        }
        let Some(slot) = self.bytes.get_mut(self.length) else {
            return false;
        };
        *slot = byte;
        self.length = self.length.saturating_add(1);
        true
    }

    fn erase_character(&mut self, floor: usize) -> bool {
        let text = self.bytes.get(floor..self.length).unwrap_or_default();
        let Some(last_start) = text.iter().rposition(|&byte| !is_continuation(byte)) else {
            return false;
        };
        self.truncate(floor.saturating_add(last_start));
        true
    }
}

impl InputFilter {
    /// What `byte` means, given the bytes before it.
    fn classify(&mut self, byte: u8) -> Typed {
        let (next, typed) = match (*self, byte) {
            (Self::Escape, b'[') => (Self::ControlSequence, Typed::Ignored),
            (Self::ControlSequence, 0x20..=0x3F) => (Self::ControlSequence, Typed::Ignored),
            (Self::Escape | Self::ControlSequence, _) => (Self::Plain, Typed::Ignored),
            (Self::AfterCarriageReturn, b'\n') => (Self::Plain, Typed::Ignored),
            (_, b'\r') => (Self::AfterCarriageReturn, Typed::LineEnd),
            (_, b'\n') => (Self::Plain, Typed::LineEnd),
            (_, 0x1B) => (Self::Escape, Typed::Ignored),
            (_, 0x08 | 0x7F) => (Self::Plain, Typed::Erase),
            (_, 0x15) => (Self::Plain, Typed::EraseLine),
            (_, 0x03) => (Self::Plain, Typed::Cancel),
            (_, b'\t') => (Self::Plain, Typed::Byte(b'\t')),
            (_, 0x00..=0x1F) => (Self::Plain, Typed::Ignored),
            (_, byte) => (Self::Plain, Typed::Byte(byte)),
        };
        *self = next;
        typed
    }
}

impl<Output: Terminal> Write for Out<'_, Output> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.write(text.as_bytes());
        Ok(())
    }
}

/// Whether `byte` continues a UTF-8 character rather than starting one.
const fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

/// Whether `verb` may run under `access`; if not, why.
const fn allowed(access: Access, verb: &str) -> Result<(), &'static str> {
    match (access, verb.as_bytes()) {
        (Access::NoVault, b"setup") | (Access::Locked, b"unlock") => Ok(()),
        (Access::NoVault, _) => Err("there is no vault yet: setup makes one"),
        (Access::Locked, _) => Err("locked: unlock, or enter the PIN on the device"),
        (Access::Open, b"setup" | b"unlock") => Err("the vault is open already"),
        (Access::Unsaved, b"setup" | b"unlock" | b"lock" | b"pin") => {
            Err("there is no SD card to keep a vault on")
        }
        (Access::Open | Access::Unsaved, _) => Ok(()),
    }
}

/// One line saying what the console can do now.
const fn access_note(access: Access) -> &'static str {
    match access {
        Access::NoVault => "no vault yet: setup makes one\n",
        Access::Locked => "locked: unlock, or enter the PIN on the device\n",
        Access::Open => "",
        Access::Unsaved => "no SD card: entries are not kept\n",
    }
}

fn unknown(terminal: &mut impl Terminal) -> Action {
    terminal.write(b"unknown command; type help\n");
    Action::Nothing
}

fn list<const BYTES: usize>(entries: &EntryStore<BYTES>, terminal: &mut impl Terminal) {
    if entries.is_empty() {
        terminal.write(b"no entries; add login or add text makes one\n");
    }
    let mut out = Out(terminal);
    for (index, entry) in entries.entries().enumerate() {
        let number = index.saturating_add(1);
        let _ = writeln!(
            out,
            "{number:>3}  {:<5}  {}",
            kind_label(entry.kind()),
            entry.name
        );
    }
}

fn show<const BYTES: usize>(
    number: &str,
    reveal: Reveal,
    entries: &EntryStore<BYTES>,
    terminal: &mut impl Terminal,
) {
    let Some((_, entry)) = numbered(number, entries, terminal) else {
        return;
    };
    let mut out = Out(terminal);
    let _ = writeln!(out, "{number}  {}", entry.name);
    let _ = match (entry.content, reveal) {
        (Content::Login { username, password }, Reveal::Yes) => {
            writeln!(out, "  user: {username}\n  password: {password}")
        }
        (Content::Login { username, .. }, Reveal::No) => writeln!(
            out,
            "  user: {username}\n  password: {HIDDEN_PASSWORD} (reveal {number} shows it)"
        ),
        (Content::Text(text), _) if text.ends_with('\n') || text.is_empty() => out.write_str(text),
        (Content::Text(text), _) => writeln!(out, "{text}"),
    };
}

/// The entry numbered `number` (from 1) and its index; says so if there is none.
fn numbered<'store, const BYTES: usize>(
    number: &str,
    entries: &'store EntryStore<BYTES>,
    terminal: &mut impl Terminal,
) -> Option<(usize, Entry<'store>)> {
    let found = number
        .parse::<usize>()
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| Some((index, entries.nth(index)?)));
    if found.is_none() {
        let _ = writeln!(Out(terminal), "no entry {number}; list shows the numbers");
    }
    found
}

fn refused(error: AddError, terminal: &mut impl Terminal) {
    let reason = match error {
        AddError::EmptyName => "it has no name",
        AddError::NameTooLong => "the name is too long",
        AddError::UsernameTooLong => "the username is too long",
        AddError::PasswordTooLong => "the password is too long",
        AddError::TextTooLong => "the text is too long",
        AddError::StoreFull => "there is no room left",
        AddError::NoSuchEntry => "that entry is gone",
        AddError::OutOfIds => "every entry number has been used",
    };
    let _ = writeln!(Out(terminal), "not saved: {reason}");
}

const fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Login => "login",
        Kind::Text => "text",
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::boxed::Box;
    use std::string::String;
    use std::vec::Vec;

    #[derive(Default)]
    struct Screen {
        shown: Vec<u8>,
    }

    impl Terminal for Screen {
        fn write(&mut self, bytes: &[u8]) {
            self.shown.extend_from_slice(bytes);
        }
    }

    struct Session {
        shell: Box<Shell>,
        entries: Box<EntryStore<4096>>,
        screen: Screen,
        actions: Vec<Action>,
    }

    impl Session {
        fn new() -> Self {
            let mut entries = Box::new(EntryStore::new());
            entries.add_examples().unwrap();
            let mut shell = Box::new(Shell::IDLE);
            shell.set_access(Access::Open);
            Self {
                shell,
                entries,
                screen: Screen::default(),
                actions: Vec::new(),
            }
        }

        /// Types `text`, returning what the screen showed for it.
        fn type_text(&mut self, text: &str) -> String {
            self.screen.shown.clear();
            for &byte in text.as_bytes() {
                let action = self.shell.input(byte, &mut self.entries, &mut self.screen);
                if action != Action::Nothing {
                    self.actions.push(action);
                }
            }
            String::from_utf8_lossy(&self.screen.shown).into_owned()
        }
    }

    #[test]
    fn list_numbers_every_entry_with_its_kind() {
        let mut session = Session::new();
        let shown = session.type_text("list\r");
        assert!(shown.starts_with("list\n  1  login  Example\n"));
        assert!(shown.contains("  4  text   Typing test\n"));
        assert!(shown.ends_with("> "));
    }

    #[test]
    fn show_hides_the_password_and_reveal_shows_it() {
        let mut session = Session::new();
        let shown = session.type_text("show 1\r");
        assert!(shown.contains("user: hello\n  password: ********"));
        assert!(!shown.contains("world"));
        assert!(
            session
                .type_text("reveal 1\r")
                .contains("password: world\n")
        );
        assert!(
            session
                .type_text("show 5\r")
                .contains("eggs\nflour\nmilk\n> ")
        );
    }

    #[test]
    fn adding_a_login_asks_each_field_and_never_echoes_the_password() {
        let mut session = Session::new();
        let shown = session.type_text("add login\rBank\rme\rs3cret\r");
        assert!(shown.contains("name: Bank\nuser: me\npassword (not shown): \nsaved\n> "));
        assert!(!shown.contains("s3cret"));
        assert_eq!(session.actions, [Action::Saved(EntryId(21))]);
        assert_eq!(
            session.entries.nth(5),
            Some(Entry::login("Bank", "me", "s3cret"))
        );
    }

    #[test]
    fn a_text_ends_at_a_line_holding_only_a_dot() {
        let mut session = Session::new();
        session.type_text("add text\r\nLetter\r\nDear you,\r\n\tthanks.\r\n\r\n.\r\n");
        assert_eq!(
            session.entries.nth(5),
            Some(Entry::text("Letter", "Dear you,\n\tthanks.\n\n"))
        );
    }

    #[test]
    fn editing_keeps_what_an_empty_answer_leaves() {
        let mut session = Session::new();
        let shown = session.type_text("edit 1\r\ruser2\r\r");
        assert!(shown.contains("name [Example]: \nuser [hello]: user2\n"));
        assert_eq!(
            session.entries.nth(0),
            Some(Entry::login("Example", "user2", "world"))
        );
        session.type_text("edit 5\rGroceries\r.\r");
        assert_eq!(
            session.entries.nth(4),
            Some(Entry::text("Groceries", "eggs\nflour\nmilk\n"))
        );
    }

    #[test]
    fn delete_asks_first() {
        let mut session = Session::new();
        assert!(
            session
                .type_text("delete 2\rn\r")
                .contains("delete 2 Mail? (y/n) n\nkept\n")
        );
        assert_eq!(session.entries.len(), 5);
        session.type_text("delete 2\ry\r");
        assert_eq!(session.entries.len(), 4);
        assert_eq!(session.actions, [Action::Removed(EntryId(17))]);
    }

    #[test]
    fn backspace_and_ctrl_u_erase_and_say_so() {
        let mut session = Session::new();
        let shown = session.type_text("lisx\x7ft\r");
        assert!(shown.starts_with("lisx\x08 \x08t\n  1"));
        let shown = session.type_text("junk\x15help\r");
        assert!(shown.contains("commands"));
        assert_eq!(shown.matches("\x08 \x08").count(), 4);
    }

    #[test]
    fn backspace_erases_a_whole_character_and_not_past_the_line() {
        let mut session = Session::new();
        session.type_text("add text\rN\rab\r\u{e9}\x7f\x7f\x7fc\r.\r");
        assert_eq!(session.entries.nth(5), Some(Entry::text("N", "ab\nc\n")));
    }

    #[test]
    fn ctrl_c_abandons_an_entry_half_typed() {
        let mut session = Session::new();
        let shown = session.type_text("add login\rHalf\ruser\x03");
        assert!(shown.ends_with("^C\n> "));
        assert_eq!(session.entries.len(), 5);
        assert!(session.shell.draft.body.bytes.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn arrow_keys_are_ignored() {
        let mut session = Session::new();
        let shown = session.type_text("li\x1b[A\x1b[Dst\r");
        assert!(shown.starts_with("list\n  1"));
    }

    #[test]
    fn a_full_field_rings_the_bell_and_takes_nothing_more() {
        let mut session = Session::new();
        let long = "n".repeat(MAX_NAME_BYTES + 2);
        let shown = session.type_text(&std::format!("add login\r{long}\r"));
        assert_eq!(shown.matches('\x07').count(), 2);
        session.type_text("u\rp\r");
        assert_eq!(session.entries.nth(5).unwrap().name.len(), MAX_NAME_BYTES);
    }

    #[test]
    fn unknown_commands_and_numbers_are_explained() {
        let mut session = Session::new();
        assert!(
            session
                .type_text("frobnicate\r")
                .contains("unknown command; type help")
        );
        assert!(session.type_text("show 9\r").contains("no entry 9"));
        assert!(session.type_text("show x\r").contains("no entry x"));
        assert!(session.type_text("\r").ends_with("\n> "));
    }

    #[test]
    fn reboot_asks_the_board() {
        let mut session = Session::new();
        session.type_text("reboot\r");
        assert_eq!(session.actions, [Action::Reboot]);
    }

    #[test]
    fn setup_asks_each_secret_twice_echoes_none_and_hands_them_over() {
        let mut session = Session::new();
        session.shell.set_access(Access::NoVault);
        let shown = session.type_text("list\rsetup\rshort\r");
        assert!(shown.contains("there is no vault yet: setup makes one"));
        assert!(shown.contains("that is too short\nrecovery passphrase"));
        let shown = session.type_text("a long passphrase\ra long passphrase\rabxyabxy\rABXYABXY\r");
        assert!(!shown.contains("passphrase\n") && !shown.contains("abxy"));
        assert!(shown.ends_with("working...\n"));
        assert_eq!(session.actions, [Action::Setup]);
        let secrets = session.shell.secrets();
        assert_eq!(secrets.passphrase, b"a long passphrase");
        assert_eq!(secrets.pin, b"ABXYABXY");
        assert_eq!(session.type_text("ignored\r"), "");
        session.shell.board_done("vault made", &mut session.screen);
        assert!(
            session
                .shell
                .draft
                .password
                .bytes
                .iter()
                .all(|&byte| byte == 0)
        );
    }

    #[test]
    fn a_mistyped_confirmation_starts_that_secret_again() {
        let mut session = Session::new();
        session.shell.set_access(Access::NoVault);
        let shown = session.type_text("setup\rlong passphrase 1\rlong passphrase 2\r");
        assert!(shown.ends_with("the two differ; again from the start\nrecovery passphrase (12 characters or more; not shown): "));
        session.type_text("long passphrase 1\rlong passphrase 1\rABXYABXZ\r");
        let shown = session.type_text("ABXYABXY\rAAAAAAAA\r");
        assert!(shown.ends_with("the two differ; again\nPIN: 8 of the letters A, B, X, Y, as the device's keys are marked (not shown): "));
        assert!(session.actions.is_empty());
    }

    #[test]
    fn locked_allows_only_unlock_and_hands_over_the_passphrase() {
        let mut session = Session::new();
        session.shell.set_access(Access::Locked);
        assert!(session.type_text("show 1\r").contains("locked: unlock"));
        session.type_text("unlock\rmy passphrase here\r");
        assert_eq!(session.actions, [Action::Unlock]);
        assert_eq!(session.shell.secrets().passphrase, b"my passphrase here");
    }

    #[test]
    fn an_open_vault_can_lock_and_take_a_new_pin() {
        let mut session = Session::new();
        session.type_text("lock\r");
        assert_eq!(session.type_text("ignored while the board locks\r"), "");
        session.shell.board_done("locked", &mut session.screen);
        session.type_text("pin\rxyxyxyxy\rxyxyxyxy\r");
        assert_eq!(session.actions, [Action::Lock, Action::NewPin]);
        assert_eq!(session.shell.secrets().pin, b"XYXYXYXY");
        assert!(session.type_text("").is_empty());
    }

    #[test]
    fn without_a_card_everything_but_the_vault_works() {
        let mut session = Session::new();
        session.shell.set_access(Access::Unsaved);
        assert!(session.type_text("lock\r").contains("no SD card"));
        assert!(session.type_text("list\r").contains("Example"));
    }

    #[test]
    fn a_new_entry_needs_a_name() {
        let mut session = Session::new();
        let shown = session.type_text("add text\r\r");
        assert!(shown.ends_with("a name is needed\nname: "));
    }
}
