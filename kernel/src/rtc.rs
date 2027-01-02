//! The CMOS real-time clock (RTC): the battery-backed clock chip (an MC146818 or a copy of it) that
//! every PC has. It keeps the date and time while the machine is off; QEMU's follows the host's
//! clock in UTC.
//!
//! The chip has a small RAM reached through two I/O ports: write a register number to 0x70, then
//! read the value from 0x71. Bit 7 of the number written to 0x70 also disables the NMI; it is kept
//! set, as the firmware left it.

use core::fmt;

use crate::port::{inb, outb};

const INDEX: u16 = 0x70;
const DATA: u16 = 0x71;
const NMI_OFF: u8 = 0x80;

const SECONDS: u8 = 0x00;
const MINUTES: u8 = 0x02;
const HOURS: u8 = 0x04;
const DAY: u8 = 0x07;
const MONTH: u8 = 0x08;
const YEAR: u8 = 0x09;
const STATUS_A: u8 = 0x0A;
const STATUS_B: u8 = 0x0B;

/// Status A bit 7: the chip is updating its registers (it does so once a second, for under 2 ms).
const UPDATE_IN_PROGRESS: u8 = 0x80;
/// Status B bit 1: 24-hour mode (else 12-hour, with PM in bit 7 of the hours).
const HOURS_24: u8 = 0x02;
/// Status B bit 2: binary values (else BCD: 0x59 means 59).
const BINARY: u8 = 0x04;
const PM: u8 = 0x80;

/// Polls of the update flag before giving up on a broken or missing clock.
const READY_POLLS: u32 = 1_000_000;
/// Full reads before giving up when two reads in a row never agree.
const READ_TRIES: u32 = 10;

/// A date and time as the RTC gives it (UTC under QEMU).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
               self.year, self.month, self.day, self.hour, self.minute, self.second)
    }
}

/// The registers as read, before conversion.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Raw([u8; 6]);

fn register(number: u8) -> u8 {
    // SAFETY: selecting a CMOS register and reading it has no side effect besides the selection;
    // NMI_OFF keeps the NMI disabled as before. One CPU and no interrupt handlers use these ports.
    unsafe {
        outb(INDEX, NMI_OFF | number);
        inb(DATA)
    }
}

/// Wait until the chip is not updating. False if it never stops (no clock).
fn wait_ready() -> bool {
    (0..READY_POLLS).any(|_| register(STATUS_A) & UPDATE_IN_PROGRESS == 0)
}

fn read_raw() -> Option<Raw> {
    if !wait_ready() {
        return None;
    }
    Some(Raw([SECONDS, MINUTES, HOURS, DAY, MONTH, YEAR].map(register)))
}

fn from_bcd(value: u8) -> u8 {
    (value >> 4) * 10 + (value & 0x0F)
}

fn convert(raw: Raw, status_b: u8) -> DateTime {
    let [second, minute, hours, day, month, year] = raw.0;
    let number = |value: u8| if status_b & BINARY != 0 { value } else { from_bcd(value) };
    let mut hour = number(hours & !PM);
    if status_b & HOURS_24 == 0 {
        // 12-hour mode: 12 AM is 0, 12 PM is 12.
        hour %= 12;
        if hours & PM != 0 {
            hour += 12;
        }
    }
    DateTime {
        // Two digits only; the century register is not standard. This kernel will not see 2100.
        year: 2000 + u16::from(number(year)),
        month: number(month),
        day: number(day),
        hour,
        minute: number(minute),
        second: number(second),
    }
}

/// The current date and time, or None when the clock does not answer.
///
/// An update can happen between two register reads (59 seconds read, then the next minute), so it
/// reads until two full reads in a row agree.
pub fn read() -> Option<DateTime> {
    let mut last = read_raw()?;
    for _ in 0..READ_TRIES {
        let next = read_raw()?;
        if next == last {
            return Some(convert(next, register(STATUS_B)));
        }
        last = next;
    }
    None
}

/// Seconds since 1970-01-01 00:00 UTC at the tick count 0, set once by [`remember_boot_time`].
static BOOT_SECONDS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

impl DateTime {
    /// Seconds since 1970-01-01 00:00 UTC (the Unix time ext2 stores). Years 1970 to 2105.
    pub fn unix_seconds(&self) -> u32 {
        let leap = |year: u32| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let year = self.year as u32;
        let mut days: u32 = (1970..year).map(|y| if leap(y) { 366 } else { 365 }).sum();
        const BEFORE: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        days += BEFORE[(self.month.clamp(1, 12) - 1) as usize];
        if self.month > 2 && leap(year) {
            days += 1;
        }
        days += self.day.max(1) as u32 - 1;
        ((days * 24 + self.hour as u32) * 60 + self.minute as u32) * 60 + self.second as u32
    }
}

/// Read the clock once, at boot in task 0, and keep the time it gave minus the ticks so far (step
/// 17). [`now`] then needs no port access: the RTC's index/data pair is unlocked, safe only while
/// task 0 alone uses it, and file system calls run in any task. Without a clock, 0.
pub fn remember_boot_time() {
    let seconds = read().map_or(0, |time| time.unix_seconds());
    let uptime = crate::pit::TICKS.load(core::sync::atomic::Ordering::Relaxed) / crate::pit::HZ;
    BOOT_SECONDS.store(seconds.saturating_sub(uptime), core::sync::atomic::Ordering::Relaxed);
}

/// The Unix time now, from the boot time and the ticks since: for inode times.
pub fn now() -> u32 {
    let seconds = BOOT_SECONDS.load(core::sync::atomic::Ordering::Relaxed);
    if seconds == 0 {
        return 0;
    }
    seconds + crate::pit::TICKS.load(core::sync::atomic::Ordering::Relaxed) / crate::pit::HZ
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-27, 13:05:09 (1:05:09 PM), with the hours register given separately.
    fn raw(hours: u8, bcd: bool) -> Raw {
        let value = |n: u8| if bcd { (n / 10) << 4 | n % 10 } else { n };
        Raw([value(9), value(5), hours, value(27), value(12), value(26)])
    }

    fn at(hour: u8) -> DateTime {
        DateTime { year: 2026, month: 12, day: 27, hour, minute: 5, second: 9 }
    }

    #[test_case]
    fn from_bcd_reads_both_digits() {
        assert_eq!([0x00, 0x09, 0x10, 0x59, 0x99].map(from_bcd), [0, 9, 10, 59, 99]);
    }

    #[test_case]
    fn bcd_24_hour() {
        // The mode QEMU uses.
        assert_eq!(convert(raw(0x13, true), HOURS_24), at(13));
    }

    #[test_case]
    fn binary_24_hour() {
        assert_eq!(convert(raw(13, false), BINARY | HOURS_24), at(13));
    }

    #[test_case]
    fn bcd_12_hour() {
        assert_eq!(convert(raw(PM | 0x01, true), 0), at(13)); // 1 PM
        assert_eq!(convert(raw(0x12, true), 0), at(0)); // 12 AM is midnight
        assert_eq!(convert(raw(PM | 0x12, true), 0), at(12)); // 12 PM is noon
        assert_eq!(convert(raw(0x11, true), 0), at(11)); // 11 AM
    }

    #[test_case]
    fn binary_12_hour() {
        assert_eq!(convert(raw(PM | 1, false), BINARY), at(13));
        assert_eq!(convert(raw(12, false), BINARY), at(0));
        assert_eq!(convert(raw(PM | 12, false), BINARY), at(12));
    }

    #[test_case]
    fn unix_seconds_count_leap_years() {
        let at = |year, month, day, hour, minute, second| DateTime { year, month, day, hour, minute, second }.unix_seconds();
        assert_eq!(at(1970, 1, 1, 0, 0, 0), 0);
        assert_eq!(at(2000, 3, 1, 0, 0, 0), 951_868_800, "after 29 February 2000");
        assert_eq!(at(2027, 1, 2, 3, 4, 5), 1_798_859_045);
    }

    #[test_case]
    fn display_pads_every_field() {
        let time = DateTime { year: 2027, month: 1, day: 2, hour: 3, minute: 4, second: 5 };
        let mut text = crate::testing::Text::new();
        core::fmt::write(&mut text, format_args!("{time}")).unwrap();
        assert_eq!(text.as_str(), "2027-01-02 03:04:05");
    }
}
