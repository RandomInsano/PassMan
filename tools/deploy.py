"""Install a pass_man app image on the Pi Zero over USB, through the running app.

Usage: deploy.py APP_IMAGE

1. Open the app's USB serial port (/dev/cu.usbmodempass_man*) with DTR raised, so it shows its log.
2. Type Ctrl-C (clearing anything macOS echoed back while the port opened), then `update`, and wait for `update: ready` (the vault must be open, or not yet made). With the vault open, a person
   first presses X on the device to let this console use it (then `update` is typed again), and
   in any case presses X to allow the update.
3. Send the image (pass_man_core::image_transfer: "PMLD", length, CRC-32, then the image) and wait
   for `update: saved`: the app has written it to the SD card's app.img (the old one as app.bak).
4. Wait for the app to restart and its port to come back.

Standard library only; macOS device names.
"""

import fcntl
import glob
import os
import select
import struct
import sys
import termios
import time
import zlib

APP_PORTS = "/dev/cu.usbmodempass_man*"
READY_SECONDS = 10.0
# Time for a person to press a button on the device.
ASK_SECONDS = 60.0
SAVED_SECONDS = 60.0
RETURN_SECONDS = 30.0
# TIOCMBIS on macOS: set modem lines; DTR | RTS.
SET_MODEM_LINES = 0x8004746C
DTR_AND_RTS = 0x006


def open_port(path):
    """Open a serial port raw (8N1, no echo, modem lines ignored) and raise DTR."""
    fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
    attrs = termios.tcgetattr(fd)
    attrs[0] = 0
    attrs[1] = 0
    attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
    attrs[3] = 0
    attrs[4] = attrs[5] = termios.B115200
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    fcntl.ioctl(fd, SET_MODEM_LINES, struct.pack("I", DTR_AND_RTS))
    return fd


def first_port():
    ports = sorted(glob.glob(APP_PORTS))
    return ports[0] if ports else None


def write_all(fd, data):
    while data:
        select.select([], [fd], [], 1.0)
        try:
            data = data[os.write(fd, data):]
        except BlockingIOError:
            pass


def wait_for(fd, wanted, seconds, seen):
    """Reads the app's log until one of `wanted` appears; returns it (or None) and the log."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        for text in wanted:
            if text in seen:
                return text, seen
        if select.select([fd], [], [], 0.2)[0]:
            try:
                seen += os.read(fd, 4096).decode("utf-8", "replace").replace("\r", "")
            except (BlockingIOError, OSError):
                pass
    return None, seen


CONSOLE_ASKED = "console: allow it on the device"
UPDATE_ASKED = "update: waiting for the device"
ASKED = [CONSOLE_ASKED, UPDATE_ASKED]


def through_the_device(fd, found, seen):
    """Gets a person at the device to allow the console (then types `update` again) and the
    update; returns what the app said last, `update: ready` if both were allowed."""
    if found == CONSOLE_ASKED:
        print("app: press X on the device to let this console use the open vault")
        found, seen = wait_for(fd, ["console: allowed", "console: refused"], ASK_SECONDS, seen)
        if found != "console: allowed":
            return found, seen
        write_all(fd, b"\x03update\r")
        found, seen = wait_for(fd, [UPDATE_ASKED, "update: ready"], READY_SECONDS, seen)
    if found == UPDATE_ASKED:
        print("app: press X on the device to install the update")
        found, seen = wait_for(fd, ["update: ready", "refused on the device"], ASK_SECONDS, seen)
    return found, seen


def send_update(port, image):
    fd = open_port(port)
    try:
        time.sleep(0.5)
        _, seen = wait_for(fd, [], 0.5, "")
        # Ctrl-C first: until open_port made the port raw, macOS echoed the log the app sends on
        # connecting back to it as typing (a "> " left on the line made the command "> update").
        write_all(fd, b"\x03update\r")
        found, seen = wait_for(fd, ASKED + ["update: ready", "locked", "no SD card"], READY_SECONDS, "")
        found, seen = through_the_device(fd, found, seen)
        if found != "update: ready":
            print("app: did not take an update; it said:\n" + seen.strip())
            return False
        started = time.monotonic()
        write_all(fd, struct.pack("<4sII", b"PMLD", len(image), zlib.crc32(image)) + image)
        found, seen = wait_for(fd, ["update: saved", "update: failed"], SAVED_SECONDS, seen)
        elapsed = time.monotonic() - started
    finally:
        try:
            os.close(fd)
        except OSError:
            pass
    if found != "update: saved":
        print("app: the update did not install; it said:\n" + seen.strip())
        return False
    print(f"app: sent {len(image)} bytes to {port} in {elapsed:.1f} s; saved as app.img")
    return True


def came_back(port):
    deadline = time.monotonic() + RETURN_SECONDS
    while os.path.exists(port) and time.monotonic() < deadline:
        time.sleep(0.2)
    while time.monotonic() < deadline:
        if first_port() is not None:
            print(f"app: running again on {first_port()}")
            return True
        time.sleep(0.2)
    print(f"app: did not come back within {RETURN_SECONDS:.0f} s; see the serial console")
    return False


def main(arguments):
    if len(arguments) != 1 or arguments[0].startswith("-"):
        print(__doc__.strip())
        return 2
    with open(arguments[0], "rb") as file:
        image = file.read()
    port = first_port()
    if port is None:
        print("app: not connected (is the Pi's USB port, not PWR, plugged in?)")
        return 1
    if not send_update(port, image):
        return 1
    return 0 if came_back(port) else 1


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except KeyboardInterrupt:
        sys.exit(130)
