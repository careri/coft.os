// Live control of a real QEMU, when the page is served by tools/viz/server.py (LIVE is true).
// Buttons POST to /api/control; the state after every change arrives over /api/events (SSE).
// Uses helpers from boot.js (el, hex, followPc, renderVga, functionsByAddress, ...). Sets
// liveRunTo and liveCanRunTo for the "Run to this function" button in the disassembly panel.
"use strict";

function initLive() {
  if (!LIVE) return;
  const section = document.getElementById("live");
  section.hidden = false;

  const buttons = {};
  const rate = document.getElementById("live-rate");
  const rateValue = document.getElementById("live-rate-value");
  const animateHint = document.getElementById("live-animate-hint");
  // Button -> what it sends. Run to `_start` is run_to at the kernel's entry point.
  const requests = {
    start: () => ({action: "start"}), run: () => ({action: "run"}), pause: () => ({action: "pause"}),
    step: () => ({action: "step"}), step_over: () => ({action: "step_over"}),
    step_out: () => ({action: "step_out"}),
    run_to_start: () => ({action: "run_to", address: FACTS.kernel.entry}),
    animate: () => ({action: "animate", rate: Number(rate.value)}),
    reset: () => ({action: "reset"}), stop: () => ({action: "stop"}),
  };
  for (const name of Object.keys(requests)) {
    buttons[name] = document.getElementById("live-" + name);
    buttons[name].addEventListener("click", () => control(requests[name]()));
  }
  // Which buttons fit each state; the server checks again.
  const allowed = {
    stopped: ["start"], exited: ["start"],
    paused: ["run", "step", "step_over", "step_out", "run_to_start", "animate", "reset", "stop"],
    running: ["pause", "reset", "stop"],
    animating: ["pause", "reset", "stop"],
  };
  rate.addEventListener("input", () => { rateValue.textContent = rate.value + "/s"; });
  // While animating, a new rate applies at once.
  rate.addEventListener("change", () => {
    if (last.status === "animating") control({action: "animate", rate: Number(rate.value)});
  });
  let rateFromServer = false;  // the slider takes the server's rate once, then it is the user's
  const status = document.getElementById("live-status");
  const noteLine = document.getElementById("live-note");
  // The status row: label/value pairs.
  function showStatus(fields) {
    status.replaceChildren(...fields.map(([name, value]) => el("div", {}, el("dt", {}, name), el("dd", {}, value))));
  }
  const error = document.getElementById("live-error");
  const marker = el("div", {class: "pc-marker live"});
  marker.hidden = true;
  document.getElementById("sections").append(marker);
  const {start: kStart, end: kEnd} = highRange();  // the sections bar
  let busy = false;
  let last = {status: "stopped"};

  async function control(request) {
    busy = true;
    render(last);
    error.textContent = "";
    try {
      const response = await fetch("/api/control", {
        method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify(request),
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

  // COM1 input: a line and Enter ("\r", as a terminal sends it), Ctrl+C (byte 0x03) or Ctrl+T
  // (0x14: the kernel prints its process view).
  const typeForm = document.getElementById("live-type");
  const typeText = document.getElementById("live-type-text");
  const typeControls = [typeText, document.getElementById("live-type-send"), document.getElementById("live-type-ctrl-c"),
                        document.getElementById("live-type-ctrl-t")];
  typeForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    const line = typeText.value;
    typeText.value = "";
    await control({action: "type", text: line + "\r"});
    typeText.focus();
  });
  document.getElementById("live-type-ctrl-c").addEventListener("click", () => control({action: "type", text: "\x03"}));
  document.getElementById("live-type-ctrl-t").addEventListener("click", () => control({action: "type", text: "\x14"}));

  // The Tasks panel (tasks.js): rows marked against the last view shown.
  let shownTasks = null;
  function renderTasks(state) {
    document.getElementById("live-tasks-note").textContent = state.tasks_note ? "· " + state.tasks_note : "";
    const table = document.getElementById("live-tasks");
    if (!state.tasks) { table.replaceChildren(); shownTasks = null; return; }
    const header = el("tr", {}, ...TASK_COLUMNS.map((column) => el("th", {}, column)));
    const rows = taskRows(state.tasks, shownTasks).map((row) =>
      el("tr", {class: row.classes.join(" ")}, ...row.cells.map((cell) => el("td", {}, cell))));
    table.replaceChildren(header, ...rows);
    shownTasks = state.tasks;
  }

  liveRunTo = (address) => control({action: "run_to", address});
  liveCanRunTo = () => !busy && last.status === "paused";

  function render(state) {
    last = state;
    for (const [name, button] of Object.entries(buttons)) {
      button.disabled = busy || !(allowed[state.status] || []).includes(name);
    }
    rate.disabled = busy || !["paused", "animating"].includes(state.status);
    // Typing needs a QEMU; not `busy`, so the field keeps its focus between lines.
    for (const c of typeControls) c.disabled = !["paused", "running", "animating"].includes(state.status);
    if (state.rate && !rateFromServer) {
      rate.value = state.rate;
      rateValue.textContent = state.rate + "/s";
      rateFromServer = true;
    }
    // From the firmware, Animate would take hours to reach the kernel (review finding 4).
    const outside = !inKernel(state.pc);
    animateHint.hidden = !(state.status === "paused" && outside);
    document.querySelectorAll(".run-to-fn").forEach((b) => { b.disabled = !liveCanRunTo(); });
    // While running the server samples the target once a second (halt check).
    const sampled = state.status === "running" && state.sampled_at;
    let qemu = state.status;
    if (state.status === "paused" && state.stop) qemu += ` (${state.stop})`;
    if (state.status === "animating") qemu += ` at ${state.rate}/s`;
    const fields = [["QEMU", qemu]];
    if (state.registers) fields.push(["CPU", state.halted ? "halted (hlt)" : "executing"]);
    if (sampled) fields.push(["Refreshed", new Date(state.sampled_at * 1000).toLocaleTimeString()]);
    showStatus(fields);
    // Notes, each on its own line under the fields.
    const notes = [];
    // The running QEMU loaded the kernel as it was at Start; the page follows the file on disk.
    if (state.kernel_sha256 && state.kernel_sha256 !== FACTS.kernel.sha256) {
      notes.push("kernel changed since Start: Reset to load it");
    }
    if (state.warning) notes.push(state.warning);
    if (state.note) notes.push(state.note);
    noteLine.replaceChildren(...notes.map((n) => el("div", {}, "note: " + n)));
    noteLine.hidden = notes.length === 0;

    // The details box shows register values only while paused: they are the values before the
    // instruction at the PC runs. While running they are from the last stop.
    liveState = state.status === "paused" ? state : null;
    const body = document.getElementById("live-body");
    body.hidden = !state.registers;
    // Registers, stack and screen: greyed while they are from the last stop. While running they
    // come from the latest sample (at most a second old), so they stay bright.
    body.classList.toggle("stale", state.status !== "paused" && !sampled);
    body.title = state.status === "paused" ? "" : sampled ? "sampled while running, once a second"
                                                         : "values from the last stop";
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
    renderTasks(state);
    document.getElementById("live-com1").textContent = state.com1;
    const onBar = state.pc >= kStart && state.pc < kEnd;
    marker.hidden = !onBar;
    if (onBar) marker.style.left = `${100 * (state.pc - kStart) / (kEnd - kStart)}%`;
  }

  // EventSource reconnects by itself after a server restart or a network error.
  const events = new EventSource("/api/events");
  events.onmessage = (event) => render(JSON.parse(event.data));
  events.onerror = () => { showStatus([["QEMU", "server not reachable, retrying…"]]); };
  render(last);
}

initLive();
