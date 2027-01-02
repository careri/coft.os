//! The ATA (IDE) disk driver (step 13f; writes step 17): the primary master, PIO, polling.
//!
//! QEMU attaches the disk image `run.py` builds (`-drive …,if=ide`) as the primary master. The
//! driver talks to it through I/O ports: it writes a sector number and a command, waits until the
//! drive says a sector is ready (DRQ), then reads its 256 16-bit values from the data port (`rep insw`).
//! Interrupts from the drive are off (nIEN): the driver polls the status register. See
//! `docs/kernel/ata.md`.

use core::fmt;

use crate::port::{inb, insw, outb, outsw};
use crate::sync::{without_interrupts, SpinLock};

pub const SECTOR_SIZE: usize = 512;

// The primary channel's registers.
const DATA: u16 = 0x1F0;
const SECTOR_COUNT: u16 = 0x1F2;
const LBA_LOW: u16 = 0x1F3;
const LBA_MID: u16 = 0x1F4;
const LBA_HIGH: u16 = 0x1F5;
const DRIVE: u16 = 0x1F6;
const STATUS: u16 = 0x1F7; // read
const COMMAND: u16 = 0x1F7; // write
const CONTROL: u16 = 0x3F6; // write: device control; read: alternate status

// Status bits.
const ERR: u8 = 1 << 0;
const DRQ: u8 = 1 << 3;
const BSY: u8 = 1 << 7;

/// Device control: no interrupts from the drive.
const NIEN: u8 = 1 << 1;
/// Drive/head: the master, with LBA bits 24-27 in the low nibble.
const MASTER: u8 = 0xA0;
const MASTER_LBA: u8 = 0xE0;

const IDENTIFY: u8 = 0xEC;
const READ_SECTORS: u8 = 0x20;
const WRITE_SECTORS: u8 = 0x30;
const FLUSH_CACHE: u8 = 0xE7;

/// Status polls before a wait gives up. With interrupts off: on a slow or dead real drive the
/// timer stops this long (QEMU answers at once).
const POLLS: u32 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskError {
    /// No disk was found at boot.
    NoDisk,
    /// The sector lies past the disk's end.
    OutOfRange,
    /// The drive set ERR.
    Device,
    /// The drive stayed busy.
    Timeout,
}

impl fmt::Display for DiskError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            DiskError::NoDisk => "no disk",
            DiskError::OutOfRange => "a sector past the disk's end",
            DiskError::Device => "the drive reported an error",
            DiskError::Timeout => "the drive did not answer",
        })
    }
}

struct Ata {
    sectors: u32,
}

/// The disk, once found. Held with interrupts off for one sector at a time.
static DISK: SpinLock<Option<Ata>> = SpinLock::new(None);

/// The 400 ns a drive needs after a command or a drive select before its status means anything:
/// four reads of the alternate status (each takes about 100 ns on the ISA bus).
fn settle() {
    for _ in 0..4 {
        // SAFETY: the alternate status has no side effects.
        unsafe { inb(CONTROL) };
    }
}

/// Wait while BSY; then the status.
fn wait_not_busy() -> Result<u8, DiskError> {
    for _ in 0..POLLS {
        // SAFETY: reading the status register (it also acknowledges an interrupt, which nIEN
        // keeps from happening anyway).
        let status = unsafe { inb(STATUS) };
        if status & BSY == 0 {
            return Ok(status);
        }
    }
    Err(DiskError::Timeout)
}

/// Wait until a sector is ready (DRQ, BSY clear) or the drive reports an error: one loop of
/// [`POLLS`] status reads at most.
fn wait_data() -> Result<(), DiskError> {
    for _ in 0..POLLS {
        // SAFETY: as in `wait_not_busy`.
        let status = unsafe { inb(STATUS) };
        if status & BSY != 0 {
            continue;
        }
        if status & ERR != 0 {
            return Err(DiskError::Device);
        }
        if status & DRQ != 0 {
            return Ok(());
        }
    }
    Err(DiskError::Timeout)
}

/// Find the primary master and ask its size (IDENTIFY). Once, at boot, with interrupts off.
/// Returns the sector count, or `None` if there is no ATA disk there.
pub fn init() -> Option<u32> {
    let sectors = without_interrupts(identify)?;
    *DISK.lock() = Some(Ata { sectors });
    Some(sectors)
}

fn identify() -> Option<u32> {
    // SAFETY: the primary ATA channel's documented registers; nothing else uses them.
    unsafe {
        outb(CONTROL, NIEN);
        // Select the master before looking at the status: the BIOS may have left the slave
        // selected, and an absent slave reads 0.
        outb(DRIVE, MASTER);
        settle();
        let status = inb(STATUS);
        if status == 0xFF || status == 0 {
            return None; // floating bus, or nothing there
        }
        for register in [SECTOR_COUNT, LBA_LOW, LBA_MID, LBA_HIGH] {
            outb(register, 0);
        }
        outb(COMMAND, IDENTIFY);
        settle();
        if inb(STATUS) == 0 {
            return None; // no drive answers
        }
        wait_not_busy().ok()?;
        if inb(LBA_MID) != 0 || inb(LBA_HIGH) != 0 {
            return None; // ATAPI (a CD-ROM) or SATA: not an ATA disk
        }
        wait_data().ok()?;
        let mut identity = [0u8; SECTOR_SIZE];
        insw(DATA, &mut identity);
        // 16-bit values 60-61 (the ATA spec's "words", bytes 120-123): the number of sectors LBA28 can reach.
        Some(u32::from_le_bytes([identity[120], identity[121], identity[122], identity[123]]))
    }
}

/// The disk's size in sectors, or `None` if there is none.
#[cfg_attr(not(test), allow(dead_code))]
pub fn sectors() -> Option<u32> {
    without_interrupts(|| DISK.lock().as_ref().map(|ata| ata.sectors))
}

/// Read sector `lba` into `buffer`.
pub fn read(lba: u32, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError> {
    without_interrupts(|| {
        let disk = DISK.lock();
        let ata = disk.as_ref().ok_or(DiskError::NoDisk)?;
        if lba >= ata.sectors {
            return Err(DiskError::OutOfRange);
        }
        start(lba, READ_SECTORS)?;
        wait_data()?;
        // SAFETY: DRQ: the drive has the sector's 256 16-bit values ready on the data port.
        unsafe { insw(DATA, buffer) };
        Ok(())
    })
}

/// Select the master with the LBA's top bits, then set the count (1) and the LBA's low 24 bits and
/// give `command`. With the disk lock held and interrupts off.
fn start(lba: u32, command: u8) -> Result<(), DiskError> {
    // A drive takes registers only when not busy, before and after the drive select. QEMU is
    // never busy between commands; a real drive may be.
    wait_not_busy()?;
    // SAFETY: the primary ATA channel; the caller holds the lock that keeps every other user out.
    unsafe {
        outb(DRIVE, MASTER_LBA | ((lba >> 24) & 0x0F) as u8);
        settle();
    }
    wait_not_busy()?;
    // SAFETY: as above.
    unsafe {
        outb(SECTOR_COUNT, 1);
        outb(LBA_LOW, lba as u8);
        outb(LBA_MID, (lba >> 8) as u8);
        outb(LBA_HIGH, (lba >> 16) as u8);
        outb(COMMAND, command);
        settle();
    }
    Ok(())
}

/// Wait until the drive is done with a write or a flush: not busy, and no ERR.
fn wait_done() -> Result<(), DiskError> {
    if wait_not_busy()? & ERR != 0 {
        return Err(DiskError::Device);
    }
    Ok(())
}

/// Write `buffer` to sector `lba` (step 17). It may sit in the drive's cache until [`flush`].
pub fn write(lba: u32, buffer: &[u8; SECTOR_SIZE]) -> Result<(), DiskError> {
    without_interrupts(|| {
        let disk = DISK.lock();
        let ata = disk.as_ref().ok_or(DiskError::NoDisk)?;
        if lba >= ata.sectors {
            return Err(DiskError::OutOfRange);
        }
        start(lba, WRITE_SECTORS)?;
        wait_data()?;
        // SAFETY: DRQ: the drive takes the sector's 256 16-bit values on the data port.
        unsafe { outsw(DATA, buffer) };
        settle();
        wait_done()
    })
}

/// Tell the drive to write its cache to the medium (`FLUSH CACHE`), and wait. After it, what
/// [`write`] wrote survives a power cut; under QEMU it is in the image file.
pub fn flush() -> Result<(), DiskError> {
    without_interrupts(|| {
        let disk = DISK.lock();
        disk.as_ref().ok_or(DiskError::NoDisk)?;
        wait_not_busy()?;
        // SAFETY: the primary channel, the lock held; a command with no data phase.
        unsafe {
            outb(DRIVE, MASTER_LBA);
            settle();
            outb(COMMAND, FLUSH_CACHE);
            settle();
        }
        wait_done()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn the_disk_is_found() {
        let sectors = sectors().expect("run.py attaches the disk image");
        // run.py rounds the ext2 image up to 64 KiB: 128 sectors.
        assert_eq!(sectors % 128, 0, "{sectors} sectors");
    }

    #[test_case]
    fn sector_2_holds_the_ext2_magic() {
        // The superblock starts at byte 1024 (sector 2); its magic is at byte 56.
        let mut sector = [0u8; SECTOR_SIZE];
        read(2, &mut sector).unwrap();
        assert_eq!(&sector[56..58], &0xEF53u16.to_le_bytes());
    }

    #[test_case]
    fn reading_past_the_end_fails() {
        let mut sector = [7u8; SECTOR_SIZE];
        assert_eq!(read(sectors().unwrap(), &mut sector), Err(DiskError::OutOfRange));
        assert!(sector.iter().all(|&b| b == 7), "nothing written");
        // The drive still works after the refusal.
        read(sectors().unwrap() - 1, &mut sector).unwrap();
    }

    #[test_case]
    fn a_written_sector_reads_back() {
        // The last sector, changed and then restored: the file system covers the whole image, so
        // there is no spare sector to write freely.
        let last = sectors().unwrap() - 1;
        let mut saved = [0u8; SECTOR_SIZE];
        read(last, &mut saved).unwrap();
        let mut changed = saved;
        for (index, byte) in changed.iter_mut().enumerate() {
            *byte ^= index as u8 | 1;
        }
        write(last, &changed).unwrap();
        flush().unwrap();
        let mut back = [0u8; SECTOR_SIZE];
        read(last, &mut back).unwrap();
        assert!(back == changed, "the written bytes came back");
        write(last, &saved).unwrap();
        flush().unwrap();
        read(last, &mut back).unwrap();
        assert!(back == saved, "restored");
    }

    #[test_case]
    fn writing_past_the_end_fails() {
        assert_eq!(write(sectors().unwrap(), &[0; SECTOR_SIZE]), Err(DiskError::OutOfRange));
    }
}
