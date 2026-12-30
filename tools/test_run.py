#!/usr/bin/env python3
"""Unit tests for run.py: the QEMU argument builder, test mode, stopping QEMU with the runner, and
debug options on a test kernel. No QEMU needed.

    tools/test_run.py
"""

import os
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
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


class MonitorSocket(unittest.TestCase):
    def test_unix_socket(self):
        built = args(monitor_socket="/d/mon.sock")
        self.assertEqual(built[built.index("-monitor") + 1], "unix:/d/mon.sock,server=on,wait=off")
        self.assertNotIn("-S", built)  # the machine runs; only a gdb stub pauses it

    def test_with_the_gdb_socket(self):
        built = args(gdb_socket="/d/gdb.sock", monitor_socket="/d/mon.sock")
        self.assertIn("-gdb", built)
        self.assertIn("-monitor", built)

    def test_bad_paths_refused(self):
        for path in ("/d/a,b", "/" + "d" * run.SOCKET_PATH_MAX):
            with self.assertRaises(ValueError):
                args(monitor_socket=path)


class SerialSocket(unittest.TestCase):
    def test_socket_with_its_log(self):
        built = args(serial_file="/d/com1.txt", serial_socket="/d/com1.sock")
        self.assertEqual(built[built.index("-chardev") + 1],
                         "socket,id=com1,path=/d/com1.sock,server=on,wait=off,logfile=/d/com1.txt")
        self.assertEqual(built[built.index("-serial") + 1], "chardev:com1")
        self.assertEqual(built.count("-serial"), 1)

    def test_needs_the_log_file(self):
        with self.assertRaises(ValueError):
            args(serial_socket="/d/com1.sock")

    def test_bad_paths_refused(self):
        for options in ({"serial_socket": "/d/a,b"}, {"serial_socket": "/" + "d" * run.SOCKET_PATH_MAX},
                        {"serial_socket": "/d/s", "serial_file": "/d/a,b"}):
            with self.assertRaises(ValueError):
                args(**{"serial_file": "/d/log", **options})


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
    def test_the_disk_is_the_primary_ide_drive(self):
        built = run.qemu_args("k", gdb=False, trace=False, headless=True, disk="/a/disk.tar")
        self.assertEqual(built[built.index("-drive") + 1],
                         "file=/a/disk.tar,format=raw,if=ide,index=0,media=disk,snapshot=on")
        self.assertNotIn("-initrd", built)
        self.assertNotIn("-drive", run.qemu_args("k", gdb=False, trace=False, headless=True))
        with self.assertRaises(ValueError):
            run.qemu_args("k", gdb=False, trace=False, headless=True, disk="/a,b/disk.tar")

    def test_user_program_names_come_from_the_manifest(self):
        self.assertEqual(run.user_program_names(), ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat", "ls", "parent", "spin", "sh"])

    def test_disk_holds_programs_then_files(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            (folder / "bin").mkdir()
            (folder / "files").mkdir()
            (folder / "bin" / "hello").write_bytes(b"\x7fELF hello")
            (folder / "files" / "b.txt").write_bytes(b"bee")
            (folder / "files" / "a.txt").write_bytes(b"")
            out = folder / "out" / "disk.tar"
            path = run.build_disk([str(folder / "bin" / "hello")], folder / "files", out)
            self.assertEqual(path, str(out))
            first = out.read_bytes()
            self.assertEqual(first[257:263], b"ustar\x00", "plain ustar, no PAX headers")
            with tarfile.open(out) as archive:
                members = archive.getmembers()
                self.assertEqual([m.name for m in members], ["hello", "a.txt", "b.txt"])
                self.assertTrue(all(m.mtime == 0 and m.uid == 0 and m.isfile() for m in members))
                self.assertEqual(archive.extractfile("b.txt").read(), b"bee")
            run.build_disk([str(folder / "bin" / "hello")], folder / "files", out)
            self.assertEqual(out.read_bytes(), first, "same input, same bytes")
            self.assertEqual(len(first) % 512, 0, "whole sectors")
            self.assertEqual(sorted(p.name for p in out.parent.iterdir()), ["disk.tar"], "the .tmp is renamed")

    def test_disk_refuses_long_and_duplicate_names(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            long_name = folder / ("x" * 32)
            long_name.write_bytes(b"")
            with self.assertRaises(ValueError):
                run.build_disk([str(long_name)], folder / "none", folder / "r.tar")
            (folder / "files").mkdir()
            (folder / "files" / "hello").write_bytes(b"")
            (folder / "hello").write_bytes(b"")
            with self.assertRaises(ValueError):
                run.build_disk([str(folder / "hello")], folder / "files", folder / "r.tar")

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
        for options in ({"gdb": True}, {"trace": True}, {"serial_file": "s.txt"}, {"gdb_socket": "/t/g"},
                        {"monitor_socket": "/t/m"}, {"serial_socket": "/t/s", "serial_file": "/t/f"}):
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

    def test_sigterm_to_the_runner_stops_the_child(self):
        # The runner is a small script around run_test; its child writes its PID, then sleeps.
        with tempfile.TemporaryDirectory() as tmp:
            pid_file = Path(tmp) / "child.pid"
            child = f"import os, time; open({str(pid_file)!r}, 'w').write(str(os.getpid())); time.sleep(30)"
            runner = subprocess.Popen([sys.executable, "-c",
                                       "import sys; sys.path.insert(0, sys.argv[1]); import run; "
                                       "run.run_test([sys.executable, '-c', sys.argv[2]], 60)",
                                       str(ROOT), child])
            deadline = time.monotonic() + 10
            while not (pid_file.exists() and pid_file.read_text()) and time.monotonic() < deadline:
                time.sleep(0.05)
            child_pid = int(pid_file.read_text())
            runner.terminate()
            self.assertEqual(runner.wait(timeout=10), 128 + signal.SIGTERM)
            time.sleep(0.2)
            with self.assertRaises(ProcessLookupError):  # the child is gone
                os.kill(child_pid, 0)


class DebuggingATestKernel(unittest.TestCase):
    """A debug option turns the automatic test mode off (main() decides; checked via the
    command line it prints, with QEMU replaced by a stand-in that exits at once)."""

    def run_main(self, *options):
        kernel_dir = tempfile.mkdtemp()
        kernel = Path(kernel_dir) / "kernel-0123456789abcdef"
        kernel.write_bytes(b"")
        with mock.patch.object(run.shutil, "which", return_value="/bin/true"), \
                mock.patch.object(run.subprocess, "run",
                                  return_value=subprocess.CompletedProcess([], 0, "", "")), \
                mock.patch.object(run, "user_programs", return_value=["/u/hello"]), \
                mock.patch.object(run, "build_disk", return_value="/u/disk.tar"), \
                mock.patch.object(run, "run_test", return_value=0) as run_test, \
                mock.patch.object(run.os, "execvp") as execvp, \
                mock.patch.object(sys, "argv", ["run.py", str(kernel), *options]), \
                mock.patch.object(sys, "stderr"):
            try:
                run.main()
            except SystemExit as error:
                return error.code, run_test, execvp
        return None, run_test, execvp

    def test_plain_test_kernel_runs_as_a_test(self):
        _, run_test, execvp = self.run_main()
        self.assertTrue(run_test.called)
        self.assertFalse(execvp.called)

    def test_gdb_socket_boots_it_as_usual(self):
        _, run_test, execvp = self.run_main("--headless", "--gdb-socket", "/tmp/x/gdb.sock")
        self.assertFalse(run_test.called)
        self.assertIn("unix:/tmp/x/gdb.sock,server=on,wait=off", execvp.call_args.args[1])

    def test_monitor_socket_boots_it_as_usual(self):
        _, run_test, execvp = self.run_main("--headless", "--monitor-socket", "/tmp/x/mon.sock")
        self.assertFalse(run_test.called)
        self.assertIn("unix:/tmp/x/mon.sock,server=on,wait=off", execvp.call_args.args[1])

    def test_the_disk_is_attached(self):
        _, run_test, _ = self.run_main()
        args = run_test.call_args.args[0]
        self.assertTrue(args[args.index("-drive") + 1].startswith("file=/u/disk.tar,"))
        self.assertNotIn("-initrd", args)

    def test_no_user_boots_without_a_disk(self):
        _, run_test, _ = self.run_main("--no-user")
        self.assertNotIn("-drive", run_test.call_args.args[0])

    def test_test_option_with_a_debug_option_is_an_error(self):
        code, run_test, execvp = self.run_main("--test", "--gdb")
        self.assertEqual(code, 2)
        self.assertFalse(run_test.called or execvp.called)


if __name__ == "__main__":
    unittest.main()
