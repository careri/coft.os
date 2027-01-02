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

User programs (steps 12, 13, 13f, 15): before booting, run.py builds the `user` crate (`cargo build
-p user`, in its own target directory target/user, so it never waits for the lock of a running
`cargo test`), packs every program ELF (as bin/NAME) and the files in user/files/ (subfolders kept)
into a tar archive, and lets `mke2fs -d` (e2fsprogs 1.47.1 or later) turn that into an ext2 image,
target/user/disk.img (disk.test.img in test mode, which also holds test/big.bin). The kernel reads
and writes it with ATA PIO. --no-user boots without a disk.

Step 17 (the kernel writes ext2): each run copies the image to NAME.run.PID.img and gives QEMU that
copy as the primary IDE disk, so every run starts from the freshly built image. After QEMU exits
(not when run.py is stopped), `e2fsck -fn` checks the copy; then it is removed. In test mode a file system with errors makes
the run fail, even if the kernel said pass; otherwise it prints a warning. run.py therefore stays
QEMU's parent (it used to exec QEMU): SIGTERM and SIGHUP stop QEMU, Ctrl+C reaches QEMU itself, and
under Linux QEMU dies with run.py even after `kill -9` (then the copy is left, and the next run
removes copies whose process is gone).

Before booting, tools/check_elf.py must pass: QEMU's -cpu 486 does not trap every instruction a
486 lacks, so the static check is the only reliable one.

The QEMU monitor is on Ctrl-A C when headless; in the window, use Ctrl+Alt+2.
"""

import argparse
import io
import os
import math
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
DISK = USER_TARGET / "disk.img"
TEST_DISK = USER_TARGET / "disk.test.img"        # test mode: its own file, so a test and a script never rebuild each other's
PATH_MAX = 255                                   # the kernel's longest path, in bytes
BIG_FILE = "test/big.bin"                        # test mode: reaches ext2's double-indirect blocks
BIG_SIZE = 300 * 1024                            # 12 direct + 256 single-indirect 1 KiB blocks = 268 KiB, so more
# mke2fs: 1 KiB blocks, 128-byte inodes, only the `filetype` feature: what the kernel's ext2.rs reads.
# A fixed UUID and hash seed and SOURCE_DATE_EPOCH=0: the same archive gives the same bytes.
MKE2FS_OPTIONS = ["-q", "-F", "-t", "ext2", "-b", "1024", "-I", "128", "-m", "0", "-O", "none,filetype",
                  "-U", "6f730000-0000-4000-8000-000000000001",
                  "-E", "hash_seed=6f730000-0000-4000-8000-000000000002", "-L", "os"]
MKE2FS_WARNING = "128-byte inodes cannot handle dates beyond 2038"  # printed even with -q; times are 0 here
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


def big_file() -> bytes:
    """test/big.bin: each 4-byte value holds its own offset / 4 (little-endian), so a reader can tell
    where any byte came from."""
    return b"".join(index.to_bytes(4, "little") for index in range(BIG_SIZE // 4))


def disk_entries(programs: list[str], files_dir: Path, test: bool) -> list[tuple[str, bytes | None, int]]:
    """What the disk holds, in order: (path, data or None for a folder, mode). `bin/` and the
    programs, then `files_dir`'s folders and files (sorted, subfolders kept), then in test mode
    `test/big.bin`. Raises ValueError for a path over PATH_MAX bytes or one given twice."""
    entries: list[tuple[str, bytes | None, int]] = [("bin", None, 0o755)]
    entries += [(f"bin/{Path(path).name}", Path(path).read_bytes(), 0o755) for path in programs]
    if files_dir.is_dir():
        for path in sorted(files_dir.rglob("*")):
            name = path.relative_to(files_dir).as_posix()
            if path.is_dir():
                entries.append((name, None, 0o755))
            elif path.is_file():
                entries.append((name, path.read_bytes(), 0o644))
    if test:
        entries += [("test", None, 0o755), (BIG_FILE, big_file(), 0o644)]
    names = [name for name, _, _ in entries]
    for name in names:
        if len(("/" + name).encode()) > PATH_MAX:
            raise ValueError(f"disk path longer than {PATH_MAX} bytes: /{name}")
    duplicates = sorted({name for name in names if names.count(name) > 1})
    if duplicates:
        raise ValueError("disk paths given twice: " + ", ".join(duplicates))
    return entries


def archive(entries: list[tuple[str, bytes | None, int]]) -> bytes:
    """A ustar archive of `entries`: owner 0:0, mtime 0, so the same input gives the same bytes."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, data, mode in entries:
            info = tarfile.TarInfo(name)
            info.mtime = 0
            info.mode = mode
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            if data is None:
                info.type = tarfile.DIRTYPE
                tar.addfile(info)
            else:
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def disk_size_kib(entries: list[tuple[str, bytes | None, int]]) -> int:
    """The image size: the files' total × 1.25 plus 1 MiB of room for what the guest writes,
    rounded up to 64 KiB."""
    total = sum(len(data) for _, data, _ in entries if data is not None)
    return math.ceil((total * 1.25 / 1024 + 1024) / 64) * 64


def disk_inodes(entries: list[tuple[str, bytes | None, int]]) -> int:
    """`mke2fs -N`: one inode per entry, plus 128 for the files and folders the guest makes."""
    return len(entries) + 128


def find_tool(name: str) -> str:
    """An e2fsprogs tool on the PATH, or in /usr/sbin or /sbin (often not on a user's PATH)."""
    found = shutil.which(name) or next((path for path in (f"/usr/sbin/{name}", f"/sbin/{name}")
                                        if os.access(path, os.X_OK)), None)
    if found is None:
        raise RuntimeError(f"{name} not found: install e2fsprogs (1.47.1 or later)")
    return found


def find_mke2fs() -> str:
    return find_tool("mke2fs")


def run_copy(disk: str) -> Path:
    """Copy the built image to NAME.run.PID.img, the disk QEMU writes to, and return its path.
    Copies left by an earlier run.py whose process is gone (killed with -9) are removed first."""
    image = Path(disk)
    for old in image.parent.glob(f"{image.stem}.run.*.img"):
        pid = old.name[len(image.stem) + len(".run."):-len(".img")]
        if pid.isdigit() and int(pid) != os.getpid() and not process_alive(int(pid)):
            old.unlink(missing_ok=True)
    copy = image.with_name(f"{image.stem}.run.{os.getpid()}.img")
    try:
        shutil.copyfile(image, copy)
    except BaseException:
        copy.unlink(missing_ok=True)
        raise
    return copy


def process_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True  # another user's process
    return True


def check_disk(copy: Path, test: bool) -> tuple[bool, str]:
    """Run `e2fsck -fn` on the copy QEMU wrote to. Returns (clean, a report for the terminal).
    Errors make a test run fail; otherwise the report is a warning. e2fsck missing: clean, with a note."""
    try:
        e2fsck = find_tool("e2fsck")
    except RuntimeError as error:
        return True, f"run.py: disk not checked: {error}"
    checked = subprocess.run([e2fsck, "-fn", str(copy)], capture_output=True, text=True,
                             env={**os.environ, "LC_ALL": "C"})
    if checked.returncode == 0:
        return True, ""
    kind = "error" if test else "warning"
    return False, (f"run.py: {kind}: e2fsck found the disk the guest wrote not clean "
                   f"(status {checked.returncode}):\n{checked.stdout}{checked.stderr}")


def build_disk(programs: list[str], files_dir: Path = USER_FILES, out: Path = DISK, test: bool = False) -> str:
    """Make the ext2 image at `out` and return its path: the entries (`disk_entries`) as a tar
    archive next to it (`NAME.root.PID.tar`), turned into ext2 by `mke2fs -d`. The image is written to
    `out`.PID.tmp and renamed, so a QEMU still reading the old one keeps a whole file; the process id
    keeps two run.py at once apart. The archive is removed afterwards. Raises
    ValueError for a bad path, RuntimeError if mke2fs is missing or fails."""
    entries = disk_entries(programs, files_dir, test)
    out.parent.mkdir(parents=True, exist_ok=True)
    root = out.with_name(f"{out.stem}.root.{os.getpid()}.tar")
    root.write_bytes(archive(entries))
    temporary = out.with_name(f"{out.name}.{os.getpid()}.tmp")
    try:
        command = [find_mke2fs(), *MKE2FS_OPTIONS, "-N", str(disk_inodes(entries)), "-d", str(root),
                   str(temporary), f"{disk_size_kib(entries)}k"]
        made = subprocess.run(command, capture_output=True, text=True,
                              env={**os.environ, "SOURCE_DATE_EPOCH": "0", "LC_ALL": "C"})
        if made.returncode != 0:
            errors = "\n".join(line for line in made.stderr.splitlines() if MKE2FS_WARNING not in line)
            raise RuntimeError("mke2fs failed (`-d` with a tar archive needs e2fsprogs 1.47.1 or later, "
                               f"built with libarchive):\n{' '.join(command)}\n{errors}")
        temporary.replace(out)
    finally:
        # Also on Ctrl+C: the PID in the names would leave one more file at each stop.
        root.unlink(missing_ok=True)
        temporary.unlink(missing_ok=True)  # gone already if renamed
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
        # Writable: `disk` is the run's own copy (run_copy), checked and removed after QEMU exits.
        args += ["-drive", f"file={disk},format=raw,if=ide,index=0,media=disk"]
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
        disk = None if opts.no_user else build_disk(user_programs(), out=TEST_DISK if test else DISK, test=test)
    except (RuntimeError, ValueError) as error:
        print(f"run.py: {error}", file=sys.stderr)
        return 2
    if disk is not None and "," in disk:
        parser.error("the disk path must not contain ',' (the -drive separator)")
    # From the copy on, SIGTERM and SIGHUP unwind (SystemExit), so the finally below removes it, also
    # while e2fsck runs (run_qemu and run_test put their own handlers in place while QEMU runs).
    previous = {signum: signal.signal(signum, exit_on_signal) for signum in (signal.SIGTERM, signal.SIGHUP)}
    copy = None if disk is None else run_copy(disk)
    try:
        try:
            args = qemu_args(opts.kernel, opts.gdb, opts.trace, opts.headless, opts.serial_file,
                             opts.exec_log, opts.one_insn, opts.dfilter, opts.gdb_socket, test,
                             opts.monitor_socket, opts.serial_socket, None if copy is None else str(copy))
        except ValueError as error:
            parser.error(str(error))
        print(" ".join(args), file=sys.stderr)
        sys.stderr.flush()
        code = run_test(args, opts.timeout) if test else run_qemu(args)
        if copy is not None:
            clean, report = check_disk(copy, test)
            if report:
                print(report, file=sys.stderr)
            if test and not clean:
                code = 1
        return code
    finally:
        # Also on Ctrl+C and SIGTERM (run_qemu and run_test raise SystemExit for it).
        if copy is not None:
            copy.unlink(missing_ok=True)
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def exit_on_signal(signum, _frame):
    raise SystemExit(128 + signum)


def die_with_parent() -> None:
    """In the child, before exec (Linux): the kernel sends it SIGKILL when run.py dies, also
    after `kill -9` of run.py, which no signal handler sees."""
    try:
        import ctypes
        ctypes.CDLL(None, use_errno=True).prctl(1, signal.SIGKILL)  # PR_SET_PDEATHSIG
    except (OSError, AttributeError):
        pass  # not Linux: the signal handlers in run_test still cover SIGTERM and SIGHUP


def run_qemu(args: list[str]) -> int:
    """Run QEMU as a child with this terminal, and return its status. SIGTERM and SIGHUP stop it
    gracefully; Ctrl+C in the terminal reaches QEMU too (same process group), so run.py ignores
    SIGINT and waits for QEMU to exit."""
    qemu = subprocess.Popen(args, preexec_fn=die_with_parent)

    stopped = []

    def stop(signum, _frame):
        # Only signal QEMU here: the main code is inside qemu.wait(), which holds the lock another
        # wait() in this handler would wait for forever. A second signal kills QEMU.
        stopped.append(signum)
        if len(stopped) == 1:
            qemu.terminate()
        else:
            qemu.kill()

    previous = {signum: signal.signal(signum, stop) for signum in (signal.SIGTERM, signal.SIGHUP)}
    previous[signal.SIGINT] = signal.signal(signal.SIGINT, signal.SIG_IGN)
    try:
        status = qemu.wait()
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)
    if stopped:
        raise SystemExit(128 + stopped[0])
    return status if status >= 0 else 128 - status


def run_test(args: list[str], timeout: float) -> int:
    """Run QEMU as a child (not exec: its status must be turned into pass or fail)."""
    # stdin closed: QEMU must not take over the terminal (cargo test may run under one).
    qemu = subprocess.Popen(args, stdin=subprocess.DEVNULL, preexec_fn=die_with_parent)

    stopped = []

    def stop(signum, _frame):
        # Stopping run.py (cargo test killed, a CI job cancelled) must not leave QEMU running.
        # No wait() here: the main code's qemu.wait() holds the lock it needs.
        stopped.append(signum)
        qemu.kill()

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
    if stopped:
        raise SystemExit(128 + stopped[0])
    if status is None:
        qemu.kill()
        qemu.wait()
    code, line = test_verdict(status, timeout)
    print(line, file=sys.stderr)
    return code


if __name__ == "__main__":
    sys.exit(main())
