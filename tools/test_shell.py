#!/usr/bin/env python3
"""Shell test (steps 14, 16, 17): `sh` in ring 3 reads lines, runs programs and comes back to its prompt.

    tools/test_shell.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Boots the kernel (run.py builds the user programs and puts them on the ext2 image disk.img) with COM1 on a
socket, types `run sh` at the kernel prompt `> `, then talks to the shell's prompt `$ `:
  * `ls`: the entries of /, then `[3]` (ls exits with the entry count); `ls /bin`: the programs, `[21]`
  * `hello`: its line, then `[18]`; `cat hello.txt`: the file, nothing after (code 0)
  * `parent`: hello's line, then `[118]` (the shell's child runs a child of its own)
  * `nosuch`: `sh: nosuch: not found`; `hello.txt` (not in /bin): not found; `/hello.txt`:
    `sh: /hello.txt: not a program`; `/hello.txt/x` (−ENOTDIR): not found
  * `pwd`: `/`; `cd /bin`, `pwd`: `/bin`; `ls`: the programs (ls gets the shell's cwd); `./hello`
    runs; `cat ../hello.txt` (cat's cwd is /bin too); `cd ..`, `pwd`: `/`; `cd nosuch`: not found;
    `cd hello.txt`: not a directory; `cd bin`, `cd` (no argument), `pwd`: `/`
  * `stat /bin/hello`: one line, a file with mode 0755, owner 0
  * `mkdir /d`, `put /d/a hi there`, `cat /d/a`: `hi there`; `cp /d/a /d/b`, `ls /d`: `a`, `b`,
    `[2]`; `cat /d/b`; `rmdir /d`: `sh: ... [-39]` (−ENOTEMPTY); `rm /d/a /d/b`, `rmdir /d`, `ls /d`: `[-2]`
  * `spin`, then Ctrl+C once it prints its line: `spin killed: Ctrl+C`, the shell's prompt again
  * `spin`, then Ctrl+T (0x14): `^T` and the process view: `sh` blocked, waiting for spin; spin's
    parent is sh, its cwd `/`. Ctrl+C then kills spin as before
  * Ctrl+C at the prompt: `^C` and a new prompt; `ab` then Ctrl+C: the line is dropped, and Enter
    then runs nothing
  * `ab`, Backspace, `c`, Enter: runs `ac` (`sh: ac: not found`)
  * a 130-byte line: kept to 127 bytes, `not found`, the shell is not killed (its stack is one page)
  * `help`: the built-ins and the programs in /bin, `sh` among them; `exit abc`: `sh: exit: not a number`
  * `exit 3`: `sh exited (3)` and the kernel prompt; `ps`: only kmain

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import sys

from qemu_session import QemuSession, kernel_path, main_wrapper
from test_command_line import PROMPT, boot, check
from test_tasks import ps_names, ps_rows
from test_user import PROGRAMS, ROOT, SPINNING

SH_PROMPT = "$ "
LONG = "x" * 130
# The kernel's key ring holds 64 bytes: longer text is typed in parts, each once the shell has
# echoed everything before it (so the ring is empty again, however slow the host).
CHUNK = 32
# The shell keeps (and echoes) at most this many bytes of a line.
LINE_KEPT = 127


def type_text(session: QemuSession, text: str) -> None:
    start = len(session.serial_output())
    for at in range(0, len(text), CHUNK):
        session.serial_write(text[at:at + CHUNK])
        typed = text[:at + CHUNK]
        if len(typed) < len(text) and typed.isprintable():
            echo = typed[:LINE_KEPT]
            session.wait_for_serial(lambda out: echo in out[start:], f"the echo of {len(echo)} bytes")


def shell(session: QemuSession, text: str, prompts: int = 1, wait_for: str | None = None) -> str:
    """Type `text` at the shell's prompt; return the COM1 text from there to the `prompts`-th new
    shell prompt (included). With `wait_for`, type the text's last byte only once that line came."""
    before = session.serial_output()
    count = before.count(SH_PROMPT)
    if wait_for:
        type_text(session, text[:-1])
        session.wait_for_serial(lambda out: wait_for in out[len(before):], wait_for)
        session.serial_write(text[-1])
    else:
        type_text(session, text)
    after = session.wait_for_serial(lambda out: out.count(SH_PROMPT) >= count + prompts, f"shell prompt after {text!r}")
    return after[len(before):]


def ctrl_t_while_spinning(session: QemuSession) -> str:
    """`spin`, then Ctrl+T once it spins, then Ctrl+C once the view is there: the COM1 text until
    the shell's next prompt."""
    before = session.serial_output()
    count = before.count(SH_PROMPT)
    type_text(session, "spin\r")
    session.wait_for_serial(lambda out: SPINNING in out[len(before):], SPINNING)
    session.serial_write("\x14")
    session.wait_for_serial(lambda out: {"sh", "spin"} <= {row["name"] for row in ps_rows(out[len(before):])},
                            "the process view with sh and spin")
    session.serial_write("\x03")
    after = session.wait_for_serial(lambda out: out.count(SH_PROMPT) >= count + 1, "shell prompt after spin")
    return after[len(before):]


def lines(text: str) -> list[str]:
    """The output lines of a command: without the echoed line and the closing prompt."""
    return text.split("\n")[1:-1]


def test() -> int:
    kernel = kernel_path(sys.argv)
    with QemuSession(kernel, serial_socket=True) as session:
        boot(session)
        start = len(session.serial_output())
        session.serial_write("run sh\r")
        session.wait_for_serial(lambda out: SH_PROMPT in out[start:], "the shell's first prompt")
        out = {
            "ls": shell(session, "ls\r"),
            "ls /bin": shell(session, "ls /bin\r"),
            "hello": shell(session, "hello\r"),
            "cat": shell(session, "cat hello.txt\r"),
            "parent": shell(session, "parent\r"),
            "nosuch": shell(session, "nosuch\r"),
            "hello.txt": shell(session, "hello.txt\r"),
            "/hello.txt": shell(session, "/hello.txt\r"),
            "/hello.txt/x": shell(session, "/hello.txt/x\r"),
            "pwd at start": shell(session, "pwd\r"),
            "cd /bin": shell(session, "cd /bin\r"),
            "pwd in /bin": shell(session, "pwd\r"),
            "ls in /bin": shell(session, "ls\r"),
            "./hello": shell(session, "./hello\r"),
            "cat ../hello.txt": shell(session, "cat ../hello.txt\r"),
            "cd ..": shell(session, "cd ..\r"),
            "pwd after cd ..": shell(session, "pwd\r"),
            "cd nosuch": shell(session, "cd nosuch\r"),
            "cd hello.txt": shell(session, "cd hello.txt\r"),
            "cd bin": shell(session, "cd bin\r"),
            "cd": shell(session, "cd\r"),
            "pwd after cd": shell(session, "pwd\r"),
            "stat": shell(session, "stat /bin/hello\r"),
            "mkdir /d": shell(session, "mkdir /d\r"),
            "put": shell(session, "put /d/a hi there\r"),
            "cat /d/a": shell(session, "cat /d/a\r"),
            "cp": shell(session, "cp /d/a /d/b\r"),
            "ls /d": shell(session, "ls /d\r"),
            "cat /d/b": shell(session, "cat /d/b\r"),
            "rmdir full": shell(session, "rmdir /d\r"),
            "rm": shell(session, "rm /d/a /d/b\r"),
            "rmdir /d": shell(session, "rmdir /d\r"),
            "ls /d after": shell(session, "ls /d\r"),
            "spin": shell(session, "spin\r\x03", wait_for=SPINNING),
            "ctrl-t": ctrl_t_while_spinning(session),
            "ctrl-c": shell(session, "\x03"),
            "ab ctrl-c": shell(session, "ab\x03\r", prompts=2),
            "backspace": shell(session, "ab\x08c\r"),
            "long": shell(session, LONG + "\r"),
            "help": shell(session, "help\r"),
            "exit abc": shell(session, "exit abc\r"),
        }
        before = session.serial_output()
        prompts = before.count(PROMPT)
        session.serial_write("exit 3\r")
        after = session.wait_for_serial(lambda text: text.count(PROMPT) > prompts, "the kernel prompt after exit")
        out["exit 3"] = after[len(before):]
        processes = ps_names(session)
        serial = session.serial_output()

    view = {row["name"]: row for row in ps_rows(out["ctrl-t"])}
    sh_row, spin_row = view.get("sh", {}), view.get("spin", {})
    help_programs = next((line for line in lines(out["help"]) if line.startswith("programs:")), "").split()[1:]
    checks = {
        "ls: the entries of /, then [3]": lines(out["ls"]) == ROOT + [f"[{len(ROOT)}]"],
        "ls /bin: the programs, then their count": lines(out["ls /bin"]) == PROGRAMS + [f"[{len(PROGRAMS)}]"],
        "hello: its line, then [18]": lines(out["hello"]) == ["hello from ring 3", "[18]"],
        "cat hello.txt: the file, no code": lines(out["cat"])[:1] == ["Hello from the disk."]
                                            and not any(line.startswith("[") for line in lines(out["cat"])),
        "parent: [118]": lines(out["parent"]) == ["hello from ring 3", "[118]"],
        "nosuch: not found": lines(out["nosuch"]) == ["sh: nosuch: not found"],
        "hello.txt: not in /bin, not found": lines(out["hello.txt"]) == ["sh: hello.txt: not found"],
        "/hello.txt: not a program": lines(out["/hello.txt"]) == ["sh: /hello.txt: not a program"],
        "/hello.txt/x: not found (ENOTDIR)": lines(out["/hello.txt/x"]) == ["sh: /hello.txt/x: not found"],
        "pwd: / at start": lines(out["pwd at start"]) == ["/"],
        "cd /bin: no output": lines(out["cd /bin"]) == [],
        "pwd: /bin": lines(out["pwd in /bin"]) == ["/bin"],
        "ls in /bin: the programs (ls gets the shell's cwd)": lines(out["ls in /bin"]) == PROGRAMS + [f"[{len(PROGRAMS)}]"],
        "./hello: a path from the cwd": lines(out["./hello"]) == ["hello from ring 3", "[18]"],
        "cat ../hello.txt: from /bin": lines(out["cat ../hello.txt"])[:1] == ["Hello from the disk."],
        "cd .., pwd: /": lines(out["cd .."]) == [] and lines(out["pwd after cd .."]) == ["/"],
        "cd nosuch: not found": lines(out["cd nosuch"]) == ["sh: cd: nosuch: not found"],
        "cd hello.txt: not a directory": lines(out["cd hello.txt"]) == ["sh: cd: hello.txt: not a directory"],
        "cd (no argument): back to /": lines(out["cd bin"]) == [] and lines(out["pwd after cd"]) == ["/"],
        "stat /bin/hello: a program file": re.fullmatch(
            r"/bin/hello: inode \d+, file, \d+ bytes, links 1, mode 0755, uid 0, gid 0",
            (lines(out["stat"]) or [""])[0]) is not None and len(lines(out["stat"])) == 1,
        "mkdir, put, cat: the words written come back": lines(out["mkdir /d"]) == [] and lines(out["put"]) == []
                                                        and lines(out["cat /d/a"]) == ["hi there"],
        "cp, ls /d: a and b, [2]; cat /d/b: the copy": lines(out["cp"]) == [] and lines(out["ls /d"]) == ["a", "b", "[2]"]
                                                        and lines(out["cat /d/b"]) == ["hi there"],
        "rmdir of a full folder: -ENOTEMPTY": lines(out["rmdir full"]) == ["rmdir: /d: error -39", "[-39]"],
        "rm, rmdir: the folder is gone": lines(out["rm"]) == [] and lines(out["rmdir /d"]) == []
                                          and lines(out["ls /d after"])[-1:] == ["[-2]"],
        "spin + Ctrl+C: killed, no code": "spin killed: Ctrl+C" in out["spin"]
                                          and not any(line.startswith("[") for line in lines(out["spin"])),
        "spin + Ctrl+T: ^T, then the view": "\n^T\n pid ppid state" in out["ctrl-t"],
        "Ctrl+T: sh is blocked, waiting for spin; spin's parent is sh, cwd /":
            sh_row.get("state") == "blocked" and sh_row.get("waits") == spin_row.get("pid")
            and spin_row.get("ppid") == sh_row.get("pid") and spin_row.get("cwd") == "/"
            and spin_row.get("state") in ("running", "ready"),
        "Ctrl+T does not reach spin; Ctrl+C then kills it": "spin killed: Ctrl+C" in out["ctrl-t"],
        "Ctrl+C at the prompt: ^C, new prompt": out["ctrl-c"] == "^C\n" + SH_PROMPT,
        "ab + Ctrl+C: dropped, Enter runs nothing": out["ab ctrl-c"] == "ab^C\n" + SH_PROMPT + "\n" + SH_PROMPT,
        "ab, Backspace, c: runs ac": lines(out["backspace"]) == ["sh: ac: not found"],
        "130 bytes: kept to 127, not found": lines(out["long"]) == [f"sh: {LONG[:127]}: not found"],
        "help: built-ins and the programs": "built-ins: cd [DIR], exit [CODE], help, pwd" in out["help"] and help_programs == PROGRAMS,
        "exit abc: not a number": lines(out["exit abc"]) == ["sh: exit: not a number"],
        "exit 3: sh exited (3), kernel prompt": "sh exited (3)" in out["exit 3"],
        "the shell was never killed": "sh killed" not in serial,
        "ps after: only kmain": processes == ["kmain"],
    }
    if not check(checks):
        print(serial)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
