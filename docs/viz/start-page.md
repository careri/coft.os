# Start page (`build_page.py`, `static/`)

One HTML file, `target/viz/boot.html`, that explains the boot from the kernel ELF alone. It opens
from disk: no server, no network, no libraries.

```sh
cargo build
tools/viz/build_page.py          # writes target/viz/boot.html
xdg-open target/viz/boot.html
```

## Files

| File | What |
|------|------|
| [`tools/viz/build_page.py`](../../tools/viz/build_page.py) | Runs [elfinfo](elfinfo.md) (or reads its JSON with `--json`), puts CSS, JS and facts into the template |
| [`tools/viz/static/boot.html`](../../tools/viz/static/boot.html) | Template with six slots: `/*BOOT_CSS*/`, `/*BOOT_JS*/` (`isa.js`, `boot.js`, `replay.js`, `tasks.js`, `live.js`), `/*ELFINFO*/null`, `/*TRACE*/null`, `/*LIVE*/false` (true only when [server.py](server.md) serves the page), `/*ISA*/null` (`isa.json`). Filled in one pass |
| [`tools/viz/static/boot.css`](../../tools/viz/static/boot.css) | Styles; light and dark follow the system setting |
| [`tools/viz/static/boot.js`](../../tools/viz/static/boot.js) | Draws the page from `FACTS` |
| [`tools/viz/static/isa.json`](../../tools/viz/static/isa.json), [`isa.js`](../../tools/viz/static/isa.js) | The instruction details box: tables and the code that reads an instruction with them; see [isa.md](isa.md) |
| [`tools/viz/static/replay.js`](../../tools/viz/static/replay.js) | The recorded boot from `TRACE`, if there is one: see [replay.md](replay.md) |
| [`tools/viz/static/tasks.js`](../../tools/viz/static/tasks.js) | `taskRows`: the rows of the live section's Tasks panel; see [tasks.md](tasks.md) |
| [`tools/viz/static/live.js`](../../tools/viz/static/live.js) | The live QEMU section, only when `LIVE`: buttons, rate slider, state, the Tasks panel; also the "Run to this function" button in the disassembly panel. See [server.md](server.md#the-page) |
| [`tools/viz/test_build_page.py`](../../tools/viz/test_build_page.py) | Unit tests: slots filled, facts and trace round-trip, `</script>` in a name is harmless, a recording of another kernel is refused, the instruction tables are embedded |

| Option | Default | Meaning |
|--------|---------|---------|
| `kernel` | `target/i486-os/debug/kernel` | ELF to describe |
| `--json FILE` | — | Use facts `elfinfo.py -o FILE` wrote instead of running it |
| `--trace FILE` | `target/viz/boot.json` | The recorded boot to embed, if the file exists. A recording is left out with a warning if it has no PC list, if its kernel SHA-256 (copied from `meta.json` by `timeline.py`) is missing or is not the SHA-256 of this kernel file, if its PCs are not all instructions of this kernel, or if it does not start at the entry |
| `--no-trace` | — | Start page only |
| `-o FILE` | `target/viz/boot.html` | Output |

Exit status: 0 written, 2 missing kernel, JSON or binutils tool.

## What the page shows

| Panel | Content | Clicks |
|-------|---------|--------|
| Boot phases | Reset vector → SeaBIOS → option ROMs → Multiboot loader → kernel, with measured instruction counts (log-scale bars) | — |
| Physical addresses | Fixed PC regions plus the kernel image; not to scale | — |
| Kernel image | Sections to scale from `__kernel_start` to `__kernel_end` (the high part; the low `.multiboot`/`.boot`, about 100 bytes, are left off the bar), alignment padding hatched; the decoded Multiboot header | A section lists its symbols with sizes |
| Call graph | Tree from `_start`: direct calls and tail jumps from the static disassembly; indirect calls marked | Toggle, expand/collapse all, search, hide library-only branches |
| Disassembly (right) | Instructions of the chosen function, its callers | Call and jump targets open that function; a click on a row's address or background (or Enter on the address) opens the instruction details below it |

## Instruction details

A click on a row opens a box under it; a second click, or a click on another row, closes or moves
it. One box at a time.

| Part | Content |
|------|---------|
| Title | Mnemonic and full name, what the instruction does in one sentence; the prefix (`rep`, `lock`); a note for common tricks (`xor eax, eax`, `test eax, eax`, `lea` as arithmetic) and 486 differences (`tzcnt`, `pause`, `ud2`) |
| This instruction | The sentence with this row's operands put in: "Copies EAX into the 4 bytes at ESP + 0x8" |
| Address | Function + offset and section; what the address is (the linear address of the first byte); the physical address, computed as address − VMA + LMA of the section; the length and the next address in memory (marked "not the next one that runs" after `jmp`, `ret`, `hlt`) |
| Machine code | The instruction's bytes, sliced from the section's `bytes` ([elfinfo](elfinfo.md)) |
| Operands | Each operand: register (role, size), memory (size, segment, address formula, "a slot on the stack"; for `lea` only the formula, no segment), constant (in decimal, and as a signed number when the top bit is set: 0xFFFFFF80 = −128), target. Then the ones the text does not show: ESP and the stack slot for `push`/`call`/`ret`, EDX:EAX for `mul`/`div`, ECX/EDI/ES for `rep stos` |
| Flags | The condition of a `jcc`/`setcc` in words, marked signed or unsigned; flags read; flags changed, with the value when it is fixed ("IF = 0"); flags left undefined |
| Control flow | For `call`, `ret`, `jmp`, branches, `hlt`: where it goes; the return address a `call` pushes |
| Before this instruction runs | Live view only, while QEMU is paused and the row is the live CPU's PC (not the replay cursor): the registers it uses, the computed memory address (with the segment base), whether a conditional jump is taken, where a `ret` returns |

Follow mode: a box opened on the PC row (the replay cursor, or the live CPU) moves with the PC,
also into other functions, and is scrolled into view with its row (the row wins when the box is
higher than the panel). While the PC is outside the kernel (firmware) the box is hidden; it comes
back when the PC returns. A box opened on another row stays until the panel shows another
function. A click that ends a text selection (to copy an address) does not open or close a box.
The box keeps to the panel's width, also after a resize (a CSS container query).

## Choices

| Choice | Why |
|--------|-----|
| Facts embedded as JSON in a `<script>` | `file://` pages cannot `fetch` local files in Chrome |
| `</` written as `<\/`, `<!--` broken up | Symbol names contain `<` and `>`; one holding `</script>` would end the script |
| Text set with `textContent`, never `innerHTML` | Same reason: names are data, not markup |
| Each function drawn in full once, at its shallowest place (breadth-first) | The graph has shared callees and cycles; a full tree repeats them without end. Other places show a link |
| Functions keyed by address, names only as labels | Names repeat (generic instances); a name key would mix up two functions |
| Indirect calls shown as a row "⤳ N indirect calls" | Their targets (for example our `write_str` behind `core::fmt::write`) are known only at run time; the recorded trace shows them |
| "Hide library branches that reach none of ours" on by default | Keeps a function if it is ours, makes an indirect call (which may reach ours), or reaches one of those; computed once by a reverse search. 151 of 258 tree rows remain |
| Header says "repo HEAD", not "commit" | The ELF does not record the commit it was built from; `-dirty` marks a changed work tree |
| CSS and JS in separate files, joined at build time | Easier to edit; the output is still one file |
| Counts of firmware phases are fixed numbers | Measured once (see [README](README.md)); the replay step replaces them with recorded ones |

The static call graph includes paths a boot never takes (the panic path, for example). The recorded
boot ([replay.md](replay.md)) shows the path actually taken.
