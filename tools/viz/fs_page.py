#!/usr/bin/env python3
"""Build the file system page: one self-contained HTML file that explains the ext2 disk.

Runs ext2info on the image and puts its facts and the page's CSS and JS from tools/viz/static/
into one HTML file that opens from disk with no server and no network. server.py serves the same
page at /fs.

    tools/viz/fs_page.py                    # target/user/disk.img -> target/viz/fs.html
    tools/viz/fs_page.py IMAGE -o out.html

Exit status: 0 written, 2 missing or unreadable image.
"""

import argparse
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_page  # noqa: E402
import ext2info  # noqa: E402

STATIC = Path(__file__).resolve().parent / "static"
DEFAULT_OUTPUT = ext2info.ROOT / "target/viz/fs.html"
CSS_SLOT = "/*FS_CSS*/"
JS_SLOT = "/*FS_JS*/"
DATA_SLOT = "/*EXT2INFO*/null"
CSS_FILES = ("boot.css", "fs.css")


def build(facts: dict, static: Path = STATIC) -> str:
    """The page with `facts` (from ext2info.analyse) and the CSS and JS filled in."""
    page = (static / "fs.html").read_text()
    for slot in (CSS_SLOT, JS_SLOT, DATA_SLOT):
        if page.count(slot) != 1:
            raise ValueError(f"fs.html must hold {slot} exactly once")
    css = "\n".join((static / name).read_text() for name in CSS_FILES)
    # The facts go in last, so a slot name inside them is never replaced.
    page = page.replace(CSS_SLOT, css).replace(JS_SLOT, (static / "fs.js").read_text())
    return page.replace(DATA_SLOT, build_page.script_safe_json(facts))


class FsPageCache:
    """The page for the current image, rebuilt when the image file changes."""

    def __init__(self, image: Path):
        self.image = image
        self.key, self.page = None, None
        self.lock = threading.Lock()

    def get(self) -> bytes:
        """Raises OSError (no image) or ext2info.Ext2Error (not one ext2info reads)."""
        with self.lock:
            stat = self.image.stat()
            key = (stat.st_mtime_ns, stat.st_size)
            if key != self.key:
                self.page = build(ext2info.analyse(self.image)).encode()
                self.key = key
            return self.page


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("image", nargs="?", default=str(ext2info.DEFAULT_IMAGE))
    parser.add_argument("-o", "--output", default=str(DEFAULT_OUTPUT))
    args = parser.parse_args()
    try:
        facts = ext2info.analyse(Path(args.image))
    except (OSError, ext2info.Ext2Error) as error:
        print(f"fs_page.py: {args.image}: {error} (run.py builds the disk)", file=sys.stderr)
        return 2
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(build(facts))
    print(output)
    return 0


if __name__ == "__main__":
    sys.exit(main())
