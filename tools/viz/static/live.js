// Live control of a real QEMU, when the page is served by tools/viz/server.py (LIVE is true).
// Buttons POST to /api/control; the state after every change arrives over /api/events (SSE).
// Uses helpers from boot.js (el, hex, followPc, renderVga, functionsByAddress, ...).
"use strict";

function initLive() {
  if (!LIVE) return;
  const section = document.getElementById("live");
  section.hidden = false;

  const buttons = {};
  for (const action of ["start", "run", "pause", "step", "reset", "stop"]) {
    buttons[action] = document.getElementById("live-" + action);
    buttons[action].addEventListener("click", () => control(action));
  }
  // Which actions fit each state; the server checks again.
  const allowed = {
    stopped: ["start"], exited: ["start"],
    paused: ["run", "step", "reset", "stop"],
    running: ["pause", "reset", "stop"],
  };
  const status = document.getElementById("live-status");
  const error = document.getElementById("live-error");
  const marker = el("div", {class: "pc-marker live"});
  marker.hidden = true;
  document.getElementById("sections").append(marker);
  const {start: kStart, end: kEnd} = FACTS.kernel_range;
  let busy = false;
  let last = {status: "stopped"};

  async function control(action) {
    busy = true;
    render(last);
    error.textContent = "";
    try {
      const response = await fetch("/api/control", {
        method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify({action}),
      });
      const reply = await response.json();
      if (!response.ok) error.textContent = reply.error || response.statusText;
    } catch (e) {
      error.textContent = "server not reachable: " + e.message;
    } finally {
      busy = false;
      render(last);
    }
  }

  // A name for an address outside the kernel's functions: the memory region it is in.
  function regionOf(address) {
    const r = FACTS.regions.find((r) => r.start <= address && address <= r.end);
    return r ? r.name : "";
  }

  function render(state) {
    last = state;
    for (const [action, button] of Object.entries(buttons)) {
      button.disabled = busy || !(allowed[state.status] || []).includes(action);
    }
    const parts = [state.status];
    if (state.status === "paused" && state.stop) parts.push(`(${state.stop})`);
    if (state.halted) parts.push("· CPU halted (hlt)");
    // The running QEMU loaded the kernel as it was at Start; the page follows the file on disk.
    if (state.kernel_sha256 && state.kernel_sha256 !== FACTS.kernel.sha256) {
      parts.push("· kernel changed since Start: Reset to load it");
    }
    if (state.warning) parts.push("· " + state.warning);
    status.textContent = "QEMU: " + parts.join(" ") + (state.note ? " · " + state.note : "");

    // The details box shows register values only while paused: they are the values before the
    // instruction at the PC runs. While running they are from the last stop.
    liveState = state.status === "paused" ? state : null;
    const body = document.getElementById("live-body");
    body.hidden = !state.registers;
    // Registers, stack and screen are from the last stop: greyed while not paused.
    body.classList.toggle("stale", state.status !== "paused");
    body.title = state.status === "paused" ? "" : "values from the last stop";
    if (!state.registers) { marker.hidden = true; return; }
    const r = state.registers, seg = state.segments;
    const protectedMode = (state.cr0 & 1) === 1;
    const fn = followPc(state.pc);
    const where = fn ? `${fn.name}${state.pc !== fn.address ? "+0x" + (state.pc - fn.address).toString(16) : ""}`
                     : regionOf(state.pc);
    document.getElementById("live-position").textContent =
      `PC ${hex(state.pc)} (CS:EIP ${hex(seg.cs.selector, 4)}:${hex(r.eip)}) · ` +
      `${protectedMode ? "protected" : "real"} mode · ${where}`;

    const regs = document.getElementById("live-registers");
    regs.replaceChildren();
    const row = (...cells) => regs.append(el("tr", {}, ...cells.map((c) => el("td", {class: "mono"}, c))));
    for (const names of [["eax", "ebx", "ecx", "edx"], ["esi", "edi", "ebp", "esp"]]) {
      row(...names.flatMap((n) => [n.toUpperCase(), hex(r[n])]));
    }
    row("EIP", hex(r.eip), "EFLAGS", hex(r.eflags), "CR0", hex(state.cr0), "HLT", state.halted ? "1" : "0");
    for (const names of [["cs", "ds", "ss"], ["es", "fs", "gs"]]) {
      row(...names.flatMap((n) => [n.toUpperCase(), `${hex(seg[n].selector, 4)} base ${hex(seg[n].base)}`]), "", "");
    }

    const stack = document.getElementById("live-stack");
    stack.replaceChildren(...state.stack.map((w) => el("li", {class: "mono"},
      `${hex(w.address)}: ${w.value === undefined || w.value === null ? "?" : hex(w.value)}`,
      w.value !== null && functionOfInstruction.has(w.value)
        ? el("span", {class: "muted"}, "  → code in " + functionsByAddress.get(functionOfInstruction.get(w.value)).name)
        : null)));

    renderVga(document.getElementById("live-vga"), state.vga);
    document.getElementById("live-com1").textContent = state.com1;
    const inKernel = state.pc >= kStart && state.pc < kEnd;
    marker.hidden = !inKernel;
    if (inKernel) marker.style.left = `${100 * (state.pc - kStart) / (kEnd - kStart)}%`;
  }

  // EventSource reconnects by itself after a server restart or a network error.
  const events = new EventSource("/api/events");
  events.onmessage = (event) => render(JSON.parse(event.data));
  events.onerror = () => { status.textContent = "QEMU: server not reachable, retrying…"; };
  render(last);
}

initLive();
