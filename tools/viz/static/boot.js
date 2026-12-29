// Start page of the boot visualiser. FACTS is the JSON from tools/viz/elfinfo.py,
// put into the page by tools/viz/build_page.py. No libraries, no network.
"use strict";

const KiB = 1024, MiB = 1024 * KiB;

function hex(n, width = 8) {
  return "0x" + n.toString(16).toUpperCase().padStart(width, "0");
}

function sizeText(bytes) {
  if (bytes >= MiB && bytes % MiB === 0) return bytes / MiB + " MiB";
  if (bytes >= MiB) return (bytes / MiB).toFixed(1) + " MiB";
  if (bytes >= KiB) return (bytes / KiB).toFixed(bytes % KiB ? 1 : 0) + " KiB";
  return bytes + " B";
}

// el("td", {class: "addr"}, "text", childNode, ...): text always goes in as text, never as HTML,
// because symbol names hold '<' and '>'.
function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (key === "class") node.className = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value);
  }
  for (const child of children) {
    if (child === null || child === undefined) continue;
    node.append(child instanceof Node ? child : String(child));
  }
  return node;
}

// Functions are keyed by address: names repeat, because objdump -C drops the hash that tells two
// instances of a generic function apart.
const functionsByAddress = new Map(FACTS.functions.map((fn) => [fn.address, fn]));
const CRATE_PREFIX = FACTS.kernel.crate + "::";
const isOurs = (fn) => fn.address === FACTS.kernel.entry || fn.name.includes(CRATE_PREFIX);
const indirectCalls = (fn) => fn.instructions.filter((ins) => ins.indirect).length;

// The function a call or tail jump goes to, or null (local jump, indirect call, not a function).
function calleeOf(fn, ins) {
  if (ins.target === undefined) return null;
  const start = ins.target - ins.target_offset;
  if (!functionsByAddress.has(start)) return null;
  if (ins.kind === "call") return start;
  if (ins.kind === "jmp" && ins.target_offset === 0 && start !== fn.address) return start;
  return null;
}

// Every direct caller of each function, over the whole image (not only what the entry reaches).
const callers = new Map();
for (const fn of FACTS.functions) {
  for (const ins of fn.instructions) {
    const callee = calleeOf(fn, ins);
    if (callee === null) continue;
    if (!callers.has(callee)) callers.set(callee, new Set());
    callers.get(callee).add(fn.address);
  }
}

// --------------------------------------------------------------------------------------- header

function renderHeader() {
  const k = FACTS.kernel;
  const parts = [k.path, k.profile + " build"];
  // The repository's HEAD when the page was built; the ELF does not record its own commit.
  if (k.commit) parts.push("repo HEAD " + k.commit);
  parts.push("entry " + hex(k.entry) + (functionsByAddress.get(k.entry) ? " (" + functionsByAddress.get(k.entry).name + ")" : ""));
  document.getElementById("kernel-line").textContent = parts.join(" · ");
}

// ---------------------------------------------------------------------------------- boot phases

function renderPhases() {
  const list = document.getElementById("phases");
  const counts = FACTS.boot_phases.map((p) => p.instructions || 0);
  const top = Math.log10(Math.max(...counts, 10));
  for (const phase of FACTS.boot_phases) {
    // The kernel's count comes from the recording, when the page has one.
    const recorded = phase.name === "Kernel" && typeof TRACE !== "undefined" && TRACE;
    const n = recorded ? TRACE.instructions : phase.instructions;
    const width = n ? (100 * Math.log10(n) / top) : 0;
    list.append(el("li", {class: phase.name === "Kernel" ? "kernel" : ""},
      el("div", {class: "name"}, phase.name),
      el("div", {class: "where"}, phase.where),
      el("div", {class: "count"}, n ? n.toLocaleString("en") + " instructions" + (recorded ? " (recorded)" : "") : "not measured yet"),
      el("div", {class: "bar"}, el("span", {style: `width:${width}%`})),
      el("div", {class: "about"}, phase.about)));
  }
}

// ------------------------------------------------------------------------------- physical map

function renderRegions() {
  // Physical: the image as the loader put it (the high sections load right after .boot).
  const range = FACTS.kernel_image;
  const rows = FACTS.regions.map((r) => ({...r}));
  if (range.start !== null && range.end !== null) {
    rows.push({name: "Kernel image", start: range.start, end: range.end - 1, kind: "kernel",
               about: "Our ELF, loaded here by the Multiboot loader (sections on the right)"});
  }
  rows.sort((a, b) => a.start - b.start);

  const table = document.getElementById("regions");
  table.append(el("tr", {}, el("th", {}, "Start"), el("th", {}, "End"), el("th", {}, "Size"), el("th", {}, "What")));
  let next = 0, afterKernel = false;
  for (const row of rows) {
    if (row.start > next && afterKernel) {
      // The ELF does not know the RAM size: that is QEMU's -m (run.py gives 32 MiB).
      table.append(el("tr", {class: "gap"},
        el("td", {class: "addr"}, hex(next)), el("td", {class: "addr"}, "top of RAM"), el("td", {class: "size"}, "-m"),
        el("td", {}, "Free RAM", el("div", {class: "about"}, "Above the kernel up to QEMU's -m size; SeaBIOS keeps a copy of itself at the top"))));
      table.append(el("tr", {class: "gap"},
        el("td", {class: "addr"}, "top of RAM"), el("td", {class: "addr"}, hex(row.start - 1)), el("td", {class: "size"}, ""),
        el("td", {}, "No RAM", el("div", {class: "about"}, "Only PCI device memory, where the BIOS placed it"))));
    } else if (row.start > next) {
      table.append(regionRow({name: "Gap", start: next, end: row.start - 1, kind: "gap", about: "Nothing here"}));
    }
    afterKernel = false;
    table.append(regionRow(row));
    next = row.end + 1;
    afterKernel = row.kind === "kernel";
  }
}

function regionRow(r) {
  return el("tr", {class: r.kind},
    el("td", {class: "addr"}, hex(r.start)),
    el("td", {class: "addr"}, hex(r.end)),
    el("td", {class: "size"}, sizeText(r.end - r.start + 1)),
    el("td", {}, r.name, el("div", {class: "about"}, r.about)));
}

// ---------------------------------------------------------------------------------- kernel map

function sectionClass(section) {
  if (section.name === ".multiboot") return "sec-hdr";
  if (section.flags.includes("X")) return "sec-code";
  if (section.name.startsWith(".bss")) return "sec-bss";
  if (section.flags.includes("W")) return "sec-data";
  return "sec-rodata";
}

/** The kernel's high (virtual) range: the last of FACTS.kernel_ranges. */
function highRange() {
  return FACTS.kernel_ranges[FACTS.kernel_ranges.length - 1];
}

/** Whether a PC lies in the kernel: its low boot part or its high part. */
function inKernel(pc) {
  return pc !== undefined && FACTS.kernel_ranges.some((r) => pc >= r.start && pc < r.end);
}

function renderSections() {
  const bar = document.getElementById("sections");
  // The high part (virtual) only: the low .multiboot and .boot (about 100 bytes, physical) would
  // stretch the bar over 3 GiB.
  const {start, end} = highRange();
  const total = end - start;
  const sections = FACTS.sections.filter((s) => s.vma >= start && s.vma < end).sort((a, b) => a.vma - b.vma);
  let at = start;
  const legend = el("div", {class: "legend"});
  for (const s of sections) {
    if (s.vma > at) bar.append(el("div", {class: "sec gap", style: `flex:${s.vma - at} 0 0`,
                                         title: `${sizeText(s.vma - at)} alignment padding`}));
    const box = el("div", {class: "sec " + sectionClass(s), style: `flex:${s.size} 0 0`,
                           title: `${s.name} ${hex(s.vma)} ${sizeText(s.size)}`}, s.name);
    box.addEventListener("click", () => {
      bar.querySelectorAll(".selected").forEach((n) => n.classList.remove("selected"));
      box.classList.add("selected");
      showSymbols(s);
    });
    bar.append(box);
    legend.append(el("div", {}, el("span", {}, s.name), " ", hex(s.vma), " · ", sizeText(s.size),
                     s.lma !== s.vma ? ` · loaded at ${hex(s.lma)}` : ""));
    at = s.vma + s.size;
  }
  if (end > at) bar.append(el("div", {class: "sec gap", style: `flex:${end - at} 0 0`}));
  bar.after(legend);
  legend.prepend(el("div", {}, `${hex(start)}–${hex(end)}, ${sizeText(total)} in all`));
}

function showSymbols(section) {
  const box = document.getElementById("symbols");
  box.replaceChildren();
  box.classList.add("open");
  const inside = FACTS.symbols.filter((s) => s.address >= section.vma && s.address < section.vma + section.size);
  const largest = Math.max(1, ...inside.map((s) => s.size || 0));
  const table = el("table");
  for (const s of inside) {
    const fn = s.kind === "function" ? functionsByAddress.get(s.address) : null;
    const name = fn ? el("a", {onclick: () => showFunction(fn.address, {reveal: true})}, s.name) : s.name;
    table.append(el("tr", {},
      el("td", {class: "mono"}, hex(s.address)),
      el("td", {class: "mono", style: "text-align:right"}, s.size ? sizeText(s.size) : ""),
      el("td", {style: "width:60px"}, el("div", {class: "sizebar", style: `width:${100 * (s.size || 0) / largest}%`})),
      el("td", {class: "name mono"}, name)));
  }
  box.append(inside.length ? table : el("p", {class: "muted", style: "padding:6px"}, "No symbols."));
}

function renderMultiboot() {
  const m = FACTS.multiboot;
  const box = document.getElementById("multiboot");
  if (!m) { box.textContent = "No Multiboot header found."; return; }
  const flags = Object.entries(m.flag_bits).filter(([, on]) => on).map(([name]) => name.replaceAll("_", " "));
  const table = el("table");
  for (const [label, value] of [
    ["Multiboot header", `${hex(m.address)} (file offset ${hex(m.file_offset, 1)})${m.valid ? "" : " — INVALID"}`],
    ["magic", hex(m.magic)],
    ["flags", `${hex(m.flags, 1)}: ${flags.join(", ") || "none"}`],
    ["checksum", hex(m.checksum)],
  ]) table.append(el("tr", {}, el("td", {class: "muted"}, label), el("td", {class: "mono"}, value)));
  box.append(table);
}

// ----------------------------------------------------------------------------------- call tree

// Keys are addresses (strings in JSON; graph[number] finds them), values are callee addresses.
const graph = FACTS.call_graph;
const ENTRY = FACTS.kernel.entry;

// Functions that are ours, make an indirect call (which may reach ours), or reach one of those.
// They stay visible when library branches are hidden. One reverse breadth-first search.
const keep = (() => {
  const reverse = new Map();
  for (const [caller, callees] of Object.entries(graph)) {
    for (const callee of callees) {
      if (!reverse.has(callee)) reverse.set(callee, []);
      reverse.get(callee).push(Number(caller));
    }
  }
  const seen = new Set();
  const queue = [];
  for (const key of Object.keys(graph)) {
    const fn = functionsByAddress.get(Number(key));
    if (fn && (isOurs(fn) || indirectCalls(fn))) { seen.add(fn.address); queue.push(fn.address); }
  }
  for (let i = 0; i < queue.length; i++) {
    for (const caller of reverse.get(queue[i]) || []) {
      if (!seen.has(caller)) { seen.add(caller); queue.push(caller); }
    }
  }
  return seen;
})();

const firstNode = new Map();  // function address -> its <li> where it is drawn in full
let homeParent = new Map();   // function address -> the caller under which it is drawn in full

function visibleCallees(address, hideLibrary) {
  return (graph[address] || []).filter((c) => c !== address && (!hideLibrary || keep.has(c)));
}

// Breadth first, so each function is drawn in full at its shallowest place in the tree.
function homeParents(hideLibrary) {
  const home = new Map([[ENTRY, null]]);
  const queue = [ENTRY];
  for (let i = 0; i < queue.length; i++) {
    for (const callee of visibleCallees(queue[i], hideLibrary)) {
      if (!home.has(callee)) { home.set(callee, queue[i]); queue.push(callee); }
    }
  }
  return home;
}

function renderTree() {
  const tree = document.getElementById("tree");
  const hideLibrary = document.getElementById("hide-core").checked;
  firstNode.clear();
  homeParent = homeParents(hideLibrary);
  const root = el("ul");
  root.append(treeNode(ENTRY, null, 0, hideLibrary));
  tree.replaceChildren(root);
}

function treeNode(address, parent, depth, hideLibrary) {
  const fn = functionsByAddress.get(address);
  const label = el("span", {class: "fn " + (isOurs(fn) ? "kernel-fn" : "lib"), "data-address": address,
                            onclick: () => showFunction(address)}, fn.name);
  const meta = el("span", {class: "meta"}, `${hex(fn.address)} · ${fn.instructions.length} ins`);
  const li = el("li");
  if (firstNode.has(address) || homeParent.get(address) !== parent) {
    li.append(el("span", {class: "toggle"}, ""), label,
              el("span", {class: "seen", onclick: () => reveal(address)}, "↗ in full elsewhere"));
    return li;
  }
  firstNode.set(address, li);
  const children = visibleCallees(address, hideLibrary).map((c) => treeNode(c, address, depth + 1, hideLibrary));
  const indirect = indirectCalls(fn);
  if (indirect) {
    children.push(el("li", {class: "indirect"}, el("span", {class: "toggle"}, ""),
      `⤳ ${indirect} indirect call${indirect > 1 ? "s" : ""}: target known only at run time`));
  }
  const toggle = el("span", {class: "toggle"}, children.length ? "▾" : "");
  li.append(toggle, label, meta);
  if (children.length) {
    toggle.addEventListener("click", () => setCollapsed(li, !li.classList.contains("collapsed")));
    li.append(el("ul", {}, ...children));
    if (depth >= 2) setCollapsed(li, true);
  }
  if ((graph[address] || []).includes(address)) meta.append(" · calls itself");
  return li;
}

function setCollapsed(li, collapsed) {
  li.classList.toggle("collapsed", collapsed);
  const toggle = li.querySelector(":scope > .toggle");
  if (toggle && toggle.textContent) toggle.textContent = collapsed ? "▸" : "▾";
}

// Open every ancestor of the function's full node and scroll to it. False if it is not in the tree.
function reveal(address) {
  const li = firstNode.get(address);
  if (!li) return false;
  for (let node = li.parentElement; node && node.id !== "tree"; node = node.parentElement) {
    if (node.tagName === "LI") setCollapsed(node, false);
  }
  const label = li.querySelector(":scope > .fn");
  label.scrollIntoView({block: "center", behavior: "smooth"});
  label.classList.add("hit");
  setTimeout(() => label.classList.remove("hit"), 1500);
  return true;
}

// ---------------------------------------------------------------------------------- disassembly

let shownFunction = null;      // address of the function in the disassembly panel
const shownRows = new Map();   // instruction address -> its <tr> in the panel

// Mark one instruction in the panel (the replay's current PC, or a jump target).
function markInstruction(address, scroll = true) {
  document.querySelectorAll("#disasm tr.here").forEach((row) => row.classList.remove("here"));
  const row = shownRows.get(address);
  if (!row) return;
  row.classList.add("here");
  if (scroll) scrollPanelTo(row);
}

// Scroll only the panel, never the window: scrollIntoView would also move the page, which in the
// one-column layout takes the replay's timeline off screen on every step.
function scrollPanelTo(row) {
  // Screen rectangles have one reference; a row's offsetTop is relative to its table instead.
  const panel = document.getElementById("disasm");
  const p = panel.getBoundingClientRect(), r = row.getBoundingClientRect();
  if (r.top < p.top) panel.scrollTop -= p.top - r.top;
  else if (r.bottom > p.bottom) panel.scrollTop += r.bottom - p.bottom;
}

// The function an instruction address belongs to (only exact instruction starts).
const functionOfInstruction = new Map();
for (const fn of FACTS.functions) for (const ins of fn.instructions) functionOfInstruction.set(ins.address, fn.address);

// Follow a PC (replay cursor or live CPU) in the rest of the page: the disassembly shows its
// function with the instruction marked, and the call tree marks the function. Returns the
// function, or undefined for a PC outside the kernel's instructions.
function followPc(pc) {
  currentPc = pc;
  const fnAddress = functionOfInstruction.get(pc);
  if (fnAddress === undefined) {
    // Outside the kernel (firmware): a following box would show the old row with old values.
    if (details && details.follow) { removeDetailsRow(); details = {...details, row: null}; }
    return undefined;
  }
  if (shownFunction !== fnAddress) showFunction(fnAddress, {highlight: pc});
  else markInstruction(pc);
  if (details && details.follow) {
    openDetails(pc, {follow: true, scroll: false});
    // The box under the row: its bottom into view, then the row's top (the row wins when the box
    // is higher than the panel).
    if (details.row) { scrollPanelTo(details.row); scrollPanelTo(shownRows.get(pc)); }
  }
  document.querySelectorAll(".tree .fn.current").forEach((n) => n.classList.remove("current"));
  document.querySelectorAll(`.tree .fn[data-address="${fnAddress}"]`).forEach((n) => n.classList.add("current"));
  return functionsByAddress.get(fnAddress);
}

// ------------------------------------------------------------------------- instruction details

// The details box under a clicked row (isa.js explains the instruction). One at a time.
// follow: opened on the PC row; it then moves with the PC (replay steps, live steps). Else it
// stays on its row until the panel shows another function.
let currentPc = null;           // the last PC given to followPc (replay cursor or live CPU)
// Live values belong to the live CPU's PC (liveState.pc), never to the replay cursor.
let details = null;             // {address, follow, row}
let liveState = null;           // set by live.js: the state while QEMU is paused, else null
let liveRunTo = null;           // set by live.js: run the live QEMU to an address
let liveCanRunTo = () => false; // set by live.js: true while QEMU is paused

const symbolsByAddress = [...FACTS.symbols].sort((a, b) => a.address - b.address);

// "kernel::vga::WRITER + 0x4" for an address inside a symbol, else null.
function symbolAt(address) {
  let lo = 0, hi = symbolsByAddress.length - 1, found = null;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (symbolsByAddress[mid].address <= address) { found = symbolsByAddress[mid]; lo = mid + 1; }
    else hi = mid - 1;
  }
  if (!found || address >= found.address + Math.max(found.size, 1)) return null;
  return found.name + (address > found.address ? " + 0x" + (address - found.address).toString(16) : "");
}

// Text with `code` spans, as text nodes only (the tables are data, never HTML).
function richText(text) {
  return text.split(/`([^`]+)`/).map((part, i) => (i % 2 ? el("code", {}, part) : part));
}

function removeDetailsRow() {
  if (details && details.row) details.row.remove();
  document.querySelectorAll("#disasm tr.open").forEach((r) => r.classList.remove("open"));
}

function closeDetails() {
  removeDetailsRow();
  details = null;
}

function openDetails(address, {follow = false, scroll = true} = {}) {
  removeDetailsRow();
  const row = shownRows.get(address);
  const fn = functionsByAddress.get(shownFunction);
  const ins = fn && fn.instructions.find((i) => i.address === address);
  if (!row || !ins) { details = follow ? {address, follow, row: null} : null; return; }
  const parts = isaExplain(ins, fn, {sections: FACTS.sections, symbolAt,
                                     live: liveState && address === liveState.pc ? liveState : null});
  const box = el("div", {class: "ins-details"});
  const section = (title, ...content) => box.append(el("h4", {}, title), ...content);
  const list = (lines) => el("ul", {}, ...lines.map((line) => el("li", {}, ...richText(line))));
  if (parts.instruction) {
    const i = parts.instruction;
    box.append(el("p", {class: "ins-title"}, el("b", {}, i.mnemonic), i.name !== i.mnemonic ? ` — ${i.name}` : ""));
    box.append(el("p", {}, ...richText(i.does)));
    if (i.prefix) box.append(el("p", {}, ...richText(i.prefix)));
    if (i.note) box.append(el("p", {class: "ins-note"}, ...richText(i.note)));
  }
  if (parts.instance) section("This instruction", el("p", {}, parts.instance));
  if (parts.problem) box.append(el("p", {class: "error"}, parts.problem));
  section("Address", list(parts.address));
  if (parts.bytes) section("Machine code", el("p", {class: "mono"}, parts.bytes));
  if (parts.operands && parts.operands.length) section("Operands", list(parts.operands));
  if (parts.flags) section("Flags", list(parts.flags));
  if (parts.flow) section("Control flow", el("p", {}, parts.flow));
  if (parts.live) section("Before this instruction runs", list(parts.live.length ? parts.live : ["This instruction uses no registers."]));
  else if (follow && LIVE && !liveState) {
    box.append(el("p", {class: "muted"}, "Live values show here while QEMU is paused."));
  }
  // Long symbol rows make the table wider than the panel: the CSS keeps the box to the panel's
  // width (a container query, so it follows a resize), stuck to its left edge.
  const detailsRow = el("tr", {class: "details"}, el("td", {colspan: "2"}, box));
  row.after(detailsRow);
  row.classList.add("open");
  details = {address, follow, row: detailsRow};
  if (scroll) scrollPanelTo(detailsRow);
}

// A click on the address cell or the row background; a link in the row still navigates.
function toggleDetails(address) {
  if (details && details.address === address && details.row) { closeDetails(); return; }
  openDetails(address, {follow: address === currentPc});
}

// ------------------------------------------------------------------------------------- screens

const CGA = ["#000000", "#0000aa", "#00aa00", "#00aaaa", "#aa0000", "#aa00aa", "#aa5500", "#aaaaaa",
             "#555555", "#5555ff", "#55ff55", "#55ffff", "#ff5555", "#ff55ff", "#ffff55", "#ffffff"];

// 80×25 VGA text cells (character + attribute << 8) into a container, in CGA colours.
function renderVga(container, cells) {
  container.replaceChildren();
  for (let row = 0; row < 25; row++) {
    const line = el("div");
    for (let col = 0; col < 80; col++) {
      const cell = cells[row * 80 + col] || 0;
      const code = cell & 0xff;
      const attr = cell >> 8;
      const ch = code >= 0x20 && code < 0x7f ? String.fromCharCode(code) : (code ? "·" : " ");
      line.append(el("span", {style: `color:${CGA[attr & 15]};background:${CGA[(attr >> 4) & 7]}`}, ch));
    }
    container.append(line);
  }
}

function showFunction(address, {reveal: doReveal = false, highlight = null} = {}) {
  const fn = functionsByAddress.get(address);
  const panel = document.getElementById("disasm");
  panel.replaceChildren();
  shownFunction = address;
  shownRows.clear();
  document.querySelectorAll(".tree .fn.current").forEach((n) => n.classList.remove("current"));
  document.querySelectorAll(`.tree .fn[data-address="${address}"]`).forEach((n) => n.classList.add("current"));
  if (doReveal) reveal(address);
  if (!fn) { panel.append(el("p", {class: "muted"}, `No function at ${hex(address)}.`)); return; }

  const last = fn.instructions[fn.instructions.length - 1];
  const bytes = last ? last.address + last.length - fn.address : 0;
  panel.append(el("h3", {}, fn.name),
               el("p", {class: "muted"}, `${hex(fn.address)} · ${fn.instructions.length} instructions · ${bytes} bytes`));
  if (LIVE) {
    const button = el("button", {class: "run-to-fn", title: "Live QEMU: run until this function is entered (when paused)",
                                 onclick: () => liveRunTo && liveRunTo(fn.address)}, "Run to this function");
    button.disabled = !liveCanRunTo();
    panel.append(button);
  }
  const from = [...(callers.get(fn.address) || [])].map((a) => functionsByAddress.get(a))
    .sort((a, b) => a.name.localeCompare(b.name));
  if (from.length) {
    const box = el("div", {class: "callers"}, el("span", {class: "muted"}, `Called from (${from.length}):`));
    for (const caller of from) box.append(el("a", {onclick: () => showFunction(caller.address, {reveal: true})}, caller.name));
    panel.append(box);
  }
  const table = el("table");
  const previous = details;
  details = null;
  for (const ins of fn.instructions) {
    let text = ins.text;
    const start = ins.target === undefined ? null : ins.target - ins.target_offset;
    if (start !== null && functionsByAddress.has(start)) {
      text = el("a", {onclick: () => showFunction(start, {reveal: true, highlight: ins.target})}, ins.text);
      if (start === fn.address) text.title = "jump within this function";
    } else if (ins.indirect) {
      text = el("span", {title: "indirect call: the target is known only at run time"}, ins.text, "  ⤳ indirect");
    }
    const addressCell = el("td", {class: "addr", tabindex: "0", title: "details (click or Enter)"}, hex(ins.address));
    addressCell.addEventListener("keydown", (event) => {
      if (event.key === "Enter") { event.preventDefault(); toggleDetails(ins.address); }
    });
    const row = el("tr", {class: "k-" + ins.kind}, addressCell, el("td", {class: "text"}, text));
    row.addEventListener("click", (event) => {
      if (event.target.closest("a")) return;  // links go to their target
      if (getSelection().toString()) return;  // the end of a drag that selected text
      toggleDetails(ins.address);
    });
    shownRows.set(ins.address, row);
    table.append(row);
  }
  panel.append(table);
  panel.scrollTop = 0;
  if (highlight !== null) markInstruction(highlight);
  // A box that follows the PC is reopened by followPc; another one only on its own function.
  if (previous && previous.follow) details = {...previous, row: null};
  else if (previous && shownRows.has(previous.address)) openDetails(previous.address, {scroll: false});
}

// ---------------------------------------------------------------------------------------- wiring

function wire() {
  const names = document.getElementById("function-names");
  for (const name of [...new Set(FACTS.functions.map((fn) => fn.name))].sort()) {
    names.append(el("option", {value: name}));
  }
  const search = document.getElementById("search");
  search.addEventListener("change", () => {
    const query = search.value.trim().toLowerCase();
    if (!query) return;
    // Prefer an exact name, and of those one in the tree; else the first name that contains it.
    const exact = FACTS.functions.filter((fn) => fn.name.toLowerCase() === query);
    const fn = exact.find((f) => firstNode.has(f.address)) || exact[0]
      || FACTS.functions.find((f) => f.name.toLowerCase().includes(query));
    if (fn) showFunction(fn.address, {reveal: true});
  });
  document.getElementById("hide-core").addEventListener("change", renderTree);
  document.getElementById("expand").addEventListener("click",
    () => document.querySelectorAll("#tree li.collapsed").forEach((li) => setCollapsed(li, false)));
  document.getElementById("collapse").addEventListener("click",
    () => document.querySelectorAll("#tree li").forEach((li) => { if (li.querySelector("ul")) setCollapsed(li, true); }));
  document.getElementById("tree").firstChild.firstChild.classList.remove("collapsed");
}

renderHeader();
renderPhases();
renderRegions();
renderSections();
renderMultiboot();
renderTree();
wire();
showFunction(ENTRY);
