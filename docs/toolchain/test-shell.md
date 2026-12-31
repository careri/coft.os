# Shell test: `test_shell.py`

[`tools/test_shell.py`](../../tools/test_shell.py) checks step 14 from outside: the shell `sh`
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
| 1b | `ls /bin` | The programs, then `[12]` |
| 2 | `hello` | `hello from ring 3`, `[18]` |
| 3 | `cat hello.txt` | The file, no code (it exits 0) |
| 4 | `parent` | `hello from ring 3`, `[118]` |
| 5 | `nosuch` | `sh: nosuch: not found` |
| 6 | `hello.txt` | `sh: hello.txt: not found` (not in `/bin`) |
| 6b | `/hello.txt` | `sh: /hello.txt: not a program` |
| 7 | `spin`, then Ctrl+C once it prints its line | `spin killed: Ctrl+C`, no code, a new prompt |
| 8 | Ctrl+C at the prompt | Exactly `^C`, a new prompt |
| 9 | `ab`, Ctrl+C, Enter | `ab^C`, a prompt, and Enter runs nothing: a second prompt |
| 10 | `ab`, Backspace, `c`, Enter | `sh: ac: not found` |
| 11 | 130 × `x` | `sh: ` + 127 × `x` + `: not found` |
| 12 | `help` | `built-ins: exit [CODE], help` and `programs:` with the programs in `/bin` |
| 13 | `exit abc` | `sh: exit: not a number` |
| 14 | `exit 3` | `sh exited (3)` and the kernel prompt |
| 15 | `ps` (kernel) | Only kmain |

Also checked: `sh killed` never appears (the shell's stack held).

Exits 0 if all checks pass, 1 if a check fails, 2 if the kernel or a tool is missing. Takes about
10 s.
