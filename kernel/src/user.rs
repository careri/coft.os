//! User programs in ring 3 (step 12): load one from the ramdisk (step 13), enter it, end it.
//!
//! A program runs in an ordinary kernel task (`tasks::spawn`) whose entry, [`user_entry`], maps
//! the program's ELF segments from 0x00400000 and a stack page below 0xC0000000, all with U/S = 1,
//! then drops to ring 3 with `iret` ([`enter_user`]). From there the task enters the kernel only
//! through an interrupt: a syscall (`syscall`), an IRQ, or an exception, which [`kill`]s it.
//!
//! One page directory (the kernel's) and one program at a time: every program uses the same
//! addresses. [`run`] refuses a second one while [`BUSY`] is set. Step 13 lifts both limits.
//! See `docs/kernel/user-mode.md`.

use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::elf::{self, Image, PROGRAM_END, PROGRAM_START};
use crate::frames::{self, Frame, FRAME_SIZE};
use crate::interrupts::{Frame as InterruptFrame, Report, PAGE_FAULT};
use crate::ramdisk::{self, File};
use crate::paging::{self, KERNEL_BASE, PAGE_SIZE, USER, WRITABLE};
use crate::sync::{without_interrupts, SpinLock};
use crate::{gdt, tasks};

/// The user stack: one page right below the kernel half. ESP starts 4 bytes below its top, so at
/// `_start` ESP + 4 is 16-aligned, as after a `call` (what the Rust code there expects).
pub const STACK_PAGE: u32 = KERNEL_BASE - PAGE_SIZE;
pub const STACK_START: u32 = KERNEL_BASE - 4;
/// The stack's page table: the last 4 MiB below the kernel half.
const STACK_TABLE: u32 = KERNEL_BASE - (4 << 20);
/// EFLAGS in ring 3: IF and the always-one bit; IOPL 0, so `in`, `out`, `cli` are a #GP.
const USER_FLAGS: u32 = 0x202;

/// A program is running (or being loaded or freed): set by [`run`], cleared once its pages are
/// freed.
pub static BUSY: AtomicBool = AtomicBool::new(false);
/// The index of the running program in `ramdisk::files()`.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How the last program ended, for the tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// It called `exit` with this status (or returned it from `main`).
    Code(i32),
    /// It was killed by this CPU exception.
    Killed(u32),
    /// It could not be loaded.
    LoadFailed,
}

#[cfg_attr(not(test), allow(dead_code))]
pub static LAST_EXIT: SpinLock<Option<Exit>> = SpinLock::new(None);

/// Reserve the two user page tables (with U/S in their PDEs, so the frame count never moves when
/// a program comes and goes). Once, after `tasks::init`.
pub fn init() {
    paging::reserve_tables(PROGRAM_START, PROGRAM_END, USER);
    paging::reserve_tables(STACK_TABLE, KERNEL_BASE, USER);
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    NoPrograms,
    NotFound,
    Busy,
    Spawn(tasks::SpawnError),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RunError::NoPrograms => f.write_str("no user programs (boot with run.py)"),
            RunError::NotFound => f.write_str("no such program (run lists them)"),
            RunError::Busy => f.write_str("a user program is running"),
            RunError::Spawn(error) => write!(f, "{error}"),
        }
    }
}

/// Start the program `name` from the ramdisk in a new task. Returns the task id.
pub fn run(name: &str) -> Result<u32, RunError> {
    let files = ramdisk::files();
    if files.is_empty() {
        return Err(RunError::NoPrograms);
    }
    let index = files.iter().position(|file| file.name() == name).ok_or(RunError::NotFound)?;
    if BUSY.swap(true, Ordering::Acquire) {
        return Err(RunError::Busy);
    }
    RUNNING.store(index, Ordering::Relaxed);
    tasks::spawn(files[index].name(), user_entry, index).map_err(|error| {
        BUSY.store(false, Ordering::Release);
        RunError::Spawn(error)
    })
}

/// The `run` command without a name: the ramdisk's files and their sizes.
pub fn list(out: &mut dyn Write) -> fmt::Result {
    let files = ramdisk::files();
    if files.is_empty() {
        return writeln!(out, "run: {}", RunError::NoPrograms);
    }
    for file in files {
        writeln!(out, "{:<12} {:>7} bytes", file.name(), file.bytes().len())?;
    }
    Ok(())
}

fn name() -> &'static str {
    ramdisk::files()[RUNNING.load(Ordering::Relaxed)].name()
}

/// The task's entry, in ring 0 on its own kernel stack: load the program, then enter it.
extern "C" fn user_entry(index: usize) {
    let file = &ramdisk::files()[index];
    match load(file) {
        Ok(entry) => enter_user(entry, STACK_START),
        Err(error) => {
            crate::println!("run: {}: {error}", file.name());
            finish(Exit::LoadFailed);
        }
    }
}

enum LoadError {
    Elf(elf::ElfError),
    OutOfMemory,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            LoadError::Elf(error) => write!(f, "bad ELF: {error}"),
            LoadError::OutOfMemory => f.write_str("out of memory"),
        }
    }
}

/// Map the program and its stack. Returns the entry address. On failure nothing stays mapped
/// (the caller's `finish` frees what was).
fn load(file: &File) -> Result<u32, LoadError> {
    let file = file.bytes();
    let image = elf::parse(file).map_err(LoadError::Elf)?;
    map_segments(file, &image)?;
    let stack = frames::alloc().ok_or(LoadError::OutOfMemory)?;
    zero(stack);
    paging::map(STACK_PAGE, stack, USER | WRITABLE).expect("user: the stack page is already mapped");
    Ok(image.entry)
}

/// Each page the segments touch gets one fresh frame, U/S = 1, writable if any segment on it is
/// (two segments may share a page). The file bytes are copied through the direct map: the kernel
/// cannot write to a read-only page itself (CR0.WP).
fn map_segments(file: &[u8], image: &Image) -> Result<(), LoadError> {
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
            let target = paging::phys_to_virt(frame.address());
            for segment in on_page {
                // The part of the segment's file bytes on this page.
                let from = segment.address.max(page);
                let to = (segment.address + segment.file_size).min(page + PAGE_SIZE);
                if from < to {
                    let source = &file[(segment.offset + from - segment.address) as usize..][..(to - from) as usize];
                    // SAFETY: the frame is fresh and in the direct map; the range is inside it.
                    unsafe {
                        core::ptr::copy_nonoverlapping(source.as_ptr(), (target + from - page) as usize as *mut u8, source.len());
                    }
                }
            }
            let flags = USER | if writable { WRITABLE } else { 0 };
            paging::map(page, frame, flags).expect("user: a program page is already mapped");
        }
        page += PAGE_SIZE;
    }
    Ok(())
}

fn zero(frame: Frame) {
    // SAFETY: a fresh frame, in the direct map, used by nothing else.
    unsafe { core::ptr::write_bytes(paging::phys_to_virt(frame.address()) as usize as *mut u8, 0, FRAME_SIZE) };
}

/// Unmap and free every page in the two user page tables.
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

/// The `exit` syscall: the program is done.
pub fn exit(code: i32) -> ! {
    crate::println!("{} exited ({code})", name());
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

/// Free the program's pages, record how it ended, let the next one run, and end the task.
fn finish(exit: Exit) -> ! {
    free_pages();
    without_interrupts(|| *LAST_EXIT.lock() = Some(exit));
    // Interrupts off until the switch away: a tick between clearing BUSY and `tasks::exit` would let
    // a waiter see the program done while its task is still Ready, so its stack is not reaped yet.
    // The next task restores its own IF.
    unsafe { asm!("cli", options(nostack)) };
    BUSY.store(false, Ordering::Release);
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

    /// Wait with interrupts on until the program has ended and its task is reaped. Prints nothing
    /// meanwhile; task 0 runs the tests with IF = 0.
    fn wait() {
        while BUSY.load(Ordering::Acquire) {
            // SAFETY: as in the preemption test: sleep until the timer switches tasks.
            unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
        }
        tasks::yield_now(); // reaps the program's task
    }

    fn run_to_end(name: &str) -> Exit {
        *LAST_EXIT.lock() = None;
        run(name).unwrap();
        wait();
        LAST_EXIT.lock().take().expect("the program left no exit")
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
        // Mapped, but without U/S: a page in a kernel page table.
        assert!(!check_range(crate::heap::START as u32, 16, false));
    }

    #[test_case]
    fn hello_writes_and_exits_with_the_count() {
        let before = frames::counts().0;
        assert_eq!(run_to_end("hello"), Exit::Code(18));
        assert_eq!(paging::translate(PROGRAM_START), None, "program unmapped");
        assert_eq!(paging::translate(STACK_PAGE), None, "stack unmapped");
        assert_eq!(frames::counts().0, before, "every frame back");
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
    fn run_refuses_a_second_program_and_unknown_names() {
        assert_eq!(run("nosuch"), Err(RunError::NotFound));
        assert_eq!(run_to_end("hello.txt"), Exit::LoadFailed, "not an ELF");
        run("hello").unwrap();
        assert_eq!(run("hello"), Err(RunError::Busy));
        wait();
    }
}
