// The file system page: draws FACTS (from ext2info.py) into fs.html. No network.
"use strict";

const ROLES = {
  "boot": "boot block (not ext2's: left for a boot loader)",
  "superblock": "superblock",
  "group-table": "block group descriptor table",
  "block-bitmap": "block bitmap",
  "inode-bitmap": "inode bitmap",
  "inode-table": "inode table",
  "directory": "directory data",
  "data": "file data",
  "indirect": "indirect block (block pointers)",
  "reserved": "reserved (marked used, owned by no file)",
  "free": "free",
};

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else node.setAttribute(key, value);
  }
  for (const child of children) node.append(child);
  return node;
}

function row(cells) {
  // cells: [text, class] pairs or plain text
  return el("tr", {}, ...cells.map(cell => Array.isArray(cell)
    ? el("td", { class: cell[1] || "", text: String(cell[0]) })
    : el("td", { text: String(cell) })));
}

function header(names) {
  return el("tr", {}, ...names.map(name => el("th", { text: name })));
}

function hex(value, width = 0) {
  return "0x" + value.toString(16).toUpperCase().padStart(width, "0");
}

// [63, 64, 65, 0, 70] -> "63–65, hole, 70"
function runs(blocks) {
  const parts = [];
  let start = null, previous = null;
  const flush = () => {
    if (start === null) return;
    parts.push(start === previous ? String(start) : `${start}–${previous}`);
    start = null;
  };
  for (const block of blocks) {
    if (block === 0) {
      flush();
      if (parts[parts.length - 1] !== "hole") parts.push("hole");
      continue;
    }
    if (start !== null && block === previous + 1) { previous = block; continue; }
    flush();
    start = previous = block;
  }
  flush();
  return parts.join(", ");
}

const SECTORS_PER_BLOCK = FACTS.block_size / FACTS.sector_size;
const inode = number => FACTS.inodes[String(number)];
const pathOf = number => FACTS.paths[String(number)] || `inode ${number}`;
const superValue = name => FACTS.superblock.find(field => field.name === name).value;

// What each block is to its owner: "file block N" or "single indirect" ….
const blockUse = new Map();
for (const [number, record] of Object.entries(FACTS.inodes)) {
  record.data_blocks.forEach((block, index) => {
    if (block) blockUse.set(block, { inode: Number(number), what: `block ${index} of the file` });
  });
  for (const indirect of record.indirect_blocks) {
    blockUse.set(indirect.block, { inode: Number(number), what: `${indirect.level} indirect block, ${indirect.pointers.length} pointers` });
  }
}

function blockText(block) {
  const role = FACTS.roles[block];
  const first = block * SECTORS_PER_BLOCK;
  let text = `block ${block} · sectors ${first}–${first + SECTORS_PER_BLOCK - 1} · bytes ${hex(block * FACTS.block_size)}– · ${ROLES[role] || role}`;
  const use = blockUse.get(block);
  if (use) text += ` · ${pathOf(use.inode)}, ${use.what}`;
  if (role === "inode-table") {
    const group = FACTS.groups.findIndex(g => block >= g.inode_table && block < g.inode_table + FACTS.inode_table_blocks);
    const perBlock = FACTS.block_size / FACTS.inode_size;
    const first = group * superValue("s_inodes_per_group") + (block - FACTS.groups[group].inode_table) * perBlock + 1;
    text += ` · inodes ${first}–${first + perBlock - 1}`;
  }
  return text;
}

const cells = [];

function drawMap() {
  const map = document.getElementById("map");
  const hover = document.getElementById("hover");
  FACTS.roles.forEach((role, block) => {
    const cell = el("div", { class: `role-${role}` });
    if (blockUse.has(block)) cell.classList.add("clickable");
    cell.addEventListener("mouseenter", () => { hover.textContent = blockText(block); cell.classList.add("hover"); });
    cell.addEventListener("mouseleave", () => cell.classList.remove("hover"));
    cell.addEventListener("click", () => { if (blockUse.has(block)) select(blockUse.get(block).inode); });
    cells.push(cell);
    map.append(cell);
  });
  const counts = {};
  for (const role of FACTS.roles) counts[role] = (counts[role] || 0) + 1;
  const legend = document.getElementById("legend");
  for (const role of Object.keys(ROLES)) {
    if (!counts[role]) continue;
    legend.append(el("span", {}, el("i", { class: `swatch role-${role}` }), `${ROLES[role].split(" (")[0]} ${counts[role]}`));
  }
}

function drawSuper() {
  const table = document.getElementById("superblock");
  table.append(header(["offset", "field", "value", "meaning"]));
  for (const field of FACTS.superblock) {
    const value = field.name === "s_magic" || field.name === "s_feature_incompat" ? hex(field.value, 4) : field.value;
    table.append(row([[hex(field.offset, 2), "num"], [field.name, "code"], [value, "num"], [field.about, "about"]]));
  }
  document.getElementById("super-about").textContent =
    `Always at byte 1024, whatever the block size: sector 2 of the disk. It says how big everything else is. ` +
    `The kernel reads it first (sector 2 and 3) and refuses the disk if the magic is not 0xEF53 or a feature it does not know is set.`;
}

function drawGroups() {
  const table = document.getElementById("groups");
  table.append(header(["group", "block bitmap", "inode bitmap", "inode table", "free blocks", "free inodes", "directories"]));
  FACTS.groups.forEach((group, index) => table.append(row([
    [index, "num"], [group.block_bitmap, "num"], [group.inode_bitmap, "num"],
    [`${group.inode_table}–${group.inode_table + FACTS.inode_table_blocks - 1}`, "num"],
    [group.free_blocks, "num"], [group.free_inodes, "num"], [group.directories, "num"]])));
  const perGroup = superValue("s_blocks_per_group");
  document.getElementById("groups-about").textContent =
    `A group is up to ${perGroup} blocks (one bitmap block holds ${FACTS.block_size * 8} bits). ` +
    `This disk has ${FACTS.groups.length} group${FACTS.groups.length === 1 ? "" : "s"}. ` +
    `The descriptor table right after the superblock (block ${superValue("s_first_data_block") + 1}) holds 32 bytes per group: ` +
    `where its bitmaps and inode table are. A bitmap has one bit per block or inode: 1 = in use.`;
}

function drawExplain() {
  const box = document.getElementById("explain");
  const perBlock = FACTS.block_size / FACTS.inode_size;
  const pointers = FACTS.block_size / 4;
  const panels = [
    ["Inode", `A file's record: type and permissions, size, owner, times, link count, and 15 block pointers. ` +
      `${FACTS.inode_size} bytes each, ${perBlock} per block. Inode N is at index (N − 1) mod ${superValue("s_inodes_per_group")} ` +
      `of group (N − 1) div ${superValue("s_inodes_per_group")}. The name is not in the inode: it is in the directory.`],
    ["Directory", `A file whose data is a list of entries: inode number (4 bytes), record length (2), name length (1), ` +
      `type (1), then the name. The record length jumps to the next entry; the last one stretches to the end of the block. ` +
      `Inode 2 is always /.`],
    ["Block pointers", `Pointers 0–11 point straight at the first 12 blocks (${12 * FACTS.block_size / 1024} KiB). ` +
      `Pointer 12 points at a block of ${pointers} more pointers (${pointers} KiB more); pointer 13 at a block of pointers to such blocks ` +
      `(${pointers * pointers / 1024} MiB). Pointer 14 (triple) the kernel does not follow. A pointer of 0 is a hole: it reads as zeroes.`],
    ["Reading a file", `To read byte B of a file the kernel takes file block B div ${FACTS.block_size}, finds its disk block through the pointers, ` +
      `and reads one sector of it: disk block × ${SECTORS_PER_BLOCK} + (B mod ${FACTS.block_size}) div ${FACTS.sector_size}. ` +
      `It keeps the last pointer sector, so a long read does not fetch the indirect block again for every sector.`],
  ];
  for (const [title, text] of panels) box.append(el("div", {}, el("h3", { text: title }), el("p", { text })));
}

function drawTree() {
  const tree = document.getElementById("tree");
  const entries = [{ path: "/", inode: 2, type: "dir", depth: 0, size: inode(2).size }, ...FACTS.tree];
  for (const entry of entries) {
    const name = entry.path === "/" ? "/" : entry.path.replace(/\/$/, "").split("/").pop() + (entry.type === "dir" ? "/" : "");
    const item = el("li", { "data-inode": entry.inode },
      el("span", { text: "  ".repeat(entry.depth) + name }),
      el("span", { class: "size", text: `#${entry.inode} ${entry.size}` }));
    item.style.whiteSpace = "pre";
    item.addEventListener("click", () => select(entry.inode));
    tree.append(item);
  }
}

function inodeWhere(number) {
  const at = inode(number).location;
  return `group ${at.group}, index ${at.index}: block ${at.block} byte ${at.offset}, so sector ${at.sector} byte ${at.sector_offset}`;
}

// The steps the kernel takes to find a path, from inode 2.
function walkSteps(number) {
  const steps = [];
  const path = pathOf(number);
  steps.push([`Start at the root, inode 2.`, `read ${inodeWhere(2)}`]);
  let current = 2;
  const names = path === "/" ? [] : path.split("/").filter(Boolean);
  for (const name of names) {
    const entries = FACTS.directories[String(current)] || [];
    const found = entries.find(entry => entry.name === name && entry.inode);
    if (!found) { steps.push([`"${name}" not found`, ""]); break; }
    const before = entries.filter(entry => entry.block === found.block && entry.offset < found.offset).length;
    steps.push([`Search ${pathOf(current)}'s entries for "${name}": entry ${before + 1} of its block ${found.file_block}.`,
      `disk block ${found.block} byte ${found.offset}, sector ${found.sector}: inode ${found.inode}, record ${found.record_length} bytes, type ${found.type}`]);
    current = found.inode;
    steps.push([`Read inode ${current}.`, `read ${inodeWhere(current)}`]);
  }
  const record = inode(current);
  if (record.type === "file") {
    steps.push([`Its pointers give the data: ${record.data_blocks.length} blocks.`, runs(record.data_blocks) || "no blocks"]);
  }
  return steps;
}

function select(number) {
  const record = inode(number);
  if (!record) return;
  document.querySelectorAll("#tree li").forEach(item => item.classList.toggle("selected", Number(item.dataset.inode) === number));
  cells.forEach(cell => cell.classList.remove("lit"));
  for (const block of record.data_blocks) if (block) cells[block].classList.add("lit");
  for (const indirect of record.indirect_blocks) cells[indirect.block].classList.add("lit");
  cells[record.location.block].classList.add("lit");

  document.getElementById("selected").hidden = false;
  document.getElementById("selected-path").textContent = `${pathOf(number)} (inode ${number})`;

  const walk = document.getElementById("walk");
  walk.replaceChildren(...walkSteps(number).map(([what, where]) =>
    el("li", {}, what, el("div", { class: "where", text: where }))));

  document.getElementById("inode-where").textContent = `In the inode table: ${inodeWhere(number)}.`;
  const date = seconds => new Date(seconds * 1000).toISOString().replace(".000Z", "Z");
  const table = document.getElementById("inode");
  table.replaceChildren(header(["field", "value"]),
    row(["mode", [`${hex(record.mode, 4)}: ${record.type}, permissions ${record.permissions}`, "code"]]),
    row(["size", [`${record.size} bytes`, "num"]]),
    row(["links", [record.links, "num"]]),
    row(["owner", [`uid ${record.uid}, gid ${record.gid}`, "num"]]),
    row(["changed (mtime)", [date(record.mtime), "num"]]));

  const pointers = document.getElementById("pointers");
  const kinds = index => index < 12 ? `direct ${index}` : ["single indirect", "double indirect", "triple indirect"][index - 12];
  pointers.replaceChildren(header(["pointer", "block", "holds"]),
    ...record.pointers.map((block, index) => row([kinds(index), [block || "0", "num"],
      [block === 0 ? (index < 12 && index < record.data_blocks.length ? "hole" : "unused") : index < 12 ? `file block ${index}` : "pointers", "about"]])));

  const indirect = document.getElementById("indirect");
  indirect.replaceChildren(...record.indirect_blocks.flatMap(block => [
    el("h3", { text: `${block.level} indirect block ${block.block}` }),
    el("p", { class: "muted", text: block.first_file_block === null
      ? `${block.pointers.length} pointers to blocks of pointers`
      : `${block.pointers.length} pointers, from file block ${block.first_file_block}` }),
    el("div", { class: "indirect-list", text: runs(block.pointers.map(([, value]) => value)) }),
  ]));

  const direntsBox = document.getElementById("dirents-box");
  const entries = FACTS.directories[String(number)];
  direntsBox.hidden = !entries;
  if (entries) {
    const dirents = document.getElementById("dirents");
    dirents.replaceChildren(header(["block:byte", "inode", "rec", "type", "name"]),
      ...entries.map(entry => row([[`${entry.block}:${entry.offset}`, "num"], [entry.inode, "num"],
        [entry.record_length, "num"], [entry.type, "about"], [entry.name, "code"]])));
  }
}

function main() {
  if (!FACTS) return;
  const image = FACTS.image;
  document.getElementById("image-line").textContent =
    `${image.name}: ${image.bytes / 1024} KiB, ${image.sectors} sectors, ${FACTS.roles.length} blocks · SHA-256 ${image.sha256.slice(0, 16)}…`;
  document.querySelectorAll(".fact").forEach(node => { node.textContent = FACTS[node.dataset.fact]; });
  if (location.protocol === "file:") document.querySelector("header a").href = "boot.html";
  drawMap();
  drawSuper();
  drawGroups();
  drawExplain();
  drawTree();
  const hello = Object.entries(FACTS.paths).find(([, path]) => path === "/bin/hello");
  select(hello ? Number(hello[0]) : 2);
}

main();
