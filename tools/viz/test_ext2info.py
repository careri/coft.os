#!/usr/bin/env python3
"""Tests for ext2info.py and fs_page.py, on an image run.build_disk makes from small made-up programs.
Skipped without e2fsprogs (mke2fs, debugfs)."""

import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent.parent))
import ext2info  # noqa: E402
import fs_page  # noqa: E402
import run  # noqa: E402


def find_debugfs() -> str | None:
    return shutil.which("debugfs") or next((path for path in ("/usr/sbin/debugfs", "/sbin/debugfs")
                                            if Path(path).exists()), None)


def have_e2fsprogs() -> bool:
    try:
        run.find_mke2fs()
    except RuntimeError:
        return False
    return find_debugfs() is not None


@unittest.skipUnless(have_e2fsprogs(), "e2fsprogs (mke2fs, debugfs) not installed")
class Ext2Info(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        root = Path(cls.folder.name)
        programs = []
        # hello: 20 KiB, so it needs the single indirect block; tiny: one block.
        for name, size in (("hello", 20 * 1024 + 5), ("tiny", 10)):
            path = root / name
            path.write_bytes(bytes(index % 251 for index in range(size)))
            programs.append(str(path))
        files = root / "files"
        (files / "docs").mkdir(parents=True)
        (files / "hello.txt").write_text("hi\n")
        (files / "docs" / "a.txt").write_text("a\n")
        cls.image = Path(run.build_disk(programs, files, root / "disk.img", test=True))
        cls.entries = run.disk_entries(programs, files, True)
        cls.facts = ext2info.analyse(cls.image)

    @classmethod
    def tearDownClass(cls):
        cls.folder.cleanup()

    def inode_of(self, path: str) -> dict:
        number = next(number for number, known in self.facts["paths"].items() if known == path)
        return self.facts["inodes"][number]

    def test_every_block_has_one_role(self):
        roles = self.facts["roles"]
        self.assertEqual(len(roles), self.facts["superblock"][1]["value"])
        self.assertEqual(roles.count("free"), self.facts["superblock"][2]["value"])
        claimed = {}
        for number, inode in self.facts["inodes"].items():
            blocks = [block for block in inode["data_blocks"] if block]
            blocks += [indirect["block"] for indirect in inode["indirect_blocks"]]
            for block in blocks:
                self.assertNotIn(block, claimed, f"block {block}: inode {number} and {claimed.get(block)}")
                claimed[block] = number
                self.assertIn(roles[block], ("data", "directory", "indirect"))

    def test_tree_matches_the_archive(self):
        expected = {"/" + name + ("/" if data is None else "") for name, data, _ in self.entries}
        expected.add("/lost+found/")
        self.assertEqual({entry["path"] for entry in self.facts["tree"]}, expected)
        for name, data, mode in self.entries:
            if data is not None:
                inode = self.inode_of("/" + name)
                self.assertEqual(inode["size"], len(data))
                self.assertEqual(inode["permissions"], f"{mode:04o}")

    def test_data_blocks_hold_the_file(self):
        inode = self.inode_of("/" + run.BIG_FILE)
        data = self.image.read_bytes()
        content = b"".join(data[block * 1024:(block + 1) * 1024] for block in inode["data_blocks"])
        self.assertEqual(content[:inode["size"]], run.big_file())
        self.assertEqual([indirect["level"] for indirect in inode["indirect_blocks"]], ["single", "double", "double-2"])

    def test_blocks_match_debugfs(self):
        for path in ("/bin/hello", "/bin/tiny", "/" + run.BIG_FILE):
            listed = subprocess.run([find_debugfs(), "-R", f"blocks {path}", str(self.image)],
                                    capture_output=True, text=True, check=True).stdout.split()
            inode = self.inode_of(path)
            ours = [block for block in inode["data_blocks"] if block]
            ours += [indirect["block"] for indirect in inode["indirect_blocks"]]
            self.assertEqual(sorted(ours), sorted(int(block) for block in listed), path)

    def test_inode_location(self):
        location = self.inode_of("/").get("location")
        self.assertEqual(location["index"], 1)
        self.assertEqual(location["block"], self.facts["groups"][0]["inode_table"])
        self.assertEqual(location["offset"], self.facts["inode_size"])
        self.assertEqual(location["sector"], location["block"] * 2 + location["offset"] // 512)

    def test_dirents_point_at_their_inodes(self):
        root = self.facts["directories"]["2"]
        self.assertEqual([entry["name"] for entry in root[:2]], [".", ".."])
        self.assertEqual(sum(entry["record_length"] for entry in root), 1024)
        for entry in root[2:]:
            self.assertEqual(self.facts["paths"][str(entry["inode"])].lstrip("/"), entry["name"])

    def damaged(self, change) -> Path:
        data = bytearray(self.image.read_bytes())
        change(data)
        path = Path(self.folder.name) / "damaged.img"
        path.write_bytes(bytes(data))
        return path

    def test_a_dirent_ending_at_1020_is_damaged(self):
        block = self.facts["directories"]["2"][0]["block"]

        def change(data):
            at = block * 1024
            data[at:at + 1024] = bytes(1024)
            data[at:at + 8] = (2).to_bytes(4, "little") + (1008).to_bytes(2, "little") + bytes([1, 2])
            data[at + 8] = ord(".")
            data[at + 1008:at + 1016] = (2).to_bytes(4, "little") + (12).to_bytes(2, "little") + bytes([2, 2])
            data[at + 1016:at + 1018] = b".."
        with self.assertRaisesRegex(ext2info.Ext2Error, "no room for a header"):
            ext2info.analyse(self.damaged(change))

    def test_a_cut_image_is_an_ext2_error(self):
        def cut(data):
            del data[8 * 1024:]
        with self.assertRaises(ext2info.Ext2Error):
            ext2info.analyse(self.damaged(cut))

    def test_page_embeds_the_facts(self):
        page = fs_page.build(self.facts)
        for slot in (fs_page.CSS_SLOT, fs_page.JS_SLOT, fs_page.DATA_SLOT):
            self.assertNotIn(slot, page)
        match = re.search(r"^const FACTS = (.*);$", page, re.M)
        self.assertEqual(json.loads(match.group(1).replace("<\\!--", "<!--")), self.facts)

    def test_page_cache_rebuilds_when_the_image_changes(self):
        cache = fs_page.FsPageCache(self.image)
        first = cache.get()
        self.assertIs(cache.get(), first)
        cache.key = None
        self.assertEqual(cache.get(), first)


class Errors(unittest.TestCase):
    def test_not_ext2(self):
        with tempfile.NamedTemporaryFile() as file:
            file.write(bytes(4096))
            file.flush()
            with self.assertRaisesRegex(ext2info.Ext2Error, "not ext2"):
                ext2info.analyse(Path(file.name))

    def test_too_small(self):
        with self.assertRaisesRegex(ext2info.Ext2Error, "too small"):
            ext2info.Image(bytes(100))

    def test_missing_image_exits_2(self):
        script = HERE / "fs_page.py"
        done = subprocess.run([sys.executable, str(script), "/nonexistent.img", "-o", "/dev/null"],
                              capture_output=True, text=True)
        self.assertEqual(done.returncode, 2)
        self.assertIn("run.py builds the disk", done.stderr)


if __name__ == "__main__":
    unittest.main()
