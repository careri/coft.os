//! The kernel command line (step 7b): a prompt, a line editor, and a table of commands.
//!
//! Keys come from the keyboard and from COM1 ([`crate::input`]); the idle loop hands each to
//! [`CommandLine::key`]. On Enter the line's first word is looked up in [`COMMANDS`]. A later step
//! adds a command with one row there and one function (`mem` at step 8, `ps` at step 11). The ring
//! 3 shell of step 14 replaces all this as the user interface.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU32, Ordering};

use crate::console::{self, Console};
use crate::input::Key;
use crate::{frames, heap, paging, pit, power, rtc, tasks, vga};

pub const PROMPT: &str = "> ";
/// The prompt and the line fit one screen row, so Backspace never has to go up a row.
pub const LINE_MAX: usize = vga::WIDTH - PROMPT.len();

/// What a key did to the line.
#[derive(Debug, PartialEq, Eq)]
pub enum Action<'a> {
    /// A character was added: show it.
    Echo(u8),
    /// The last character was removed.
    Erase,
    /// Enter: the line, now taken out of the editor.
    Submit(&'a str),
    /// Ctrl-C: the line was dropped.
    Cancel,
    Nothing,
}

/// One line of input: append, Backspace, Ctrl-C, Enter. No cursor movement, no history.
pub struct Editor {
    bytes: [u8; LINE_MAX],
    length: usize,
}

impl Editor {
    pub const fn new() -> Self {
        Self { bytes: [0; LINE_MAX], length: 0 }
    }

    /// The line typed so far.
    pub fn text(&self) -> &str {
        // Only printable ASCII gets in (`Key::Char`).
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }

    pub fn feed(&mut self, key: Key) -> Action<'_> {
        match key {
            Key::Char(byte) if self.length < LINE_MAX => {
                self.bytes[self.length] = byte;
                self.length += 1;
                Action::Echo(byte)
            }
            Key::Backspace if self.length > 0 => {
                self.length -= 1;
                Action::Erase
            }
            Key::Enter => {
                let length = core::mem::replace(&mut self.length, 0);
                // Only printable ASCII gets in (`Key::Char`), so this is always valid UTF-8.
                Action::Submit(core::str::from_utf8(&self.bytes[..length]).unwrap_or(""))
            }
            Key::Control(b'c') => {
                self.length = 0;
                Action::Cancel
            }
            // A full line, Backspace on an empty one, Tab, Escape, arrows, other Ctrl keys.
            _ => Action::Nothing,
        }
    }
}

/// The editor and its output.
pub struct CommandLine {
    editor: Editor,
    /// `run` started a foreground program: the prompt comes when it has ended (step 13).
    prompt_owed: bool,
}

impl CommandLine {
    pub const fn new() -> Self {
        Self { editor: Editor::new(), prompt_owed: false }
    }

    pub fn prompt(&mut self) {
        self.prompt_owed = false;
        crate::print!("{PROMPT}");
    }

    /// A prompt is owed and the foreground program has ended (it may already have when `run`
    /// returned).
    pub fn prompt_due(&self) -> bool {
        self.prompt_owed && crate::terminal::foreground().is_none()
    }

    pub fn key(&mut self, key: Key) {
        match self.editor.feed(key) {
            Action::Echo(byte) => crate::print!("{}", byte as char),
            Action::Erase => console::erase(),
            Action::Submit(line) => {
                crate::println!();
                run_line(line, &mut Console);
                // A program started by `run` has the keys now; kmain prints the prompt when it
                // ends (step 13).
                if crate::terminal::foreground().is_none() {
                    self.prompt();
                } else {
                    self.prompt_owed = true;
                }
            }
            Action::Cancel => {
                crate::println!("^C");
                self.prompt();
            }
            Action::Nothing => {}
        }
    }

    /// Ctrl+T: the process view, then the prompt and the half-typed line again.
    pub fn show_tasks(&mut self) {
        crate::println!("^T");
        let _ = crate::view::report(&mut Console);
        crate::print!("{PROMPT}{}", self.editor.text());
    }
}

pub struct Command {
    pub name: &'static str,
    pub help: &'static str,
    /// Gets the text after the name's space, as typed; writes its answer to `out`.
    pub run: fn(args: &str, out: &mut dyn Write) -> fmt::Result,
}

/// Every command, sorted by name (`help` lists them in this order).
pub static COMMANDS: &[Command] = &[
    Command { name: "clear", help: "clear the screen", run: clear },
    Command { name: "count", help: "count [N]: two tasks print a 1..N and b 1..N, switched by the timer", run: count },
    Command { name: "disk", help: "the disk, how its files are mounted, and each file's sectors", run: disk },
    Command { name: "echo", help: "echo TEXT: print TEXT", run: echo },
    Command { name: "halt", help: "stop the CPU", run: halt },
    Command { name: "help", help: "list the commands", run: help },
    Command { name: "map", help: "map ADDR: where a virtual address goes", run: map },
    Command { name: "mem", help: "free frames, the memory map and the heap", run: mem },
    Command { name: "peek", help: "peek ADDR: read 4 bytes (unmapped: page fault)", run: peek },
    Command { name: "ps", help: "list the tasks and processes (also Ctrl+T)", run: ps },
    Command { name: "reboot", help: "restart the machine", run: reboot },
    Command { name: "run", help: "run [NAME ARGS]: start a user program; list them", run: run },
    Command { name: "time", help: "the date and time from the RTC, UTC", run: time },
    Command { name: "uptime", help: "seconds and timer ticks since boot", run: uptime },
];

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.name == name)
}

/// Split a line into the command name and its arguments: leading spaces skipped, the arguments
/// are everything after the first space following the name. `None` for an empty line.
pub fn split(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start_matches(' ');
    if line.is_empty() {
        return None;
    }
    Some(line.split_once(' ').unwrap_or((line, "")))
}

pub fn run_line(line: &str, out: &mut dyn Write) {
    let Some((name, args)) = split(line) else { return };
    let _ = match find(name) {
        Some(command) => (command.run)(args, out),
        None => writeln!(out, "unknown command: {name} (try help)"),
    };
}

fn clear(_: &str, _: &mut dyn Write) -> fmt::Result {
    let mut screen = vga::WRITER.lock();
    screen.clear_text();
    screen.update_cursor();
    Ok(())
}

fn disk(_: &str, out: &mut dyn Write) -> fmt::Result {
    crate::ext2::report(out)
}

fn echo(args: &str, out: &mut dyn Write) -> fmt::Result {
    writeln!(out, "{args}")
}

fn halt(_: &str, out: &mut dyn Write) -> fmt::Result {
    writeln!(out, "halted")?;
    power::halt()
}

fn help(_: &str, out: &mut dyn Write) -> fmt::Result {
    for command in COMMANDS {
        writeln!(out, "{:<8} {}", command.name, command.help)?;
    }
    Ok(())
}

/// An address as typed: `0x` and hex, or decimal.
fn parse_address(text: &str) -> Option<u32> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

fn ps(_: &str, out: &mut dyn Write) -> fmt::Result {
    crate::view::report(out)
}

/// Lines each `count` task prints.
static COUNT_TO: AtomicU32 = AtomicU32::new(5);
/// Ticks between two lines: 0.3 s.
const COUNT_PAUSE: u32 = 30;

/// The two `count` tasks never yield: they busy-wait between lines with interrupts on, so only
/// the timer (preemption) lets the other one, and the command line, run.
fn count_task(letter: char) {
    for n in 1..=COUNT_TO.load(Ordering::Relaxed) {
        crate::println!("{letter} {n}");
        let start = pit::TICKS.load(Ordering::Relaxed);
        while pit::TICKS.load(Ordering::Relaxed).wrapping_sub(start) < COUNT_PAUSE {
            core::hint::spin_loop();
        }
    }
}

extern "C" fn count_a(_: usize) {
    count_task('a');
}

extern "C" fn count_b(_: usize) {
    count_task('b');
}

fn count(args: &str, out: &mut dyn Write) -> fmt::Result {
    let lines = if args.trim().is_empty() { Some(5) } else { args.trim().parse().ok().filter(|&n| n > 0 && n <= 1000) };
    let Some(lines) = lines else { return writeln!(out, "usage: count [N], N from 1 to 1000") };
    COUNT_TO.store(lines, Ordering::Relaxed);
    for (name, entry) in [("count-a", count_a as extern "C" fn(usize)), ("count-b", count_b)] {
        if let Err(error) = tasks::spawn(name, entry, 0) {
            return writeln!(out, "count: {error}");
        }
    }
    Ok(())
}

fn map(args: &str, out: &mut dyn Write) -> fmt::Result {
    let Some(address) = parse_address(args) else { return writeln!(out, "usage: map ADDR") };
    match paging::translate(address) {
        Some((physical, flags)) => writeln!(out, "{address:#010x} -> {physical:#010x} {}{}",
            if flags & paging::WRITABLE != 0 { "rw" } else { "ro" },
            if flags & paging::USER != 0 { " user" } else { "" }),
        None => writeln!(out, "{address:#010x} not mapped"),
    }
}

/// Read one u32 at a virtual address. An unmapped one is not checked first: the page fault and its
/// message are the point (a kernel panic, as any page fault in the kernel).
fn peek(args: &str, out: &mut dyn Write) -> fmt::Result {
    let Some(address) = parse_address(args) else { return writeln!(out, "usage: peek ADDR") };
    // SAFETY: a read only; an unmapped address faults, which panics with the page fault message.
    // `read_unaligned`: any address is allowed, not only multiples of 4 (the 486 reads unaligned).
    let value = unsafe { core::ptr::read_unaligned(address as usize as *const u32) };
    writeln!(out, "{address:#010x}: {value:#010x}")
}

fn mem(_: &str, out: &mut dyn Write) -> fmt::Result {
    frames::report(out)?;
    heap::report(out)
}

fn reboot(_: &str, out: &mut dyn Write) -> fmt::Result {
    writeln!(out, "rebooting")?;
    power::reboot()
}

fn run(args: &str, out: &mut dyn Write) -> fmt::Result {
    let line = args.trim();
    if line.is_empty() {
        return crate::user::list(out);
    }
    match crate::user::run_foreground(line) {
        Ok(_) => Ok(()),
        Err(error) => writeln!(out, "run: {}: {error}", crate::process::program_name(line)),
    }
}

fn time(_: &str, out: &mut dyn Write) -> fmt::Result {
    match rtc::read() {
        Some(now) => writeln!(out, "Time (RTC, UTC): {now}"),
        None => writeln!(out, "Time: RTC not ready"),
    }
}

fn uptime(_: &str, out: &mut dyn Write) -> fmt::Result {
    let ticks = pit::TICKS.load(Ordering::Relaxed);
    writeln!(out, "uptime {} s ({ticks} ticks)", ticks / pit::HZ)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Text;

    fn run(line: &str) -> Text {
        let mut out = Text::new();
        run_line(line, &mut out);
        out
    }

    #[test_case]
    fn the_editor_echoes_erases_and_submits() {
        let mut editor = Editor::new();
        assert_eq!(editor.feed(Key::Backspace), Action::Nothing); // empty line
        assert_eq!(editor.feed(Key::Char(b'h')), Action::Echo(b'h'));
        assert_eq!(editor.feed(Key::Char(b'x')), Action::Echo(b'x'));
        assert_eq!(editor.feed(Key::Backspace), Action::Erase);
        assert_eq!(editor.feed(Key::Char(b'i')), Action::Echo(b'i'));
        for key in [Key::Tab, Key::Escape, Key::Up, Key::Left, Key::Control(b'd')] {
            assert_eq!(editor.feed(key), Action::Nothing);
        }
        assert_eq!(editor.feed(Key::Enter), Action::Submit("hi"));
        assert_eq!(editor.feed(Key::Enter), Action::Submit("")); // the line was taken
    }

    #[test_case]
    fn ctrl_c_drops_the_line() {
        let mut editor = Editor::new();
        editor.feed(Key::Char(b'a'));
        assert_eq!(editor.feed(Key::Control(b'c')), Action::Cancel);
        assert_eq!(editor.feed(Key::Enter), Action::Submit(""));
    }

    #[test_case]
    fn a_full_line_takes_no_more() {
        let mut editor = Editor::new();
        for _ in 0..LINE_MAX {
            assert_eq!(editor.feed(Key::Char(b'x')), Action::Echo(b'x'));
        }
        assert_eq!(editor.feed(Key::Char(b'y')), Action::Nothing);
        match editor.feed(Key::Enter) {
            Action::Submit(line) => assert_eq!(line.len(), LINE_MAX),
            other => panic!("{other:?}"),
        }
    }

    #[test_case]
    fn lines_split_into_name_and_arguments() {
        assert_eq!(split("echo a b"), Some(("echo", "a b")));
        assert_eq!(split("echo  a"), Some(("echo", " a"))); // as typed after the first space
        assert_eq!(split("  time"), Some(("time", "")));
        assert_eq!(split(""), None);
        assert_eq!(split("   "), None);
    }

    #[test_case]
    fn the_table_is_sorted_and_found() {
        for pair in COMMANDS.windows(2) {
            assert!(pair[0].name < pair[1].name, "{} before {}", pair[0].name, pair[1].name);
        }
        for command in COMMANDS {
            assert!(core::ptr::eq(find(command.name).unwrap(), command));
        }
        assert!(find("nope").is_none());
    }

    #[test_case]
    fn commands_answer() {
        assert_eq!(run("echo hello world").as_str(), "hello world\n");
        assert_eq!(run("nope x").as_str(), "unknown command: nope (try help)\n");
        assert_eq!(run("").as_str(), "");
        assert!(run("uptime").as_str().starts_with("uptime "));
        assert!(run("time").as_str().starts_with("Time (RTC, UTC): 20"));
        // `help` is longer than a `Text`: count its lines as they are written.
        struct Lines(usize, bool);
        impl Write for Lines {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                self.0 += text.matches('\n').count();
                self.1 |= text == "restart the machine"; // written in pieces: name, space, help, newline
                Ok(())
            }
        }
        let mut help = Lines(0, false);
        run_line("help", &mut help);
        assert_eq!(help.0, COMMANDS.len());
        assert!(help.1, "help lists reboot");
        let ps = run("ps");
        assert!(ps.as_str().lines().any(|line| line.starts_with("   0    - running ") && line.contains(" kmain ")), "{}", ps.as_str());
        assert_eq!(run("count x").as_str(), "usage: count [N], N from 1 to 1000\n");
        let mem = run("mem");
        assert!(mem.as_str().starts_with("frames: "));
        assert!(mem.as_str().lines().any(|line| line.starts_with("heap: ") && line.contains(" KiB mapped, ")), "{}", mem.as_str());
        assert_eq!(run("map 0xc00b8000").as_str(), "0xc00b8000 -> 0x000b8000 rw\n");
        assert_eq!(run("map 1048576").as_str(), "0x00100000 not mapped\n");
        assert_eq!(run("map x").as_str(), "usage: map ADDR\n");
        assert!(run("peek 0xc00b8000").as_str().starts_with("0xc00b8000: 0x"));
        assert!(run("peek 0xc00b8001").as_str().starts_with("0xc00b8001: 0x"), "not a multiple of 4");
    }
}
