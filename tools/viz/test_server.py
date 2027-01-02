#!/usr/bin/env python3
"""Unit tests for server.py: monitor parsing, the Live state machine with a fake QEMU and gdb
stub (temporary breakpoints for Step over, Step out and Run to; Animate; halt detection), the process view (TASK_VIEW), the page cache, and the HTTP checks (token, Host, Content-Type, Origin, SSE). No QEMU needed."""

import hashlib
import http.client
import json
import re
import struct
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rsp  # noqa: E402
import server  # noqa: E402
import test_tasks  # noqa: E402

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
CS_BASE = 0xFFFF0000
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
    def __init__(self, step_hangs=False, repeats=0, halt_at=None, step_signal=5, eflags=0x2,
                 wait_signal=2, view=None):
        self.view = view  # (physical address, bytes): what `xp /Nwx` reads there (TASK_VIEW)
        self.step_hangs = step_hangs
        self.halt_at = halt_at  # from this EIP on, `info registers` says HLT=1
        self.step_signal = step_signal
        self.eflags = eflags            # 0x202: interrupts on
        self.wait_signal = wait_signal  # the signal in the stop reply after `cont`
        self.repeats = repeats  # steps that stay on the PC, as on a `rep` row
        self.stopped = threading.Event()
        self.closed = False
        self.eip = 0xFFF0
        self.breakpoints = set()
        self.calls = []
        self.esp = 0
        self.esp_after_cont = []  # ESP at each following stop after `cont` (a frame that returned)
        self.memory = {}  # address -> 4-byte value, for read_memory

    def stop_reason(self):
        return rsp.StopReply("T", 5)

    def registers(self):
        return {name: 0 for name in rsp.REGISTERS} | {"eip": self.eip, "esp": self.esp,
                                                      "eflags": self.eflags}

    def monitor(self, command):
        if command == "info registers":
            if self.halt_at is not None and self.eip >= self.halt_at:
                return INFO_REGISTERS.replace("HLT=0", "HLT=1")
            return INFO_REGISTERS
        words = re.fullmatch(r"xp /(\d+)wx (0x[0-9a-f]+)", command)
        if words and self.view:
            count, address = int(words.group(1)), int(words.group(2), 16)
            base, data = self.view
            values = [struct.unpack_from("<I", data, address - base + 4 * i)[0] for i in range(count)]
            return "".join(f"{address + 16 * line:016x}: " + " ".join(f"0x{v:08x}" for v in values[4 * line:4 * line + 4]) + "\r\n"
                           for line in range((count + 3) // 4))
        return XP

    def step(self, timeout=None):
        if self.step_hangs:
            raise rsp.RspTimeout("no answer")
        self.calls.append("s")
        if self.repeats:
            self.repeats -= 1
            return rsp.StopReply("T", 5)
        self.eip += 1
        return rsp.StopReply("T", self.step_signal)

    def cont(self):
        self.calls.append("cont")
        self.stopped.clear()
        if self.eip + CS_BASE in self.breakpoints:
            # As QEMU: a breakpoint at the PC stops at once, before any instruction runs.
            self.stopped.set()
            return
        if self.esp_after_cont:
            self.esp = self.esp_after_cont.pop(0)
        if self.breakpoints:  # the target reaches the nearest breakpoint at once
            self.eip = min(self.breakpoints) - CS_BASE
            self.stopped.set()

    def wait_stop(self, timeout=None):
        if self.closed:
            raise rsp.RspError("closed")
        if not self.stopped.wait(timeout):
            raise rsp.RspTimeout("still running")
        return rsp.StopReply("T", self.wait_signal)

    def interrupt(self):
        self.calls.append("interrupt")
        self.stopped.set()

    def read_memory(self, address, length):
        self.calls.append(("m", address))
        return self.memory.get(address, 0).to_bytes(4, "little")[:length]

    def insert_breakpoint(self, address):
        self.calls.append(("Z0", address))
        self.breakpoints.add(address)

    def remove_breakpoint(self, address):
        self.calls.append(("z0", address))
        self.breakpoints.discard(address)

    def close(self):
        self.closed = True


class FakeSession:
    socket_path = Path("/nowhere/gdb.sock")

    def __init__(self):
        self.open = False
        self.typed = []

    def __enter__(self):
        self.open = True
        return self

    def serial_write(self, text):
        self.typed.append(text)

    def __exit__(self, *exc):
        self.open = False

    def serial_output(self):
        return "Hello\n"


# Linear addresses as the fake gdb gives them: CS base + EIP, EIP starting at 0xFFF0.
FACTS = {"functions": [{"name": "f", "address": 0xFFFFFFF0, "instructions": [
    {"address": 0xFFFFFFF0, "text": "call   ffffff00 <g>", "kind": "call", "length": 5},
    {"address": 0xFFFFFFF5, "text": "nop", "kind": "other", "length": 1},
]}, {"name": "g", "address": 0xFFFFFF00, "instructions": [
    {"address": 0xFFFFFF00, "text": "push   esi", "kind": "other", "length": 1},
    {"address": 0xFFFFFF01, "text": "nop", "kind": "other", "length": 1},
    {"address": 0xFFFFFF02, "text": "mov    esp,0x1000", "kind": "other", "length": 1},
    {"address": 0xFFFFFF03, "text": "ret", "kind": "ret", "length": 1},
]}, {"name": "h", "address": 0xFFFFFE00, "instructions": [
    {"address": 0xFFFFFE00, "text": "hlt", "kind": "other", "length": 1},
]}], "kernel_ranges": [{"start": 0xFFFFFFF0, "end": 0xFFFFFFF8}]}


def fake_live(facts=FACTS, **gdb_options):
    sessions, gdbs = [], []

    def session():
        sessions.append(FakeSession())
        return sessions[-1]

    def connect(path):
        gdbs.append(FakeGdb(**gdb_options))
        return gdbs[-1]

    live = server.Live(Path("/kernel"), session_factory=session, connect=connect, facts=lambda: facts)
    return live, sessions, gdbs


def wait_for(live, status, timeout=3):
    deadline = time.monotonic() + timeout
    while live.state["status"] != status:
        if time.monotonic() > deadline:
            raise AssertionError(f"state stayed {live.state['status']}, wanted {status}")
        time.sleep(0.01)


class Tasks(unittest.TestCase):
    def test_a_kernel_without_the_view(self):
        live, _, _ = fake_live()
        state = live.control("start")
        self.assertIsNone(state["tasks"])
        self.assertEqual(state["tasks_note"], "no TASK_VIEW in this kernel")

    def test_the_view_is_read_at_each_stop(self):
        facts = FACTS | {"symbols": [{"name": "TASK_VIEW", "address": 0xC0100000}]}
        live, _, _ = fake_live(facts=facts, view=(0x100000, test_tasks.SAMPLE))
        state = live.control("start")
        self.assertIsNone(state["tasks_note"])
        self.assertEqual([row["name"] for row in state["tasks"]["rows"]], ["kmain", "sh", "spin"])
        self.assertEqual(state["tasks"]["sequence"], 7)

    def test_a_bad_view_gives_a_note(self):
        facts = FACTS | {"symbols": [{"name": "TASK_VIEW", "address": 0xC0100000}]}
        live, _, _ = fake_live(facts=facts, view=(0x100000, test_tasks.table([], magic=0)))
        state = live.control("start")
        self.assertIsNone(state["tasks"])
        self.assertIn("bad magic", state["tasks_note"])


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

    def test_any_failure_in_start_closes_the_session(self):
        live, sessions, _ = fake_live()
        original_connect = live.connect

        def connect(path):
            gdb = original_connect(path)
            gdb.monitor = lambda command: (_ for _ in ()).throw(ValueError("odd output"))
            return gdb
        live.connect = connect
        with self.assertRaises(ValueError):
            live.control("start")
        self.assertFalse(sessions[0].open)
        self.assertEqual(live.state["status"], "exited")
        live.connect = original_connect
        live.control("start")  # one new QEMU, not a second one next to a forgotten first
        self.assertEqual([s.open for s in sessions], [False, True])

    def test_state_names_the_kernel_qemu_loaded(self):
        with tempfile.TemporaryDirectory() as tmp:
            kernel = Path(tmp) / "kernel"
            kernel.write_bytes(b"kernel v1")
            live, _, _ = fake_live()
            live.kernel = kernel
            state = live.control("start")
            self.assertEqual(state["kernel_sha256"], hashlib.sha256(b"kernel v1").hexdigest())
            kernel.write_bytes(b"kernel v2")  # rebuilt while QEMU runs the old one
            self.assertEqual(live.control("step")["kernel_sha256"], hashlib.sha256(b"kernel v1").hexdigest())


class TemporaryBreakpoints(unittest.TestCase):
    def test_step_over_a_call_runs_to_the_next_instruction(self):
        live, _, gdbs = fake_live()
        live.control("start")
        state = live.control("step_over")
        self.assertEqual(state["status"], "running")
        self.assertIn("0xfffffff5", state["note"])
        wait_for(live, "paused")
        self.assertEqual(live.state["pc"], 0xFFFFFFF5)
        self.assertEqual(gdbs[0].calls, [("Z0", 0xFFFFFFF5), "cont", ("z0", 0xFFFFFFF5)])
        self.assertEqual(live.temporary, set())

    def test_step_over_anything_else_steps(self):
        live, _, gdbs = fake_live()
        live.control("start")
        gdbs[0].eip = 0xFFF5  # the nop
        live.control("step")  # now on 0xFFFFFFF6: not in the map either
        self.assertEqual(live.control("step_over")["pc"], 0xFFFFFFF7)
        self.assertEqual(gdbs[0].calls, ["s", "s"])

    def test_no_instruction_map_means_step(self):
        live, _, gdbs = fake_live()
        live.facts = lambda: (_ for _ in ()).throw(OSError("no objdump"))
        self.assertIn("no instruction map", live.control("start")["warning"])
        self.assertEqual(live.control("step_over")["pc"], 0xFFFFFFF1)
        live.control("run_to", 0xFFFFFFF3)  # no map: any address is taken

    def test_run_to(self):
        live, _, gdbs = fake_live()
        live.control("start")
        live.control("run_to", 0xFFFFFFF8)
        wait_for(live, "paused")
        self.assertEqual(live.state["pc"], 0xFFFFFFF8)
        self.assertEqual(gdbs[0].breakpoints, set())

    def test_run_to_the_pc_goes_on_to_the_next_time(self):
        live, _, gdbs = fake_live()
        live.control("start")
        live.control("run_to", 0xFFFFFFF0)
        self.assertEqual(gdbs[0].calls[:2], ["s", ("Z0", 0xFFFFFFF0)])  # after one step, not before

    def test_run_to_the_pc_on_a_rep_row_steps_until_it_moves(self):
        live, _, gdbs = fake_live(repeats=3)
        live.control("start")
        live.control("run_to", 0xFFFFFFF0)
        self.assertEqual(gdbs[0].calls[:5], ["s", "s", "s", "s", ("Z0", 0xFFFFFFF0)])

    def test_run_to_the_pc_on_a_long_rep_row_runs_past_it_first(self):
        live, _, gdbs = fake_live(repeats=server.STEP_OFF_LIMIT + 10)
        live.control("start")
        state = live.control("run_to", 0xFFFFFFF0)
        self.assertIn("first past the rep row", state["note"])
        wait_for(live, "paused")
        self.assertEqual(gdbs[0].calls[server.STEP_OFF_LIMIT:], [
            ("Z0", 0xFFFFFFF5), "cont", ("z0", 0xFFFFFFF5), ("Z0", 0xFFFFFFF0), "cont", ("z0", 0xFFFFFFF0)])
        self.assertEqual(live.state["pc"], 0xFFFFFFF0)

    def test_after_the_rep_row_the_note_is_plain(self):
        live, _, gdbs = fake_live(repeats=server.STEP_OFF_LIMIT + 10)
        live.control("start")
        gdbs[0].cont = lambda: gdbs[0].stopped.clear() if gdbs[0].breakpoints == {0xFFFFFFF0} \
            else FakeGdb.cont(gdbs[0])  # reaches the row after, never the target
        live.control("run_to", 0xFFFFFFF0)
        deadline = time.monotonic() + 2
        while live.state["note"] != "running to 0xfffffff0" and time.monotonic() < deadline:
            time.sleep(0.01)
        self.assertEqual((live.state["status"], live.state["note"]), ("running", "running to 0xfffffff0"))
        live.control("stop")

    def test_run_to_inside_an_instruction_is_refused(self):
        live, _, gdbs = fake_live()
        live.control("start")
        with self.assertRaises(server.ControlError):
            live.control("run_to", 0xFFFFFFF1)  # inside the call
        self.assertEqual(gdbs[0].calls, [])
        self.assertIsNone(live.state["warning"])

    def test_type_writes_into_com1(self):
        live, sessions, _ = fake_live()
        with self.assertRaises(server.ControlError):
            live.control("type", text="ls\r")  # no QEMU yet
        live.control("start")
        state = live.control("type", text="run sh\r")
        self.assertEqual(sessions[0].typed, ["run sh\r"])
        self.assertIn("once it runs", state["note"])
        for text in (None, "", 5, "x" * (server.MAX_TYPED + 1), "å"):
            with self.assertRaises(server.ControlError):
                live.control("type", text=text)
        self.assertEqual(sessions[0].typed, ["run sh\r"])
        self.assertEqual(live.state["status"], "paused")

    def test_run_to_needs_an_address(self):
        live, _, _ = fake_live()
        live.control("start")
        for address in (None, "0x100000", True, -1, 2 ** 32):
            with self.assertRaises(server.ControlError):
                live.control("run_to", address)
        self.assertEqual(live.state["status"], "paused")

    def test_pause_removes_the_breakpoint(self):
        live, _, gdbs = fake_live()
        live.control("start")
        gdbs[0].cont = lambda: gdbs[0].stopped.clear()  # never gets there
        live.control("run_to", 0x100000)
        self.assertEqual(live.temporary, {0x100000})
        live.control("pause")
        wait_for(live, "paused")
        self.assertEqual(gdbs[0].breakpoints, set())
        self.assertEqual(live.temporary, set())

    def test_stop_forgets_them(self):
        live, _, gdbs = fake_live()
        live.control("start")
        gdbs[0].cont = lambda: gdbs[0].stopped.clear()
        live.control("run_to", 0x100000)
        live.control("stop")
        self.assertEqual(live.temporary, set())


class FactsCacheTests(unittest.TestCase):
    def test_analysed_once_per_kernel_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            kernel = Path(tmp) / "kernel"
            kernel.write_bytes(b"k")
            runs = []
            original = server.elfinfo.analyse
            server.elfinfo.analyse = lambda path: runs.append(1) or {"run": len(runs)}
            try:
                facts = server.FactsCache(kernel)
                self.assertEqual([facts.get(), facts.get()], [{"run": 1}, {"run": 1}])
                kernel.write_bytes(b"kernel v2")
                self.assertEqual(facts.get(), {"run": 2})
            finally:
                server.elfinfo.analyse = original


class StepOut(unittest.TestCase):
    def paused_in_g(self, at=0xFF00, return_address=0xFFFFFFF5):
        """Paused at g + (at - 0xFF00) + 1 (one step from `at`), ESP 0x1000, the slot one push up."""
        live, _, gdbs = fake_live()
        live.control("start")
        gdb = gdbs[0]
        gdb.eip, gdb.esp = at, 0x1000
        gdb.memory[0x1004] = return_address
        live.control("step")
        gdb.calls.clear()
        return live, gdb

    def test_runs_to_the_return_address(self):
        live, gdb = self.paused_in_g()
        self.assertEqual(live.state["pc"], 0xFFFFFF01)  # after `push esi`: the slot is at ESP + 4
        gdb.esp_after_cont = [0x1008]  # ret popped the slot
        state = live.control("step_out")
        self.assertIn("stepping out of g", state["note"])
        wait_for(live, "paused")
        self.assertEqual(gdb.calls, [("m", 0x1004), ("Z0", 0xFFFFFFF5), "cont", ("z0", 0xFFFFFFF5)])
        self.assertEqual(live.state["pc"], 0xFFFFFFF5)

    def test_a_deeper_frame_reaching_the_address_continues(self):
        live, gdb = self.paused_in_g()
        gdb.esp_after_cont = [0x0FF0, 0x1008]  # first a recursive call's return, ESP below the slot
        live.control("step_out")
        wait_for(live, "paused")
        # Off the breakpoint at the PC with a step, then on (a bare `cont` would stop there again).
        self.assertEqual(gdb.calls[1:5], [("Z0", 0xFFFFFFF5), "cont", "s", "cont"])
        self.assertEqual(gdb.calls.count("cont"), 2)
        self.assertEqual((live.state["pc"], live.state["registers"]["esp"]), (0xFFFFFFF5, 0x1008))
        self.assertIsNone(live.step_out_slot)

    def test_return_address_at_the_pc_steps_first(self):
        live, _, gdbs = fake_live()
        live.control("start")  # PC 0xFFFFFFF0 in f
        gdb = gdbs[0]
        gdb.eip, gdb.esp = 0xFFF4, 0x1000
        gdb.memory[0x1000] = 0xFFFFFFF5
        gdb.esp_after_cont = [0x1004]
        live.control("step")  # PC 0xFFFFFFF5: f's nop, after `call g`, where a recursive frame returns
        live.control("step_out")
        wait_for(live, "paused")
        self.assertEqual(gdb.calls[-5:], [("m", 0x1000), "s", ("Z0", 0xFFFFFFF5), "cont", ("z0", 0xFFFFFFF5)])
        self.assertEqual(live.state["pc"], 0xFFFFFFF5)

    def test_value_that_is_not_after_a_call_is_refused(self):
        live, gdb = self.paused_in_g(return_address=0x7C00)
        with self.assertRaisesRegex(server.ControlError, "not right after a call"):
            live.control("step_out")
        self.assertEqual(gdb.breakpoints, set())
        self.assertEqual(live.state["status"], "paused")

    def test_unknown_depth_is_refused(self):
        live, gdb = self.paused_in_g(at=0xFF02)  # past `mov esp, 0x1000`
        with self.assertRaisesRegex(server.ControlError, "sets ESP"):
            live.control("step_out")
        self.assertEqual(gdb.calls, [])

    def test_outside_the_kernel_is_refused(self):
        live, _, _ = fake_live()
        live.control("start")
        live.control("step")  # 0xFFFFFFF1: inside the call's bytes, not an instruction start
        with self.assertRaisesRegex(server.ControlError, "only inside a kernel function"):
            live.control("step_out")


class Animate(unittest.TestCase):
    def animating(self, rate=server.RATE_MAX, **gdb_options):
        live, _, gdbs = fake_live(**gdb_options)
        live.control("start")
        state = live.control("animate", rate=rate)
        self.addCleanup(live.shutdown)
        return live, gdbs[0], state

    def wait_steps(self, gdb, count, timeout=3):
        deadline = time.monotonic() + timeout
        while gdb.calls.count("s") < count:
            if time.monotonic() > deadline:
                raise AssertionError(f"{gdb.calls.count('s')} steps, wanted {count}")
            time.sleep(0.005)

    def test_steps_until_pause(self):
        live, gdb, state = self.animating()
        self.assertEqual((state["status"], state["rate"]), ("animating", server.RATE_MAX))
        self.wait_steps(gdb, 3)
        self.assertEqual(live.state["status"], "animating")
        self.assertGreater(live.state["pc"], 0xFFFFFFF2)
        state = live.control("pause")
        self.assertEqual(state["status"], "paused")
        steps = gdb.calls.count("s")
        time.sleep(0.1)  # five steps' time at 50/s
        self.assertEqual(gdb.calls.count("s"), steps)
        self.assertEqual(live.state["pc"], 0xFFFFFFF0 + steps)  # the state shows the last step

    def test_rate(self):
        live, gdb, _ = self.animating(rate=1)
        time.sleep(0.15)
        self.assertEqual(gdb.calls.count("s"), 0)  # the first step comes after 1 s
        self.assertEqual(live.control("animate", rate=50)["rate"], 50)  # applies at once
        self.wait_steps(gdb, 3, timeout=0.5)

    def test_bad_rates_are_refused(self):
        live, _, _ = fake_live()
        live.control("start")
        for rate in (0, 51, "10", True, [10]):
            with self.assertRaisesRegex(server.ControlError, "rate must be"):
                live.control("animate", rate=rate)
        self.assertEqual(live.state["status"], "paused")

    def test_other_actions_wait_for_pause(self):
        live, _, _ = self.animating()
        for action in ("step", "run", "step_over", "step_out", "start"):
            with self.assertRaises(server.ControlError):
                live.control(action)
        with self.assertRaises(server.ControlError):
            fake_live()[0].control("animate")  # not started

    def test_pause_then_animate_again_has_one_thread(self):
        live, gdb, _ = self.animating(rate=10)
        live.control("pause")
        live.control("animate")  # keeps rate 10
        time.sleep(0.35)
        self.assertLessEqual(gdb.calls.count("s"), 4)  # one thread: about 3, two would give 6

    def test_stop_and_reset_end_it(self):
        live, gdb, _ = self.animating()
        live.control("reset")
        self.assertEqual(live.state["status"], "paused")
        live.control("stop")
        steps = gdb.calls.count("s")
        time.sleep(0.1)
        self.assertEqual(gdb.calls.count("s"), steps)
        self.assertEqual(live.state["status"], "stopped")

    def test_a_step_that_does_not_end_turns_into_running(self):
        live, _, _ = self.animating(step_hangs=True)
        wait_for(live, "running")
        self.assertIn("did not end", live.state["note"])

    def test_hlt_with_interrupts_off_is_not_stepped(self):
        live, gdb, _ = self.animating(rate=1)
        live.control("pause")
        gdb.eip = 0xFDFF
        live.control("step")  # PC on h's hlt row
        self.assertEqual(live.state["pc"], 0xFFFFFE00)
        steps = gdb.calls.count("s")
        live.control("animate", rate=50)
        wait_for(live, "paused")
        self.assertIn("next row is hlt with interrupts off", live.state["note"])
        self.assertEqual(gdb.calls.count("s"), steps)

    def test_hlt_with_interrupts_on_runs_instead_of_stepping(self):
        live, gdb, _ = self.animating(rate=1, eflags=0x202)
        live.control("pause")
        gdb.eip = 0xFDFF
        live.control("step")  # PC on h's hlt row
        steps = gdb.calls.count("s")
        live.control("animate", rate=50)
        wait_for(live, "running")
        self.assertIn("hlt waits for an interrupt", live.state["note"])
        self.assertEqual(gdb.calls.count("s"), steps)
        self.assertEqual(gdb.calls[-1], "cont")
        live.control("stop")

    def test_halted_with_interrupts_on_runs_instead_of_stepping(self):
        # As after a Pause in an idle `hlt`: HLT = 1, IF = 1, the PC past the `hlt` row. A step
        # would not end (QEMU masks interrupts while stepping), so it runs until an interrupt.
        live, gdb, _ = self.animating(halt_at=0xFFF2, eflags=0x202)
        wait_for(live, "running")
        self.assertIn("hlt waits for an interrupt", live.state["note"])
        self.assertEqual(gdb.calls.count("s"), 2)  # to 0xFFF1, then to 0xFFF2 (halted): no more
        live.control("stop")

    def test_halt_and_other_signals_pause_it(self):
        live, _, _ = self.animating(halt_at=0xFFF2)
        wait_for(live, "paused")
        self.assertEqual(live.state["pc"], 0xFFFFFFF2)
        self.assertIn("halted", live.state["note"])
        live, _, _ = self.animating(step_signal=11)
        wait_for(live, "paused")
        self.assertIn("signal 11", live.state["note"])


class HaltDetection(unittest.TestCase):
    def setUp(self):
        original = server.HALT_POLL
        server.HALT_POLL = 0.05
        self.addCleanup(setattr, server, "HALT_POLL", original)

    def running(self, steps=0, **gdb_options):
        live, _, gdbs = fake_live(**gdb_options)
        self.addCleanup(live.shutdown)
        live.control("start")
        for _ in range(steps):
            live.control("step")
        live.control("run")
        return live, gdbs[0]

    def test_not_halted_continues(self):
        live, gdb = self.running()
        time.sleep(0.3)
        self.assertEqual(live.state["status"], "running")
        self.assertGreaterEqual(gdb.calls.count("cont"), 3)  # Run, then after each check
        self.assertEqual(live.control("pause")["status"], "running")
        wait_for(live, "paused")
        self.assertIsNone(live.state["note"])

    def test_running_state_is_sampled_at_each_check(self):
        live, gdb = self.running()
        q = live.subscribe()
        self.addCleanup(live.unsubscribe, q)
        time.sleep(0.3)
        self.assertEqual(live.state["status"], "running")
        self.assertIn("sampled_at", live.state)
        self.assertIn("registers", live.state)
        samples = []
        while not q.empty():
            samples.append(q.get_nowait())
        self.assertGreaterEqual(sum(1 for s in samples if s.get("sampled_at")), 2)
        live.control("pause")
        wait_for(live, "paused")
        self.assertNotIn("sampled_at", live.state)

    def test_halted_pauses_with_the_function(self):
        live, _ = self.running(halt_at=0xFFF0)
        wait_for(live, "paused")
        self.assertEqual(live.state["note"], "halted in f")
        self.assertTrue(live.state["halted"])

    def test_halted_with_interrupts_on_continues(self):
        live, gdb = self.running(halt_at=0xFFF0, eflags=0x202)  # `sti; hlt`: idling
        time.sleep(0.3)
        self.assertEqual(live.state["status"], "running")
        self.assertGreaterEqual(gdb.calls.count("cont"), 3)

    def test_another_stop_during_a_check_is_real(self):
        server.HALT_POLL = 60
        live, gdb = self.running(wait_signal=3)  # SIGQUIT, as after a triple fault
        with live.control_lock:  # the check's 0x03 and QEMU's own stop cross
            gdb.interrupt()
            live.polling = True
        wait_for(live, "paused")
        self.assertEqual(live.state["stop"], "SIGQUIT")
        self.assertEqual(gdb.calls.count("cont"), 1)

    def test_halted_outside_a_function(self):
        live, _ = self.running(steps=1, halt_at=0xFFF0)  # 0xFFFFFFF1: inside the call's bytes
        wait_for(live, "paused")
        self.assertEqual(live.state["note"], "halted at 0xfffffff1")

    def test_a_step_that_does_not_end_on_hlt(self):
        live, _, _ = fake_live(step_hangs=True, halt_at=0xFFF0)
        self.addCleanup(live.shutdown)
        live.control("start")
        live.control("step")
        wait_for(live, "paused")
        self.assertEqual(live.state["note"], "halted in f")

    def test_pause_during_a_check_sends_no_second_interrupt(self):
        server.HALT_POLL = 60
        live, gdb = self.running()
        with live.control_lock:  # as the waiter does when a check is due
            gdb.interrupt()
            live.polling = True
            live._pause()
        wait_for(live, "paused")
        self.assertEqual(gdb.calls.count("interrupt"), 1)
        self.assertEqual(gdb.calls.count("cont"), 1)  # only Run: the check did not continue
        self.assertFalse(live.polling or live.pause_requested)

    def test_breakpoint_reached_during_a_check_stops(self):
        server.HALT_POLL = 60
        live, gdb = self.running()
        with live.control_lock:
            live.temporary.add(0xFFFFFFF0)  # the PC: as if Run to's breakpoint was hit
            gdb.interrupt()
            live.polling = True
        wait_for(live, "paused")
        self.assertIsNone(live.state["note"])
        self.assertEqual(gdb.calls.count("cont"), 1)
        self.assertEqual(live.temporary, set())


class PageCacheTests(unittest.TestCase):
    def test_rebuilt_when_the_trace_appears(self):
        with tempfile.TemporaryDirectory() as tmp:
            kernel, trace = Path(tmp) / "kernel", Path(tmp) / "boot.json"
            kernel.write_bytes(b"k")
            builds = []
            pages = server.PageCache(kernel, trace)
            original = (server.elfinfo.analyse, server.build_page.load_trace, server.build_page.build)
            server.elfinfo.analyse = lambda path: {}
            server.build_page.load_trace = lambda path, facts: (None, None)
            server.build_page.build = lambda facts, trace, live: builds.append(1) or "page"
            try:
                pages.get()
                pages.get()
                self.assertEqual(len(builds), 1)
                trace.write_text("{}")  # record.py ran
                pages.get()
                self.assertEqual(len(builds), 2)
            finally:
                server.elfinfo.analyse, server.build_page.load_trace, server.build_page.build = original


class FakePages:
    def __init__(self, error=None):
        self.error = error

    def get(self):
        if self.error:
            raise self.error
        return b"<!DOCTYPE html><p>page"


TOKEN = "s3cret-token"


class Http(unittest.TestCase):
    def setUp(self):
        self.live, _, _ = fake_live()
        self.closing = threading.Event()
        self.pages = FakePages()
        self.httpd = server.ThreadingHTTPServer(
            ("127.0.0.1", 0), server.make_handler(self.live, self.pages, self.closing, TOKEN))
        self.httpd.daemon_threads = True
        self.port = self.httpd.server_address[1]
        self.cookie = f"os-viz-{self.port}={TOKEN}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def tearDown(self):
        self.closing.set()
        self.httpd.shutdown()
        self.httpd.server_close()
        self.live.shutdown()

    def request(self, method, path, body=None, headers=None, cookie=True):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        headers = ({"Cookie": self.cookie} if cookie else {}) | (headers or {})
        connection.request(method, path, body, headers)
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

    def test_token_is_needed(self):
        for path in ("/", "/api/state", "/api/events"):
            self.assertEqual(self.request("GET", path, cookie=False)[0], 403, path)
        self.assertEqual(self.request("GET", "/", headers={"Cookie": f"os-viz-{self.port}=wrong"})[0], 403)
        status, _ = self.request("POST", "/api/control", json.dumps({"action": "start"}),
                                 {"Content-Type": "application/json"}, cookie=False)
        self.assertEqual(status, 403)
        self.assertEqual(self.live.state["status"], "stopped")

    def test_no_token_mode(self):
        self.httpd.RequestHandlerClass = server.make_handler(self.live, self.pages, self.closing, None)
        self.assertEqual(self.request("GET", "/", cookie=False)[0], 200)
        self.assertEqual(self.request("GET", "/api/state", cookie=False)[0], 200)
        self.assertEqual(self.request("GET", "/", headers={"Host": "evil.example"}, cookie=False)[0], 403)

    def test_non_ascii_token_is_refused(self):
        self.assertEqual(self.request("GET", "/?token=%C3%A9", cookie=False)[0], 403)
        self.assertEqual(self.request("GET", "/", headers={"Cookie": f"os-viz-{self.port}=é"}, cookie=False)[0], 403)

    def test_token_url_sets_the_cookie(self):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        connection.request("GET", f"/?token={TOKEN}")
        response = connection.getresponse()
        response.read()
        self.assertEqual(response.status, 303)
        self.assertEqual(response.getheader("Location"), "/")
        self.assertTrue(response.getheader("Set-Cookie").startswith(self.cookie + ";"))
        self.assertIn("HttpOnly", response.getheader("Set-Cookie"))
        connection.close()
        self.assertEqual(self.request("GET", "/?token=wrong", cookie=False)[0], 403)

    def test_refused_post_closes_the_connection(self):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        connection.request("POST", "/api/control", "action=start",
                           {"Cookie": self.cookie, "Content-Type": "text/plain"})
        response = connection.getresponse()
        response.read()
        self.assertEqual(response.status, 415)
        self.assertEqual(response.getheader("Connection"), "close")
        connection.close()

    def test_page_that_cannot_be_built(self):
        self.pages.error = AttributeError("no entry point")  # a kernel cargo is still writing
        status, body = self.request("GET", "/")
        self.assertEqual(status, 503)
        self.assertIn("being built", json.loads(body)["error"])

    def test_fs_page(self):
        self.assertEqual(self.request("GET", "/fs")[0], 404)  # no FsPageCache given
        fs_pages = FakePages()
        self.httpd.RequestHandlerClass = server.make_handler(self.live, self.pages, self.closing, TOKEN, fs_pages)
        for path in ("/fs", "/fs.html"):
            self.assertEqual(self.request("GET", path), (200, b"<!DOCTYPE html><p>page"), path)
        self.assertEqual(self.request("GET", "/fs", cookie=False)[0], 403)
        fs_pages.error = FileNotFoundError("disk.img")
        status, body = self.request("GET", "/fs")
        self.assertEqual(status, 503)
        self.assertIn("run.py builds it", json.loads(body)["error"])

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

    def test_run_to_takes_the_address_from_the_body(self):
        self.control("start")
        headers = {"Content-Type": "application/json"}
        status, body = self.request("POST", "/api/control",
                                    json.dumps({"action": "run_to", "address": 0xFFFFFFF8}), headers)
        self.assertEqual(status, 200)
        wait_for(self.live, "paused")
        self.assertEqual(self.live.state["pc"], 0xFFFFFFF8)
        status, _ = self.request("POST", "/api/control", json.dumps({"action": "run_to"}), headers)
        self.assertEqual(status, 409)
        status, _ = self.request("POST", "/api/control", json.dumps(["run_to"]), headers)
        self.assertEqual(status, 400)

    def test_type_takes_the_text_from_the_body(self):
        self.control("start")
        headers = {"Content-Type": "application/json"}
        status, _ = self.request("POST", "/api/control", json.dumps({"action": "type", "text": "\x03"}), headers)
        self.assertEqual(status, 200)
        status, _ = self.request("POST", "/api/control", json.dumps({"action": "type"}), headers)
        self.assertEqual(status, 409)

    def test_animate_takes_the_rate_from_the_body(self):
        self.control("start")
        headers = {"Content-Type": "application/json"}
        status, body = self.request("POST", "/api/control",
                                    json.dumps({"action": "animate", "rate": 25}), headers)
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["state"]["rate"], 25)
        status, _ = self.request("POST", "/api/control",
                                 json.dumps({"action": "animate", "rate": 500}), headers)
        self.assertEqual(status, 409)

    def test_events_start_with_the_current_state(self):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        connection.request("GET", "/api/events", headers={"Cookie": self.cookie})
        response = connection.getresponse()
        self.assertEqual(response.getheader("Content-Type"), "text/event-stream")
        self.assertEqual(json.loads(response.readline().decode()[len("data: "):]), {"status": "stopped"})
        response.readline()
        self.control("start")
        self.assertEqual(json.loads(response.readline().decode()[len("data: "):])["status"], "paused")
        connection.close()


if __name__ == "__main__":
    unittest.main()
