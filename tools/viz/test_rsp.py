#!/usr/bin/env python3
"""Unit tests for rsp.py against a fake gdb stub on a socket pair. No QEMU needed."""

import socket
import sys
import threading
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rsp  # noqa: E402

# A `g` reply as QEMU sends it at the reset vector: eip 0xfff0, eflags 2, cs 0xf000, then x87 etc.
RESET_REGISTERS = ("00000000" * 8 + "f0ff0000" + "02000000" + "00f00000" + "00000000" * 5
                   + "00" * 80)


class FakeStub(threading.Thread):
    """Answers packets with `replies[packet]` (a string or a list of packets to send).

    nack_first: answer the first packet with '-' (the client must resend).
    stop_before_ack_first: answer the first packet with a stop reply and drop it.
    bad_checksum_first: send the first reply with a wrong checksum (the client must ask again).
    """

    def __init__(self, sock, replies, nack_first=False, bad_checksum_first=False,
                 stop_before_ack_first=False):
        super().__init__(daemon=True)
        self.sock, self.replies = sock, replies
        self.stop_before_ack_first = stop_before_ack_first
        self.nack_first, self.bad_checksum_first = nack_first, bad_checksum_first
        self.received: list[str] = []
        self.interrupts = 0
        self.acks = bytearray()
        self.stop_on_interrupt = threading.Event()

    def read(self, count=1) -> bytes:
        data = b""
        while len(data) < count:
            chunk = self.sock.recv(count - len(data))
            if not chunk:
                raise EOFError
            data += chunk
        return data

    def send(self, data: str, corrupt=False) -> None:
        body = data.encode("latin-1")
        sum_ = rsp.checksum(body) if not corrupt else b"00" if rsp.checksum(body) != b"00" else b"01"
        self.sock.sendall(b"$" + body + b"#" + sum_)
        # Wait for the client's ack; resend once on '-'.
        while True:
            byte = self.read()
            if byte == b"\x03":
                self.interrupts += 1
                continue
            self.acks += byte
            if byte == b"-":
                self.sock.sendall(b"$" + body + b"#" + rsp.checksum(body))
                continue
            return

    def run(self) -> None:
        try:
            while True:
                byte = self.read()
                if byte == b"\x03":
                    self.interrupts += 1
                    self.send("T02thread:01;")
                    continue
                if byte != b"$":
                    continue
                body = b""
                while (b := self.read()) != b"#":
                    body += b
                self.read(2)
                if self.stop_before_ack_first:
                    # As QEMU when a packet arrives while the VM runs: pause, send the stop reply,
                    # drop the packet.
                    self.stop_before_ack_first = False
                    self.send("T02thread:01;")
                    continue
                if self.nack_first:
                    self.nack_first = False
                    self.sock.sendall(b"-")
                    continue
                self.sock.sendall(b"+")
                packet = rsp.unescape(body).decode("latin-1")
                self.received.append(packet)
                reply = self.replies.get(packet, "")
                if reply is None:
                    continue  # e.g. `c`: answer only after an interrupt
                for part in reply if isinstance(reply, list) else [reply]:
                    self.send(part, corrupt=self.bad_checksum_first)
                    self.bad_checksum_first = False
        except (EOFError, OSError):
            pass
        finally:
            self.sock.close()


def connect(replies, **options):
    ours, theirs = socket.socketpair()
    stub = FakeStub(theirs, replies, **options)
    stub.start()
    return rsp.RspClient(ours, timeout=2), stub


class Encoding(unittest.TestCase):
    def test_checksum(self):
        self.assertEqual(rsp.checksum(b"g"), b"67")
        self.assertEqual(rsp.frame(b"?"), b"$?#3f")

    def test_escape_round_trip(self):
        data = b"a#b$c}d*e"
        escaped = rsp.escape(data)
        self.assertNotIn(b"#", escaped)
        self.assertNotIn(b"$", escaped)
        self.assertEqual(rsp.unescape(escaped), data)

    def test_run_length(self):
        # '0* ' = '0' and ' ' - 29 = 3 more copies.
        self.assertEqual(rsp.unescape(b"0* "), b"0000")


class Parsing(unittest.TestCase):
    def test_stop_replies(self):
        stop = rsp.parse_stop("T05thread:01;")
        self.assertEqual((stop.kind, stop.signal, stop.info, stop.name), ("T", 5, {"thread": "01"}, "SIGTRAP"))
        self.assertEqual(rsp.parse_stop("S03").name, "SIGQUIT")
        self.assertEqual(rsp.parse_stop("W00").name, "exited (0)")
        with self.assertRaises(rsp.RspError):
            rsp.parse_stop("OK")

    def test_registers(self):
        registers = rsp.parse_registers(RESET_REGISTERS)
        self.assertEqual((registers["eip"], registers["eflags"], registers["cs"]), (0xFFF0, 2, 0xF000))
        self.assertEqual(list(registers), list(rsp.REGISTERS))

    def test_short_or_unavailable_registers(self):
        with self.assertRaises(rsp.RspError):
            rsp.parse_registers("00" * 10)
        with self.assertRaises(rsp.RspError):
            rsp.parse_registers("xxxxxxxx" + RESET_REGISTERS[8:])


class Client(unittest.TestCase):
    def test_stop_reason_and_registers(self):
        client, stub = connect({"?": "T05thread:01;", "g": RESET_REGISTERS})
        with client:
            self.assertEqual(client.stop_reason().name, "SIGTRAP")
            self.assertEqual(client.registers()["eip"], 0xFFF0)
        self.assertEqual(stub.received, ["?", "g"])

    def test_resends_after_nack(self):
        client, stub = connect({"?": "S05"}, nack_first=True)
        with client:
            self.assertEqual(client.stop_reason().signal, 5)
        self.assertEqual(stub.received, ["?"])

    def test_asks_again_after_bad_checksum(self):
        client, stub = connect({"?": "S05"}, bad_checksum_first=True)
        with client:
            self.assertEqual(client.stop_reason().signal, 5)
        stub.join(timeout=2)  # the stub reads the last ack after the client has closed
        self.assertEqual(bytes(stub.acks), b"-+")

    def test_error_reply(self):
        client, _ = connect({"m0,4": "E14"})
        with client, self.assertRaisesRegex(rsp.RspError, "E14"):
            client.read_memory(0, 4)

    def test_memory_is_read_in_chunks(self):
        size = rsp.MEMORY_CHUNK
        client, stub = connect({f"m1000,{size:x}": "ab" * size, f"m{0x1000 + size:x},10": "cd" * 16})
        with client:
            data = client.read_memory(0x1000, size + 16)
        self.assertEqual(data, b"\xab" * size + b"\xcd" * 16)
        self.assertEqual(len(stub.received), 2)

    def test_breakpoints(self):
        client, stub = connect({"Z0,101630,1": "OK", "z0,101630,1": "OK", "Z0,5,1": ""})
        with client:
            client.insert_breakpoint(0x101630)
            client.remove_breakpoint(0x101630)
            with self.assertRaisesRegex(rsp.RspError, "not supported"):
                client.insert_breakpoint(5)
        self.assertEqual(stub.received[:2], ["Z0,101630,1", "z0,101630,1"])

    def test_step(self):
        client, _ = connect({"s": "T05thread:01;"})
        with client:
            self.assertEqual(client.step().signal, 5)

    def test_continue_then_interrupt(self):
        client, stub = connect({"c": None})
        with client:
            client.cont()
            with self.assertRaises(rsp.RspError):
                client.registers()  # refused while running
            with self.assertRaises(rsp.RspTimeout):
                client.wait_stop(timeout=0.1)  # still running
            client.interrupt()
            self.assertEqual(client.wait_stop(timeout=2).name, "SIGINT")
        self.assertEqual(stub.interrupts, 1)

    def test_continue_until_breakpoint(self):
        client, _ = connect({"c": "T05thread:01;"})
        with client:
            client.cont()
            self.assertEqual(client.wait_stop().signal, 5)

    def test_monitor(self):
        command = "info registers".encode().hex()
        output = "EAX=00000000 HLT=1\n"
        half = len(output) // 2
        client, _ = connect({f"qRcmd,{command}": ["O" + output[:half].encode().hex(),
                                                  "O" + output[half:].encode().hex(), "OK"]})
        with client:
            self.assertEqual(client.monitor("info registers"), output)

    def test_monitor_refuses_run_state_commands(self):
        client, stub = connect({})
        with client:
            for command in ("cont", "stop", "system_reset", "quit", "q"):
                with self.assertRaisesRegex(rsp.RspError, "run state"):
                    client.monitor(command)
        self.assertEqual(stub.received, [])

    def test_step_that_never_ends_leaves_the_target_running(self):
        client, _ = connect({"s": None, "g": RESET_REGISTERS})  # a step on hlt: no stop reply
        with client:
            with self.assertRaises(rsp.RspTimeout):
                client.step(timeout=0.1)
            with self.assertRaisesRegex(rsp.RspError, "running"):
                client.registers()
            client.interrupt()
            self.assertEqual(client.wait_stop(timeout=2).name, "SIGINT")
            self.assertEqual(client.registers()["eip"], 0xFFF0)

    def test_request_while_another_thread_waits_raises_at_once(self):
        client, _ = connect({"c": None})
        with client:
            client.cont()
            waiter = threading.Thread(target=client.wait_stop, daemon=True)
            waiter.start()
            waiter.join(timeout=0.1)  # now waiting, holding the lock
            with self.assertRaisesRegex(rsp.RspError, "running"):
                client.registers()
            with self.assertRaisesRegex(rsp.RspError, "running"):
                client.monitor("info registers")
            client.interrupt()
            waiter.join(timeout=2)
            self.assertFalse(waiter.is_alive())

    def test_stop_reply_in_place_of_ack_is_logged_and_packet_resent(self):
        client, stub = connect({"g": RESET_REGISTERS}, stop_before_ack_first=True)
        with client, self.assertLogs("rsp", "WARNING") as logs:
            self.assertEqual(client.registers()["eip"], 0xFFF0)
        self.assertIn("T02thread:01;", logs.output[0])
        self.assertEqual(stub.received, ["g"])

    def test_monitor_not_supported(self):
        client, _ = connect({})
        with client, self.assertRaisesRegex(rsp.RspError, "monitor"):
            client.monitor("info registers")

    def test_timeout(self):
        client, _ = connect({"?": None})
        client.timeout = 0.1
        with client, self.assertRaises(rsp.RspTimeout):
            client.stop_reason()

    def test_closed_connection(self):
        ours, theirs = socket.socketpair()
        theirs.close()
        with rsp.RspClient(ours, timeout=1) as client, self.assertRaises(rsp.RspError):
            client.stop_reason()


if __name__ == "__main__":
    unittest.main()
