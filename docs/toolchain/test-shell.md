# Shell test: `test_shell.py`

[`tools/test_shell.py`](../../tools/test_shell.py) checks steps 14, 16 and 17 from outside: the shell `sh`
runs in ring 3, runs programs and comes back to its prompt ([shell.md](../user/shell.md)).

```sh
tools/test_shell.py [path/to/kernel]
```

## How it works

One boot with COM1 on a socket (run.py builds the programs and packs them into the disk image), run
to `kernel::boot_done`, then to the kernel prompt `> `. `run sh` is typed, then lines at the shell's
prompt `$ `. Each line's output is the COM1 text up to the next `$ `.

The kernel's key ring holds 64 bytes, so text is typed in parts of 32 bytes, each once the shell has echoed all before it.

| # | Typed | Expected |
|---|-------|----------|
| 1 | `ls` | `lost+found`, `bin`, `hello.txt`, then `[3]` (ls exits with the entry count) |
| 1b | `ls /bin` | The programs, then `[21]` |
| 2 | `hello` | `hello from ring 3`, `[18]` |
| 3 | `cat hello.txt` | The file, no code (it exits 0) |
| 4 | `parent` | `hello from ring 3`, `[118]` |
| 5 | `nosuch` | `sh: nosuch: not found` |
| 6 | `hello.txt` | `sh: hello.txt: not found` (not in `/bin`) |
| 6b | `/hello.txt` | `sh: /hello.txt: not a program` |
| 6c | `/hello.txt/x` | `sh: /hello.txt/x: not found` (−ENOTDIR) |
| 6d | `pwd`; `cd /bin`; `pwd` | `/`; nothing; `/bin` |
| 6e | `ls` (in `/bin`) | The programs, then `[21]`: ls gets the shell's cwd |
| 6f | `./hello` | `hello from ring 3`, `[18]`: a path from the cwd |
| 6g | `cat ../hello.txt` | The file: cat's cwd is `/bin` too |
| 6h | `cd ..`; `pwd` | Nothing; `/` |
| 6i | `cd nosuch`; `cd hello.txt` | `sh: cd: nosuch: not found`; `sh: cd: hello.txt: not a directory` |
| 6j | `cd bin`; `cd`; `pwd` | Nothing; nothing; `/` (no argument goes to `/`) |
| 6k | `stat /bin/hello` | One line: `/bin/hello: inode N, file, SIZE bytes, links 1, mode 0755, uid 0, gid 0` |
| 6l | `mkdir /d`; `put /d/a hi there`; `cat /d/a` | Nothing; nothing; `hi there` ([files.md](../user/files.md)) |
| 6m | `cp /d/a /d/b`; `ls /d`; `cat /d/b` | Nothing; `a`, `b`, `[2]`; `hi there` |
| 6n | `rmdir /d` | `rmdir: /d: error -39`, `[-39]` (−ENOTEMPTY) |
| 6o | `rm /d/a /d/b`; `rmdir /d`; `ls /d` | Nothing; nothing; ends with `[-2]` (−ENOENT) |
| 7 | `spin`, then Ctrl+C once it prints its line | `spin killed: Ctrl+C`, no code, a new prompt |
| 7b | `spin`, then Ctrl+T (0x14) once it spins, then Ctrl+C | `^T` and the process view: `sh` blocked, waiting for spin's pid; spin's ppid is sh's pid, its cwd `/`, running or ready. Ctrl+T does not reach spin; Ctrl+C then kills it ([view.md](../kernel/view.md)) |
| 8 | Ctrl+C at the prompt | Exactly `^C`, a new prompt |
| 9 | `ab`, Ctrl+C, Enter | `ab^C`, a prompt, and Enter runs nothing: a second prompt |
| 10 | `ab`, Backspace, `c`, Enter | `sh: ac: not found` |
| 11 | 130 × `x` | `sh: ` + 127 × `x` + `: not found` |
| 12 | `help` | `built-ins: cd [DIR], exit [CODE], help, pwd` and `programs:` with the programs in `/bin` |
| 13 | `exit abc` | `sh: exit: not a number` |
| 14 | `exit 3` | `sh exited (3)` and the kernel prompt |
| 15 | `ps` (kernel) | Only kmain |

Also checked: `sh killed` never appears (the shell's stack held).

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing. Takes about
10 s.
