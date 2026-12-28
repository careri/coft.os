//! The PS/2 keyboard (step 7).
//!
//! The keyboard controller (an 8042) raises IRQ1 when a byte is waiting in its data port, 0x60,
//! and keeps the line high until the byte is read. QEMU's controller translates to **scancode set
//! 1**: pressing a key sends its code, releasing it sends the same code + 0x80, and some keys send
//! a 0xE0 prefix first (arrows, right Ctrl, keypad Enter).
//!
//! The interrupt handler only moves the byte into a ring buffer. The idle loop takes bytes out and
//! runs them through a [`Decoder`], which keeps the Shift/Ctrl/Caps Lock state and turns codes into
//! [`Key`]s. Layout: US (QEMU's default).

use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use crate::port::inb;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
/// Status bit 0: a byte is waiting in the data port.
const OUTPUT_FULL: u8 = 0x01;

/// A queue for one writer (the interrupt handler) and one reader (the idle loop), with no lock:
/// the writer only moves `head`, the reader only moves `tail`.
pub struct RingBuffer<const N: usize> {
    bytes: [AtomicU8; N],
    head: AtomicU32, // next slot to write; counts up forever (wraps at 2^32, N divides it)
    tail: AtomicU32, // next slot to read
    dropped: AtomicU32,
}

impl<const N: usize> RingBuffer<N> {
    const ASSERT_POWER_OF_TWO: () = assert!(N.is_power_of_two());

    pub const fn new() -> Self {
        let () = Self::ASSERT_POWER_OF_TWO;
        Self { bytes: [const { AtomicU8::new(0) }; N], head: AtomicU32::new(0),
               tail: AtomicU32::new(0), dropped: AtomicU32::new(0) }
    }

    /// Writer side. A full buffer drops the new byte and counts it.
    pub fn push(&self, byte: u8) {
        let head = self.head.load(Ordering::Relaxed);
        if head.wrapping_sub(self.tail.load(Ordering::Acquire)) as usize == N {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.bytes[head as usize % N].store(byte, Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release); // the byte is visible first
    }

    /// Reader side.
    pub fn pop(&self) -> Option<u8> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let byte = self.bytes[tail as usize % N].load(Ordering::Relaxed);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(byte)
    }

    #[cfg(test)]
    pub fn dropped(&self) -> u32 {
        self.dropped.load(Ordering::Relaxed)
    }
}

static SCANCODES: RingBuffer<64> = RingBuffer::new();

/// Empty the controller before interrupts go on. A key pressed during the boot leaves a byte in
/// port 0x60 and IRQ1 high; `pic::init` cleared the PIC's memory of that edge, so no interrupt
/// would ever come, nothing would read the port, and the keyboard would stay silent for good.
pub fn init() {
    for _ in 0..16 {
        // SAFETY: reading the status port has no side effect; reading the data port takes the byte.
        unsafe {
            if inb(STATUS) & OUTPUT_FULL == 0 {
                break;
            }
            inb(DATA);
        }
    }
}

/// IRQ1. Reads the port also when the buffer is full: an unread byte keeps IRQ1 high and stops
/// further interrupts (as in `init`). But only if a byte is waiting: the PIC keeps a request
/// whose byte `init` already read (edge-triggered: the request bit stays set after the line drops),
/// and reading the empty port would push the old byte a second time.
pub fn interrupt() {
    // SAFETY: reading the status port has no side effect; reading the data port takes the byte.
    unsafe {
        if inb(STATUS) & OUTPUT_FULL != 0 {
            SCANCODES.push(inb(DATA));
        }
    }
}

/// The next scancode from the interrupt handler, if any.
pub fn pop() -> Option<u8> {
    SCANCODES.pop()
}

/// A decoded key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A printable ASCII character, Shift and Caps Lock applied.
    Char(u8),
    /// Ctrl held with a letter: the lowercase letter.
    Control(u8),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
}

const RELEASE: u8 = 0x80;
const EXTENDED: u8 = 0xE0;
/// The Pause key sends E1 1D 45 E1 9D C5 and nothing on release.
const PAUSE: u8 = 0xE1;
const PAUSE_LENGTH: u8 = 6;

const LEFT_SHIFT: u8 = 0x2A;
const RIGHT_SHIFT: u8 = 0x36;
const CTRL: u8 = 0x1D; // left; right Ctrl is E0 1D
const CAPS_LOCK: u8 = 0x3A;

/// Set 1 codes 0x00–0x39 to ASCII, without and with Shift. 0: not a character key.
const PLAIN: &[u8; 0x3A] = b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const SHIFTED: &[u8; 0x3A] = b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";

/// Turns scancodes into key presses, tracking the modifier keys.
pub struct Decoder {
    left_shift: bool,
    right_shift: bool,
    ctrl: bool,
    caps_lock: bool,
    /// Caps Lock is held: the keyboard repeats its press code (typematic), which must not toggle.
    caps_down: bool,
    extended: bool,
    pause_left: u8,
}

impl Decoder {
    pub const fn new() -> Self {
        Self { left_shift: false, right_shift: false, ctrl: false, caps_lock: false, caps_down: false,
               extended: false,
               pause_left: 0 }
    }

    /// Feed one scancode; returns a key when it completes a press of one.
    pub fn feed(&mut self, code: u8) -> Option<Key> {
        if self.pause_left > 0 {
            self.pause_left -= 1;
            return None;
        }
        match code {
            EXTENDED => {
                self.extended = true;
                return None;
            }
            PAUSE => {
                self.pause_left = PAUSE_LENGTH - 1;
                return None;
            }
            _ => {}
        }
        let extended = core::mem::replace(&mut self.extended, false);
        let released = code & RELEASE != 0;
        let key = code & !RELEASE;

        if extended {
            return match key {
                CTRL => {
                    self.ctrl = !released;
                    None
                }
                // E0 2A / E0 AA: a "fake shift" some keys send around themselves. Ignored.
                LEFT_SHIFT | RIGHT_SHIFT => None,
                _ if released => None,
                0x1C => Some(Key::Enter), // keypad Enter
                0x48 => Some(Key::Up),
                0x50 => Some(Key::Down),
                0x4B => Some(Key::Left),
                0x4D => Some(Key::Right),
                _ => None,
            };
        }

        match key {
            LEFT_SHIFT => self.left_shift = !released,
            RIGHT_SHIFT => self.right_shift = !released,
            CTRL => self.ctrl = !released,
            CAPS_LOCK if released => self.caps_down = false,
            CAPS_LOCK => {
                if !self.caps_down {
                    self.caps_lock = !self.caps_lock;
                }
                self.caps_down = true;
            }
            _ if released => {}
            _ => return self.press(key),
        }
        None
    }

    fn press(&self, key: u8) -> Option<Key> {
        let plain = *PLAIN.get(key as usize)?;
        match plain {
            0 => None,
            b'\n' => Some(Key::Enter),
            0x08 => Some(Key::Backspace),
            b'\t' => Some(Key::Tab),
            0x1B => Some(Key::Escape),
            b'a'..=b'z' if self.ctrl => Some(Key::Control(plain)),
            b'a'..=b'z' => {
                // Caps Lock inverts Shift, for letters only.
                let upper = (self.left_shift || self.right_shift) != self.caps_lock;
                Some(Key::Char(if upper { plain.to_ascii_uppercase() } else { plain }))
            }
            _ if self.left_shift || self.right_shift => Some(Key::Char(SHIFTED[key as usize])),
            _ => Some(Key::Char(plain)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::outb;

    /// 8042 command: the next byte written to port 0x60 goes to the output buffer as if the
    /// keyboard had sent it (and raises IRQ1, here with IF = 0).
    const WRITE_KEYBOARD_OUTPUT: u8 = 0xD2;

    #[test_case]
    fn init_drains_a_byte_left_in_the_controller() {
        // SAFETY: the 8042 command and data ports; IF = 0 during tests, so no handler runs.
        unsafe {
            outb(STATUS, WRITE_KEYBOARD_OUTPUT);
            outb(DATA, 0x1E); // `a` pressed: what a key typed during the boot leaves
            assert_eq!(inb(STATUS) & OUTPUT_FULL, OUTPUT_FULL, "the byte is waiting");
        }
        init();
        // SAFETY: reading the status port has no side effect.
        assert_eq!(unsafe { inb(STATUS) } & OUTPUT_FULL, 0, "init read it");
    }

    fn keys(codes: &[u8]) -> ([Option<Key>; 16], usize) {
        let mut decoder = Decoder::new();
        let mut out = [None; 16];
        let mut count = 0;
        for &code in codes {
            if let Some(key) = decoder.feed(code) {
                out[count] = Some(key);
                count += 1;
            }
        }
        (out, count)
    }

    fn assert_keys(codes: &[u8], expected: &[Key]) {
        let (out, count) = keys(codes);
        assert_eq!(count, expected.len(), "codes {codes:x?}");
        for (got, want) in out.iter().zip(expected) {
            assert_eq!(*got, Some(*want), "codes {codes:x?}");
        }
    }

    #[test_case]
    fn letters_digits_and_releases() {
        // h, h released, i, i released, 1, 1 released
        assert_keys(&[0x23, 0xA3, 0x17, 0x97, 0x02, 0x82], &[Key::Char(b'h'), Key::Char(b'i'), Key::Char(b'1')]);
    }

    #[test_case]
    fn shift_and_caps_lock() {
        assert_keys(&[0x2A, 0x1E, 0xAA, 0x1E], &[Key::Char(b'A'), Key::Char(b'a')]); // Shift+a, a
        assert_keys(&[0x36, 0x02, 0xB6], &[Key::Char(b'!')]); // right Shift + 1
        assert_keys(&[0x3A, 0xBA, 0x1E, 0x02], &[Key::Char(b'A'), Key::Char(b'1')]); // Caps: letters only
        assert_keys(&[0x3A, 0xBA, 0x2A, 0x1E], &[Key::Char(b'a')]); // Caps + Shift
        assert_keys(&[0x3A, 0x3A, 0x3A, 0xBA, 0x1E], &[Key::Char(b'A')]); // held: repeats don't toggle
        assert_keys(&[0x3A, 0xBA, 0x3A, 0xBA, 0x1E], &[Key::Char(b'a')]); // pressed twice: off again
    }

    #[test_case]
    fn control_keys() {
        assert_keys(&[0x1C, 0x0E, 0x0F, 0x01, 0x39], &[Key::Enter, Key::Backspace, Key::Tab, Key::Escape, Key::Char(b' ')]);
        assert_keys(&[0x1D, 0x2E, 0x9D, 0x2E], &[Key::Control(b'c'), Key::Char(b'c')]); // Ctrl+c, c
        assert_keys(&[0xE0, 0x1D, 0x2E, 0xE0, 0x9D], &[Key::Control(b'c')]); // right Ctrl
    }

    #[test_case]
    fn extended_keys() {
        assert_keys(&[0xE0, 0x48, 0xE0, 0xC8, 0xE0, 0x50, 0xE0, 0x4B, 0xE0, 0x4D, 0xE0, 0x1C],
                    &[Key::Up, Key::Down, Key::Left, Key::Right, Key::Enter]);
    }

    #[test_case]
    fn ignored_sequences() {
        // Fake shifts around an extended key, the Pause key, F1 (0x3B: not mapped), keypad 7.
        assert_keys(&[0xE0, 0x2A, 0xE0, 0x48, 0xE0, 0xC8, 0xE0, 0xAA, 0x1E], &[Key::Up, Key::Char(b'a')]);
        assert_keys(&[0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5, 0x1E], &[Key::Char(b'a')]);
        assert_keys(&[0x3B, 0xBB, 0x47, 0xC7], &[]);
    }

    #[test_case]
    fn ring_buffer_order_wrap_and_full() {
        let buffer = RingBuffer::<4>::new();
        for round in 0..3u8 {
            // Fill it, one more is dropped, then empty it: the slots wrap around each round.
            for i in 0..5 {
                buffer.push(round * 10 + i);
            }
            for i in 0..4 {
                assert_eq!(buffer.pop(), Some(round * 10 + i));
            }
            assert_eq!(buffer.pop(), None);
        }
        assert_eq!(buffer.dropped(), 3);
    }
}
