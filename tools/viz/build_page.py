#!/usr/bin/env python3
"""Build the visualiser start page: one self-contained HTML file.

Runs elfinfo on the kernel (or reads a JSON file elfinfo wrote), puts the
facts, the recorded boot (target/viz/boot.json from record.py, if there is
one), the instruction tables (isa.json) and the page's CSS and JS from
tools/viz/static/ into one HTML file
that opens from disk with no server and no network.

    tools/viz/build_page.py                 # debug kernel -> target/viz/boot.html
    tools/viz/build_page.py --json f.json   # use facts elfinfo already wrote
    tools/viz/build_page.py --no-trace      # start page only
    tools/viz/build_page.py KERNEL -o out.html

A recording that does not match the kernel (another SHA-256 of the kernel
file, or a PC that is not one of its instructions) is left out with a
warning: re-record.

Exit status: 0 written, 2 missing kernel, JSON or tool.
"""

import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import elfinfo  # noqa: E402

STATIC = Path(__file__).resolve().parent / "static"
DEFAULT_OUTPUT = elfinfo.ROOT / "target/viz/boot.html"
DEFAULT_TRACE = elfinfo.ROOT / "target/viz/boot.json"
CSS_SLOT = "/*BOOT_CSS*/"
JS_SLOT = "/*BOOT_JS*/"
DATA_SLOT = "/*ELFINFO*/null"
TRACE_SLOT = "/*TRACE*/null"
LIVE_SLOT = "/*LIVE*/false"
ISA_SLOT = "/*ISA*/null"
JS_FILES = ("isa.js", "boot.js", "replay.js", "tasks.js", "live.js")


def script_safe_json(facts: dict) -> str:
    """JSON that cannot end the <script> element it sits in.

    Symbol names contain '<' and '>', so a name could hold '</script>'.
    '<\\/' means the same in a JS string; '<!--' is broken up the same way.
    """
    text = json.dumps(facts, separators=(",", ":"))
    return text.replace("</", "<\\/").replace("<!--", "<\\!--")


def trace_mismatch(trace: dict, facts: dict) -> str | None:
    """Why a recording does not belong to this kernel, or None if it does."""
    if not isinstance(trace, dict) or not isinstance(trace.get("pcs"), list):
        return "it has no list of recorded PCs"
    recorded, built = trace.get("kernel_sha256"), facts["kernel"].get("sha256")
    if not recorded:
        return "it has no SHA-256 of the kernel it recorded"
    if recorded != built:
        return "it was recorded from another kernel file (SHA-256 differs)"
    known = {ins["address"] for function in facts["functions"] for ins in function["instructions"]}
    unknown = sum(1 for pc in trace["pcs"] if pc not in known)
    if unknown:
        return f"{unknown} recorded PCs are not instructions of this kernel"
    if trace["pcs"] and trace["pcs"][0] != facts["kernel"]["entry"]:
        return "the recording does not start at the entry point"
    return None


def load_trace(path: Path, facts: dict) -> tuple[dict | None, str | None]:
    """The recorded boot at `path` if it belongs to this kernel: (trace, None), else (None, why).
    No file is (None, None). Raises OSError or ValueError if the file cannot be read."""
    if not path.is_file():
        return None, None
    trace = json.loads(path.read_text())
    problem = trace_mismatch(trace, facts)
    if problem:
        return None, f"{path} left out: {problem} (run tools/viz/record.py)"
    return trace, None


def build(facts: dict, trace: dict | None = None, static: Path = STATIC, live: bool = False) -> str:
    """The page. live: served by server.py, which shows the live controls."""
    page = (static / "boot.html").read_text()
    for slot in (CSS_SLOT, JS_SLOT, DATA_SLOT, TRACE_SLOT, LIVE_SLOT, ISA_SLOT):
        if page.count(slot) != 1:
            raise ValueError(f"template must hold {slot} exactly once")
    js = "\n".join((static / name).read_text() for name in JS_FILES if (static / name).is_file())
    fills = {CSS_SLOT: (static / "boot.css").read_text(), JS_SLOT: js,
             DATA_SLOT: script_safe_json(facts),
             TRACE_SLOT: script_safe_json(trace) if trace is not None else "null",
             LIVE_SLOT: "true" if live else "false",
             ISA_SLOT: script_safe_json(json.loads((static / "isa.json").read_text()))
             if (static / "isa.json").is_file() else "null"}
    # One pass over the template: text put into one slot (symbol names, COM1 output) is never
    # searched for another slot.
    pattern = re.compile("|".join(re.escape(slot) for slot in fills))
    return pattern.sub(lambda match: fills[match.group(0)], page)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kernel", nargs="?", default=str(elfinfo.DEFAULT_KERNEL))
    parser.add_argument("--json", help="read facts from this elfinfo JSON instead of the kernel")
    parser.add_argument("--trace", default=str(DEFAULT_TRACE), help="recorded boot from record.py")
    parser.add_argument("--no-trace", action="store_true", help="leave the recorded boot out")
    parser.add_argument("-o", "--output", default=str(DEFAULT_OUTPUT))
    args = parser.parse_args()

    if args.json:
        try:
            facts = json.loads(Path(args.json).read_text())
        except (OSError, ValueError) as error:
            print(f"build_page: cannot read {args.json}: {error}", file=sys.stderr)
            return 2
    else:
        kernel = Path(args.kernel)
        if not kernel.is_file():
            print(f"build_page: no kernel at {kernel} (run cargo build)", file=sys.stderr)
            return 2
        try:
            facts = elfinfo.analyse(kernel)
        except elfinfo.ToolError as error:
            print(f"build_page: {error}", file=sys.stderr)
            return 2

    trace = None
    if not args.no_trace:
        try:
            trace, problem = load_trace(Path(args.trace), facts)
        except (OSError, ValueError) as error:
            print(f"build_page: cannot read {args.trace}: {error}", file=sys.stderr)
            return 2
        if problem:
            print(f"build_page: {problem}", file=sys.stderr)

    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(build(facts, trace))
    print(output)
    return 0


if __name__ == "__main__":
    sys.exit(main())
