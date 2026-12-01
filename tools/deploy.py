"""Install a pass_man app image on the Pi Zero over USB, through its loader.

Usage: deploy.py APP_IMAGE [--serve]

1. If the app is running (/dev/cu.usbmodemapp*), send it `reboot`, so the board restarts into the
   loader at once instead of at its next two-minute bring-up reboot.
2. Wait for the loader (/dev/cu.usbmodemloader*), send the image (pass_man_core::image_transfer:
   "PMLD", length, CRC-32, then the image), and print the loader's answer. If the answer is lost,
   success is the app's port coming back.

With --serve, keep going: send the image again every time the loader appears (each reboot), until
Ctrl-C. Standard library only; macOS device names.
"""

import glob
import os
import select
import struct
import sys
import termios
import time
import zlib

APP_PORTS = "/dev/cu.usbmodemapp*"
LOADER_PORTS = "/dev/cu.usbmodemloader*"
LOADER_WAIT_SECONDS = 30.0
REPLY_WAIT_SECONDS = 10.0
APP_RETURN_SECONDS = 15.0


def open_port(path):
    """Open a serial port raw: 8N1, no echo, modem lines ignored, blocking writes."""
    fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
    attrs = termios.tcgetattr(fd)
    attrs[0] = 0
    attrs[1] = 0
    attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
    attrs[3] = 0
    attrs[4] = attrs[5] = termios.B115200
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    os.set_blocking(fd, True)
    return fd


def first_port(pattern):
    ports = sorted(glob.glob(pattern))
    return ports[0] if ports else None


def ask_app_to_reboot():
    port = first_port(APP_PORTS)
    if port is None:
        print("app: not connected; waiting for the loader (power-cycle the Pi, or wait for its reboot)")
        return
    try:
        fd = open_port(port)
        os.write(fd, b"reboot\r")
        os.close(fd)
        print(f"app: asked {port} to reboot")
    except OSError as error:
        print(f"app: could not ask {port} to reboot ({error}); waiting for the loader")


def wait_for_loader(timeout):
    deadline = None if timeout is None else time.monotonic() + timeout
    while deadline is None or time.monotonic() < deadline:
        port = first_port(LOADER_PORTS)
        if port is not None:
            return port
        time.sleep(0.1)
    return None


def open_when_ready(port):
    """The device node can appear a moment before it opens; retry briefly."""
    for _ in range(20):
        try:
            return open_port(port)
        except OSError:
            time.sleep(0.1)
    return open_port(port)


def read_reply(fd):
    """The loader's one-line answer. It leaves the bus right after answering, which can end the
    read with an error; what arrived before that still counts."""
    reply = b""
    deadline = time.monotonic() + REPLY_WAIT_SECONDS
    try:
        while b"\n" not in reply and time.monotonic() < deadline:
            ready, _, _ = select.select([fd], [], [], 0.2)
            if ready:
                chunk = os.read(fd, 256)
                if not chunk:
                    break
                reply += chunk
    except OSError:
        pass
    return reply.decode("utf-8", "replace").strip() or "(no answer before it left the bus)"


def send_image(port, image):
    header = struct.pack("<4sII", b"PMLD", len(image), zlib.crc32(image))
    fd = open_when_ready(port)
    try:
        started = time.monotonic()
        os.write(fd, header)
        sent = 0
        while sent < len(image):
            sent += os.write(fd, image[sent : sent + 4096])
        reply = read_reply(fd)
        elapsed = time.monotonic() - started
    finally:
        try:
            os.close(fd)
        except OSError:
            pass
    print(f"loader: sent {len(image)} bytes to {port} in {elapsed:.1f} s; it answered: {reply}")
    return reply == "OK"


def wait_until_gone(port):
    while os.path.exists(port):
        time.sleep(0.2)


def app_came_back(loader_port):
    """Whether the app's port reappears after the loader leaves: success even if the loader's
    answer was lost (older loaders leave the bus as soon as they answer)."""
    wait_until_gone(loader_port)
    deadline = time.monotonic() + APP_RETURN_SECONDS
    while time.monotonic() < deadline:
        port = first_port(APP_PORTS)
        if port is not None:
            print(f"app: running again on {port}")
            return True
        time.sleep(0.1)
    print(f"app: did not come back within {APP_RETURN_SECONDS:.0f} s; see the serial console")
    return False


def main(arguments):
    if not arguments or arguments[0].startswith("-"):
        print(__doc__.strip())
        return 2
    with open(arguments[0], "rb") as file:
        image = file.read()
    serve = "--serve" in arguments[1:]
    ask_app_to_reboot()
    while True:
        port = wait_for_loader(None if serve else LOADER_WAIT_SECONDS)
        if port is None:
            print(f"loader: did not appear within {LOADER_WAIT_SECONDS:.0f} s")
            return 1
        ok = send_image(port, image) or app_came_back(port)
        if not serve:
            return 0 if ok else 1
        wait_until_gone(port)


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except KeyboardInterrupt:
        sys.exit(130)
