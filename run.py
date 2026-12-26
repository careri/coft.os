#!/usr/bin/env python3
"""Check a kernel ELF, then boot it in QEMU as a 486.

Also the cargo runner: cargo passes the built ELF path as the first argument.

    ./run.py path/to/kernel            # run, serial output in this terminal
    ./run.py path/to/kernel --gdb      # wait for gdb on 127.0.0.1:1234 (target remote :1234)
    ./run.py path/to/kernel --gdb-socket /dir/gdb.sock   # same, on a Unix socket
    ./run.py path/to/kernel --trace    # log interrupts and CPU resets
    ./run.py path/to/kernel --headless # no window (serial only)
    ./run.py path/to/kernel --serial-file out.txt   # COM1 to a file instead of the terminal
    ./run.py path/to/kernel --exec-log t.log --one-insn --dfilter 0x100000+0x1b000
                                       # log every executed instruction in that range

Before booting, tools/check_elf.py must pass: QEMU's -cpu 486 does not trap every instruction a
486 lacks, so the static check is the only reliable one.

The QEMU monitor is on Ctrl-A C when headless; in the window, use Ctrl+Alt+2.
"""

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
QEMU = "qemu-system-i386"
DEBUG_EXIT_PORT = "0xf4"
GDB_ADDRESS = "tcp:127.0.0.1:1234"  # not -s, which listens on every network interface
SOCKET_PATH_MAX = 107               # bytes in a Unix socket path (sun_path is 108 with the NUL)


def qemu_args(kernel: str, gdb: bool, trace: bool, headless: bool, serial_file: str | None = None,
              exec_log: str | None = None, one_insn: bool = False, dfilter: str | None = None,
              gdb_socket: str | None = None) -> list[str]:
    args = [
        QEMU,
        "-cpu", "486",
        "-m", "32M",
        "-kernel", kernel,
        "-nic", "none",
        "-no-reboot",
        "-device", f"isa-debug-exit,iobase={DEBUG_EXIT_PORT},iosize=0x04",
    ]
    if headless:
        args += ["-display", "none"]
    if serial_file:
        args += ["-serial", f"file:{serial_file}"]
    elif headless:
        args += ["-serial", "mon:stdio"]
    else:
        args += ["-serial", "stdio"]
    if gdb and gdb_socket:
        raise ValueError("--gdb and --gdb-socket both start the gdb stub; use one of them")
    if gdb_socket and "," in gdb_socket:
        raise ValueError("the gdb socket path must not contain ',' (QEMU option separator)")
    if gdb_socket and len(os.fsencode(gdb_socket)) > SOCKET_PATH_MAX:
        raise ValueError(f"the gdb socket path is longer than {SOCKET_PATH_MAX} bytes; "
                         "use a short temporary directory")
    if gdb:
        args += ["-gdb", GDB_ADDRESS, "-S"]
    if gdb_socket:
        # No TCP port, so no clash with port 1234. QEMU makes the socket readable by all (mode
        # 755), so the caller must put it in a directory of its own with mode 700: then only that
        # user can connect. run.py does not make or check the directory.
        args += ["-gdb", f"unix:{gdb_socket},server=on,wait=off", "-S"]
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
    parser.add_argument("--trace", action="store_true", help="log interrupts and CPU resets")
    parser.add_argument("--headless", action="store_true", help="no display window")
    parser.add_argument("--serial-file", metavar="PATH", help="write COM1 to this file")
    parser.add_argument("--exec-log", metavar="PATH", help="log each executed block to this file")
    parser.add_argument("--one-insn", action="store_true", help="one instruction per block (slow)")
    parser.add_argument("--dfilter", metavar="RANGE", help="log only this address range, e.g. 0x100000+0x1b000")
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
    if opts.gdb_socket and "," in opts.gdb_socket:
        parser.error("the gdb socket path must not contain ','")
    if opts.gdb_socket and len(os.fsencode(opts.gdb_socket)) > SOCKET_PATH_MAX:
        parser.error(f"the gdb socket path is longer than {SOCKET_PATH_MAX} bytes")
    if (opts.one_insn or opts.dfilter) and not opts.exec_log:
        parser.error("--one-insn and --dfilter only change the exec log; add --exec-log")
    args = qemu_args(opts.kernel, opts.gdb, opts.trace, opts.headless, opts.serial_file,
                     opts.exec_log, opts.one_insn, opts.dfilter, opts.gdb_socket)
    print(" ".join(args), file=sys.stderr)
    sys.stderr.flush()
    # Replace this process with QEMU, so whoever started run.py (cargo, a test) owns QEMU directly
    # and stopping run.py stops QEMU.
    os.execvp(args[0], args)


if __name__ == "__main__":
    sys.exit(main())
