//! Processes (step 13): a user program with its task, page directory, open files and parent.
//!
//! The table holds one entry per process, keyed by pid (= its task id). An entry outlives its task
//! when the process has a parent that has not collected its status yet: a zombie. `exec` (a
//! syscall) starts a child; `wait` blocks until the child ends and collects its status; a parent
//! that ends releases its zombies and orphans its running children. See `docs/kernel/process.md`.

use core::fmt;

use crate::elf::{self, Image, FIRST_PAGE};
use crate::ext2::{self, FsError, Inode};
use crate::frames::{self, FRAME_SIZE};
use crate::paging;
use crate::path;
use crate::sync::{without_interrupts, SpinLock};
use crate::tasks::{self, WaitQueue, MAX_TASKS};

/// Open files a process can have, 0-2 included.
pub const MAX_FDS: usize = 8;
/// Longest command line (`exec`, `run`).
pub const LINE_MAX: usize = 128;

/// What a file descriptor (fd) refers to. An fd is a small number a process uses to name
/// something it reads or writes: an index into its own table of [`MAX_FDS`] entries. Every
/// process starts with 0 (the keyboard), 1 and 2 (the screen); `open` gives the lowest free one
/// (3 and up) for a file on the disk, `close` frees it. The numbers are the process's own: fd 3 in one
/// process and fd 3 in another are unrelated. See `docs/kernel/process.md`.
#[derive(Clone, Copy)]
pub enum Open {
    /// fd 0: the keys ([`crate::terminal`]).
    Keyboard,
    /// fd 1 and 2: the screen and COM1.
    Screen,
    /// A file or directory on the disk: its inode number (step 17: the inode is read again at each
    /// use, since the file can change), how far it has been read or written (a byte offset; for a
    /// directory the offset of the next record `getdents` gives), and the `open` flags.
    File { inode: u32, offset: usize, flags: u32 },
}

/// A process's current directory (step 16): the inode number, read again at each use, and the
/// absolute, normalized text `getcwd` returns.
#[derive(Clone, Copy)]
struct Cwd {
    inode: u32,
    path: [u8; ext2::PATH_MAX],
    length: usize,
}

impl Cwd {
    const ROOT: Cwd = {
        let mut path = [0u8; ext2::PATH_MAX];
        path[0] = b'/';
        Cwd { inode: ext2::ROOT, path, length: 1 }
    };
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// `exit` with this code (or `main` returned it).
    Exited(i32),
    /// Killed by this CPU exception (0: Ctrl+C).
    Killed(u32),
}

/// What Ctrl+C does to a process (step 14, syscall 8 `interrupt_mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// It ends, and every running process it started (the default).
    Kill,
    /// It goes on, and gets the byte 0x03 on fd 0 instead: a shell at its prompt.
    Byte,
}

struct Process {
    pid: u32,
    parent: Option<u32>,
    /// Set once it has ended, while its parent may still collect it.
    zombie: Option<Status>,
    /// The program's inode (a copy: the disk is read-only).
    file: Inode,
    fds: [Option<Open>; MAX_FDS],
    /// The child it is blocked in `wait` for: Ctrl+C follows this (step 13e).
    waits_for: Option<u32>,
    /// The command line, until the child has loaded and copied it.
    line: [u8; LINE_MAX],
    line_length: usize,
    /// Set by [`loaded`] right before the program enters ring 3: from then on Ctrl+C acts within
    /// a tick (during the load, in ring 0, a kill waits).
    in_user: bool,
    /// What Ctrl+C does when this process is the target ([`interrupt`]).
    on_interrupt: Mode,
    /// Where a relative path starts: the parent's at `spawn`, `/` for a program `run` starts.
    cwd: Cwd,
}

static TABLE: SpinLock<[Option<Process>; MAX_TASKS]> = SpinLock::new([const { None }; MAX_TASKS]);
/// Tasks blocked in [`wait`]: woken by every exit, each checks its own child.
static EXITS: WaitQueue = WaitQueue::new();

/// The table, locked with interrupts off.
fn with<T>(action: impl FnOnce(&mut [Option<Process>; MAX_TASKS]) -> T) -> T {
    without_interrupts(|| action(&mut TABLE.lock()))
}

fn find(table: &mut [Option<Process>; MAX_TASKS], pid: u32) -> Option<&mut Process> {
    table.iter_mut().flatten().find(|process| process.pid == pid)
}

#[derive(Debug, PartialEq, Eq)]
pub enum SpawnError {
    /// No such file on the disk.
    NotFound,
    /// A component of the program's path before the last is not a directory.
    NotADirectory,
    /// The program's path is over `ext2::PATH_MAX` bytes.
    NameTooLong,
    /// A directory, symlink or device, not a regular file.
    NotAFile,
    /// The file is not a program this kernel can load.
    NotElf(elf::ElfError),
    /// Reading the file failed: the disk, or a damaged file system.
    Fs(FsError),
    /// The command line is longer than [`LINE_MAX`], or empty.
    BadLine,
    /// Every table entry is taken (zombies keep theirs).
    TableFull,
    /// No frame for the page directory or for reading the first page.
    OutOfMemory,
    Task(tasks::SpawnError),
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            SpawnError::NotFound => f.write_str("no such program (run lists them)"),
            SpawnError::NotADirectory => f.write_str("a component of the path is not a directory"),
            SpawnError::NameTooLong => write!(f, "path over {} bytes", ext2::PATH_MAX),
            SpawnError::NotAFile => f.write_str("not a regular file"),
            SpawnError::NotElf(error) => write!(f, "bad ELF: {error}"),
            SpawnError::Fs(error) => write!(f, "{error}"),
            SpawnError::BadLine => write!(f, "the command line is empty or over {LINE_MAX} bytes"),
            SpawnError::TableFull => f.write_str("the process table is full"),
            SpawnError::OutOfMemory => f.write_str("out of memory"),
            SpawnError::Task(error) => write!(f, "{error}"),
        }
    }
}

/// The program name of a command line: its first word.
pub fn program_name(line: &str) -> &str {
    line.split(' ').find(|word| !word.is_empty()).unwrap_or("")
}

/// Read `file`'s first page (at most [`FIRST_PAGE`] bytes) from the disk into a fresh frame and
/// check its ELF headers against the file's size. The frame is freed again; the [`Image`] is a
/// copy. Used by [`spawn`] and by the child when it loads the program.
pub fn headers(file: &Inode) -> Result<Image, SpawnError> {
    const _: () = assert!(FIRST_PAGE <= FRAME_SIZE);
    let frame = frames::alloc().ok_or(SpawnError::OutOfMemory)?;
    // SAFETY: a fresh frame, in the direct map, used by nothing else until it is freed below.
    let page = unsafe {
        core::slice::from_raw_parts_mut(paging::phys_to_virt(frame.address()) as usize as *mut u8, FIRST_PAGE)
    };
    let length = file.size().min(FIRST_PAGE);
    let result = match file.read_at(0, &mut page[..length]) {
        Ok(_) => elf::parse_headers(&page[..length], file.size()).map_err(SpawnError::NotElf),
        Err(error) => Err(SpawnError::Fs(error)),
    };
    frames::free(frame);
    result
}

/// The file a program name names: a path from the cwd if it holds a `/` (`./hello`, `/bin/hello`),
/// else `/bin/NAME` (as a shell's PATH with one entry).
pub fn find_program(name: &str) -> Result<Inode, SpawnError> {
    const BIN: &str = "/bin/";
    let found = if name.contains('/') {
        resolve(name)
    } else {
        if BIN.len() + name.len() > ext2::PATH_MAX {
            return Err(SpawnError::NameTooLong);
        }
        let mut buffer = [0u8; ext2::PATH_MAX];
        buffer[..BIN.len()].copy_from_slice(BIN.as_bytes());
        buffer[BIN.len()..BIN.len() + name.len()].copy_from_slice(name.as_bytes());
        ext2::lookup(core::str::from_utf8(&buffer[..BIN.len() + name.len()]).unwrap())
    };
    match found {
        Ok(inode) if inode.is_file() => Ok(inode),
        Ok(_) => Err(SpawnError::NotAFile),
        Err(FsError::NotFound | FsError::NotMounted) => Err(SpawnError::NotFound),
        Err(FsError::NotADirectory) => Err(SpawnError::NotADirectory),
        Err(FsError::NameTooLong) => Err(SpawnError::NameTooLong),
        Err(error) => Err(SpawnError::Fs(error)),
    }
}

/// Start the program named by the first word of `line` as a new process, child of `parent`
/// (`None`: started by the kernel's `run`). `entry` is the task's entry (`user::user_entry`).
/// The ELF headers are checked here ([`headers`]), so a bad file fails at once; the child loads
/// the segments itself. Returns the pid.
pub fn spawn(line: &str, parent: Option<u32>, entry: extern "C" fn(usize)) -> Result<u32, SpawnError> {
    if line.len() > LINE_MAX {
        return Err(SpawnError::BadLine);
    }
    let name = program_name(line);
    if name.is_empty() {
        return Err(SpawnError::BadLine);
    }
    let file = find_program(name)?;
    headers(&file)?;
    // The task is named after the last component of the path: `/bin/hello` and `hello` are `hello`.
    let task_name = name.rsplit('/').next().unwrap_or(name);
    // Interrupts off from here to the entry: the child cannot run before its entry is complete.
    without_interrupts(|| {
        let mut table = TABLE.lock();
        let slot = table.iter().position(Option::is_none).ok_or(SpawnError::TableFull)?;
        let directory = paging::new_directory().ok_or(SpawnError::OutOfMemory)?;
        let pid = match tasks::spawn_in(task_name, entry, 0, tasks::FLAGS_IF, directory) {
            Ok(pid) => pid,
            Err(error) => {
                paging::free_directory(directory);
                return Err(SpawnError::Task(error));
            }
        };
        let mut fds = [None; MAX_FDS];
        fds[0] = Some(Open::Keyboard);
        fds[1] = Some(Open::Screen);
        fds[2] = Some(Open::Screen);
        let mut saved = [0u8; LINE_MAX];
        saved[..line.len()].copy_from_slice(line.as_bytes());
        let cwd = parent.and_then(|parent| find(&mut *table, parent)).map_or(Cwd::ROOT, |parent| parent.cwd);
        table[slot] = Some(Process { pid, parent, zombie: None, file, fds, waits_for: None, line: saved,
                                     line_length: line.len(), in_user: false, on_interrupt: Mode::Kill, cwd });
        Ok(pid)
    })
}

/// The running process's program file and its command line, copied into `line`; `None` if the
/// running task is not a process.
pub fn start_info(line: &mut [u8; LINE_MAX]) -> Option<(Inode, usize)> {
    let pid = tasks::current_id();
    with(|table| {
        let process = find(table, pid)?;
        line.copy_from_slice(&process.line);
        Some((process.file, process.line_length))
    })
}

/// The running process has loaded its program and is about to enter ring 3.
pub fn loaded() {
    let pid = tasks::current_id();
    with(|table| {
        if let Some(process) = find(table, pid) {
            process.in_user = true;
        }
    })
}

/// Whether process `pid` has loaded its program and entered ring 3 ([`loaded`]), for the tests.
#[cfg_attr(not(test), allow(dead_code))]
pub fn in_user(pid: u32) -> bool {
    with(|table| find(table, pid).is_some_and(|process| process.in_user))
}

/// Set what Ctrl+C does to the running process. A task that is not a process (task 0 in the
/// tests) has nothing to set: ignored.
pub fn set_mode(mode: Mode) {
    let pid = tasks::current_id();
    with(|table| {
        if let Some(process) = find(table, pid) {
            process.on_interrupt = mode;
        }
    })
}

/// The child process `pid` is blocked in `wait` for, for the tests.
#[cfg(test)]
pub fn waits_for(pid: u32) -> Option<u32> {
    with(|table| find(table, pid).and_then(|process| process.waits_for))
}

/// Whether the running process was started by another one (its end is then reported by `wait`,
/// not printed).
pub fn has_parent() -> bool {
    let pid = tasks::current_id();
    with(|table| find(table, pid).is_some_and(|process| process.parent.is_some()))
}

/// The running process has ended with `status`: a zombie if its parent may still collect it, else
/// gone. Its zombies go, its running children lose their parent, waiters are woken. Called with
/// interrupts off by `user::finish`, just before `tasks::exit`.
pub fn exited(status: Status) {
    let pid = tasks::current_id();
    with(|table| {
        let parent = find(table, pid).and_then(|process| process.parent);
        let parent_alive = parent.is_some_and(|p| find(table, p).is_some_and(|parent| parent.zombie.is_none()));
        for entry in table.iter_mut() {
            match entry {
                Some(process) if process.pid == pid => {
                    if parent_alive {
                        process.zombie = Some(status);
                        process.fds = [None; MAX_FDS];
                    } else {
                        *entry = None;
                    }
                }
                Some(process) if process.parent == Some(pid) => {
                    if process.zombie.is_some() {
                        *entry = None; // nobody will collect it now
                    } else {
                        process.parent = None;
                    }
                }
                _ => {}
            }
        }
    });
    tasks::wake_all(&EXITS);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitError {
    /// Not a child of the caller, or already collected.
    NotAChild,
    /// Ctrl+C asked for the caller's end while it waited.
    Interrupted,
}

/// Block until the caller's child `pid` has ended; collect its status (the entry goes).
pub fn wait(pid: u32) -> Result<Status, WaitError> {
    let me = tasks::current_id();
    let is_child = with(|table| find(table, pid).is_some_and(|process| process.parent == Some(me)));
    if !is_child || pid == me {
        return Err(WaitError::NotAChild);
    }
    set_waits_for(me, Some(pid));
    let mut status = None;
    let done = tasks::wait_until(&EXITS, || {
        status = with(|table| {
            let entry = table.iter_mut().find(|entry| matches!(entry, Some(p) if p.pid == pid))?;
            let ended = entry.as_ref()?.zombie?;
            *entry = None;
            Some(ended)
        });
        status.is_some()
    });
    set_waits_for(me, None);
    if !done {
        return Err(WaitError::Interrupted);
    }
    Ok(status.unwrap())
}

fn set_waits_for(pid: u32, child: Option<u32>) {
    with(|table| {
        if let Some(process) = find(table, pid) {
            process.waits_for = child;
        }
    })
}

/// Ctrl+C for the foreground process `pid`: follow the `wait` chain (while a process waits for a
/// child, go to the child) and ask the last one to end, and with it every running process it
/// started (children, their children, …): otherwise a child it did not wait for would run on as an
/// orphan that nothing can stop. A target in [`Mode::Byte`] is not ended itself: with no running
/// child it gets the byte 0x03 on fd 0 (a shell at its prompt); with one it is between `exec` and
/// `wait`, so its descendants are ended and no byte is pushed. The mode counts only for the target:
/// a mode Byte descendant is ended like the rest. In step 14 the shell waits for its program, so
/// this ends the program and what it started. Returns the target.
pub fn interrupt(pid: u32) -> u32 {
    let (asked, count, mode) = with(|table| {
        let mut target = pid;
        // At most one step per entry: a chain can never be longer than the table.
        for _ in 0..MAX_TASKS {
            match find(table, target).and_then(|process| process.waits_for) {
                Some(child) if find(table, child).is_some_and(|c| c.zombie.is_none()) => target = child,
                _ => break,
            }
        }
        let mode = find(table, target).map_or(Mode::Kill, |process| process.on_interrupt);
        // The target, then its running descendants: each pass adds the children of the pids
        // found so far. A pid is in the table once, so the list never holds more than the table.
        let mut asked = [0u32; MAX_TASKS];
        asked[0] = target;
        let mut count = 1;
        let mut next = 0;
        while next < count {
            let parent = asked[next];
            for process in table.iter().flatten() {
                if process.parent == Some(parent) && process.zombie.is_none() && count < MAX_TASKS {
                    asked[count] = process.pid;
                    count += 1;
                }
            }
            next += 1;
        }
        (asked, count, mode)
    });
    let first = match mode {
        Mode::Kill => 0,
        Mode::Byte if count == 1 => {
            crate::terminal::push_byte(0x03);
            return asked[0];
        }
        Mode::Byte => 1, // its children and theirs, not itself
    };
    for &id in &asked[first..count] {
        tasks::request_kill(id);
    }
    asked[0]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FdError {
    /// The file system refused: not found, not a directory, no space, … (`syscall::fs_errno`).
    Fs(FsError),
    /// A symlink or device: not followed or not supported yet.
    NotAFile,
    /// A flag asks for writing and there is no file system to write.
    ReadOnly,
    /// An unknown flag, or access mode 3.
    BadFlags,
    /// All [`MAX_FDS`] in use.
    TooMany,
    /// Not an open fd (or not one for this).
    BadFd,
}

/// `open` flags: Linux's (i386) values.
pub const O_ACCMODE: u32 = 0x3;
pub const O_RDONLY: u32 = 0x0;
pub const O_WRONLY: u32 = 0x1;
#[cfg_attr(not(test), allow(dead_code))] // named for `open`'s callers; `writable` tests the mode
pub const O_RDWR: u32 = 0x2;
pub const O_CREAT: u32 = 0x40;
pub const O_EXCL: u32 = 0x80;
pub const O_TRUNC: u32 = 0x200;
pub const O_APPEND: u32 = 0x400;
pub const O_DIRECTORY: u32 = 0x1_0000;
/// `O_NOCTTY`, `O_LARGEFILE`, `O_CLOEXEC`: accepted and ignored (a libc passes them).
const O_IGNORED: u32 = 0x100 | 0x8000 | 0x8_0000;
/// Every flag `open` knows.
const O_KNOWN: u32 = O_ACCMODE | O_CREAT | O_EXCL | O_TRUNC | O_APPEND | O_DIRECTORY | O_IGNORED;

/// Whether `flags` (from `open`) allow writing.
pub fn writable(flags: u32) -> bool {
    flags & O_ACCMODE != O_RDONLY
}

/// The inode a relative path starts from: the running process's cwd, `/` for a task that is not a
/// process. Copied out of the table: no disk access under its lock.
fn start() -> u32 {
    let pid = tasks::current_id();
    with(|table| find(table, pid).map_or(ext2::ROOT, |process| process.cwd.inode))
}

/// Open the file or directory at `path` (from the cwd if relative); returns the fd. The flags are
/// checked first. `O_CREAT` creates a missing file (mode 0644), `O_EXCL` with it refuses an
/// existing one, `O_TRUNC` empties a file opened for writing. A directory opens read-only.
pub fn open(path: &str, flags: u32) -> Result<u32, FdError> {
    if flags & !O_KNOWN != 0 || flags & O_ACCMODE == O_ACCMODE {
        return Err(FdError::BadFlags);
    }
    let write = writable(flags);
    if (write || flags & O_CREAT != 0) && ext2::mounted().is_err() {
        return Err(FdError::ReadOnly);
    }
    let pid = tasks::current_id();
    let free_slot = || with(|table| {
        let process = find(table, pid).ok_or(FdError::BadFd)?;
        process.fds.iter().position(Option::is_none).ok_or(FdError::TooMany)
    });
    let inode = if flags & O_CREAT != 0 {
        free_slot()?; // no file is created for an fd that cannot be given
        ext2::create(start(), path, flags & O_EXCL != 0).map(|(inode, _)| inode)
    } else {
        ext2::lookup_from(start(), path)
    };
    let inode = inode.map_err(|error| FdError::Fs(if error == FsError::NotMounted { FsError::NotFound } else { error }))?;
    if flags & O_DIRECTORY != 0 && !inode.is_dir() {
        return Err(FdError::Fs(FsError::NotADirectory));
    }
    if inode.is_dir() && write {
        return Err(FdError::Fs(FsError::IsADirectory));
    }
    if !inode.is_file() && !inode.is_dir() {
        return Err(FdError::NotAFile);
    }
    free_slot()?;
    if write && flags & O_TRUNC != 0 {
        ext2::truncate(inode.number).map_err(FdError::Fs)?;
    }
    with(|table| {
        let process = find(table, pid).ok_or(FdError::BadFd)?;
        let fd = process.fds.iter().position(Option::is_none).ok_or(FdError::TooMany)?;
        process.fds[fd] = Some(Open::File { inode: inode.number, offset: 0, flags });
        Ok(fd as u32)
    })
}

/// Whether any process has inode `number` open.
fn open_anywhere(table: &[Option<Process>; MAX_TASKS], number: u32) -> bool {
    table.iter().flatten().flat_map(|process| process.fds.iter().flatten())
        .any(|open| matches!(open, Open::File { inode, .. } if *inode == number))
}

/// Close `fd`. The last `close` of a file `unlink` removed while it was open frees it.
pub fn close(fd: u32) -> Result<(), FdError> {
    let pid = tasks::current_id();
    let (closed, still_open) = with(|table| {
        let slot = find(table, pid).and_then(|process| process.fds.get_mut(fd as usize)).ok_or(FdError::BadFd)?;
        let closed = slot.take().ok_or(FdError::BadFd)?;
        let still_open = match closed {
            Open::File { inode, .. } => open_anywhere(table, inode),
            _ => true,
        };
        Ok((closed, still_open))
    })?;
    if let (Open::File { inode, .. }, false) = (closed, still_open) {
        // A failure here leaves an inode e2fsck reports as unattached; `close` itself succeeded.
        let _ = ext2::release(inode);
    }
    Ok(())
}

/// Close every open file of the running process: at its end (`user::finish`), with interrupts on.
pub fn close_files() {
    for fd in 3..MAX_FDS as u32 {
        let _ = close(fd);
    }
}

/// Remove the file `path` (from the cwd if relative). If some fd still holds it, it is freed at the
/// last `close`.
pub fn unlink(path: &str) -> Result<(), FsError> {
    ext2::unlink(start(), path, |number| with(|table| open_anywhere(table, number)))
}

/// Make the directory `path`.
pub fn mkdir(path: &str) -> Result<(), FsError> {
    ext2::mkdir(start(), path).map(|_| ())
}

/// Remove the empty directory `path`: `Busy` if it is some process's cwd.
pub fn rmdir(path: &str) -> Result<(), FsError> {
    ext2::rmdir(start(), path, |number| with(|table| table.iter().flatten().any(|process| process.cwd.inode == number)))
}

/// What `fd` refers to in the running process.
pub fn fd(fd: u32) -> Option<Open> {
    let pid = tasks::current_id();
    with(|table| find(table, pid).and_then(|process| process.fds.get(fd as usize).copied().flatten()))
}

/// Move a file fd's offset forward by `count` (after a read).
pub fn advance(fd: u32, count: usize) {
    let pid = tasks::current_id();
    with(|table| {
        if let Some(Some(Open::File { offset, .. })) = find(table, pid).and_then(|process| process.fds.get_mut(fd as usize)) {
            *offset += count;
        }
    })
}

/// Set a file fd's offset (`lseek`, `getdents`).
pub fn set_offset(fd: u32, to: usize) {
    let pid = tasks::current_id();
    with(|table| {
        if let Some(Some(Open::File { offset, .. })) = find(table, pid).and_then(|process| process.fds.get_mut(fd as usize)) {
            *offset = to;
        }
    })
}

/// `lseek`'s whence.
pub const SEEK_SET: u32 = 0;
pub const SEEK_CUR: u32 = 1;
pub const SEEK_END: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekError {
    /// An unknown whence, or a result below 0.
    Invalid,
    /// A result over `i32::MAX`: it must fit EAX as a count.
    Overflow,
}

/// The offset `lseek(fd, delta, whence)` moves to from `offset`, in a file of `size` bytes. Past the
/// end is allowed (a read there gives 0).
pub fn seek(offset: usize, size: usize, whence: u32, delta: i32) -> Result<usize, SeekError> {
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => offset as i64,
        SEEK_END => size as i64,
        _ => return Err(SeekError::Invalid),
    };
    match base + delta as i64 {
        new if new < 0 => Err(SeekError::Invalid),
        new if new > i32::MAX as i64 => Err(SeekError::Overflow),
        new => Ok(new as usize),
    }
}

/// The inode `path` names: an absolute path from `/`, a relative one from the running process's
/// cwd (`/` for a task that is not a process). The cwd's inode number is copied out of the table
/// first: no disk access under its lock.
pub fn resolve(path: &str) -> Result<Inode, FsError> {
    if path.starts_with('/') {
        return ext2::lookup(path);
    }
    ext2::lookup_from(start(), path)
}

/// Make `path` the running process's cwd: it must name a directory. The lookup comes first (so
/// `file/..` is `NotADirectory`, as POSIX says), then the new text is joined from the old one under
/// the table lock, with no disk access, and inode and text are set together. A task that is not a
/// process keeps `/`.
pub fn chdir(path: &str) -> Result<(), FsError> {
    let dir = resolve(path)?;
    if !dir.is_dir() {
        return Err(FsError::NotADirectory);
    }
    let pid = tasks::current_id();
    with(|table| {
        let Some(process) = find(table, pid) else { return Ok(()) };
        let mut joined = [0u8; ext2::PATH_MAX];
        let cwd = core::str::from_utf8(&process.cwd.path[..process.cwd.length]).unwrap_or("/");
        let length = path::join(cwd, path, &mut joined).map_err(|_| FsError::NameTooLong)?;
        process.cwd = Cwd { inode: dir.number, path: joined, length };
        Ok(())
    })
}

/// The running process's cwd text, copied into `text`; returns its length. `/` for a task that is
/// not a process.
pub fn cwd(text: &mut [u8; ext2::PATH_MAX]) -> usize {
    let pid = tasks::current_id();
    with(|table| {
        let cwd = find(table, pid).map_or(Cwd::ROOT, |process| process.cwd);
        text.copy_from_slice(&cwd.path);
        cwd.length
    })
}

/// What [`crate::view`] shows of a process.
pub struct Info<'a> {
    pub pid: u32,
    pub parent: Option<u32>,
    /// Open files and directories (fd 3 and up).
    pub files: u32,
    /// The child it is blocked in `wait` for.
    pub waits_for: Option<u32>,
    /// The cwd text.
    pub cwd: &'a [u8],
    /// Ended, not yet collected by its parent.
    pub zombie: bool,
}

/// Call `visit` for every process. With interrupts off: takes the table with `try_lock`; `false` if
/// it is taken (never, on one CPU: every holder has interrupts off).
pub fn try_visit(mut visit: impl FnMut(&Info)) -> bool {
    let Some(table) = TABLE.try_lock() else { return false };
    for process in table.iter().flatten() {
        let files = process.fds.iter().filter(|fd| matches!(fd, Some(Open::File { .. }))).count() as u32;
        visit(&Info {
            pid: process.pid,
            parent: process.parent,
            files,
            waits_for: process.waits_for,
            cwd: &process.cwd.path[..process.cwd.length],
            zombie: process.zombie.is_some(),
        });
    }
    true
}

/// How many entries are in use (running processes and zombies), for the tests.
#[cfg_attr(not(test), allow(dead_code))]
pub fn count() -> usize {
    with(|table| table.iter().flatten().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn the_program_name_is_the_first_word() {
        assert_eq!(program_name("cat hello.txt"), "cat");
        assert_eq!(program_name("  ls  "), "ls");
        assert_eq!(program_name(""), "");
    }

    #[test_case]
    fn spawn_refuses_bad_lines_and_files() {
        extern "C" fn never(_: usize) {}
        assert_eq!(spawn("", None, never), Err(SpawnError::BadLine));
        let long = [b'a'; LINE_MAX + 1];
        assert_eq!(spawn(core::str::from_utf8(&long).unwrap(), None, never), Err(SpawnError::BadLine));
        assert_eq!(spawn("nosuch", None, never), Err(SpawnError::NotFound));
        assert!(matches!(spawn("/hello.txt", None, never), Err(SpawnError::NotElf(_))));
        assert_eq!(spawn("hello.txt", None, never), Err(SpawnError::NotFound), "a name without / is looked for in /bin");
        assert_eq!(spawn("/bin", None, never), Err(SpawnError::NotAFile));
        assert_eq!(spawn("/hello.txt/x", None, never), Err(SpawnError::NotADirectory));
        assert_eq!(spawn("bin/nosuch", None, never), Err(SpawnError::NotFound), "a relative path: from the cwd");
        assert_eq!(find_program("bin/hello").map(|i| i.number), find_program("hello").map(|i| i.number), "task 0's cwd is /");
        assert_eq!(find_program("/bin/hello").map(|i| i.number), find_program("hello").map(|i| i.number));
        assert_eq!(count(), 0, "nothing added");
    }

    #[test_case]
    fn open_checks_flags_before_the_path() {
        assert_eq!(open("/nosuch", 3), Err(FdError::BadFlags), "access mode 3");
        assert_eq!(open("/nosuch", 0x4), Err(FdError::BadFlags), "an unknown bit");
        assert_eq!(open("/nosuch", 0x100 | 0x8000 | 0x8_0000), Err(FdError::Fs(FsError::NotFound)), "ignored flags");
        assert_eq!(open("/nosuch", O_WRONLY), Err(FdError::Fs(FsError::NotFound)), "writing, no O_CREAT");
        assert_eq!(open("/hello.txt", O_DIRECTORY), Err(FdError::Fs(FsError::NotADirectory)));
        assert_eq!(open("/hello.txt/x", 0), Err(FdError::Fs(FsError::NotADirectory)));
        assert_eq!(open("/bin", O_WRONLY), Err(FdError::Fs(FsError::IsADirectory)), "a directory is read-only");
        assert_eq!(open("/bin", O_RDWR), Err(FdError::Fs(FsError::IsADirectory)));
        assert_eq!(open("/bin", O_DIRECTORY), Err(FdError::BadFd), "found: task 0 has no fd table");
        assert_eq!(open("/new", O_CREAT | O_WRONLY), Err(FdError::BadFd), "no fd table: nothing created");
        assert_eq!(ext2::lookup("/new").err(), Some(FsError::NotFound));
    }

    #[test_case]
    fn seek_moves_within_the_rules() {
        assert_eq!(seek(10, 100, SEEK_SET, 5), Ok(5));
        assert_eq!(seek(10, 100, SEEK_CUR, 5), Ok(15));
        assert_eq!(seek(10, 100, SEEK_CUR, -10), Ok(0));
        assert_eq!(seek(10, 100, SEEK_END, -1), Ok(99));
        assert_eq!(seek(10, 100, SEEK_END, 50), Ok(150), "past the end");
        assert_eq!(seek(10, 100, SEEK_CUR, -11), Err(SeekError::Invalid));
        assert_eq!(seek(10, 100, 3, 0), Err(SeekError::Invalid), "whence");
        assert_eq!(seek(i32::MAX as usize, 0, SEEK_CUR, 1), Err(SeekError::Overflow));
        assert_eq!(seek(0, 0, SEEK_SET, i32::MAX), Ok(i32::MAX as usize));
    }

    #[test_case]
    fn resolve_takes_task_0_from_root() {
        let bin = resolve("/bin").unwrap();
        assert_eq!(resolve("bin").map(|i| i.number), Ok(bin.number));
        assert_eq!(resolve("./bin/../bin/hello").map(|i| i.number), resolve("/bin/hello").map(|i| i.number));
        assert_eq!(ext2::lookup_from(bin.number, "hello").map(|i| i.number), resolve("/bin/hello").map(|i| i.number),
                   "from a cwd of /bin");
        assert_eq!(ext2::lookup_from(bin.number, "../hello.txt").map(|i| i.number), resolve("hello.txt").map(|i| i.number));
        assert_eq!(resolve("hello.txt/x").err(), Some(FsError::NotADirectory));
    }

    #[test_case]
    fn task_0_is_not_a_process() {
        assert_eq!(fd(1).map(|_| ()), None);
        assert_eq!(open("hello.txt", 0), Err(FdError::BadFd));
        let mut text = [0u8; ext2::PATH_MAX];
        let length = cwd(&mut text);
        assert_eq!(&text[..length], b"/");
        assert_eq!(chdir("/bin"), Ok(()), "accepted, but nothing to keep it in");
        let length = cwd(&mut text);
        assert_eq!(&text[..length], b"/");
        assert_eq!(close(0), Err(FdError::BadFd));
        assert_eq!(wait(1), Err(WaitError::NotAChild));
    }
}
