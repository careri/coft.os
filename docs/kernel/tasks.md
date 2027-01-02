# Kernel tasks: `tasks.rs`

[`kernel/src/tasks.rs`](../../kernel/src/tasks.rs) (step 11) lets several pieces of kernel code
run "at once" on one CPU. Each task has its own stack and saved registers; all share the kernel's
memory. The timer switches between them, so a busy task cannot stop the rest.

| Term | Meaning |
|------|---------|
| task | Kernel code with its own stack; task 0 is `kmain` |
| context switch | Save the running task's registers and stack pointer, load another task's |
| preemption | The timer interrupt switches tasks whether the running one wants it or not |
| yield | A task gives up the CPU on its own (`yield_now`) |
| round robin | Ready tasks take turns in a fixed order |
| time slice | How long a task runs before the timer switches it out: 1 tick, 10 ms |
| callee-saved | EBX, ESI, EDI, EBP: a called function must give them back unchanged (cdecl) |
| reap | Free a finished task's stack, from another task |
| blocked | Waiting for something (a key, step 13): never chosen until woken |
| wait queue | The tasks blocked until one thing happens |

## Tasks

| Part | What |
|------|------|
| `Task` | `id`, `name`, `state` (ready, running, exited), saved `esp`, `ticks` (timer ticks while it ran, for `ps`), `stack_top` (step 12: its `esp0`), `directory` (step 13: its page directory, the kernel PD for kernel tasks) |
| Table | 64 slots of `Option<Task>` in `SCHEDULER`. A slot never moves: its index is also the task's stack slot |
| Task 0 | `kmain` on the boot stack. `tasks::init` (after `heap::init`) makes it the running task; its idle loop is the command line |
| `spawn(name, entry, arg)` | Starts `entry(arg)` (`extern "C" fn(usize)`; step 12 passes a user program's index). Takes a free slot, maps its stack (4 frames), builds the first frame, adds the task as ready. Errors: too many tasks, out of memory (pages mapped so far are freed again) |
| `spawn_in(name, entry, arg, flags, directory)` | `spawn` with the first EFLAGS and a page directory (a user program's, step 13). The task owns the PD from then on; the reap frees it |
| `yield_now()` | Switch to the next ready task; this one stays ready |
| `exit()` | Mark this task exited and switch away; never returns. A task whose function returns exits |

## The switch

`switch_stacks(old_esp, new_esp)` is 12 instructions of assembly:

```
push ebp; push ebx; push esi; push edi    ; the callee-saved registers, on the old stack
mov [old_esp], esp                        ; remember where the old stack ends
mov esp, new_esp                          ; from here on: the other task's stack
pop edi; pop esi; pop ebx; pop ebp
ret                                       ; returns into the other task
```

Only the four callee-saved registers: `switch_stacks` is an ordinary function call, so the
compiler has already saved EAX, ECX and EDX if it needed them. Every task that is not running is
stopped inside `switch_stacks`, with its stack ending like this:

```
 switched out by yield_now            switched out by the timer
 ┌────────────────────────┐           ┌────────────────────────┐ stack top
 │ ... the task's frames  │           │ ... the task's frames  │
 │ yield_now, schedule    │           │ EFLAGS CS EIP (CPU)    │ the interrupt frame
 │ return address         │           │ error code, vector,    │
 │ EBP EBX ESI EDI        │ ◄─ esp    │ pusha, DS, ES (stub)   │
 └────────────────────────┘           │ interrupt_handler,     │
                                      │ irq::handle, preempt,  │
                                      │ schedule               │
                                      │ return address         │
                                      │ EBP EBX ESI EDI        │ ◄─ esp
                                      └────────────────────────┘
```

A task switched out by the timer goes on inside the timer handler when it is switched back in, and
its `iret` returns to the code the interrupt stopped. Measured in the debug build: a preempted
task uses 572 bytes of its 16 KiB stack (test `a_task_that_never_yields_is_preempted`).

## A new task's first frame

`spawn` writes six 32-bit values at the top of the new stack, so that `switch_stacks` "returns" into
`task_entry`:

```
 slot top (page-aligned)
   EFLAGS       0x202 (IF = 1); tests: 0x002
   task_entry   the return address of `ret`
   EBP  0
   EBX  entry   the task's function
   ESI  arg     its argument
   EDI  0       ◄─ esp = top − 24
```

`task_entry` does `popfd` (the first EFLAGS: a new task starts with interrupts on, even though the
switch to it ran with them off), `sub esp, 12; push esi` (the argument), `call ebx`, then
`call exit`. After `popfd`, ESP is the slot top; with the 12 bytes of padding and the argument, at
the entry of the task's function ESP + 4 is 16-aligned, as cdecl wants.

Tests start their tasks with IF = 0 (`spawn_with(.., FLAGS_NO_IF)`): the tests run with interrupts
off, a timer interrupt is always pending, and with IF = 1 it would switch at once and decide the
order of the tasks.

## The scheduler

```mermaid
flowchart TD
    timer["IRQ0 (100 Hz)"] --> irq["irq::handle: EOI first, pit::tick"]
    irq --> preempt["tasks::preempt: count a tick;<br/>slice used up?"]
    preempt -- yes --> schedule
    yield["yield_now"] --> schedule
    exit["exit"] --> schedule
    wait["wait_until (step 13)"] --> schedule
    schedule["schedule (interrupts off):<br/>1. reap exited tasks<br/>2. choose the next ready one<br/>3. states, current, slice, esp0"] --> switch["switch_stacks"]
```

| Rule | Why |
|------|-----|
| Round robin: the next ready slot after the current one, wrapping; the current task again if none | Simple and fair |
| `schedule(old_state)`: the running task becomes Ready (yield, the timer), Blocked (`wait_until`) or Exited (`exit`) | Only a Ready task may stay when nothing else is Ready; task 0 never blocks or exits, so a blocking task always finds task 0 at least |
| `schedule` runs with interrupts off | Nothing can run between choosing and switching |
| Everything is changed before `switch_stacks`, nothing after | A task that runs for the first time returns into `task_entry`, not into `schedule`: code after the switch would be skipped for it. Step 12 sets the TSS's `esp0` here, so an interrupt from ring 3 lands on the new task's kernel stack. Step 13 loads the new task's CR3 here too (and `MAIN.cr3`), when it differs |
| Reap at the start of `schedule` | Frees stacks (and process PDs, step 13) of exited tasks other than the running one: a task never frees the stack it runs on, nor the PD in CR3 |
| The lock guard is dropped before `switch_stacks` | The other task must be able to take it. With interrupts off and a static table, the pointer to the old task's `esp` stays valid |
| `preempt` does nothing before `tasks::init` | The timer runs from step 7 |
| Idle loop | With no input and another task ready, `kmain` calls `yield_now` instead of `hlt` (`tasks::others_ready`) |

## Blocking (step 13)

A task that waits for something must not use the CPU meanwhile. `WaitQueue` is a 64-bit mask of
task slots in a spin lock.

| Function | Does |
|----------|------|
| `wait_until(&queue, done) -> bool` | With interrupts off: while `done()` is false, add this task's slot to the queue and `schedule(Blocked)`. When woken it checks `done()` again. `true` once done; `false` if the task's end was asked for (Ctrl+C), so the caller gives up |
| `wake_all(&queue)` | Takes the mask (emptying the queue) and makes each Blocked task in it Ready |
| `state_of(id)` | A task's state and ticks (tests: a blocked task's ticks do not grow) |
| `request_kill(id)`, `kill_requested()` | Ctrl+C: set a task's flag, and make it Ready if Blocked; the flag of the running task. The task ends itself on its way back to ring 3 ([user-mode.md](user-mode.md#ctrlc)) |

```mermaid
sequenceDiagram
    participant R as reader task
    participant Q as wait queue
    participant K as kmain (task 0)
    R->>R: interrupts off; done()? no
    R->>Q: add my slot
    R->>K: schedule(Blocked): switch away
    Note over R: never chosen: no CPU used
    K->>K: a key arrives (hlt wakes), decode it
    K->>Q: push the byte, wake_all
    Q->>R: Ready
    R->>R: switched in later; done()? yes (takes the byte)
```

| Rule | Why |
|------|-----|
| `done()` runs with interrupts off, and the task blocks in the same interrupts-off stretch | A wake between the check and the block would be lost: the task would sleep with its byte already there |
| `done()` may take what it waited for (`terminal::read` takes the bytes inside it) | Two readers never both see one byte as there |
| A slot can stay in a queue after its task ended | A wake then finds the slot not Blocked (nothing happens) or a new task, which checks its own condition and blocks again |
| Wakes come from task code (kmain pushing a key) | Allowed from an interrupt handler too: every other holder of the queue and scheduler locks has interrupts off |

## Stacks

| Item | Value |
|------|-------|
| Window | 0xF1000000, right above the heap: 64 slots × 32 KiB = 2 MiB, one page table, reserved by `tasks::init` |
| Slot | Lower 16 KiB: guard, never mapped. Upper 16 KiB: the stack, 4 frames |
| Overflow | A push into the guard is a page fault on a stack that cannot take the fault's frame: a double fault on its own task, logged, as for the boot stack ([paging.md](paging.md)) |

## Locks and tasks

| Lock | Taken with | With tasks |
|------|-----------|------------|
| scheduler, heap, frames, paging | interrupts off | No switch while one is held |
| console (`vga::WRITER`, `serial::COM1_PORT`) | IF as the caller has it | A task that finds it taken spins until the next tick switches to the holder: at most one slice lost |
| panic path | `try_lock` | Unchanged |

| Rule | Why |
|------|-----|
| `yield_now` is never called with a lock held | The next task could wait for it forever. `schedule` `debug_assert`s that the heap, frames and paging locks are free |
| Never wait for a plain lock with interrupts off, unless every holder has interrupts off too | The holder cannot run again to let go |
| The timer handler may take the scheduler lock | Every other holder has interrupts off, so the handler never finds it taken |
| A test task does not print | Tests run with IF = 0: task 0 printing while a test task holds a console lock would wait forever |
| RTC and PIT reads are unlocked | Index/data port pairs; safe while only task 0 uses them. Still true after step 13: no syscall reads them. Lock them if other tasks ever do |

## Commands

| Command | Does |
|---------|------|
| `ps` | The process view: one line per task, with the process's fields where there is one ([view.md](view.md)). It reads the tasks with `try_visit` |
| `count [N]` | Two tasks, `count-a` and `count-b`, print `a 1` … `a N` and `b 1` … `b N` (N = 5 by default), 0.3 s apart. They busy-wait without yielding, so only the timer interleaves them |

## Tests

| Test | Checks |
|------|--------|
| `a_new_stack_frame_starts_in_task_entry` | The six 32-bit values `spawn` writes, ESP = top − 24 |
| `a_spawned_task_runs_and_exits` | One `yield_now` runs it to its end; the next reaps it |
| `yielding_tasks_take_turns` | Two tasks append with `yield_now` between: `ababab` |
| `a_task_that_never_yields_is_preempted` | With `sti`, task 0 waits with `hlt` until a spinning task has counted: only the timer can have switched; it then waits until only task 0 is left. Prints the stack depth |
| `an_exited_task_gives_its_stack_back` | 4 frames taken by `spawn`, all back after the reap; the stack no longer translates |
| `a_task_stack_has_a_guard_below_it` | The lowest stack page is mapped, the 16 KiB below it are not |
| `spawn_refuses_more_than_max_tasks` | 63 spawns fill the table, the next gives `TooManyTasks` and adds nothing; every stack frame comes back after the reap. Out of frames in `spawn` is not tested (the real allocator would have to run out) |
| `schedule_sets_esp0_and_passes_the_argument` | A task sees `esp0` = its own stack top and gets its argument (0x1234); back on task 0, `esp0` is the boot stack top |
| `schedule_loads_the_tasks_cr3` | A task spawned in a new PD sees CR3 and `MAIN.cr3` = its PD; back on task 0 both are the kernel PD; the reap frees the PD and the stack |
| `a_wait_queue_wakes_its_tasks` | Two tasks block on one queue: Blocked, never chosen; a wake with the condition still false puts them back to sleep; with it true both run to their end |
| `try_visit_lists_kmain_first` | `try_visit` (the process view's way in) sees task 0, running, named kmain, first |
| [`test_tasks.py`](../toolchain/test-tasks.md) | In QEMU: `count 20` interleaves, `ps` during and after, the uptime keeps growing for 10 s |

## Later

| Step | Change |
|------|--------|
| 13 | Done: the blocked state and wait queues. Locks for the RTC and PIT ports are still not needed: no syscall reads them, only task 0 does |
