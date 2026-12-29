#!/usr/bin/env python3
"""Paging test (step 9): the kernel runs high, a page fault is logged, and a stack overflow into the
guard page gives a logged double fault.

    tools/test_paging.py [path/to/kernel]     (default: target/i486-os/debug/kernel)

Checks:
  * `kmain` is linked at 0xC01xxxxx and `_start` stays at physical 1 MiB (nm)
  * first boot (gdb): at `boot_done`, ESP is set to the bottom of the boot stack; the next push
    (`boot_done` starts with a `call`) lands on the guard page. The page fault cannot push its own
    frame there either, so the CPU raises a double fault, which runs on its own task and stack:
    COM1 shows the #DF panic with ESP at the guard page's top edge
  * second boot (COM1 socket): `map 0x100000` says "not mapped", `map 0xc00b8000` gives the VGA
    frame, and `peek 0x100000` (the old identity mapping) panics with the logged page fault:
    address 0x00100000, a read of a page not present, in the kernel

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing.
"""

import re
import sys

from qemu_session import QemuSession, kernel_path, main_wrapper, require_tools
from test_boot import symbol

PROMPT = "\n> "
DOUBLE_FAULT = re.compile(r"KERNEL PANIC: .*\n?CPU exception #DF double fault \(8\) at EIP 0x([0-9a-f]{8}), "
                          r"ESP 0x([0-9a-f]{8})")
PAGE_FAULT = ("CPU exception #PF page fault (14), error code 0x0, address 0x00100000 "
              "(read, not present, kernel)")


def answer(session: QemuSession, line: str) -> list[str]:
    """Type `line`; the lines between the echoed line and the next prompt."""
    before = session.serial_output()
    prompts = before.count(PROMPT)
    session.serial_write(line + "\r")
    after = session.wait_for_serial(lambda text: text.count(PROMPT) > prompts, f"answer to {line!r}")
    return after[len(before):].split("\n")[1:-1]


def test() -> int:
    kernel = kernel_path(sys.argv)
    require_tools("nm")
    stack_bottom = symbol(kernel, "boot_stack_bottom")
    guard = symbol(kernel, "__guard_page")
    start = symbol(kernel, "_start")
    start_high = symbol(kernel, "_start_high")

    with QemuSession(kernel) as session:
        result = session.run_gdb(["break kernel::boot_done", "continue", "info address kernel::kmain",
                                  f"set $esp = {stack_bottom:#x}", "delete"], end="detach")
        result.require_breakpoint()
        # 'Symbol "kernel::kmain" is a function at address 0xc01....'
        found = re.search(r'"kernel::kmain" is .*? at address 0x([0-9a-f]+)', result.output)
        kmain = int(found.group(1), 16) if found else None
        serial = session.wait_for_serial(DOUBLE_FAULT.search, "double-fault panic")
    double_fault = DOUBLE_FAULT.search(serial)
    fault_esp = int(double_fault.group(2), 16)

    with QemuSession(kernel, monitor_socket=False, serial_socket=True) as session:
        session.run_gdb(["break kernel::boot_done", "continue", "delete"], end="detach").require_breakpoint()
        session.wait_for_serial(lambda text: PROMPT in text, "first prompt")
        map_low = answer(session, "map 0x100000")
        map_vga = answer(session, "map 0xc00b8000")
        session.serial_write("peek 0x100000\r")
        panic = session.wait_for_serial(lambda text: "KERNEL PANIC" in text and "\nEIP" in text.split("KERNEL PANIC")[-1],
                                        "page-fault panic")

    checks = {
        "_start at physical 1 MiB": 0x100000 <= start < 0x101000,
        "_start_high in the higher half": start_high >= 0xC0100000,
        "kmain in the higher half (0xC01xxxxx)": kmain is not None and 0xC0100000 <= kmain < 0xC0200000,
        "guard page right below the boot stack": guard + 0x1000 == stack_bottom,
        "stack overflow: logged #DF": double_fault is not None,
        "#DF with ESP at the guard page's top edge": guard < fault_esp <= stack_bottom,
        "map: the old identity mapping is gone": map_low == ["0x00100000 not mapped"],
        "map: VGA in the direct map": map_vga == ["0xc00b8000 -> 0x000b8000 rw"],
        "peek of an unmapped page: logged #PF": PAGE_FAULT in panic,
    }
    for name, ok in checks.items():
        print(f"{'ok  ' if ok else 'FAIL'}  {name}")
    print(f"      kmain={kmain and hex(kmain)} guard={guard:#x} stack bottom={stack_bottom:#x}"
          f" #DF ESP={fault_esp:#x}")
    if not all(checks.values()):
        print(f"--- COM1, first boot ---\n{serial}\n--- COM1, second boot ---\n{panic}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main_wrapper(test))
