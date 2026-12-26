#!/usr/bin/env python3
"""Unit tests for run.py's QEMU argument builder. No QEMU needed.

    tools/test_run.py
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import run  # noqa: E402


def args(**options) -> list[str]:
    return run.qemu_args("k", gdb=False, trace=False, headless=True, **options)


class GdbStub(unittest.TestCase):
    def test_tcp(self):
        built = run.qemu_args("k", gdb=True, trace=False, headless=True)
        self.assertIn(run.GDB_ADDRESS, built)
        self.assertIn("-S", built)
        self.assertIn("-no-shutdown", built)

    def test_unix_socket(self):
        built = args(gdb_socket="/d/gdb.sock")
        self.assertEqual(built[built.index("-gdb") + 1], "unix:/d/gdb.sock,server=on,wait=off")
        self.assertIn("-S", built)
        self.assertIn("-no-shutdown", built)
        self.assertNotIn(run.GDB_ADDRESS, built)

    def test_no_stub_by_default(self):
        built = args()
        self.assertNotIn("-gdb", built)
        self.assertNotIn("-S", built)

    def test_both_refused(self):
        with self.assertRaises(ValueError):
            run.qemu_args("k", gdb=True, trace=False, headless=True, gdb_socket="/d/s")

    def test_long_path_refused(self):
        args(gdb_socket="/" + "d" * (run.SOCKET_PATH_MAX - 1))  # exactly the limit
        with self.assertRaises(ValueError):
            args(gdb_socket="/" + "d" * run.SOCKET_PATH_MAX)

    def test_comma_in_path_refused(self):
        with self.assertRaises(ValueError):
            args(gdb_socket="/d/a,b")


class ExecLog(unittest.TestCase):
    def test_options(self):
        built = args(exec_log="t.log", one_insn=True, dfilter="0x100000+0x10")
        self.assertIn("exec,nochain", built)
        self.assertIn("tcg,one-insn-per-tb=on", built)
        self.assertIn("0x100000+0x10", built)

    def test_trace_and_exec_log_refused(self):
        with self.assertRaises(ValueError):
            run.qemu_args("k", gdb=False, trace=True, headless=True, exec_log="t.log")


if __name__ == "__main__":
    unittest.main()
