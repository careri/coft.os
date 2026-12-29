# `tools/check_elf.py`: check the kernel ELF

[`tools/check_elf.py`](../../tools/check_elf.py) inspects a built kernel with `readelf`, `nm` and
`objdump`, and fails if it is not what Multiboot and a 486 need. [`run.py`](run-py.md) runs it
before every boot, so `cargo run` never boots a kernel that fails it.

```sh
tools/check_elf.py                                  # target/i486-os/debug/kernel
tools/check_elf.py target/i486-os/release/kernel
tools/check_elf.py --user target/user/i486-os/debug/hello …   # user programs (step 12)
```

Prints one `ok` or `FAIL` line per check (with up to 10 offending lines).

| Exit status | Meaning |
|-------------|---------|
| 0 | All checks pass |
| 1 | A check failed |
| 2 | The kernel file or a tool (`readelf`, `nm`, `objdump`) is missing; one line says which |

## User programs (`--user`)

Each file is a user program ([user programs](../user/README.md)); each line starts with its name
(`ok    hello: …`). `run.py` runs this on every program before each boot.

| Check | Passes when |
|-------|-------------|
| ELF32 i386 executable | As for the kernel |
| Entry point is `_start` | As for the kernel |
| Loaded inside 0x400000–0x800000 | Every `LOAD` segment lies in the program window, as the kernel's ELF loader requires ([elf.md](../kernel/elf.md)) |
| 486 instructions only, no FPU | As for the kernel |

## Checks

| Check | Passes when | Why it matters |
|-------|-------------|----------------|
| ELF32 i386 executable | `readelf -h` shows `ELF32`, `Intel 80386`, type `EXEC` | QEMU's Multiboot loader only takes 32-bit ELF |
| Loaded at 0x100000 | The first `LOAD` segment's physical address is 1 MiB | Matches the linker script; below 1 MiB is BIOS and VGA memory |
| Entry point is `_start` | The ELF entry address equals the `_start` symbol | The CPU must start in our code, not in some other function |
| Higher half | Low `LOAD` segments (below 0xC0000000: `.multiboot`, `.boot`) have VMA = LMA, one holds the entry; every high one has VMA = LMA + 0xC0000000 | The loader loads by LMA and jumps to the entry with paging off; the boot stub only maps 0xC0000000 + physical ([paging.md](../kernel/paging.md)) |
| Multiboot 1 header | Magic `0x1BADB002` at a 4-byte aligned offset in the first 8 KiB of the file, and magic + flags + checksum = 0 | Otherwise QEMU refuses the kernel; this finds it without booting |
| 486 instructions only, no FPU | See the table below | The target says `cpu: i486` and soft float, and QEMU's `-cpu 486` does not trap everything a 486 lacks |

## What counts as "not a 486 instruction"

Only the mnemonic is matched (after prefixes such as `lock` or `rep`), so a symbol name like
`<cpuid>` in a `call` operand is not a false alarm. MMX/SSE registers are looked for in the operands.

| Rejected | Examples |
|----------|----------|
| Pentium and later | `cmov*`, `cmpxchg8b`, `rdtsc`, `rdpmc`, `rdmsr`/`wrmsr`, `cpuid`, `sysenter`/`sysexit`, `syscall`/`sysret` |
| Long `nop` (`0F 1F`, Pentium Pro and later) | `nop DWORD PTR [eax+0x0]`: a `nop` with an operand. Plain `nop` is fine |
| SIMD housekeeping and prefetch | `emms`, `fxsave`/`fxrstor`, `prefetch*`, `lfence`/`sfence`/`mfence`, `clflush`, `movnti` |
| Later extensions | `popcnt`, `lzcnt`, `movbe`, `endbr32`/`endbr64`, `rdrand`, `rdseed`, `xgetbv`/`xsetbv`, `xsave*`/`xrstor*` |
| MMX/SSE registers | any operand `mm0`–`mm7`, `xmm*`, `ymm*` |
| x87 FPU | any mnemonic starting with `f` (`fld`, `fstp`, `fadd`, ...) |

| Allowed on purpose | Why |
|--------------------|-----|
| `cmpxchg`, `xadd`, `bswap`, `invlpg` | New in the 486 |
| `ud2` | Raises #UD on every CPU, a 486 too; Rust uses it for "unreachable" |
| `pause` | Encoded as `rep nop`, which a 486 runs as a plain `nop` |
| `tzcnt` | Encoded as `rep bsf` (F3 0F BC). A 486 ignores the prefix and runs `bsf`, which gives the same result for any non-zero input. LLVM emits it for `trailing_zeros` only where the input can't be zero; the debug kernel has one, in `core::ptr::align_offset`. (`lzcnt` = `rep bsr` stays banned: `bsr` gives the highest set bit's index, not a count) |

## Unit tests

[`tools/test_check_elf.py`](../../tools/test_check_elf.py) tests the instruction filter and the
Multiboot check on hand-made input (valid and bad headers, each instruction class, symbol names in
call operands), the higher-half layout, and the user program window (`window_errors`):

```sh
tools/test_check_elf.py
```
