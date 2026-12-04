"""Boots the QEMU build on blank SD card images and works the console as a person would. A vault
with a passphrase and a PIN: the first boot makes it and adds a login, the second refuses a wrong
passphrase, opens it with the right one and finds the login, changes the passphrase (refused
with a wrong PIN) and deletes an entry, each of which writes the vault afresh into the other file;
the third finds it, refuses the old passphrase and opens with the new. A vault with neither: it opens by
itself on the next boot. An update: the app image is sent over the console and saved (the caller
compares the card's APP.IMG with it). Checks the SD driver, FAT, the vault file, the map, Argon2id,
the sealing, the wipe command and the update path end to end.
Usage: qemu-console-test.py <release dir> <flat app image> <vault card> <unprotected card>
<short card> <update card>. Standard library only; run with python3 -I."""
import os
import select
import struct
import subprocess
import sys
import time
import zlib

STEP_SECONDS = 60

FIRST_BOOT = [
    ("no vault yet", "setup\r"),
    ("passphrase: 12 characters", "correct horse battery\r"),
    ("again: ", "correct horse battery\r"),
    ("PIN:", "abxyabxy\r"),
    ("again: ", "ABXYABXY\r"),
    ("the vault is made and open\n> ", "add login\r"),
    ("name: ", "Bank\r"),
    ("user: ", "me\r"),
    ("password (not shown): ", "s3cret\r"),
    ("saved 1 Bank\n1> ", "reboot\r"),
    ("rebooting on request", None),
]

SECOND_BOOT = [
    ("locked: unlock", "unlock\r"),
    ("passphrase (not shown): ", "not the passphrase\r"),
    ("wrong passphrase\n> ", "unlock\r"),
    ("passphrase (not shown): ", "correct horse battery\r"),
    ("unlocked\n> ", "reveal 1\r"),
    ("password  s3cret\n", "\r"),
    # A new passphrase asks for the PIN as it is now, then writes the vault afresh with a new key
    # into the other file.
    ("> ", "passphrase\r"),
    ("passphrase: 12 characters", "a new passphrase\r"),
    ("again: ", "a new passphrase\r"),
    ("the vault's PIN now", "BBBBBBBB\r"),
    ("not changed: the vault's other secret was wrong\n> ", "passphrase\r"),
    ("passphrase: 12 characters", "a new passphrase\r"),
    ("again: ", "a new passphrase\r"),
    ("the vault's PIN now", "abxyabxy\r"),
    ("vault: written afresh", None),
    ("done\n> ", "add text\r"),
    ("name: ", "Doomed\r"),
    ("'.':\n", "gone soon\r"),
    ("", ".\r"),
    ("saved 2 Doomed\n2> ", "delete\r"),
    ("(y/n) ", "y\r"),
    ("deleted\n", None),
    ("vault: written afresh", "reboot\r"),
    ("rebooting on request", None),
]

# The vault is found again after two rewrites; the old passphrase no longer opens it.
SECOND_BOOT_AFTER_CHANGES = [
    ("locked: unlock", "unlock\r"),
    ("passphrase (not shown): ", "correct horse battery\r"),
    ("wrong passphrase\n> ", "unlock\r"),
    ("passphrase (not shown): ", "a new passphrase\r"),
    ("unlocked\n> ", "list\r"),
    ("login  Bank", "reveal 1\r"),
    ("password  s3cret\n", "reboot\r"),
    ("rebooting on request", None),
]

# Wiping asks first, takes only the word erase, and leaves a card with no vault.
THIRD_BOOT = [
    ("locked: unlock", "wipe\r"),
    ("type the word erase", "no\r"),
    ("kept\n> ", "wipe\r"),
    ("type the word erase", "erase\r"),
    ("the vault is erased; setup makes a new one", "setup\r"),
    ("passphrase: 12 characters", "\r"),
    ("PIN:", "\r"),
    ("the vault is made and open\n> ", "add text\r"),
    ("name: ", "After wipe\r"),
    ("'.':\n", "first line\r"),
    ("", "\r"),
    ("", "third line\r"),
    ("", ".\r"),
    ("saved 1 After wipe\n1> ", "reboot\r"),
    ("rebooting on request", None),
]

FOURTH_BOOT = [
    ("vault: opened (it has no secret); 1 entries", None),
    ("> ", "show 1\r"),
    ("first line\n\nthird line\n(text", "reboot\r"),
    ("rebooting on request", None),
]


UNPROTECTED_FIRST_BOOT = [
    ("no vault yet", "setup\r"),
    ("passphrase: 12 characters", "\r"),
    ("PIN:", "\r"),
    ("the vault is made and open\n> ", "add text\r"),
    ("name: ", "Note\r"),
    ("'.':\n", "kept in the clear\r"),
    ("", ".\r"),
    ("saved 1 Note\n1> ", "reboot\r"),
    ("rebooting on request", None),
]

UNPROTECTED_SECOND_BOOT = [
    ("vault: opened (it has no secret); 1 entries", None),
    ("> ", "show 1\r"),
    ("kept in the clear\n(text", "reboot\r"),
    ("rebooting on request", None),
]


# A vault file cut short is filled out at start, and then holds a vault like any other.
SHORT_FIRST_BOOT = [
    ("VAULT.BIN is 1000000 bytes, not 4194304; filling it out", None),
    ("no vault yet", "setup\r"),
    ("passphrase: 12 characters", "\r"),
    ("PIN:", "\r"),
    ("the vault is made and open\n> ", "add login\r"),
    ("name: ", "Kept\r"),
    ("user: ", "me\r"),
    ("password (not shown): ", "pw\r"),
    ("saved 1 Kept\n1> ", "reboot\r"),
    ("rebooting on request", None),
]

SHORT_SECOND_BOOT = [
    ("vault: opened (it has no secret); 1 entries", None),
]


def update_steps(image):
    frame = struct.pack("<4sII", b"PMLD", len(image), zlib.crc32(image)) + image
    return [
        ("no vault yet", "update\r"),
        ("update: ready", frame),
        ("update: saved", None),
        ("starting the new firmware", None),
    ]


def boot(release, card, steps):
    """Runs QEMU until the steps are done; returns its output, or exits with it on failure."""
    qemu = subprocess.Popen(
        ["qemu-system-arm", "-M", "raspi0", "-display", "none", "-serial", "stdio",
         "-monitor", "none", "-no-reboot", "-kernel", os.path.join(release, "app"),
         "-drive", "if=sd,format=raw,file=" + card],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    output = ""
    seen = 0
    try:
        for expected, typed in steps:
            deadline = time.time() + STEP_SECONDS
            while output.find(expected, seen) < 0:
                if time.time() > deadline or qemu.poll() is not None:
                    fail("no '%s'" % expected, output)
                if select.select([qemu.stdout], [], [], 0.2)[0]:
                    chunk = os.read(qemu.stdout.fileno(), 4096)
                    output += chunk.decode(errors="replace").replace("\r", "")
            seen = output.find(expected, seen) + len(expected)
            if typed is not None:
                qemu.stdin.write(typed if isinstance(typed, bytes) else typed.encode())
                qemu.stdin.flush()
    finally:
        qemu.kill()
        qemu.wait()
    return output


def fail(problem, output):
    sys.stderr.write("QEMU console test: %s. Console output was:\n%s\n" % (problem, output))
    sys.exit(1)


def main():
    release, flat, card, unprotected_card, short_card, update_card = sys.argv[1:7]
    boot(release, card, FIRST_BOOT)
    second = boot(release, card, SECOND_BOOT)
    if "Doomed" in second.split("deleted")[-1]:
        fail("the deleted entry is still listed", second)
    after = boot(release, card, SECOND_BOOT_AFTER_CHANGES)
    if "Doomed" in after:
        fail("the deleted entry came back", after)
    boot(release, card, THIRD_BOOT)
    boot(release, card, FOURTH_BOOT)
    boot(release, unprotected_card, UNPROTECTED_FIRST_BOOT)
    boot(release, unprotected_card, UNPROTECTED_SECOND_BOOT)
    boot(release, short_card, SHORT_FIRST_BOOT)
    boot(release, short_card, SHORT_SECOND_BOOT)
    with open(flat, "rb") as image:
        boot(release, update_card, update_steps(image.read()))


if __name__ == "__main__":
    main()
