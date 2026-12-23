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

const isKernelName = (name) => name === "_start" || name.includes("kernel::");

// ------------------------------------------------------------------------------------ indexes

const functionsByName = new Map();
const functionsByAddress = new Map();
for (const fn of FACTS.functions) {
  if (!functionsByName.has(fn.name)) functionsByName.set(fn.name, fn);
  functionsByAddress.set(fn.address, fn);
}

// Every direct caller of each function, over the whole image (not only what _start reaches).
const callers = new Map();
for (const fn of FACTS.functions) {
  for (const ins of fn.instructions) {
    if ((ins.kind === "call" || ins.kind === "jmp") && ins.target_function && ins.target_function !== fn.name
        && (ins.kind === "call" || ins.target_offset === 0)) {
      if (!callers.has(ins.target_function)) callers.set(ins.target_function, new Set());
      callers.get(ins.target_function).add(fn.name);
    }
  }
}

// --------------------------------------------------------------------------------------- header

function renderHeader() {
  const k = FACTS.kernel;
  const parts = [k.path, k.profile + " build"];
  if (k.commit) parts.push("commit " + k.commit);
  parts.push("entry " + hex(k.entry) + (functionsByAddress.get(k.entry) ? " (" + functionsByAddress.get(k.entry).name + ")" : ""));
  document.getElementById("kernel-line").textContent = parts.join(" · ");
}

// ---------------------------------------------------------------------------------- boot phases

function renderPhases() {
  const list = document.getElementById("phases");
  const counts = FACTS.boot_phases.map((p) => p.instructions || 0);
  const top = Math.log10(Math.max(...counts, 10));
  for (const phase of FACTS.boot_phases) {
    const n = phase.instructions;
    const width = n ? (100 * Math.log10(n) / top) : 0;
    list.append(el("li", {class: phase.name === "Kernel" ? "kernel" : ""},
      el("div", {class: "name"}, phase.name),
      el("div", {class: "where"}, phase.where),
      el("div", {class: "count"}, n ? n.toLocaleString("en") + " instructions" : "not measured yet"),
      el("div", {class: "bar"}, el("span", {style: `width:${width}%`})),
      el("div", {class: "about"}, phase.about)));
  }
}

// ------------------------------------------------------------------------------- physical map

function renderRegions() {
  const range = FACTS.kernel_range;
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

function renderSections() {
  const bar = document.getElementById("sections");
  const {start, end} = FACTS.kernel_range;
  const total = end - start;
  const sections = [...FACTS.sections].sort((a, b) => a.vma - b.vma);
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
    const fn = s.kind === "function" ? functionsByName.get(s.name) : null;
    const name = fn ? el("a", {onclick: () => showFunction(fn.name, {reveal: true})}, s.name) : s.name;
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

const graph = FACTS.call_graph;
const touchesKernelMemo = new Map();

// True if the function is ours or reaches one of ours: those stay visible when core:: is hidden.
function touchesKernel(name, visiting = new Set()) {
  if (touchesKernelMemo.has(name)) return touchesKernelMemo.get(name);
  if (isKernelName(name)) { touchesKernelMemo.set(name, true); return true; }
  if (visiting.has(name)) return false;
  visiting.add(name);
  const result = (graph[name] || []).some((callee) => touchesKernel(callee, visiting));
  visiting.delete(name);
  if (visiting.size === 0) touchesKernelMemo.set(name, result);
  return result;
}

const firstNode = new Map();  // function name -> its <li> where it is drawn in full
let homeParent = new Map();   // function name -> the caller under which it is drawn in full

function visibleCallees(name, hideCore) {
  return (graph[name] || []).filter((c) => c !== name && (!hideCore || touchesKernel(c)));
}

// Breadth first, so each function is drawn in full at its shallowest place in the tree.
function homeParents(hideCore) {
  const home = new Map([["_start", null]]);
  const queue = ["_start"];
  while (queue.length) {
    const name = queue.shift();
    for (const callee of visibleCallees(name, hideCore)) {
      if (!home.has(callee)) { home.set(callee, name); queue.push(callee); }
    }
  }
  return home;
}

function renderTree() {
  const tree = document.getElementById("tree");
  const hideCore = document.getElementById("hide-core").checked;
  firstNode.clear();
  homeParent = homeParents(hideCore);
  const root = el("ul");
  root.append(treeNode("_start", null, 0, hideCore));
  tree.replaceChildren(root);
}

function treeNode(name, parent, depth, hideCore) {
  const fn = functionsByName.get(name);
  const label = el("span", {class: "fn " + (isKernelName(name) ? "kernel-fn" : "lib"), "data-name": name,
                            onclick: () => showFunction(name)}, name);
  const meta = el("span", {class: "meta"}, fn ? `${hex(fn.address)} · ${fn.instructions.length} ins` : "");
  const li = el("li");
  if (firstNode.has(name) || homeParent.get(name) !== parent) {
    li.append(el("span", {class: "toggle"}, ""), label, el("span", {class: "seen", onclick: () => reveal(name)}, "↗ in full elsewhere"));
    return li;
  }
  firstNode.set(name, li);
  const callees = visibleCallees(name, hideCore);
  const toggle = el("span", {class: "toggle"}, callees.length ? "▾" : "");
  li.append(toggle, label, meta);
  if (callees.length) {
    toggle.addEventListener("click", () => setCollapsed(li, !li.classList.contains("collapsed")));
    const ul = el("ul");
    for (const callee of callees) ul.append(treeNode(callee, name, depth + 1, hideCore));
    li.append(ul);
    if (depth >= 2) setCollapsed(li, true);
  }
  if ((graph[name] || []).includes(name)) meta.append(" · calls itself");
  return li;
}

function setCollapsed(li, collapsed) {
  li.classList.toggle("collapsed", collapsed);
  const toggle = li.querySelector(":scope > .toggle");
  if (toggle && toggle.textContent) toggle.textContent = collapsed ? "▸" : "▾";
}

// Open every ancestor of the function's full node and scroll to it. False if it is not in the tree.
function reveal(name) {
  const li = firstNode.get(name);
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

function showFunction(name, {reveal: doReveal = false, highlight = null} = {}) {
  const fn = functionsByName.get(name);
  const panel = document.getElementById("disasm");
  panel.replaceChildren();
  document.querySelectorAll(".tree .fn.current").forEach((n) => n.classList.remove("current"));
  document.querySelectorAll(".tree .fn").forEach((n) => { if (n.dataset.name === name) n.classList.add("current"); });
  if (doReveal) reveal(name);
  if (!fn) { panel.append(el("p", {class: "muted"}, `No disassembly for ${name}.`)); return; }

  const last = fn.instructions[fn.instructions.length - 1];
  const bytes = last ? last.address + last.length - fn.address : 0;
  panel.append(el("h3", {}, fn.name),
               el("p", {class: "muted"}, `${hex(fn.address)} · ${fn.instructions.length} instructions · ${bytes} bytes`));
  const from = [...(callers.get(fn.name) || [])].sort();
  if (from.length) {
    const box = el("div", {class: "callers"}, el("span", {class: "muted"}, `Called from (${from.length}):`));
    for (const caller of from) box.append(el("a", {onclick: () => showFunction(caller, {reveal: true})}, caller));
    panel.append(box);
  }
  const table = el("table");
  let highlighted = null;
  for (const ins of fn.instructions) {
    let text = ins.text;
    if (ins.target_function && functionsByName.has(ins.target_function)) {
      const target = ins.target_function;
      const offset = ins.target_offset;
      text = el("a", {onclick: () => showFunction(target, {reveal: true, highlight: ins.target})}, ins.text);
      if (offset && target === fn.name) text.title = `jump within ${fn.name}`;
    }
    const row = el("tr", {class: "k-" + ins.kind},
                   el("td", {class: "addr"}, hex(ins.address)), el("td", {class: "text"}, text));
    if (ins.address === highlight) { row.style.background = "var(--rodata)"; highlighted = row; }
    table.append(row);
  }
  panel.append(table);
  if (highlighted) highlighted.scrollIntoView({block: "center"});
  else panel.scrollTop = 0;
}

// ---------------------------------------------------------------------------------------- wiring

function wire() {
  const names = document.getElementById("function-names");
  for (const name of [...functionsByName.keys()].sort()) names.append(el("option", {value: name}));
  const search = document.getElementById("search");
  search.addEventListener("change", () => {
    const query = search.value.trim();
    if (!query) return;
    const name = functionsByName.has(query) ? query
      : [...functionsByName.keys()].find((n) => n.toLowerCase().includes(query.toLowerCase()));
    if (name) showFunction(name, {reveal: true});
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
showFunction("_start");
