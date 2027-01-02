#!/usr/bin/env python3
"""Unit tests for run.py: the QEMU argument builder, test mode, stopping QEMU with the runner, and
debug options on a test kernel. No QEMU needed.

    tools/test_run.py
"""

import io
import os
import shutil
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
        built = run.qemu_args("k", gdb=False, trace=False, headless=True, disk="/a/disk.img")
        self.assertEqual(built[built.index("-drive") + 1],
                         "file=/a/disk.img,format=raw,if=ide,index=0,media=disk")
        self.assertNotIn("-initrd", built)
        self.assertNotIn("-drive", run.qemu_args("k", gdb=False, trace=False, headless=True))
        with self.assertRaises(ValueError):
            run.qemu_args("k", gdb=False, trace=False, headless=True, disk="/a,b/disk.tar")

    def test_user_program_names_come_from_the_manifest(self):
        self.assertEqual(run.user_program_names(), ["hello", "badptr", "cli", "port", "kmem", "ownmem", "readkey", "cat", "ls", "parent", "spin", "sh", "stat", "fstest",
                                                     "mkdir", "rm", "rmdir", "touch", "cp", "put", "wtest"])

    def make_input(self, folder: Path) -> tuple[list[str], Path]:
        (folder / "bin").mkdir()
        (folder / "files" / "docs").mkdir(parents=True)
        (folder / "bin" / "hello").write_bytes(b"\x7fELF hello")
        (folder / "files" / "b.txt").write_bytes(b"bee")
        (folder / "files" / "a.txt").write_bytes(b"")
        (folder / "files" / "docs" / "notes.txt").write_bytes(b"notes")
        return [str(folder / "bin" / "hello")], folder / "files"

    def test_disk_entries_programs_then_files(self):
        with tempfile.TemporaryDirectory() as folder:
            programs, files = self.make_input(Path(folder))
            entries = run.disk_entries(programs, files, test=False)
            self.assertEqual([(name, mode) for name, _, mode in entries],
                             [("bin", 0o755), ("bin/hello", 0o755), ("a.txt", 0o644), ("b.txt", 0o644),
                              ("docs", 0o755), ("docs/notes.txt", 0o644)])
            self.assertEqual(entries[3][1], b"bee")
            self.assertIsNone(entries[0][1], "a folder")
            test_entries = run.disk_entries(programs, files, test=True)
            self.assertEqual([name for name, _, _ in test_entries[-2:]], ["test", "test/big.bin"])
            big = test_entries[-1][1]
            self.assertEqual(len(big), run.BIG_SIZE)
            self.assertEqual(big[4 * 1000:4 * 1001], (1000).to_bytes(4, "little"))

    def test_archive_has_fixed_owner_and_time(self):
        data = run.archive([("bin", None, 0o755), ("bin/x", b"xy", 0o755)])
        self.assertEqual(data[257:263], b"ustar\x00", "plain ustar, no PAX headers")
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            members = archive.getmembers()
            self.assertEqual([(m.name, m.isdir()) for m in members], [("bin", True), ("bin/x", False)])
            self.assertTrue(all(m.mtime == 0 and m.uid == 0 and m.gid == 0 for m in members))
        self.assertEqual(run.archive([("bin", None, 0o755)]), run.archive([("bin", None, 0o755)]))

    def test_disk_size(self):
        self.assertEqual(run.disk_size_kib([("a", b"", 0o644)]), 1024, "1 MiB of room")
        self.assertEqual(run.disk_size_kib([("a", bytes(2_000_000), 0o644)]), 3520)  # 2441 + 1024 → 3520
        self.assertEqual(run.disk_size_kib([("a", bytes(2_000_000), 0o644)]) % 64, 0)
        self.assertEqual(run.disk_inodes([("a", b"", 0o644), ("b", None, 0o755)]), 130)

    def test_disk_refuses_long_and_duplicate_paths(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            (folder / "files").mkdir()
            (folder / "files" / ("x" * 255)).write_bytes(b"")
            with self.assertRaises(ValueError):
                run.disk_entries([], folder / "files", test=False)  # "/" + 255 bytes
            (folder / "files" / ("x" * 255)).unlink()
            (folder / "files" / "bin").mkdir()  # the programs' folder
            with self.assertRaises(ValueError):
                run.disk_entries([], folder / "files", test=False)

    def test_mke2fs_missing(self):
        with mock.patch.object(run.shutil, "which", return_value=None), \
                mock.patch.object(run.os, "access", return_value=False):
            with self.assertRaises(RuntimeError):
                run.find_mke2fs()

    @unittest.skipUnless(shutil.which("e2fsck") or os.access("/usr/sbin/e2fsck", os.X_OK), "e2fsprogs missing")
    def test_disk_is_a_clean_ext2_image_and_the_same_each_time(self):
        e2fsck = shutil.which("e2fsck") or "/usr/sbin/e2fsck"
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            programs, files = self.make_input(folder)
            out = folder / "out" / "disk.img"
            self.assertEqual(run.build_disk(programs, files, out, test=True), str(out))
            first = out.read_bytes()
            self.assertEqual(first[1024 + 56:1024 + 58], b"\x53\xef", "the ext2 magic in the superblock")
            self.assertEqual(len(first) % (64 * 1024), 0)
            check = subprocess.run([e2fsck, "-fn", str(out)], capture_output=True, text=True)
            self.assertEqual(check.returncode, 0, check.stdout + check.stderr)
            time.sleep(1.1)  # the creation time must not change the bytes
            run.build_disk(programs, files, out, test=True)
            self.assertEqual(out.read_bytes(), first, "same input, same bytes")
            self.assertEqual(sorted(p.name for p in out.parent.iterdir()), ["disk.img"],
                             "the .tmp is renamed and the archive removed")

    def test_mke2fs_failure_drops_the_2038_warning(self):
        failed = subprocess.CompletedProcess([], 1, "", f"{run.MKE2FS_WARNING} and are deprecated\nbad archive\n")
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(run, "find_mke2fs", return_value="/sbin/mke2fs"), \
                mock.patch.object(run.subprocess, "run", return_value=failed) as called:
            with self.assertRaises(RuntimeError) as raised:
                run.build_disk([], Path(folder) / "none", Path(folder) / "disk.img")
            self.assertIn("bad archive", str(raised.exception))
            self.assertNotIn(run.MKE2FS_WARNING, str(raised.exception))
            self.assertIn("1.47.1", str(raised.exception))
            self.assertEqual(called.call_args.kwargs["env"]["SOURCE_DATE_EPOCH"], "0")
            command = called.call_args.args[0]
            self.assertIn(f".{os.getpid()}.tmp", command[-2], "the process id keeps two runs apart")
            self.assertIn(f".root.{os.getpid()}.tar", command[command.index("-d") + 1])
            self.assertEqual(list(Path(folder).iterdir()), [], "no archive or .tmp left behind")

    def test_ctrl_c_during_mke2fs_leaves_no_temporary_files(self):
        def interrupted(command, **kwargs):
            Path(command[-2]).write_bytes(b"half an image")
            raise KeyboardInterrupt
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(run, "find_mke2fs", return_value="/sbin/mke2fs"), \
                mock.patch.object(run.subprocess, "run", side_effect=interrupted):
            with self.assertRaises(KeyboardInterrupt):
                run.build_disk([], Path(folder) / "none", Path(folder) / "disk.img")
            self.assertEqual(list(Path(folder).iterdir()), [])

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
    command line it prints, with QEMU replaced by stand-ins). Also the run's copy of the disk
    and the e2fsck verdict."""

    def run_main(self, *options, fsck_status=0, qemu=None):
        kernel_dir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, kernel_dir)
        kernel = Path(kernel_dir) / "kernel-0123456789abcdef"
        kernel.write_bytes(b"")
        self.disk = Path(kernel_dir) / "disk.img"
        self.disk.write_bytes(b"image")
        self.copies = []

        def fake_qemu(args, *_):
            drive = next((a for a in args if a.startswith("file=")), None)
            if drive:
                copy = Path(drive[len("file="):].split(",")[0])
                self.copies.append((copy, copy.read_bytes()))
            if qemu:
                qemu()
            return 0

        with mock.patch.object(run.shutil, "which", return_value="/bin/true"), \
                mock.patch.object(run.subprocess, "run", side_effect=lambda command, **_: subprocess.CompletedProcess(
                    [], fsck_status if "-fn" in command else 0, "fsck says\n", "")), \
                mock.patch.object(run, "user_programs", return_value=["/u/hello"]), \
                mock.patch.object(run, "build_disk", return_value=str(self.disk)), \
                mock.patch.object(run, "run_test", side_effect=fake_qemu) as run_test, \
                mock.patch.object(run, "run_qemu", side_effect=fake_qemu) as run_qemu, \
                mock.patch.object(sys, "argv", ["run.py", str(kernel), *options]), \
                mock.patch.object(sys, "stderr") as stderr:
            try:
                code = run.main()
            except SystemExit as error:
                code = error.code
        self.printed = "".join(call.args[0] for call in stderr.write.call_args_list)
        return code, run_test, run_qemu

    def test_plain_test_kernel_runs_as_a_test(self):
        _, run_test, run_qemu = self.run_main()
        self.assertTrue(run_test.called)
        self.assertFalse(run_qemu.called)

    def test_gdb_socket_boots_it_as_usual(self):
        _, run_test, run_qemu = self.run_main("--headless", "--gdb-socket", "/tmp/x/gdb.sock")
        self.assertFalse(run_test.called)
        self.assertIn("unix:/tmp/x/gdb.sock,server=on,wait=off", run_qemu.call_args.args[0])

    def test_monitor_socket_boots_it_as_usual(self):
        _, run_test, run_qemu = self.run_main("--headless", "--monitor-socket", "/tmp/x/mon.sock")
        self.assertFalse(run_test.called)
        self.assertIn("unix:/tmp/x/mon.sock,server=on,wait=off", run_qemu.call_args.args[0])

    def test_the_disk_is_a_copy_removed_after_the_run(self):
        code, _, _ = self.run_main()
        self.assertEqual(code, 0)
        [(copy, data)] = self.copies
        self.assertEqual(copy.name, f"disk.run.{os.getpid()}.img")
        self.assertEqual(data, b"image")
        self.assertFalse(copy.exists(), "removed after QEMU exits")
        self.assertTrue(self.disk.exists(), "the built image is kept")

    def test_the_copy_is_removed_when_run_py_is_stopped(self):
        def stopped():
            raise SystemExit(128 + 15)
        code, _, _ = self.run_main("--headless", "--gdb-socket", "/tmp/x/gdb.sock", qemu=stopped)
        self.assertEqual(code, 128 + 15)
        self.assertFalse(self.copies[0][0].exists())

    def test_a_dirty_disk_fails_a_test_run(self):
        code, _, _ = self.run_main(fsck_status=4)
        self.assertEqual(code, 1)
        self.assertIn("error: e2fsck", self.printed)
        self.assertIn("fsck says", self.printed)

    def test_a_dirty_disk_only_warns_otherwise(self):
        code, _, _ = self.run_main("--headless", "--gdb-socket", "/tmp/x/gdb.sock", fsck_status=4)
        self.assertEqual(code, 0)
        self.assertIn("warning: e2fsck", self.printed)

    def test_copies_of_dead_runs_are_removed(self):
        with tempfile.TemporaryDirectory() as folder:
            image = Path(folder) / "disk.img"
            image.write_bytes(b"new")
            dead = Path(folder) / "disk.run.999999999.img"
            dead.write_bytes(b"old")
            alive = Path(folder) / f"disk.run.{os.getppid()}.img"
            alive.write_bytes(b"other run")
            copy = run.run_copy(str(image))
            self.assertEqual(copy.read_bytes(), b"new")
            self.assertFalse(dead.exists())
            self.assertTrue(alive.exists(), "a running run.py keeps its copy")

    def test_no_user_boots_without_a_disk(self):
        _, run_test, _ = self.run_main("--no-user")
        self.assertNotIn("-drive", run_test.call_args.args[0])

    def test_test_option_with_a_debug_option_is_an_error(self):
        code, run_test, run_qemu = self.run_main("--test", "--gdb")
        self.assertEqual(code, 2)
        self.assertFalse(run_test.called or run_qemu.called)


if __name__ == "__main__":
    unittest.main()
