# `tools/check_elf.py`: check the kernel ELF

[`tools/check_elf.py`](../../tools/check_elf.py) inspects a built kernel with `readelf`, `nm` and
`objdump`, and fails if it is not what Multiboot and a 486 need.

```sh
tools/check_elf.py                                  # target/i486-os/debug/kernel
tools/check_elf.py target/i486-os/release/kernel
```

Prints one `ok` or `FAIL` line per check (with up to 10 offending lines), and exits 0 only if all
checks pass.

| Check | Passes when | Why it matters |
|-------|-------------|----------------|
| ELF32 i386 executable | `readelf -h` shows `ELF32`, `Intel 80386`, type `EXEC` | QEMU's Multiboot loader only takes 32-bit ELF |
| Loaded at 0x100000 | The first `LOAD` segment's physical address is 1 MiB | Matches the linker script; below 1 MiB is BIOS and VGA memory |
| Entry point is `_start` | The ELF entry address equals the `_start` symbol | The CPU must start in our code, not in some other function |
| 486 instructions only, no FPU | No `cmov*`, `cmpxchg8b`, `rdtsc`, `cpuid`, `rdmsr`/`wrmsr`, `sysenter`, MMX/SSE registers or x87 `f*` instructions | The target says `cpu: i486` and soft float. A slip in [i486-os.json](target-spec.md) shows up here before it becomes a #UD in QEMU |
