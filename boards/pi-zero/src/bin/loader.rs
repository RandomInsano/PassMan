//! The loader: what the GPU firmware starts (`kernel=loader.img`, at 0x8000).
//!
//! It shows up over USB as "pass_man loader" (`/dev/cu.usbmodemloader1` on macOS) and waits a few
//! seconds for `tools/deploy.sh` to send an app image (`pass_man_core::image_transfer`). A complete
//! image with a matching checksum and the app's marker word is started at once. With no offer in
//! time it starts the app the GPU firmware loaded from the SD card (`initramfs app.img` in
//! config.txt); with no app there either it keeps waiting. Its log goes to UART0.
//!
//! Anyone with a USB cable can run code through this. It is for bring-up only and must check a
//! signature, or be left out, before the device holds real secrets.
#![no_std]
#![no_main]

use pass_man_pi_zero::boot::LoadRegion;
use pass_man_pi_zero::console::{Console, UartConsole};
use pass_man_pi_zero::timer::SystemTimer;
use pass_man_pi_zero::uart::Uart;
use pass_man_pi_zero::watchdog::Watchdog;
use pass_man_pi_zero::{HANG_TIMEOUT_MICROS, log_line};

/// Called by the boot code once the stack and `.bss` are ready.
#[unsafe(no_mangle)]
#[expect(unsafe_code, reason = "the boot assembly calls this symbol by name")]
extern "C" fn boot_main() -> ! {
    let mut timer = SystemTimer;
    let mut watchdog = Watchdog;
    watchdog.feed(HANG_TIMEOUT_MICROS);
    log_line!("\npass_man loader {}", env!("CARGO_PKG_VERSION"));
    let mut uart = UartConsole::new(Uart::init(&mut timer));
    // SAFETY: the loader claims the region once, here; loader.x links it entirely below the region.
    #[expect(unsafe_code, reason = "LoadRegion::claim's contract, met above")]
    let mut region = unsafe { LoadRegion::claim() };
    let mut loader = Loader {
        timer,
        watchdog,
        uart: &mut uart,
    };
    loader.offer_usb(&mut region);
    loader.start_app(region)
}

/// What the loader runs on.
struct Loader<'uart> {
    timer: SystemTimer,
    watchdog: Watchdog,
    uart: &'uart mut UartConsole,
}

impl Loader<'_> {
    /// Feeds the watchdog and moves log text. Call on every pass of a waiting loop.
    fn tick(&mut self) {
        self.watchdog.feed(HANG_TIMEOUT_MICROS);
        self.uart.poll(&mut |_| {});
    }

    /// Starts the app in the region, or waits forever if there is none.
    fn start_app(mut self, region: LoadRegion) -> ! {
        if region.holds_app() {
            log_line!("loader: starting the app");
            self.uart.flush();
            region.start_app()
        }
        log_line!("loader: no app in memory and none sent; power-cycle with the host serving one");
        loop {
            self.tick();
        }
    }

    #[cfg(feature = "qemu")]
    fn offer_usb(&mut self, _region: &mut LoadRegion) {
        use pass_man_core::platform::Clock;
        log_line!(
            "loader: no USB in QEMU ({} µs after power-on)",
            self.timer.now_micros()
        );
    }

    /// Waits for an image over USB and leaves it in `region`. Returns when one arrived, or when
    /// the wait ran out and `region` already holds an app.
    #[cfg(not(feature = "qemu"))]
    fn offer_usb(&mut self, region: &mut LoadRegion) {
        use pass_man_pi_zero::console::usb_serial;
        use pass_man_pi_zero::dwc2::{self, Dwc2Bus};

        let Some(hardware) = dwc2::start(&self.timer) else {
            return;
        };
        let allocator = usb_device::bus::UsbBusAllocator::new(Dwc2Bus::new(hardware));
        let Some(mut usb) = usb_serial(&allocator, "pass_man loader", "loader") else {
            log_line!("usb: device description rejected");
            return;
        };
        usb_wait::receive(self, &mut usb, region);
        dwc2::disconnect();
    }
}

#[cfg(not(feature = "qemu"))]
mod usb_wait {
    use pass_man_core::image_transfer::{ImageReceiver, ImageSink, Progress, SinkError};
    use pass_man_core::platform::Clock;
    use pass_man_pi_zero::boot::{LOAD_LIMIT_BYTES, LoadRegion};
    use pass_man_pi_zero::console::UsbSerial;
    use pass_man_pi_zero::log_line;

    use super::Loader;

    /// How long to wait for the host to offer an image when an app is already in memory.
    const OFFER_WINDOW_MICROS: u64 = 5_000_000;
    /// How long to wait once the host has opened the port (raised DTR) or started sending.
    const TRANSFER_WINDOW_MICROS: u64 = 30_000_000;

    /// Writes received image bytes into the load region.
    struct RegionSink<'region>(&'region mut LoadRegion);

    impl ImageSink for RegionSink<'_> {
        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), SinkError> {
            self.0.write(offset, bytes).map_err(|_| SinkError)
        }
    }

    /// Serves the USB port until an app image arrives whole, or the wait runs out with an app in
    /// memory already.
    pub(super) fn receive(
        loader: &mut Loader<'_>,
        usb: &mut UsbSerial<'_>,
        region: &mut LoadRegion,
    ) {
        let started = loader.timer.now_micros();
        let mut receiver = ImageReceiver::new(LOAD_LIMIT_BYTES);
        log_line!("loader: waiting for an image over USB");
        loop {
            loader.tick();
            if usb.device.poll(&mut [&mut usb.port]) {
                take_bytes(usb, &mut receiver, region);
            }
            if finished(loader, usb, &mut receiver, region) {
                return;
            }
            let elapsed = loader.timer.now_micros().saturating_sub(started);
            if out_of_time(elapsed, usb, &receiver, region) {
                log_line!("loader: no image offered");
                return;
            }
        }
    }

    fn take_bytes(usb: &mut UsbSerial<'_>, receiver: &mut ImageReceiver, region: &mut LoadRegion) {
        let mut packet = [0; 64];
        if let Ok(count) = usb.port.read(&mut packet) {
            let bytes = packet.get(..count).unwrap_or_default();
            receiver.push(bytes, &mut RegionSink(region));
        }
    }

    /// Answers a finished transfer. True when a usable app image is in the region.
    fn finished(
        loader: &mut Loader<'_>,
        usb: &mut UsbSerial<'_>,
        receiver: &mut ImageReceiver,
        region: &LoadRegion,
    ) -> bool {
        match receiver.progress() {
            Progress::Complete { length } if region.holds_app() => {
                log_line!("loader: received {length} bytes");
                reply(loader, usb, b"OK\n");
                linger(loader, usb);
                true
            }
            Progress::Complete { .. } => {
                log_line!("loader: refused an image without the app marker");
                reply(loader, usb, b"ERR not an app image\n");
                receiver.restart();
                false
            }
            Progress::Failed(error) => {
                log_line!("loader: transfer failed: {error:?}");
                reply(loader, usb, b"ERR transfer failed\n");
                receiver.restart();
                false
            }
            Progress::Idle | Progress::Receiving => false,
        }
    }

    /// Whether to stop waiting: never while there is no app to fall back on.
    fn out_of_time(
        elapsed: u64,
        usb: &UsbSerial<'_>,
        receiver: &ImageReceiver,
        region: &LoadRegion,
    ) -> bool {
        let engaged = usb.port.dtr() || receiver.progress() == Progress::Receiving;
        let window = match engaged {
            true => TRANSFER_WINDOW_MICROS,
            false => OFFER_WINDOW_MICROS,
        };
        region.holds_app() && elapsed > window
    }

    /// Keeps serving the bus for 200 ms, so the host reads the answer before the device leaves.
    fn linger(loader: &mut Loader<'_>, usb: &mut UsbSerial<'_>) {
        let started = loader.timer.now_micros();
        while loader.timer.now_micros().saturating_sub(started) < 200_000 {
            loader.tick();
            let _ = usb.device.poll(&mut [&mut usb.port]);
        }
    }

    /// Sends `text` to the host, polling until it has gone or 100 ms have passed.
    fn reply(loader: &mut Loader<'_>, usb: &mut UsbSerial<'_>, text: &[u8]) {
        let started = loader.timer.now_micros();
        let mut remaining = text;
        while loader.timer.now_micros().saturating_sub(started) < 100_000 {
            loader.tick();
            let _ = usb.device.poll(&mut [&mut usb.port]);
            if let Ok(sent) = usb.port.write(remaining) {
                remaining = remaining.get(sent..).unwrap_or_default();
            }
            if remaining.is_empty() && usb.port.flush().is_ok() {
                return;
            }
        }
    }
}
