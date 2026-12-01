//! The pass_man app: the password manager itself, linked at 0x20_0000 where the loader puts it.
//!
//! The console is UART0; on hardware the USB link runs beside it. `reboot` on either restarts the
//! board into the loader, which is how `tools/deploy.sh` installs a new build. During bring-up the
//! board also reboots on its own every two minutes.
#![no_std]
#![no_main]

use pass_man_core::bring_up::{RebootSchedule, WatchdogAction};
use pass_man_core::command_line::Command;
use pass_man_pi_zero::console::{Console, UartConsole};
use pass_man_pi_zero::pirate_audio::PirateAudio;
#[cfg(not(feature = "qemu"))]
use pass_man_pi_zero::status_light::Blink;
use pass_man_pi_zero::status_light::StatusLights;
use pass_man_pi_zero::timer::SystemTimer;
use pass_man_pi_zero::uart::Uart;
use pass_man_pi_zero::watchdog::Watchdog;
use pass_man_pi_zero::{HANG_TIMEOUT_MICROS, log_line};

/// Everything the main loop services besides the consoles.
struct Board {
    timer: SystemTimer,
    watchdog: Watchdog,
    schedule: RebootSchedule,
    hat: PirateAudio,
    lights: StatusLights,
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
    let lights = StatusLights::init();
    let hat = PirateAudio::init(&mut timer);
    let mut board = Board {
        timer,
        watchdog,
        schedule,
        hat,
        lights,
    };
    let uart = UartConsole::new(Uart::init(&mut timer));
    start_consoles(&mut board, uart)
}

/// Starts the USB link beside the UART console and runs the main loop with both. If the USB core
/// can't be powered or isn't the expected one, the lights blink fast and the UART runs alone.
#[cfg(not(feature = "qemu"))]
fn start_consoles(board: &mut Board, mut uart: UartConsole) -> ! {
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
fn start_consoles(board: &mut Board, mut uart: UartConsole) -> ! {
    run(board, &mut uart)
}

/// The main loop: keep the watchdog fed until the bring-up reboot, service the consoles and the hat.
fn run(board: &mut Board, consoles: &mut impl Console) -> ! {
    loop {
        if board.schedule.decide(&board.timer) == WatchdogAction::Reset {
            reboot(
                board,
                consoles,
                "bring-up: rebooting to fetch the latest build",
            );
        }
        board.watchdog.feed(HANG_TIMEOUT_MICROS);
        board.hat.poll();
        board.lights.poll(&board.timer);
        match consoles.poll() {
            Some(Command::Reboot) => reboot(board, consoles, "rebooting on request"),
            Some(Command::Unknown) => log_line!("unknown command; try: reboot"),
            Some(Command::TooLong) => log_line!("line too long"),
            Some(Command::Nothing) | None => {}
        }
    }
}

/// Logs `reason`, sends the whole log, and resets the board.
fn reboot(board: &mut Board, consoles: &mut impl Console, reason: &str) -> ! {
    log_line!("{reason}");
    consoles.flush();
    board.watchdog.reset_now()
}
