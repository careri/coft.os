#!/usr/bin/env python3
"""Keyboard and timer test (step 7): typed keys reach the command line (step 7b), and the uptime on the status row grows.

    tools/test_keyboard.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Boots the kernel in QEMU, paused, with gdb on its stub and the QEMU monitor on a Unix socket:
  * gdb runs to `kernel::boot_done` (the boot got there) and detaches, so the kernel runs on
  * once COM1 shows "interrupts on", the monitor types `echo hi!` and Enter (`shift-1` is `!`)
  * COM1 must then show the command's answer, the line "hi!" (the typed line is "> echo hi!")
  * the status row (screen row 24, read with the monitor's `xp`) shows "uptime N s"; read again
    3 s later, N has grown by 2 to 4

A key typed before `pic::init` cannot be tested here: QEMU
drops input events while the machine is stopped (at a gdb breakpoint), and its PIC takes the next
key after a reset as a new edge anyway. The kernel test `init_drains_a_byte_left_in_the_controller`
checks the drain instead.

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import sys
import time

from qemu_session import QemuSession, SessionError, kernel_path, main_wrapper

INTERRUPTS_ON = "interrupts on"
TYPED = ["e", "c", "h", "o", "spc", "h", "i", "shift-1", "ret"]  # `echo hi!` on the command line
ECHO = "hi!"
STATUS_ROW = 0xB8000 + 24 * 80 * 2  # kernel/src/vga.rs STATUS_ROW
UPTIME = re.compile(r"uptime (\d+) s")
UPTIME_GAP = 3                      # seconds between the two reads
WAIT = 10                           # seconds at most for COM1 to show a line


def wait_for_line(session: QemuSession, predicate, what: str) -> None:
    deadline = time.monotonic() + WAIT
    while time.monotonic() < deadline:
        if any(map(predicate, session.serial_output().splitlines())):
            return
        time.sleep(0.1)
    raise SessionError(f"COM1 shows no {what} within {WAIT} s:\n{session.serial_output()}")


def status_row(session: QemuSession) -> str:
    """The text of screen row 24, from `xp /80hx`: lines of "<address>: 0x0720 0x0775 ..."."""
    answer = session.monitor(f"xp /80hx {STATUS_ROW:#x}")
    cells = [int(word, 16) for line in answer.splitlines() if ":" in line
             for word in line.partition(":")[2].split()]
    return "".join(chr(cell & 0xFF) if 0x20 <= cell & 0xFF < 0x7F else "?" for cell in cells)


def uptime(row: str) -> int | None:
    match = UPTIME.search(row)
    return int(match.group(1)) if match else None


def test() -> int:
    kernel = kernel_path(sys.argv)
    with QemuSession(kernel, monitor_socket=True) as session:
        result = session.run_gdb(["break kernel::boot_done", "continue", "delete"], end="detach")
        result.require_breakpoint()
        print("ok    boot_done reached")
        wait_for_line(session, lambda line: line.startswith(INTERRUPTS_ON), f'"{INTERRUPTS_ON}" line')
        for key in TYPED:
            session.monitor(f"sendkey {key}")
            time.sleep(0.2)  # sendkey releases the key after 100 ms
        try:
            wait_for_line(session, lambda line: line == ECHO, f'"{ECHO}" line')
        except SessionError:
            pass  # reported by the check below
        serial = session.serial_output()
        first = status_row(session)
        time.sleep(UPTIME_GAP)
        second = status_row(session)

    before, after = uptime(first), uptime(second)
    checks = {
        f'COM1: "{ECHO}" echoed': ECHO in serial.splitlines(),
        "status row: uptime shown": before is not None and after is not None,
        f"status row: uptime grew by 2-4 in {UPTIME_GAP} s":
            before is not None and after is not None and 2 <= after - before <= 4,
    }
    for name, ok in checks.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {name}")
    if not all(checks.values()):
        print("--- COM1 ---")
        print(serial)
        print(f"--- status row ---\n{first.rstrip()!r}\n{second.rstrip()!r}")
        return 1
    print(f"      uptime {before} s, then {after} s")
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
