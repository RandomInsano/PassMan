//! The pass_man app: the password manager itself, linked at 0x20_0000 where the loader puts it.
//!
//! The Pirate Audio's screen shows the quick menu, worked with the hat's four buttons; a username,
//! tab, password or text item sent from there is typed out over USB as a keyboard, one report per
//! pass of the main loop. Until
//! there is a vault on the SD card, the entries are the core's made-up examples.
//!
//! The console is UART0; on hardware the USB link runs beside it. `reboot` on either restarts the
//! board into the loader, which is how `tools/deploy.sh` installs a new build. During bring-up the
//! board also reboots on its own every two minutes.
#![no_std]
#![no_main]

use core::cell::RefCell;

use critical_section::Mutex;
use pass_man_core::bring_up::{RebootSchedule, WatchdogAction};
use pass_man_core::entry_store::EntryStore;
use pass_man_core::fixed_vec::FixedVec;
use pass_man_core::keyboard::{Report, Typing, Untypeable};
use pass_man_core::platform::Clock;
use pass_man_core::quick_menu::{Key, QuickMenu, Redraw, Response, TypeRequest, TypingEnd};
use pass_man_core::shell::{Action, Shell, Terminal};
use pass_man_pi_zero::console::{Console, KeySend, UartConsole};
use pass_man_pi_zero::log;
use pass_man_pi_zero::pirate_audio::{self, Display, PirateAudio};
#[cfg(not(feature = "qemu"))]
use pass_man_pi_zero::status_light::Blink;
use pass_man_pi_zero::status_light::StatusLights;
use pass_man_pi_zero::storage::Card;
use pass_man_pi_zero::timer::SystemTimer;
use pass_man_pi_zero::uart::Uart;
use pass_man_pi_zero::watchdog::Watchdog;
use pass_man_pi_zero::{HANG_TIMEOUT_MICROS, log_line};

/// Room for entries, packed: at least thirty of the longest text items, or hundreds of logins.
const ENTRY_STORE_BYTES: usize = 1024 * 1024;
/// The most keys one pass of the main loop can see pressed: one per button pin.
const MOST_KEYS_AT_ONCE: usize = 5;
/// Pixels `mipidsi` gathers per SPI write.
const DISPLAY_BUFFER_BYTES: usize = 512;

type Entries = EntryStore<ENTRY_STORE_BYTES>;

/// The entries live in `.bss`, not on the 32 KiB stack.
static ENTRIES: Mutex<RefCell<Entries>> = Mutex::new(RefCell::new(EntryStore::new()));

/// The console's shell holds a whole text item as it is typed, so it lives in `.bss` too.
static SHELL: Mutex<RefCell<Shell>> = Mutex::new(RefCell::new(Shell::IDLE));

/// The shell's output goes into the log, which every console shows.
struct LogTerminal;

/// Everything the main loop services besides the consoles.
struct Board<'display> {
    timer: SystemTimer,
    watchdog: Watchdog,
    schedule: RebootSchedule,
    hat: PirateAudio,
    lights: StatusLights,
    menu: QuickMenu,
    /// `None` when the display didn't start; the backlight then keeps blinking.
    display: Option<Display<'display>>,
    /// What is being typed, if anything.
    typist: Option<Typist>,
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
    let mut watchdog = Watchdog;
    watchdog.feed(HANG_TIMEOUT_MICROS);
    log_line!(
        "\npass_man {} on Raspberry Pi Zero",
        env!("CARGO_PKG_VERSION")
    );
    let schedule = RebootSchedule::start(&timer, RebootSchedule::DEFAULT_REBOOT_AFTER_MICROS);
    let mut lights = StatusLights::init();
    let hat = PirateAudio::init(&mut timer);
    let uart = UartConsole::new(Uart::init(&mut timer));
    add_example_entries();
    probe_card(timer);
    let mut display_buffer = [0_u8; DISPLAY_BUFFER_BYTES];
    let display = start_display(&mut display_buffer, &mut timer, &mut lights);
    let mut board = Board {
        timer,
        watchdog,
        schedule,
        hat,
        lights,
        menu: QuickMenu::new(),
        display,
        typist: None,
    };
    board.draw_menu();
    start_shell();
    start_consoles(&mut board, uart)
}

fn start_shell() {
    critical_section::with(|section| {
        if let Ok(mut shell) = SHELL.borrow(section).try_borrow_mut() {
            shell.start(&mut LogTerminal);
        }
    });
}

/// Logs what is on the SD card.
fn probe_card(timer: SystemTimer) {
    let summary = Card::open(timer).and_then(|card| card.log_summary());
    if let Err(error) = summary {
        log_line!("sd: not usable: {error:?}");
    }
}

fn add_example_entries() {
    match with_entries(Entries::add_examples) {
        Some(Ok(())) => log_line!("entries: loaded the examples"),
        Some(Err(error)) => log_line!("entries: examples refused: {error:?}"),
        None => log_line!("entries: store busy"),
    }
}

/// Starts the display and lights it; `None` (logged) if it doesn't answer.
fn start_display<'buffer>(
    buffer: &'buffer mut [u8],
    timer: &mut SystemTimer,
    lights: &mut StatusLights,
) -> Option<Display<'buffer>> {
    match pirate_audio::start_display(buffer, timer) {
        Ok(display) => {
            lights.light_display();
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
            Some(Response::Unchanged) | None => {}
        }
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
        self.menu = QuickMenu::new();
        self.draw_menu();
    }

    fn draw_menu(&mut self) {
        let Some(display) = self.display.as_mut() else {
            return;
        };
        let menu = self.menu;
        if let Some(Err(error)) = with_entries(|entries| menu.draw(entries, display)) {
            log_line!("display: drawing failed: {error:?}");
        }
    }
}

/// Starts the USB link beside the UART console and runs the main loop with both. If the USB core
/// can't be powered or isn't the expected one, the lights blink fast and the UART runs alone.
#[cfg(not(feature = "qemu"))]
fn start_consoles(board: &mut Board<'_>, mut uart: UartConsole) -> ! {
    use pass_man_pi_zero::console::UsbLink;
    use pass_man_pi_zero::dwc2::{self, Dwc2Bus};

    let Some(hardware) = dwc2::start(&board.timer) else {
        board.lights.set_blink(Blink::Fault);
        run(board, &mut uart)
    };
    let allocator = usb_device::bus::UsbBusAllocator::new(Dwc2Bus::new(hardware));
    match UsbLink::new(&allocator, UsbLink::APP_SERIAL) {
        Some(usb) => run(board, &mut (uart, usb)),
        None => {
            log_line!("usb: device description rejected");
            board.lights.set_blink(Blink::Fault);
            run(board, &mut uart)
        }
    }
}

#[cfg(feature = "qemu")]
fn start_consoles(board: &mut Board<'_>, mut uart: UartConsole) -> ! {
    run(board, &mut uart)
}

/// The main loop: keep the watchdog fed until the bring-up reboot, service the consoles and the hat.
fn run(board: &mut Board<'_>, consoles: &mut impl Console) -> ! {
    loop {
        if board.schedule.decide(&board.timer) == WatchdogAction::Reset {
            reboot(
                board,
                consoles,
                "bring-up: rebooting to fetch the latest build",
            );
        }
        board.watchdog.feed(HANG_TIMEOUT_MICROS);
        board.service_hat();
        board.lights.poll(&board.timer);
        let mut action = Action::Nothing;
        consoles.poll(&mut |byte| match (type_into_shell(byte), action) {
            (Action::Nothing, _) | (_, Action::Reboot) => {}
            (later @ (Action::Reboot | Action::Saved(_) | Action::Removed(_)), _) => action = later,
        });
        board.service_typing(consoles);
        match action {
            Action::Reboot => reboot(board, consoles, "rebooting on request"),
            Action::Saved(_) | Action::Removed(_) => board.entries_changed(),
            Action::Nothing => {}
        }
    }
}

/// Logs `reason`, sends the whole log, and resets the board.
fn reboot(board: &mut Board<'_>, consoles: &mut impl Console, reason: &str) -> ! {
    log_line!("{reason}");
    consoles.flush();
    board.watchdog.reset_now()
}
