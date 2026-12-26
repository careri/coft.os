#!/usr/bin/env python3
"""A small client for the gdb Remote Serial Protocol (RSP), as QEMU's gdb stub speaks it.

The live visualiser drives QEMU through this alone: run, pause, step, breakpoints, registers,
memory, and monitor commands (`qRcmd`, e.g. `info registers`, `xp`).

    with RspClient.connect_unix("/dir/gdb.sock") as gdb:
        print(gdb.registers()["eip"])
        gdb.step()
        gdb.cont(); ...; gdb.interrupt()
        print(gdb.monitor("info registers"))

As a script, connects to a stub and prints the stop reason and the registers:

    tools/viz/rsp.py /dir/gdb.sock        (QEMU from: run.py KERNEL --headless --gdb-socket ...)

Exit status: 0 read, 1 protocol error, 2 cannot connect.
"""

import logging
import socket
import sys
import threading
from dataclasses import dataclass, field

log = logging.getLogger("rsp")

TIMEOUT = 10
MEMORY_CHUNK = 1024  # bytes per `m` packet; QEMU's packet buffer holds much more
RETRIES = 3
# The first 16 registers of QEMU's i386 `g` reply, 4 bytes each, little endian. The x87 and SSE
# registers follow; they are not used.
REGISTERS = ("eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi",
             "eip", "eflags", "cs", "ss", "ds", "es", "fs", "gs")
# Monitor commands that run, stop, reset or end the machine behind the client's back.
RUN_STATE_COMMANDS = {"c", "cont", "stop", "system_reset", "system_powerdown", "quit", "q",
                      "loadvm", "gdbserver", "singlestep"}
SIGNALS = {2: "SIGINT", 3: "SIGQUIT", 5: "SIGTRAP", 9: "SIGKILL", 15: "SIGTERM"}


class RspError(Exception):
    """The stub answered with an error, or the protocol broke."""


class RspTimeout(RspError):
    """No answer within the timeout."""


@dataclass
class StopReply:
    """A stop reply: `S05`, `T05thread:01;`, `W00` (exited) or `X0f` (killed by a signal)."""
    kind: str                 # "S"/"T" stopped, "W" exited, "X" terminated
    signal: int               # the signal; for "W" the exit status
    info: dict = field(default_factory=dict)

    @property
    def name(self) -> str:
        if self.kind == "W":
            return f"exited ({self.signal})"
        return SIGNALS.get(self.signal, f"signal {self.signal}")


def checksum(data: bytes) -> bytes:
    return b"%02x" % (sum(data) % 256)


def escape(data: bytes) -> bytes:
    """Binary escape for packet data: '#', '$', '}' and '*' become '}' and the byte XOR 0x20."""
    out = bytearray()
    for byte in data:
        if byte in b"#$}*":
            out += bytes((0x7D, byte ^ 0x20))
        else:
            out.append(byte)
    return bytes(out)


def unescape(data: bytes) -> bytes:
    """Undo the binary escape and the run-length encoding ('X*n': n - 29 more copies of X)."""
    out = bytearray()
    index = 0
    while index < len(data):
        byte = data[index]
        if byte == 0x7D and index + 1 < len(data):
            out.append(data[index + 1] ^ 0x20)
            index += 2
        elif byte == 0x2A and out and index + 1 < len(data):
            out += bytes((out[-1],)) * (data[index + 1] - 29)
            index += 2
        else:
            out.append(byte)
            index += 1
    return bytes(out)


def frame(data: bytes) -> bytes:
    body = escape(data)
    return b"$" + body + b"#" + checksum(body)


def parse_stop(reply: str) -> StopReply:
    if not reply or reply[0] not in "STWX" or len(reply) < 3:
        raise RspError(f"not a stop reply: {reply!r}")
    try:
        signal = int(reply[1:3], 16)
    except ValueError:
        raise RspError(f"not a stop reply: {reply!r}") from None
    info = {}
    if reply[0] == "T":
        for pair in reply[3:].split(";"):
            if ":" in pair:
                key, value = pair.split(":", 1)
                info[key] = value
    return StopReply(reply[0], signal, info)


def parse_registers(reply: str) -> dict[str, int]:
    """The named 32-bit registers from a `g` reply (hex, little endian per register)."""
    if len(reply) < 8 * len(REGISTERS):
        raise RspError(f"short register reply ({len(reply)} hex digits)")
    values = {}
    for index, name in enumerate(REGISTERS):
        text = reply[index * 8:index * 8 + 8]
        if "x" in text:
            raise RspError(f"register {name} is not available")
        values[name] = int.from_bytes(bytes.fromhex(text), "little")
    return values


class RspClient:
    """One connection to a gdb stub. Thread-safe: one request at a time; `interrupt` may be
    called from another thread while `cont` waits for the stop."""

    def __init__(self, sock: socket.socket, timeout: float = TIMEOUT):
        self.sock = sock
        self.timeout = timeout
        self.buffer = bytearray()
        self.lock = threading.Lock()        # one request/reply exchange at a time
        self.write_lock = threading.Lock()  # whole writes, so the 0x03 byte never splits a packet
        self.running = False                # after `c` (or a step that timed out), until the stop reply

    @classmethod
    def connect_unix(cls, path: str, timeout: float = TIMEOUT) -> "RspClient":
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(timeout)
        try:
            sock.connect(path)
        except OSError:
            sock.close()
            raise
        return cls(sock, timeout)

    def close(self) -> None:
        self.sock.close()

    def __enter__(self) -> "RspClient":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    # ---------------------------------------------------------------------------------- transport

    def _write(self, data: bytes) -> None:
        with self.write_lock:
            try:
                self.sock.sendall(data)
            except OSError as error:
                raise RspError(f"cannot write to the gdb stub: {error}") from None

    def _read_byte(self, timeout: float | None) -> int:
        if not self.buffer:
            self.sock.settimeout(timeout)
            try:
                chunk = self.sock.recv(4096)
            except socket.timeout:
                raise RspTimeout("no answer from the gdb stub") from None
            except OSError as error:
                raise RspError(f"cannot read from the gdb stub: {error}") from None
            if not chunk:
                raise RspError("the gdb stub closed the connection")
            self.buffer += chunk
        byte = self.buffer[0]
        del self.buffer[0]
        return byte

    def _send_packet(self, data: bytes) -> None:
        packet = frame(data)
        for _ in range(RETRIES):
            self._write(packet)
            while True:
                byte = self._read_byte(self.timeout)
                if byte == ord("+"):
                    return
                if byte == ord("-"):
                    break  # resend
                if byte == ord("$"):
                    # A packet instead of the ack: a stop reply from a target that was running.
                    # QEMU took our first byte as a pause and dropped the packet: log the stop
                    # reply, drop it and resend.
                    reply = self._packet_body()
                    if reply is not None:
                        log.warning("stop reply %r in place of an ack; resending", reply)
                    break
                # Anything else before the ack is noise; skip it.
        raise RspError(f"stub refused packet {data[:20]!r} {RETRIES} times")

    def _receive_packet(self, timeout: float | None) -> str:
        """The next packet's data, after checking its checksum and acknowledging it."""
        while True:
            while self._read_byte(timeout) != ord("$"):
                pass  # stray acks or noise between packets
            reply = self._packet_body()
            if reply is not None:
                return reply

    def _packet_body(self) -> str | None:
        """The rest of a packet after its '$'. Acknowledged; None (and '-') on a bad checksum."""
        body = bytearray()
        while (byte := self._read_byte(self.timeout)) != ord("#"):
            body.append(byte)
        sent = bytes((self._read_byte(self.timeout), self._read_byte(self.timeout)))
        if sent.lower() == checksum(bytes(body)):
            self._write(b"+")
            return unescape(bytes(body)).decode("latin-1")
        self._write(b"-")  # bad checksum: ask again
        return None

    def request(self, data: str, timeout: float | None = None) -> str:
        """Send one packet and return the reply. An `Exx` reply raises RspError."""
        self._refuse_if_running()  # before the lock, which wait_stop holds while the target runs
        with self.lock:
            self._refuse_if_running()
            self._send_packet(data.encode("latin-1"))
            try:
                reply = self._receive_packet(self.timeout if timeout is None else timeout)
            except RspTimeout:
                if data in ("s", "c"):
                    # The target runs on (e.g. a step on hlt with interrupts off): pause it with
                    # interrupt() and wait_stop(), as after cont().
                    self.running = True
                raise
        if len(reply) == 3 and reply[0] == "E" and all(c in "0123456789abcdefABCDEF" for c in reply[1:]):
            raise RspError(f"{data.split(',')[0][:20]}: error {reply}")
        return reply

    # ---------------------------------------------------------------------------------- commands

    def _refuse_if_running(self) -> None:
        if self.running:
            raise RspError("the target is running; pause it first")

    def stop_reason(self) -> StopReply:
        return parse_stop(self.request("?"))

    def registers(self) -> dict[str, int]:
        return parse_registers(self.request("g"))

    def read_memory(self, address: int, length: int) -> bytes:
        data = bytearray()
        while len(data) < length:
            size = min(MEMORY_CHUNK, length - len(data))
            reply = self.request(f"m{address + len(data):x},{size:x}")
            try:
                chunk = bytes.fromhex(reply)
            except ValueError:
                raise RspError(f"bad memory reply: {reply[:20]!r}") from None
            if not chunk:
                raise RspError(f"no memory at {address + len(data):#x}")
            data += chunk
        return bytes(data)

    def step(self, timeout: float | None = None) -> StopReply:
        """One instruction."""
        return parse_stop(self.request("s", timeout))

    def cont(self) -> None:
        """Continue without waiting. Then `wait_stop`, or `interrupt` and `wait_stop`."""
        with self.lock:
            if self.running:
                raise RspError("the target is already running")
            self._send_packet(b"c")
            self.running = True

    def wait_stop(self, timeout: float | None = None) -> StopReply:
        """Wait for the stop reply after `cont`. timeout None waits for ever; RspTimeout keeps it
        running, so the caller can wait again."""
        with self.lock:
            if not self.running:
                raise RspError("the target is not running")
            reply = self._receive_packet(timeout)
            self.running = False
        return parse_stop(reply)

    def interrupt(self) -> None:
        """Pause a running target (the out-of-band byte 0x03). The stop reply comes to `wait_stop`."""
        self._write(b"\x03")

    def insert_breakpoint(self, address: int) -> None:
        self._expect_ok(f"Z0,{address:x},1")

    def remove_breakpoint(self, address: int) -> None:
        self._expect_ok(f"z0,{address:x},1")

    def monitor(self, command: str) -> str:
        """A QEMU monitor command through `qRcmd`; returns its output text."""
        word = command.split()[0] if command.split() else ""
        if word in RUN_STATE_COMMANDS:
            raise RspError(f"monitor {word!r} changes the run state; use cont(), interrupt() or "
                           "restart QEMU")
        output = []
        self._refuse_if_running()
        with self.lock:
            self._refuse_if_running()
            self._send_packet(b"qRcmd," + command.encode().hex().encode())
            while True:
                reply = self._receive_packet(self.timeout)
                if reply.startswith("O") and reply != "OK":
                    try:
                        output.append(bytes.fromhex(reply[1:]).decode(errors="replace"))
                    except ValueError:
                        raise RspError(f"bad monitor output packet: {reply[:20]!r}") from None
                elif reply == "OK":
                    return "".join(output)
                elif reply == "":
                    raise RspError("the stub does not support monitor commands")
                else:
                    raise RspError(f"monitor {command!r}: reply {reply[:20]!r}")

    def _expect_ok(self, data: str) -> None:
        reply = self.request(data)
        if reply != "OK":
            raise RspError(f"{data}: unexpected reply {reply!r}" if reply else f"{data}: not supported")


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    try:
        gdb = RspClient.connect_unix(sys.argv[1])
    except OSError as error:
        print(f"rsp.py: cannot connect to {sys.argv[1]}: {error}", file=sys.stderr)
        return 2
    try:
        with gdb:
            print(f"stop: {gdb.stop_reason().name}")
            for name, value in gdb.registers().items():
                print(f"{name:7} {value:#010x}")
    except RspError as error:
        print(f"rsp.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
