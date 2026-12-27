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
#[derive(Clone, Copy, PartialEq, Eq)]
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
