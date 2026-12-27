# Instruction tables (`static/isa.json`, `static/isa.js`)

The instruction details box ([start-page.md](start-page.md#instruction-details)) explains a row of
the disassembly. It reads the `objdump -M intel` text of the instruction with tables in
`isa.json`; `isa.js` holds only the logic. Data and logic are split so that a Python test can check
the tables against every instruction of the kernel without a JavaScript engine.

```mermaid
flowchart LR
    J["isa.json: tables, patterns"] --> T["test_isa.py: every line parses"]
    S["testdata/instructions.txt"] --> T
    K["the built kernel (elfinfo)"] --> T
    J --> B["build_page.py: const ISA"] --> X["isa.js: isaExplain()"] --> D["boot.js: the box"]
    X --> TJ["test_isa_js.py: isa.js in node or Chrome"]
```

## Files

| File | What |
|------|------|
| [`tools/viz/static/isa.json`](../../tools/viz/static/isa.json) | The tables (below). Data only |
| [`tools/viz/static/isa.js`](../../tools/viz/static/isa.js) | `isaParse(text)`: prefix, mnemonic, table entry, operands. `isaExplain(ins, fn, context)`: the box's parts as plain data. `boot.js` builds the box from them with text nodes only |
| [`tools/viz/testdata/instructions.txt`](../../tools/viz/testdata/instructions.txt) | One example of each instruction form: a hand-written top (forms the next OS steps bring), then one line per form of the debug kernel |
| [`tools/viz/test_isa.py`](../../tools/viz/test_isa.py) | Tests (below); `--write-sample` rewrites the kernel part of the sample |
| [`tools/viz/test_isa_js.py`](../../tools/viz/test_isa_js.py) | Runs `isa.js` itself (below) |

## `isa.json`

| Key | Content |
|-----|---------|
| `instruction_pattern` | Splits a line into prefix (`rep`, `lock`, …), mnemonic and operand text |
| `target_pattern` | A direct target, `101632 <kernel::halt_forever+0x2>`: tested on the whole operand text first, because symbol names hold commas and brackets |
| `operand_patterns` | One pattern per operand kind: `register`, `immediate`, `far` (`0x8:0x101234`), `memory` (`DWORD PTR es:[edi]`), `absolute` (`ds:0x11b000`). Each operand must match exactly one |
| `address_pattern` | The inside of `[...]`: base, index, scale, displacement (`esp+ecx*1+0x8`, `eax*4+0x101234`, `ebp-0x8`) |
| `sizes` | `BYTE` = 1 … `TBYTE` = 10 |
| `prefixes`, `prefix_reads`, `prefix_writes` | What each prefix does and which registers it uses |
| `size_suffixes` | `lgdtd` → `lgdt`, `iretd` → `iret`, … |
| `registers` | Each register: size, its 32-bit parent (AL → EAX, for live values), role |
| `flags` | Each EFLAGS bit: bit number, name, meaning |
| `implicit_operands` | Names for operands that are not registers: `stack`, `port`, `memory` |
| `conditions` | Each condition code (`e`, `ne`, `b`, `l`, …): words, test, `signed`/`unsigned`, and `when` (below) |
| `families` | `j` + condition and `set` + condition: one entry each for all `jcc` and `setcc` |
| `instructions` | One entry per mnemonic (below) |

An instruction entry:

| Field | Meaning |
|-------|---------|
| `name` | Full name ("load effective address") |
| `does` | One sentence on what it does in general |
| `this` | The sentence for this row; `{1}`, `{2}`, `{3}` are the operands in words, `{cond}` and `{test}` the condition of a family |
| `operands` | Access per operand, in Intel order (destination first): `r`, `w`, `rw`, or `a` (only the address is used: `lea`) |
| `reads`, `writes` | Registers, flags and implicit operands it uses without naming them in the text (ESP for `push`, EDX for `div`, the flags `add` sets) |
| `values` | Optional: flags it sets to a fixed value, `{"IF": 0}` for `cli`, CF = OF = 0 for `and`. The box shows "Changes IF = 0"; other written flags only by name, as they can become 0 or 1 |
| `undefined` | Optional: flags left undefined ("do not rely on them"): all six after `div`, SF/ZF/AF/PF after `mul`, AF after `and` and the shifts |
| `note` | Optional: a common trick, or a 486 difference |
| `forms` | Optional: changes for another operand kind (`far` for `jmp 0x8:…`), for one operand of a size (`1/8-bit`, `1/16-bit`: `mul bl` is AX = AL × BL and leaves EDX alone), or another operand count (`imul` with 1 or 3 operands, `ret 0x4`); chosen in that order |

A condition's `when` is a list of alternatives, each a list of terms `[flag, "==" or "!=", 0, 1 or
another flag]`: `be` is `[[["CF","==",1]], [["ZF","==",1]]]` (CF = 1 or ZF = 1), `g` is
`[[["ZF","==",0], ["SF","==","OF"]]]`. `isa.js` evaluates it on the live EFLAGS to say whether a
jump is taken.

The patterns use only syntax that Python `re` and JavaScript both read the same way: no named
groups, no lookbehind.

## Adding an instruction

1. Add the entry to `instructions` (or a condition to `conditions`).
2. Run `tools/viz/test_isa.py`. With a new kernel build, `RealKernel` fails on any instruction form
   the tables do not cover yet.
3. Run `tools/viz/test_isa.py --write-sample` to add the new forms to the committed sample.

An instruction without an entry still gets a box: address, bytes, and "no description of X yet;
see Intel SDM volume 2". An operand the patterns do not cover shows "an operand form that is not
parsed yet" instead of a wrong sentence.

## Tests

`tools/viz/test_isa.py` (11 tests):

| Test | Checks |
|------|--------|
| Sample | Every line of `instructions.txt` parses: a table entry, each operand matches one pattern, the operand count fits the entry. The forms from the plan review are in the sample. Parts of a few lines; unknown text is reported |
| Real kernel | The same for every instruction of the built debug kernel (skipped without a build) |
| Tables | Every entry has its fields; placeholders fit the operand count; every name in `reads`/`writes` is a register, flag or implicit operand; `values` are written flags, 0 or 1; `undefined` flags are not also written; condition terms use known flags; register parents and size suffixes resolve; forms by operand size |

`tools/viz/test_isa_js.py` (2 tests) runs `isa.js` in node, or in headless Chrome when node is not
installed (skipped without either; about 0.3 s): `isaExplain()` on every sample line without a
problem or an exception, and 16 fixed cases: a memory address from live registers, a jump taken and
not taken, `sete`, AL from EAX for `mul bl`, DX for `in`, `lea` without a segment, the `ret` target,
ECX read and written by `rep stos`, "Changes IF = 0", undefined flags after `div`, −128 for
`0xffffff80`, "1 byte".
