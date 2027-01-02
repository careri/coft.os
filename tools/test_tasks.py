#!/usr/bin/env python3
"""Kernel tasks test (step 11): two tasks interleave their output, and ticks keep coming.

    tools/test_tasks.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Boots the kernel with COM1 on a socket, runs it to `kernel::boot_done`, waits for the prompt, then
types over COM1:
  * `uptime` (seconds at the start)
  * `count 20`: two tasks print `a 1` … `a 20` and `b 1` … `b 20`, 0.3 s apart. They never yield,
    so only the timer can switch between them
  * `ps` while they run: kmain, count-a and count-b
  * after both reached 20: `ps` again (only kmain: the others exited and were reaped), and,
    10 s after the first, `uptime` (it grew by about the time that passed: the timer kept running)
  * `ab`, then Ctrl+T (0x14): `^T`, the process view (kmain), then the prompt and `ab` again;
    Ctrl+C drops the line

The task lines arrive between prompts and echoed keys, so they are matched by pattern anywhere in
the COM1 text, never by position.

Checks: all 40 lines arrive, in order per task; they interleave (the first `b` line comes before
the last `a` line); `ps` lists the three tasks, then only kmain; Ctrl+T shows the view and the typed line again; the uptime grew by at least the
wall-clock time minus 2 s over at least 10 s.

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import sys
import time

from qemu_session import QemuSession, kernel_path, main_wrapper
from test_command_line import answer, boot, check, typed

LINES = 20
# A task line can follow the prompt on its row ("> a 1"): the prompt has no line end.
COUNT_LINE = re.compile(r"^(?:> )?([ab]) (\d+)$", re.MULTILINE)
RUN_FOR = 10  # seconds from the first `uptime` to the last: "ticks keep coming for many seconds"
# A row of the process view (`ps`, Ctrl+T): pid, ppid, state, ticks, name, cwd, files, waits.
PS_ROW = re.compile(r"^\s*(?P<pid>\d+)\s+(?P<ppid>\d+|-)\s+(?P<state>ready|running|blocked|exited)\s+(?P<ticks>\d+)"
                    r"\s+(?P<name>\S+)\s+(?P<cwd>\S+)\s+(?P<files>\d+|-)\s+(?P<waits>\d+|-)\s*$", re.MULTILINE)
PS_HEADER = " pid ppid state      ticks  name"
UPTIME = re.compile(r"uptime (\d+) s \(\d+ ticks\)")


def uptime(session: QemuSession) -> int | None:
    found = [m for m in map(UPTIME.search, answer(session, typed(session, "uptime\r"))) if m]
    return int(found[0].group(1)) if found else None


def ps_rows(text: str) -> list[dict[str, str]]:
    """The rows of the process view found anywhere in `text`, as dicts of the columns."""
    return [m.groupdict() for m in PS_ROW.finditer(text)]


def ps_names(session: QemuSession) -> list[str]:
    """The task names in the answer to `ps`, found anywhere between the command and the next prompt."""
    before = len(session.serial_output())
    answer(session, typed(session, "ps\r"))
    return [row["name"] for row in ps_rows(session.serial_output()[before:])]


def ctrl_t_at_the_prompt(session: QemuSession) -> str:
    """Type `ab`, then Ctrl+T: the COM1 text until the prompt and `ab` are shown again."""
    before = session.serial_output()
    session.serial_write("ab")
    session.wait_for_serial(lambda text: "ab" in text[len(before):], "the echo of ab")
    session.serial_write("\x14")
    after = session.wait_for_serial(lambda text: "> ab" in text[len(before) + 2:], "the prompt and ab again")
    session.serial_write("\x03")  # drop the line
    session.wait_for_serial(lambda text: "^C" in text[len(after):], "^C")
    return after[len(before):]


def test() -> int:
    kernel = kernel_path(sys.argv)
    with QemuSession(kernel, serial_socket=True) as session:
        boot(session)
        start_wall, start_up = time.monotonic(), uptime(session)
        start = len(session.serial_output())
        answer(session, typed(session, f"count {LINES}\r"))
        time.sleep(1)
        running = ps_names(session)
        done = session.wait_for_serial(
            lambda text: re.search(rf"^(?:> )?a {LINES}$", text[start:], re.MULTILINE)
            and re.search(rf"^(?:> )?b {LINES}$", text[start:], re.MULTILINE),
            f"a {LINES} and b {LINES}", timeout=30)
        time.sleep(0.5)  # the exited tasks are reaped at the next tick
        after = ps_names(session)
        ctrl_t = ctrl_t_at_the_prompt(session)  # after the count lines: nothing prints in between
        time.sleep(max(0.0, RUN_FOR - (time.monotonic() - start_wall)))
        end_up, end_wall = uptime(session), time.monotonic()
        serial = session.serial_output()

    lines = [(m.group(1), int(m.group(2))) for m in COUNT_LINE.finditer(done[start:])]
    a = [n for letter, n in lines if letter == "a"]
    b = [n for letter, n in lines if letter == "b"]
    letters = [letter for letter, _ in lines]
    interleaved = "a" in letters and "b" in letters and letters.index("b") < len(letters) - 1 - letters[::-1].index("a")
    elapsed = end_wall - start_wall
    grew = end_up - start_up if None not in (start_up, end_up) else None
    ok = check({
        f"count: a 1..{LINES} in order": a == list(range(1, LINES + 1)),
        f"count: b 1..{LINES} in order": b == list(range(1, LINES + 1)),
        "count: the two tasks interleave (switched by the timer)": interleaved,
        "ps while counting: kmain, count-a, count-b": sorted(running) == ["count-a", "count-b", "kmain"],
        "ps after: only kmain": after == ["kmain"],
        "Ctrl+T at the prompt: ^T, the view (kmain), then the prompt and the typed text":
            ctrl_t.startswith("ab^T\n" + PS_HEADER) and ctrl_t.endswith("\n> ab")
            and [row["name"] for row in ps_rows(ctrl_t)] == ["kmain"],
        f"uptime grew by the time passed ({elapsed:.1f} s), ticks kept coming":
            grew is not None and elapsed >= RUN_FOR and grew >= elapsed - 2,
    })
    print(f"      uptime {start_up} s -> {end_up} s in {elapsed:.1f} s; order {''.join(letters)}")
    if not ok:
        print(serial)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
