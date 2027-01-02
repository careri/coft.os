# The Tasks panel: `tasks.py` and `tasks.js`

The live page shows the kernel's process view: one row per task, as Ctrl+T prints it
([../kernel/view.md](../kernel/view.md)). The kernel keeps the rows in the table `TASK_VIEW` and
refreshes it every 100 ms. The server reads it at each stop and at each check while the kernel runs.

| File | Job |
|------|-----|
| [`tools/viz/tasks.py`](../../tools/viz/tasks.py) | Reads the table: the header, then the rows in use; checks magic, version and row size; turns the rows into JSON |
| [`tools/viz/server.py`](../../tools/viz/server.py) | Finds `TASK_VIEW` among the kernel's symbols (elfinfo's `nm` list), reads it in `_read`, and puts it in the state as `tasks` and `tasks_note` ([server.md](server.md)) |
| [`tools/viz/static/tasks.js`](../../tools/viz/static/tasks.js) | `taskRows(tasks, previous)`: the cells of each row and its marks |
| [`tools/viz/static/live.js`](../../tools/viz/static/live.js) | `renderTasks`: the table under COM1; the Ctrl+T button next to Ctrl+C |

## Reading the table

`TASK_VIEW` is kernel data in the higher half, at a virtual address above 0xC0000000. The kernel
maps it at physical address = virtual − 0xC0000000, so the server reads it with the monitor's `xp`
(physical), which works whatever page directory is loaded at that moment. Two reads per state:

| Read | Size |
|------|------|
| `xp /6wx ADDR` | The header: magic, version, count, row size, rows_max, sequence |
| `xp /Nwx ADDR` | The header again and the `count` rows in use (24 + 76 × count bytes) |

## The state

| Key | Value |
|-----|-------|
| `tasks` | `{"sequence": N, "rows": [...]}`, or `null` |
| `tasks_note` | Why `tasks` is `null`, else `null` |

| Row key | Value |
|---------|-------|
| `pid`, `ticks` | Numbers |
| `ppid`, `waits` | A pid, or `null` |
| `state` | `ready`, `running`, `blocked`, `exited` |
| `name` | Text |
| `process` | `true` for a task running a user program |
| `cwd`, `files` | For a process; `null` otherwise. A cut cwd starts with `...` |

| `tasks_note` | When |
|--------------|------|
| `no TASK_VIEW in this kernel` | A kernel built before the view, or elfinfo could not read the symbols |
| `bad magic 0x…` | Before the kernel is in memory (QEMU at the reset vector has it loaded already, so rare) or a wrong address |
| `version N, this viewer reads 1`, `rows of N bytes…` | The kernel and the viewer disagree on the layout |

## The panel

Columns as in Ctrl+T: pid, ppid, state, ticks, name, cwd, files, waits; `-` for none.

| Mark | Row |
|------|-----|
| Accent colour | The running task |
| Shaded | A row whose values changed since the last state shown, or a new pid |

The first view after Start marks only the running task. The panel shows nothing when the state has
no `tasks` (no QEMU) and the note next to its heading says why.

The recorded boot (replay) has no Tasks panel: record.py records the boot up to `boot_done`, before
any task but kmain exists.

## Tests

| Test | Checks |
|------|--------|
| [`test_tasks.py`](../../tools/viz/test_tasks.py) | Sizes 24 and 76; a sample table parsed (`null`s, `...` for a cut cwd); each bad header; `read` asks for the header and then exactly the rows in use; a missing value is an error |
| [`test_server.py`](../../tools/viz/test_server.py) `Tasks` | A kernel without the symbol: `tasks` null and the note; with the symbol, the rows from the fake `xp`; a bad magic gives a note |
| [`test_tasks_js.py`](../../tools/viz/test_tasks_js.py) | `taskRows` in node or headless Chrome: cells in column order, marks on the first and on a later view, no rows without a view |
