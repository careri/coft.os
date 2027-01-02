# User mode test: `test_user.py`

[`tools/test_user.py`](../../tools/test_user.py) checks step 12 from outside: user programs run in
ring 3, call the kernel, and die alone ([user-mode.md](../kernel/user-mode.md)).

```sh
tools/test_user.py [path/to/kernel]
```

## How it works

One boot with COM1 on a socket (run.py builds the programs and packs them into the disk image), run to
`kernel::boot_done`, then to the prompt. Over COM1:

| # | Typed | Expected |
|---|-------|----------|
| 1 | `run` | The programs in `/bin` with their sizes |
| 2 | `run hello`, `uptime` | `hello from ring 3`, `hello exited (18)` |
| 3 | `run badptr`, `uptime` | `badptr exited (-14)` and nothing printed |
| 4 | `run cli`, `uptime` | `cli killed: CPU exception #GP general protection (13)` |
| 5 | `run port`, `uptime` | `port killed: CPU exception #GP general protection (13)` |
| 6 | `run kmem`, `uptime` | `kmem killed: CPU exception #PF page fault (14), error code 0x5, address 0xc0100000 (read, protection, user)` |
| 7 | `run ownmem`, `uptime` | `ownmem exited (1)`: its own address space |
| 8 | `run readkey`, then `x` | Nothing until the key (it blocks in `read`), then `readkey exited (120)` and the prompt |
| 9 | `run cat hello.txt`, `uptime` | The file's text, `cat exited (0)` |
| 10 | `run ls`, `uptime` | The entries of `/`: `lost+found`, `bin`, `hello.txt`, `ls exited (3)` |
| 10b | `run ls /bin`, `uptime` | The programs, `ls exited (21)` |
| 11 | `run parent`, `uptime` | `hello from ring 3` (the child), `parent exited (118)`; no `hello exited` line (it has a parent) |
| 12 | `run spin`, then Ctrl+C (0x03) once it prints `spin: spinning until Ctrl+C` | `spin killed: Ctrl+C` |
| 13 | `run parent spin`, then Ctrl+C once spin prints its line (parent is then in `wait`) | `spin killed: Ctrl+C`, `parent exited (200)`: the child it waits for ends, not the parent |
| 14 | `run hello.txt`, `uptime` | `run: hello.txt: no such program` (a name without `/` is looked for in `/bin`) |
| 14b | `run /hello.txt`, `uptime` | `run: /hello.txt: bad ELF: no ELF magic` (a text file) |
| 14c | `run stat /hello.txt`, `uptime` | `/hello.txt: inode N, file, SIZE bytes, links 1, mode 0644, uid 0, gid 0`, `stat exited (0)` |
| 14d | `run fstest`, `uptime` | `fstest exited (0)`, no `failed` line: every step 16 check passed |
| 14f | `run wtest`, `uptime` | `wtest exited (0)`, no `failed` line: every step 17 check passed ([files.md](../user/files.md#wtest)) |
| 14e | `run ls /hello.txt`, `uptime` | `ls exited (-20)` (−ENOTDIR) |
| 15 | `ps` | Only kmain |

A program started by `run` is in the foreground: the next prompt comes once it has ended. Its lines
are found by pattern anywhere in the COM1 text, not by position.

## Checks

| Check | Passes when |
|-------|-------------|
| `run` lists | The programs in `/bin`: hello, badptr, cli, port, kmem, ownmem, readkey, cat, ls, parent, spin, sh, stat, fstest, mkdir, rm, rmdir, touch, cp, put, wtest, in that order |
| hello printed its line | `hello from ring 3` on a line of its own (perhaps after the prompt) |
| badptr printed nothing | Its exit line came, its text did not |
| Each program ended | Its last line (table above) came, and `uptime` answered after it: the kernel goes on |
| `ps` after | Only kmain: every program task was reaped |

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing. Takes about
5 s.
