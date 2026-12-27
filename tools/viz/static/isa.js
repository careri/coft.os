// Instruction details: reads one objdump -M intel line with the tables in ISA (static/isa.json,
// put into the page by build_page.py) and explains it in words. Logic only: the tables, and the
// patterns that tools/viz/test_isa.py checks against every kernel instruction, are in isa.json.
// isaExplain() returns plain data; boot.js turns it into the box, with text nodes only.
"use strict";

const ISA_PATTERNS = ISA && {
  instruction: new RegExp(ISA.instruction_pattern),
  target: new RegExp(ISA.target_pattern),
  operands: ISA.operand_patterns.map((p) => ({kind: p.kind, re: new RegExp(p.pattern)})),
  address: new RegExp(ISA.address_pattern),
};
const ISA_STACK_REGISTERS = new Set(["esp", "ebp"]);

function isaHex(n, width = 0) {
  return "0x" + (n >>> 0).toString(16).toUpperCase().padStart(width, "0");
}

// "0x38" -> 56. Hex literals above 2^31 stay positive.
function isaNumber(text) {
  const negative = text.startsWith("-");
  const digits = text.replace(/^[+-]/, "");
  const value = digits.startsWith("0x") ? parseInt(digits, 16) : parseInt(digits, 10);
  return negative ? -value : value;
}

function isaFill(template, values) {
  return template.replace(/\{(\w+)\}/g, (whole, key) => (key in values ? values[key] : whole));
}

function isaCapital(text) {
  return text ? text[0].toUpperCase() + text.slice(1) : text;
}

// The table entry for a mnemonic: exact, a size-suffixed name (lgdtd), or a jcc/setcc family.
function isaLookup(mnemonic) {
  if (ISA.instructions[mnemonic]) return {entry: ISA.instructions[mnemonic], condition: null};
  const full = ISA.size_suffixes[mnemonic];
  if (full) return {entry: ISA.instructions[full], condition: null};
  for (const [family, entry] of Object.entries(ISA.families)) {
    const cc = mnemonic.slice(family.length);
    if (mnemonic.startsWith(family) && ISA.conditions[cc]) {
      return {entry, condition: {cc, ...ISA.conditions[cc]}};
    }
  }
  return null;
}

// One operand: {text, kind, ...parts}, kind null if no pattern matches.
function isaOperand(text) {
  const matches = ISA_PATTERNS.operands.filter((p) => p.re.test(text));
  if (matches.length !== 1) return {text, kind: null};
  const kind = matches[0].kind, m = text.match(matches[0].re);
  switch (kind) {
    case "register": return {text, kind, register: m[1]};
    case "immediate": return {text, kind, value: isaNumber(m[1])};
    case "far": return {text, kind, selector: isaNumber(m[1]), offset: isaNumber(m[2])};
    case "absolute": return {text, kind, size: m[1] || null, segment: m[2], base: null, index: null,
                             scale: 1, disp: isaNumber(m[3])};
    case "memory": {
      const a = m[3].match(ISA_PATTERNS.address);
      if (!a) return {text, kind: null};
      return {text, kind, size: m[1] || null, segment: m[2] || null, base: a[1] || null,
              index: a[2] || null, scale: a[3] ? Number(a[3]) : 1, disp: a[4] ? isaNumber(a[4]) : 0};
    }
  }
  return {text, kind: null};
}

// An operand's size in bits: a register's size, or the PTR size of a memory operand; else null.
function isaOperandBits(op) {
  if (op.kind === "register") return ISA.registers[op.register].size;
  if ((op.kind === "memory" || op.kind === "absolute") && op.size) return 8 * ISA.sizes[op.size];
  return null;
}

// As test_isa.py: by the first operand's kind; else, for one operand, by its size ("1/8-bit");
// else by the operand count.
function isaChooseForm(forms, operands) {
  if (operands.length && forms[operands[0].kind]) return forms[operands[0].kind];
  if (operands.length === 1 && operands[0].kind !== null) {
    const bySize = forms[`1/${isaOperandBits(operands[0])}-bit`];
    if (bySize) return bySize;
  }
  return forms[String(operands.length)] || {};
}

// What the box needs from the line: prefix, mnemonic, entry with its form applied, operands.
function isaParse(text) {
  const m = text.trim().match(ISA_PATTERNS.instruction);
  if (!m) return {problem: "this instruction text is not understood"};
  const [, prefix = null, mnemonic, restRaw = ""] = m;
  const found = isaLookup(mnemonic);
  if (!found) return {prefix, mnemonic, problem: `no description of ${mnemonic} yet; see Intel SDM volume 2`};
  const rest = restRaw.trim();
  let operands = [];
  const t = rest.match(ISA_PATTERNS.target);
  if (t) operands = [{text: rest, kind: "target", address: parseInt(t[1], 16), symbol: t[2]}];
  else if (rest) operands = rest.split(",").map(isaOperand);
  const form = isaChooseForm(found.entry.forms || {}, operands);
  const entry = {...found.entry, ...form};
  const parsed = {prefix, mnemonic, entry, condition: found.condition, operands};
  if (operands.some((op) => op.kind === null)) parsed.problem = "an operand form that is not parsed yet";
  else if (entry.operands.length !== operands.length) {
    parsed.problem = `${operands.length} operands; the table expects ${entry.operands.length}`;
  }
  return parsed;
}

const ISA_SIZE_WORDS = {1: "the byte", 2: "the 2 bytes", 4: "the 4 bytes", 6: "the 6 bytes", 8: "the 8 bytes", 10: "the 10 bytes"};

// The segment a memory operand uses: written, or the default (SS for ESP/EBP, else DS).
function isaSegment(op) {
  return op.segment || (op.base && ISA_STACK_REGISTERS.has(op.base) ? "ss" : "ds");
}

// "ESP + ECX×4 + 0x8"
function isaFormula(op) {
  const parts = [];
  if (op.base) parts.push(op.base.toUpperCase());
  if (op.index) parts.push(op.scale === 1 ? op.index.toUpperCase() : `${op.index.toUpperCase()}×${op.scale}`);
  let text = parts.join(" + ");
  if (op.disp || !parts.length) {
    const sign = op.disp < 0 ? " − " : " + ";
    text = parts.length ? text + sign + isaHex(Math.abs(op.disp)) : isaHex(op.disp, 8);
  }
  return text;
}

// A 32-bit constant with the top bit set is also a negative number: 0xFFFFFF80 = −128.
function isaSigned(value) {
  return value >= 0x80000000 && value <= 0xFFFFFFFF ? value - 0x100000000 : null;
}

function isaImmediateWords(value) {
  if (value >= -9 && value <= 9) return String(value);
  const signed = isaSigned(value);
  const decimal = signed === null ? String(value) : `${value}, or ${String(signed).replace("-", "−")} as a signed number`;
  return `${value < 0 ? "−" + isaHex(-value) : isaHex(value)} (${decimal})`;
}

// The operand in a sentence ("EAX", "the 4 bytes at ESP + 0x8", "kernel::kmain").
function isaWords(op, access, context) {
  switch (op.kind) {
    case "register": return op.register.toUpperCase();
    case "immediate": return isaImmediateWords(op.value);
    case "target": return op.symbol;
    case "far": return `${isaHex(op.offset, 8)} with CS = ${isaHex(op.selector, 4)}`;
    case "memory":
    case "absolute": {
      const where = isaFormula(op);
      const name = op.kind === "absolute" && context.symbolAt ? context.symbolAt(op.disp) : null;
      const at = name ? `${where} (${name})` : where;
      if (access === "a") return `the address ${at}`;
      const segment = op.segment ? `${op.segment.toUpperCase()}:` : "";
      return `${ISA_SIZE_WORDS[ISA.sizes[op.size]] || "memory"} at ${segment}${at}`;
    }
  }
  return op.text;
}

// The operand explained on its own line.
function isaOperandLine(op, access, context) {
  const role = {r: "read", w: "written", rw: "read and written", a: "only its address is used"}[access] || "";
  switch (op.kind) {
    case "register": {
      const r = ISA.registers[op.register];
      return `${op.register.toUpperCase()}: ${r.role} (${r.size}-bit) — ${role}`;
    }
    case "immediate": {
      const signed = isaSigned(op.value);
      const also = signed === null ? "" : ` (${String(signed).replace("-", "−")} as a signed number)`;
      return `${op.text}: a constant in the instruction, ${op.value} in decimal${also}`;
    }
    case "target": {
      return `${op.text.split(" ")[0]}: the target address, ${op.symbol}`;
    }
    case "far": return `${op.text}: a far target — selector ${isaHex(op.selector, 4)} (a GDT entry) and offset ${isaHex(op.offset, 8)}`;
    case "memory":
    case "absolute": {
      const size = ISA.sizes[op.size];
      const name = op.kind === "absolute" && context.symbolAt ? context.symbolAt(op.disp) : null;
      if (access === "a") {
        // lea: only the offset is computed; no segment is added and no memory is read.
        return `${op.text}: the address ${isaFormula(op)}${name ? `, in ${name}` : ""}, computed without a segment — ${role}`;
      }
      const seg = isaSegment(op).toUpperCase();
      const what = size ? `${size} byte${size === 1 ? "" : "s"} of memory` : "memory";
      const stack = op.base && ISA_STACK_REGISTERS.has(op.base) ? " (a slot on the stack)" : "";
      return `${op.text}: ${what} at ${seg}:${isaFormula(op)}${stack}${name ? `, in ${name}` : ""} — ${role}`;
    }
  }
  return `${op.text}: not parsed`;
}

// All registers the instruction touches (explicit, in addresses, implicit), as 32-bit names.
function isaRegistersUsed(parsed) {
  const used = new Set();
  const add = (name) => { if (ISA.registers[name]) used.add(name); };
  parsed.operands.forEach((op, i) => {
    if (op.kind === "register") add(op.register);
    if (op.kind === "memory" || op.kind === "absolute") {
      add(op.base); add(op.index);
      if (parsed.entry.operands[i] !== "a") add(isaSegment(op));  // lea uses no segment
    }
  });
  for (const name of [...parsed.entry.reads, ...parsed.entry.writes]) add(name);
  if (parsed.prefix) for (const name of ISA.prefix_reads[parsed.prefix]) add(name);
  if ([...parsed.entry.reads, ...parsed.entry.writes].includes("stack")) { add("esp"); add("ss"); }
  return [...used];
}

function isaRegisterValue(name, live) {
  const r = ISA.registers[name];
  if (!r) return null;
  const segments = live.segments || {};
  if (segments[name]) return segments[name].selector;
  if (name === "cr0") return live.cr0 ?? null;
  const full = live.registers ? live.registers[r.parent] : undefined;
  if (full === undefined || full === null) return null;
  if (name === r.parent) return full >>> 0;
  if (r.size === 16) return full & 0xFFFF;
  if (/^[abcd]h$/.test(name)) return (full >>> 8) & 0xFF;
  return full & 0xFF;
}

function isaFlag(eflags, name) {
  return (eflags >>> ISA.flags[name].bit) & 1;
}

// Is the condition true for these flags? `when` is a list of alternatives, each a list of terms.
function isaConditionHolds(condition, eflags) {
  return condition.when.some((terms) => terms.every(([flag, op, value]) => {
    const left = isaFlag(eflags, flag);
    const right = typeof value === "string" ? isaFlag(eflags, value) : value;
    return op === "==" ? left === right : left !== right;
  }));
}

// The live part: values before the instruction runs (only in the live view, while paused).
function isaLive(parsed, ins, live) {
  const lines = [];
  for (const name of isaRegistersUsed(parsed)) {
    const value = isaRegisterValue(name, live);
    if (value === null) continue;
    const r = ISA.registers[name];
    const seg = live.segments && live.segments[name];
    lines.push(`${name.toUpperCase()} = ${isaHex(value, r.size / 4)}${seg ? ` (base ${isaHex(seg.base, 8)})` : ""}`);
  }
  parsed.operands.forEach((op, i) => {
    if (op.kind !== "memory" && op.kind !== "absolute") return;
    const base = op.base ? isaRegisterValue(op.base, live) : 0;
    const index = op.index ? isaRegisterValue(op.index, live) : 0;
    if (base === null || index === null) return;
    const offset = (base + index * op.scale + op.disp) >>> 0;
    if (parsed.entry.operands[i] === "a") {
      lines.push(`${op.text} → ${isaFormula(op)} = ${isaHex(offset, 8)} (no segment added)`);
      return;
    }
    const seg = (live.segments || {})[isaSegment(op)];
    if (!seg) return;
    const linear = (seg.base + offset) >>> 0;
    lines.push(`${op.text} → ${isaSegment(op).toUpperCase()} base ${isaHex(seg.base)} + ${isaHex(offset, 8)} = address ${isaHex(linear, 8)}`);
  });
  const eflags = live.registers && live.registers.eflags;
  if (parsed.condition && eflags !== undefined) {
    const holds = isaConditionHolds(parsed.condition, eflags);
    const flags = [...new Set(parsed.condition.when.flat().flatMap(([f, , v]) => (typeof v === "string" ? [f, v] : [f])))];
    const now = flags.map((f) => `${f} = ${isaFlag(eflags, f)}`).join(", ");
    const result = parsed.mnemonic.startsWith("j")
      ? (holds ? `so the jump is taken: next is ${parsed.operands[0] ? isaWords(parsed.operands[0], "r", {}) : "the target"}`
               : `so the jump is not taken: next is ${isaHex(ins.address + ins.length, 8)}`)
      : `so ${parsed.operands[0] ? isaWords(parsed.operands[0], "w", {}) : "the byte"} becomes ${holds ? 1 : 0}`;
    lines.push(`${now}, ${result}`);
  }
  if (parsed.mnemonic === "ret" && live.stack && live.stack[0] && live.stack[0].value !== null) {
    lines.push(`Top of the stack: ${isaHex(live.stack[0].value, 8)}, so it returns there`);
  }
  return lines;
}

// Everything the box shows for one instruction of a function.
// context: {sections, symbolAt(address) -> name or null, live (paused state) or null}
function isaExplain(ins, fn, context = {}) {
  const parts = {};
  const section = (context.sections || []).find((s) => s.vma <= ins.address && ins.address < s.vma + s.size);
  const offset = ins.address - fn.address;
  const next = ins.address + ins.length;
  const address = [`${isaHex(ins.address, 8)} = ${fn.name}${offset ? " + " + isaHex(offset) : ""}${section ? ", in " + section.name : ""}`];
  address.push("The linear address of the instruction's first byte: where the CPU fetches it from.");
  if (section) {
    const physical = ins.address - section.vma + section.lma;
    address.push(physical === ins.address
      ? `Physical address ${isaHex(physical, 8)}: the same, because ${section.name} is loaded where it is linked (LMA = VMA).`
      : `Physical address ${isaHex(physical, 8)} = address − ${section.name} VMA ${isaHex(section.vma, 8)} + LMA ${isaHex(section.lma, 8)}.`);
  }
  const nextNote = ["jmp", "ret", "hlt", "iret"].includes(ins.kind) ? " (not the next one that runs)" : "";
  address.push(`${ins.length} byte${ins.length === 1 ? "" : "s"} long; next in memory: ${isaHex(next, 8)}${nextNote}`);
  parts.address = address;

  if (section && section.bytes) {
    const start = 2 * (ins.address - section.vma);
    const hexText = section.bytes.slice(start, start + 2 * ins.length);
    if (hexText.length === 2 * ins.length) parts.bytes = hexText.match(/../g).join(" ").toUpperCase();
  }

  const parsed = isaParse(ins.text);
  if (parsed.problem) parts.problem = parsed.problem;
  if (!parsed.entry) return parts;
  const {entry, condition} = parsed;
  const condValues = condition ? {cond: condition.words, test: condition.test} : {};
  parts.instruction = {
    mnemonic: (parsed.prefix ? parsed.prefix + " " : "") + parsed.mnemonic,
    name: isaFill(entry.name, condValues),
    does: isaCapital(isaFill(entry.does, condValues)),
    prefix: parsed.prefix ? `${parsed.prefix}: ${ISA.prefixes[parsed.prefix]}` : null,
    note: entry.note || null,
  };
  const operandsOk = !parsed.problem;
  if (operandsOk) {
    const words = {...condValues};
    parsed.operands.forEach((op, i) => {
      const w = isaWords(op, entry.operands[i], context);
      // call eax, jmp DWORD PTR [...]: the operand holds the target address.
      const holdsTarget = ["call", "jmp"].includes(ins.kind) && !["target", "far"].includes(op.kind);
      words[String(i + 1)] = holdsTarget ? `the address in ${w}` : w;
    });
    parts.instance = isaCapital(isaFill(entry.this, words));
  }
  parts.operands = parsed.operands.map((op, i) => isaOperandLine(op, entry.operands[i], context));
  const prefixReads = parsed.prefix ? ISA.prefix_reads[parsed.prefix] : [];
  const prefixWrites = parsed.prefix ? ISA.prefix_writes[parsed.prefix] : [];
  const reads = [...entry.reads, ...prefixReads], writes = [...entry.writes, ...prefixWrites];
  for (const name of [...new Set([...reads, ...writes])]) {
    if (ISA.registers[name]) {
      const how = writes.includes(name) ? (reads.includes(name) ? "read and written" : "written") : "read";
      parts.operands.push(`${name.toUpperCase()} (not written in the text): ${ISA.registers[name].role} — ${how}`);
    } else if (ISA.implicit_operands[name]) {
      parts.operands.push(`${isaCapital(ISA.implicit_operands[name])} (not written in the text)`);
    }
  }

  const flagsWritten = entry.writes.filter((f) => ISA.flags[f]);
  const flagsRead = entry.reads.filter((f) => ISA.flags[f]);
  const flags = [];
  if (condition) {
    const kind = condition.kind ? `, ${ISA.condition_kinds[condition.kind]}` : "";
    flags.push(`Condition "${condition.cc}": ${condition.words} — true when ${condition.test}${kind}`);
  }
  if (flagsRead.length) flags.push(`Reads ${flagsRead.join(", ")}`);
  // "Changes", not "Sets": a written flag can become 0 or 1. A fixed value is shown: "IF = 0".
  const values = entry.values || {};
  const written = flagsWritten.map((f) => (f in values ? `${f} = ${values[f]}` : f));
  const undefinedFlags = entry.undefined || [];
  if (written.length) flags.push(`Changes ${written.join(", ")}`);
  if (undefinedFlags.length) flags.push(`Leaves ${undefinedFlags.join(", ")} undefined: do not rely on them after this`);
  if (!written.length && !undefinedFlags.length) flags.push("Changes no condition flags");
  parts.flags = flags;

  const target = parsed.operands[0];
  const where = target && operandsOk ? isaWords(target, "r", context) : "the target";
  const indirect = target && target.kind !== "target" && target.kind !== "far";
  const flow = {
    call: indirect ? `Pushes ${isaHex(next, 8)} (the return address), then jumps to the address in ${where}: known only at run time`
                   : `Pushes ${isaHex(next, 8)} (the return address), then jumps to ${where}`,
    ret: "Pops the return address from the stack and jumps there",
    jmp: indirect ? `Jumps to the address in ${where}: known only at run time` : `Jumps to ${where}`,
    branch: `If ${condition ? condition.test : "the condition holds"}: jumps to ${where}; else goes on at ${isaHex(next, 8)}`,
    hlt: "The CPU stops here until an interrupt arrives",
    iret: "Returns to the interrupted code",
  }[ins.kind];
  if (flow) parts.flow = flow;

  if (context.live && operandsOk) parts.live = isaLive(parsed, ins, context.live);
  return parts;
}
