# The process view: Ctrl+T, `ps` and `TASK_VIEW`

[`kernel/src/view.rs`](../../kernel/src/view.rs) shows what runs: one row per task, with the
process's fields where the task runs a user program. Three places use it:

| Where | How |
|-------|-----|
| Ctrl+T | Any time, whoever has the keys: kmain's key loop prints `^T` and the table ([terminal.md](terminal.md#who-gets-a-key)). At the kernel prompt the prompt and the half-typed line come back after it |
| `ps` | The kernel console's command prints the same table ([command-line.md](command-line.md)) |
| The visualiser | Reads the table from a running QEMU for the live page's Tasks panel ([../viz/tasks.md](../viz/tasks.md)) |

| Term | Meaning |
|------|---------|
| task | A kernel thread ([tasks.md](tasks.md)): id, state, ticks, name. Task 0 is kmain |
| process | A task running a user program ([process.md](process.md)): parent, fds, cwd, the child it waits for. Its pid is its task id |
| zombie | A process that has ended but whose parent has not yet collected it with `wait` |

## The table

```
 pid ppid state      ticks  name             cwd                  files waits
   0    - running     1086  kmain            -                        -     -
   1    - blocked        2  sh               /                        0     2
   2    1 ready        298  spin             /                        0     -
```

| Column | From | `-` when |
|--------|------|----------|
| pid | The task id | |
| ppid | `Process.parent` | Not a process, or started by the kernel's `run` (no parent) |
| state | The task's state: ready, running, blocked, exited | |
| ticks | Timer ticks the task was running when the timer came | |
| name | The task name (a program's: the last component of its path, 16 bytes at most) | |
| cwd | `Process.cwd`. Longer than 20 characters: `...` and its end | Not a process |
| files | Open files and directories (fd 3 and up) | Not a process |
| waits | The pid of the child it is blocked in `wait` for | Not waiting |

A zombie whose task is already reaped gets a row of its own: state `exited`, name `(ended)`.

## `TASK_VIEW`

The rows live in a `#[repr(C)]` table at the symbol `TASK_VIEW` (`#[unsafe(no_mangle)]`, so `nm`
finds it by that name). Every field is a 32-bit value or bytes, so its layout does not depend on
how Rust orders struct fields, and the visualiser can read it without knowing the scheduler's or
the process table's own layout, which stay free to change.

| Offset | Header field | |
|--------|--------------|--|
| 0 | `magic` | `0x56534154`, "TASV" in memory |
| 4 | `version` | 1; changes with the layout |
| 8 | `count` | Rows in use |
| 12 | `row_size` | 76 |
| 16 | `rows_max` | 64 (`tasks::MAX_TASKS`) |
| 20 | `sequence` | Refreshes so far |
| 24 | `rows` | `rows_max` rows |

| Offset in a row | Field | |
|-----------------|-------|--|
| 0 | `pid` | |
| 4 | `ppid` | `u32::MAX` for none |
| 8 | `state` | 0 ready, 1 running, 2 blocked, 3 exited (`tasks::State::code`) |
| 12 | `ticks` | |
| 16 | `files` | 0 for a task that is no process |
| 20 | `waits` | `u32::MAX` for none |
| 24 | `flags` | Bit 0: a process. Bit 1: the cwd was longer than 32 bytes and the row holds its end |
| 28 | `name` | 16 bytes, NUL-padded |
| 44 | `cwd` | 32 bytes, NUL-padded |

## Refreshing

| Who | When | How |
|-----|------|-----|
| The timer | Every 10 ticks (100 ms): `irq::handle` calls `view::tick(pit::tick())` before `tasks::preempt` | `refresh` with interrupts off, as every interrupt handler runs |
| `report` (Ctrl+T, `ps`) | Each time | Sets `READING`, refreshes with interrupts off, prints the rows, clears `READING` |

`refresh` copies the scheduler's tasks with `tasks::try_visit`, then adds each process's fields with
`process::try_visit`. Both take their lock with `try_lock`: every other holder of these locks has
interrupts off, so on one CPU the handler never finds them taken, and if it ever did, it would skip
this round rather than wait. The view then keeps its last content.

While `READING` is set the timer leaves the table alone, so the rows `report` prints all come from
the same refresh. Only task 0 reports (the key loop, the command line, the tests), so one flag is
enough.

The cost: every 100 ms, a walk over 64 task slots and the process table, and up to 64 row copies
of 76 bytes.

## Tests

| Test | Checks |
|------|--------|
| `view::the_layout_is_fixed` | Row size 76, `name` at 28, `cwd` at 44, the rows at 24 |
| `view::refresh_fills_the_header_and_task_0` | Magic, version, row size, rows_max; the sequence moves; row 0 is kmain, running, not a process |
| `view::report_prints_a_header_and_kmain` | The header, and kmain's row with `-` for ppid, cwd, files and waits |
| `view::a_long_cwd_shows_its_end` | A cut cwd shows as `...` and its last 17 characters; a short one as itself |
| `tasks::try_visit_lists_kmain_first` | The visitor sees task 0 first |
| `user::ctrl_c_follows_wait` | With `parent spin` running: parent blocked, waiting for spin, cwd `/`; spin's ppid is parent |
| [`test_tasks.py`](../toolchain/test-tasks.md) | `ps` while two tasks count; Ctrl+T at the kernel prompt after `ab`: `^T`, the table, then `> ab` again |
| [`test_shell.py`](../toolchain/test-shell.md) | Ctrl+T while `spin` runs under `sh`: sh blocked, waiting for spin; spin's parent is sh; Ctrl+C then still ends spin |
