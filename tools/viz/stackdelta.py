#!/usr/bin/env python3
"""How far ESP has moved since a function's entry, at one of its instructions: a static pass over
the function's code (elfinfo facts), used by server.py's Step out.

At the entry ESP points at the return address. If the function has pushed `delta` bytes since,
the return address is at ESP + delta. The pass follows the control flow inside the function from
its entry (fall-through and jumps within it), with these rules:

    push X       +4 (+2 for a 16-bit operand)     pop X        -4 (-2)
    pushf(d)     +4                               popf(d)      -4
    pusha(d)     +32                              popa(d)      -32
    sub esp, N   +N                               add esp, N   -N
    mov ebp, esp remembers ESP in EBP             mov esp, ebp / leave: back to it (leave pops EBP)
    sub esp, N with N >= 0x80000000 is read as negative (objdump prints `add esp,-128` as
                 `add esp,0xffffff80`)
    call         0, or -N when the callee ends with `ret N` (it pops its own arguments); a callee
                 with no `ret` and no jmp out of itself does not return, so the path ends
    ret, jmp out of the function, ud2, int3: the path ends
    jmp REG / jmp [table]: a jump table. Code no path reaches gets the depth at that jmp (the
                 compiler's jump-table targets keep it), only if all such jmps agree

Any other write to ESP (`mov esp, …`, `and esp, …`, `lea esp, …`, `enter`), two paths that reach
an instruction with different deltas (only when the PC can be reached from that instruction), or
an instruction the pass does not reach: unknown, with the reason.

    tools/viz/stackdelta.py FUNCTION [kernel]     the delta at each instruction of FUNCTION
"""

import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import elfinfo  # noqa: E402

REGISTERS_16 = {"ax", "bx", "cx", "dx", "si", "di", "bp", "sp"}
ENDS = ("ret", "iret")


class Unknown(Exception):
    """The delta cannot be known statically; the message says why."""


def split(text: str) -> tuple[str, list[str]]:
    words = text.split(None, 1)
    mnemonic = words[0]
    if mnemonic in ("rep", "repe", "repz", "repne", "repnz", "lock") and len(words) > 1:
        words = words[1].split(None, 1)
        mnemonic = words[0]
    rest = words[1].strip() if len(words) > 1 else ""
    return mnemonic, [op.strip() for op in rest.split(",")] if rest else []


def number(text: str) -> int:
    return int(text, 16) if text.startswith("0x") else int(text)


def signed(value: int) -> int:
    """A 32-bit constant as objdump prints it (0xffffff80) as the signed number it is (-128)."""
    return value - (1 << 32) if value >= 0x80000000 else value


def returns(function: dict | None) -> bool:
    """False for a callee that cannot return to its caller: no `ret`/`iret` and no jmp out of it
    (a tail call). Unknown callees (indirect calls) are taken to return."""
    if not function:
        return True
    for instruction in function["instructions"]:
        if instruction["kind"] in ENDS:
            return True
        if instruction["kind"] == "jmp" and instruction.get("target_function") != function["name"]:
            return True  # a tail call, or an indirect jmp that may leave
    return False


def callee_pops(function: dict | None) -> int:
    """N for a function that returns with `ret N` (the i386 sret ABI pops its hidden pointer)."""
    if not function:
        return 0
    for instruction in function["instructions"]:
        mnemonic, operands = split(instruction["text"])
        if mnemonic == "ret" and operands:
            return number(operands[0])
    return 0


def effect(instruction: dict, delta: int, frame: int | None,
           functions: dict[int, dict]) -> tuple[int, int | None]:
    """The delta and remembered EBP delta after one instruction."""
    mnemonic, ops = split(instruction["text"])
    first = ops[0] if ops else ""
    size = 2 if first in REGISTERS_16 or first.startswith("WORD PTR") else 4
    if mnemonic == "push":
        return delta + size, frame
    if mnemonic == "pop":
        if first in ("esp", "sp"):
            raise Unknown(f"{instruction['text']!r} loads ESP from the stack")
        return delta - size, None if first == "ebp" else frame
    if mnemonic in ("pushf", "pushfd"):
        return delta + 4, frame
    if mnemonic in ("popf", "popfd"):
        return delta - 4, frame
    if mnemonic in ("pusha", "pushad"):
        return delta + 32, frame
    if mnemonic in ("popa", "popad"):
        return delta - 32, frame
    if mnemonic == "call":
        target = instruction.get("target")
        return delta - callee_pops(functions.get(target) if target is not None else None), frame
    if mnemonic == "leave":
        if frame is None:
            raise Unknown("`leave` without a known `mov ebp, esp` before it")
        return frame - 4, None
    if mnemonic == "enter":
        raise Unknown("`enter` builds a frame the pass does not follow")
    if first in ("esp", "sp") and mnemonic not in ("cmp", "test"):
        if mnemonic in ("sub", "add") and len(ops) == 2 and re.fullmatch(r"0x[0-9a-f]+|\d+", ops[1]):
            n = signed(number(ops[1]))
            return (delta + n if mnemonic == "sub" else delta - n), frame
        if mnemonic == "mov" and ops[1:] == ["ebp"] and frame is not None:
            return frame, frame
        raise Unknown(f"{instruction['text']!r} sets ESP in a way the pass does not follow")
    if first in ("ebp", "bp") and mnemonic not in ("cmp", "test", "push"):
        # mov ebp, esp: a frame pointer. Any other write to EBP forgets it.
        return delta, (delta if mnemonic == "mov" and ops[1:] == ["esp"] else None)
    return delta, frame


def successors(instruction: dict, function: dict, functions: dict[int, dict] | None = None) -> list[int]:
    """Addresses that can run next, inside the function."""
    mnemonic, _ = split(instruction["text"])
    kind = instruction["kind"]
    after = instruction["address"] + instruction["length"]
    inside = instruction.get("target_function") == function["name"]
    if kind in ENDS or mnemonic in ("ud2", "int3"):
        return []
    if kind == "call" and functions is not None and not returns(functions.get(instruction.get("target"))):
        return []  # panic, halt_forever, ...
    if kind == "jmp":
        return [instruction["target"]] if inside else []  # a tail call or an indirect jump ends it
    if kind == "branch":
        return [after, instruction["target"]] if inside else [after]
    return [after]


def stack_delta(function: dict, pc: int, functions: dict[int, dict]) -> int:
    """Bytes pushed since the function's entry when the CPU is about to run the instruction at
    `pc`, so the return address is at ESP + the result. Raises Unknown with the reason."""
    by_address = {instruction["address"]: instruction for instruction in function["instructions"]}
    if pc not in by_address:
        raise Unknown(f"{pc:#x} is not an instruction of {function['name']}")
    deltas: dict[int, int] = {}
    tables: set[int] = set()  # stack depths at indirect jmps inside the function
    conflicts: dict[int, str] = {}  # address -> why; matters only if the PC can follow it

    def walk(work: list) -> None:
        while work:
            step(work, *work.pop())

    def step(work: list, address: int, delta: int, frame: int | None) -> None:
        if address not in by_address:
            return  # past the end (a call that does not return, padding)
        if address in deltas:
            if deltas[address] != delta and address not in conflicts:
                conflicts[address] = (f"two paths reach {address:#x} with different stack depths "
                                      f"({deltas[address]} and {delta} bytes)")
            return
        deltas[address] = delta
        if address == pc:
            return  # what comes after the PC does not matter, except for a join check above
        instruction = by_address[address]
        after, after_frame = effect(instruction, delta, frame, functions)
        if instruction["kind"] == "jmp" and "target" not in instruction:
            tables.add(after)
        for following in successors(instruction, function, functions):
            work.append((following, after, after_frame))

    def leads_to_pc(start: int) -> bool:
        seen, work = set(), [start]
        while work:
            address = work.pop()
            if address == pc:
                return True
            if address in seen or address not in by_address:
                continue
            seen.add(address)
            work.extend(successors(by_address[address], function, functions))
        return False

    walk([(function["address"], 0, None)])
    if pc not in deltas and len(tables) == 1:
        # Jump-table targets: from the lowest address no path reached, with the jmp's depth.
        depth = next(iter(tables))
        for address in sorted(by_address):
            if pc in deltas:
                break
            if address not in deltas:
                walk([(address, depth, None)])
    for address in sorted(conflicts):
        if leads_to_pc(address):
            raise Unknown(conflicts[address])
    if pc not in deltas:
        raise Unknown(f"{pc:#x} is not reached from the entry of {function['name']} "
                      "by the jumps inside it")
    if deltas[pc] < 0:
        raise Unknown(f"the stack depth at {pc:#x} comes out negative ({deltas[pc]})")
    return deltas[pc]


def main() -> int:
    if len(sys.argv) not in (2, 3):
        print(__doc__, file=sys.stderr)
        return 2
    kernel = Path(sys.argv[2]) if len(sys.argv) == 3 else elfinfo.DEFAULT_KERNEL
    facts = elfinfo.analyse(kernel)
    functions = {function["address"]: function for function in facts["functions"]}
    matches = [f for f in facts["functions"] if f["name"] == sys.argv[1]]
    if not matches:
        print(f"stackdelta.py: no function {sys.argv[1]!r}", file=sys.stderr)
        return 2
    for instruction in matches[0]["instructions"]:
        try:
            shown = f"{stack_delta(matches[0], instruction['address'], functions):5}"
        except Unknown as error:
            shown = f"    ? ({error})"
        print(f"{instruction['address']:08x} {shown}  {instruction['text']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
