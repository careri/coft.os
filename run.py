#!/usr/bin/env python3
"""Boot a kernel ELF in QEMU as a 486.

Also usable as the cargo runner: cargo passes the built ELF path as the first argument.

    ./run.py path/to/kernel            # run, serial output in this terminal
    ./run.py path/to/kernel --gdb      # wait for gdb on port 1234 (target remote :1234)
    ./run.py path/to/kernel --trace    # log interrupts and CPU resets, no reboot on triple fault
    ./run.py path/to/kernel --headless # no window (serial only)

The QEMU monitor is on Ctrl-A C when headless; in the window, use View -> compatmonitor0.
"""

import argparse
import os
import subprocess
import sys

QEMU = "qemu-system-i386"
DEBUG_EXIT_PORT = "0xf4"


def qemu_args(kernel: str, gdb: bool, trace: bool, headless: bool) -> list[str]:
    args = [
        QEMU,
        "-cpu", "486",
        "-m", "32M",
        "-kernel", kernel,
        "-no-reboot",
        "-device", f"isa-debug-exit,iobase={DEBUG_EXIT_PORT},iosize=0x04",
    ]
    if headless:
        args += ["-display", "none", "-serial", "mon:stdio"]
    else:
        args += ["-serial", "stdio"]
    if gdb:
        args += ["-s", "-S"]
    if trace:
        args += ["-d", "int,cpu_reset"]
    return args


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kernel", help="path to the kernel ELF")
    parser.add_argument("--gdb", action="store_true", help="start paused, gdb stub on :1234")
    parser.add_argument("--trace", action="store_true", help="log interrupts and CPU resets")
    parser.add_argument("--headless", action="store_true", help="no display window")
    opts = parser.parse_args()

    if not os.path.isfile(opts.kernel):
        print(f"run.py: no such kernel: {opts.kernel}", file=sys.stderr)
        return 2

    args = qemu_args(opts.kernel, opts.gdb, opts.trace, opts.headless)
    print(" ".join(args), file=sys.stderr)
    return subprocess.call(args)


if __name__ == "__main__":
    sys.exit(main())
