# Ramdisk

Step 13. [`kernel/src/ramdisk.rs`](../../kernel/src/ramdisk.rs) gives the kernel read-only files:
the user programs and a few data files. `run.py` packs them into a tar archive
([run-py.md](../toolchain/run-py.md#user-programs)), QEMU loads it as a Multiboot module named
`ramdisk.tar` ([multiboot.md](multiboot.md#module-names)), and the kernel reads it in place.

## The tar format (ustar)

```
 offset 0     ┌───────────────────────┐
              │ header: 512 bytes     │  name, size (octal), checksum, type, "ustar"
              ├───────────────────────┤
              │ data                  │  size bytes, padded with zeros to a multiple of 512
              ├───────────────────────┤
              │ header of the next    │
              │ …                     │
              ├───────────────────────┤
              │ two zero blocks       │  the end
              └───────────────────────┘
```

| Header field | Offset, length | Used as |
|--------------|----------------|---------|
| name | 0, 100 | The file's name, up to the first NUL |
| size | 124, 12 | Octal digits: the data's length |
| checksum | 148, 8 | Octal: the sum of all 512 header bytes, counting this field as 8 spaces |
| type | 156, 1 | `0` or NUL: a regular file; anything else (a directory is `5`) is skipped |
| magic | 257, 6 | `ustar` |
| prefix | 345, 155 | The front of a long path; a header that uses it is skipped (flat names only) |

## Reading it

`init` (once, in `kmain` after `tasks::init`) finds the module, checks it lies in the direct map,
and walks the headers with `parse`. Each regular file goes into a table: its name and a slice of
its bytes, pointing straight into the module (no copy). The module's frames are reserved since
step 8 ([frames.md](frames.md)), so nothing overwrites them. The table is leaked, so names and
bytes are `'static`: a task can be named after its program.

| Case | Handling |
|------|----------|
| Not a regular file, name empty, over 31 bytes, not UTF-8, or with a prefix | Skipped, counted; one warning line at boot |
| More than 32 files | The rest skipped, counted |
| Bad magic, bad checksum, a field that is not octal, the archive ends inside a header or data | The walk stops there: one warning line at boot; the files before it are kept |
| No `ramdisk.tar` module (booted with `--no-user`) | The ramdisk is empty; `run` answers `no user programs (boot with run.py)` |

## Use

| Function | Gives | Used by |
|----------|-------|---------|
| `files()` | Every file, in archive order | `run` (the list, and a program by name) |
| `find(name)` | One file | `open` (step 13d) |
| `File::name()`, `File::bytes()` | The name; the bytes in place | The ELF loader ([elf.md](elf.md)) |

## Tests

| Test | Checks |
|------|--------|
| `the_ramdisk_reads_a_tar` | A tar built in the test: names, an empty file, a file over one block |
| `the_ramdisk_skips_what_it_cannot_keep` | A directory and a 32-byte name are skipped; the next file is kept |
| `the_ramdisk_stops_at_a_bad_header` | Bad checksum (the files before it kept), bad magic, a header without its data, no end blocks |
| `octal_fields` | Digits, leading spaces, a NUL or space at the end; 8 and an empty field refused |
| `the_ramdisk_holds_the_programs` | The real module: the five programs and `hello.txt`, in order |
