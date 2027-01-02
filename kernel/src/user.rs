//! User programs in ring 3 (step 12): load one from the disk (steps 13, 13f, 15), enter it, end it.
//!
//! A program runs as a process (`process.rs`, step 13): a kernel task with a page directory of its
//! own. The task's entry, [`user_entry`], maps the program's ELF segments from 0x00400000 and a stack
//! page below 0xC0000000, all with U/S = 1, then drops to ring 3 with `iret` ([`enter_user`]).
//! From there the task enters the kernel only through an interrupt: a syscall (`syscall`), an
//! IRQ, or an exception, which [`kill`]s it.
//!
//! Every program uses the same addresses, each in its own PD, so several run at once. See
//! `docs/kernel/user-mode.md`.

use core::arch::asm;
use core::fmt::{self, Write};

use crate::elf::{Image, PROGRAM_END, PROGRAM_START};
use crate::frames::{self, Frame, FRAME_SIZE};
use crate::interrupts::{Frame as InterruptFrame, Report, PAGE_FAULT};
use crate::process::{self, SpawnError, Status, LINE_MAX};
use crate::ext2::{self, FsError, Inode};
use crate::paging::{self, KERNEL_BASE, PAGE_SIZE, USER, WRITABLE};
use crate::sync::{without_interrupts, SpinLock};
use crate::{gdt, tasks};

/// The user stack: one page right below the kernel half. Its top holds the command line, below it
/// `_start`'s arguments ([`push_line`]).
pub const STACK_PAGE: u32 = KERNEL_BASE - PAGE_SIZE;
/// The stack's page table: the last 4 MiB below the kernel half.
const STACK_TABLE: u32 = KERNEL_BASE - (4 << 20);
/// EFLAGS in ring 3: IF and the always-one bit; IOPL 0, so `in`, `out`, `cli` are a #GP.
const USER_FLAGS: u32 = 0x202;

/// How the last program ended, for the tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// It called `exit` with this status (or returned it from `main`).
    Code(i32),
    /// It was killed by this CPU exception.
    Killed(u32),
    /// It could not be loaded: out of memory or a disk error (the ELF was checked by
    /// `process::spawn`). The errno its parent sees, negated: `ENOMEM` or `EIO`.
    LoadFailed(i32),
}

impl Exit {
    /// The status its parent's `wait` sees.
    fn status(self) -> Status {
        match self {
            Exit::Code(code) => Status::Exited(code),
            Exit::Killed(vector) => Status::Killed(vector),
            Exit::LoadFailed(errno) => Status::Exited(-errno),
        }
    }
}

/// How the last few programs ended, by task id, for the tests (two may run at once; a program
/// started by `run` has no parent to keep its status).
const EXITS_KEPT: usize = 8;
#[cfg_attr(not(test), allow(dead_code))]
static EXITS: SpinLock<([Option<(u32, Exit)>; EXITS_KEPT], usize)> = SpinLock::new(([None; EXITS_KEPT], 0));

fn record_exit(id: u32, exit: Exit) {
    without_interrupts(|| {
        let mut exits = EXITS.lock();
        let (list, next) = &mut *exits;
        list[*next] = Some((id, exit));
        *next = (*next + 1) % EXITS_KEPT;
    })
}

/// How task `id`'s program ended, if it is among the last few.
#[cfg_attr(not(test), allow(dead_code))]
pub fn exit_of(id: u32) -> Option<Exit> {
    without_interrupts(|| EXITS.lock().0.iter().flatten().find(|(task, _)| *task == id).map(|(_, exit)| *exit))
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    NoPrograms,
    Spawn(SpawnError),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RunError::NoPrograms => f.write_str("no user programs (boot with run.py)"),
            RunError::Spawn(error) => write!(f, "{error}"),
        }
    }
}

/// Start the program named by the first word of `line` (the rest are its arguments) as a process
/// with no parent. Returns its pid.
pub fn run(line: &str) -> Result<u32, RunError> {
    if ext2::mounted().is_err() {
        return Err(RunError::NoPrograms);
    }
    process::spawn(line, None, user_entry).map_err(RunError::Spawn)
}

/// The `exec` syscall: `line`'s program as a child of the running process. Returns its pid.
pub fn exec(line: &str) -> Result<u32, SpawnError> {
    process::spawn(line, Some(tasks::current_id()), user_entry)
}

/// [`run`], and make the program the foreground one: it gets the keys until it ends (step 13).
/// Interrupts off throughout, so the program cannot end before it is the foreground one.
pub fn run_foreground(line: &str) -> Result<u32, RunError> {
    without_interrupts(|| {
        let id = run(line)?;
        crate::terminal::set_foreground(id);
        Ok(id)
    })
}

/// The `run` command without a name: the programs in `/bin` and their sizes.
pub fn list(out: &mut dyn Write) -> fmt::Result {
    let names = match ext2::lookup("/bin").and_then(|bin| ext2::list(&bin)) {
        Ok(names) => names,
        Err(FsError::NotMounted) => return writeln!(out, "run: {}", RunError::NoPrograms),
        Err(error) => return writeln!(out, "run: /bin: {error}"),
    };
    for (name, number) in names {
        match ext2::mounted().and_then(|fs| fs.read_inode(&mut crate::ata::read, number)) {
            Ok(inode) => writeln!(out, "{name:<12} {:>7} bytes", inode.size)?,
            Err(error) => writeln!(out, "{name:<12} {error}")?,
        }
    }
    Ok(())
}

fn name() -> tasks::Name {
    tasks::current_name()
}

/// The task's entry, in ring 0 on its own kernel stack and in its own PD: load the program, put
/// its command line on its stack, then enter it.
extern "C" fn user_entry(_: usize) {
    let mut line = [0u8; LINE_MAX];
    let Some((file, length)) = process::start_info(&mut line) else {
        crate::println!("{}: not a process", name());
        finish(Exit::LoadFailed(crate::syscall::ENOMEM));
    };
    match load(&file) {
        Ok(entry) => {
            let esp = push_line(&line[..length]);
            process::loaded();
            enter_user(entry, esp)
        }
        Err(error) => {
            crate::println!("run: {}: {error}", name());
            finish(Exit::LoadFailed(error.errno()));
        }
    }
}

/// Copy the command line to the top of the user stack (16-aligned) and below it `_start`'s cdecl
/// arguments: a return address of 0 (`_start` never returns), the line's address, its length.
/// Returns the ESP to start with: ESP + 4 is 16-aligned, as right after a `call`.
fn push_line(line: &[u8]) -> u32 {
    let at = (KERNEL_BASE - line.len() as u32) & !15;
    let esp = at - 16 - 4;
    // SAFETY: the stack page is mapped writable in the current PD (`load`); `at - 20` and the
    // line (at most 128 bytes) lie inside it.
    unsafe {
        core::ptr::copy_nonoverlapping(line.as_ptr(), at as usize as *mut u8, line.len());
        core::ptr::write(esp as usize as *mut [u32; 3], [0, at, line.len() as u32]);
    }
    esp
}

enum LoadError {
    Headers(SpawnError),
    OutOfMemory,
    Fs(FsError),
}

impl LoadError {
    /// The errno its parent sees (negated) in the exit status.
    fn errno(&self) -> i32 {
        match self {
            LoadError::Headers(SpawnError::Fs(_)) | LoadError::Fs(_) => crate::syscall::EIO,
            LoadError::Headers(SpawnError::NotElf(_)) => crate::syscall::ENOEXEC, // changed since `spawn`: not expected
            LoadError::Headers(_) | LoadError::OutOfMemory => crate::syscall::ENOMEM,
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            LoadError::Headers(error) => write!(f, "{error}"),
            LoadError::OutOfMemory => f.write_str("out of memory"),
            LoadError::Fs(error) => write!(f, "{error}"),
        }
    }
}

/// Map the program and its stack in the current PD: the headers again ([`process::headers`]),
/// then each segment's bytes from the disk straight into its frames. Returns the entry address.
/// On failure the caller's `finish` frees what was mapped.
fn load(file: &Inode) -> Result<u32, LoadError> {
    let image = process::headers(file).map_err(LoadError::Headers)?;
    map_segments(file, &image)?;
    let stack = frames::alloc().ok_or(LoadError::OutOfMemory)?;
    zero(stack);
    map_user(STACK_PAGE, stack, USER | WRITABLE)?;
    Ok(image.entry)
}

/// Each page the segments touch gets one fresh frame, U/S = 1, writable if any segment on it is
/// (two segments may share a page). The file bytes are read from the disk into the frame through
/// the direct map: the kernel cannot write to a read-only page itself (CR0.WP).
fn map_segments(file: &Inode, image: &Image) -> Result<(), LoadError> {
    let mut page = PROGRAM_START;
    while page < PROGRAM_END {
        let on_page = image.segments().iter().filter(|s| s.address < page + PAGE_SIZE && s.end() > page);
        let (mut touched, mut writable) = (false, false);
        for segment in on_page.clone() {
            touched = true;
            writable |= segment.writable;
        }
        if touched {
            let frame = frames::alloc().ok_or(LoadError::OutOfMemory)?;
            zero(frame);
            // SAFETY: a fresh frame, in the direct map, used by nothing else until it is mapped.
            let target = unsafe {
                core::slice::from_raw_parts_mut(paging::phys_to_virt(frame.address()) as usize as *mut u8, FRAME_SIZE)
            };
            for segment in on_page {
                // The part of the segment's file bytes on this page.
                let from = segment.address.max(page);
                let to = (segment.address + segment.file_size).min(page + PAGE_SIZE);
                if from < to {
                    let part = &mut target[(from - page) as usize..(to - page) as usize];
                    let offset = (segment.offset + from - segment.address) as usize;
                    // `parse_headers` checked the segment lies inside the file, so the read is whole.
                    match file.read_at(offset, part) {
                        Ok(count) if count == part.len() => {}
                        Ok(_) => unreachable!("user: a segment past the file's end"),
                        Err(error) => {
                            frames::free(frame);
                            return Err(LoadError::Fs(error));
                        }
                    }
                }
            }
            let flags = USER | if writable { WRITABLE } else { 0 };
            map_user(page, frame, flags)?;
        }
        page += PAGE_SIZE;
    }
    Ok(())
}

/// Map a fresh frame at a user page. Out of frames for its page table: the frame is freed and the
/// load fails (the caller's `finish` frees the rest).
fn map_user(page: u32, frame: Frame, flags: u32) -> Result<(), LoadError> {
    match paging::map(page, frame, flags) {
        Ok(()) => Ok(()),
        Err(paging::MapError::OutOfMemory) => {
            frames::free(frame);
            Err(LoadError::OutOfMemory)
        }
        Err(error) => panic!("user: mapping {page:#x}: {error:?}"),
    }
}

fn zero(frame: Frame) {
    // SAFETY: a fresh frame, in the direct map, used by nothing else.
    unsafe { core::ptr::write_bytes(paging::phys_to_virt(frame.address()) as usize as *mut u8, 0, FRAME_SIZE) };
}

/// Unmap and free every page in the two user ranges, then the user page tables.
fn free_pages() {
    for (start, end) in [(PROGRAM_START, PROGRAM_END), (STACK_TABLE, KERNEL_BASE)] {
        let mut page = start;
        while page < end {
            if let Ok(frame) = paging::unmap(page) {
                frames::free(frame);
            }
            page += PAGE_SIZE;
        }
    }
    paging::free_user_tables();
}

/// Drop to ring 3 at `eip` with the stack at `esp`. Never returns: an interrupt from ring 3
/// starts at `esp0`, the top of this kernel stack, and overwrites what `user_entry` left there.
fn enter_user(eip: u32, esp: u32) -> ! {
    debug_assert_eq!(crate::tss::esp0(), tasks::current_stack_top(), "user: esp0 is not this task's stack top");
    // SAFETY: the program and its stack are mapped with U/S = 1. `iret` pops EIP, CS, EFLAGS and,
    // because the new CS has RPL 3, ESP and SS: the CPU is in ring 3 after it. DS, ES, FS, GS are
    // loaded first; an interrupt in between saves and restores them. The general registers are
    // zeroed last; with `noreturn` nothing needs them.
    unsafe {
        asm!(
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov fs, {data:x}",
            "mov gs, {data:x}",
            "push {data}",
            "push {esp}",
            "push {flags}",
            "push {code}",
            "push {eip}",
            // No kernel values for the program to see (addresses would say where the kernel is).
            "xor eax, eax",
            "xor ebx, ebx",
            "xor ecx, ecx",
            "xor edx, edx",
            "xor esi, esi",
            "xor edi, edi",
            "xor ebp, ebp",
            "iretd",
            data = in(reg) gdt::USER_DATA as u32,
            esp = in(reg) esp,
            eip = in(reg) eip,
            flags = const USER_FLAGS,
            code = const gdt::USER_CODE as u32,
            options(noreturn),
        )
    }
}

/// The `exit` syscall: the program is done. Printed only for a program without a parent; a parent
/// learns it from `wait`.
pub fn exit(code: i32) -> ! {
    if !process::has_parent() {
        crate::println!("{} exited ({code})", name());
    }
    finish(Exit::Code(code))
}

/// An exception from ring 3 (not NMI): end the program, not the kernel. Called by
/// `interrupt_handler` on this task's kernel stack; never returns.
pub fn kill(frame: &InterruptFrame) -> ! {
    // CR2 first: another page fault (none expected) would overwrite it.
    let cr2 = (frame.vector == PAGE_FAULT as u32).then(|| {
        let address: u32;
        // SAFETY: reading CR2, the address the page fault was about.
        unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
        address
    });
    // Interrupts on before printing: a task preempted while it held the console lock must get to
    // finish. The frame is from ring 3, so no IRQ is in service and nothing else is nested here.
    // SAFETY: we are in a task's own context, as in a syscall.
    unsafe { asm!("sti", options(nomem, nostack)) };
    crate::println!("{} killed: {}", name(), Report { frame, cr2 });
    finish(Exit::Killed(frame.vector))
}

/// Ctrl+C asked for this program's end; called by `interrupt_handler` on the way back to ring 3,
/// on this task's kernel stack. Never returns.
pub fn kill_by_request() -> ! {
    // As in `kill`: interrupts on before printing (after an IRQ they are off). No IRQ is in
    // service: the EOI was sent before the handler.
    // SAFETY: we are in a task's own context, as in a syscall.
    unsafe { asm!("sti", options(nomem, nostack)) };
    crate::println!("{} killed: Ctrl+C", name());
    finish(Exit::Killed(0))
}

/// Free the program's pages, record how it ended, and end the task. The PD goes at the reap,
/// once CR3 no longer points to it.
fn finish(exit: Exit) -> ! {
    process::close_files(); // the last close of an unlinked file frees it (step 17): disk work, interrupts on
    free_pages();
    // Interrupts off from the record to the switch away, so nobody sees the exit while the task is
    // still Ready. The next task restores its own IF.
    // SAFETY: we are about to leave this task for good.
    unsafe { asm!("cli", options(nostack)) };
    let id = tasks::current_id();
    record_exit(id, exit);
    process::exited(exit.status()); // a zombie for its parent, or gone; wakes the waiters
    crate::terminal::ended(id); // the command line gets the keys back
    tasks::exit()
}

/// Whether ring 3 may read (or, if `writable`, write) `start..start + length`: it does not wrap,
/// ends at or below the kernel half, and every page is present with U/S = 1 in its PDE and PTE.
pub fn check_range(start: u32, length: u32, writable: bool) -> bool {
    if length == 0 {
        return true;
    }
    let Some(end) = start.checked_add(length) else { return false };
    if end > KERNEL_BASE {
        return false;
    }
    let mut page = start & !(PAGE_SIZE - 1);
    while page < end {
        if !paging::user_page(page, writable) {
            return false;
        }
        page += PAGE_SIZE;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interrupts;

    /// Wait with interrupts on until task `id` is reaped (its stack and PD freed). Prints nothing
    /// meanwhile; task 0 runs the tests with IF = 0.
    fn wait(id: u32) {
        while tasks::alive(id) {
            // SAFETY: as in the preemption test: sleep until the timer switches tasks.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
    }

    fn run_to_end(name: &str) -> Exit {
        let id = run(name).unwrap();
        wait(id);
        exit_of(id).expect("the program left no exit")
    }

    fn fs_gs() -> (u16, u16) {
        let (fs, gs): (u16, u16);
        // SAFETY: reading two segment registers.
        unsafe { asm!("mov {0:x}, fs", "mov {1:x}, gs", out(reg) fs, out(reg) gs, options(nomem, nostack, preserves_flags)) };
        (fs, gs)
    }

    #[test_case]
    fn check_range_accepts_only_mapped_user_pages() {
        let frame = frames::alloc().unwrap();
        paging::map(PROGRAM_START, frame, USER).unwrap();
        assert!(check_range(PROGRAM_START, 16, false));
        assert!(check_range(PROGRAM_START + 4000, 96, false), "the whole page");
        assert!(!check_range(PROGRAM_START, 16, true), "read-only");
        assert!(!check_range(PROGRAM_START + 4000, 97, false), "into the unmapped next page");
        assert!(!check_range(KERNEL_BASE + 0x10_0000, 16, false), "kernel memory");
        assert!(!check_range(KERNEL_BASE - 8, 16, false), "across 0xC0000000");
        assert!(!check_range(0xFFFF_FFF0, 0x20, false), "wraps around");
        assert!(check_range(0x1234, 0, false), "nothing to check");
        frames::free(paging::unmap(PROGRAM_START).unwrap());
        // The user PT this added to the kernel PD (task 0) goes too: the frame count stays.
        paging::free_user_tables();
        // Mapped, but without U/S: a page in a kernel page table.
        assert!(!check_range(crate::heap::START as u32, 16, false));
    }

    #[test_case]
    fn hello_writes_and_exits_with_the_count() {
        let before = frames::counts().0;
        let kernel_tables = without_interrupts(|| paging::cr3());
        assert_eq!(run_to_end("hello"), Exit::Code(18));
        assert_eq!(paging::translate(PROGRAM_START), None, "program unmapped");
        assert_eq!(paging::translate(STACK_PAGE), None, "stack unmapped");
        assert_eq!(frames::counts().0, before, "every frame back: pages, PTs, PD, stack");
        assert_eq!(kernel_tables, paging::kernel_directory(), "task 0 stays on the kernel PD");
    }

    #[test_case]
    fn two_programs_run_at_once() {
        // Each counts its starts in a static, spins past several time slices, and exits with the
        // count: 1 in its own PD, 2 if they shared memory.
        let first = run("ownmem").unwrap();
        let second = run("ownmem").unwrap();
        wait(first);
        wait(second);
        assert_eq!((exit_of(first), exit_of(second)), (Some(Exit::Code(1)), Some(Exit::Code(1))));
    }

    #[test_case]
    fn fs_and_gs_are_the_kernels_after_a_program() {
        run_to_end("hello");
        assert_eq!(fs_gs(), (gdt::KERNEL_DATA, gdt::KERNEL_DATA));
    }

    #[test_case]
    fn a_bad_pointer_returns_efault() {
        assert_eq!(run_to_end("badptr"), Exit::Code(-14));
    }

    #[test_case]
    fn a_privileged_instruction_kills_only_the_program() {
        assert_eq!(run_to_end("cli"), Exit::Killed(13));
        assert_eq!(run_to_end("port"), Exit::Killed(13));
        assert_eq!(run_to_end("kmem"), Exit::Killed(interrupts::PAGE_FAULT as u32));
    }

    #[test_case]
    fn a_blocked_reader_uses_no_cpu() {
        crate::terminal::clear();
        let id = run("readkey").unwrap();
        // Until it has run into `read` and blocked.
        while tasks::state_of(id).map(|(state, _)| state) != Some(tasks::State::Blocked) {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
        let (_, ticks) = tasks::state_of(id).unwrap();
        let start = crate::pit::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        while crate::pit::TICKS.load(core::sync::atomic::Ordering::Relaxed) < start + 20 {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
        assert_eq!(tasks::state_of(id), Some((tasks::State::Blocked, ticks)), "no tick in 20 while blocked");
        crate::terminal::push(crate::input::Key::Char(b'x'));
        wait(id);
        assert_eq!(exit_of(id), Some(Exit::Code(b'x' as i32)));
    }

    /// Wait with interrupts on until the process table is empty (children of a finished parent).
    fn wait_for_no_processes() {
        while process::count() > 0 {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
    }

    #[test_case]
    fn files_open_read_close() {
        assert_eq!(run_to_end("cat hello.txt"), Exit::Code(0), "the argument names the file");
        assert_eq!(run_to_end("cat nosuch"), Exit::Code(1));
    }

    #[test_case]
    fn ls_lists_the_disk_with_getdents() {
        let root = ext2::list(&ext2::lookup("/").unwrap()).unwrap().len() as i32;
        assert_eq!(run_to_end("ls"), Exit::Code(root), "ls lists the cwd: / for a program run starts");
        let bin = ext2::list(&ext2::lookup("/bin").unwrap()).unwrap().len() as i32;
        assert_eq!(run_to_end("ls /bin"), Exit::Code(bin));
        assert_eq!(run_to_end("ls bin"), Exit::Code(bin), "relative: from /");
        assert_eq!(run_to_end("ls /hello.txt"), Exit::Code(-crate::syscall::ENOTDIR));
        assert_eq!(run_to_end("ls /nosuch"), Exit::Code(-crate::syscall::ENOENT));
    }

    #[test_case]
    fn stat_and_fstest_check_the_step_16_syscalls() {
        assert_eq!(run_to_end("fstest"), Exit::Code(0), "every check passed (the failed ones are bits)");
        assert_eq!(run_to_end("stat /hello.txt /bin"), Exit::Code(0));
        assert_eq!(run_to_end("stat /nosuch"), Exit::Code(-crate::syscall::ENOENT));
        assert_eq!(run_to_end("stat /hello.txt/x"), Exit::Code(-crate::syscall::ENOTDIR));
    }

    #[test_case]
    fn wtest_checks_the_step_17_syscalls_and_gives_the_space_back() {
        let before = ext2::free_counts().unwrap();
        assert_eq!(run_to_end("wtest"), Exit::Code(0), "every check passed (the failed ones are bits)");
        assert_eq!(ext2::free_counts(), Ok(before), "every block and inode given back");
    }

    #[test_case]
    fn the_file_programs_make_copy_and_remove() {
        let before = ext2::free_counts().unwrap();
        assert_eq!(run_to_end("mkdir /u"), Exit::Code(0));
        assert_eq!(run_to_end("mkdir /u"), Exit::Code(-crate::syscall::EEXIST));
        assert_eq!(run_to_end("put /u/a some words"), Exit::Code(0));
        assert_eq!(ext2::lookup("/u/a").map(|file| file.size()), Ok(11), "\"some words\\n\"");
        assert_eq!(run_to_end("cp /u/a /u/b"), Exit::Code(0));
        let mut bytes = [0u8; 11];
        assert_eq!(ext2::lookup("/u/b").unwrap().read_at(0, &mut bytes), Ok(11));
        assert_eq!(&bytes, b"some words\n");
        assert_eq!(run_to_end("touch /u/c /u/a"), Exit::Code(0));
        assert_eq!(ext2::lookup("/u/a").map(|file| file.size()), Ok(11), "touch leaves a file as it is");
        assert_eq!(run_to_end("cat /u/a"), Exit::Code(0));
        assert_eq!(run_to_end("rmdir /u"), Exit::Code(-crate::syscall::ENOTEMPTY));
        assert_eq!(run_to_end("rm /u/a /u/b /u/c"), Exit::Code(0));
        assert_eq!(run_to_end("rm /u/a"), Exit::Code(-crate::syscall::ENOENT));
        assert_eq!(run_to_end("rmdir /u"), Exit::Code(0));
        assert_eq!(ext2::free_counts(), Ok(before));
    }

    #[test_case]
    fn exec_and_wait() {
        let before = frames::counts().0;
        assert_eq!(run_to_end("parent"), Exit::Code(118), "hello's 18, collected by wait");
        assert_eq!(run_to_end("parent kmem"), Exit::Code(200 + interrupts::PAGE_FAULT as i32), "killed child");
        assert_eq!(run_to_end("parent nosuch"), Exit::Code(-crate::syscall::ENOENT));
        assert_eq!(process::count(), 0, "the zombies were collected");
        assert_eq!(frames::counts().0, before, "every frame back");
    }

    #[test_case]
    fn a_parent_exit_frees_its_zombies() {
        let before = frames::counts().0;
        // The parent exits at once; hello becomes an orphan (or a zombie that its parent's end frees).
        assert_eq!(run_to_end("parent nowait hello"), Exit::Code(0));
        wait_for_no_processes();
        while tasks::others_ready() || frames::counts().0 != before {
            // SAFETY: as in `wait`: until the orphan's task is reaped too.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
        assert_eq!(process::count(), 0);
    }

    /// Wait with interrupts on until task `id` is in `state`.
    fn wait_for_state(id: u32, state: tasks::State) {
        while tasks::state_of(id).map(|(now, _)| now) != Some(state) {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
    }

    #[test_case]
    fn ctrl_c_kills_a_spinning_or_blocked_program() {
        let spin = run("spin").unwrap();
        // Until it is in ring 3: during the load from the disk (ring 0) a kill waits.
        while !process::in_user(spin) {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
        assert_eq!(process::interrupt(spin), spin, "no wait chain: itself");
        let asked = crate::pit::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        wait(spin);
        assert_eq!(exit_of(spin), Some(Exit::Killed(0)));
        assert!(crate::pit::TICKS.load(core::sync::atomic::Ordering::Relaxed) - asked <= 3, "within a few ticks");

        crate::terminal::clear();
        let reader = run("readkey").unwrap();
        wait_for_state(reader, tasks::State::Blocked);
        process::interrupt(reader);
        wait(reader);
        assert_eq!(exit_of(reader), Some(Exit::Killed(0)), "woken with -EINTR, then killed");
    }

    #[test_case]
    fn ctrl_c_follows_wait() {
        let parent = run("parent spin").unwrap();
        wait_for_state(parent, tasks::State::Blocked); // in `wait` for spin
        let target = process::interrupt(parent);
        assert_ne!(target, parent, "the child it waits for");
        // The process view (Ctrl+T) shows both, the parent waiting for spin.
        use alloc::string::ToString;
        let mut view = alloc::string::String::new();
        crate::view::report(&mut view).unwrap();
        let row = |pid: u32| view.lines().find(|line| line.split_whitespace().next() == Some(pid.to_string().as_str()));
        let parent_row: alloc::vec::Vec<&str> = row(parent).expect("parent listed").split_whitespace().collect();
        assert_eq!((parent_row[1], parent_row[2], parent_row[4], parent_row[5]), ("-", "blocked", "parent", "/"), "{view}");
        assert_eq!(parent_row[7], target.to_string(), "waits for spin: {view}");
        let spin_row: alloc::vec::Vec<&str> = row(target).expect("spin listed").split_whitespace().collect();
        assert_eq!((spin_row[1], spin_row[4], spin_row[7]), (parent.to_string().as_str(), "spin", "-"), "{view}");
        wait(parent);
        assert_eq!(exit_of(parent), Some(Exit::Code(200)), "wait gave killed, Ctrl+C (0)");
        assert_eq!(exit_of(target), Some(Exit::Killed(0)));
        wait_for_no_processes();
    }

    #[test_case]
    fn ctrl_c_ends_what_the_program_started() {
        // A parent that does not wait, with a child and a grandchild: all three end.
        let parent = run("spin").unwrap();
        let child = process::spawn("spin", Some(parent), user_entry).unwrap();
        let grandchild = process::spawn("spin", Some(child), user_entry).unwrap();
        assert_eq!(process::interrupt(parent), parent, "not in wait: itself");
        for id in [parent, child, grandchild] {
            wait(id);
            assert_eq!(exit_of(id), Some(Exit::Killed(0)), "task {id}");
        }
        wait_for_no_processes();
    }

    /// Type `text` for the programs, as keys would.
    fn type_text(text: &[u8]) {
        for &byte in text {
            crate::terminal::push_byte(byte);
        }
    }

    /// Wait with interrupts on until `sh` has read every typed byte and blocks in `read` again.
    fn wait_for_prompt(sh: u32) {
        while crate::terminal::pending() > 0 || tasks::state_of(sh).map(|(state, _)| state) != Some(tasks::State::Blocked) {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
    }

    #[test_case]
    fn interrupt_mode_byte_delivers_ctrl_c() {
        crate::terminal::clear();
        let sh = run("sh").unwrap();
        wait_for_state(sh, tasks::State::Blocked); // at its prompt, in mode Byte
        assert_eq!(process::interrupt(sh), sh, "no wait chain: itself");
        wait_for_prompt(sh); // read the 0x03, printed ^C and a new prompt
        assert!(tasks::alive(sh), "not killed");

        type_text(b"spin\n");
        let spin = loop {
            if let Some(child) = process::waits_for(sh) {
                break child;
            }
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        };
        while !process::in_user(spin) {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
        assert_eq!(process::interrupt(sh), spin, "the program the shell waits for");
        wait(spin);
        assert_eq!(exit_of(spin), Some(Exit::Killed(0)));

        wait_for_prompt(sh);
        type_text(b"exit 5\n");
        wait(sh);
        assert_eq!(exit_of(sh), Some(Exit::Code(5)));
        wait_for_no_processes();
    }

    #[test_case]
    fn interrupt_mode_byte_with_a_child_ends_the_child() {
        // The shell between `exec` and `wait`: Ctrl+C is for the child, and no byte is left.
        crate::terminal::clear();
        let sh = run("sh").unwrap();
        wait_for_state(sh, tasks::State::Blocked);
        let child = process::spawn("spin", Some(sh), user_entry).unwrap();
        while !process::in_user(child) {
            // SAFETY: as in `wait`.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
        assert_eq!(process::interrupt(sh), sh, "not in wait: itself");
        wait(child);
        assert_eq!(exit_of(child), Some(Exit::Killed(0)));
        assert_eq!(crate::terminal::pending(), 0, "no 0x03 for the shell");
        assert!(tasks::alive(sh), "the shell goes on");
        type_text(b"exit\n");
        wait(sh);
        assert_eq!(exit_of(sh), Some(Exit::Code(0)));
        wait_for_no_processes();
    }

    #[test_case]
    fn run_refuses_unknown_names_and_files_that_are_not_elf() {
        assert_eq!(run("nosuch"), Err(RunError::Spawn(SpawnError::NotFound)));
        assert!(matches!(run("/hello.txt"), Err(RunError::Spawn(SpawnError::NotElf(_)))), "not an ELF");
        assert_eq!(run("hello.txt"), Err(RunError::Spawn(SpawnError::NotFound)), "not in /bin");
        assert_eq!(process::count(), 0);
    }
}
