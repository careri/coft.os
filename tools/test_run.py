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


class TestMode(unittest.TestCase):
    def test_cargo_test_binary_is_a_test_kernel(self):
        self.assertTrue(run.is_test_kernel("target/i486-os/debug/build/kernel/59654ee2930c4cb2/out/kernel-59654ee2930c4cb2"))
        self.assertTrue(run.is_test_kernel("target/i486-os/debug/deps/kernel-0123456789abcdef"))

    def test_cargo_run_binary_is_not(self):
        for path in ("target/i486-os/debug/kernel", "kernel-0123", "kernel-0123456789ABCDEF",
                     "kernel-0123456789abcdef.d", "-0123456789abcdef"):
            self.assertFalse(run.is_test_kernel(path), path)

    def test_qemu_arguments(self):
        built = run.qemu_args("k", gdb=False, trace=False, headless=False, test=True)
        self.assertEqual(built[built.index("-serial") + 1], "stdio")  # no monitor mixed in
        self.assertIn("none", built)  # no window
        self.assertIn("-no-reboot", built)  # a triple fault exits with status 0

    def test_debug_options_refused(self):
        for options in ({"gdb": True}, {"trace": True}, {"serial_file": "s.txt"}, {"gdb_socket": "/t/g"}):
            with self.assertRaises(ValueError):
                run.qemu_args("k", **{"gdb": False, "trace": False, "headless": True, **options}, test=True)

    def test_verdicts(self):
        cases = {33: 0, 35: 1, 0: 1, 1: 1, None: 1}
        for status, expected in cases.items():
            self.assertEqual(run.test_verdict(status, 60)[0], expected, status)
        self.assertIn("timeout after 60 s", run.test_verdict(None, 60)[1])
        self.assertIn("triple fault", run.test_verdict(0, 60)[1])

    def test_run_test_maps_the_status(self):
        python = sys.executable
        self.assertEqual(run.run_test([python, "-c", "raise SystemExit(33)"], 10), 0)
        self.assertEqual(run.run_test([python, "-c", "raise SystemExit(35)"], 10), 1)

    def test_run_test_times_out(self):
        python = sys.executable
        self.assertEqual(run.run_test([python, "-c", "import time; time.sleep(10)"], 0.2), 1)


if __name__ == "__main__":
    unittest.main()
