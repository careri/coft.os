"""Shared helper for tests that boot the kernel in QEMU and inspect it with gdb.

    with QemuSession(kernel) as session:
        result = session.run_gdb(["break kernel::kmain", "continue", "print magic"])
        result.require_breakpoint()          # raises SessionError with the stop reason
        serial = session.serial_output()

The session:
  * refuses to start if a tool is missing (exit status 2) or the gdb port is taken
  * starts QEMU paused via run.py (--headless --gdb), COM1 written to a temporary file, so a lot of
    serial output can never block QEMU on a full pipe
  * always stops QEMU: on normal exit, on an exception, and on SIGTERM
  * with monitor_socket=True, also has the QEMU monitor (HMP) on a Unix socket: `monitor("sendkey a")`
  * with serial_socket=True, COM1 is also on a Unix socket, to type into: `serial_write("time\r")`
"""

import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_KERNEL = ROOT / "target/i486-os/debug/kernel"
GDB_PORT = 1234
GDB_TIMEOUT = 30
START_TIMEOUT = 10
MONITOR_TIMEOUT = 10
MONITOR_PROMPT = b"(qemu) "


class SessionError(Exception):
    """A test failure with a one-line reason (exit status 1)."""


class SetupError(Exception):
    """Something needed for the test is missing (exit status 2)."""


@dataclass
class GdbResult:
    output: str

    def stop_reason(self) -> str:
        """Why the inferior stopped after `continue`: a breakpoint, a triple fault, or unknown."""
        if re.search(r"^Breakpoint 1,", self.output, re.M):
            return "breakpoint"
        signal_match = re.search(r"Program (?:received|terminated with) signal (\w+)", self.output)
        if signal_match:
            # The location line follows the signal line.
            where = re.compile(r"^(0x[0-9a-f]+) in (.*)$", re.M).search(self.output, signal_match.end())
            location = f" at {where.group(1)} ({where.group(2).strip()})" if where else ""
            if signal_match.group(1) == "SIGQUIT":
                # QEMU with -no-shutdown reports a triple fault / shutdown to gdb as SIGQUIT.
                return f"triple fault{location}"
            return f"signal {signal_match.group(1)}{location}"
        return "unknown (no breakpoint hit, no signal)"

    def require_breakpoint(self) -> None:
        reason = self.stop_reason()
        if reason != "breakpoint":
            raise SessionError(f"kernel did not reach the breakpoint: {reason}")


# One line of gdb's `x/N<unit>x ADDR` output: "0xb8000:\t0x0748\t0x0765 ..." or
# "0x100000 <__kernel_start>:\t0x02\t0xb0 ...".
EXAMINE_LINE = re.compile(r"^(0x[0-9a-f]+)(?: <[^>]*>)?:\s+((?:0x[0-9a-f]+\s*)+)$", re.M)


def parse_examine(output: str, unit: int) -> dict[int, int]:
    """Memory values from gdb `x` dumps, by address. `unit` is the size in bytes (b=1, h=2, w=4)."""
    memory = {}
    for match in EXAMINE_LINE.finditer(output):
        address = int(match.group(1), 16)
        for index, word in enumerate(match.group(2).split()):
            memory[address + index * unit] = int(word, 16)
    return memory


def monitor_answer(received: bytes) -> str:
    """The monitor's answer to one command: what follows the echo of the typed line (redrawn per
    key with terminal escapes, ended by the first "\\r\\n") up to the next prompt."""
    text = received.removesuffix(MONITOR_PROMPT).decode(errors="replace")
    _echo, _, answer = text.partition("\r\n")
    return answer.replace("\r\n", "\n")


def port_open(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.2):
            return True
    except OSError:
        return False


def require_tools(*tools: str) -> None:
    for tool in tools:
        if not shutil.which(tool):
            raise SetupError(f"{tool} not found")


def kernel_path(argv: list[str]) -> Path:
    kernel = Path(argv[1]) if len(argv) > 1 else DEFAULT_KERNEL
    if not kernel.is_file():
        raise SetupError(f"no such file: {kernel}")
    return kernel


class QemuSession:
    def __init__(self, kernel: Path, run_args: list[str] = (), gdb_socket: bool = False,
                 handle_sigterm: bool = True, monitor_socket: bool = False, serial_socket: bool = False):
        """`run_args`: extra run.py options, e.g. ["--exec-log", path, "--one-insn"].

        gdb_socket: the gdb stub on a Unix socket (`socket_path`) in the session's mode-700
        temporary directory, not on TCP port 1234; for an RSP client, so no gdb is needed.
        monitor_socket: the QEMU monitor on a Unix socket in the same directory, for `monitor()`.
        serial_socket: COM1 on a Unix socket in the same directory, for `serial_write()`; its output
        still goes to the log file that `serial_output()` reads.
        handle_sigterm: turn SIGTERM into SystemExit while the session is open. Only possible on
        the main thread; a server that starts sessions from request threads handles it itself."""
        self.kernel = kernel
        self.run_args = list(run_args)
        self.gdb_socket = gdb_socket
        self.handle_sigterm = handle_sigterm
        self.socket_path: Path | None = None
        self.monitor_socket = monitor_socket
        self.monitor_path: Path | None = None
        self._monitor: socket.socket | None = None
        self.serial_socket = serial_socket
        self.serial_path: Path | None = None
        self._serial: socket.socket | None = None
        self._serial_reader: threading.Thread | None = None
        self.qemu: subprocess.Popen | None = None
        self._serial_dir: tempfile.TemporaryDirectory | None = None
        self.serial_file: Path | None = None
        self._previous_sigterm = None

    def __enter__(self) -> "QemuSession":
        if self.gdb_socket:
            require_tools("qemu-system-i386")
        else:
            require_tools("gdb", "qemu-system-i386")
            if port_open(GDB_PORT):
                raise SessionError(f"port {GDB_PORT} is already in use (another QEMU running?)")
        if self.handle_sigterm:
            # Turn SIGTERM into SystemExit, so `finally` / `__exit__` runs and QEMU is stopped.
            self._previous_sigterm = signal.signal(signal.SIGTERM, _raise_system_exit)
        try:
            # Made here, not in __init__, so every path that makes it also reaches __exit__.
            # mkdtemp makes it mode 700, so only this user can reach the gdb socket in it.
            self._serial_dir = tempfile.TemporaryDirectory(prefix="os-test-")
            self.serial_file = Path(self._serial_dir.name) / "com1.txt"
            if self.gdb_socket:
                self.socket_path = Path(self._serial_dir.name) / "gdb.sock"
                stub = ["--gdb-socket", str(self.socket_path)]
            else:
                stub = ["--gdb"]
            if self.monitor_socket:
                self.monitor_path = Path(self._serial_dir.name) / "mon.sock"
                stub += ["--monitor-socket", str(self.monitor_path)]
            if self.serial_socket:
                self.serial_path = Path(self._serial_dir.name) / "com1.sock"
                stub += ["--serial-socket", str(self.serial_path)]
            # run.py is QEMU's parent: terminating it stops QEMU, then removes its copy of the disk.
            self.qemu = subprocess.Popen(
                [str(ROOT / "run.py"), str(self.kernel), "--headless", *stub,
                 "--serial-file", str(self.serial_file), *self.run_args],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
            )
            self._wait_for_gdb_stub()
        except BaseException:
            self.__exit__(None, None, None)
            raise
        return self

    def _wait_for_gdb_stub(self) -> None:
        deadline = time.monotonic() + START_TIMEOUT
        while time.monotonic() < deadline:
            if self.qemu.poll() is not None:
                stderr = self.qemu.stderr.read().strip()
                raise SessionError(f"QEMU exited before its gdb stub started:\n{stderr}")
            if self._stub_listening():
                return
            time.sleep(0.1)
        raise SessionError(f"QEMU gdb stub did not start within {START_TIMEOUT} s")

    def _stub_listening(self) -> bool:
        if not self.gdb_socket:
            return port_open(GDB_PORT)
        if not self.socket_path.exists():
            return False
        # A probe connection would take QEMU's single gdb connection slot until it is closed;
        # closing it is fine, QEMU accepts the next one.
        with socket.socket(socket.AF_UNIX) as probe:
            try:
                probe.connect(str(self.socket_path))
                return True
            except OSError:
                return False

    def monitor(self, command: str, timeout: float = MONITOR_TIMEOUT) -> str:
        """Send one HMP command (e.g. "sendkey a", "xp /80hx 0xb8f00") and return its answer."""
        if not self.monitor_socket:
            raise SessionError("this session has no monitor socket")
        if self._monitor is None:
            self._monitor = socket.socket(socket.AF_UNIX)
            self._monitor.settimeout(timeout)
            self._monitor.connect(str(self.monitor_path))
            self._read_to_prompt()  # the banner
        self._monitor.sendall(command.encode() + b"\n")
        return monitor_answer(self._read_to_prompt())

    def _read_to_prompt(self) -> bytes:
        received = b""
        try:
            while not received.endswith(MONITOR_PROMPT):
                chunk = self._monitor.recv(4096)
                if not chunk:
                    raise SessionError("the QEMU monitor closed its socket")
                received += chunk
        except TimeoutError as error:
            raise SessionError(f"no monitor prompt; received {received[-200:]!r}") from error
        return received

    def serial_write(self, text: str) -> None:
        """Type `text` into COM1, as a terminal would (send "\\r" for Enter)."""
        if not self.serial_socket:
            raise SessionError("this session has no serial socket")
        if self._serial is None:
            self._serial = socket.socket(socket.AF_UNIX)
            self._serial.connect(str(self.serial_path))
            self._serial_reader = threading.Thread(target=self._discard_serial_output, daemon=True,
                                                   name="com1-reader")
            self._serial_reader.start()
        self._serial.sendall(text.encode("latin-1"))  # blocking: any length goes out whole

    def _discard_serial_output(self) -> None:
        """COM1's output also comes down the socket; it is read from the log file instead. This
        thread drops it as soon as it arrives, for the whole session. The kernel writes one byte at
        a time, and each small write takes far more than a byte of the socket's buffer, so a reader
        that pauses (even 50 ms) lets the buffer fill after a few hundred bytes. QEMU then gets
        EAGAIN, stalls COM1, and logs a retried byte twice."""
        try:
            while self._serial.recv(65536):
                pass
        except OSError:
            pass  # the socket was shut down by __exit__

    def wait_for_serial(self, predicate, what: str, timeout: float = 10) -> str:
        """Wait until `predicate(serial_output())` holds; return that output. `what` names the
        wait in the failure message."""
        deadline = time.monotonic() + timeout
        while True:
            output = self.serial_output()
            if predicate(output):
                return output
            if time.monotonic() > deadline:
                raise SessionError(f"COM1 shows no {what} within {timeout:g} s:\n{output}")
            time.sleep(0.05)

    def run_gdb(self, commands: list[str], timeout: float = GDB_TIMEOUT, end: str = "kill") -> GdbResult:
        """Run gdb in batch mode against the stub; `end` is appended to end the session: `kill`
        stops QEMU, `detach` lets it run on (for the monitor)."""
        if self.gdb_socket:
            raise SessionError("run_gdb needs the TCP stub; this session has a gdb socket")
        script = ["set confirm off", "set pagination off", f"target remote 127.0.0.1:{GDB_PORT}",
                  *commands, end]
        args = ["gdb", "-batch", "-nx", str(self.kernel)]
        for command in script:
            args += ["-ex", command]
        try:
            completed = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
        except subprocess.TimeoutExpired as error:
            raise SessionError(f"gdb did not finish within {timeout} s") from error
        return GdbResult(completed.stdout + completed.stderr)

    def serial_output(self) -> str:
        """Everything the kernel wrote to COM1 so far, with "\\r\\n" turned into "\\n"."""
        if self.serial_file is None:
            return ""
        try:
            return self.serial_file.read_text(errors="replace").replace("\r\n", "\n")
        except FileNotFoundError:
            return ""

    def __exit__(self, *exc) -> None:
        if self._serial is not None:
            try:
                self._serial.shutdown(socket.SHUT_RDWR)  # wakes the reader's recv
            except OSError:
                pass
            self._serial_reader.join(timeout=5)
            self._serial_reader = None
        for name in ("_monitor", "_serial"):
            if getattr(self, name) is not None:
                getattr(self, name).close()
                setattr(self, name, None)
        if self.qemu is not None and self.qemu.poll() is None:
            self.qemu.terminate()
            try:
                self.qemu.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.qemu.kill()
                self.qemu.wait()
        if self._previous_sigterm is not None:
            signal.signal(signal.SIGTERM, self._previous_sigterm)
            self._previous_sigterm = None
        if self._serial_dir is not None:
            self._serial_dir.cleanup()
            self._serial_dir = None


def _raise_system_exit(signum, frame):
    raise SystemExit(128 + signum)


def main_wrapper(test) -> int:
    """Run `test()` and map errors to exit statuses: SessionError → 1, SetupError → 2."""
    name = Path(sys.argv[0]).name
    try:
        return test()
    except SetupError as error:
        print(f"{name}: {error}", file=sys.stderr)
        return 2
    except SessionError as error:
        print(f"FAIL  {error}")
        return 1
