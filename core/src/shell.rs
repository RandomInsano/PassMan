//! The console's text interface: a line terminal for reading, adding, changing and deleting
//! entries, and for the vault's secrets.
//!
//! It works like the device's screen: everything is numbered, and you act on the entry you are on.
//! `list` numbers every entry; typing a number opens that entry (its password hidden) and the
//! prompt becomes `2> `; then plain words act on it: `reveal`, `name`, `user`, `password`,
//! `text`, `delete`. Each change asks for one thing and is saved the moment it is typed. An empty
//! line closes the entry. `add` makes a new login or text item and opens it. A verb can also take
//! a number (`reveal 2`) to act on another entry directly.
//!
//! Sans-IO: [`Shell::input`] takes one typed byte, writes the echo and any reply to a [`Terminal`],
//! and says what the board must do. Line editing: backspace or delete erases a character, Ctrl-U
//! the line, Ctrl-C abandons what is under way; CR, LF and CRLF each end a line once; escape
//! sequences (arrow keys) are ignored. Passwords are never echoed. A field that is full rings the
//! bell and takes nothing more, so nothing is ever cut short. A text item is typed line by line and
//! ends with Ctrl-D or a line holding only `.`.

use core::fmt::{self, Write};

use zeroize::Zeroize;

use crate::entry_store::{
    AddError, Content, Entry, EntryId, EntryStore, Kind, MAX_NAME_BYTES, MAX_PASSWORD_BYTES,
    MAX_TEXT_BYTES, MAX_USERNAME_BYTES,
};
use crate::ui::manual::Manual;
use crate::vault::{MIN_PASSPHRASE_BYTES, PIN_LENGTH, PIN_SYMBOLS};

/// Longest command line, in bytes.
const COMMAND_BYTES: usize = 64;
const BELL: &[u8] = b"\x07";
/// Back one column, blank it, back again.
const ERASE: &[u8] = b"\x08 \x08";
const HIDDEN_PASSWORD: &str = "********";

const HELP: &str = "\
entries:
  list           every entry, numbered
  N              open entry N (its password hidden); the prompt shows N> while it is open
  add            a new login or text item (add login, add text skip the question)
the open entry (or name it: reveal 2, delete 2):
  reveal         show its password
  name           change its name
  user           change its username (a login)
  password       change its password (a login)
  text           replace its text (a text item)
  delete         remove it (asks first)
  (empty line)   close it
the vault:
  setup          make the vault (once)
  unlock         open it with the recovery passphrase
  lock           lock it
  pin            set a new PIN for the device's buttons, or none
  passphrase     set a new recovery passphrase, or none
  wipe           erase it and everything in it (asks first)
the device:
  guide          how to use the device's screen and buttons
  update         install new firmware (tools/deploy.sh sends it)
  reboot         restart
keys: backspace erases a character, ctrl-U the line, ctrl-C abandons, ctrl-D ends a text
";

const WIPE_WARNING: &str = "\
this erases the vault and every entry in it, for good (open or locked, it makes no difference).
type the word erase to go ahead; anything else keeps it: ";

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
    /// Seal the PIN in [`Shell::secrets`] as the new PIN (none if empty), then call
    /// [`Shell::board_done`]. When the vault has a passphrase ([`Shell::set_protection`]), the
    /// secrets' passphrase is the current one, typed to prove it is known.
    NewPin,
    /// Seal the passphrase in [`Shell::secrets`] as the new one (none if empty), then call
    /// [`Shell::board_done`]. When the vault has a PIN, the secrets' PIN is the current one.
    NewPassphrase,
    /// Lock the vault, then call [`Shell::board_done`] and [`Shell::set_access`].
    Lock,
    /// Erase the vault and every entry in it, so there is no vault again, then call
    /// [`Shell::board_done`] and [`Shell::set_access`]. The shell has already asked for
    /// confirmation.
    Wipe,
    /// Take new firmware from the console's next bytes, then call [`Shell::board_done`] if it
    /// fails (on success the device restarts).
    Update,
}

/// What the console may do, as the vault allows; the board sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The vault is locked: only `unlock`. Where the shell starts (first, so a new shell is all
    /// zeros and goes in `.bss`).
    Locked,
    /// There is no vault yet: only `setup`.
    NoVault,
    /// The vault is open: everything.
    Open,
    /// There is nowhere to keep a vault (no SD card): everything, and nothing is kept.
    Unsaved,
    /// The card's vault file can't be read (damaged, or another format): only `wipe`.
    Unreadable,
}

/// Which secrets the vault has: `pin` and `passphrase` ask for the current other one, which the
/// board needs to seal the vault afresh. The board sets it with [`Shell::set_protection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Protection {
    /// Whether there is a recovery passphrase.
    pub passphrase: Presence,
    /// Whether there is a PIN.
    pub pin: Presence,
}

/// Whether a secret is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// Not set (first, so a new shell is all zeros).
    Absent,
    /// Set.
    Present,
}

/// The secrets typed for the board, borrowed from the shell until [`Shell::board_done`].
#[derive(Clone, Copy)]
pub struct Secrets<'shell> {
    /// The passphrase typed for `setup`, `unlock` or `passphrase`; empty for none.
    pub passphrase: &'shell [u8],
    /// The PIN typed for `setup` or `pin`, as button letters; empty for none.
    pub pin: &'shell [u8],
}

/// The console's state: what is being typed and what it is for.
pub struct Shell {
    mode: Mode,
    access: Access,
    protection: Protection,
    /// The entry the console is on (an index into the store), shown in the prompt.
    open: Option<usize>,
    command: Field<COMMAND_BYTES>,
    draft: Draft,
    filter: InputFilter,
}

/// What the line being typed is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Command,
    /// `add` without a kind: login or text?
    ChooseKind,
    /// Typing one part of the draft.
    Typing(Part),
    /// Waiting for y or n before deleting the entry at this index.
    ConfirmDelete(usize),
    /// Waiting for the word `erase` before wiping the vault.
    ConfirmWipe,
    /// Typing a secret, not echoed.
    Secret(SecretStep),
    /// The board is acting on the secrets; typing is ignored until [`Shell::board_done`].
    AwaitingBoard,
}

/// A part of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Name,
    Username,
    Password,
    Text,
}

/// What the draft is for: a whole new entry, asked part by part, or one part of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    NewEntry,
    OnePart,
}

/// How a text was ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextEnd {
    /// A line holding only `.`, which is not part of the text.
    Dot,
    /// Ctrl-D: the line typed so far is part of the text.
    EndOfText,
}

/// Which secret is being typed, and for what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SecretStep {
    flow: Flow,
    ask: Ask,
}

/// What the secrets are being typed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    /// A passphrase, then a PIN, each optional: [`Action::Setup`].
    Setup,
    /// The passphrase: [`Action::Unlock`].
    Unlock,
    /// A new PIN, or none: [`Action::NewPin`].
    NewPin,
    /// A new passphrase, or none: [`Action::NewPassphrase`].
    NewPassphrase,
}

/// Which secret is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Passphrase,
    ConfirmPassphrase,
    Pin,
    ConfirmPin,
    /// The passphrase the vault has now, for a new PIN.
    CurrentPassphrase,
    /// The PIN the vault has now, for a new passphrase.
    CurrentPin,
}

/// An entry being added or changed.
struct Draft {
    kind: Kind,
    target: Target,
    scope: Scope,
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
    EndOfText,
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

/// Whether opening an entry shows its password.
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

/// Shown when setup is left without either secret.
const NO_SECRETS_WARNING: &str = "\
no passphrase and no PIN: the vault will open by itself, and anyone holding the SD card can read it
";

impl Protection {
    /// Neither secret.
    pub const NONE: Self = Self {
        passphrase: Presence::Absent,
        pin: Presence::Absent,
    };
}

impl Flow {
    /// Where the flow starts.
    const fn first(self) -> SecretStep {
        match self {
            Self::Setup | Self::Unlock | Self::NewPassphrase => self.step(Ask::Passphrase),
            Self::NewPin => self.step(Ask::Pin),
        }
    }

    const fn step(self, ask: Ask) -> SecretStep {
        SecretStep { flow: self, ask }
    }

    /// After the passphrase: setup goes on to the PIN, a new passphrase to the current PIN if
    /// there is one; the others are done.
    const fn after_passphrase(self, protection: Protection) -> Option<SecretStep> {
        match (self, protection.pin) {
            (Self::Setup, _) => Some(self.step(Ask::Pin)),
            (Self::NewPassphrase, Presence::Present) => Some(self.step(Ask::CurrentPin)),
            (Self::Unlock | Self::NewPin, _) | (Self::NewPassphrase, Presence::Absent) => None,
        }
    }

    /// After the PIN: a new PIN goes on to the current passphrase if there is one; the others
    /// are done.
    const fn after_pin(self, protection: Protection) -> Option<SecretStep> {
        match (self, protection.passphrase) {
            (Self::NewPin, Presence::Present) => Some(self.step(Ask::CurrentPassphrase)),
            (Self::Setup | Self::Unlock | Self::NewPassphrase, _)
            | (Self::NewPin, Presence::Absent) => None,
        }
    }

    /// What the board is asked to do once the secrets are in.
    const fn handoff(self) -> Action {
        match self {
            Self::Setup => Action::Setup,
            Self::Unlock => Action::Unlock,
            Self::NewPin => Action::NewPin,
            Self::NewPassphrase => Action::NewPassphrase,
        }
    }
}

/// After a secret: the next to ask for, or `None` to hand them to the board; or what was wrong
/// and which to ask for again.
type StepResult = Result<Option<SecretStep>, (&'static str, SecretStep)>;

/// Shown before `setup` asks for anything.
const SETUP_INTRO: &str = "\
The vault can be opened two ways, each optional: a recovery passphrase typed here, and a PIN
pressed on the device's keys. After two wrong PINs each try waits longer; with a passphrase,
ten wrong PINs turn the PIN off until the passphrase sets a new one. Without either, the vault
opens by itself. Keep the passphrase safe: nothing else opens a vault that has only it.
";

/// Formatted output to a terminal.
struct Out<'terminal, Output: Terminal>(&'terminal mut Output);

impl Shell {
    /// A shell waiting for a command. It holds a whole text item as it is typed (over 32 KiB), so
    /// it is a constant for initialising a `static`, never built on the stack.
    pub const IDLE: Self = Self {
        mode: Mode::Command,
        access: Access::Locked,
        protection: Protection::NONE,
        open: None,
        command: Field::new(),
        draft: Draft::EMPTY,
        filter: InputFilter::Plain,
    };

    /// Greets the user, says what the vault allows, and shows the prompt.
    pub fn start(&mut self, terminal: &mut impl Terminal) {
        terminal.write(b"\npass_man console; type help\n");
        terminal.write(access_note(self.access).as_bytes());
        self.prompt(terminal);
    }

    /// Sets what the console may do. The entries may have changed with it, so no entry stays open.
    pub fn set_access(&mut self, access: Access) {
        self.access = access;
        self.open = None;
    }

    /// Sets which secrets the vault has.
    pub const fn set_protection(&mut self, protection: Protection) {
        self.protection = protection;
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
            Typed::EndOfText if self.mode == Mode::Typing(Part::Text) => {
                terminal.write(b"\n");
                return self.finish_text(TextEnd::EndOfText, entries, terminal);
            }
            Typed::EndOfText | Typed::Ignored => {}
        }
        Action::Nothing
    }

    fn type_byte(&mut self, byte: u8, terminal: &mut impl Terminal) {
        let tab_allowed = self.mode == Mode::Typing(Part::Text);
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
        let note: &[u8] = match self.mode {
            Mode::Typing(_) => b"^C (not saved)\n",
            Mode::Command
            | Mode::ChooseKind
            | Mode::ConfirmDelete(_)
            | Mode::ConfirmWipe
            | Mode::Secret(_)
            | Mode::AwaitingBoard => b"^C\n",
        };
        terminal.write(note);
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
            Mode::Command
            | Mode::ChooseKind
            | Mode::ConfirmDelete(_)
            | Mode::ConfirmWipe
            | Mode::AwaitingBoard => shown(&mut self.command, COMMAND_BYTES),
            Mode::Secret(step) => self.draft.secret_field(step.ask),
            Mode::Typing(Part::Name) => shown(&mut self.draft.name, MAX_NAME_BYTES),
            Mode::Typing(Part::Username) => shown(&mut self.draft.body, MAX_USERNAME_BYTES),
            Mode::Typing(Part::Password) => Editing {
                echo: Echo::Hidden,
                ..shown(&mut self.draft.password, MAX_PASSWORD_BYTES)
            },
            Mode::Typing(Part::Text) => Editing {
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
            Mode::Command => self.run_command(entries, terminal),
            Mode::ChooseKind => self.kind_chosen(entries, terminal),
            Mode::Typing(Part::Text) => self.text_line_entered(entries, terminal),
            Mode::Typing(part) => self.part_entered(part, entries, terminal),
            Mode::ConfirmDelete(index) => self.delete_answered(index, entries, terminal),
            Mode::ConfirmWipe => self.wipe_answered(terminal),
            Mode::Secret(step) => self.secret_entered(step, terminal),
            Mode::AwaitingBoard => Action::Nothing,
        }
    }

    /// A secret was typed: checks it, then asks for the next or hands them to the board.
    fn secret_entered(&mut self, step: SecretStep, terminal: &mut impl Terminal) -> Action {
        match self.draft.after(step, self.protection) {
            Ok(Some(next)) => {
                self.ask_secret(next, terminal);
                Action::Nothing
            }
            Ok(None) => {
                if step.flow == Flow::Setup
                    && self.draft.password.length == 0
                    && self.draft.name.length == 0
                {
                    terminal.write(NO_SECRETS_WARNING.as_bytes());
                }
                terminal.write(b"working...\n");
                self.mode = Mode::AwaitingBoard;
                step.flow.handoff()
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
        let prompt = match (step.flow, step.ask) {
            (Flow::Unlock, Ask::Passphrase) => "passphrase (not shown): ",
            (Flow::Setup | Flow::NewPin | Flow::NewPassphrase, Ask::Passphrase) => {
                "passphrase: 12 characters or more, or empty for none (not shown): "
            }
            (_, Ask::ConfirmPassphrase | Ask::ConfirmPin) => "again: ",
            (_, Ask::Pin) => {
                "PIN: 8 of A, B, X, Y as the keys are marked, or empty for none (not shown): "
            }
            (_, Ask::CurrentPassphrase) => "the vault's passphrase now (not shown): ",
            (_, Ask::CurrentPin) => "the vault's PIN now, as letters (not shown): ",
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
            (None, _, _) => {
                self.open = None;
                Action::Nothing
            }
            (Some("help" | "?"), None, _) => {
                terminal.write(HELP.as_bytes());
                Action::Nothing
            }
            (Some("guide"), None, _) => {
                let _ = Manual::write_text(&mut Out(terminal));
                Action::Nothing
            }
            (Some("reboot"), None, _) => return Action::Reboot,
            (Some(verb), argument, None) => self.run_allowed(verb, argument, entries, terminal),
            (Some(_), _, Some(_)) => unknown(terminal),
        };
        if self.mode == Mode::Command {
            self.prompt(terminal);
        }
        action
    }

    /// Runs `verb` if the vault allows it; a bare number opens that entry.
    fn run_allowed<const BYTES: usize>(
        &mut self,
        verb: &str,
        argument: Option<&str>,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let (verb, argument) = match (verb.parse::<usize>(), argument) {
            (Ok(_), None) => ("show", Some(verb)),
            (Ok(_) | Err(_), _) => (verb, argument),
        };
        match allowed(self.access, verb) {
            Ok(()) => self.run_verb(verb, argument, entries, terminal),
            Err(refusal) => {
                let _ = writeln!(Out(terminal), "{refusal}");
                Action::Nothing
            }
        }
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
                self.ask_secret(Flow::Setup.first(), terminal);
            }
            ("unlock", None) => self.ask_secret(Flow::Unlock.first(), terminal),
            ("pin", None) => self.ask_secret(Flow::NewPin.first(), terminal),
            ("passphrase", None) => self.ask_secret(Flow::NewPassphrase.first(), terminal),
            ("lock" | "update", None) => return self.hand_to_board(verb),
            ("wipe", None) => self.ask_wipe(terminal),
            ("list" | "ls", None) => list(entries, terminal),
            ("add", kind) => self.start_add(kind, entries, terminal),
            ("show", number) => self.open_entry(number, Reveal::No, entries, terminal),
            ("reveal", number) => self.open_entry(number, Reveal::Yes, entries, terminal),
            ("name", number) => self.change(Part::Name, number, entries, terminal),
            ("user", number) => self.change(Part::Username, number, entries, terminal),
            ("password", number) => self.change(Part::Password, number, entries, terminal),
            ("text", number) => self.change(Part::Text, number, entries, terminal),
            ("delete", number) => self.ask_delete(number, entries, terminal),
            _ => {
                unknown(terminal);
            }
        }
        Action::Nothing
    }

    /// `lock` or `update`: the board takes over until [`Shell::board_done`].
    fn hand_to_board(&mut self, verb: &str) -> Action {
        self.mode = Mode::AwaitingBoard;
        if verb == "lock" {
            Action::Lock
        } else {
            Action::Update
        }
    }

    /// `add`, `add login` or `add text`: asks what kind when it isn't said.
    fn start_add<const BYTES: usize>(
        &mut self,
        kind: Option<&str>,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        match kind.map(kind_named) {
            None => self.ask(Mode::ChooseKind, entries, terminal),
            Some(Some(kind)) => self.start_new(kind, entries, terminal),
            Some(None) => {
                terminal.write(b"add login, or add text\n");
            }
        }
    }

    fn kind_chosen<const BYTES: usize>(
        &mut self,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let answer = core::str::from_utf8(self.command.as_bytes()).unwrap_or_default();
        match kind_named(answer.trim()) {
            Some(kind) => {
                self.command.clear();
                self.start_new(kind, entries, terminal);
            }
            None if answer.trim().is_empty() => self.back_to_commands(terminal),
            None => {
                self.command.clear();
                self.ask(Mode::ChooseKind, entries, terminal);
            }
        }
        Action::Nothing
    }

    fn start_new<const BYTES: usize>(
        &mut self,
        kind: Kind,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        self.draft.start(kind, Target::New, Scope::NewEntry);
        self.ask(Mode::Typing(Part::Name), entries, terminal);
    }

    /// Opens an entry: prints it (the password only for [`Reveal::Yes`]) and puts the console on
    /// it.
    fn open_entry<const BYTES: usize>(
        &mut self,
        number: Option<&str>,
        reveal: Reveal,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        if let Some((index, entry)) = self.chosen(number, entries, terminal) {
            self.open = Some(index);
            show(index, entry, reveal, terminal);
        }
    }

    /// Asks for one part of an entry; it is saved as soon as it is typed.
    fn change<const BYTES: usize>(
        &mut self,
        part: Part,
        number: Option<&str>,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        let Some((index, entry)) = self.chosen(number, entries, terminal) else {
            return;
        };
        if !part.belongs_to(entry.kind()) {
            let _ = writeln!(
                Out(terminal),
                "{} is a {}: it has no {}",
                entry.name,
                kind_label(entry.kind()),
                part.label()
            );
            return;
        }
        self.open = Some(index);
        self.draft.load(entry, index, part);
        self.ask(Mode::Typing(part), entries, terminal);
    }

    /// The entry `number` names, or else the open one; says what is wrong if there is neither.
    fn chosen<'store, const BYTES: usize>(
        &self,
        number: Option<&str>,
        entries: &'store EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Option<(usize, Entry<'store>)> {
        if let Some(number) = number {
            return numbered(number, entries, terminal);
        }
        let open = self
            .open
            .and_then(|index| Some((index, entries.nth(index)?)));
        if open.is_none() {
            terminal.write(b"which entry? type its number first (list shows them)\n");
        }
        open
    }

    fn ask_delete<const BYTES: usize>(
        &mut self,
        number: Option<&str>,
        entries: &EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) {
        if let Some((index, entry)) = self.chosen(number, entries, terminal) {
            let shown = index.saturating_add(1);
            let _ = write!(Out(terminal), "delete {shown} {}? (y/n) ", entry.name);
            self.mode = Mode::ConfirmDelete(index);
        }
    }

    /// Asks for the word `erase`: a stronger answer than delete's y, as this cannot be undone.
    fn ask_wipe(&mut self, terminal: &mut impl Terminal) {
        terminal.write(WIPE_WARNING.as_bytes());
        self.mode = Mode::ConfirmWipe;
    }

    fn wipe_answered(&mut self, terminal: &mut impl Terminal) -> Action {
        if self.command.as_bytes().trim_ascii() == b"erase" {
            terminal.write(b"erasing...\n");
            self.mode = Mode::AwaitingBoard;
            return Action::Wipe;
        }
        terminal.write(b"kept\n");
        self.back_to_commands(terminal);
        Action::Nothing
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
                self.open = None;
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

    /// A name, username or password was typed. A new entry goes on to its next part; a change to
    /// one part is saved at once (an empty answer leaves it as it was).
    fn part_entered<const BYTES: usize>(
        &mut self,
        part: Part,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        let empty = self.draft.is_empty(part);
        match (self.draft.scope, part) {
            (Scope::OnePart, _) if empty => self.unchanged(terminal),
            (Scope::OnePart, _) | (Scope::NewEntry, Part::Password | Part::Text) => {
                self.commit(entries, terminal)
            }
            (Scope::NewEntry, Part::Name) if empty => {
                terminal.write(b"a name is needed\n");
                self.ask(Mode::Typing(Part::Name), entries, terminal);
                Action::Nothing
            }
            (Scope::NewEntry, Part::Name) => {
                let next = match self.draft.kind {
                    Kind::Login => Part::Username,
                    Kind::Text => Part::Text,
                };
                self.ask(Mode::Typing(next), entries, terminal);
                Action::Nothing
            }
            (Scope::NewEntry, Part::Username) => {
                self.ask(Mode::Typing(Part::Password), entries, terminal);
                Action::Nothing
            }
        }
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
            return self.finish_text(TextEnd::Dot, entries, terminal);
        }
        if draft.body.push(b'\n', MAX_TEXT_BYTES) {
            draft.line_start = draft.body.length;
        } else {
            terminal.write(b"the text is full; end it with ctrl-D\n");
        }
        Action::Nothing
    }

    /// The text is complete: saves it (a change to an existing text left empty keeps the old
    /// one).
    fn finish_text<const BYTES: usize>(
        &mut self,
        end: TextEnd,
        entries: &mut EntryStore<BYTES>,
        terminal: &mut impl Terminal,
    ) -> Action {
        if end == TextEnd::Dot {
            self.draft.body.truncate(self.draft.line_start);
        }
        if self.draft.scope == Scope::OnePart && self.draft.body.length == 0 {
            return self.unchanged(terminal);
        }
        self.commit(entries, terminal)
    }

    fn unchanged(&mut self, terminal: &mut impl Terminal) -> Action {
        terminal.write(b"unchanged\n");
        self.back_to_commands(terminal);
        Action::Nothing
    }

    /// Saves the draft and puts the console on the entry.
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
                self.open = entries.position_of(id);
                let number = self.open.map_or(0, |index| index.saturating_add(1));
                let name = self.draft.name.as_str().unwrap_or_default();
                let _ = writeln!(Out(terminal), "saved {number} {name}");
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
        match mode {
            Mode::ChooseKind => terminal.write(b"login or text? (l/t, empty for neither) "),
            Mode::Typing(part) => {
                let current = match self.draft.target {
                    Target::Existing(index) => entries.nth(index),
                    Target::New => None,
                };
                ask_part(part, current, terminal);
            }
            Mode::Command
            | Mode::ConfirmDelete(_)
            | Mode::ConfirmWipe
            | Mode::Secret(_)
            | Mode::AwaitingBoard => {}
        }
    }

    /// `> `, or `2> ` while entry 2 is open.
    fn prompt(&self, terminal: &mut impl Terminal) {
        match self.open {
            Some(index) => {
                let _ = write!(Out(terminal), "{}> ", index.saturating_add(1));
            }
            None => terminal.write(b"> "),
        }
    }

    fn back_to_commands(&mut self, terminal: &mut impl Terminal) {
        self.draft.clear();
        self.command.clear();
        self.mode = Mode::Command;
        self.prompt(terminal);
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
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl Part {
    /// Whether an entry of `kind` has this part.
    const fn belongs_to(self, kind: Kind) -> bool {
        matches!(
            (self, kind),
            (Self::Name, _)
                | (Self::Username | Self::Password, Kind::Login)
                | (Self::Text, Kind::Text)
        )
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Username => "username",
            Self::Password => "password",
            Self::Text => "text",
        }
    }
}

impl Draft {
    const EMPTY: Self = Self {
        kind: Kind::Login,
        target: Target::New,
        scope: Scope::NewEntry,
        name: Field::new(),
        body: Field::new(),
        password: Field::new(),
        line_start: 0,
    };

    fn start(&mut self, kind: Kind, target: Target, scope: Scope) {
        self.clear();
        self.kind = kind;
        self.target = target;
        self.scope = scope;
    }

    /// Starts a change to `part` of `entry` (at `index`): every other part is copied as it is.
    fn load(&mut self, entry: Entry<'_>, index: usize, part: Part) {
        self.start(entry.kind(), Target::Existing(index), Scope::OnePart);
        fill(&mut self.name, entry.name);
        match entry.content {
            Content::Login { username, password } => {
                fill(&mut self.body, username);
                fill(&mut self.password, password);
            }
            Content::Text(text) => fill(&mut self.body, text),
        }
        match part {
            Part::Name => self.name.clear(),
            Part::Username | Part::Text => self.body.clear(),
            Part::Password => self.password.clear(),
        }
    }

    fn clear(&mut self) {
        self.name.clear();
        self.body.clear();
        self.password.clear();
        self.line_start = 0;
        self.target = Target::New;
        self.scope = Scope::NewEntry;
    }

    /// Whether `part` was left empty.
    fn is_empty(&self, part: Part) -> bool {
        match part {
            Part::Name => self.name.length == 0,
            Part::Username | Part::Text => self.body.length == 0,
            Part::Password => self.password.length == 0,
        }
    }

    /// The field a secret is typed into, and its limit: the passphrase, the PIN, or (to confirm
    /// either) `body`.
    fn secret_field(&mut self, ask: Ask) -> Editing<'_> {
        let (field, limit): (&mut dyn LineEdit, usize) = match ask {
            Ask::Passphrase => (&mut self.password, MAX_PASSWORD_BYTES),
            Ask::ConfirmPassphrase => (&mut self.body, MAX_PASSWORD_BYTES),
            Ask::Pin | Ask::CurrentPin => (&mut self.name, MAX_NAME_BYTES),
            Ask::ConfirmPin => (&mut self.body, MAX_NAME_BYTES),
            Ask::CurrentPassphrase => (&mut self.password, MAX_PASSWORD_BYTES),
        };
        Editing {
            field,
            limit,
            floor: 0,
            echo: Echo::Hidden,
        }
    }

    /// What comes after `step`: the next secret, `None` to hand them to the board, or what was
    /// wrong and which to ask for again.
    fn after(&mut self, step: SecretStep, protection: Protection) -> StepResult {
        match (step.flow, step.ask) {
            (Flow::Unlock, _) | (_, Ask::CurrentPassphrase) => Ok(None),
            (_, Ask::CurrentPin) => {
                self.name.bytes.make_ascii_uppercase();
                Ok(None)
            }
            (flow, Ask::Passphrase) => self.passphrase_checked(flow, protection),
            (flow, Ask::ConfirmPassphrase) => self.passphrase_confirmed(flow, protection),
            (flow, Ask::Pin) => self.pin_checked(flow, protection),
            (flow, Ask::ConfirmPin) => self.pin_confirmed(flow, protection),
        }
    }

    /// An empty passphrase means none; any other must be long enough.
    fn passphrase_checked(&mut self, flow: Flow, protection: Protection) -> StepResult {
        if self.password.length == 0 {
            return Ok(flow.after_passphrase(protection));
        }
        if self.password.length < MIN_PASSPHRASE_BYTES {
            self.password.clear();
            return Err(("that is too short", flow.step(Ask::Passphrase)));
        }
        Ok(Some(flow.step(Ask::ConfirmPassphrase)))
    }

    fn passphrase_confirmed(&mut self, flow: Flow, protection: Protection) -> StepResult {
        let same = self.body.as_bytes() == self.password.as_bytes();
        self.body.clear();
        if !same {
            self.password.clear();
            return Err(("the two differ; again", flow.step(Ask::Passphrase)));
        }
        Ok(flow.after_passphrase(protection))
    }

    /// An empty PIN means none; any other must be [`PIN_LENGTH`] letters from [`PIN_SYMBOLS`]
    /// (upper-cased first).
    fn pin_checked(&mut self, flow: Flow, protection: Protection) -> StepResult {
        if self.name.length == 0 {
            return Ok(flow.after_pin(protection));
        }
        self.name.bytes.make_ascii_uppercase();
        let pin = self.name.as_bytes();
        let valid =
            pin.len() == PIN_LENGTH && pin.iter().all(|letter| PIN_SYMBOLS.contains(letter));
        if !valid {
            self.name.clear();
            return Err(("a PIN is exactly 8 of A, B, X and Y", flow.step(Ask::Pin)));
        }
        Ok(Some(flow.step(Ask::ConfirmPin)))
    }

    /// The PIN typed again must match; then the secrets go on (or to the board).
    fn pin_confirmed(&mut self, flow: Flow, protection: Protection) -> StepResult {
        self.body.bytes.make_ascii_uppercase();
        let same = self.body.as_bytes() == self.name.as_bytes();
        self.body.clear();
        if same {
            return Ok(flow.after_pin(protection));
        }
        self.name.clear();
        Err(("the two differ; again", flow.step(Ask::Pin)))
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
            (_, 0x04) => (Self::Plain, Typed::EndOfText),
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

/// Asks for `part`: of a new entry, or (showing what it holds now) of `current`.
fn ask_part(part: Part, current: Option<Entry<'_>>, terminal: &mut impl Terminal) {
    let mut out = Out(terminal);
    let _ = match (part, current.map(|entry| (entry.name, entry.content))) {
        (Part::Name, Some((name, _))) => write!(out, "name [{name}]: "),
        (Part::Name, None) => write!(out, "name: "),
        (Part::Username, Some((_, Content::Login { username, .. }))) => {
            write!(out, "user [{username}]: ")
        }
        (Part::Username, _) => write!(out, "user: "),
        (Part::Password, Some(_)) => write!(out, "new password (not shown; empty keeps it): "),
        (Part::Password, None) => write!(out, "password (not shown): "),
        (Part::Text, Some(_)) => out.write_str(
            "new text, ending with ctrl-D or a line holding only '.' (empty keeps it):\n",
        ),
        (Part::Text, None) => {
            out.write_str("text, ending with ctrl-D or a line holding only '.':\n")
        }
    };
}

/// Copies `text` into `field`, all of it (it came from the store, so it fits).
fn fill<const CAPACITY: usize>(field: &mut Field<CAPACITY>, text: &str) {
    for &byte in text.as_bytes() {
        field.push(byte, usize::MAX);
    }
}

/// Whether `byte` continues a UTF-8 character rather than starting one.
const fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

/// The kind `word` names: `login` or `l`, `text` or `t`.
fn kind_named(word: &str) -> Option<Kind> {
    match word {
        "login" | "l" => Some(Kind::Login),
        "text" | "t" => Some(Kind::Text),
        _ => None,
    }
}

/// Whether `verb` may run under `access`; if not, why.
const fn allowed(access: Access, verb: &str) -> Result<(), &'static str> {
    match (access, verb.as_bytes()) {
        (Access::NoVault, b"setup" | b"update")
        | (Access::Locked, b"unlock" | b"wipe")
        | (Access::Unreadable, b"wipe") => Ok(()),
        (Access::Unreadable, _) => Err("the vault can't be read (see the log): wipe erases it"),
        (Access::NoVault, b"wipe") => Err("there is no vault to erase"),
        (Access::NoVault, _) => Err("there is no vault yet: setup makes one"),
        (Access::Locked, _) => Err("locked: unlock, or enter the PIN on the device"),
        (Access::Open, b"setup" | b"unlock") => Err("the vault is open already"),
        (Access::Unsaved, b"update") => Err("there is no SD card to save firmware to"),
        (Access::Unsaved, b"setup" | b"unlock" | b"lock" | b"pin" | b"passphrase" | b"wipe") => {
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
        Access::Unreadable => "the vault can't be read (see the log): wipe erases it\n",
    }
}

fn unknown(terminal: &mut impl Terminal) -> Action {
    terminal.write(b"unknown command; type help\n");
    Action::Nothing
}

fn list<const BYTES: usize>(entries: &EntryStore<BYTES>, terminal: &mut impl Terminal) {
    if entries.is_empty() {
        terminal.write(b"no entries yet; add makes one\n");
        return;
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
    let _ = out.write_str("type a number to open one\n");
}

/// Prints the entry at `index`, with what can be done to it.
fn show(index: usize, entry: Entry<'_>, reveal: Reveal, terminal: &mut impl Terminal) {
    let number = index.saturating_add(1);
    let mut out = Out(terminal);
    let _ = writeln!(
        out,
        "{number}  {}  ({})",
        entry.name,
        kind_label(entry.kind())
    );
    let _ = match (entry.content, reveal) {
        (Content::Login { username, password }, Reveal::Yes) => {
            writeln!(out, "   user      {username}\n   password  {password}")
        }
        (Content::Login { username, .. }, Reveal::No) => {
            writeln!(
                out,
                "   user      {username}\n   password  {HIDDEN_PASSWORD}"
            )
        }
        (Content::Text(text), _) if text.ends_with('\n') || text.is_empty() => out.write_str(text),
        (Content::Text(text), _) => writeln!(out, "{text}"),
    };
    let _ = out.write_str(match entry.kind() {
        Kind::Login => "(reveal, user, password, name, delete; empty line closes)\n",
        Kind::Text => "(text, name, delete; empty line closes)\n",
    });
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
    fn list_numbers_every_entry_and_says_how_to_open_one() {
        let mut session = Session::new();
        let shown = session.type_text("list\r");
        assert!(shown.starts_with("list\n  1  login  Example\n"));
        assert!(shown.contains("  4  text   Typing test\n"));
        assert!(shown.ends_with("type a number to open one\n> "));
    }

    #[test]
    fn a_number_opens_the_entry_with_its_password_hidden() {
        let mut session = Session::new();
        let shown = session.type_text("1\r");
        assert!(shown.contains("1  Example  (login)\n   user      hello\n   password  ********\n"));
        assert!(!shown.contains("world"));
        assert!(
            shown.ends_with("empty line closes)\n1> "),
            "the prompt names the entry"
        );
        let shown = session.type_text("5\r");
        assert!(shown.contains("eggs\nflour\nmilk\n(text, name, delete"));
        assert!(shown.ends_with("5> "));
    }

    #[test]
    fn reveal_acts_on_the_open_entry_or_the_one_named() {
        let mut session = Session::new();
        assert!(session.type_text("reveal\r").contains("which entry?"));
        session.type_text("1\r");
        assert!(session.type_text("reveal\r").contains("password  world\n"));
        let shown = session.type_text("reveal 2\r");
        assert!(shown.contains("password  correct-horse-battery-staple"));
        assert!(shown.ends_with("2> "), "naming an entry opens it");
    }

    #[test]
    fn an_empty_line_closes_the_entry() {
        let mut session = Session::new();
        session.type_text("2\r");
        assert_eq!(session.type_text("\r"), "\n> ");
        assert!(session.type_text("delete\r").contains("which entry?"));
    }

    #[test]
    fn adding_a_login_asks_each_part_saves_it_and_opens_it() {
        let mut session = Session::new();
        let shown = session.type_text("add login\rBank\rme\rs3cret\r");
        assert!(shown.contains("name: Bank\nuser: me\npassword (not shown): \nsaved 6 Bank\n6> "));
        assert!(!shown.contains("s3cret"));
        assert_eq!(session.actions, [Action::Saved(EntryId(21))]);
        assert_eq!(
            session.entries.nth(5),
            Some(Entry::login("Bank", "me", "s3cret"))
        );
    }

    #[test]
    fn add_alone_asks_login_or_text() {
        let mut session = Session::new();
        let asked = session.type_text("add\r");
        assert!(asked.ends_with("login or text? (l/t, empty for neither) "));
        assert!(
            session
                .type_text("maybe\r")
                .ends_with("login or text? (l/t, empty for neither) ")
        );
        assert!(session.type_text("t\r").ends_with("name: "));
        session.type_text("Note\rhello\r.\r");
        assert_eq!(session.entries.nth(5), Some(Entry::text("Note", "hello\n")));
        session.type_text("\radd\r");
        assert_eq!(session.type_text("\r"), "\n> ", "an empty answer gives up");
    }

    #[test]
    fn a_text_ends_at_a_lone_dot_or_ctrl_d_and_keeps_its_blank_lines() {
        let mut session = Session::new();
        session.type_text("add text\r\nLetter\r\nDear you,\r\n\tthanks.\r\n\r\n.\r\n");
        assert_eq!(
            session.entries.nth(5),
            Some(Entry::text("Letter", "Dear you,\n\tthanks.\n\n"))
        );
        let shown = session.type_text("add text\rPasted\rfirst\r\rlast line\x04");
        assert!(shown.ends_with("saved 7 Pasted\n7> "));
        assert_eq!(
            session.entries.nth(6),
            Some(Entry::text("Pasted", "first\n\nlast line"))
        );
    }

    #[test]
    fn changing_one_part_asks_only_for_it_and_saves_at_once() {
        let mut session = Session::new();
        session.type_text("1\r");
        let shown = session.type_text("password\rnew secret\r");
        assert!(shown.starts_with(
            "password\nnew password (not shown; empty keeps it): \nsaved 1 Example\n1> "
        ));
        assert!(!shown.contains("new secret"));
        assert_eq!(
            session.entries.nth(0),
            Some(Entry::login("Example", "hello", "new secret"))
        );
        session.type_text("user\rme@example.com\rname\rMy mail\r");
        assert_eq!(
            session.entries.nth(0),
            Some(Entry::login("My mail", "me@example.com", "new secret"))
        );
        assert_eq!(session.actions.len(), 3, "each change is saved");
    }

    #[test]
    fn an_empty_answer_leaves_a_part_unchanged() {
        let mut session = Session::new();
        let shown = session.type_text("1\rpassword\r\r");
        assert!(shown.contains("unchanged\n1> "));
        assert!(session.type_text("user 1\r").contains("user [hello]: "));
        session.type_text("\r");
        assert_eq!(
            session.entries.nth(0),
            Some(Entry::login("Example", "hello", "world"))
        );
        assert!(session.actions.is_empty());
    }

    #[test]
    fn a_text_item_takes_new_text_and_has_no_password() {
        let mut session = Session::new();
        session.type_text("5\r");
        assert!(
            session
                .type_text("password\r")
                .contains("Shopping list is a text: it has no password")
        );
        session.type_text("text\rbread\rbutter\r.\r");
        assert_eq!(
            session.entries.nth(4),
            Some(Entry::text("Shopping list", "bread\nbutter\n"))
        );
        session.type_text("text 5\r.\r");
        assert_eq!(
            session.entries.nth(4).unwrap().content,
            Content::Text("bread\nbutter\n")
        );
    }

    #[test]
    fn delete_asks_first_and_closes_the_entry() {
        let mut session = Session::new();
        session.type_text("2\r");
        assert!(
            session
                .type_text("delete\rn\r")
                .contains("delete 2 Mail? (y/n) n\nkept\n2> ")
        );
        assert_eq!(session.entries.len(), 5);
        assert!(session.type_text("delete\ry\r").ends_with("deleted\n> "));
        assert_eq!(session.entries.len(), 4);
        assert_eq!(session.actions, [Action::Removed(EntryId(17))]);
    }

    #[test]
    fn a_new_vault_state_closes_the_entry() {
        let mut session = Session::new();
        session.type_text("1\r");
        session.shell.set_access(Access::Open);
        assert_eq!(session.type_text("\r"), "\n> ");
    }

    #[test]
    fn the_guide_prints_the_device_manual() {
        let mut session = Session::new();
        session.shell.set_access(Access::Locked);
        let shown = session.type_text("guide\r");
        assert!(shown.contains("The buttons") && shown.contains("[Y]"));
        assert!(session.type_text("help\r").contains("guide"));
    }

    #[test]
    fn backspace_and_ctrl_u_erase_and_say_so() {
        let mut session = Session::new();
        let shown = session.type_text("lisx\x7ft\r");
        assert!(shown.starts_with("lisx\x08 \x08t\n  1"));
        let shown = session.type_text("junk\x15help\r");
        assert!(shown.contains("entries:"));
        assert_eq!(shown.matches("\x08 \x08").count(), 4);
    }

    #[test]
    fn backspace_erases_a_whole_character_and_not_past_the_line() {
        let mut session = Session::new();
        session.type_text("add text\rN\rab\r\u{e9}\x7f\x7f\x7fc\r.\r");
        assert_eq!(session.entries.nth(5), Some(Entry::text("N", "ab\nc\n")));
    }

    #[test]
    fn ctrl_c_abandons_an_entry_half_typed_and_says_it_was_not_saved() {
        let mut session = Session::new();
        let shown = session.type_text("add login\rHalf\ruser\x03");
        assert!(shown.ends_with("^C (not saved)\n> "));
        assert_eq!(session.entries.len(), 5);
        assert!(session.shell.draft.body.bytes.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn ctrl_d_outside_a_text_is_ignored() {
        let mut session = Session::new();
        assert_eq!(session.type_text("li\x04st\r").lines().next(), Some("list"));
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
        assert!(session.type_text("9\r").contains("no entry 9"));
        assert!(session.type_text("show x\r").contains("no entry x"));
        assert!(
            session
                .type_text("add pet\r")
                .contains("add login, or add text")
        );
        assert!(session.type_text("\r").ends_with("\n> "));
    }

    #[test]
    fn reboot_asks_the_board() {
        let mut session = Session::new();
        session.type_text("reboot\r");
        assert_eq!(session.actions, [Action::Reboot]);
    }

    const PASSPHRASE_PROMPT: &str =
        "passphrase: 12 characters or more, or empty for none (not shown): ";
    const PIN_PROMPT: &str =
        "PIN: 8 of A, B, X, Y as the keys are marked, or empty for none (not shown): ";

    #[test]
    fn setup_asks_each_secret_twice_echoes_none_and_hands_them_over() {
        let mut session = Session::new();
        session.shell.set_access(Access::NoVault);
        let shown = session.type_text("list\rsetup\rshort\r");
        assert!(shown.contains("there is no vault yet: setup makes one"));
        assert!(shown.ends_with(&std::format!("that is too short\n{PASSPHRASE_PROMPT}")));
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
    fn setup_takes_an_empty_answer_as_none_and_warns_when_both_are() {
        let mut session = Session::new();
        session.shell.set_access(Access::NoVault);
        let shown = session.type_text("setup\r\r");
        assert!(
            shown.ends_with(PIN_PROMPT),
            "no confirmation for no passphrase"
        );
        assert!(
            session
                .type_text("\r")
                .contains("anyone holding the SD card can read it")
        );
        assert_eq!(session.actions, [Action::Setup]);
        assert!(
            session.shell.secrets().passphrase.is_empty() && session.shell.secrets().pin.is_empty()
        );
        session.shell.board_done("made", &mut session.screen);
        session.shell.set_access(Access::NoVault);
        session.type_text("setup\r\rABABABAB\rABABABAB\r");
        assert_eq!(session.shell.secrets().pin, b"ABABABAB");
    }

    #[test]
    fn a_mistyped_confirmation_starts_that_secret_again() {
        let mut session = Session::new();
        session.shell.set_access(Access::NoVault);
        let shown = session.type_text("setup\rlong passphrase 1\rlong passphrase 2\r");
        assert!(shown.ends_with(&std::format!("the two differ; again\n{PASSPHRASE_PROMPT}")));
        session.type_text("long passphrase 1\rlong passphrase 1\rABXYABXZ\r");
        let shown = session.type_text("ABXYABXY\rAAAAAAAA\r");
        assert!(shown.ends_with(&std::format!("the two differ; again\n{PIN_PROMPT}")));
        assert!(session.actions.is_empty());
    }

    #[test]
    fn passphrase_and_pin_can_be_changed_or_turned_off_when_open() {
        let mut session = Session::new();
        session.type_text("passphrase\ra new passphrase\ra new passphrase\r");
        assert_eq!(session.shell.secrets().passphrase, b"a new passphrase");
        session.shell.board_done("set", &mut session.screen);
        session.type_text("pin\r\r");
        assert!(session.shell.secrets().pin.is_empty());
        assert_eq!(session.actions, [Action::NewPassphrase, Action::NewPin]);
    }

    #[test]
    fn a_new_secret_asks_for_the_other_current_one() {
        let mut session = Session::new();
        session.shell.set_protection(Protection {
            passphrase: Presence::Present,
            pin: Presence::Present,
        });
        let asked = session.type_text("pin\rxyxyxyxy\rxyxyxyxy\r");
        assert!(asked.ends_with("the vault's passphrase now (not shown): "));
        assert!(session.actions.is_empty());
        session.type_text("the old passphrase\r");
        assert_eq!(session.actions, [Action::NewPin]);
        let secrets = session.shell.secrets();
        assert_eq!(secrets.pin, b"XYXYXYXY");
        assert_eq!(secrets.passphrase, b"the old passphrase");
        session.shell.board_done("done", &mut session.screen);

        let asked = session.type_text("passphrase\r\r");
        assert!(asked.ends_with("the vault's PIN now, as letters (not shown): "));
        session.type_text("abxyabxy\r");
        assert_eq!(session.actions, [Action::NewPin, Action::NewPassphrase]);
        let secrets = session.shell.secrets();
        assert!(secrets.passphrase.is_empty());
        assert_eq!(secrets.pin, b"ABXYABXY");
    }

    #[test]
    fn locked_allows_only_unlock_and_hands_over_the_passphrase() {
        let mut session = Session::new();
        session.shell.set_access(Access::Locked);
        assert!(session.type_text("1\r").contains("locked: unlock"));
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
    fn wipe_needs_the_word_erase_and_anything_else_keeps_the_vault() {
        let mut session = Session::new();
        let asked = session.type_text("wipe\r");
        assert!(asked.contains("erases the vault and every entry"));
        assert!(session.type_text("y\r").contains("kept"));
        session.type_text("wipe\r");
        assert!(session.type_text("ERASE please\r").contains("kept"));
        assert!(session.actions.is_empty(), "nothing was asked of the board");
        session.type_text("wipe\r");
        assert!(session.type_text("erase\r").contains("erasing"));
        assert_eq!(session.actions, [Action::Wipe]);
        assert_eq!(session.type_text("ignored while the board works\r"), "");
    }

    #[test]
    fn wipe_works_locked_and_is_refused_with_no_vault_or_no_card() {
        let mut session = Session::new();
        session.shell.set_access(Access::Locked);
        session.type_text("wipe\r");
        session.type_text("erase\r");
        assert_eq!(session.actions, [Action::Wipe]);
        session.shell.board_done("done", &mut session.screen);
        session.shell.set_access(Access::NoVault);
        assert!(session.type_text("wipe\r").contains("no vault to erase"));
        session.shell.set_access(Access::Unsaved);
        assert!(session.type_text("wipe\r").contains("no SD card"));
        assert_eq!(session.actions, [Action::Wipe]);
    }

    #[test]
    fn an_unreadable_vault_allows_only_wipe() {
        let mut session = Session::new();
        session.shell.set_access(Access::Unreadable);
        for refused in ["unlock\r", "list\r", "setup\r", "update\r"] {
            assert!(session.type_text(refused).contains("can't be read"));
        }
        assert!(session.actions.is_empty());
        session.type_text("wipe\r");
        session.type_text("erase\r");
        assert_eq!(session.actions, [Action::Wipe]);
    }

    #[test]
    fn update_waits_for_the_board_and_is_refused_while_locked() {
        let mut session = Session::new();
        session.type_text("update\r");
        assert_eq!(session.actions, [Action::Update]);
        assert_eq!(
            session.type_text("PMLD..."),
            "",
            "the board takes the bytes"
        );
        session
            .shell
            .board_done("update failed", &mut session.screen);
        session.shell.set_access(Access::NoVault);
        session.type_text("update\r");
        session
            .shell
            .board_done("update failed", &mut session.screen);
        session.shell.set_access(Access::Locked);
        assert!(session.type_text("update\r").contains("locked: unlock"));
        session.shell.set_access(Access::Unsaved);
        assert!(
            session
                .type_text("update\r")
                .contains("no SD card to save firmware to")
        );
        assert_eq!(session.actions, [Action::Update, Action::Update]);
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
        let shown = session.type_text("\x03");
        assert!(shown.contains("not saved"));
    }
}
