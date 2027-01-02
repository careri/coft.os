# Kernel tests in QEMU: `testing.rs`

`cargo test` runs the kernel's own tests *inside the kernel*, booted in QEMU (step 4). There is
no OS underneath to run a normal test binary on, and Rust's normal test harness needs `std`.

```sh
~/.cargo/bin/cargo test
```

```text
running 172 tests
kernel::interrupts::tests::breakpoint_is_logged_and_goes_on ... breakpoint at 0x001076f3
ok
...
kernel::vga::tests::writes_character_and_colour ... ok
test result: ok. 172 passed
run.py: all kernel tests passed
```

## How it works

```mermaid
flowchart LR
    ct["cargo test"] --> build["the kernel built with cfg(test)<br/>file name kernel-HASH"]
    build --> run["run.py (cargo runner)<br/>test mode: headless, timeout"]
    run --> k["_start → kmain → test_main()<br/>each #[test_case]: name ... ok"]
    k -->|"all passed: out 0xF4, 0x10"| e33["QEMU exits 33 → run.py exits 0"]
    k -->|"a panic: out 0xF4, 0x11"| e35["QEMU exits 35 → run.py exits 1"]
    run -->|"timeout, or status 0 (triple fault)"| fail["run.py exits 1"]
```

| Part | Where | What it does |
|------|-------|--------------|
| `test = true` | [`kernel/Cargo.toml`](../../kernel/Cargo.toml) | `cargo test` builds the kernel binary a second time, with `cfg(test)` |
| `custom_test_frameworks` | [`main.rs`](../../kernel/src/main.rs), only with `cfg(test)` | A nightly feature: the compiler collects every `#[test_case]` function and passes them to `testing::run`, through a generated `test_main()`. `reexport_test_harness_main` gives that function its name |
| `test_main()` call | `kmain`, after the console, interrupt tables, PIC, timer, keyboard, the Multiboot magic check, `frames::init`, `paging::init`, `heap::init`, `tasks::init` and `ext2::init` (which finds the disk) | Tests run with a working console, the real frame allocator, the kernel's own page directory (no low mapping) and the heap. `test_main()` never returns, so the rest of `kmain` does not run in a test build |
| `run` | [`testing.rs`](../../kernel/src/testing.rs) | Prints `running N tests`, then each test's full path (`core::any::type_name`) and `ok`, all to COM1. Then exits QEMU with *Success* |
| Panic handler | `testing::panic`, used instead of the normal one in a test build | A failed `assert!` panics: it prints `[failed]` and the message, then exits QEMU with *Failed* |
| `exit_qemu` | `testing.rs` | Writes the code to I/O port 0xF4, QEMU's `isa-debug-exit` device. QEMU then exits with status (code << 1) \| 1 |
| Test mode | [`run.py`](../toolchain/run-py.md#test-mode) | Recognises the test build by its name, runs QEMU headless with a timeout, and turns its status into pass or fail |
| Linker script | [`build.rs`](../../kernel/build.rs) | `rustc-link-arg-bins` reaches the test build of the binary too, so it has the same layout, Multiboot header and `_start`. `check_elf.py` checks it as well |
| `panic-abort-tests` | [`.cargo/config.toml`](../toolchain/cargo-config.md) | The test build also uses `panic = abort`. Without it cargo builds a second `core` for the test profile, and the build fails with "duplicate lang item" |

### Exit codes

| Kernel writes | QEMU status | `run.py` |
|---------------|-------------|----------|
| 0x10 (`ExitCode::Success`) | 33 | exits 0: pass |
| 0x11 (`ExitCode::Failed`) | 35 | exits 1: "a kernel test failed" |
| nothing, QEMU exits normally or after a triple fault (`-no-reboot`) | 0 | exits 1: "triple fault or shutdown" |
| nothing, the kernel hangs | (killed after `--timeout`, default 60 s) | exits 1: "timeout" |

Neither code gives status 0 or 1, so a normal QEMU exit or a QEMU error can never look like a pass.

## Writing a test

Put the tests next to the code, in a `#[cfg(test)] mod tests`, and mark each with `#[test_case]`
(not `#[test]`):

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn from_bcd_reads_both_digits() {
        assert_eq!([0x00, 0x09, 0x10, 0x59, 0x99].map(from_bcd), [0, 9, 10, 59, 99]);
    }
}
```

| Rule | Why |
|------|-----|
| The heap works in tests | `heap::init` runs before the tests (step 10), so `Box`, `Vec`, `String` and `format!` are fine. Older tests (`rtc.rs`) still format into fixed buffers |
| Test hardware code on a stand-in when you can | `vga.rs`'s tests give a `Writer` an ordinary array instead of the screen at 0xB8000 |
| Test a CPU exception with `interrupts::expected::expect(vector, length)` | The handler counts it and resumes `length` bytes after the faulting instruction, instead of panicking ([interrupts.md](interrupts.md#testing-exceptions)) |
| Keep stack use small | All tests share the 16 KiB boot stack; a `[u16; 2000]` array (one screen) is fine |
| A type in `assert_eq!` needs `Debug` | The panic message prints both sides |

## Limits

| Limit | Effect |
|-------|--------|
| One boot for all tests | The first failure ends the run: there is no unwinding, so later tests do not run. A test that breaks the machine (a bad GDT) stops the rest |
| No filters | `cargo test rtc` does not pick tests: the kernel gets no command line from cargo |
| No `should_panic` | A panic always ends the run as a failure |
| Unit tests in the binary only | Integration tests (`kernel/tests/*.rs`, each its own kernel and QEMU) need the crate split into a library. That comes when a test needs a kernel of its own, such as a forced double fault at step 6 |

## Tests so far

The count grows with each step; `cargo test` prints it.

| Module | Tests |
|--------|-------|
| `testing` | The harness runs (`1 + 1 == 2`) |
| `gdt` | The selectors loaded, the GDTR (`sgdt`), the packed descriptors, `descriptor` splitting base and limit, the TSS descriptors (base, limit, busy bit) |
| `tss` | The task register, the double-fault task's entry, stack and selectors, no I/O bitmap |
| `idt` | The IDTR (`sidt`), each exception gate leads to its stub, the double-fault task gate, gates 32–47 lead to the IRQ stubs, vectors 48+ not present, `gate` splitting the offset |
| `interrupts` | `int3` logged and goes on; #DE, #UD and #GP (with its error code) caught and resumed; a double fault, twice; the exception, page-fault and nested messages; the double-fault task's message and its stack use; exception names |
| `rtc` | `from_bcd`; `convert` in all four modes, BCD or binary × 24-hour or 12-hour (12 AM is 0, 12 PM is 12, 1 PM is 13); `Display` pads every field |
| `vga` | Character and colour in a cell; wrapping at the end of a row; scrolling the text rows past the last one, the status row kept; backspace; a block for bytes outside printable ASCII |
| `pic` | Only the timer, keyboard, cascade and COM1 open (mask 0xFFE8); nothing in service between interrupts |
| `irq` | A spurious IRQ7 and IRQ15 counted without an EOI; an unexpected IRQ counted and acknowledged (software `int` with IF = 0) |
| `pit` | Channel 0 in mode 2 (read-back status); the count below the divisor; ticks arrive with `sti; hlt` |
| `keyboard` | `init` drains a byte left in the controller (8042 command 0xD2); letters, digits, releases; Shift and Caps Lock, a held Caps Lock not toggling; control and extended keys; fake shifts and Pause ignored |
| `ring` | The ring buffer's order, wrap and full case |
| `input` | COM1 bytes to keys: characters, CR LF as one Enter, control bytes, arrows, other sequences skipped, a lone ESC after 2 ticks |
| `serial` | A byte received in loopback raises IRQ4 and lands in the input |
| `command_line` | The editor (echo, Backspace, Ctrl-C, a full line, ignored keys); splitting name and arguments; the table sorted and found; the answers of `echo`, `time`, `uptime`, `help` (lines counted as written: it no longer fits a 512-byte `Text`), `mem` and an unknown command |
| `vga` (step 7b) | `clear_text` keeps the status row; the hardware cursor follows `print!` |
| `multiboot` | A fake MBI: the map walked by `size`, every reserved part found, the `mem_upper` fallback, `Range` arithmetic |
| `frames` | A fake map: reserved and partial frames kept out, the 32-bit values used, lowest first, bad frees refused, `fill`; the real allocator never returns a reserved frame |
| `heap` | The bump allocator; the free list (alignment, reuse, coalescing, splitting, full, a 200-block pattern); `Box`/`Vec`/`String`; growth by pages, also for an alignment above a page; a request over the limit |
| `sync` | `without_interrupts` restores IF, nested too |
| `tasks` | The first frame; spawn, run, exit, reap; yielding tasks take turns; a task that never yields is preempted (stack depth printed); the stack comes back; the guard below a stack; at most 64 tasks; `try_visit`. Test tasks start with IF = 0 and do not print ([tasks.md](tasks.md)) |
| `elf` | A hand-made ELF file read; each bad field refused with its own error ([elf.md](elf.md)) |
| `user` | The disk's programs run; `check_range`; the process view while `parent spin` runs; each program run to its end: hello exits 18 and every page and frame comes back, FS and GS are the kernel's after, badptr −14, cli and port #GP, kmem #PF; `run` refuses a second program. Program output appears between the test lines ([user-mode.md](user-mode.md)) |
| `ata` | The disk found, sector 0 a tar header, a read past the end refused ([ata.md](ata.md)) |
| `ext2` | Superblock checks; inodes, block pointers, holes, dirents, lookup and `lookup_from`, `entries_from`, `getdents` records and `struct stat` on images in memory; the real disk's tree, `/bin`'s records and `test/big.bin` across every kind of block pointer ([ext2.md](ext2.md#tests)) |
| `path` | `join`: normalizing and the 255-byte limit ([path.md](path.md)) |
| `process` | `spawn`'s refusals, `open`'s flags, `seek`, `resolve` from `/` ([process.md](process.md#tests)) |
| `syscall` | An unknown number, number 5 and `exit` from ring 0 give −ENOSYS; `write` gives −EINVAL and −EFAULT; each call's argument checks ([syscalls.md](syscalls.md#tests)) |
| `view` | The `TASK_VIEW` layout; a refresh fills the header and kmain's row; the `ps` table; a long cwd cut to its end ([view.md](view.md)) |
| `paging` | Paging and WP on; the kernel high; the low mapping gone (#PF, CR2); code and constants read-only (#PF error 3); data and the GDT writable; the direct map; the guard page; `map`/`unmap` with `invlpg`; both TSSs' CR3 |

Checked: a deliberately failing `assert_eq!` makes `cargo test` fail with the panic message and
"QEMU exited 35"; a test that halts forever fails after the timeout, and no QEMU is left.
