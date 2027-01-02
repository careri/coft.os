//! The process view: Ctrl+T, the kernel console's `ps`, and the visualiser's Tasks panel.
//!
//! One row per task, with the process's fields where the task runs a program: pid, parent, state,
//! ticks, name, cwd, open files, the child it waits for. The rows live in [`TASK_VIEW`], a
//! `#[repr(C)]` table at a fixed symbol, so the visualiser can read it from a running QEMU without
//! knowing Rust's layout of the scheduler and the process table. The timer refreshes it every
//! [`REFRESH_TICKS`] ticks; [`report`] refreshes it first, then prints it. See
//! `docs/kernel/view.md`.

use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::process;
use crate::sync::without_interrupts;
use crate::tasks::{self, MAX_TASKS, NAME_LENGTH};

/// "TASV" in memory, read as a little-endian 32-bit value.
pub const MAGIC: u32 = 0x5653_4154;
/// Changes with the layout of [`TaskView`] or [`Row`].
pub const VERSION: u32 = 1;
/// Timer ticks between refreshes: 100 ms.
pub const REFRESH_TICKS: u32 = 10;
/// Bytes of cwd text a row keeps: the end of a longer path.
pub const CWD_LENGTH: usize = 32;
/// `ppid` and `waits` when there is none.
pub const NONE: u32 = u32::MAX;

/// [`Row::flags`]: the task runs a user program (a process).
pub const FLAG_PROCESS: u32 = 1 << 0;
/// [`Row::flags`]: the cwd was longer than [`CWD_LENGTH`]; the row holds its end.
pub const FLAG_CWD_CUT: u32 = 1 << 1;

/// One task. Every field is 32 bits or bytes, so the layout is the same for any compiler.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Row {
    pub pid: u32,
    /// The parent's pid, or [`NONE`] (not a process, or started by the kernel's `run`).
    pub ppid: u32,
    /// [`tasks::State::code`]: 0 ready, 1 running, 2 blocked, 3 exited.
    pub state: u32,
    pub ticks: u32,
    /// Open files and directories (fd 3 and up); 0 for a task that is no process.
    pub files: u32,
    /// The pid of the child it waits for, or [`NONE`].
    pub waits: u32,
    pub flags: u32,
    /// The name, padded with NUL bytes.
    pub name: [u8; NAME_LENGTH],
    /// The cwd text, padded with NUL bytes; empty for a task that is no process.
    pub cwd: [u8; CWD_LENGTH],
}

impl Row {
    const EMPTY: Row = Row { pid: 0, ppid: NONE, state: 0, ticks: 0, files: 0, waits: NONE, flags: 0,
                             name: [0; NAME_LENGTH], cwd: [0; CWD_LENGTH] };

    fn text(bytes: &[u8]) -> &str {
        let length = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
        core::str::from_utf8(&bytes[..length]).unwrap_or("?")
    }

    pub fn name(&self) -> &str {
        Self::text(&self.name)
    }

    pub fn cwd(&self) -> &str {
        Self::text(&self.cwd)
    }
}

/// The table the visualiser reads: a header of six 32-bit values, then [`MAX_TASKS`] rows, of
/// which the first `count` are in use.
#[repr(C)]
pub struct TaskView {
    pub magic: u32,
    pub version: u32,
    pub count: u32,
    /// `size_of::<Row>()`: the visualiser checks it.
    pub row_size: u32,
    /// [`MAX_TASKS`].
    pub rows_max: u32,
    /// Refreshes so far: the visualiser sees whether the table changed.
    pub sequence: u32,
    pub rows: [Row; MAX_TASKS],
}

pub struct Shared(UnsafeCell<TaskView>);

// SAFETY: one CPU. Only `refresh` writes, always with interrupts off; `report` reads with
// `READING` set, which keeps the timer's refresh out.
unsafe impl Sync for Shared {}

/// The process view at a fixed symbol, for the visualiser (`tools/viz/tasks.py`).
#[unsafe(no_mangle)]
pub static TASK_VIEW: Shared = Shared(UnsafeCell::new(TaskView {
    magic: MAGIC,
    version: VERSION,
    count: 0,
    row_size: size_of::<Row>() as u32,
    rows_max: MAX_TASKS as u32,
    sequence: 0,
    rows: [Row::EMPTY; MAX_TASKS],
}));

/// Set while [`report`] prints: the timer leaves the table alone.
static READING: AtomicBool = AtomicBool::new(false);

fn copy(out: &mut [u8], text: &[u8]) {
    out.fill(0);
    out[..text.len()].copy_from_slice(text);
}

/// Fill [`TASK_VIEW`] from the scheduler and the process table. With interrupts off. `false` if
/// a table was not there or taken (the view keeps its last content).
fn refresh() -> bool {
    // SAFETY: interrupts are off, so nothing else runs; `report` reads only after this returns.
    let view = unsafe { &mut *TASK_VIEW.0.get() };
    let mut count = 0;
    let tasks_ok = tasks::try_visit(|id, state, ticks, name| {
        let mut row = Row::EMPTY;
        row.pid = id;
        row.state = state.code();
        row.ticks = ticks;
        copy(&mut row.name, name.as_str().as_bytes());
        view.rows[count] = row;
        count += 1;
    });
    if !tasks_ok {
        return false;
    }
    let tasks = count;
    let processes_ok = process::try_visit(|info| {
        let index = match view.rows[..tasks].iter().position(|row| row.pid == info.pid) {
            Some(index) => index,
            // A zombie whose task is already reaped.
            None if count < MAX_TASKS => {
                let mut row = Row::EMPTY;
                row.pid = info.pid;
                row.state = tasks::State::Exited.code();
                copy(&mut row.name, b"(ended)");
                view.rows[count] = row;
                count += 1;
                count - 1
            }
            None => return,
        };
        let row = &mut view.rows[index];
        row.flags = FLAG_PROCESS;
        row.ppid = info.parent.unwrap_or(NONE);
        row.files = info.files;
        row.waits = info.waits_for.unwrap_or(NONE);
        if info.zombie {
            row.state = tasks::State::Exited.code();
        }
        let cwd = if info.cwd.len() > CWD_LENGTH {
            row.flags |= FLAG_CWD_CUT;
            &info.cwd[info.cwd.len() - CWD_LENGTH..]
        } else {
            info.cwd
        };
        copy(&mut row.cwd, cwd);
    });
    if !processes_ok {
        return false;
    }
    view.count = count as u32;
    view.sequence = view.sequence.wrapping_add(1);
    true
}

/// Called by the timer interrupt after each tick, with interrupts off: refresh every
/// [`REFRESH_TICKS`] ticks, unless [`report`] is reading.
pub fn tick(ticks: u32) {
    if ticks % REFRESH_TICKS == 0 && !READING.load(Ordering::Acquire) {
        refresh();
    }
}

/// Column width of the cwd in [`report`].
const CWD_COLUMN: usize = 20;

struct Cwd<'a>(&'a Row);

impl fmt::Display for Cwd<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let row = self.0;
        if row.flags & FLAG_PROCESS == 0 {
            return f.pad("-");
        }
        let text = row.cwd();
        if row.flags & FLAG_CWD_CUT != 0 || text.len() > CWD_COLUMN {
            // The end of a path says more than its start. Cut at a character boundary.
            let mut start = text.len().saturating_sub(CWD_COLUMN - 3);
            while !text.is_char_boundary(start) {
                start += 1;
            }
            write!(f, "...{:<width$}", &text[start..], width = CWD_COLUMN - 3)
        } else {
            f.pad(text)
        }
    }
}

struct Pid(u32);

impl fmt::Display for Pid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.0 == NONE { f.pad("-") } else { fmt::Display::fmt(&self.0, f) }
    }
}

const STATES: [&str; 4] = ["ready", "running", "blocked", "exited"];

/// Print the process view: the table refreshed now. Called from task 0 (Ctrl+T, `ps`) and tests.
pub fn report(out: &mut dyn Write) -> fmt::Result {
    READING.store(true, Ordering::Release);
    without_interrupts(refresh);
    // SAFETY: `READING` keeps the timer from writing while the rows are read; only task 0 reports.
    let view = unsafe { &*TASK_VIEW.0.get() };
    let result = (|| {
        writeln!(out, " pid ppid state      ticks  {:<16} {:<20} files waits", "name", "cwd")?;
        for row in &view.rows[..view.count as usize] {
            let state = STATES.get(row.state as usize).copied().unwrap_or("?");
            let files = if row.flags & FLAG_PROCESS != 0 { row.files } else { NONE };
            writeln!(out, "{:>4} {:>4} {:<8} {:>7}  {:<16} {:<20} {:>5} {:>5}",
                     row.pid, Pid(row.ppid), state, row.ticks, row.name(), Cwd(row), Pid(files), Pid(row.waits))?;
        }
        Ok(())
    })();
    READING.store(false, Ordering::Release);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Text;

    #[test_case]
    fn the_layout_is_fixed() {
        assert_eq!(size_of::<Row>(), 7 * 4 + NAME_LENGTH + CWD_LENGTH);
        assert_eq!(core::mem::offset_of!(Row, name), 28);
        assert_eq!(core::mem::offset_of!(Row, cwd), 44);
        assert_eq!(core::mem::offset_of!(TaskView, rows), 24);
    }

    #[test_case]
    fn refresh_fills_the_header_and_task_0() {
        let before = unsafe { (*TASK_VIEW.0.get()).sequence };
        assert!(without_interrupts(refresh));
        // SAFETY: task 0 alone reads it; the timer may refresh it meanwhile, with the same content.
        let view = unsafe { &*TASK_VIEW.0.get() };
        assert_eq!((view.magic, view.version, view.rows_max), (MAGIC, VERSION, MAX_TASKS as u32));
        assert_eq!(view.row_size as usize, size_of::<Row>());
        assert_ne!(view.sequence, before);
        assert!(view.count >= 1);
        let kmain = &view.rows[0];
        assert_eq!((kmain.pid, kmain.name(), kmain.state, kmain.flags), (0, "kmain", 1, 0));
    }

    #[test_case]
    fn report_prints_a_header_and_kmain() {
        let mut text = alloc::string::String::new();
        report(&mut text).unwrap();
        let mut lines = text.as_str().lines();
        assert!(lines.next().unwrap().starts_with(" pid ppid state"), "{text}");
        let kmain = lines.next().unwrap();
        assert!(kmain.starts_with("   0    - running "), "{kmain}");
        assert!(kmain.contains(" kmain "), "{kmain}");
        assert!(kmain.ends_with(" -                        -     -"), "{kmain}");
    }

    #[test_case]
    fn a_long_cwd_shows_its_end() {
        let mut row = Row::EMPTY;
        row.flags = FLAG_PROCESS | FLAG_CWD_CUT;
        copy(&mut row.cwd, b"/0123456789/abcdefghij/klmnopqrs");
        let mut text = Text::new();
        write!(text, "[{}]", Cwd(&row)).unwrap();
        assert_eq!(text.as_str(), "[...defghij/klmnopqrs]");
        row.flags = FLAG_PROCESS;
        copy(&mut row.cwd, b"/bin");
        let mut text = Text::new();
        write!(text, "[{:<20}]", Cwd(&row)).unwrap();
        assert_eq!(text.as_str(), "[/bin                ]");
    }
}
