#!/usr/bin/env python3
"""Unit tests for server.py: monitor parsing, the Live state machine with a fake QEMU and gdb
stub, and the HTTP checks (Host, Content-Type, Origin, SSE). No QEMU needed."""

import http.client
import json
import sys
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rsp  # noqa: E402
import server  # noqa: E402

INFO_REGISTERS = """CPU#0
EAX=00000000 EBX=00000000 ECX=00000000 EDX=00000480
EIP=0000fff0 EFL=00000002 [-------] CPL=0 II=0 A20=1 SMM=0 HLT=0
ES =0000 00000000 0000ffff 00009300
CS =f000 ffff0000 0000ffff 00009b00
SS =0000 00000000 0000ffff 00009300
DS =0000 00000000 0000ffff 00009300
FS =0000 00000000 0000ffff 00009300
GS =0000 00000000 0000ffff 00009300
CR0=60000010 CR2=00000000 CR3=00000000 CR4=00000000
"""
XP = "00000000000b8000: 0x0748 0x0765 0x0000 0x0000\r\n00000000000b8008: 0x0f41\r\n"


class Parsing(unittest.TestCase):
    def test_info_registers(self):
        info = server.parse_info_registers(INFO_REGISTERS)
        self.assertEqual(info["segments"]["cs"], {"selector": 0xF000, "base": 0xFFFF0000})
        self.assertFalse(info["halted"])
        self.assertEqual(info["cr0"], 0x60000010)
        self.assertTrue(server.parse_info_registers(INFO_REGISTERS.replace("HLT=0", "HLT=1"))["halted"])

    def test_info_registers_unexpected(self):
        with self.assertRaises(rsp.RspError):
            server.parse_info_registers("nothing")

    def test_xp(self):
        self.assertEqual(server.parse_xp(XP, 2),
                         {0xB8000: 0x0748, 0xB8002: 0x0765, 0xB8004: 0, 0xB8006: 0, 0xB8008: 0x0F41})


class FakeGdb:
    def __init__(self, step_hangs=False):
        self.step_hangs = step_hangs
        self.stopped = threading.Event()
        self.closed = False
        self.eip = 0xFFF0

    def stop_reason(self):
        return rsp.StopReply("T", 5)

    def registers(self):
        return {name: 0 for name in rsp.REGISTERS} | {"eip": self.eip}

    def monitor(self, command):
        if command == "info registers":
            return INFO_REGISTERS
        return XP

    def step(self, timeout=None):
        if self.step_hangs:
            raise rsp.RspTimeout("no answer")
        self.eip += 1
        return rsp.StopReply("T", 5)

    def cont(self):
        self.stopped.clear()

    def wait_stop(self, timeout=None):
        if self.closed:
            raise rsp.RspError("closed")
        if not self.stopped.wait(timeout):
            raise rsp.RspTimeout("still running")
        return rsp.StopReply("T", 2)

    def interrupt(self):
        self.stopped.set()

    def close(self):
        self.closed = True


class FakeSession:
    socket_path = Path("/nowhere/gdb.sock")

    def __init__(self):
        self.open = False

    def __enter__(self):
        self.open = True
        return self

    def __exit__(self, *exc):
        self.open = False

    def serial_output(self):
        return "Hello\n"


def fake_live(**gdb_options):
    sessions, gdbs = [], []

    def session():
        sessions.append(FakeSession())
        return sessions[-1]

    def connect(path):
        gdbs.append(FakeGdb(**gdb_options))
        return gdbs[-1]

    return server.Live(Path("/kernel"), session_factory=session, connect=connect), sessions, gdbs


def wait_for(live, status, timeout=3):
    deadline = time.monotonic() + timeout
    while live.state["status"] != status:
        if time.monotonic() > deadline:
            raise AssertionError(f"state stayed {live.state['status']}, wanted {status}")
        time.sleep(0.01)


class LiveStates(unittest.TestCase):
    def test_start_reads_the_state_at_the_reset_vector(self):
        live, sessions, _ = fake_live()
        state = live.control("start")
        self.assertEqual(state["status"], "paused")
        self.assertEqual(state["pc"], 0xFFFFFFF0)  # CS base 0xFFFF0000 + EIP 0xFFF0
        self.assertEqual(state["vga"][:2], [0x0748, 0x0765])
        self.assertEqual(len(state["vga"]), server.VGA_CELLS)
        self.assertEqual(state["com1"], "Hello\n")
        self.assertEqual(len(state["stack"]), server.STACK_WORDS)
        self.assertTrue(sessions[0].open)

    def test_actions_that_do_not_fit_are_refused(self):
        live, _, _ = fake_live()
        for action in ("run", "pause", "step", "reset"):
            with self.assertRaises(server.ControlError):
                live.control(action)
        live.control("start")
        with self.assertRaises(server.ControlError):
            live.control("start")
        with self.assertRaises(server.ControlError):
            live.control("pause")
        with self.assertRaises(server.ControlError):
            live.control("nonsense")

    def test_step(self):
        live, _, _ = fake_live()
        live.control("start")
        self.assertEqual(live.control("step")["pc"], 0xFFFFFFF1)

    def test_run_then_pause(self):
        live, _, _ = fake_live()
        live.control("start")
        self.assertEqual(live.control("run")["status"], "running")
        live.control("pause")
        wait_for(live, "paused")
        self.assertEqual(live.state["stop"], "SIGINT")

    def test_step_that_does_not_end_counts_as_running(self):
        live, _, _ = fake_live(step_hangs=True)
        live.control("start")
        state = live.control("step")
        self.assertEqual(state["status"], "running")
        self.assertIn("hlt", state["note"])
        live.control("pause")
        wait_for(live, "paused")

    def test_stop_and_reset_end_the_session(self):
        live, sessions, gdbs = fake_live()
        live.control("start")
        live.control("run")
        live.control("reset")
        self.assertFalse(sessions[0].open)
        self.assertTrue(gdbs[0].closed)
        self.assertTrue(sessions[1].open)
        self.assertEqual(live.state["status"], "paused")
        live.control("stop")
        self.assertFalse(sessions[1].open)
        time.sleep(server.POLL + 0.2)  # the old waiter quits without publishing
        self.assertEqual(live.state["status"], "stopped")

    def test_lost_connection(self):
        live, sessions, gdbs = fake_live()
        live.control("start")
        gdbs[0].registers = lambda: (_ for _ in ()).throw(rsp.RspError("closed"))
        with self.assertRaises(rsp.RspError):
            live.control("step")
        self.assertEqual(live.state["status"], "exited")
        self.assertFalse(sessions[0].open)
        live.control("start")  # works again

    def test_listeners_get_each_state(self):
        live, _, _ = fake_live()
        q = live.subscribe()
        live.control("start")
        live.control("stop")
        self.assertEqual([q.get_nowait()["status"], q.get_nowait()["status"]], ["paused", "stopped"])
        live.unsubscribe(q)


class FakePages:
    def get(self):
        return b"<!DOCTYPE html><p>page"


class Http(unittest.TestCase):
    def setUp(self):
        self.live, _, _ = fake_live()
        self.closing = threading.Event()
        self.httpd = server.ThreadingHTTPServer(
            ("127.0.0.1", 0), server.make_handler(self.live, FakePages(), self.closing))
        self.httpd.daemon_threads = True
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def tearDown(self):
        self.closing.set()
        self.httpd.shutdown()
        self.httpd.server_close()
        self.live.shutdown()

    def request(self, method, path, body=None, headers=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        connection.request(method, path, body, headers or {})
        response = connection.getresponse()
        data = response.read()
        connection.close()
        return response.status, data

    def control(self, action, **headers):
        headers = {"Content-Type": "application/json", **headers}
        return self.request("POST", "/api/control", json.dumps({"action": action}), headers)

    def test_page_and_state(self):
        status, body = self.request("GET", "/")
        self.assertEqual((status, body), (200, b"<!DOCTYPE html><p>page"))
        status, body = self.request("GET", "/api/state")
        self.assertEqual(json.loads(body), {"status": "stopped"})
        self.assertEqual(self.request("GET", "/nothing")[0], 404)

    def test_localhost_host_is_allowed(self):
        self.assertEqual(self.request("GET", "/", headers={"Host": f"localhost:{self.port}"})[0], 200)

    def test_other_host_is_refused(self):
        self.assertEqual(self.request("GET", "/", headers={"Host": f"evil.example:{self.port}"})[0], 403)
        self.assertEqual(self.control("start", Host="evil.example")[0], 403)
        self.assertEqual(self.live.state["status"], "stopped")

    def test_post_must_be_json(self):
        status, _ = self.request("POST", "/api/control", "action=start",
                                 {"Content-Type": "application/x-www-form-urlencoded"})
        self.assertEqual(status, 415)
        self.assertEqual(self.request("POST", "/api/control", "{", {"Content-Type": "application/json"})[0], 400)
        self.assertEqual(self.live.state["status"], "stopped")

    def test_other_origin_is_refused(self):
        self.assertEqual(self.control("start", Origin="http://evil.example")[0], 403)
        self.assertEqual(self.control("start", Origin=f"http://127.0.0.1:{self.port}")[0], 200)

    def test_control(self):
        status, body = self.control("start")
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["state"]["status"], "paused")
        status, body = self.control("start")
        self.assertEqual(status, 409)
        self.assertIn("paused", json.loads(body)["error"])

    def test_events_start_with_the_current_state(self):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        connection.request("GET", "/api/events")
        response = connection.getresponse()
        self.assertEqual(response.getheader("Content-Type"), "text/event-stream")
        self.assertEqual(json.loads(response.readline().decode()[len("data: "):]), {"status": "stopped"})
        response.readline()
        self.control("start")
        self.assertEqual(json.loads(response.readline().decode()[len("data: "):])["status"], "paused")
        connection.close()


if __name__ == "__main__":
    unittest.main()
