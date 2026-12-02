"""Boots the QEMU build on blank SD card images and works the console as a person would. A vault
with a passphrase and a PIN: the first boot makes it and adds a login, the second refuses a wrong
passphrase, opens it with the right one and finds the login. A vault with neither: it opens by
itself on the next boot. Checks the SD driver, FAT, the vault file, the map, Argon2id and the
sealing end to end. Usage: qemu-vault-test.py <release dir> <card image> <second card image>.
Standard library only; run with python3 -I."""
import os
import select
import subprocess
import sys
import time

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
    ("saved\n> ", "reboot\r"),
    ("rebooting on request", None),
]

SECOND_BOOT = [
    ("locked: unlock", "unlock\r"),
    ("passphrase (not shown): ", "not the passphrase\r"),
    ("wrong passphrase\n> ", "unlock\r"),
    ("passphrase (not shown): ", "correct horse battery\r"),
    ("unlocked\n> ", "reveal 1\r"),
    ("password: s3cret\n> ", "reboot\r"),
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
    ("saved\n> ", "reboot\r"),
    ("rebooting on request", None),
]

UNPROTECTED_SECOND_BOOT = [
    ("vault: opened (it has no secret); 1 entries", None),
    ("> ", "show 1\r"),
    ("kept in the clear\n> ", "reboot\r"),
    ("rebooting on request", None),
]


def boot(release, card, steps):
    """Runs QEMU until the steps are done; returns its output, or exits with it on failure."""
    qemu = subprocess.Popen(
        ["qemu-system-arm", "-M", "raspi0", "-display", "none", "-serial", "stdio",
         "-monitor", "none", "-no-reboot", "-kernel", os.path.join(release, "loader"),
         "-device", "loader,file=" + os.path.join(release, "app"),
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
                qemu.stdin.write(typed.encode())
                qemu.stdin.flush()
    finally:
        qemu.kill()
        qemu.wait()
    return output


def fail(problem, output):
    sys.stderr.write("QEMU vault test: %s. Console output was:\n%s\n" % (problem, output))
    sys.exit(1)


def main():
    release, card, second_card = sys.argv[1], sys.argv[2], sys.argv[3]
    boot(release, card, FIRST_BOOT)
    boot(release, card, SECOND_BOOT)
    boot(release, second_card, UNPROTECTED_FIRST_BOOT)
    boot(release, second_card, UNPROTECTED_SECOND_BOOT)


if __name__ == "__main__":
    main()
