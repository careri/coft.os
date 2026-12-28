//! Keys from both inputs (step 7b): the PS/2 keyboard (`keyboard::Decoder`) and bytes typed in a
//! terminal on COM1 ([`SerialDecoder`]). The command line takes [`Key`]s and does not care which
//! input they came from.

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

const ESCAPE: u8 = 0x1B;
/// Ticks (10 ms each) after an ESC with no next byte before it counts as the Escape key. Arrow keys
/// send ESC `[` A..D; on a real UART at 115200 baud the bytes come 87 µs apart, so the idle loop
/// often sees the ESC alone first.
const ESCAPE_TICKS: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sequence {
    None,
    /// ESC seen at this tick.
    Escape(u32),
    /// ESC `[` seen at this tick: parameter bytes until a final byte (0x40–0x7E).
    Bracket(u32),
}

/// Turns the bytes a terminal sends into keys.
pub struct SerialDecoder {
    sequence: Sequence,
    after_cr: bool,
    /// A key that came with the byte after a lone ESC: given out by the next `poll`.
    pending: Option<Key>,
}

impl SerialDecoder {
    pub const fn new() -> Self {
        Self { sequence: Sequence::None, after_cr: false, pending: None }
    }

    /// Call once per idle-loop round, before `feed`: a key from an earlier byte, or Escape once an
    /// ESC has stood alone for `ESCAPE_TICKS`.
    pub fn poll(&mut self, tick: u32) -> Option<Key> {
        if let Some(key) = self.pending.take() {
            return Some(key);
        }
        match self.sequence {
            Sequence::Escape(at) if tick.wrapping_sub(at) >= ESCAPE_TICKS => {
                self.sequence = Sequence::None;
                Some(Key::Escape)
            }
            Sequence::Bracket(at) if tick.wrapping_sub(at) >= ESCAPE_TICKS => {
                self.sequence = Sequence::None; // an unfinished sequence: dropped
                None
            }
            _ => None,
        }
    }

    /// Feed one byte received at `tick`.
    pub fn feed(&mut self, byte: u8, tick: u32) -> Option<Key> {
        match self.sequence {
            Sequence::Escape(_) if byte == b'[' => {
                self.sequence = Sequence::Bracket(tick);
                return None;
            }
            Sequence::Escape(_) => {
                // A lone ESC, then something else: Escape now, the other byte's key next.
                self.sequence = Sequence::None;
                self.pending = self.byte(byte, tick);
                return Some(Key::Escape);
            }
            Sequence::Bracket(_) => {
                return match byte {
                    0x30..=0x3F => None, // parameters, e.g. ESC [ 3 ~ (Delete): skipped
                    _ => {
                        self.sequence = Sequence::None;
                        match byte {
                            b'A' => Some(Key::Up),
                            b'B' => Some(Key::Down),
                            b'C' => Some(Key::Right),
                            b'D' => Some(Key::Left),
                            _ => None,
                        }
                    }
                };
            }
            Sequence::None => {}
        }
        self.byte(byte, tick)
    }

    fn byte(&mut self, byte: u8, tick: u32) -> Option<Key> {
        let after_cr = core::mem::replace(&mut self.after_cr, byte == b'\r');
        // The special control bytes first: they are inside the Ctrl+letter range 0x01–0x1A.
        match byte {
            b'\n' if after_cr => None, // CR LF: one Enter
            b'\r' | b'\n' => Some(Key::Enter),
            0x7F | 0x08 => Some(Key::Backspace),
            b'\t' => Some(Key::Tab),
            ESCAPE => {
                self.sequence = Sequence::Escape(tick);
                None
            }
            0x01..=0x1A => Some(Key::Control(b'a' + byte - 1)),
            0x20..=0x7E => Some(Key::Char(byte)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `bytes` all at `tick`, polling before each as the idle loop does.
    fn keys(decoder: &mut SerialDecoder, bytes: &[u8], tick: u32) -> ([Option<Key>; 16], usize) {
        let mut out = [None; 16];
        let mut count = 0;
        for &byte in bytes {
            for key in [decoder.poll(tick), decoder.feed(byte, tick)].into_iter().flatten() {
                out[count] = Some(key);
                count += 1;
            }
        }
        if let Some(key) = decoder.poll(tick) {
            out[count] = Some(key);
            count += 1;
        }
        (out, count)
    }

    fn assert_keys(bytes: &[u8], expected: &[Key]) {
        let (out, count) = keys(&mut SerialDecoder::new(), bytes, 0);
        assert_eq!(count, expected.len(), "{:?}", &out[..count]);
        for (got, want) in out.iter().zip(expected) {
            assert_eq!(*got, Some(*want));
        }
    }

    #[test_case]
    fn characters_and_line_ends() {
        assert_keys(b"ab\r\n", &[Key::Char(b'a'), Key::Char(b'b'), Key::Enter]);
        assert_keys(b"a\n", &[Key::Char(b'a'), Key::Enter]);
        assert_keys(b"\r\r", &[Key::Enter, Key::Enter]);
    }

    #[test_case]
    fn control_bytes() {
        assert_keys(&[0x7F, 0x08, 0x09, 0x03, 0x1A], &[Key::Backspace, Key::Backspace, Key::Tab,
                                                       Key::Control(b'c'), Key::Control(b'z')]);
        assert_keys(&[0x00, 0x80, 0xFF, 0x1C], &[]);
    }

    #[test_case]
    fn arrows_and_other_sequences() {
        assert_keys(b"\x1b[A\x1b[B\x1b[C\x1b[D", &[Key::Up, Key::Down, Key::Right, Key::Left]);
        assert_keys(b"\x1b[3~x", &[Key::Char(b'x')]); // Delete: skipped
        assert_keys(b"\x1bx", &[Key::Escape, Key::Char(b'x')]);
    }

    #[test_case]
    fn escape_waits_for_the_next_byte() {
        let mut decoder = SerialDecoder::new();
        assert_eq!(decoder.feed(ESCAPE, 10), None);
        assert_eq!(decoder.poll(11), None); // still within ESCAPE_TICKS
        assert_eq!(decoder.feed(b'[', 11), None);
        assert_eq!(decoder.feed(b'A', 11), Some(Key::Up)); // a split arrow key

        assert_eq!(decoder.feed(ESCAPE, 20), None);
        assert_eq!(decoder.poll(21), None);
        assert_eq!(decoder.poll(23), Some(Key::Escape)); // alone for 3 ticks
        assert_eq!(decoder.poll(24), None);
    }
}
