#!/usr/bin/env python3
"""Record a boot of the kernel in QEMU for the visualiser, then build the call timeline.

    tools/viz/record.py [kernel] [--firmware] [--no-trace]   (default: target/i486-os/debug/kernel)

Kernel run: QEMU logs every instruction in the kernel's ranges (-d exec, one instruction
per block, -dfilter) to target/viz/record/trace.log. gdb runs the kernel to `boot_done`, then
reads the VGA screen; COM1 goes to a file.

--firmware: a second run without the filter and per translation block, for the ~6 M firmware
instructions. The log goes through a named pipe and is only counted (per 512-byte block of PCs),
never written to disk. gdb then reads the option ROM headers (55 AA) to name the regions.

The facts from elfinfo go into the record as facts.json, so timeline.py and build_page.py
describe the kernel that was booted, even if it is rebuilt or moved later.

Then runs timeline.py on the record (unless --no-trace), writing target/viz/boot.json, and
build_page.py, so target/viz/boot.html replays the new recording. With -o DIR, the record,
boot.json and boot.html all go to DIR.

Exits 0 on success, 1 if the kernel does not reach `boot_done`, 2 if something is missing.
"""

import argparse
import collections
import json
import os
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent))
import elfinfo  # noqa: E402
import timeline  # noqa: E402
from qemu_session import QemuSession, SessionError, SetupError, parse_examine  # noqa: E402

DEFAULT_RECORD = elfinfo.ROOT / "target/viz/record"
STOP_AT = "kernel::boot_done"
# gdb reads virtual addresses: physical 0xB8000 through the kernel's direct map (step 9).
VGA_BUFFER, VGA_CELLS = 0xC00B8000, 80 * 25
ROM_AREA = range(0xC0000, 0xE0000, 0x800)  # option ROMs start on 2 KiB boundaries (physical)
# gdb reads virtual addresses: since step 9 physical memory is only visible in the direct map.
DIRECT_MAP = 0xC0000000
BLOCK_SIZE = 512                           # firmware PCs are counted per 512 bytes
RUN_TIMEOUT = 180


def qemu_version() -> str:
    output = subprocess.run(["qemu-system-i386", "--version"], capture_output=True, text=True).stdout
    return output.splitlines()[0] if output else "unknown"


def kernel_filter(facts: dict) -> str:
    """QEMU's -dfilter: the low boot part and the high part, comma separated."""
    return ",".join(f"{r['start']:#x}+{r['end'] - r['start']:#x}" for r in facts["kernel_ranges"])


def record_kernel(kernel: Path, facts: dict, out: Path) -> dict:
    log = out / "trace.log"
    log.unlink(missing_ok=True)
    args = ["--exec-log", str(log), "--one-insn", "--dfilter", kernel_filter(facts)]
    with QemuSession(kernel, args) as session:
        result = session.run_gdb(["break " + STOP_AT, "continue",
                                  f"x/{VGA_CELLS}hx {VGA_BUFFER:#x}"], timeout=RUN_TIMEOUT)
        serial = session.serial_output()
    # QEMU has exited here, so its log is flushed and closed.
    memory = parse_examine(result.output, 2)
    cells = [memory.get(VGA_BUFFER + 2 * i, 0) for i in range(VGA_CELLS)]
    (out / "com1.txt").write_text(serial)
    (out / "vga.json").write_text(json.dumps(cells))
    return {"stop": result.stop_reason(), "log_bytes": log.stat().st_size if log.exists() else 0}


class FirmwareCounter(threading.Thread):
    """Reads the per-block exec log from a named pipe and counts PCs per BLOCK_SIZE bytes."""

    def __init__(self, fifo: Path, kernel_ranges: list[dict]):
        super().__init__(daemon=True)
        self.fifo, self.kernel_ranges = fifo, kernel_ranges
        self.blocks: collections.Counter = collections.Counter()
        self.handoff_pc: int | None = None
        self.error: Exception | None = None

    def run(self) -> None:
        ranges = [(r["start"], r["end"]) for r in self.kernel_ranges]
        last_firmware, in_kernel = None, False
        blocks = self.blocks
        try:
            with open(self.fifo, errors="replace") as log:
                for pc in timeline.parse_exec_log(log):
                    blocks[pc // BLOCK_SIZE] += 1
                    if not in_kernel:
                        if any(start <= pc < end for start, end in ranges):
                            in_kernel, self.handoff_pc = True, last_firmware
                        else:
                            last_firmware = pc
        except Exception as error:  # reported by the main thread
            self.error = error


def record_firmware(kernel: Path, facts: dict, out: Path) -> dict:
    with tempfile.TemporaryDirectory(prefix="os-viz-") as tmp:
        fifo = Path(tmp) / "exec.fifo"
        os.mkfifo(fifo, 0o600)
        counter = FirmwareCounter(fifo, facts["kernel_ranges"])
        counter.start()  # blocks in open() until QEMU opens the pipe for writing
        with QemuSession(kernel, ["--exec-log", str(fifo)]) as session:
            commands = ["break " + STOP_AT, "continue"] + [f"x/3xb {a + DIRECT_MAP:#x}" for a in ROM_AREA]
            result = session.run_gdb(commands, timeout=RUN_TIMEOUT)
        counter.join(timeout=30)
        if counter.is_alive():
            raise SessionError("firmware log reader did not finish")
        if counter.error:
            raise SessionError(f"firmware log: {counter.error}")
    memory = {address - DIRECT_MAP: value for address, value in parse_examine(result.output, 1).items()}
    roms = [{"start": a, "size": memory[a + 2] * 512} for a in ROM_AREA
            if memory.get(a) == 0x55 and memory.get(a + 1) == 0xAA and memory.get(a + 2)]
    if not roms:
        # QEMU always has the VGA BIOS at 0xC0000: none found means the reads failed.
        raise SessionError("no option ROM header (55 AA) found at 0xC0000-0xDFFFF")
    data = {"block_size": BLOCK_SIZE, "blocks": dict(counter.blocks), "roms": roms,
            "handoff_pc": counter.handoff_pc, "stop": result.stop_reason()}
    (out / "firmware.json").write_text(json.dumps(data))
    return data


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kernel", nargs="?", default=str(elfinfo.DEFAULT_KERNEL))
    parser.add_argument("--firmware", action="store_true", help="also count firmware per region")
    parser.add_argument("--no-trace", action="store_true", help="only record, do not run timeline.py")
    parser.add_argument("-o", "--output", help="put the record, boot.json and boot.html here "
                                                "(default: record in target/viz/record, the rest "
                                                "in target/viz)")
    args = parser.parse_args()

    kernel, out = Path(args.kernel), Path(args.output or DEFAULT_RECORD)
    pages = Path(args.output) if args.output else DEFAULT_RECORD.parent
    try:
        if not kernel.is_file():
            raise SetupError(f"no kernel at {kernel} (run cargo build)")
        facts = elfinfo.analyse(kernel)
        out.mkdir(parents=True, exist_ok=True)
        (out / "firmware.json").unlink(missing_ok=True)
        (out / "facts.json").write_text(json.dumps(facts, separators=(",", ":")))
        stop = next((f["address"] for f in facts["functions"] if f["name"] == STOP_AT), None)
        meta = {"kernel": facts["kernel"]["path"], "commit": facts["kernel"]["commit"],
                "kernel_sha256": facts["kernel"]["sha256"],
                "qemu": qemu_version(), "dfilter": kernel_filter(facts), "breakpoint": stop}
        meta.update(record_kernel(kernel, facts, out))
        (out / "meta.json").write_text(json.dumps(meta, indent=1))
        print(f"kernel run: {meta['stop']}, log {meta['log_bytes'] / 1e6:.0f} MB")
        if meta["stop"] != "breakpoint":
            raise SessionError(f"kernel did not reach {STOP_AT}: {meta['stop']}")
        if args.firmware:
            data = record_firmware(kernel, facts, out)
            print(f"firmware run: {data['stop']}, {sum(data['blocks'].values()):,} blocks, "
                  f"ROMs at {', '.join(hex(r['start']) for r in data['roms'])}")
    except (SetupError, elfinfo.ToolError) as error:
        print(f"record.py: {error}", file=sys.stderr)
        return 2
    except SessionError as error:
        print(f"record.py: {error}", file=sys.stderr)
        return 1

    if args.no_trace:
        return 0
    sys.stdout.flush()  # keep this output before the child scripts' output
    trace, page = pages / "boot.json", pages / "boot.html"
    traced = subprocess.run([str(HERE / "timeline.py"), str(out), "-o", str(trace)])
    if traced.returncode != 0:
        return traced.returncode
    return subprocess.run([str(HERE / "build_page.py"), "--json", str(out / "facts.json"),
                           "--trace", str(trace), "-o", str(page)]).returncode


if __name__ == "__main__":
    sys.exit(main())
