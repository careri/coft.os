#!/usr/bin/env python3
"""Build the visualiser start page: one self-contained HTML file.

Runs elfinfo on the kernel (or reads a JSON file elfinfo wrote), puts the
facts and the page's CSS and JS from tools/viz/static/ into one HTML file
that opens from disk with no server and no network.

    tools/viz/build_page.py                 # debug kernel -> target/viz/boot.html
    tools/viz/build_page.py --json f.json   # use facts elfinfo already wrote
    tools/viz/build_page.py KERNEL -o out.html

Exit status: 0 written, 2 missing kernel, JSON or tool.
"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import elfinfo  # noqa: E402

STATIC = Path(__file__).resolve().parent / "static"
DEFAULT_OUTPUT = elfinfo.ROOT / "target/viz/boot.html"
CSS_SLOT = "/*BOOT_CSS*/"
JS_SLOT = "/*BOOT_JS*/"
DATA_SLOT = "/*ELFINFO*/null"


def script_safe_json(facts: dict) -> str:
    """JSON that cannot end the <script> element it sits in.

    Symbol names contain '<' and '>', so a name could hold '</script>'.
    '<\\/' means the same in a JS string; '<!--' is broken up the same way.
    """
    text = json.dumps(facts, separators=(",", ":"))
    return text.replace("</", "<\\/").replace("<!--", "<\\!--")


def build(facts: dict, static: Path = STATIC) -> str:
    page = (static / "boot.html").read_text()
    for slot in (CSS_SLOT, JS_SLOT, DATA_SLOT):
        if page.count(slot) != 1:
            raise ValueError(f"template must hold {slot} exactly once")
    css = (static / "boot.css").read_text()
    js = (static / "boot.js").read_text()
    # Data last: the JSON is large and must not be searched for the other slots.
    page = page.replace(CSS_SLOT, css).replace(JS_SLOT, js)
    return page.replace(DATA_SLOT, script_safe_json(facts))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kernel", nargs="?", default=str(elfinfo.DEFAULT_KERNEL))
    parser.add_argument("--json", help="read facts from this elfinfo JSON instead of the kernel")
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

    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(build(facts))
    print(output)
    return 0


if __name__ == "__main__":
    sys.exit(main())
