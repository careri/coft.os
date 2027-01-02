#!/usr/bin/env python3
"""User mode test (steps 12, 13 and 16): programs run in ring 3, call the kernel, and die alone.

    tools/test_user.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Boots the kernel (run.py builds the user programs and puts them on the ext2 image disk.img, the primary IDE
disk) with COM1 on a socket, runs it to `kernel::boot_done`, waits for the prompt, then types
over COM1:
  * `run` (the programs in /bin)
  * `run hello`: prints `hello from ring 3`, then `hello exited (18)` (what `write` returned)
  * `run badptr`: `write` with a kernel pointer, `badptr exited (-14)` (-EFAULT)
  * `run cli`, `run port`: a privileged instruction, killed by #GP
  * `run kmem`: reads kernel memory, killed by #PF (read, protection, user)
  * `run ownmem`: its own address space, `ownmem exited (1)`
  * `run readkey`, then `x`: the program has the keys (foreground) and blocks in `read` until the
    key comes; `readkey exited (120)`, then the prompt again
  * `run cat hello.txt`: the file's lines (open, read, write; the argument names the file)
  * `run ls`: the entries of / (the cwd of a program `run` starts), `ls exited (3)`: lost+found, bin,
    hello.txt; `run ls /bin`: the programs, `ls exited (21)`
  * `run parent`: `exec` starts hello as its child, `wait` collects 18: `parent exited (118)`;
    hello's own end is not printed (it has a parent)
  * `run spin`, then Ctrl+C (byte 0x03) once it prints `spin: spinning until Ctrl+C`: `spin killed: Ctrl+C`
  * `run parent spin`, then Ctrl+C: it follows parent's `wait` to spin, which is killed;
    `parent exited (200)`
  * `run hello.txt`: not in /bin, no such program; `run /hello.txt`: a text file, refused as a bad ELF
  * `run stat /hello.txt`: a file, mode 0644, owner 0; `run fstest`: every step 16 check passes
    (`fstest exited (0)`); `run wtest`: every step 17 check passes (`wtest exited (0)`); `run ls /hello.txt`: `ls exited (-20)` (−ENOTDIR)
  * after each, `uptime` (the kernel goes on); at the end `ps` (only kmain)

A program started by `run` is in the foreground: the prompt comes back when it has ended. Its lines
are still matched by pattern anywhere in the COM1 text, never by position.

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import sys
import time

from qemu_session import QemuSession, kernel_path, main_wrapper
from test_command_line import answer, boot, check, typed
from test_tasks import ps_names, uptime

PROGRAMS = ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat", "ls", "parent", "spin", "sh", "stat",
            "fstest", "mkdir", "rm", "rmdir", "touch", "cp", "put", "wtest"]
ROOT = ["lost+found", "bin", "hello.txt"]  # the entries of / (mke2fs makes lost+found)
# The command lines typed after `run`, in order.
RUNS = ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat hello.txt", "ls", "ls /bin", "parent",
        "spin", "parent spin", "hello.txt", "/hello.txt", "stat /hello.txt", "fstest", "wtest", "ls /hello.txt"]
# What ends each run, after the optional prompt the line may follow.
ENDS = {
    "hello": r"hello exited \(18\)",
    "badptr": r"badptr exited \(-14\)",
    "cli": r"cli killed: CPU exception #GP general protection \(13\)",
    "port": r"port killed: CPU exception #GP general protection \(13\)",
    "kmem": r"kmem killed: CPU exception #PF page fault \(14\), error code 0x5, "
            r"address 0xc0100000 \(read, protection, user\)",
    "ownmem": r"ownmem exited \(1\)",
    "readkey": r"readkey exited \(120\)",
    "cat hello.txt": r"cat exited \(0\)",
    "ls": r"ls exited \(3\)",
    "ls /bin": r"ls exited \(21\)",
    "parent": r"parent exited \(118\)",
    "spin": r"spin killed: Ctrl\+C",
    "parent spin": r"parent exited \(200\)",
    "hello.txt": r"run: hello\.txt: no such program",
    "/hello.txt": r"run: /hello\.txt: bad ELF: no ELF magic",
    "stat /hello.txt": r"stat exited \(0\)",
    "fstest": r"fstest exited \(0\)",
    "wtest": r"wtest exited \(0\)",
    "ls /hello.txt": r"ls exited \(-20\)",
}
# Typed while the program runs (it has the keys).
TYPED_AFTER = {"readkey": "x", "spin": "\x03", "parent spin": "\x03"}
SPINNING = "spin: spinning until Ctrl+C"
LISTED = re.compile(r"^([\w.]+)\s+\d+ bytes$", re.MULTILINE)


def run_program(session: QemuSession, name: str) -> tuple[str, int | None]:
    """Type `run NAME`, wait for its last line; returns the COM1 text since then and the uptime."""
    start = len(session.serial_output())

    def send():
        session.serial_write(f"run {name}\r")
        if name in TYPED_AFTER:
            if "spin" in name:
                # Ctrl+C only once spin runs, so `parent spin` is surely in `wait` (if parent were
                # killed before it, `parent exited (200)` would never come).
                session.wait_for_serial(lambda text: SPINNING in text[start:], SPINNING, timeout=10)
            time.sleep(0.5)  # it blocks in `read` (or waits) meanwhile
            session.serial_write(TYPED_AFTER[name])

    answer(session, send)  # the prompt comes back once the program has ended
    pattern = re.compile(rf"^(?:> )?{ENDS[name]}", re.MULTILINE)
    text = session.wait_for_serial(lambda text: pattern.search(text[start:]), ENDS[name], timeout=10)[start:]
    return text, uptime(session)


def test() -> int:
    kernel = kernel_path(sys.argv)
    with QemuSession(kernel, serial_socket=True) as session:
        boot(session)
        listed = [m.group(1) for m in LISTED.finditer("\n".join(answer(session, typed(session, "run\r"))))]
        results = {line: run_program(session, line) for line in RUNS}
        after = ps_names(session)
        serial = session.serial_output()

    checks = {"run: lists every program in /bin": listed == PROGRAMS,
              "hello: printed its line": re.search(r"^(?:> )?hello from ring 3$", results["hello"][0], re.MULTILINE) is not None,
              "badptr: printed nothing": "badptr exited (-14)" in results["badptr"][0]
                                         and "from ring 3" not in results["badptr"][0]}
    checks["cat: printed hello.txt"] = "Hello from the disk." in results["cat hello.txt"][0]
    checks["ls: listed /"] = all(re.search(rf"^(?:> )?{re.escape(name)}$", results["ls"][0], re.MULTILINE)
                                 for name in ROOT)
    checks["ls /bin: listed the programs"] = all(re.search(rf"^(?:> )?{re.escape(name)}$", results["ls /bin"][0], re.MULTILINE)
                                                 for name in PROGRAMS)
    checks["stat /hello.txt: a file, owner 0"] = re.search(
        r"^(?:> )?/hello\.txt: inode \d+, file, \d+ bytes, links 1, mode 0644, uid 0, gid 0$",
        results["stat /hello.txt"][0], re.MULTILINE) is not None
    checks["fstest: no check failed"] = "failed" not in results["fstest"][0]
    checks["wtest: no check failed"] = "failed" not in results["wtest"][0]
    checks["parent spin: Ctrl+C killed the child, not the parent"] = "spin killed: Ctrl+C" in results["parent spin"][0]
    checks["parent: its child printed, its child's end not reported"] = (
        "hello from ring 3" in results["parent"][0] and "hello exited" not in results["parent"][0])
    for name in RUNS:
        checks[f"{name}: ended as expected, the kernel goes on (uptime answers)"] = results[name][1] is not None
    checks["ps after: only kmain"] = after == ["kmain"]
    ok = check(checks)
    if not ok:
        print(serial)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
