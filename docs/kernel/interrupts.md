# Interrupts and the IDT: `idt.rs`, `interrupts.rs`, `pic.rs`, `irq.rs`

When an instruction cannot go on (a divide by zero, an invalid opcode, a bad selector), the CPU
raises an *exception*: it looks up a handler in the Interrupt Descriptor Table (IDT) and runs it.
Without an IDT every exception becomes a triple fault: QEMU resets (exits, under `-no-reboot`)
with no message. Step 6 gives the kernel an IDT, a handler for every CPU exception, and a
double-fault handler that runs as its own task ([tss.md](tss.md)). Step 7 adds the hardware
interrupts: the timer ([pit.md](pit.md)) and the keyboard ([keyboard.md](keyboard.md)), through the
8259 PICs ([below](#hardware-interrupts-the-8259-pics)).

## The vectors

Vectors 0–31 are the CPU's, 32–47 the hardware interrupts (IRQ n is vector 32 + n), 0x80 the
syscall (step 12, [user-mode.md](user-mode.md)); the rest stay empty.

| Vector | Name | Error code | Typical cause | Handler |
|--------|------|------------|---------------|---------|
| 0 | #DE divide error | — | `div` by 0, or a quotient too big | panic |
| 3 | #BP breakpoint | — | `int3` | logs `breakpoint at EIP` on COM1, goes on |
| 6 | #UD invalid opcode | — | an instruction this CPU lacks, `ud2` | panic |
| 8 | #DF double fault | 0 | a fault while delivering another one | task gate: the [double-fault task](#the-double-fault) |
| 10 | #TS invalid TSS | selector | a task switch to a bad TSS | panic |
| 11 | #NP segment not present | selector or vector | a not-present segment or IDT gate | panic |
| 12 | #SS stack-segment fault | selector or 0 | a bad SS | panic |
| 13 | #GP general protection | selector or 0 | a bad selector, a privileged instruction in ring 3 (step 12) | panic |
| 14 | #PF page fault | access bits | from step 9: an unmapped or protected page; CR2 holds the address | panic with CR2 |
| 17 | #AC alignment check | 0 | only with CR0.AM and EFLAGS.AC (not used) | panic |
| others | 1, 2, 4, 5, 7, 9, 15, 16, 18–31 | — | debug, NMI, overflow, FPU, reserved | panic with their name |
| 32 | IRQ0, timer | — | the PIT, 100 times a second | `pit::tick` |
| 33 | IRQ1, keyboard | — | a key pressed or released | `keyboard::interrupt` |
| 36 | IRQ4, COM1 | — | a byte received ([serial.md](serial.md#receiving)) | `serial::interrupt` |
| 34–47, not 36 | IRQ2, 3, 5–15 | — | masked (IRQ2 is the cascade) | counted and acknowledged; IRQ7 and 15 may be [spurious](#spurious-irqs) |
| 0x80 | syscall | — | `int 0x80` from a user program | `syscall::dispatch` |

The CPU pushes an error code only for 8, 10–14 and 17 on a 486 (later CPUs add 21, 29 and 30).

## The gates

Each IDT entry is 8 bytes. `idt::gate(offset, selector, type)` packs one:

```text
 63           48 47     40 39    32 31         16 15           0
 ┌──────────────┬─────────┬────────┬─────────────┬──────────────┐
 │ offset 31:16 │  type   │   0    │  selector   │ offset 15:0  │
 └──────────────┴─────────┴────────┴─────────────┴──────────────┘
```

| Type | Byte | Used for | The CPU on entry |
|------|------|----------|------------------|
| Interrupt gate | 0x8E (present, DPL 0, 32-bit) | 0–47 except 8 | pushes EFLAGS, CS, EIP (and the error code), clears IF, jumps to `selector:offset` on the **current** stack (from ring 3: first switches to `ss0:esp0` and pushes SS, ESP) |
| Trap gate | 0xEF (present, **DPL 3**, 32-bit) | 0x80 | as an interrupt gate, but IF stays as it was. DPL 3 lets ring 3 use `int 0x80`; every other gate has DPL 0, so `int N` from ring 3 is a #GP |
| Task gate | 0x85 | 8 | switches to the TSS named by the selector (0x30): every register from that TSS, including ESP |
| Not present | 0 | 48–255 but 0x80 | using one raises #NP |

`idt::init` fills the table and loads it with `lidt` (limit 2047: 256 × 8 − 1). `kmain` calls it
right after `gdt::init`, before the tests, and writes `IDT loaded: exceptions 0-31, IRQs 32-47,
TSS 0x28, double-fault task 0x30` on COM1.

## From the CPU to Rust

```mermaid
flowchart TD
    fault["exception or IRQ, vector N"] --> gate["IDT[N]: interrupt gate"]
    gate --> stub["interrupt_stub_N<br/>push 0 (if the CPU pushed no error code)<br/>push N"]
    stub --> common["interrupt_common<br/>pusha, push DS, ES, FS, GS<br/>DS = ES = FS = GS = 0x10, cld<br/>call interrupt_handler(&mut Frame)"]
    common --> rust["interrupt_handler"]
    rust -->|"32 ≤ N ≤ 47"| irq["irq::handle(N − 32), return"]
    irq --> back
    rust -->|"0x80"| sys["syscall::dispatch, return"]
    sys --> back
    rust -->|"from ring 3, not NMI"| kill["user::kill: never returns"]
    rust -->|"#BP"| ret["count it, log it, return"]
    rust -->|"expected by a test"| skip["EIP += the instruction's length, return"]
    rust -->|"anything else"| panic["panic: name, error code, registers"]
    ret --> back["pop GS, FS, ES, DS, popa, drop N and the error code, iret"]
    skip --> back
```

The syscall has its own stub, `syscall_stub` (push 0, push 0x80), into the same common code. The 48 stubs come from one macro in `interrupts.rs`; each has `.type @function` and `.size`, so
the visualiser shows them as functions. A table of their addresses (`interrupt_stub_table` in
`.rodata`) feeds the IDT. The IRQ stubs push 0 like the exceptions without an error code, so every
frame has the same layout.

### The frame

`interrupt_common` leaves this on the stack and passes its address as `&mut Frame`:

| Offset | Field | Pushed by |
|--------|-------|-----------|
| 0 | GS (16 bits, upper half undefined) | `pushl %gs` |
| 4 | FS (same) | `pushl %fs` |
| 8 | ES (same) | `pushl %es` |
| 12 | DS (same) | `pushl %ds` |
| 16–44 | EDI, ESI, EBP, ESP, EBX, EDX, ECX, EAX | `pusha` |
| 48 | vector | the stub |
| 52 | error code | the CPU, or 0 from the stub |
| 56 | EIP | the CPU |
| 60 | CS | the CPU |
| 64 | EFLAGS | the CPU |
| 68, 72 | user ESP, SS: only from ring 3 | the CPU |

| Detail | Why |
|--------|-----|
| The interrupted ESP is `pusha`'s ESP + 20 (ring 0) | `pusha` saves ESP as it was before itself: below it are the vector and error code (8) and EIP, CS, EFLAGS (12). In ring 0 the CPU pushes no SS:ESP. `Frame::esp()` adds the 20 |
| From ring 3: the user ESP | `Frame::from_user()` is CS & 3 == 3. Then the CPU switched to `esp0` and pushed the user SS:ESP after EFLAGS; `Frame::esp()` reads that 32-bit value through a pointer (the field does not exist in a ring 0 frame, where nothing may be mapped above) |
| DS, ES, FS, GS are saved and reloaded | From step 12 an interrupt can come from ring 3 with user selectors in all four: the handler gets the kernel's, the program its own again on `iret` |
| `cld` | Rust code assumes the direction flag is clear; the interrupted code may have set it. `iret` restores the old EFLAGS |
| The common stub is in AT&T syntax | LLVM's Intel syntax assembles `push ds` as the 16-bit `pushw ds`, which shifts the whole frame by 4 bytes (seen as the vector in EAX). AT&T can say `pushl` |
| No stack alignment | No SSE: the i386 ABI needs only 4 bytes, which every push keeps |

### Handler rules

| Case | What happens |
|------|--------------|
| IRQ (vectors 32–47) | `irq::handle`, then return. Checked first, before the nesting count: an IRQ is not an error |
| Syscall (0x80) | `syscall::dispatch`, then return ([syscalls.md](syscalls.md)) |
| Back to ring 3 after either (step 13) | `end_if_asked`: if the frame is from ring 3 and Ctrl+C asked for the task's end, `user::kill_by_request` instead of returning ([user-mode.md](user-mode.md#ctrlc)) |
| Any exception from ring 3 but NMI | `user::kill`: the program ends, the kernel goes on ([user-mode.md](user-mode.md#killing-a-faulting-program)). Does not touch the nesting count |
| #BP | `BREAKPOINTS` + 1, `breakpoint at EIP` on COM1 (EIP − 1: the CPU already moved past the 1-byte `int3`), return. The line is written only if COM1's lock is free (`try_lock`): the breakpoint may hit code that holds it |
| Any other | `panic!` with the name, error code and registers (and CR2 for #PF). Returning would run the faulting instruction again |
| A fault inside the handler or the panic path | A depth counter sees the second entry. It prints one short line (`NESTED EXCEPTION N at EIP ...`) through the lock-free panic writers, without formatting the frame, and halts. Otherwise exception → panic → print → exception would repeat, the stack growing down through `.bss` and the kernel (there is no guard page before step 9) |

A panic message looks like:

```text
KERNEL PANIC: panicked at kernel/src/interrupts.rs:221:14:
CPU exception #GP general protection (13), error code 0x38
EIP 0x00101234  CS 0x0008  EFLAGS 0x00000002  ESP 0x0011df10
EAX 0x00000038  EBX ...
```

## The double fault

A double fault means the CPU could not deliver an exception: the second fault happened while
delivering the first (two "contributory" faults such as #DE then #NP, or a page fault while
delivering a page fault). Often the stack is the problem (from step 9: a stack overflow into the
guard page). An interrupt gate would push onto that same stack, fault a third time, and the CPU
resets: a triple fault.

So vector 8 is a **task gate**. The CPU saves the whole state of the interrupted code in the main
TSS and loads the double-fault TSS: a fresh stack, a fresh EIP ([tss.md](tss.md)). That task runs
`double_fault_entry`:

```text
double_fault_entry:
    mov esp, offset double_fault_stack_top
    call double_fault_task
    iretd
    jmp double_fault_entry
```

| Line | Why |
|------|-----|
| `mov esp` | A fresh stack each time; it also drops the error code (0) the CPU pushed |
| `call double_fault_task` | Rust: reads the interrupted EIP and ESP from the main TSS and panics with them |
| `iretd` | Only reached in a test (below). With NT = 1 it switches back to the main task (the back link) |
| `jmp` | The switch back saves *this* task's EIP (this `jmp`) and ESP into its TSS. The next double fault continues here, so it starts again from the top |

## Testing exceptions

`cargo test` runs these inside the kernel ([testing.md](testing.md)). A test announces the
exception it is about to cause with `interrupts::expected::expect(vector, length)`. The handler then
counts it, adds `length` to the saved EIP (skipping the faulting instruction) and returns, instead of
panicking.

| Test | Fault | Length |
|------|-------|--------|
| `breakpoint_is_logged_and_goes_on` | `int3`: no `expect` needed | — |
| `divide_error_is_caught` | `div ecx` with ECX = 0 | 2 |
| `invalid_opcode_is_caught` | `ud2` (invalid on every x86, the 486 too; `check_elf.py` allows it) | 2 |
| `general_protection_is_caught_with_the_selector` | `mov ds, eax` with 0x38, beyond the GDT: error code 0x38, DS unchanged | 2 (`mov ds, ax` would be 3: a 0x66 prefix) |
| `double_fault_is_caught_twice` | The #DE gate marked not present, then `div ecx`: #DE cannot be delivered (#NP), which is a double fault. The task sets the main TSS's saved EIP 2 bytes on and returns with `iretd`. Twice, so the second shows the task starts from the top again | 2 |

The messages themselves are tested on a made-up frame: the exception report (name, error code,
registers), the page-fault report with its address, and the one-line nested report.
`a_ring_3_frame_has_the_user_esp` puts a frame with CS = 0x1B before two more 32-bit values and checks
`from_user` and `esp`. In the
double-fault test the task also formats its own message, on its own stack, as a panic would. The
stack is filled with 0xA5 in `tss::init`, and the test checks how much was overwritten: 3544 bytes
in the debug build (`core` at opt-level 0), which is why the stack is 16 KiB, not the 4 KiB first
planned.

From step 9 the #PF message decodes its error code (`... address 0x00100000 (read, not present,
kernel)`), and the test hook also keeps CR2 (`expected::CR2`). The page-fault tests are in
[paging.md](paging.md#tests); a stack overflow into the guard page gives a logged #DF
([test_paging.py](../toolchain/test-paging.md)). The double-fault task's `iretd` back loads CR3
from the main TSS, so both TSSs hold the kernel page directory ([tss.md](tss.md)).

## Hardware interrupts: the 8259 PICs

A device asks for the CPU's attention by raising its IRQ line. A PC has two 8259A Programmable
Interrupt Controllers (PICs) for 16 lines; the slave's output goes into the master's IRQ2. The
master raises the CPU's interrupt pin and, when the CPU asks, names the vector: its base + the
line.

```mermaid
flowchart LR
    pit["PIT"] -->|IRQ0| master
    kbd["keyboard (8042)"] -->|IRQ1| master
    com1["COM1 (16550)"] -->|IRQ4| master
    slave["slave PIC<br/>IRQ8–15, base 40"] -->|IRQ2| master["master PIC<br/>IRQ0–7, base 32"]
    master -->|"INTR + vector"| cpu["CPU (if IF = 1)"]
```

| Part | What `pic.rs` does | Why |
|------|--------------------|-----|
| Remap | `init` sends ICW1–4: bases 32 and 40, the slave on IRQ2, 8086 mode. An `out` to port 0x80 between writes gives old PICs time | The BIOS leaves the master at base 8: IRQ0–7 would arrive as vectors 8–15, the CPU's exceptions (the timer would look like a double fault) |
| Mask | Only IRQ0 (timer), IRQ1 (keyboard), IRQ2 (cascade) and IRQ4 (COM1, step 7b) open: mask 0xFFE8 | No handler exists for the others |
| EOI | `eoi(irq)`: 0x20 to the slave for IRQ8–15, then to the master | Until the EOI the PIC delivers nothing of the same or lower priority |

Ports: master 0x20 (command) and 0x21 (data, the mask), slave 0xA0 and 0xA1.

### The IRQ handler, `irq::handle`

| Order | Step | Why |
|-------|------|-----|
| 1 | A spurious IRQ7 or IRQ15? Count it in `SPURIOUS` and return | [Below](#spurious-irqs) |
| 2 | EOI | First, not last: from step 11 the timer handler may switch to another task and come back much later. IF stays 0 until `iret`, so no new interrupt comes in between |
| 3 | `COUNTS[irq]` + 1 | Per-line counts, for tests and debugging |
| 4 | IRQ0: `view::tick(pit::tick())` (every 10 ticks a refresh of the process view, [view.md](view.md)), then `tasks::preempt()`; IRQ1: `keyboard::interrupt()`; IRQ4: `serial::interrupt()` | The device's own work. `preempt` may switch to another task: the handler, with its frame on this task's stack, goes on when this task runs again ([tasks.md](tasks.md)) |

**Interrupt handlers take no lock that code with interrupts on may hold.** On one CPU, a handler
waiting for a lock that the interrupted code holds waits forever. So the handlers only touch
atomics (the tick count, the counters) and the lock-free ring buffers of the keyboard and COM1.
All printing happens in the idle loop, never in a handler. The one lock (step 11): the timer's
`tasks::preempt` takes the scheduler lock, which every other holder takes with interrupts off, so
the handler never finds it taken.

### Spurious IRQs

If a line drops again before the CPU asks for the vector, the PIC still has to answer and reports
its lowest priority line: IRQ7 (master) or IRQ15 (slave). Such an IRQ is not in the PIC's
In-Service Register (read with OCW3 0x0B), which is how `pic::is_spurious` tells it apart. It must
get no EOI from its own PIC: that would end a real interrupt in service. A spurious IRQ15 still
needs an EOI to the master, which did see the cascade line.

## Turning interrupts on: the idle loop

`kmain` sets up the PIC, the PIT and the keyboard with IF = 0, prints, calls `boot_done()` (an empty
marker function where the tools stop: [test-boot.md](../toolchain/test-boot.md)), then `sti` and
`interrupts on: PIT 100 Hz, keyboard` on COM1. Then it runs `idle()` for good:

```text
loop:
    cli
    look: has the uptime second changed? is a scancode waiting?
    nothing: another task ready? sti; yield_now   (step 11)
             else sti; hlt    (sleep until the next interrupt)
    else:    sti; show the uptime on the status row, hand the keys to the command line
```

| Detail | Why |
|--------|-----|
| `cli` before the check | An interrupt between the check and `hlt` would be handled first, and the `hlt` would then sleep past its result |
| `sti; hlt` back to back | `sti` takes effect after the next instruction, so an interrupt that is already waiting arrives after `hlt` started and wakes it |
| Printing outside `cli` | The VGA and COM1 locks are taken with interrupts on; the handlers take none, so they cannot wait on them |

## Tests

| Test | Checks |
|------|--------|
| `idt::hardware_interrupt_gates_lead_to_their_stubs` | Gates 32–47 are interrupt gates to `interrupt_stub_32..47` |
| `idt::vectors_above_the_irqs_are_not_present` | 48 and 255 are empty |
| `pic::only_timer_keyboard_cascade_and_com1_are_open` | The mask reads 0xFFE8 |
| `pic::nothing_is_in_service_between_interrupts` | ISR = 0: every EOI was sent |
| `irq::a_spurious_irq7_is_counted_without_eoi`, `..._irq15_...` | `int 0x27` / `int 0x2F` with nothing in service: `SPURIOUS` + 1, the line's count unchanged |
| `irq::an_unexpected_irq_is_counted_and_acknowledged` | `int 0x25`: `COUNTS[5]` + 1, ISR still 0 |
| `pit::ticks_arrive` | With `sti; hlt` the tick count grows ([pit.md](pit.md)) |
| [`test_keyboard.py`](../toolchain/test-keyboard.md) | In a running QEMU: typed keys reach the command line and the uptime grows |
