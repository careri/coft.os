#!/usr/bin/env python3
"""Command line test (step 7b): commands typed over COM1 and on the keyboard get their answers.

    tools/test_command_line.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Boots the kernel in QEMU with COM1 on a Unix socket (`run.py --serial-socket`, logged to a file)
and the QEMU monitor on another. gdb runs it to `kernel::boot_done` and detaches. Then, after the
first prompt:
  * over COM1: `echo hello world`, `time`, `uptime`, `help`, `disk`, `mem` (frames, memory map, heap), an unknown command, a line edited
    with Backspace, a line dropped with Ctrl-C, an arrow key (ignored), each answer checked as
    whole lines between the echoed line and the next prompt
  * on the keyboard (monitor `sendkey`): `echo k`
  * `clear`: screen rows 0 and 1 (monitor `xp`) hold only the new prompt, and the status row
    (row 24) still shows the uptime
  * `reboot`: "rebooting", then the machine shuts down (`-no-reboot`; the gdb stub's `-no-shutdown`
    keeps QEMU open, so the monitor's `info status` shows it)
A second boot: `halt`: "halted", then the CPU is halted with interrupts off (`info registers`).

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import sys
import time
from datetime import datetime, timezone

from qemu_session import QemuSession, SessionError, kernel_path, main_wrapper

PROMPT = "\n> "
VGA_TEXT = 0xB8000
VGA_WIDTH = 80
STATUS_ROW = 24  # kernel/src/vga.rs
TIME_LINE = re.compile(r"Time \(RTC, UTC\): (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)")
UPTIME_LINE = re.compile(r"uptime \d+ s \(\d+ ticks\)")
COMMANDS = ["clear", "count", "disk", "echo", "halt", "help", "map", "mem", "peek", "ps", "reboot", "run", "time", "uptime"]
MEM_SUMMARY = re.compile(r"frames: (\d+) free of (\d+) \((\d+) MiB usable\)")
MEM_REGION = re.compile(r"0x[0-9a-f]{8}-0x[0-9a-f]{8} (available|reserved|ACPI reclaimable|ACPI NVS|bad)")
MEM_HEAP = re.compile(r"heap: \d+ KiB mapped, \d+ bytes used, \d+ free blocks, largest \d+ bytes")
TIME_SLACK = 10
EFLAGS_IF = 0x200


def boot(session: QemuSession) -> None:
    session.run_gdb(["break kernel::boot_done", "continue", "delete"], end="detach").require_breakpoint()
    session.wait_for_serial(lambda text: PROMPT in text, "first prompt")


def answer(session: QemuSession, send) -> list[str]:
    """Type a line with `send()`; return the answer lines: what follows the echoed line, up to the
    next prompt (which has no line end)."""
    before = session.serial_output()
    prompts = before.count(PROMPT)
    send()
    after = session.wait_for_serial(lambda text: text.count(PROMPT) > prompts, "next prompt")
    lines = after[len(before):].split("\n")
    return lines[1:-1]  # [0]: the echoed line; [-1]: the new prompt


def typed(session: QemuSession, text: str):
    return lambda: session.serial_write(text)


def keys(session: QemuSession, names: list[str]):
    def send():
        for name in names:
            session.monitor(f"sendkey {name}")
            time.sleep(0.15)  # sendkey releases the key after 100 ms
    return send


def screen_row(session: QemuSession, row: int) -> str:
    """The text of one screen row, from `xp /80hx`: lines of "<address>: 0x0720 0x0775 ..."."""
    answer = session.monitor(f"xp /{VGA_WIDTH}hx {VGA_TEXT + row * VGA_WIDTH * 2:#x}")
    cells = [int(word, 16) for line in answer.splitlines() if ":" in line
             for word in line.partition(":")[2].split()]
    return "".join(chr(cell & 0xFF) if 0x20 <= cell & 0xFF < 0x7F else "?" for cell in cells)


def registers(session: QemuSession) -> dict[str, int]:
    text = session.monitor("info registers")
    return {name: int(value, 16) for name, value in re.findall(r"\b(EFL|HLT)=([0-9a-f]+)", text)}


def check(checks: dict[str, bool]) -> bool:
    for name, ok in checks.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {name}")
    return all(checks.values())


def test() -> int:
    kernel = kernel_path(sys.argv)
    results = {}
    with QemuSession(kernel, monitor_socket=True, serial_socket=True) as session:
        boot(session)
        print("ok    first prompt")
        results["echo hello world"] = answer(session, typed(session, "echo hello world\r"))
        results["time"] = answer(session, typed(session, "time\r"))
        host_now = datetime.now(timezone.utc)
        results["uptime"] = answer(session, typed(session, "uptime\r"))
        results["help"] = answer(session, typed(session, "help\r"))
        results["disk"] = answer(session, typed(session, "disk\r"))
        results["mem"] = answer(session, typed(session, "mem\r"))
        results["nope"] = answer(session, typed(session, "nope\r"))
        results["backspace"] = answer(session, typed(session, "echx\x7fo k\r"))
        results["arrow"] = answer(session, typed(session, "\x1b[Aecho up\r"))
        results["ctrl-c"] = answer(session, typed(session, "echo lost\x03"))
        results["keyboard"] = answer(session, keys(session, ["e", "c", "h", "o", "spc", "k", "ret"]))
        results["clear"] = answer(session, typed(session, "clear\r"))
        cleared = [screen_row(session, row) for row in (0, 1, STATUS_ROW)]
        session.serial_write("reboot\r")
        session.wait_for_serial(lambda text: "rebooting\n" in text, '"rebooting"')
        deadline = time.monotonic() + 5
        while "shutdown" not in (status := session.monitor("info status")) and time.monotonic() < deadline:
            time.sleep(0.1)
        serial = session.serial_output()

    with QemuSession(kernel, monitor_socket=True, serial_socket=True) as session:
        boot(session)
        results["halt"] = answer_without_prompt(session)
        time.sleep(0.2)
        halted = registers(session)

    times = [m for m in map(TIME_LINE.fullmatch, results["time"]) if m]
    kernel_now = (datetime.strptime(times[0].group(1), "%Y-%m-%d %H:%M:%S").replace(tzinfo=timezone.utc)
                  if times else None)
    ok = check({
        "echo: hello world": results["echo hello world"] == ["hello world"],
        "time: the RTC line": len(results["time"]) == 1 and kernel_now is not None,
        f"time: within {TIME_SLACK} s of the host (UTC)":
            kernel_now is not None and abs((host_now - kernel_now).total_seconds()) <= TIME_SLACK,
        "uptime: seconds and ticks": len(results["uptime"]) == 1 and bool(UPTIME_LINE.fullmatch(results["uptime"][0])),
        "help: every command, in order": [line.split()[0] for line in results["help"] if line] == COMMANDS,
        "mem: summary, the memory map with an available entry at 1 MiB, then the heap":
            len(results["mem"]) >= 3 and bool(MEM_SUMMARY.fullmatch(results["mem"][0]))
            and all(MEM_REGION.fullmatch(line) for line in results["mem"][1:-1])
            and any(line.startswith("0x00100000-") and line.endswith("available") for line in results["mem"][1:-1])
            and bool(MEM_HEAP.fullmatch(results["mem"][-1])),
        "unknown command": results["nope"] == ["unknown command: nope (try help)"],
        "disk: the disk, ext2 mounted at /, the tree with inode numbers": (
            results["disk"][:1] and results["disk"][0].startswith("disk: ATA primary master, ")
            and "; ext2: 1024-byte blocks, " in results["disk"][0]
            and results["disk"][1:3] == ["mounted at /: ext2, read-write", "  inode      size  path"]
            and results["disk"][3].split() == ["2", "dir", "/"]
            and any(line.split()[2:] == ["/bin/hello"] for line in results["disk"][4:])
            and any(line.split()[1:] == ["dir", "/lost+found/"] for line in results["disk"][4:])),
        "Backspace edits the line": results["backspace"] == ["k"],
        "an arrow key is ignored": results["arrow"] == ["up"],
        "Ctrl-C drops the line": results["ctrl-c"] == [],
        "keyboard: echo k": results["keyboard"] == ["k"],
        "clear: no answer on COM1": results["clear"] == [],
        "clear: row 0 holds only the prompt, row 1 is blank":
            cleared[0].rstrip() == PROMPT.strip() and cleared[1].strip() == "",
        "clear: the status row still shows the uptime": "uptime" in cleared[2],
        "reboot: the machine shuts down (-no-reboot)": "shutdown" in status,
        "halt: halted": results["halt"] == ["halted"],
        "halt: CPU halted, interrupts off":
            halted.get("HLT") == 1 and "EFL" in halted and halted["EFL"] & EFLAGS_IF == 0,
    })
    if not ok:
        print("--- answers ---")
        for name, lines in results.items():
            print(f"{name}: {lines!r}")
        print(f"--- monitor ---\n{status!r}\n{halted!r}")
        print("--- COM1 (first boot) ---")
        print(serial)
        return 1
    return 0


def answer_without_prompt(session: QemuSession) -> list[str]:
    """`halt` prints its line and stops: no prompt follows."""
    before = session.serial_output()
    session.serial_write("halt\r")
    after = session.wait_for_serial(lambda text: "halted\n" in text[len(before):], '"halted"')
    return after[len(before):].split("\n")[1:-1]


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
