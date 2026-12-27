//! VGA text mode output.
//!
//! At boot the BIOS leaves the screen in text mode 3: 80 columns × 25 rows. The video card shows
//! whatever is in the memory at physical 0xB8000. Each screen cell is 2 bytes: the character (code
//! page 437, which matches ASCII for 0x20–0x7E) and an attribute byte with the colours:
//!
//! ```text
//!  bit  7   6 5 4      3 2 1 0
//!      blink background foreground
//! ```
//!
//! Writes must be volatile: the compiler sees memory nobody reads and could otherwise drop them.

use core::fmt;
use core::ptr::{read_volatile, write_volatile};

use crate::sync::SpinLock;

pub const WIDTH: usize = 80;
pub const HEIGHT: usize = 25;
/// Physical address of the text buffer. Identity-mapped until step 9 moves it to 0xC00B8000.
const BUFFER: usize = 0xB8000;

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Color {
    Black = 0,
    Blue = 1,
    Green = 2,
    Cyan = 3,
    Red = 4,
    Magenta = 5,
    Brown = 6,
    LightGray = 7,
    DarkGray = 8,
    LightBlue = 9,
    LightGreen = 10,
    LightCyan = 11,
    LightRed = 12,
    Pink = 13,
    Yellow = 14,
    White = 15,
}

/// Foreground and background colour packed into one attribute byte.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Attribute(u8);

impl Attribute {
    pub const fn new(foreground: Color, background: Color) -> Self {
        Self((background as u8) << 4 | foreground as u8)
    }
}

/// Writes text at a cursor that moves right, wraps at the end of a row, and scrolls the screen up
/// when it passes the bottom.
pub struct Writer {
    column: usize,
    row: usize,
    attribute: Attribute,
    buffer: *mut u16,
}

// SAFETY: the raw pointer is to fixed hardware memory, valid from any context.
unsafe impl Send for Writer {}

impl Writer {
    /// # Safety
    /// `buffer` must point to `WIDTH * HEIGHT` writable `u16` cells that nothing else uses.
    pub const unsafe fn new(buffer: *mut u16, attribute: Attribute) -> Self {
        Self { column: 0, row: 0, attribute, buffer }
    }

    /// A second writer on the screen, for the panic handler when `WRITER` is locked.
    ///
    /// It starts at the top left and writes over whatever is there.
    ///
    /// # Safety
    /// Only for the panic path: the holder of `WRITER`'s lock must never run again, or the two
    /// writers would fight over the screen.
    pub unsafe fn for_panic(attribute: Attribute) -> Self {
        // SAFETY: BUFFER is the text buffer; the caller guarantees nobody else writes to it.
        unsafe { Self::new(BUFFER as *mut u16, attribute) }
    }

    pub fn set_attribute(&mut self, attribute: Attribute) {
        self.attribute = attribute;
    }

    fn cell(byte: u8, attribute: Attribute) -> u16 {
        (attribute.0 as u16) << 8 | byte as u16
    }

    fn write_cell(&mut self, row: usize, column: usize, value: u16) {
        debug_assert!(row < HEIGHT && column < WIDTH);
        // SAFETY: row and column are in range, and `new` guarantees the buffer is valid.
        unsafe { write_volatile(self.buffer.add(row * WIDTH + column), value) };
    }

    fn read_cell(&self, row: usize, column: usize) -> u16 {
        // SAFETY: as in `write_cell`.
        unsafe { read_volatile(self.buffer.add(row * WIDTH + column)) }
    }

    /// Blank the whole screen and move the cursor to the top left.
    pub fn clear(&mut self) {
        for row in 0..HEIGHT {
            self.clear_row(row);
        }
        self.row = 0;
        self.column = 0;
    }

    fn clear_row(&mut self, row: usize) {
        let blank = Self::cell(b' ', self.attribute);
        for column in 0..WIDTH {
            self.write_cell(row, column, blank);
        }
    }

    pub fn write_byte(&mut self, byte: u8) {
        match byte {
            b'\n' => self.new_line(),
            b'\r' => self.column = 0,
            byte => {
                if self.column == WIDTH {
                    self.new_line();
                }
                // Outside printable ASCII, show a solid block instead of a random CP437 symbol.
                let shown = if (0x20..0x7F).contains(&byte) { byte } else { 0xFE };
                self.write_cell(self.row, self.column, Self::cell(shown, self.attribute));
                self.column += 1;
            }
        }
    }

    fn new_line(&mut self) {
        self.column = 0;
        if self.row + 1 < HEIGHT {
            self.row += 1;
            return;
        }
        // On the last row: move every row up by one and blank the bottom row.
        for row in 1..HEIGHT {
            for column in 0..WIDTH {
                let value = self.read_cell(row, column);
                self.write_cell(row - 1, column, value);
            }
        }
        self.clear_row(HEIGHT - 1);
    }
}

impl fmt::Write for Writer {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        // Bytes, not chars: a multi-byte UTF-8 character shows as one block per byte.
        for byte in text.bytes() {
            self.write_byte(byte);
        }
        Ok(())
    }
}

pub const DEFAULT_ATTRIBUTE: Attribute = Attribute::new(Color::LightGray, Color::Black);

// SAFETY: 0xB8000 is the VGA text buffer in mode 3, which the BIOS leaves set, and only this
// writer uses it.
pub static WRITER: SpinLock<Writer> =
    SpinLock::new(unsafe { Writer::new(BUFFER as *mut u16, DEFAULT_ATTRIBUTE) });

pub fn init() {
    WRITER.lock().clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A writer on an ordinary array instead of the screen.
    fn writer(cells: &mut [u16; WIDTH * HEIGHT]) -> Writer {
        // SAFETY: the array has WIDTH * HEIGHT cells and outlives the writer in each test.
        unsafe { Writer::new(cells.as_mut_ptr(), DEFAULT_ATTRIBUTE) }
    }

    fn char_at(cells: &[u16; WIDTH * HEIGHT], row: usize, column: usize) -> u8 {
        cells[row * WIDTH + column] as u8
    }

    #[test_case]
    fn writes_character_and_colour() {
        let mut cells = [0; WIDTH * HEIGHT];
        let mut screen = writer(&mut cells);
        screen.write_byte(b'A');
        assert_eq!(cells[0], 0x0741); // light grey on black, 'A'
    }

    #[test_case]
    fn wraps_at_the_end_of_a_row() {
        let mut cells = [0; WIDTH * HEIGHT];
        let mut screen = writer(&mut cells);
        for _ in 0..WIDTH {
            screen.write_byte(b'x');
        }
        screen.write_byte(b'y');
        assert_eq!((char_at(&cells, 0, WIDTH - 1), char_at(&cells, 1, 0)), (b'x', b'y'));
    }

    #[test_case]
    fn scrolls_past_the_last_row() {
        let mut cells = [0; WIDTH * HEIGHT];
        let mut screen = writer(&mut cells);
        for row in 0..HEIGHT {
            screen.write_byte(b'a' + row as u8);
            screen.write_byte(b'\n');
        }
        // 25 lines and a newline after the last: the first line has scrolled off.
        assert_eq!(char_at(&cells, 0, 0), b'b');
        assert_eq!(char_at(&cells, HEIGHT - 2, 0), b'a' + HEIGHT as u8 - 1);
        assert_eq!(char_at(&cells, HEIGHT - 1, 0), b' ');
    }

    #[test_case]
    fn shows_a_block_outside_printable_ascii() {
        let mut cells = [0; WIDTH * HEIGHT];
        let mut screen = writer(&mut cells);
        screen.write_byte(0x07);
        assert_eq!(char_at(&cells, 0, 0), 0xFE);
    }
}
