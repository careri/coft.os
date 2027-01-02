# ATA disk driver

Steps 13f and 17. [`kernel/src/ata.rs`](../../kernel/src/ata.rs) reads and writes sectors of the
primary IDE disk, where QEMU attaches a copy of `run.py`'s `disk.img`
([run-py.md](../toolchain/run-py.md#user-programs)). The ext2 file system goes through it
([ext2.md](ext2.md), step 15; until then a tar archive).

The driver is the simplest one that works: PIO (the CPU moves every 16-bit value through an I/O port),
polling (it reads the status register until the drive is ready), one sector per command, LBA28
addressing. Writing came with step 17. No DMA and no IRQ 14.

## Sectors

A sector is the smallest unit a disk reads or writes: 512 bytes, numbered from 0.

| Point | Detail |
|-------|--------|
| Size | 512 bytes on classic PC disks and on QEMU's IDE disk (newer physical disks use 4096 internally) |
| Address | Its number from the start of the disk, the LBA (logical block address): sector 0 is bytes 0–511, sector 1 bytes 512–1023, sector *n* bytes 512·*n* to 512·*n* + 511 |
| Whole sectors only | The drive cannot hand over 10 bytes from the middle. `read` always reads one full sector; `Inode::read_at` copies out the part asked for ([ext2.md](ext2.md#reading)) |
| One command | READ SECTORS (0x20) or WRITE SECTORS (0x30) with a count of 1: 256 16-bit values (512 bytes) on the data port |
| LBA28 | The sector number has 28 bits: at most 2^28 sectors, 128 GiB |

An ext2 block is two sectors (1024 bytes), so byte *b* of block *n* is in sector *n* × 2 + *b* / 512
([ext2.md](ext2.md#the-disk)):

```
sectors 0-1   block 0: the boot block (unused)
sectors 2-3   block 1: the superblock
sectors 4-5   block 2: the group descriptor table
…
sectors 10-…  block 5 on: the inode table, then data blocks
```

## The registers

The primary channel's registers are I/O ports ([ports.md](ports.md)):

| Port | Read | Write |
|------|------|-------|
| 0x1F0 | Data: 16 bits at a time | Data |
| 0x1F2 | | Sector count |
| 0x1F3, 0x1F4, 0x1F5 | LBA bits 0–7, 8–15, 16–23 (after IDENTIFY: the signature) | The same |
| 0x1F6 | | Drive/head: 0xA0 the master; 0xE0 \| LBA bits 24–27 the master in LBA mode |
| 0x1F7 | Status: BSY (bit 7), DRQ (bit 3), ERR (bit 0) | Command |
| 0x3F6 | Alternate status: the status without side effects | Device control: nIEN (bit 1) turns the drive's interrupt off |

## Finding the disk (`init`)

Once, at boot, from `ext2::init`, with interrupts off:

| Step | What | Why |
|------|------|-----|
| 1 | Write nIEN to device control | No IRQ 14: the driver polls |
| 2 | Select the master (0xA0), wait 400 ns | The BIOS may have left the slave selected; an absent slave's status reads 0 |
| 3 | Status 0xFF or 0: no disk | 0xFF: nothing on the bus; 0: no drive |
| 4 | Zero the count and LBA registers, send IDENTIFY (0xEC), wait 400 ns | The signature is read from the LBA registers after the command |
| 5 | Status 0: no disk; wait while BSY | |
| 6 | LBA mid or high not 0: not an ATA disk | ATAPI (a CD-ROM) and SATA drives put a signature there |
| 7 | Wait for DRQ (ERR: no disk), read the 256 words | |
| 8 | 16-bit values 60–61 (the ATA spec's "words"): the sector count LBA28 reaches | Kept; a read past it is refused |

The 400 ns wait is four reads of the alternate status: a drive needs that long after a command or
a drive select before its status means anything.

## Reading a sector (`read`)

`read(lba, &mut [u8; 512])`, with interrupts off and the driver's lock held for the one sector:

| Step | What |
|------|------|
| 1 | `lba` past the end: `OutOfRange`, nothing sent |
| 2 | Wait while BSY; drive/head: 0xE0 \| LBA bits 24–27; wait 400 ns; wait while BSY. A drive takes registers only when not busy (QEMU never is between commands; a real drive may be) |
| 3 | Count 1, LBA bits 0–23, then READ SECTORS (0x20); wait 400 ns |
| 4 | Poll the status, one loop of at most 1,000,000 reads: BSY → again; ERR → `Device`; DRQ → ready |
| 5 | `rep insw`: 256 16-bit values from the data port straight into the buffer |

`start(lba, command)` is steps 2–3, shared with `write`. `port::insw` takes a byte buffer, so the sector lands where it is wanted with no copy. A first
version read into `[u16; 256]` and copied the values into bytes in a loop: in the debug build that
loop made loading a program take 0.3–0.7 s instead of 0–20 ms.

Interrupts are off for one sector at a time, so a task switch never happens in the middle of a
command, and another task's read waits at most one sector.

## Writing a sector (`write`, step 17)

`write(lba, &[u8; 512])`, with interrupts off and the lock held:

| Step | What |
|------|------|
| 1 | `lba` past the end: `OutOfRange`, nothing sent |
| 2 | `start(lba, WRITE SECTORS 0x30)`: drive/head, count 1, LBA, command |
| 3 | Wait for DRQ (ERR: `Device`) |
| 4 | `rep outsw`: 256 16-bit values from the buffer to the data port ([ports.md](ports.md)) |
| 5 | Wait 400 ns, then until not BSY; ERR: `Device` |

The drive may keep the sector in its cache. `flush()` sends FLUSH CACHE (0xE7, no data phase) and
waits for it: after it, the sectors are on the medium (under QEMU: in the image file). ext2 flushes
once after each operation that writes ([ext2.md](ext2.md#write-order-and-the-lock)).

## Errors

| `DiskError` | When |
|-------------|------|
| `NoDisk` | `init` found none (booted with `--no-user`) |
| `OutOfRange` | The sector lies past the disk's end |
| `Device` | The drive set ERR |
| `Timeout` | BSY or no DRQ after 1,000,000 polls. With interrupts off: a dead real drive stops the timer that long; QEMU answers at once |

A disk error reaches a program as −EIO (5): from `read` on a file, `exec`, or as the exit status of
a child that failed to load ([syscalls.md](syscalls.md), [process.md](process.md)).

## QEMU

`-drive file=disk.run.PID.img,format=raw,if=ide,index=0,media=disk`: the primary master, writable.
It is `run.py`'s copy of `disk.img` for this run, checked with `e2fsck` and removed when QEMU
exits, so every run starts from the freshly built image ([run-py.md](../toolchain/run-py.md)).

## Tests

| Test | Checks |
|------|--------|
| `the_disk_is_found` | `sectors()` is set, a multiple of 128 (`run.py` rounds the image to 64 KiB) |
| `sector_2_holds_the_ext2_magic` | 0xEF53 at byte 56 of sector 2, the superblock |
| `reading_past_the_end_fails` | `OutOfRange`, the buffer untouched; the last sector still reads |
| `a_written_sector_reads_back` | The last sector changed, flushed, read back; then restored (the file system covers the whole image, so no sector is spare) |
| `writing_past_the_end_fails` | `OutOfRange` |
