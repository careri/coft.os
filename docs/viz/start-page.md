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
| [`tools/viz/static/boot.html`](../../tools/viz/static/boot.html) | Template with three slots: `/*BOOT_CSS*/`, `/*BOOT_JS*/`, `/*ELFINFO*/null` |
| [`tools/viz/static/boot.css`](../../tools/viz/static/boot.css) | Styles; light and dark follow the system setting |
| [`tools/viz/static/boot.js`](../../tools/viz/static/boot.js) | Draws the page from `FACTS` |
| [`tools/viz/test_build_page.py`](../../tools/viz/test_build_page.py) | Unit tests: slots filled, facts round-trip, `</script>` in a name is harmless |

| Option | Default | Meaning |
|--------|---------|---------|
| `kernel` | `target/i486-os/debug/kernel` | ELF to describe |
| `--json FILE` | — | Use facts `elfinfo.py -o FILE` wrote instead of running it |
| `-o FILE` | `target/viz/boot.html` | Output |

Exit status: 0 written, 2 missing kernel, JSON or binutils tool.

## What the page shows

| Panel | Content | Clicks |
|-------|---------|--------|
| Boot phases | Reset vector → SeaBIOS → option ROMs → Multiboot loader → kernel, with measured instruction counts (log-scale bars) | — |
| Physical addresses | Fixed PC regions plus the kernel image; not to scale | — |
| Kernel image | Sections to scale from `__kernel_start` to `__kernel_end`, alignment padding hatched; the decoded Multiboot header | A section lists its symbols with sizes |
| Call graph | Tree from `_start`: calls and tail jumps, from the static disassembly | Toggle, expand/collapse all, search, hide library-only branches |
| Disassembly (right) | Instructions of the chosen function, its callers | Call and jump targets open that function |

## Choices

| Choice | Why |
|--------|-----|
| Facts embedded as JSON in a `<script>` | `file://` pages cannot `fetch` local files in Chrome |
| `</` written as `<\/`, `<!--` broken up | Symbol names contain `<` and `>`; one holding `</script>` would end the script |
| Text set with `textContent`, never `innerHTML` | Same reason: names are data, not markup |
| Each function drawn in full once, at its shallowest place (breadth-first) | The graph has shared callees and cycles; a full tree repeats them without end. Other places show a link |
| "Hide `core::` and `alloc::` leaves" on by default | Keeps a function only if it is ours or reaches ours; 131 of 244 tree rows remain |
| CSS and JS in separate files, joined at build time | Easier to edit; the output is still one file |
| Counts of firmware phases are fixed numbers | Measured once (see [README](README.md)); the replay step replaces them with recorded ones |

The static call graph includes paths a boot never takes (the panic path, for example). The recorded
trace in the next step shows the path actually taken.
