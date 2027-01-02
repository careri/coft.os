#!/usr/bin/env python3
"""Unit tests for tasks.py: the kernel's TASK_VIEW table parsed from bytes and from `xp` values.
No QEMU needed."""

import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import tasks  # noqa: E402


def row(pid, ppid=tasks.NONE, state=1, ticks=0, files=0, waits=tasks.NONE, flags=0, name=b"", cwd=b""):
    return tasks.ROW.pack(pid, ppid, state, ticks, files, waits, flags, name, cwd)


def table(rows, magic=tasks.MAGIC, version=tasks.VERSION, row_size=tasks.ROW.size, rows_max=64, sequence=7):
    return tasks.HEADER.pack(magic, version, len(rows), row_size, rows_max, sequence) + b"".join(rows)


SAMPLE = table([
    row(0, ticks=1523, name=b"kmain"),
    row(3, state=2, ticks=41, flags=tasks.FLAG_PROCESS, name=b"sh", cwd=b"/bin", waits=4),
    row(4, ppid=3, state=0, ticks=880, files=1, flags=tasks.FLAG_PROCESS | tasks.FLAG_CWD_CUT,
        name=b"spin", cwd=b"b/c"),
])


class Parse(unittest.TestCase):
    def test_sizes_match_the_kernel(self):
        # kernel/src/view.rs: six 32-bit values; seven 32-bit values, 16 + 32 bytes.
        self.assertEqual((tasks.HEADER.size, tasks.ROW.size), (24, 76))

    def test_rows(self):
        view = tasks.parse(SAMPLE)
        self.assertEqual(view["sequence"], 7)
        kmain, sh, spin = view["rows"]
        self.assertEqual(kmain, {"pid": 0, "ppid": None, "state": "running", "ticks": 1523, "name": "kmain",
                                 "process": False, "cwd": None, "files": None, "waits": None})
        self.assertEqual((sh["state"], sh["cwd"], sh["waits"], sh["files"]), ("blocked", "/bin", 4, 0))
        self.assertEqual((spin["ppid"], spin["state"], spin["cwd"], spin["files"]), (3, "ready", "...b/c", 1))

    def test_bad_headers(self):
        for data, why in [(SAMPLE[:10], "header needs"),
                          (table([], magic=0), "bad magic"),
                          (table([], version=2), "version 2"),
                          (table([], row_size=80), "rows of 80 bytes"),
                          (table([row(0)] * 3, rows_max=2), "over rows_max"),
                          (SAMPLE[:-1], "3 rows need")]:
            with self.subTest(why=why), self.assertRaisesRegex(tasks.ViewError, why):
                tasks.parse(data)

    def test_physical(self):
        self.assertEqual(tasks.physical(0xC018744C), 0x18744C)
        self.assertEqual(tasks.physical(0x1000), 0x1000)


class Read(unittest.TestCase):
    def memory(self, base, data):
        data += b"\0" * (-len(data) % 4)
        return {base + i: struct.unpack_from("<I", data, i)[0] for i in range(0, len(data), 4)}

    def test_reads_the_header_then_the_rows_in_use(self):
        memory = self.memory(0x18744C, SAMPLE)
        calls = []

        def read_words(address, count):
            calls.append((address, count))
            return {a: v for a, v in memory.items() if address <= a < address + 4 * count}

        view = tasks.read(read_words, 0xC018744C)
        self.assertEqual([r["name"] for r in view["rows"]], ["kmain", "sh", "spin"])
        self.assertEqual(calls, [(0x18744C, 6), (0x18744C, (24 + 3 * 76) // 4)])

    def test_a_missing_value_is_an_error(self):
        with self.assertRaisesRegex(tasks.ViewError, "no value read"):
            tasks.read(lambda address, count: {}, 0xC0000000)


if __name__ == "__main__":
    unittest.main()
