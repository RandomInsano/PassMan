//! The pass_man app: the password manager itself, linked at 0x8000 where the GPU firmware starts it.
//!
//! The Pirate Audio's screen shows the quick menu, worked with the hat's four buttons; a username,
//! tab, password or text item sent from there is typed out over USB as a keyboard, one report per
//! pass of the main loop. The entries come from the encrypted vault on the SD card
//! ([`pass_man_pi_zero::vault_session`]): the screen asks for the PIN, the console's `unlock` for
//! the recovery passphrase, and a card without a vault waits for the console's `setup`.
//!
//! The console is UART0; on hardware the USB link runs beside it. `update` on either takes a new
//! build of this app (`tools/deploy.sh` sends it), saves it as the SD card's `app.img`, and
//! restarts into it; `reboot` restarts.
#![no_std]
#![no_main]

use core::cell::RefCell;

use critical_section::Mutex;
use pass_man_core::entry_store::EntryId;
use pass_man_core::entry_store::EntryStore;
use pass_man_core::fixed_vec::FixedVec;
use pass_man_core::keyboard::{Report, Typing, Untypeable};
use pass_man_core::platform::Clock;
use pass_man_core::quick_menu::{
    Answer, Gate, Key, LockNote, Pin, Question, QuickMenu, Redraw, Response, TypeRequest, TypingEnd,
};
use pass_man_core::shell::{Access, Action, Secrets, Shell, Terminal};
use pass_man_core::ui::framebuffer::{FrameBuffer, SIDE};
use pass_man_core::vault;
use pass_man_pi_zero::console::{Console, KeySend};
use pass_man_pi_zero::firmware_update::{self, APP_FILE, BACKUP_FILE, Update, UpdateState};
use pass_man_pi_zero::log;
use pass_man_pi_zero::pirate_audio::{self, Display, PirateAudio};
use pass_man_pi_zero::timer::SystemTimer;
use pass_man_pi_zero::vault_session::{
    PinOutcome, SecretChange, SessionError, State, VaultSession,
};
use pass_man_pi_zero::watchdog::Watchdog;
use pass_man_pi_zero::{HANG_TIMEOUT_MICROS, log_line};

/// Room for entries, packed: at least thirty of the longest text items, or hundreds of logins.
const ENTRY_STORE_BYTES: usize = 1024 * 1024;
/// The most keys one pass of the main loop can see pressed: one per button pin.
const MOST_KEYS_AT_ONCE: usize = 5;
/// The vault locks itself after this long without a key pressed or a byte typed (unless it has no
/// secret, when locking would only open it again), and the console's permission ends.
const IDLE_LOCK_MICROS: u64 = 10 * 60 * 1_000_000;
/// Pixels `mipidsi` gathers per SPI write.
const DISPLAY_BUFFER_BYTES: usize = 512;

type Entries = EntryStore<ENTRY_STORE_BYTES>;

/// The mailbox message the GPU answers USB's power-on in (nothing under QEMU, which has no USB).
#[cfg(not(feature = "qemu"))]
type UsbPowerMessage = pass_man_pi_zero::mmio::PropertyBuffer;
#[cfg(feature = "qemu")]
struct UsbPowerMessage;
/// USB's power-on, under way while the display starts.
#[cfg(not(feature = "qemu"))]
type UsbPower<'message> = Option<pass_man_pi_zero::mailbox::PowerRequest<'message>>;
#[cfg(feature = "qemu")]
type UsbPower<'message> = core::marker::PhantomData<&'message ()>;

/// The entries live in `.bss`, not on the 32 KiB stack.
static ENTRIES: Mutex<RefCell<Entries>> = Mutex::new(RefCell::new(EntryStore::new()));

/// The screen is drawn here first and sent to the display in one pass, so it never flickers. 112 KiB,
/// so in `.bss` like the entries.
static FRAME: Mutex<RefCell<FrameBuffer>> = Mutex::new(RefCell::new(FrameBuffer::BLACK));

/// The console's shell holds a whole text item as it is typed, so it lives in `.bss` too.
static SHELL: Mutex<RefCell<Shell>> = Mutex::new(RefCell::new(Shell::IDLE));

/// The shell's output goes into the log, which every console shows.
struct LogTerminal;

/// Everything the main loop services besides the consoles.
struct Board<'display> {
    timer: SystemTimer,
    watchdog: Watchdog,
    hat: PirateAudio,
    menu: QuickMenu,
    /// `None` when the display didn't start; its backlight then stays off.
    display: Option<Display<'display>>,
    /// What is being typed, if anything.
    typist: Option<Typist>,
    vault: VaultSession,
    /// New firmware arriving over the console, if `update` was typed.
    update: Option<Update>,
    /// Whether the console may use the open vault.
    trust: ConsoleTrust,
    /// The consoles' terminal session ([`Console::session`]) as of this pass.
    session: u32,
    /// When a key was last pressed or a byte typed (system timer microseconds).
    last_used_micros: u64,
}

/// Whether the console may use the open vault. A program on the computer can open the console as
/// easily as a person can, so a person at the device allows it first ([`Question::UseConsole`]),
/// unless the console itself proved it knows the vault (the passphrase, or `setup`). Either lasts
/// for one terminal session, until the vault locks, or until the device sits unused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsoleTrust {
    NotYet,
    /// For this session.
    Allowed(u32),
}

/// Which secret the console is changing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Secret {
    Pin,
    Passphrase,
}

/// Whether the console asked for a reboot this pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RebootAsked {
    No,
    Yes,
}

/// Typing part of an entry, read from the entries afresh for every report.
struct Typist {
    request: TypeRequest,
    typing: Typing,
    /// How it will have ended once the reports run out.
    end: TypingEnd,
}

/// Called by the boot code once the stack and `.bss` are ready.
#[unsafe(no_mangle)]
#[expect(unsafe_code, reason = "the boot assembly calls this symbol by name")]
extern "C" fn boot_main() -> ! {
    let mut timer = SystemTimer;
    let started_micros = timer.now_micros();
    let mut watchdog = Watchdog;
    watchdog.feed(HANG_TIMEOUT_MICROS);
    log_line!(
        "\npass_man {} on Raspberry Pi Zero",
        env!("CARGO_PKG_VERSION")
    );
    let hat = PirateAudio::init(&mut timer);
    let vault = VaultSession::start(timer, || watchdog.feed(HANG_TIMEOUT_MICROS));
    // The GPU powers USB on while the display starts and the menu is drawn; nothing in between may
    // use the mailbox.
    let mut usb_message = UsbPowerMessage::new();
    let usb_power = request_usb_power(&mut usb_message, &timer);
    let mut display_buffer = [0_u8; DISPLAY_BUFFER_BYTES];
    let display = start_display(&mut display_buffer, &mut timer);
    let mut board = Board::new(timer, watchdog, hat, display, vault);
    board.show_first_screen();
    log_boot_time(started_micros, board.timer.now_micros());
    start_shell();
    start_consoles(&mut board, &mut timer, usb_power)
}

/// Logs how long starting took, counted from when the system timer started (power-on; whether a
/// watchdog reset restarts it too is unverified): the GPU firmware's part (with the boot code's
/// zeroing of `.bss`), then the app's.
fn log_boot_time(started_micros: u64, ready_micros: u64) {
    log_line!(
        "boot: the app started at {} ms and showed the menu {} ms later",
        started_micros.div_ceil(1_000),
        ready_micros.saturating_sub(started_micros).div_ceil(1_000)
    );
}

fn start_shell() {
    critical_section::with(|section| {
        if let Ok(mut shell) = SHELL.borrow(section).try_borrow_mut() {
            shell.start(&mut LogTerminal);
        }
    });
}

/// Starts the display; `None` (logged) if it doesn't answer.
fn start_display<'buffer>(
    buffer: &'buffer mut [u8],
    timer: &mut SystemTimer,
) -> Option<Display<'buffer>> {
    match pirate_audio::start_display(buffer, timer) {
        Ok(display) => {
            log_line!("display: started");
            Some(display)
        }
        Err(error) => {
            log_line!("display: did not start: {error:?}");
            None
        }
    }
}

impl Terminal for LogTerminal {
    fn write(&mut self, bytes: &[u8]) {
        log::bytes(bytes);
    }
}

/// The change the console typed: the new secret, and the other one as it is now.
const fn secret_change(secret: Secret, typed: Secrets<'_>) -> SecretChange<'_> {
    match secret {
        Secret::Pin => SecretChange::Pin {
            new: typed.pin,
            passphrase: typed.passphrase,
        },
        Secret::Passphrase => SecretChange::Passphrase {
            new: typed.passphrase,
            pin: typed.pin,
        },
    }
}

/// What the console says when a secret was not changed.
fn change_refused(error: &SessionError) -> &'static str {
    match error {
        SessionError::Vault(vault::Error::WrongSecret) => {
            "not changed: the vault's other secret was wrong"
        }
        SessionError::TooSoon { seconds } => {
            log_line!("vault: {seconds} s to wait after wrong tries");
            "not changed: too soon after a wrong try"
        }
        SessionError::WouldLoseEntries => {
            "not changed: some stored entries can't be opened, and would be lost"
        }
        other @ (SessionError::NoCard
        | SessionError::WrongState(_)
        | SessionError::Store(_)
        | SessionError::Vault(_)
        | SessionError::Busy) => {
            log_line!("vault: not changed: {other:?}");
            "not changed (see the log)"
        }
    }
}

/// Gives one typed byte to the shell.
fn type_into_shell(byte: u8) -> Action {
    critical_section::with(|section| {
        let shell = SHELL.borrow(section).try_borrow_mut();
        let entries = ENTRIES.borrow(section).try_borrow_mut();
        match (shell, entries) {
            (Ok(mut shell), Ok(mut entries)) => shell.input(byte, &mut entries, &mut LogTerminal),
            (Err(_), _) | (_, Err(_)) => Action::Nothing,
        }
    })
}

/// Runs `action` on the shell and the entries; `None` if either is already borrowed.
fn with_shell_and_entries<Output>(
    action: impl FnOnce(&mut Shell, &mut Entries) -> Output,
) -> Option<Output> {
    critical_section::with(|section| {
        let mut shell = SHELL.borrow(section).try_borrow_mut().ok()?;
        let mut entries = ENTRIES.borrow(section).try_borrow_mut().ok()?;
        Some(action(&mut shell, &mut entries))
    })
}

/// Runs `action` on the entries; `None` if they are already borrowed (cannot happen while interrupts
/// stay off).
fn with_entries<Output>(action: impl FnOnce(&mut Entries) -> Output) -> Option<Output> {
    critical_section::with(|section| {
        let mut entries = ENTRIES.borrow(section).try_borrow_mut().ok()?;
        Some(action(&mut entries))
    })
}

impl Typist {
    fn report(&self, entries: &Entries) -> Option<Report> {
        self.typing.report(self.request.text(entries)?)
    }

    fn report_sent(&mut self, entries: &Entries) {
        if let Some(text) = self.request.text(entries) {
            self.typing.report_sent(text);
        }
    }

    fn stop(&mut self) {
        self.typing.stop();
        self.end = TypingEnd::Stopped;
    }
}

impl<'display> Board<'display> {
    /// The board at start: the home screen, nothing typed, the console not yet allowed.
    fn new(
        timer: SystemTimer,
        watchdog: Watchdog,
        hat: PirateAudio,
        display: Option<Display<'display>>,
        vault: VaultSession,
    ) -> Self {
        Self {
            timer,
            watchdog,
            hat,
            menu: QuickMenu::new(),
            display,
            typist: None,
            vault,
            update: None,
            trust: ConsoleTrust::NotYet,
            session: 0,
            last_used_micros: timer.now_micros(),
        }
    }
}

impl Board<'_> {
    /// Passes button presses to the menu.
    fn service_hat(&mut self) {
        let now_micros = self.timer.now_micros();
        let mut keys = FixedVec::<Key, MOST_KEYS_AT_ONCE>::new();
        self.hat.poll(now_micros, |key| {
            let _ = keys.try_push(key);
        });
        for index in 0..keys.len() {
            if let Some(&key) = keys.get(index) {
                self.press(key);
            }
        }
    }

    fn press(&mut self, key: Key) {
        self.last_used_micros = self.timer.now_micros();
        let menu = &mut self.menu;
        match with_entries(|entries| menu.press(key, entries)) {
            Some(Response::Redraw) => self.draw_menu(),
            Some(Response::Type(request)) => self.start_typing(request),
            Some(Response::StopTyping) => {
                if let Some(typist) = self.typist.as_mut() {
                    log_line!("typing: stopping");
                    typist.stop();
                }
            }
            Some(Response::Pin(pin)) => self.try_pin(&pin),
            Some(Response::Lock) => self.lock_vault(),
            Some(Response::Answer(question, answer)) => {
                self.draw_menu();
                self.answered(question, answer);
            }
            Some(Response::Unchanged) | None => {}
        }
    }

    /// Takes one byte from the console: new firmware, or typing for the shell once the console
    /// may use what the vault holds. Typing before that is dropped and the device asks.
    fn take_console_byte(&mut self, byte: u8) -> RebootAsked {
        self.last_used_micros = self.timer.now_micros();
        if let Some(update) = self.update.as_mut() {
            update.take(byte);
            return RebootAsked::No;
        }
        if self.vault.state() == State::Open && self.trust != ConsoleTrust::Allowed(self.session) {
            if self.menu.question().is_none() {
                self.ask(Question::UseConsole);
            }
            if self.trust != ConsoleTrust::Allowed(self.session) {
                return RebootAsked::No;
            }
        }
        let action = type_into_shell(byte);
        if action == Action::Reboot {
            return RebootAsked::Yes;
        }
        self.act(action);
        RebootAsked::No
    }

    /// Puts `question` on the screen and says so on the console. QEMU has no buttons, so there
    /// it is allowed at once.
    fn ask(&mut self, question: Question) {
        log_line!(
            "{}",
            match question {
                Question::UseConsole => "console: allow it on the device (X), then type again",
                Question::Update => "update: waiting for the device: X installs it, Y refuses",
                Question::Wipe => "wipe: waiting for the device: X erases, Y keeps the vault",
            }
        );
        if cfg!(feature = "qemu") {
            log_line!("qemu: {question:?} allowed: QEMU has no buttons to answer with");
            return self.answered(question, Answer::Allow);
        }
        if self.menu.ask(question) == Redraw::Needed {
            self.draw_menu();
        }
    }

    /// Acts on a question's answer.
    fn answered(&mut self, question: Question, answer: Answer) {
        match (question, answer) {
            (Question::UseConsole, Answer::Allow) => {
                self.trust = ConsoleTrust::Allowed(self.session);
                log_line!("console: allowed on the device; type again");
            }
            (Question::UseConsole, Answer::Refuse) => log_line!("console: refused on the device"),
            (Question::Update, Answer::Allow) => self.start_update(),
            (Question::Wipe, Answer::Allow) => self.wipe_vault(),
            (Question::Update | Question::Wipe, Answer::Refuse) => {
                with_shell_and_entries(|shell, _| {
                    shell.board_done("refused on the device", &mut LogTerminal);
                });
            }
        }
    }

    /// Follows the consoles' terminal session: when it changes, whoever types may be someone
    /// else, so the permission ends and an open question is refused.
    fn follow_session(&mut self, session: u32) {
        if session == self.session {
            return;
        }
        self.session = session;
        self.trust = ConsoleTrust::NotYet;
        if let Some(question) = self.menu.question() {
            if self.menu.stop_asking() == Redraw::Needed {
                self.draw_menu();
            }
            self.answered(question, Answer::Refuse);
        }
    }

    /// After a spell without use: the console's permission ends, and the vault locks (unless it
    /// has no secret, when locking would only open it again).
    fn lock_when_idle(&mut self) {
        let now = self.timer.now_micros();
        if now.saturating_sub(self.last_used_micros) < IDLE_LOCK_MICROS || self.update.is_some() {
            return;
        }
        self.last_used_micros = now;
        self.trust = ConsoleTrust::NotYet;
        if self.vault.state() == State::Open && !self.vault.is_unprotected() {
            log_line!(
                "vault: locked after {} minutes without use",
                IDLE_LOCK_MICROS / 60_000_000
            );
            self.lock_vault();
        }
    }

    /// Shows on the screen and the console what the vault allows now.
    fn show_vault_state(&mut self) {
        let (gate, access) = match self.vault.state() {
            State::NoCard => (Gate::Open, Access::Unsaved),
            State::Unreadable => (Gate::Open, Access::Unreadable),
            State::NoVault => {
                self.load_demo_entries();
                (Gate::NeedsSetup, Access::NoVault)
            }
            State::Locked => (Gate::Locked(self.lock_note()), Access::Locked),
            State::Open => (Gate::Open, Access::Open),
        };
        let protection = self.vault.protection();
        with_shell_and_entries(|shell, _| {
            shell.set_access(access);
            shell.set_protection(protection);
        });
        self.set_gate(gate);
    }

    /// Erases the vault (the console's `wipe`, already confirmed) and shows what the vault allows
    /// now: no vault, so demo mode.
    fn wipe_vault(&mut self) {
        let (vault, watchdog) = (&mut self.vault, &mut self.watchdog);
        let wiped =
            with_entries(|entries| vault.wipe(entries, || watchdog.feed(HANG_TIMEOUT_MICROS)));
        let message = match wiped {
            Some(Ok(())) => "the vault is erased; setup makes a new one",
            Some(Err(error)) => {
                log_line!("vault: not erased: {error:?}");
                "erasing failed (see the log): the vault is locked"
            }
            None => "erasing failed: the entries were busy",
        };
        with_shell_and_entries(|shell, _| shell.board_done(message, &mut LogTerminal));
        self.show_vault_state();
    }

    /// Puts the two demo entries in the store for demo mode (nothing else can be in it: there is
    /// no vault, and the console's `setup` clears the store).
    fn load_demo_entries(&self) {
        let loaded = with_entries(|entries| {
            if entries.is_empty() {
                entries.clear();
                let _ = entries.add_demo();
            }
        });
        if loaded.is_none() {
            log_line!("menu: could not load the demo entries");
        }
    }

    /// What the lock screen should say when nothing else happened: no PIN, a wait, or ready.
    fn lock_note(&self) -> LockNote {
        if !self.vault.pin_enabled() {
            return LockNote::PinOff;
        }
        match self.vault.pin_wait_seconds() {
            0 => LockNote::Ready,
            seconds => LockNote::Wait { seconds },
        }
    }

    /// Lets the menu scroll a long name in focus, drawing when it moved.
    fn tick_menu(&mut self) {
        let now_micros = self.timer.now_micros();
        let menu = &mut self.menu;
        if with_entries(|entries| menu.tick(now_micros, entries)) == Some(Redraw::Needed) {
            self.draw_menu();
        }
    }

    /// Counts a PIN wait down on the screen, once a second, until the PIN pad is back.
    fn tick_lock_wait(&mut self) {
        if let Gate::Locked(LockNote::Wait { seconds }) = self.menu.gate()
            && self.vault.pin_wait_seconds() != seconds
        {
            let note = self.lock_note();
            self.set_gate(Gate::Locked(note));
        }
    }

    /// Shows what the vault allows at start. The screen is drawn even when the menu thinks nothing
    /// changed (an unprotected vault opens to the menu's starting gate), and only then is the
    /// backlight lit, so the panel's power-on noise is never seen.
    fn show_first_screen(&mut self) {
        self.open_if_unprotected();
        self.show_vault_state();
        self.draw_menu();
        pirate_audio::light_backlight();
    }

    /// Opens a vault that has no secret to wait for.
    fn open_if_unprotected(&mut self) {
        let (vault, watchdog) = (&mut self.vault, &mut self.watchdog);
        match with_entries(|entries| vault.open_unprotected(entries, watchdog)).flatten() {
            Some(Ok(count)) => log_line!("vault: opened (it has no secret); {count} entries"),
            Some(Err(error)) => log_line!("vault: not opened: {error:?}"),
            None => {}
        }
    }

    fn set_gate(&mut self, gate: Gate) {
        if self.menu.set_gate(gate) == Redraw::Needed {
            self.draw_menu();
        }
    }

    /// A whole PIN was pressed: tries it, showing "checking" while Argon2id runs.
    fn try_pin(&mut self, pin: &Pin) {
        self.set_gate(Gate::Locked(LockNote::Checking));
        let (vault, watchdog) = (&mut self.vault, &mut self.watchdog);
        let outcome =
            with_entries(|entries| vault.unlock_with_pin(pin.as_bytes(), entries, watchdog));
        let note = match outcome {
            Some(PinOutcome::Opened(count)) => {
                log_line!("vault: opened with the PIN; {count} entries");
                return self.show_vault_state();
            }
            Some(PinOutcome::Wrong { tries_left }) => match self.vault.pin_wait_seconds() {
                0 => LockNote::WrongPin { tries_left },
                seconds => LockNote::Wait { seconds },
            },
            Some(PinOutcome::Wait { seconds }) => LockNote::Wait { seconds },
            Some(PinOutcome::Off) => LockNote::PinOff,
            Some(PinOutcome::Failed(error)) => {
                log_line!("vault: PIN not checked: {error:?}");
                LockNote::Ready
            }
            None => LockNote::Ready,
        };
        self.set_gate(Gate::Locked(note));
    }

    /// Acts on what the console asked for (all but a reboot, which waits for the consoles).
    fn act(&mut self, action: Action) {
        match action {
            Action::Saved(id) => self.entry_saved(id),
            Action::Removed(id) => self.entry_removed(id),
            Action::Setup => self.setup(),
            Action::Unlock => self.unlock_with_passphrase(),
            Action::NewPin => self.new_secret(Secret::Pin),
            Action::NewPassphrase => self.new_secret(Secret::Passphrase),
            Action::Lock => self.lock_vault(),
            Action::Wipe => self.ask(Question::Wipe),
            Action::Update => self.ask(Question::Update),
            Action::Reboot | Action::Nothing => {}
        }
    }

    /// Locks the vault (from the console's `lock` or the menu's back key on home) and shows the
    /// lock screen.
    fn lock_vault(&mut self) {
        self.trust = ConsoleTrust::NotYet;
        if self.menu.question() == Some(Question::UseConsole)
            && self.menu.stop_asking() == Redraw::Needed
        {
            self.draw_menu();
        }
        let vault = &mut self.vault;
        with_shell_and_entries(|shell, entries| {
            vault.lock(entries);
            shell.board_done("locked", &mut LogTerminal);
        });
        self.show_vault_state();
    }

    /// Takes the console's next bytes as new firmware, if there is a card to save it to.
    fn start_update(&mut self) {
        if self.vault.card().is_none() {
            self.finish_update("there is no SD card to save firmware to");
            return;
        }
        self.update = Some(Update::start(self.timer));
        log_line!("update: ready");
    }

    /// Installs a received image (returning [`RebootAsked::Yes`] to start it), or gives the
    /// console back if the transfer failed or went quiet.
    fn service_update(&mut self) -> RebootAsked {
        let Some(state) = self.update.as_ref().map(Update::state) else {
            return RebootAsked::No;
        };
        match state {
            UpdateState::Receiving => RebootAsked::No,
            UpdateState::Received(length) => self.install_update(length),
            UpdateState::Failed(error) => {
                log_line!("update: transfer failed: {error:?}");
                self.finish_update("update failed: the transfer was damaged")
            }
            UpdateState::TimedOut => self.finish_update("update failed: nothing arrived for 10 s"),
        }
    }

    fn install_update(&mut self, length: u32) -> RebootAsked {
        self.update = None;
        let (vault, watchdog) = (&self.vault, &mut self.watchdog);
        let Some(card) = vault.card() else {
            return self.finish_update("there is no SD card to save firmware to");
        };
        match firmware_update::install(card, length, || watchdog.feed(HANG_TIMEOUT_MICROS)) {
            Ok(()) => {
                log_line!(
                    "update: saved {length} bytes to {APP_FILE} (the old one is {BACKUP_FILE}); \
                     restarting"
                );
                RebootAsked::Yes
            }
            Err(error) => {
                log_line!("update: not installed: {error:?}");
                self.finish_update("update failed: not installed (see the log)")
            }
        }
    }

    fn finish_update(&mut self, message: &str) -> RebootAsked {
        self.update = None;
        log_line!("update: {message}");
        with_shell_and_entries(|shell, _| shell.board_done(message, &mut LogTerminal));
        RebootAsked::No
    }

    fn entry_saved(&mut self, id: EntryId) {
        if self.vault.state() == State::Open
            && let Some(Err(error)) = with_entries(|entries| self.vault.save(id, entries))
        {
            log_line!("vault: the change was NOT written to the SD card: {error:?}");
        }
        self.entries_changed();
    }

    fn entry_removed(&mut self, id: EntryId) {
        let (vault, watchdog) = (&mut self.vault, &mut self.watchdog);
        if vault.state() == State::Open
            && let Some(Err(error)) = with_entries(|entries| vault.forget(id, entries, watchdog))
        {
            log_line!("vault: the deletion was NOT written to the SD card: {error:?}");
        }
        self.entries_changed();
    }

    fn setup(&mut self) {
        let (vault, watchdog) = (&mut self.vault, &mut self.watchdog);
        let (trust, session) = (&mut self.trust, self.session);
        with_shell_and_entries(|shell, entries| {
            let secrets = shell.secrets();
            let made = vault.setup(secrets.passphrase, secrets.pin, entries, watchdog);
            let message = match made {
                Ok(()) => {
                    *trust = ConsoleTrust::Allowed(session);
                    "the vault is made and open"
                }
                Err(error) => {
                    log_line!("vault: not made: {error:?}");
                    "the vault was not made (see the log)"
                }
            };
            shell.board_done(message, &mut LogTerminal);
        });
        self.show_vault_state();
    }

    fn unlock_with_passphrase(&mut self) {
        let (vault, watchdog) = (&mut self.vault, &mut self.watchdog);
        let (trust, session) = (&mut self.trust, self.session);
        with_shell_and_entries(|shell, entries| {
            let passphrase = shell.secrets().passphrase;
            let message = match vault.unlock_with_passphrase(passphrase, entries, watchdog) {
                Ok(count) => {
                    log_line!("vault: opened with the passphrase; {count} entries");
                    *trust = ConsoleTrust::Allowed(session);
                    "unlocked"
                }
                Err(SessionError::Vault(vault::Error::WrongSecret)) => "wrong passphrase",
                Err(SessionError::Vault(vault::Error::NoPassphrase)) => {
                    "this vault has no passphrase: use the PIN on the device"
                }
                Err(SessionError::TooSoon { seconds }) => {
                    log_line!("vault: {seconds} s to wait before the next passphrase");
                    "not tried: too soon after a wrong passphrase"
                }
                Err(error) => {
                    log_line!("vault: not opened: {error:?}");
                    "not unlocked (see the log)"
                }
            };
            shell.board_done(message, &mut LogTerminal);
        });
        self.show_vault_state();
    }

    /// Seals the secret typed for `pin` or `passphrase` (none if empty) into the vault.
    fn new_secret(&mut self, secret: Secret) {
        let (vault, watchdog) = (&mut self.vault, &mut self.watchdog);
        with_shell_and_entries(|shell, entries| {
            let change = secret_change(secret, shell.secrets());
            let set = vault.change_secret(change, entries, watchdog);
            let message = match set {
                Ok(()) if vault.is_unprotected() => {
                    "done: with no PIN and no passphrase the vault now opens by itself"
                }
                Ok(()) => "done",
                Err(error) => change_refused(&error),
            };
            shell.board_done(message, &mut LogTerminal);
        });
        self.show_vault_state();
    }

    /// Starts typing what `request` names, unless it holds a character a US keyboard can't type.
    fn start_typing(&mut self, request: TypeRequest) {
        let started = with_entries(|entries| request.text(entries).map(Typing::start)).flatten();
        match started {
            Some(Ok(typing)) => {
                log_line!("typing: {request:?}");
                self.typist = Some(Typist {
                    request,
                    typing,
                    end: TypingEnd::Finished,
                });
                if self.menu.typing_started() == Redraw::Needed {
                    self.draw_menu();
                }
            }
            Some(Err(Untypeable { byte_offset })) => log_line!(
                "typing: {request:?} has a character a US keyboard can't type at byte \
                 {byte_offset}; nothing typed"
            ),
            None => log_line!("typing: {request:?} is not there"),
        }
    }

    /// Sends the next keyboard report of the text being typed, if the host has read the last.
    fn service_typing(&mut self, consoles: &mut impl Console) {
        let Some(typist) = self.typist.as_mut() else {
            return;
        };
        let Some(report) = with_entries(|entries| typist.report(entries)).flatten() else {
            log_line!(
                "typing: {:?}, {} bytes typed",
                typist.end,
                typist.typing.typed_bytes()
            );
            let end = typist.end;
            return self.finish_typing(end);
        };
        self.last_used_micros = self.timer.now_micros();
        match consoles.send_key_report(&report) {
            KeySend::Sent => {
                with_entries(|entries| typist.report_sent(entries));
            }
            KeySend::Busy => {}
            KeySend::NoKeyboard => {
                log_line!("typing: no USB keyboard here");
                self.finish_typing(TypingEnd::Stopped);
            }
        }
    }

    fn finish_typing(&mut self, end: TypingEnd) {
        self.typist = None;
        let menu = &mut self.menu;
        if with_entries(|entries| menu.typing_ended(end, entries)) == Some(Redraw::Needed) {
            self.draw_menu();
        }
    }

    /// The console changed the entries: the menu's and the typing's indexes are out of date.
    fn entries_changed(&mut self) {
        if let Some(typist) = self.typist.as_mut() {
            typist.stop();
        }
        if self.menu.go_home() == Redraw::Needed {
            self.draw_menu();
        }
    }

    fn draw_menu(&mut self) {
        let Self { display, menu, .. } = self;
        let Some(display) = display.as_mut() else {
            return;
        };
        let sent = critical_section::with(|section| {
            let entries = ENTRIES.borrow(section).try_borrow().ok()?;
            let mut frame = FRAME.borrow(section).try_borrow_mut().ok()?;
            let Ok(()) = menu.draw(&entries, &mut *frame);
            let last = u16::try_from(SIDE.saturating_sub(1)).unwrap_or(0);
            Some(display.set_pixels(0, 0, last, last, frame.pixels()))
        });
        if let Some(Err(error)) = sent {
            log_line!("display: drawing failed: {error:?}");
        }
    }
}

#[cfg(feature = "qemu")]
impl UsbPowerMessage {
    const fn new() -> Self {
        Self
    }
}

/// Asks the GPU to power USB on, without waiting for it.
#[cfg(not(feature = "qemu"))]
fn request_usb_power<'message>(
    message: &'message mut UsbPowerMessage,
    timer: &SystemTimer,
) -> UsbPower<'message> {
    pass_man_pi_zero::dwc2::request_power(message, timer)
}

#[cfg(feature = "qemu")]
const fn request_usb_power<'message>(
    _message: &'message mut UsbPowerMessage,
    _timer: &SystemTimer,
) -> UsbPower<'message> {
    core::marker::PhantomData
}

/// Starts the USB link, the only console on hardware, and runs the main loop with it. The UART is
/// left alone: its receive pin picked up noise as typing when touched. If the USB core can't be
/// powered or isn't the expected one, the loop runs without a console (the menu still works).
#[cfg(not(feature = "qemu"))]
fn start_consoles(board: &mut Board<'_>, _timer: &mut SystemTimer, usb_power: UsbPower<'_>) -> ! {
    use pass_man_pi_zero::console::{NoConsole, UsbLink};
    use pass_man_pi_zero::dwc2::{self, Dwc2Bus};

    let Some(hardware) = usb_power.and_then(|power| dwc2::start(power, &board.timer)) else {
        run(board, &mut NoConsole)
    };
    let allocator = usb_device::bus::UsbBusAllocator::new(Dwc2Bus::new(hardware));
    match UsbLink::new(&allocator, UsbLink::APP_SERIAL) {
        Some(mut usb) => run(board, &mut usb),
        None => {
            log_line!("usb: device description rejected");
            run(board, &mut NoConsole)
        }
    }
}

/// QEMU has no USB: the UART on its terminal is the console.
#[cfg(feature = "qemu")]
fn start_consoles(board: &mut Board<'_>, timer: &mut SystemTimer, _usb_power: UsbPower<'_>) -> ! {
    use pass_man_pi_zero::console::UartConsole;
    use pass_man_pi_zero::uart::Uart;

    run(board, &mut UartConsole::new(Uart::init(timer)))
}

/// The main loop: keep the watchdog fed, service the consoles and the hat.
fn run(board: &mut Board<'_>, consoles: &mut impl Console) -> ! {
    loop {
        board.watchdog.feed(HANG_TIMEOUT_MICROS);
        board.service_hat();
        board.tick_lock_wait();
        board.tick_menu();
        board.lock_when_idle();
        board.follow_session(consoles.session());
        let mut reboot_asked = RebootAsked::No;
        consoles.poll(&mut |byte| {
            if board.take_console_byte(byte) == RebootAsked::Yes {
                reboot_asked = RebootAsked::Yes;
            }
        });
        board.service_typing(consoles);
        if reboot_asked == RebootAsked::Yes {
            reboot(board, consoles, "rebooting on request");
        }
        if board.service_update() == RebootAsked::Yes {
            reboot(board, consoles, "starting the new firmware");
        }
    }
}

/// Logs `reason`, sends the whole log, and resets the board.
fn reboot(board: &mut Board<'_>, consoles: &mut impl Console, reason: &str) -> ! {
    log_line!("{reason}");
    consoles.flush();
    board.watchdog.reset_now()
}
