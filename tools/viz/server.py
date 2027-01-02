#!/usr/bin/env python3
"""Live boot visualiser: the start page, served with controls that drive a real QEMU.

    tools/viz/server.py [kernel] [--port 8486] [--token]      then open the URL it prints

Start launches QEMU paused at the reset vector (run.py --headless --gdb-socket, through
qemu_session.py); Run, Pause, Step, Step over, Step out, Run to, Reset and Stop drive it through
the gdb Remote Serial Protocol (rsp.py). Step over, Step out and Run to continue to a temporary
breakpoint, which is removed at the next stop. Step out finds the return address with a static pass
over the function's code (stackdelta.py). On each stop the server reads the registers, the CS base and HLT flag
(`info registers`), the VGA screen (`xp`, physical), COM1 and the kernel's process view
(`TASK_VIEW`, tasks.py), and pushes them to every open page
over Server-Sent Events. While running, the same is read and pushed at each halt check (every
HALT_POLL seconds), with `sampled_at`, so the page follows a kernel that never stops.

    GET  /             the page (built from the kernel and target/viz/boot.json, live controls on)
    GET  /fs           the file system page (fs_page.py, from target/user/disk.img; also /fs.html)
    GET  /api/state    the current state as JSON
    GET  /api/events   Server-Sent Events: the state after every change
    POST /api/control  {"action": "start" | "run" | "pause" | "step" | "step_over" | "step_out" | "reset" | "stop"}
                       {"action": "animate", "rate": N}     N: steps/s, 1 to 50 (optional)
                       {"action": "run_to", "address": N}   N: linear address, a number
                       {"action": "type", "text": S}        S: up to 256 ASCII characters, into COM1
                                                            ("\r" for Enter, "\x03" for Ctrl+C)

Only 127.0.0.1. With --token (off by default during development) the printed URL holds a random
token made at start: opening it sets a cookie, and every request without that cookie is refused
(other local users can reach 127.0.0.1 too). Without it, anyone on this machine can drive QEMU.
Requests whose Host header is not this server's are refused (a web page elsewhere cannot reach it
through DNS rebinding), a POST must be application/json (a plain cross-site form cannot send that)
and must not come from another Origin; no CORS headers.

Ctrl+C or SIGTERM stops QEMU and the server; `kill -9` of the server leaves QEMU running.
Exit status: 0 stopped, 2 missing kernel or port.
"""

import argparse
import hashlib
import hmac
import json
import queue
import re
import secrets
import signal
import sys
import threading
import time
from http import HTTPStatus
from http.cookies import CookieError, SimpleCookie
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent))
import build_page  # noqa: E402
import elfinfo  # noqa: E402
import ext2info  # noqa: E402
import fs_page  # noqa: E402
import rsp  # noqa: E402
import stackdelta  # noqa: E402
import tasks  # noqa: E402
from qemu_session import QemuSession, SessionError, SetupError  # noqa: E402

DEFAULT_PORT = 8486
STEP_TIMEOUT = 2      # seconds; a step on hlt with interrupts off never ends
POLL = 0.5            # seconds between checks while the target runs
HALT_POLL = 1.0       # seconds between halt checks (pause, `info registers`, continue) while running
KEEPALIVE = 15        # seconds between SSE comments, so a dead page is noticed
MAX_BODY = 1024
VGA_BUFFER, VGA_CELLS = 0xB8000, 80 * 25
STACK_WORDS = 8
IF = 1 << 9           # EFLAGS: interrupts on; a `hlt` then waits for the next interrupt
STEP_OFF_LIMIT = 256  # Run to the PC: steps to leave the row (a `rep` row repeats in place)
RATE_MIN, RATE_MAX, RATE_DEFAULT = 1, 50, 10  # Animate: steps per second
ACTIONS = ("start", "run", "pause", "step", "step_over", "step_out", "run_to", "animate", "reset",
           "stop", "type")
MAX_TYPED = 256       # characters in one "type" request

# `info registers`: "CS =f000 ffff0000 0000ffff 00009b00" (selector, base, limit, flags).
SEGMENT_LINE = re.compile(r"^(ES|CS|SS|DS|FS|GS) =([0-9a-f]{4}) ([0-9a-f]{8})", re.M)
# `xp /Nhx ADDR`: "00000000000b8000: 0x0748 0x0765 ...".
XP_LINE = re.compile(r"^([0-9a-f]+):((?:\s+0x[0-9a-f]+)+)\s*$", re.M)


class ControlError(Exception):
    """An action that does not fit the current state (HTTP 409)."""


def parse_info_registers(text: str) -> dict:
    """Segment selectors and bases, HLT and CR0 from the monitor's `info registers`."""
    segments = {m.group(1).lower(): {"selector": int(m.group(2), 16), "base": int(m.group(3), 16)}
                for m in SEGMENT_LINE.finditer(text)}
    hlt = re.search(r"\bHLT=(\d)", text)
    cr0 = re.search(r"\bCR0=([0-9a-f]{8})", text)
    if "cs" not in segments or "ss" not in segments or not hlt or not cr0:
        raise rsp.RspError("unexpected `info registers` output")
    return {"segments": segments, "halted": hlt.group(1) == "1", "cr0": int(cr0.group(1), 16)}


def split_mnemonic(text: str) -> str:
    return text.split(None, 1)[0] if text.strip() else ""


def parse_xp(text: str, unit: int) -> dict[int, int]:
    """Values by physical address from the monitor's `xp` output; `unit` in bytes."""
    memory = {}
    for match in XP_LINE.finditer(text):
        address = int(match.group(1), 16)
        for index, word in enumerate(match.group(2).split()):
            memory[address + index * unit] = int(word, 16)
    return memory


class CodeMap:
    """The running kernel's code, from the elfinfo facts: what Step over, Step out and Run to need."""

    def __init__(self, facts: dict | None = None):
        functions = facts["functions"] if facts else []
        self.functions = {function["address"]: function for function in functions}
        self.instructions: dict[int, dict] = {}   # by address
        self.function_of: dict[int, dict] = {}    # instruction address -> its function
        for function in functions:
            for instruction in function["instructions"]:
                self.instructions[instruction["address"]] = instruction
                self.function_of[instruction["address"]] = function
        # Addresses right after a call: the only values a return address can have.
        self.after_call = {i["address"] + i["length"] for i in self.instructions.values() if i["kind"] == "call"}
        # The process view's table (kernel/src/view.rs), read at each stop for the Tasks panel.
        symbols = facts.get("symbols", []) if facts else []
        self.task_view = next((s["address"] for s in symbols if s["name"] == tasks.SYMBOL), None)
        ranges = facts.get("kernel_ranges") if facts else None
        self.kernel_ranges = [(r["start"], r["end"]) for r in ranges] if ranges else []


class FactsCache:
    """`elfinfo.analyse` of the kernel, redone only when the kernel file changes. Shared by the page
    and by Live (instruction map), so Start does not run objdump again."""

    def __init__(self, kernel: Path):
        self.kernel = kernel
        self.key, self.facts = None, None
        self.lock = threading.Lock()

    def get(self) -> dict:
        with self.lock:
            stat = self.kernel.stat()
            key = (stat.st_mtime_ns, stat.st_size)
            if key != self.key:
                self.facts = elfinfo.analyse(self.kernel)
                self.key = key
            return self.facts


class Live:
    """At most one QEMU, driven through one RSP connection. Every change of state is published
    to the subscribed queues (one per open event stream)."""

    def __init__(self, kernel: Path, session_factory=None, connect=rsp.RspClient.connect_unix,
                 facts=None):
        self.kernel = kernel
        self.facts = facts or FactsCache(kernel).get
        self.session_factory = session_factory or (
            lambda: QemuSession(kernel, gdb_socket=True, serial_socket=True, handle_sigterm=False))
        self.connect = connect
        self.session = None
        self.gdb: rsp.RspClient | None = None
        self.generation = 0                 # +1 on each start and stop; old waiters then quit
        self.control_lock = threading.Lock()
        self.listeners: set[queue.Queue] = set()
        self.listeners_lock = threading.Lock()
        self.state = {"status": "stopped"}
        self.kernel_sha256 = None           # of the kernel the running QEMU loaded
        self.code = CodeMap()               # its instructions (elfinfo), for Step over/out, Run to
        self.code_problem = None            # why there is no instruction map, shown on the page
        self.temporary: set[int] = set()    # breakpoints that Step over and Run to set
        self.rate = RATE_DEFAULT            # Animate: steps per second
        self.wake = threading.Event()       # wakes the animate thread early (rate, Pause, Stop)
        self.animation = 0                  # +1 on each Animate and Pause; old threads then quit
        self.polling = False                # the waiter paused the target to look for HLT=1
        self.pause_requested = False        # Pause was pressed while running
        self.step_out_slot = None           # Step out: a stop there with ESP <= this is a deeper frame
        self.then_run_to = None             # Run to from a long `rep` row: the target after the row

    # -------------------------------------------------------------------------------- listeners

    def subscribe(self) -> queue.Queue:
        q = queue.Queue(maxsize=100)
        with self.listeners_lock:
            self.listeners.add(q)
        return q

    def unsubscribe(self, q: queue.Queue) -> None:
        with self.listeners_lock:
            self.listeners.discard(q)

    def publish(self, state: dict) -> None:
        self.state = state
        with self.listeners_lock:
            for q in list(self.listeners):
                try:
                    q.put_nowait(state)
                except queue.Full:
                    pass  # a page that does not read; it gets the newest state on reconnect

    # ---------------------------------------------------------------------------------- actions

    def control(self, action: str, address=None, rate=None, text=None) -> dict:
        if action not in ACTIONS:
            raise ControlError(f"unknown action {action!r}")
        with self.control_lock:
            try:
                if action == "run_to":
                    self._run_to(address)
                elif action == "animate":
                    self._animate(rate)
                elif action == "type":
                    self._type(text)
                else:
                    getattr(self, "_" + action)()
            except rsp.RspError as error:
                # The connection broke or QEMU answered nonsense: drop this QEMU, so the page
                # shows it and Start works again.
                if self.session is not None:
                    self._lost(str(error))
                raise
            return self.state

    def _require(self, *statuses: str) -> None:
        if self.state["status"] not in statuses:
            raise ControlError(f"cannot do that while {self.state['status']}")

    def _start(self) -> None:
        self._require("stopped", "exited")
        try:
            sha256 = hashlib.sha256(self.kernel.read_bytes()).hexdigest()
        except OSError:
            sha256 = None  # QEMU then fails to load it too and says why
        code, code_problem = self._load_code()
        session = self.session_factory()
        session.__enter__()
        try:
            gdb = self.connect(str(session.socket_path))
        except BaseException as error:
            session.__exit__(None, None, None)
            if isinstance(error, OSError):
                raise SessionError(f"cannot connect to the gdb stub: {error}") from error
            raise
        self.session, self.gdb, self.kernel_sha256 = session, gdb, sha256
        self.code, self.code_problem = code, code_problem
        self.temporary = set()
        self.generation += 1
        try:
            self._snapshot("paused", gdb.stop_reason().name)
        except BaseException as error:
            # Any failure here, not only RspError, must not leave a QEMU behind while the state
            # says stopped: the next Start would make a second one.
            self._lost(str(error) or type(error).__name__)
            raise

    def _type(self, text) -> None:
        """Type `text` into COM1, as a terminal would. The kernel reads it while it runs; typed while
        paused, it waits in QEMU until then."""
        self._require("paused", "running", "animating")
        if not isinstance(text, str) or not 0 < len(text) <= MAX_TYPED or not text.isascii():
            raise ControlError(f"type needs a text of 1 to {MAX_TYPED} ASCII characters")
        self.session.serial_write(text)
        if self.state["status"] == "paused":
            self.publish({**self.state, "note": "typed into COM1: the kernel reads it once it runs"})

    def _run(self) -> None:
        self._require("paused")
        self.gdb.cont()
        self._running()

    def _step_over(self) -> None:
        """A `call`: run to the instruction after it. Anything else, or outside the kernel: Step."""
        self._require("paused")
        instruction = self.code.instructions.get(self.state["pc"])
        if instruction is None or instruction["kind"] != "call":
            self._step()
            return
        after = instruction["address"] + instruction["length"]
        self._continue_to(after, f"stepping over the call: running to {after:#x}")

    def _run_to(self, address) -> None:
        self._require("paused")
        if isinstance(address, bool) or not isinstance(address, int) or not 0 <= address <= 0xFFFFFFFF:
            raise ControlError("run_to needs an address: a number from 0 to 0xFFFFFFFF")
        in_kernel = any(start <= address < end for start, end in self.code.kernel_ranges)
        if (self.code.instructions and in_kernel
                and address not in self.code.instructions):
            # A breakpoint inside an instruction (or on data) is never hit.
            raise ControlError(f"{address:#x} is not the start of an instruction")
        if address == self.state["pc"]:
            # Already there: go on to the next time it runs (a breakpoint under the PC would stop
            # at once). A `rep` row stays on the PC for each repeat, so step until it moves.
            stop = None
            for _ in range(STEP_OFF_LIMIT):
                try:
                    stop = self.gdb.step(timeout=STEP_TIMEOUT)
                except rsp.RspTimeout:
                    self._running("the step did not end (hlt?): Pause to stop it")
                    return
                if self._linear_pc() != address:
                    break
            self._snapshot("paused", stop.name)
            instruction = self.code.instructions.get(address)
            if self.state["pc"] == address and instruction is not None:
                # A long `rep` row: run to the row after it first, then on to the address.
                after = instruction["address"] + instruction["length"]
                self._continue_to(after, f"running to {address:#x} (first past the rep row)")
                self.then_run_to = address
                return
        self._continue_to(address, f"running to {address:#x}")

    def _step_out(self) -> None:
        """Run to the return address of the function the PC is in. The address is read from
        SS:ESP + delta, where delta is how far ESP has moved since the entry (stackdelta.py)."""
        self._require("paused")
        pc = self.state["pc"]
        function = self.code.function_of.get(pc)
        if function is None:
            raise ControlError("Step out works only inside a kernel function"
                               + (" (no instruction map)" if self.code_problem else ""))
        try:
            delta = stackdelta.stack_delta(function, pc, self.code.functions)
        except stackdelta.Unknown as error:
            raise ControlError(f"cannot step out of {function['name']}: {error}") from error
        # The gdb stub reads virtual addresses (no segment base); SS has base 0 in the kernel.
        slot = (self.state["segments"]["ss"]["base"] + self.state["registers"]["esp"] + delta) & 0xFFFFFFFF
        back = int.from_bytes(self.gdb.read_memory(slot, 4), "little")
        if back not in self.code.after_call:
            # Firmware or a bootloader called it (`_start`), or the static pass was wrong.
            raise ControlError(f"cannot step out of {function['name']}: the value at ESP + {delta}, "
                               f"{back:#x}, is not right after a call in the kernel")
        note = f"stepping out of {function['name']}: running to {back:#x}"
        if back == pc:
            # The row after a recursive call: a breakpoint here would stop at once. Step first.
            try:
                stop = self.gdb.step(timeout=STEP_TIMEOUT)
            except rsp.RspTimeout:
                self._running("the step did not end (hlt?): Pause to stop it")
                return
            self._snapshot("paused", stop.name)
            if self._linear_esp() > slot:  # that step returned already
                return
        self._continue_to(back, note)
        self.step_out_slot = slot

    def _linear_pc(self) -> int:
        """CS base + EIP; the CS base is taken from the last snapshot (a step does not change it
        unless it loads CS, which then shows in the next snapshot)."""
        return (self.state["segments"]["cs"]["base"] + self.gdb.registers()["eip"]) & 0xFFFFFFFF

    def _linear_esp(self) -> int:
        return (self.state["segments"]["ss"]["base"] + self.gdb.registers()["esp"]) & 0xFFFFFFFF

    def _continue_to(self, address: int, note: str) -> None:
        self.gdb.insert_breakpoint(address)
        self.temporary.add(address)
        self.gdb.cont()
        self._running(note)

    def _remove_temporary(self) -> None:
        """After every stop, so a later Run does not stop at an old target."""
        for address in sorted(self.temporary):
            self.gdb.remove_breakpoint(address)
        self.temporary = set()

    def _animate(self, rate) -> None:
        """Step `rate` times a second in a thread, publishing each step. While animating, a new
        rate applies at once."""
        self._require("paused", "animating")
        if rate is not None:
            if isinstance(rate, bool) or not isinstance(rate, (int, float)) \
                    or not RATE_MIN <= rate <= RATE_MAX:
                raise ControlError(f"rate must be a number from {RATE_MIN} to {RATE_MAX} steps/s")
            self.rate = rate
        if self.state["status"] == "animating":
            self.publish({**self.state, "rate": self.rate})
            self.wake.set()
            return
        self.animation += 1
        self.publish({**self.state, "status": "animating", "rate": self.rate, "note": None})
        threading.Thread(target=self._animate_loop, args=(self.generation, self.animation, self.gdb),
                         daemon=True).start()

    def _animate_loop(self, generation: int, animation: int, gdb: rsp.RspClient) -> None:
        def current() -> bool:
            return (generation == self.generation and animation == self.animation
                    and self.state["status"] == "animating")

        last = time.monotonic()
        while True:
            # Sleep until the next step; a rate change, Pause or Stop wakes it early.
            while (remaining := last + 1 / self.rate - time.monotonic()) > 0:
                if self.wake.wait(remaining):
                    self.wake.clear()
                    if not current():
                        return
            with self.control_lock:
                if not current():
                    return
                last = time.monotonic()
                try:
                    instruction = self.code.instructions.get(self.state["pc"])
                    on_hlt = instruction is not None and split_mnemonic(instruction["text"]) == "hlt"
                    if on_hlt or self.state["halted"]:
                        # A step on `hlt`, or in a CPU already halted in one (after a Pause in an
                        # idle `hlt` the PC is on the row after it), does not end: with interrupts
                        # off never, with them on neither, because QEMU masks interrupts during a
                        # single step. It would hold the lock for STEP_TIMEOUT.
                        if not self.state["registers"]["eflags"] & IF:
                            self.publish({**self.state, "status": "paused", "note":
                                          "animation stopped: the next row is hlt with interrupts off"
                                          if on_hlt else "animation stopped: the CPU is halted"})
                            return
                        gdb.cont()
                        self._running("animation stopped: hlt waits for an interrupt, so it runs")
                        return
                    try:
                        stop = gdb.step(timeout=STEP_TIMEOUT)
                    except rsp.RspTimeout:
                        self._running("the step did not end (hlt?): Pause to stop it")
                        return
                    self._snapshot("animating", stop.name)
                    if stop.signal != 5:
                        self.publish({**self.state, "status": "paused",
                                      "note": f"animation stopped: {stop.name}"})
                        return
                    if self.state["halted"] and not self.state["registers"]["eflags"] & IF:
                        self.publish({**self.state, "status": "paused",
                                      "note": "animation stopped: the CPU is halted"})
                        return
                except rsp.RspError as error:
                    self._lost(str(error))
                    return

    def _pause(self) -> None:
        self._require("running", "animating")
        if self.state["status"] == "animating":
            # The animate thread sees this under the lock and quits; the last step stays.
            self.animation += 1
            self.publish({**self.state, "status": "paused", "note": None})
            self.wake.set()
            return
        # The waiter reads the stop reply and publishes the paused state. During a halt check the
        # target is stopping already: a second 0x03 is not needed, the flag tells the waiter.
        if not self.polling:
            self.gdb.interrupt()
        self.pause_requested = True

    def _step(self) -> None:
        self._require("paused")
        try:
            stop = self.gdb.step(timeout=STEP_TIMEOUT)
        except rsp.RspTimeout:
            self._running("the step did not end (hlt?): Pause to stop it")
            return
        self._snapshot("paused", stop.name)

    def _reset(self) -> None:
        # system_reset would make QEMU exit under -no-reboot: start a new QEMU instead.
        self._require("paused", "running", "animating")
        self._stop()
        self._start()

    def _stop(self) -> None:
        self.generation += 1
        self.temporary = set()  # they go with QEMU
        self.step_out_slot = self.then_run_to = None
        self.wake.set()         # an animate thread sees the new generation and quits
        if self.gdb is not None:
            self.gdb.close()
            self.gdb = None
        if self.session is not None:
            self.session.__exit__(None, None, None)
            self.session = None
        self.publish({"status": "stopped"})

    def shutdown(self) -> None:
        with self.control_lock:
            if self.session is not None:
                self._stop()

    # ------------------------------------------------------------------------- running and state

    def _running(self, note: str | None = None) -> None:
        state = {**self.state, "status": "running", "note": note}
        self.polling = self.pause_requested = False
        self.publish(state)
        threading.Thread(target=self._wait, args=(self.generation, self.gdb), daemon=True).start()

    def _wait(self, generation: int, gdb: rsp.RspClient) -> None:
        """Waits for the stop reply of a running target, then publishes the paused state. Every
        HALT_POLL seconds it pauses the target, and continues it unless the CPU is halted with
        interrupts off (with them on, `hlt` is idling: an interrupt wakes it)."""
        check_at = time.monotonic() + HALT_POLL
        while True:
            try:
                stop = gdb.wait_stop(timeout=max(0.01, min(POLL, check_at - time.monotonic())))
            except rsp.RspTimeout:
                if generation != self.generation:
                    return
                if time.monotonic() >= check_at:
                    with self.control_lock:
                        if (generation == self.generation and not self.polling
                                and not self.pause_requested):
                            try:
                                gdb.interrupt()
                            except rsp.RspError:
                                pass  # wait_stop then reports the broken connection
                            self.polling = True
                    check_at = time.monotonic() + HALT_POLL
                continue
            except rsp.RspError as error:
                with self.control_lock:
                    if generation == self.generation:  # not closed by Stop: QEMU went away
                        self._lost(str(error))
                return
            with self.control_lock:
                if generation != self.generation:
                    return
                try:
                    note = None
                    # The check's own stop is SIGINT; any other stop at that moment (a breakpoint,
                    # SIGQUIT after a triple fault) is a real one.
                    if self.polling and not self.pause_requested and stop.signal == 2:
                        info = parse_info_registers(gdb.monitor("info registers"))
                        registers = gdb.registers()
                        pc = (info["segments"]["cs"]["base"] + registers["eip"]) & 0xFFFFFFFF
                        stuck = info["halted"] and not registers["eflags"] & IF
                        if not stuck and pc not in self.temporary:
                            # Running, or idling until an interrupt, and no breakpoint reached
                            # meanwhile: invisible to the guest. The page gets what the target
                            # looks like now, so it follows a running kernel once a second.
                            self.publish({**self._read("running", None), "note": self.state.get("note"),
                                          "sampled_at": time.time()})
                            self.polling = False
                            gdb.cont()
                            check_at = time.monotonic() + HALT_POLL
                            continue
                        if stuck:
                            function = self.code.function_of.get(pc)
                            note = f"halted in {function['name']}" if function else f"halted at {pc:#x}"
                    if not self.pause_requested and not note and self.temporary:
                        registers = gdb.registers()
                        segments = self.state["segments"]
                        pc = (segments["cs"]["base"] + registers["eip"]) & 0xFFFFFFFF
                        esp = (segments["ss"]["base"] + registers["esp"]) & 0xFFFFFFFF
                        if pc in self.temporary and (
                                self.step_out_slot is not None and esp <= self.step_out_slot):
                            # Step out: a deeper call of a recursive function reached the
                            # return address; the frame has returned only when ESP is above it.
                            # QEMU does not move on `c` with a breakpoint at the PC: step off it first.
                            self.polling = False
                            check_at = time.monotonic() + HALT_POLL
                            try:
                                step = gdb.step(timeout=STEP_TIMEOUT)
                            except rsp.RspTimeout:
                                continue  # still running: the step's stop reply comes to wait_stop
                            if step.signal == 5:
                                gdb.cont()
                                continue
                            stop = step  # a fault during the step: a real stop
                        if pc in self.temporary and self.then_run_to is not None:
                            target, self.then_run_to = self.then_run_to, None
                            self._remove_temporary()
                            gdb.insert_breakpoint(target)
                            self.temporary.add(target)
                            self.polling = False
                            gdb.cont()
                            self.publish({**self.state, "note": f"running to {target:#x}"})
                            check_at = time.monotonic() + HALT_POLL
                            continue
                    self.polling = self.pause_requested = False
                    self.step_out_slot = self.then_run_to = None
                    self._remove_temporary()
                    self._snapshot("paused", stop.name)
                    if note:
                        self.publish({**self.state, "note": note})
                except rsp.RspError as error:
                    self._lost(str(error))
            return

    def _lost(self, why: str) -> None:
        self.generation += 1
        self.temporary = set()
        self.step_out_slot = self.then_run_to = None
        if self.gdb is not None:
            self.gdb.close()
            self.gdb = None
        if self.session is not None:
            self.session.__exit__(None, None, None)
            self.session = None
        self.publish({"status": "exited", "note": f"QEMU went away: {why}"})

    def _load_code(self) -> tuple[CodeMap, str | None]:
        """The kernel's code; if it cannot be read, an empty map and why (Step over then steps,
        Step out is refused, Run to takes any address)."""
        try:
            facts = self.facts()
        except Exception as error:  # noqa: BLE001 - objdump missing, a half-written kernel, ...
            problem = f"no instruction map, Step over steps: {error}"
            print(f"server.py: {problem}", file=sys.stderr)
            return CodeMap(), problem
        return CodeMap(facts), None

    def _snapshot(self, status: str, stop: str) -> None:
        self.publish(self._read(status, stop))

    def _read(self, status: str, stop: str | None) -> dict:
        """The target's state; it must be stopped (paused, or stopped for a halt check)."""
        gdb = self.gdb
        registers = gdb.registers()
        info = parse_info_registers(gdb.monitor("info registers"))
        # The linear PC: CS base + EIP. In real mode the base is not always CS × 16 (at reset it
        # is 0xFFFF0000), so it comes from QEMU, not from the selector.
        pc = (info["segments"]["cs"]["base"] + registers["eip"]) & 0xFFFFFFFF
        memory = parse_xp(gdb.monitor(f"xp /{VGA_CELLS}hx {VGA_BUFFER:#x}"), 2)
        # Top of the stack, a virtual address from OS step 9 on: the monitor's `x` reads through the
        # current page tables (`xp`, physical, is right for the screen only).
        top = (info["segments"]["ss"]["base"] + registers["esp"]) & 0xFFFFFFFF
        words = parse_xp(gdb.monitor(f"x /{STACK_WORDS}wx {top:#x}"), 4)
        stack = [{"address": top + 4 * i, "value": words.get(top + 4 * i)} for i in range(STACK_WORDS)]
        task_view, tasks_note = self._read_tasks(gdb)
        return {
            "status": status, "stop": stop, "note": None,
            "registers": registers, "segments": info["segments"], "halted": info["halted"],
            "cr0": info["cr0"], "pc": pc, "stack": stack,
            "vga": [memory.get(VGA_BUFFER + 2 * i, 0) for i in range(VGA_CELLS)],
            "com1": self.session.serial_output(),
            "kernel_sha256": self.kernel_sha256,
            "warning": self.code_problem,
            "rate": self.rate,
            "tasks": task_view, "tasks_note": tasks_note,
        }

    def _read_tasks(self, gdb: rsp.RspClient) -> tuple[dict | None, str | None]:
        """The process view (tasks.py), or None and why not."""
        if self.code.task_view is None:
            return None, f"no {tasks.SYMBOL} in this kernel"

        def read_words(address: int, count: int) -> dict[int, int]:
            return parse_xp(gdb.monitor(f"xp /{count}wx {address:#x}"), 4)

        try:
            return tasks.read(read_words, self.code.task_view), None
        except tasks.ViewError as error:
            return None, str(error)


class PageCache:
    """The page for the current kernel, rebuilt when the kernel file or the trace file changes."""

    def __init__(self, kernel: Path, trace: Path, facts: FactsCache | None = None):
        self.kernel, self.trace = kernel, trace
        self.facts = facts or FactsCache(kernel)
        self.key, self.page = None, None
        self.lock = threading.Lock()

    def get(self) -> bytes:
        with self.lock:
            stat = self.kernel.stat()
            try:
                trace = self.trace.stat()
                trace_key = (trace.st_mtime_ns, trace.st_size)
            except OSError:
                trace_key = None  # no recording (yet)
            key = (stat.st_mtime_ns, stat.st_size, trace_key)
            if key != self.key:
                facts = self.facts.get()
                try:
                    trace, problem = build_page.load_trace(self.trace, facts)
                except (OSError, ValueError) as error:
                    trace, problem = None, f"cannot read {self.trace}: {error}"
                if problem:
                    print(f"server.py: {problem}", file=sys.stderr)
                self.page = build_page.build(facts, trace, live=True).encode()
                self.key = key
            return self.page


def make_handler(live: Live, pages: PageCache, closing: threading.Event, token: str | None,
                 fs_pages: fs_page.FsPageCache | None = None):
    """`token` None: no token check (development). `fs_pages` None: no /fs page."""
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = "os-viz"

        def log_message(self, fmt, *args):  # quiet: one line per error only
            pass

        def allowed_hosts(self) -> set[str]:
            port = self.server.server_address[1]
            return {f"127.0.0.1:{port}", f"localhost:{port}"}

        def check_host(self) -> bool:
            if self.headers.get("Host") in self.allowed_hosts():
                return True
            self.send_json(HTTPStatus.FORBIDDEN, {"error": "wrong Host header"})
            return False

        def cookie_name(self) -> str:
            # Cookies are not kept apart by port: one name per port.
            return f"os-viz-{self.server.server_address[1]}"

        def check_token(self) -> bool:
            """The token cookie must be there: other local users can connect to 127.0.0.1 too."""
            if token is None:
                return True
            try:
                cookie = SimpleCookie(self.headers.get("Cookie", "")).get(self.cookie_name())
            except CookieError:
                cookie = None
            # Bytes: compare_digest refuses str with non-ASCII characters.
            if cookie is not None and hmac.compare_digest(cookie.value.encode(), token.encode()):
                return True
            self.send_json(HTTPStatus.FORBIDDEN, {"error": "no token: open the URL server.py printed"})
            return False

        def login(self) -> bool:
            """`GET /?token=…`: with the right token, set the cookie and go to `/`. True if answered."""
            if token is None:
                return False
            url = urlsplit(self.path)
            given = parse_qs(url.query).get("token", [""])[0]
            if url.path != "/" or not given:
                return False
            if not hmac.compare_digest(given.encode(), token.encode()):
                self.send_json(HTTPStatus.FORBIDDEN, {"error": "wrong token"})
                return True
            self.send_response(HTTPStatus.SEE_OTHER)
            self.send_header("Set-Cookie", f"{self.cookie_name()}={token}; Path=/; HttpOnly; SameSite=Strict")
            self.send_header("Location", "/")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return True

        def send_body(self, status: HTTPStatus, body: bytes, content_type: str) -> None:
            if status >= 400:
                # A refused request may leave its body unread; it must not be read as the next
                # request on this connection.
                self.close_connection = True
            self.send_response(status)
            if self.close_connection:
                self.send_header("Connection", "close")
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.end_headers()
            self.wfile.write(body)

        def send_json(self, status: HTTPStatus, data: dict) -> None:
            self.send_body(status, json.dumps(data).encode(), "application/json")

        def do_GET(self) -> None:
            if not self.check_host() or self.login() or not self.check_token():
                return
            if self.path == "/":
                try:
                    page = pages.get()
                except Exception as error:  # noqa: BLE001 - e.g. a kernel that cargo is still writing
                    self.send_json(HTTPStatus.SERVICE_UNAVAILABLE,
                                   {"error": f"cannot read the kernel (being built?): {error!r}"})
                    return
                self.send_body(HTTPStatus.OK, page, "text/html; charset=utf-8")
            elif self.path in ("/fs", "/fs.html") and fs_pages is not None:
                try:
                    page = fs_pages.get()
                except (OSError, ext2info.Ext2Error) as error:
                    self.send_json(HTTPStatus.SERVICE_UNAVAILABLE,
                                   {"error": f"cannot read the disk image (run.py builds it): {error}"})
                    return
                self.send_body(HTTPStatus.OK, page, "text/html; charset=utf-8")
            elif self.path == "/api/state":
                self.send_json(HTTPStatus.OK, live.state)
            elif self.path == "/api/events":
                self.events()
            else:
                self.send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})

        def events(self) -> None:
            q = live.subscribe()
            try:
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.close_connection = True
                self.wfile.write(f"data: {json.dumps(live.state)}\n\n".encode())
                self.wfile.flush()
                while not closing.is_set():
                    try:
                        state = q.get(timeout=KEEPALIVE)
                        # Newer states may be queued already: send only the latest.
                        while not q.empty():
                            state = q.get_nowait()
                        self.wfile.write(f"data: {json.dumps(state)}\n\n".encode())
                    except queue.Empty:
                        self.wfile.write(b": keepalive\n\n")
                    self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                pass
            finally:
                live.unsubscribe(q)

        def do_POST(self) -> None:
            if not self.check_host() or not self.check_token():
                return
            if self.path != "/api/control":
                self.send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})
                return
            content_type = self.headers.get("Content-Type", "").split(";")[0].strip().lower()
            if content_type != "application/json":
                self.send_json(HTTPStatus.UNSUPPORTED_MEDIA_TYPE, {"error": "send application/json"})
                return
            origin = self.headers.get("Origin")
            if origin is not None and origin not in {"http://" + h for h in self.allowed_hosts()}:
                self.send_json(HTTPStatus.FORBIDDEN, {"error": "wrong Origin"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                length = -1
            if not 0 < length <= MAX_BODY:
                self.send_json(HTTPStatus.BAD_REQUEST, {"error": "bad Content-Length"})
                return
            try:
                body = json.loads(self.rfile.read(length))
                action, address, rate, text = body["action"], body.get("address"), body.get("rate"), body.get("text")
            except (ValueError, KeyError, TypeError, AttributeError):
                self.send_json(HTTPStatus.BAD_REQUEST, {"error": 'send {"action": ...}'})
                return
            try:
                state = live.control(action, address, rate, text)
            except ControlError as error:
                self.send_json(HTTPStatus.CONFLICT, {"error": str(error)})
            except (SessionError, SetupError, rsp.RspError, OSError) as error:
                self.send_json(HTTPStatus.INTERNAL_SERVER_ERROR, {"error": str(error)})
            except Exception as error:  # noqa: BLE001 - a bug; Live has cleaned up, tell the page
                self.send_json(HTTPStatus.INTERNAL_SERVER_ERROR, {"error": repr(error)})
            else:
                self.send_json(HTTPStatus.OK, {"ok": True, "state": state})

    return Handler


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kernel", nargs="?", default=str(elfinfo.DEFAULT_KERNEL))
    parser.add_argument("--port", type=int, default=DEFAULT_PORT, help="0: any free port")
    parser.add_argument("--token", action="store_true",
                        help="require the random token in the URL (off by default during development)")
    parser.add_argument("--trace", default=str(build_page.DEFAULT_TRACE), help="recorded boot to include")
    parser.add_argument("--disk", default=str(ext2info.DEFAULT_IMAGE), help="ext2 image for the /fs page")
    args = parser.parse_args()

    kernel = Path(args.kernel)
    if not kernel.is_file():
        print(f"server.py: no kernel at {kernel} (run cargo build)", file=sys.stderr)
        return 2
    facts = FactsCache(kernel)
    live = Live(kernel, facts=facts.get)
    closing = threading.Event()
    token = secrets.token_urlsafe(16) if args.token else None
    try:
        server = ThreadingHTTPServer(("127.0.0.1", args.port),
                                     make_handler(live, PageCache(kernel, Path(args.trace), facts), closing, token,
                                                  fs_page.FsPageCache(Path(args.disk))))
    except OSError as error:
        print(f"server.py: cannot listen on 127.0.0.1:{args.port}: {error}", file=sys.stderr)
        return 2
    server.daemon_threads = True

    def on_sigterm(signum, frame):
        raise KeyboardInterrupt
    signal.signal(signal.SIGTERM, on_sigterm)
    url = f"http://127.0.0.1:{server.server_address[1]}/" + (f"?token={token}" if token else "")
    note = "" if token else ", no token: any local user can use it"
    print(f"{url}  (Ctrl+C stops QEMU and the server{note})", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        closing.set()
        live.shutdown()
        server.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
