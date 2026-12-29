#!/usr/bin/env python3
"""Turn a recorded boot (record.py's files) into the call timeline the visualiser replays.

    tools/viz/timeline.py [record dir] [-o target/viz/boot.json]   (default dir: target/viz/record)

Reads QEMU's exec log of the kernel range (one line per instruction), symbolises each PC with the
facts from elfinfo.py, rebuilds the call stack, and collapses loops: a run of identical iterations
(the VGA screen clear, UART polling) becomes one iteration with a repeat count. Also takes COM1,
the final VGA screen and, if recorded, the firmware counts per region.

Output JSON (see docs/viz/record-and-trace.md):
  * pcs: the collapsed instruction sequence (each loop's first iteration only)
  * spans: calls and loops over `pcs`: [kind, function, start, end, depth, repeat, instructions]
  * instructions: the real count, loops expanded; stop: why the recording ended
  * com1, vga (80x25 cells), firmware (regions with translation-block counts), warnings

Exits 0 on success, 1 on an unknown log format, 2 on a missing file or tool.
"""

import argparse
import bisect
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import elfinfo  # noqa: E402

DEFAULT_RECORD = elfinfo.ROOT / "target/viz/record"
DEFAULT_OUTPUT = elfinfo.ROOT / "target/viz/boot.json"

# `-d exec,nochain`, QEMU 10.2: "Trace 0: 0x7f.. [00000000/0000000000101640/00000000/ff020000] name"
# (host address, then CS base / linear PC / flags / cflags; the PC is linear).
LOG_LINE = re.compile(r"^Trace \d+: 0x[0-9a-f]+ \[[0-9a-f]+/([0-9a-f]+)/[0-9a-f]+/[0-9a-f]+\]")
MAX_PERIOD = 512          # longest loop body (in items) the collapser looks for
CANDIDATES = 4            # how many later occurrences of an item to try as loop periods


class TraceFormatError(Exception):
    pass


# --------------------------------------------------------------------------------------- parsing

def parse_exec_log(lines) -> "Iterator[int]":
    """Linear PCs from QEMU's exec log. Other log lines are skipped; a "Trace" line in an unknown
    format, or a log with no trace line, raises TraceFormatError. A last line without a line end
    (QEMU killed while writing it) is ignored."""
    seen = False
    for line in lines:
        if not line.startswith("Trace"):
            continue
        if not line.endswith("\n"):
            break  # only the last line can lack its line end
        match = LOG_LINE.match(line)
        if not match:
            raise TraceFormatError(f"unknown exec log line (QEMU version changed?): {line.strip()[:120]}")
        seen = True
        yield int(match.group(1), 16)
    if not seen:
        raise TraceFormatError("no 'Trace' lines in the exec log")


def without_last(pcs, address: int | None) -> "Iterator[int]":
    """The PCs, minus a last one equal to `address`: the breakpoint the recording stopped at was
    not executed. QEMU 10.2 does not log it, but another version might."""
    held = None
    for pc in pcs:
        if held is not None:
            yield held
        held = pc
    if held is not None and held != address:
        yield held


# ------------------------------------------------------------------------------------ call stack

class Node:
    """One call: the function, its return address, and its items in order: an int (a PC this
    function executed), a Node (a call it made) or a Loop. `interrupt`: entered by an interrupt
    or exception, not a call; left by `iret`."""
    __slots__ = ("function", "ret", "items", "sig", "count", "interrupt")

    def __init__(self, function: int | None, ret: int | None, interrupt: bool = False):
        self.function, self.ret, self.items, self.sig, self.count = function, ret, [], None, None
        self.interrupt = interrupt


class Loop:
    """`repeat` identical iterations of `body`; only the first iteration is kept."""
    __slots__ = ("body", "repeat", "sig", "count")

    def __init__(self, body: list, repeat: int):
        self.body, self.repeat, self.sig, self.count = body, repeat, None, None


class InstructionMap:
    def __init__(self, functions: list[dict]):
        self.by_address = {}
        self.targets = {}  # address of a direct jmp, branch or call -> its target
        for function in functions:
            for ins in function["instructions"]:
                self.by_address[ins["address"]] = (function["address"], ins["kind"], ins["length"])
                if ins.get("target") is not None:
                    self.targets[ins["address"]] = ins["target"]
        self.starts = sorted(f["address"] for f in functions)
        self.start_set = set(self.starts)

    def function_of(self, pc: int) -> int | None:
        known = self.by_address.get(pc)
        if known:
            return known[0]
        index = bisect.bisect_right(self.starts, pc) - 1
        return self.starts[index] if index >= 0 else None


def build_tree(pcs, imap: InstructionMap) -> tuple[Node, list[str]]:
    """The call tree of a PC sequence. Returns (root, warnings). The root is synthetic
    (function None); its children are the top-level calls (normally just the entry).

    Interrupts: an interrupt or exception can come after any instruction. The next PC is then the
    handler, not where the last instruction leads:
      * other instruction: the PC is in another function and is not the next address
      * direct call, jmp: the PC is not the target; direct branch: neither target nor next address
      * ret: no frame returns to the PC, and the PC is a function start
    The last instruction's own effect is applied first (the call's frame is pushed, the jmp's
    function replaces the top, the ret pops), then an interrupt frame is pushed; `iret` pops back
    to it. After an indirect call or jmp the target is unknown, so an interrupt there is not seen
    (needs the -d int events in the log: OS step 7)."""
    root = Node(None, None)
    stack = [root]
    warnings: list[str] = []
    previous = None  # (pc, kind, length) of the last instruction
    for pc in pcs:
        function = imap.function_of(pc)
        if previous is None:
            node = Node(function, None)
            root.items.append(node)
            stack.append(node)
        else:
            prev_pc, kind, length = previous
            following = prev_pc + length if length else None
            target = imap.targets.get(prev_pc)
            if target is not None and kind in ("call", "jmp", "branch") and pc != target \
                    and not (kind == "branch" and pc == following):
                # Interrupted right after a direct call, jmp or branch.
                if kind == "call":
                    callee = Node(imap.function_of(target), following)
                    stack[-1].items.append(callee)
                    stack.append(callee)
                elif kind == "jmp" and imap.function_of(target) != stack[-1].function:
                    replace_top(stack, imap.function_of(target))
                push_interrupt(stack, function, target if kind != "branch" else None)
            elif kind == "call" and pc != following:
                node = Node(function, following)
                stack[-1].items.append(node)
                stack.append(node)
            elif kind == "iret":
                depth = next((i for i in range(len(stack) - 1, 0, -1) if stack[i].interrupt), None)
                if depth is None:
                    if len(warnings) < 20:
                        warnings.append(f"iret at {prev_pc:#x} to {pc:#x}: no interrupt frame")
                else:
                    del stack[depth:]
                if function != stack[-1].function:
                    replace_top(stack, function)
            elif kind == "ret":
                # Search down to the nearest interrupt frame, never past it.
                depth = None
                for i in range(len(stack) - 1, 0, -1):
                    if stack[i].ret == pc:
                        depth = i
                        break
                    if stack[i].interrupt:
                        break
                if depth is None and pc in imap.start_set and len(stack) > 2 \
                        and not stack[-1].interrupt:
                    # Interrupted right after the ret: it returned from the top frame.
                    done = stack.pop()
                    push_interrupt(stack, function, done.ret)
                    depth = len(stack)  # nothing more to pop
                elif depth is None:
                    if len(warnings) < 20:
                        warnings.append(f"ret at {prev_pc:#x} to {pc:#x}: no frame returns there")
                if depth is not None:
                    del stack[depth:]
                if function != stack[-1].function:
                    replace_top(stack, function)
            elif (function != stack[-1].function and pc != following
                  and kind not in ("jmp", "branch")):
                push_interrupt(stack, function, following)
            elif function != stack[-1].function:
                # A tail jump (jmp to another function), or falling through into the next one.
                replace_top(stack, function)
        stack[-1].items.append(pc)
        known = imap.by_address.get(pc)
        previous = (pc, known[1], known[2]) if known else (pc, "other", None)
    return root, warnings


def push_interrupt(stack: list[Node], function: int | None, resume: int | None) -> None:
    node = Node(function, resume, interrupt=True)
    stack[-1].items.append(node)
    stack.append(node)


def replace_top(stack: list[Node], function: int | None) -> None:
    old = stack.pop() if len(stack) > 1 else None
    node = Node(function, old.ret if old else None)
    stack[-1].items.append(node)
    stack.append(node)


# ---------------------------------------------------------------------------------------- loops

class Collapser:
    """Collapses runs of identical items, bottom up. Two items are identical when their
    signatures are: a signature covers every PC inside, so identical means the same instructions
    in the same order, calls and loops included."""

    def __init__(self):
        self.ids: dict[tuple, int] = {}

    def sig(self, item) -> int:
        return item if isinstance(item, int) else item.sig

    def intern(self, key: tuple) -> int:
        # Negative, so they never equal a PC.
        return self.ids.setdefault(key, -1 - len(self.ids))

    def node(self, node: Node) -> None:
        # Iterative post-order: call depth is small, but recursion limits are not worth the risk.
        pending = [(node, False)]
        while pending:
            current, children_done = pending.pop()
            if not children_done:
                pending.append((current, True))
                pending.extend((item, False) for item in current.items if isinstance(item, Node))
                continue
            current.items = self.items(current.items)
            current.sig = self.intern(("n", current.function, current.interrupt,
                                       tuple(map(self.sig, current.items))))

    def items(self, items: list) -> list:
        for _ in range(8):  # an inner loop found after its outer one needs another pass
            collapsed = self.runs(items)
            if len(collapsed) == len(items):
                return collapsed
            items = collapsed
        return items

    def runs(self, items: list) -> list:
        sigs = list(map(self.sig, items))
        positions: dict[int, list[int]] = {}
        for index, value in enumerate(sigs):
            positions.setdefault(value, []).append(index)
        out, i, n = [], 0, len(items)
        while i < n:
            best_period, best_repeat = 0, 1
            later = positions[sigs[i]]
            k = bisect.bisect_right(later, i)
            for j in later[k:k + CANDIDATES]:
                period = j - i
                if period > MAX_PERIOD or i + 2 * period > n:
                    break
                body = sigs[i:j]
                repeat = 1
                while sigs[i + repeat * period:i + (repeat + 1) * period] == body:
                    repeat += 1
                if repeat >= 2 and period * repeat > best_period * best_repeat:
                    best_period, best_repeat = period, repeat
            if best_repeat >= 2:
                # The greedy scan finds an outer loop before the inner loops in its body.
                loop = Loop(self.items(items[i:i + best_period]), best_repeat)
                loop.sig = self.intern(("l", best_repeat, tuple(map(self.sig, loop.body))))
                out.append(loop)
                i += best_period * best_repeat
            else:
                out.append(items[i])
                i += 1
        return out


def count(item) -> int:
    """Instructions really executed by an item, loops expanded."""
    if isinstance(item, int):
        return 1
    if item.count is None:
        inner = item.items if isinstance(item, Node) else item.body
        total = sum(count(i) for i in inner)
        item.count = total * (item.repeat if isinstance(item, Loop) else 1)
    return item.count


def flatten(root: Node) -> tuple[list[int], list[list]]:
    """The collapsed PC sequence and the spans over it.

    span = [kind, function, start, end, depth, repeat, instructions]: kind "call", "interrupt"
    (a handler entered by an interrupt or exception) or "loop";
    function the address (None for loops); start/end indexes into pcs (end exclusive); depth the
    call depth (a loop has the depth of the function it is in); instructions the real count.
    """
    pcs: list[int] = []
    spans: list[list] = []
    # Work stack of (item, depth); a span's end is filled in when its "close" marker comes up.
    work = [(item, 0) for item in reversed(root.items)]
    while work:
        item, depth = work.pop()
        if isinstance(item, int):
            pcs.append(item)
        elif isinstance(item, tuple):  # ("close", span)
            item[1][3] = len(pcs)
        elif isinstance(item, Node):
            span = ["interrupt" if item.interrupt else "call", item.function, len(pcs), None, depth,
                    1, count(item)]
            spans.append(span)
            work.append((("close", span), depth))
            work.extend((child, depth + 1) for child in reversed(item.items))
        else:
            span = ["loop", None, len(pcs), None, depth - 1, item.repeat, count(item)]
            spans.append(span)
            work.append((("close", span), depth))
            work.extend((child, depth) for child in reversed(item.body))
    return pcs, spans


# ---------------------------------------------------------------------------------- firmware

def firmware_regions(blocks: dict[int, int], block_size: int, roms: list[dict],
                     kernel_ranges: list[dict], handoff_pc: int | None) -> list[dict]:
    """Translation-block counts per region. `blocks` maps PC // block_size to a count; `roms`
    holds the option ROMs found by their 55 AA header ({"start", "size"}); `handoff_pc` is the
    last firmware PC before the kernel's first instruction (inside the Multiboot loader)."""
    def name_of(pc: int) -> tuple[str, int, int]:
        for kernel in kernel_ranges:
            if kernel["start"] <= pc < kernel["end"]:
                return "Kernel", kernel["start"], kernel["end"]
        if pc >= 0xFFFC0000:
            # The 256 KiB BIOS image is also mapped below 4 GiB; the CPU starts at 0xFFFFFFF0.
            return "BIOS ROM below 4 GiB (reset vector)", 0xFFFC0000, 0x100000000
        if 0xF0000 <= pc < 0x100000:
            return "SeaBIOS, real mode", 0xF0000, 0x100000
        if 0xE0000 <= pc < 0xF0000:
            return "SeaBIOS, 32-bit", 0xE0000, 0xF0000
        for rom in roms:
            if rom["start"] <= pc < rom["start"] + rom["size"]:
                end = rom["start"] + rom["size"]
                if handoff_pc is not None and rom["start"] <= handoff_pc < end:
                    return "Multiboot loader (multiboot_dma.bin)", rom["start"], end
                if rom["start"] == 0xC0000:
                    return "VGA BIOS", rom["start"], end
                return f"Option ROM at {rom['start']:#x}", rom["start"], end
        if 0xC0000 <= pc < 0xE0000:
            return "SeaBIOS, other (0xC0000-0xDFFFF)", 0xC0000, 0xE0000
        if pc < 0xC0000:
            return "Low memory (BIOS helpers)", 0, 0xC0000
        return "SeaBIOS, relocated (top of RAM)", None, None

    regions: dict[str, dict] = {}
    for block, tbs in blocks.items():
        name, start, end = name_of(block * block_size)
        region = regions.setdefault(name, {"name": name, "start": start, "end": end, "tbs": 0,
                                           "first": block * block_size})
        region["tbs"] += tbs
        region["first"] = min(region["first"], block * block_size)
    for region in regions.values():
        if region["start"] is None:
            region["start"] = region.pop("first")
        else:
            region.pop("first")
    return sorted(regions.values(), key=lambda r: r["start"])


# ------------------------------------------------------------------------------------ assemble

def analyse_trace(pcs, facts: dict) -> dict:
    root, warnings = build_tree(pcs, InstructionMap(facts["functions"]))
    Collapser().node(root)
    flat_pcs, spans = flatten(root)
    return {"pcs": flat_pcs, "spans": spans, "instructions": count(root), "warnings": warnings}


def call_outline(trace: dict, functions: list[dict], max_depth: int = 2) -> list[str]:
    """Readable lines "  name  (instructions)" for the calls down to max_depth."""
    names = {f["address"]: f["name"] for f in functions}
    lines = []
    for kind, function, _start, _end, depth, repeat, instructions in trace["spans"]:
        if depth > max_depth:
            continue
        if kind in ("call", "interrupt"):
            name = names.get(function, f"{function:#x}" if function is not None else "?")
            marker = "interrupt: " if kind == "interrupt" else ""
            lines.append(f"{'  ' * depth}{marker}{name}  ({instructions:,})")
        elif repeat >= 10:
            lines.append(f"{'  ' * (depth + 1)}loop x{repeat}  ({instructions:,})")
    return lines


def build(record: Path, facts: dict) -> dict:
    meta = json.loads((record / "meta.json").read_text())
    with open(record / "trace.log", errors="replace") as log:
        trace = analyse_trace(without_last(parse_exec_log(log), meta.get("breakpoint")), facts)
    trace["stop"] = meta["stop"]
    trace["kernel_sha256"] = meta.get("kernel_sha256")  # build_page.py checks it against the kernel
    trace["qemu"] = meta["qemu"]
    trace["com1"] = (record / "com1.txt").read_text(errors="replace").replace("\r\n", "\n")
    trace["vga"] = json.loads((record / "vga.json").read_text())
    firmware = record / "firmware.json"
    if firmware.is_file():
        data = json.loads(firmware.read_text())
        blocks = {int(key): value for key, value in data["blocks"].items()}
        trace["firmware"] = firmware_regions(blocks, data["block_size"], data["roms"],
                                             facts["kernel_ranges"], data["handoff_pc"])
    return trace


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("record", nargs="?", default=str(DEFAULT_RECORD))
    parser.add_argument("--facts", help="elfinfo JSON (default: facts.json in the record, written "
                                        "by record.py from the kernel it booted)")
    parser.add_argument("-o", "--output", default=str(DEFAULT_OUTPUT))
    args = parser.parse_args()
    record = Path(args.record)
    try:
        facts = json.loads(Path(args.facts or record / "facts.json").read_text())
        trace = build(record, facts)
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"timeline.py: cannot use the record in {record}: {error!r}", file=sys.stderr)
        return 2
    except TraceFormatError as error:
        print(f"timeline.py: {error}", file=sys.stderr)
        return 1
    Path(args.output).parent.mkdir(parents=True, exist_ok=True)
    Path(args.output).write_text(json.dumps(trace, separators=(",", ":")))
    print("\n".join(call_outline(trace, facts["functions"])))
    print(f"{trace['instructions']:,} instructions, {len(trace['pcs']):,} after collapsing loops, "
          f"{len(trace['spans']):,} spans -> {args.output}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
