#!/usr/bin/env python3
"""Check a kernel ELF, then boot it in QEMU as a 486.

Also the cargo runner: cargo passes the built ELF path as the first argument.

    ./run.py path/to/kernel            # run, serial output in this terminal
    ./run.py path/to/kernel --gdb      # wait for gdb on 127.0.0.1:1234 (target remote :1234)
    ./run.py path/to/kernel --gdb-socket /dir/gdb.sock   # same, on a Unix socket
    ./run.py path/to/kernel --monitor-socket /dir/mon.sock  # QEMU monitor (HMP) on a Unix socket
    ./run.py path/to/kernel --serial-file out.txt --serial-socket /dir/com1.sock
                                       # COM1 on a Unix socket (type into it), logged to out.txt
    ./run.py path/to/kernel --trace    # log interrupts and CPU resets
    ./run.py path/to/kernel --headless # no window (serial only)
    ./run.py path/to/kernel --serial-file out.txt   # COM1 to a file instead of the terminal
    ./run.py path/to/kernel --exec-log t.log --one-insn --dfilter 0x100000+0x1b000
                                       # log every executed instruction in that range
    ./run.py path/to/kernel-0123456789abcdef   # a test kernel (cargo test): pass or fail
    ./run.py path/to/kernel --test --timeout 30 # force test mode

Test mode (step 4): cargo test gives the runner the kernel's test build, whose file name ends in
a 16-digit hex hash (`cargo run` gives plain `kernel`). Then QEMU runs headless with COM1 in this
terminal, at most --timeout seconds, and the kernel reports through isa-debug-exit: status 33
means every test passed and run.py exits 0. Anything else (35: a test failed, 0: a triple fault
under -no-reboot, a timeout) makes run.py exit 1. Stopping run.py (SIGTERM, SIGHUP, Ctrl+C) stops
QEMU too.

A debug option (--gdb, --gdb-socket, --monitor-socket, --trace, --exec-log, --serial-file,
--serial-socket) turns the automatic test
mode off, so a failing test kernel can be debugged: it boots as usual, the tests run, and QEMU
exits with 33 or 35 as its own status. `--test` with a debug option is an error.

User programs (steps 12, 13, 13f): before booting, run.py builds the `user` crate (`cargo build -p
user`, in its own target directory target/user, so it never waits for the lock of a running `cargo
test`), packs every program ELF and the files in user/files/ into one tar archive,
target/user/disk.tar, and gives it to QEMU as the primary IDE disk (`-drive ...,snapshot=on`: the
guest's writes go to a temporary file, never to disk.tar). The kernel reads it with ATA PIO.
--no-user boots without a disk.

Before booting, tools/check_elf.py must pass: QEMU's -cpu 486 does not trap every instruction a
486 lacks, so the static check is the only reliable one.

The QEMU monitor is on Ctrl-A C when headless; in the window, use Ctrl+Alt+2.
"""

import argparse
import io
import os
import tarfile
import tomllib
import re
import shutil
import signal
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
QEMU = "qemu-system-i386"
DEBUG_EXIT_PORT = "0xf4"
GDB_ADDRESS = "tcp:127.0.0.1:1234"  # not -s, which listens on every network interface
SOCKET_PATH_MAX = 107               # bytes in a Unix socket path (sun_path is 108 with the NUL)
TEST_PASSED = 33                    # QEMU's status after the kernel writes 0x10 to DEBUG_EXIT_PORT
TEST_FAILED = 35                    # ... after 0x11 (a test panicked)
TEST_TIMEOUT = 60                   # seconds
USER_CRATE = ROOT / "user"
USER_TARGET = ROOT / "target" / "user"           # its own target directory: no lock shared with cargo test
USER_PROGRAMS_DIR = USER_TARGET / "i486-os" / "debug"
USER_FILES = USER_CRATE / "files"                # data files for the disk
DISK = USER_TARGET / "disk.tar"
DISK_NAME_MAX = 31                               # the kernel's tarfs keeps names up to 31 bytes
DEBUG_OPTIONS = "--gdb, --gdb-socket, --monitor-socket, --trace, --exec-log, --serial-file, --serial-socket"


def user_program_names() -> list[str]:
    """The `[[bin]]` names in user/Cargo.toml, in their order."""
    manifest = tomllib.loads((USER_CRATE / "Cargo.toml").read_text())
    return [binary["name"] for binary in manifest.get("bin", [])]


def user_programs() -> list[str]:
    """Build the user programs, check them (`check_elf.py --user`) and return their ELF paths.
    Raises RuntimeError if the build or a check fails or a program is missing."""
    cargo = os.environ.get("CARGO") or shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
    build = subprocess.run([cargo, "build", "-q", "-p", "user", "--target-dir", str(USER_TARGET)],
                           cwd=ROOT, capture_output=True, text=True)
    if build.returncode != 0:
        raise RuntimeError("building the user programs failed:\n" + build.stdout + build.stderr)
    paths = [str(USER_PROGRAMS_DIR / name) for name in user_program_names()]
    missing = [path for path in paths if not os.path.isfile(path)]
    if missing:
        raise RuntimeError("user programs missing after the build: " + ", ".join(missing))
    check = subprocess.run([str(ROOT / "tools/check_elf.py"), "--user", *paths], capture_output=True, text=True)
    if check.returncode != 0:
        raise RuntimeError("user program ELF check failed:\n" + check.stdout + check.stderr)
    return paths


def build_disk(programs: list[str], files_dir: Path = USER_FILES, out: Path = DISK) -> str:
    """Pack the programs, then the files in `files_dir` (sorted), into a ustar archive at `out`
    and return its path. Flat names; mtime, owner and mode fixed, so the same input gives the same
    bytes. The archive is written to `out`.tmp and renamed, so a QEMU still reading the old disk
    keeps a whole file. Raises ValueError for a name the kernel would skip (too long) or a name
    given twice."""
    entries = [Path(path) for path in programs]
    if files_dir.is_dir():
        entries += sorted(path for path in files_dir.iterdir() if path.is_file())
    names = [path.name for path in entries]
    for name in names:
        if len(name.encode()) > DISK_NAME_MAX:
            raise ValueError(f"disk file name longer than {DISK_NAME_MAX} bytes: {name}")
    duplicates = sorted({name for name in names if names.count(name) > 1})
    if duplicates:
        raise ValueError("disk file names given twice: " + ", ".join(duplicates))
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for path in entries:
            data = path.read_bytes()
            info = tarfile.TarInfo(path.name)
            info.size = len(data)
            info.mtime = 0
            info.mode = 0o644
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            archive.addfile(info, io.BytesIO(data))
    out.parent.mkdir(parents=True, exist_ok=True)
    temporary = out.with_name(out.name + ".tmp")
    temporary.write_bytes(buffer.getvalue())
    temporary.replace(out)
    return str(out)


def is_test_kernel(path: str) -> bool:
    """cargo test names its binaries NAME-HASH (16 hex digits); cargo run's is plain NAME."""
    return re.fullmatch(r".+-[0-9a-f]{16}", os.path.basename(path)) is not None


def test_verdict(status: int | None, timeout: float) -> tuple[int, str]:
    """run.py's exit status and a line for the terminal, from QEMU's status (None: timed out)."""
    if status == TEST_PASSED:
        return 0, "run.py: all kernel tests passed"
    if status is None:
        return 1, f"run.py: timeout after {timeout:g} s: a test hangs, or the kernel never exits QEMU"
    if status == TEST_FAILED:
        return 1, "run.py: a kernel test failed (QEMU exited 35)"
    if status == 0:
        return 1, "run.py: QEMU exited 0 without a test result: triple fault or shutdown"
    return 1, f"run.py: QEMU exited {status}: no test result"


def qemu_args(kernel: str, gdb: bool, trace: bool, headless: bool, serial_file: str | None = None,
              exec_log: str | None = None, one_insn: bool = False, dfilter: str | None = None,
              gdb_socket: str | None = None, test: bool = False,
              monitor_socket: str | None = None, serial_socket: str | None = None,
              disk: str | None = None) -> list[str]:
    args = [
        QEMU,
        "-cpu", "486",
        "-m", "32M",
        "-kernel", kernel,
        "-nic", "none",
        "-no-reboot",
        "-device", f"isa-debug-exit,iobase={DEBUG_EXIT_PORT},iosize=0x04",
    ]
    if disk:
        if "," in disk:
            raise ValueError("the disk path must not contain ',' (the -drive separator)")
        # snapshot=on: the guest's writes go to a temporary file. (readonly=on would be the plain
        # choice, but QEMU refuses it for an IDE disk.)
        args += ["-drive", f"file={disk},format=raw,if=ide,index=0,media=disk,snapshot=on"]
    if headless or test:
        args += ["-display", "none"]
    if test and (gdb or gdb_socket or monitor_socket or trace or exec_log or serial_file or serial_socket):
        raise ValueError("test mode takes none of " + DEBUG_OPTIONS)
    if serial_socket and not serial_file:
        raise ValueError("--serial-socket needs --serial-file: the log of everything COM1 wrote")
    if test:
        args += ["-serial", "stdio"]  # no monitor on it: the output is only the kernel's
    elif serial_socket:
        # COM1 on a Unix socket, for a script that types into it. A client gets only what COM1
        # writes after it connects; the log file gets everything (guest output only), with or
        # without a client.
        args += ["-chardev", f"socket,id=com1,path={serial_socket},server=on,wait=off,logfile={serial_file}",
                 "-serial", "chardev:com1"]
    elif serial_file:
        args += ["-serial", f"file:{serial_file}"]
    elif headless:
        args += ["-serial", "mon:stdio"]
    else:
        args += ["-serial", "stdio"]
    if gdb and gdb_socket:
        raise ValueError("--gdb and --gdb-socket both start the gdb stub; use one of them")
    if serial_file and serial_socket and "," in serial_file:
        raise ValueError("the serial file path must not contain ',' (QEMU option separator)")
    for name, path in (("gdb", gdb_socket), ("monitor", monitor_socket), ("serial", serial_socket)):
        if path and "," in path:
            raise ValueError(f"the {name} socket path must not contain ',' (QEMU option separator)")
        if path and len(os.fsencode(path)) > SOCKET_PATH_MAX:
            raise ValueError(f"the {name} socket path is longer than {SOCKET_PATH_MAX} bytes; "
                             "use a short temporary directory")
    if gdb:
        args += ["-gdb", GDB_ADDRESS, "-S"]
    if gdb_socket:
        # No TCP port, so no clash with port 1234. QEMU makes the socket readable by all (mode
        # 755), so the caller must put it in a directory of its own with mode 700: then only that
        # user can connect. run.py does not make or check the directory.
        args += ["-gdb", f"unix:{gdb_socket},server=on,wait=off", "-S"]
    if monitor_socket:
        # The monitor's text commands (HMP: sendkey, xp, cont, ...) for a script. Same rule as
        # the gdb socket: a mode-700 directory of the caller's. It does not pause the machine.
        args += ["-monitor", f"unix:{monitor_socket},server=on,wait=off"]
    if trace and exec_log:
        raise ValueError("--trace and --exec-log both use QEMU's one log; use one of them")
    if trace:
        args += ["-d", "int,cpu_reset"]
    if exec_log:
        # One line per executed translation block (nochain: also when blocks are chained).
        args += ["-d", "exec,nochain", "-D", exec_log]
    if one_insn:
        # One instruction per translation block, so the exec log has a line per instruction.
        args += ["-accel", "tcg,one-insn-per-tb=on"]
    if dfilter:
        # Log only blocks whose address is in this range, e.g. 0x100000+0x1b000.
        args += ["-dfilter", dfilter]
    if gdb or gdb_socket or trace:
        # On a triple fault, stop the CPU and keep the machine state for gdb or the monitor
        # instead of exiting.
        args += ["-no-shutdown"]
    return args


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kernel", help="path to the kernel ELF")
    parser.add_argument("--gdb", action="store_true", help="start paused, gdb stub on 127.0.0.1:1234")
    parser.add_argument("--gdb-socket", metavar="PATH", help="start paused, gdb stub on this Unix socket")
    parser.add_argument("--monitor-socket", metavar="PATH", help="QEMU monitor on this Unix socket")
    parser.add_argument("--serial-socket", metavar="PATH",
                        help="COM1 on this Unix socket as well (needs --serial-file for the log)")
    parser.add_argument("--trace", action="store_true", help="log interrupts and CPU resets")
    parser.add_argument("--headless", action="store_true", help="no display window")
    parser.add_argument("--serial-file", metavar="PATH", help="write COM1 to this file")
    parser.add_argument("--exec-log", metavar="PATH", help="log each executed block to this file")
    parser.add_argument("--one-insn", action="store_true", help="one instruction per block (slow)")
    parser.add_argument("--dfilter", metavar="RANGE", help="log only this address range, e.g. 0x100000+0x1b000")
    parser.add_argument("--test", action="store_true",
                        help="test mode even if the file name has no cargo test hash")
    parser.add_argument("--timeout", type=float, default=TEST_TIMEOUT, metavar="SECONDS",
                        help=f"test mode: fail after this long (default {TEST_TIMEOUT})")
    parser.add_argument("--no-user", action="store_true", help="do not build the user programs; boot without a disk")
    opts = parser.parse_args()

    if not shutil.which(QEMU):
        print(f"run.py: {QEMU} not found (apt install qemu-system-x86)", file=sys.stderr)
        return 2
    if not os.path.isfile(opts.kernel):
        print(f"run.py: no such kernel: {opts.kernel}", file=sys.stderr)
        return 2

    check = subprocess.run([str(ROOT / "tools/check_elf.py"), opts.kernel], capture_output=True, text=True)
    if check.returncode != 0:
        sys.stderr.write(check.stdout + check.stderr)
        print("run.py: kernel ELF check failed, not booting", file=sys.stderr)
        return check.returncode

    if opts.trace and opts.exec_log:
        parser.error("--trace and --exec-log both use QEMU's one log; use one of them")
    if opts.gdb and opts.gdb_socket:
        parser.error("--gdb and --gdb-socket both start the gdb stub; use one of them")
    if (opts.one_insn or opts.dfilter) and not opts.exec_log:
        parser.error("--one-insn and --dfilter only change the exec log; add --exec-log")
    debugging = bool(opts.gdb or opts.gdb_socket or opts.monitor_socket or opts.trace or opts.exec_log
                     or opts.serial_file or opts.serial_socket)
    if opts.test and debugging:
        parser.error("--test takes none of " + DEBUG_OPTIONS)
    # A debug option on a test build: boot it as usual, so gdb (or the visualiser) can drive it.
    test = opts.test or (is_test_kernel(opts.kernel) and not debugging)
    try:
        disk = None if opts.no_user else build_disk(user_programs())
    except (RuntimeError, ValueError) as error:
        print(f"run.py: {error}", file=sys.stderr)
        return 2
    try:
        args = qemu_args(opts.kernel, opts.gdb, opts.trace, opts.headless, opts.serial_file,
                         opts.exec_log, opts.one_insn, opts.dfilter, opts.gdb_socket, test,
                         opts.monitor_socket, opts.serial_socket, disk)
    except ValueError as error:
        parser.error(str(error))
    print(" ".join(args), file=sys.stderr)
    sys.stderr.flush()
    if test:
        return run_test(args, opts.timeout)
    # Replace this process with QEMU, so whoever started run.py (cargo, a test) owns QEMU directly
    # and stopping run.py stops QEMU.
    os.execvp(args[0], args)


def die_with_parent() -> None:
    """In the child, before exec (Linux): the kernel sends it SIGKILL when run.py dies, also
    after `kill -9` of run.py, which no signal handler sees."""
    try:
        import ctypes
        ctypes.CDLL(None, use_errno=True).prctl(1, signal.SIGKILL)  # PR_SET_PDEATHSIG
    except (OSError, AttributeError):
        pass  # not Linux: the signal handlers in run_test still cover SIGTERM and SIGHUP


def run_test(args: list[str], timeout: float) -> int:
    """Run QEMU as a child (not exec: its status must be turned into pass or fail)."""
    # stdin closed: QEMU must not take over the terminal (cargo test may run under one).
    qemu = subprocess.Popen(args, stdin=subprocess.DEVNULL, preexec_fn=die_with_parent)

    def stop(signum, _frame):
        # Stopping run.py (cargo test killed, a CI job cancelled) must not leave QEMU running.
        qemu.kill()
        qemu.wait()
        sys.exit(128 + signum)

    previous = {signum: signal.signal(signum, stop) for signum in (signal.SIGTERM, signal.SIGHUP)}
    try:
        status = qemu.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        status = None
    except KeyboardInterrupt:
        qemu.kill()
        qemu.wait()
        raise
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)
    if status is None:
        qemu.kill()
        qemu.wait()
    code, line = test_verdict(status, timeout)
    print(line, file=sys.stderr)
    return code


if __name__ == "__main__":
    sys.exit(main())
