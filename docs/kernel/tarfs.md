# Tar file system

Steps 13, 13f. [`kernel/src/tarfs.rs`](../../kernel/src/tarfs.rs) gives the kernel read-only files:
the user programs and a few data files. `run.py` packs them into a tar archive, `disk.tar`
([run-py.md](../toolchain/run-py.md#user-programs)), and QEMU attaches it as the primary IDE disk.
The kernel reads it sector by sector through the ATA driver ([ata.md](ata.md)).

Until step 13f the archive was a Multiboot module in RAM, the *ramdisk*. That put the whole archive
(1.8 MB) below the 4 MiB boot mapping, next to the kernel; on the disk it takes no memory.

## The tar format (ustar)

```
 sector 0     ┌───────────────────────┐
              │ header: 512 bytes     │  name, size (octal), checksum, type, "ustar"
              ├───────────────────────┤
 sector 1     │ data                  │  size bytes, padded with zeros to a multiple of 512
              ├───────────────────────┤
              │ header of the next    │
              │ …                     │
              ├───────────────────────┤
              │ two zero blocks       │  the end
              └───────────────────────┘
```

A tar block is 512 bytes, the same as a sector: every header is one sector, and every file's data
starts at the sector after its header.

| Header field | Offset, length | Used as |
|--------------|----------------|---------|
| name | 0, 100 | The file's name, up to the first NUL |
| size | 124, 12 | Octal digits: the data's length |
| checksum | 148, 8 | Octal: the sum of all 512 header bytes, counting this field as 8 spaces |
| type | 156, 1 | `0` or NUL: a regular file; anything else (a directory is `5`) is skipped |
| magic | 257, 6 | `ustar` |
| prefix | 345, 155 | The front of a long path; a header that uses it is skipped (flat names only) |

## Reading the headers

`init` (once, in `kmain` after `tasks::init`) calls `ata::init`, then walks the headers with
`parse`: it reads only the header sectors, and skips over each file's data. Each regular file goes
into a table: its name, its first data sector and its size. The table is leaked, so names are
`'static`: a task can be named after its program.

`parse` takes the sector reader as an argument, so the tests run it over an archive in memory.

| Case | Handling |
|------|----------|
| Not a regular file, name empty, over 31 bytes, not UTF-8, or with a prefix | Skipped, counted; one warning line at boot |
| More than 32 files | The rest skipped, counted |
| Bad magic, bad checksum, a field that is not octal, the disk ends inside a header or data, a disk error | The walk stops there: one warning line at boot; the files before it are kept |
| No disk (booted with `--no-user`) | No files; `run` answers `no user programs (boot with run.py)` |

## Reading a file

`File::read_at(offset, buffer)` reads up to `buffer.len()` bytes from `offset`. It reads each
sector the range touches into a 512-byte buffer on the stack and copies the part asked for, so the
caller's buffer needs no alignment. It returns the count: 0 at or past the end of the file. A disk
error is returned as `DiskError` ([ata.md](ata.md#errors)).

| Caller | Reads |
|--------|-------|
| `process::headers` | The first page (≤ 4096 bytes) into a fresh frame, for the ELF headers ([elf.md](elf.md)) |
| `user::map_segments` | Each segment's file bytes straight into the frame of the page they go to ([user-mode.md](user-mode.md#running-a-program)) |
| The `read` syscall | Up to 256 bytes from the fd's offset ([syscalls.md](syscalls.md)) |

## Use

| Function | Gives | Used by |
|----------|-------|---------|
| `files()` | Every file, in archive order | `run` (the list), `listdir` |
| `find(name)` | One file | `spawn`, `open` ([process.md](process.md)) |
| `File::name()`, `File::size()` | The name; the size in bytes | `run`'s list, the loader |
| `File::read_at(offset, buffer)` | Bytes from the disk | See above |
| `report(out)` | The `disk` command: `summary`'s line, `mounted at /: tar, read-only, no directories`, then each file's name, size and data sectors | `command_line` ([command-line.md](command-line.md)) |
| `summary(out)` | The boot line, after the heap's: `disk: ATA primary master, 4040 sectors (2020 KiB); tar: 13 files, 2056753 bytes`, or `disk: none (boot with run.py to attach disk.tar)` | `kmain` |

## Tests

| Test | Checks |
|------|--------|
| `the_tar_is_read_from_sectors` | A tar built in the test: names, an empty file, a file over one sector |
| `the_tar_skips_what_it_cannot_keep` | A directory and a 32-byte name are skipped; the next file is kept |
| `the_tar_stops_at_a_bad_header` | Bad checksum (the files before it kept), bad magic, a header without its data, no end blocks, a disk error |
| `read_at_reads_any_part` | Across a sector boundary, up to the end, at the end, past the end |
| `octal_fields` | Digits, leading spaces, a NUL or space at the end; 8 and an empty field refused |
| `the_report_lists_every_file` | The real disk: two lines, then one per file, `hello` at sector 1 |
| `the_summary_names_the_disk_and_its_files` | The boot line without a disk, and for 40 sectors with two files |
| `the_files_are_on_the_disk` | The real disk: the programs and `hello.txt`, in order, inside the disk; `hello.txt`'s text, `hello`'s ELF magic |
