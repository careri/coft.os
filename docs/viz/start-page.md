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
| [`tools/viz/static/boot.html`](../../tools/viz/static/boot.html) | Template with five slots: `/*BOOT_CSS*/`, `/*BOOT_JS*/` (`boot.js`, `replay.js`, `live.js`), `/*ELFINFO*/null`, `/*TRACE*/null`, `/*LIVE*/false` (true only when [server.py](server.md) serves the page). Filled in one pass |
| [`tools/viz/static/boot.css`](../../tools/viz/static/boot.css) | Styles; light and dark follow the system setting |
| [`tools/viz/static/boot.js`](../../tools/viz/static/boot.js) | Draws the page from `FACTS` |
| [`tools/viz/static/replay.js`](../../tools/viz/static/replay.js) | The recorded boot from `TRACE`, if there is one: see [replay.md](replay.md) |
| [`tools/viz/static/live.js`](../../tools/viz/static/live.js) | The live QEMU section, only when `LIVE`: see [server.md](server.md) |
| [`tools/viz/test_build_page.py`](../../tools/viz/test_build_page.py) | Unit tests: slots filled, facts and trace round-trip, `</script>` in a name is harmless, a recording of another kernel is refused |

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
| Kernel image | Sections to scale from `__kernel_start` to `__kernel_end`, alignment padding hatched; the decoded Multiboot header | A section lists its symbols with sizes |
| Call graph | Tree from `_start`: direct calls and tail jumps from the static disassembly; indirect calls marked | Toggle, expand/collapse all, search, hide library-only branches |
| Disassembly (right) | Instructions of the chosen function, its callers | Call and jump targets open that function |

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
