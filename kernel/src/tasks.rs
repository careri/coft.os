//! Kernel tasks (step 11): several stacks, a context switch, and a round-robin scheduler that the
//! timer drives.
//!
//! A task is kernel code with its own stack; all tasks share the kernel's memory. Task 0 is `kmain`
//! on the boot stack ([`init`] makes it the running task). [`spawn`] starts another one with a
//! stack of its own in the stack window above the heap.
//!
//! **The switch.** [`schedule`] picks the next Ready task and calls `switch_stacks`, which pushes
//! the callee-saved registers (EBP, EBX, ESI, EDI), stores ESP in the old task, loads the new
//! task's ESP, pops the same four and returns: on the other task's stack, so into the other task.
//! Every task that is not running is stopped inside `switch_stacks`. If the timer switched it out,
//! its interrupt frame sits further up its stack, and `iret` runs when it is switched back in.
//!
//! **A new task** has a stack built by hand to look like that: four registers (EBX = the entry
//! function), a return address of `task_entry`, then an EFLAGS value. `task_entry` loads EFLAGS
//! (`popfd`: IF = 1 normally), calls the entry function, then [`exit`].
//!
//! **The rules.**
//! - `schedule` runs with interrupts off. Everything it changes (states, the current task, the
//!   slice) is changed before `switch_stacks`, never after: a task running for the first time
//!   returns into `task_entry`, not into `schedule`.
//! - Exited tasks are reaped at the start of `schedule`; the running task's stack is never freed.
//! - `yield_now` is never called with a lock held (a `debug_assert` checks the heap, frames and
//!   paging locks).
//! - The timer handler takes the scheduler lock. That is allowed because every other holder has
//!   interrupts off, so the handler can never find it taken.
//! - RTC and PIT reads (`time`, index/data port pairs) are unlocked: safe while only task 0 uses
//!   them (still true in step 13: no syscall reads them); lock them if other tasks ever do.
//!
//! **Blocking** (step 13). A task waits in a [`WaitQueue`] with [`wait_until`]: Blocked, it is
//! never chosen until [`wake_all`] makes it Ready. Task 0 never blocks, so there is always a task
//! to run.

use core::arch::global_asm;
use core::fmt::{self, Write};

use crate::frames::{self, Frame};
use crate::paging::{self, PAGE_SIZE, WRITABLE};
use crate::sync::{without_interrupts, SpinLock};

/// Most tasks at once, task 0 included.
pub const MAX_TASKS: usize = 64;
/// Stack window: slot `i` is `STACK_WINDOW + i * SLOT`; its lower half is a guard (never mapped),
/// its upper half the stack. Slot 0 is task 0's, which keeps the boot stack.
pub const STACK_WINDOW: u32 = 0xF100_0000;
pub const SLOT: u32 = 32 * 1024;
pub const STACK_SIZE: u32 = 16 * 1024;
/// Ticks a task runs before the timer switches it out: 10 ms.
pub const SLICE: u32 = 1;
/// EFLAGS of a new task: IF (bit 9) and the always-one bit 1.
pub const FLAGS_IF: u32 = 0x202;
#[cfg(test)]
pub const FLAGS_NO_IF: u32 = 0x002;

const _: () = assert!(STACK_WINDOW as usize >= crate::heap::START + crate::heap::LIMIT);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Running,
    /// Waiting in a [`WaitQueue`] (step 13).
    Blocked,
    Exited,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Ready => "ready",
            State::Running => "running",
            State::Blocked => "blocked",
            State::Exited => "exited",
        }
    }
}

/// Longest task name kept, in bytes.
pub const NAME_LENGTH: usize = 16;

/// A task's name, copied in (step 15: a program's name comes from a path, not from a table that
/// lives for ever). A longer name is cut at a character boundary.
#[derive(Clone, Copy)]
pub struct Name {
    bytes: [u8; NAME_LENGTH],
    length: u8,
}

impl Name {
    const EMPTY: Name = Name { bytes: [0; NAME_LENGTH], length: 0 };

    pub fn new(text: &str) -> Name {
        let mut length = text.len().min(NAME_LENGTH);
        while !text.is_char_boundary(length) {
            length -= 1;
        }
        let mut bytes = [0; NAME_LENGTH];
        bytes[..length].copy_from_slice(&text.as_bytes()[..length]);
        Name { bytes, length: length as u8 }
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: copied from a `str`, cut at a character boundary.
        unsafe { core::str::from_utf8_unchecked(&self.bytes[..self.length as usize]) }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(self.as_str())
    }
}

struct Task {
    id: u32,
    name: Name,
    state: State,
    /// Saved ESP while not running.
    esp: u32,
    /// Ticks this task was running when the timer came.
    ticks: u32,
    /// Top of its kernel stack: the TSS's `esp0` while it runs (step 12).
    stack_top: u32,
    /// Its page directory (physical): the kernel PD, or its process's own (step 13), freed at
    /// the reap.
    directory: u32,
    /// Ctrl+C asked for its end (step 13): acted on in its own task, on the way back to ring 3.
    kill_requested: bool,
}

struct Scheduler {
    /// Slots never move: an index stays right after a reap, and `&task.esp` stays valid.
    tasks: [Option<Task>; MAX_TASKS],
    current: usize,
    next_id: u32,
    slice: u32,
}

static SCHEDULER: SpinLock<Option<Scheduler>> = SpinLock::new(None);

#[derive(Debug, PartialEq, Eq)]
pub enum SpawnError {
    TooManyTasks,
    OutOfMemory,
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            SpawnError::TooManyTasks => "too many tasks",
            SpawnError::OutOfMemory => "out of memory for a stack",
        })
    }
}

unsafe extern "C" {
    fn switch_stacks(old_esp: *mut u32, new_esp: u32);
    fn task_entry();
}

// cdecl: arguments at [esp+4] and [esp+8]; EAX, ECX, EDX are the caller's to save.
global_asm!(
    ".section .text.switch_stacks, \"ax\"",
    ".global switch_stacks",
    ".type switch_stacks, @function",
    "switch_stacks:",
    "    mov eax, [esp + 4]",    // old_esp: where to save this task's ESP
    "    mov edx, [esp + 8]",    // new_esp
    "    push ebp",
    "    push ebx",
    "    push esi",
    "    push edi",
    "    mov [eax], esp",
    "    mov esp, edx",           // from here on: the other task's stack
    "    pop edi",
    "    pop esi",
    "    pop ebx",
    "    pop ebp",
    "    ret",
    ".size switch_stacks, . - switch_stacks",
    "",
    ".section .text.task_entry, \"ax\"",
    ".global task_entry",
    ".type task_entry, @function",
    "task_entry:",
    "    popfd",                  // the task's first EFLAGS (IF = 1 from `spawn`)
    "    sub esp, 12",            // so ESP + 4 is 16-aligned at the entry function, as cdecl wants
    "    push esi",               // its argument, from the first frame
    "    call ebx",               // the entry function, from the first frame
    "    add esp, 16",
    "    call {exit}",
    "    ud2",
    ".size task_entry, . - task_entry",
    exit = sym exit_from_entry,
);

/// Make `kmain` task 0 and reserve the stack window's page table. Once, after `heap::init`.
pub fn init() {
    paging::reserve_tables(STACK_WINDOW, STACK_WINDOW + MAX_TASKS as u32 * SLOT, 0);
    let mut tasks = [const { None }; MAX_TASKS];
    tasks[0] = Some(Task { id: 0, name: Name::new("kmain"), state: State::Running, esp: 0, ticks: 0,
                           stack_top: crate::boot::stack_top(), directory: paging::kernel_directory(),
                           kill_requested: false });
    let mut slot = SCHEDULER.lock();
    assert!(slot.is_none(), "tasks::init called twice");
    *slot = Some(Scheduler { tasks, current: 0, next_id: 1, slice: SLICE });
}

/// Top of slot `index`'s stack (page-aligned).
fn stack_top(index: usize) -> u32 {
    STACK_WINDOW + (index as u32 + 1) * SLOT
}

/// Map the stack pages of slot `index`; on failure unmap what was mapped.
fn map_stack(index: usize) -> Result<(), SpawnError> {
    let top = stack_top(index);
    let mut page = top;
    while page > top - STACK_SIZE {
        page -= PAGE_SIZE;
        let Some(frame) = frames::alloc() else {
            unmap_stack_above(index, page + PAGE_SIZE);
            return Err(SpawnError::OutOfMemory);
        };
        paging::map(page, frame, WRITABLE).expect("tasks: stack page already mapped");
    }
    Ok(())
}

/// Unmap and free the stack pages of slot `index` from `lowest` up to the top.
fn unmap_stack_above(index: usize, lowest: u32) {
    let mut page = lowest;
    while page < stack_top(index) {
        let frame: Frame = paging::unmap(page).expect("tasks: stack page not mapped");
        frames::free(frame);
        page += PAGE_SIZE;
    }
}

/// Start `entry(arg)` as a new task with interrupts on. Returns its id.
pub fn spawn(name: &str, entry: extern "C" fn(usize), arg: usize) -> Result<u32, SpawnError> {
    spawn_with(name, entry, arg, FLAGS_IF)
}

/// [`spawn`] with the task's first EFLAGS. Tests start tasks with IF = 0, so a pending timer
/// interrupt does not decide their order.
pub fn spawn_with(name: &str, entry: extern "C" fn(usize), arg: usize, flags: u32) -> Result<u32, SpawnError> {
    spawn_in(name, entry, arg, flags, paging::kernel_directory())
}

/// [`spawn_with`] in the page directory `directory` (a process's, step 13). The task owns it from
/// here on: the reap frees it. On an error it is still the caller's.
pub fn spawn_in(name: &str, entry: extern "C" fn(usize), arg: usize, flags: u32, directory: u32) -> Result<u32, SpawnError> {
    without_interrupts(|| {
        let mut guard = SCHEDULER.lock();
        let scheduler = guard.as_mut().expect("tasks::init not called");
        let index = (1..MAX_TASKS).find(|&i| scheduler.tasks[i].is_none()).ok_or(SpawnError::TooManyTasks)?;
        map_stack(index)?;
        // The first frame, from the lowest address: EDI, ESI (the argument), EBX (the entry), EBP,
        // the return address, EFLAGS. `switch_stacks` pops the four, `ret` goes to `task_entry`,
        // which pops EFLAGS. Then ESP is the slot top (page-aligned); `task_entry` pads 12 bytes
        // and pushes the argument, so at the entry of `entry` ESP + 4 is 16-aligned.
        let frame = [0, arg as u32, entry as usize as u32, 0, task_entry as unsafe extern "C" fn() as usize as u32, flags];
        let esp = stack_top(index) - size_of_val(&frame) as u32;
        // SAFETY: the stack pages were just mapped, writable, and nothing else uses them.
        unsafe { core::ptr::write(esp as usize as *mut [u32; 6], frame) };
        let id = scheduler.next_id;
        scheduler.next_id += 1;
        scheduler.tasks[index] = Some(Task { id, name: Name::new(name), state: State::Ready, esp, ticks: 0, stack_top: stack_top(index),
                                             directory, kill_requested: false });
        Ok(id)
    })
}

/// Give the CPU to the next Ready task, if any; this task stays Ready. Never with a lock held.
pub fn yield_now() {
    schedule(State::Ready);
}

/// End the running task. Its stack is freed by a later `schedule`, on another stack.
pub fn exit() -> ! {
    schedule(State::Exited);
    unreachable!("tasks: an exited task was switched back in");
}

extern "C" fn exit_from_entry() -> ! {
    exit()
}

/// Called by the timer interrupt (IRQ0) after the EOI, with interrupts off.
pub fn preempt() {
    let switch = {
        let mut guard = SCHEDULER.lock();
        let Some(scheduler) = guard.as_mut() else { return }; // before `tasks::init`
        let current = scheduler.current;
        if let Some(task) = scheduler.tasks[current].as_mut() {
            task.ticks += 1;
        }
        scheduler.slice = scheduler.slice.saturating_sub(1);
        scheduler.slice == 0
    };
    if switch {
        schedule(State::Ready);
    }
}

/// The heart: reap, choose, update, switch. `old_state`: what the running task becomes: Ready
/// (it yields or is preempted), Blocked (it waits, step 13), Exited (it has ended).
fn schedule(old_state: State) {
    debug_assert!(old_state != State::Running);
    without_interrupts(|| {
        let (old_esp, new_esp) = {
            let mut guard = SCHEDULER.lock();
            let Some(scheduler) = guard.as_mut() else { return };
            let current = scheduler.current;
            assert!(!(current == 0 && old_state != State::Ready), "tasks: kmain (task 0) must not block or exit");
            scheduler.reap();
            scheduler.slice = SLICE;
            let Some(next) = scheduler.next_ready() else {
                // Task 0 is Ready whenever another task runs, so only task 0 gets here.
                assert!(old_state == State::Ready, "tasks: nothing left to run");
                return; // only this task: go on
            };
            let old = scheduler.tasks[current].as_mut().unwrap();
            old.state = old_state;
            let old_esp = &raw mut old.esp;
            let new = scheduler.tasks[next].as_mut().unwrap();
            new.state = State::Running;
            scheduler.current = next;
            // Before the switch, never after (a first run returns into `task_entry`): an
            // interrupt from ring 3 must land on this task's kernel stack.
            crate::tss::set_esp0(new.stack_top);
            // The new task's address space (step 13). Its kernel half is the same in every PD, so
            // this stack and the code go on as before; kernel tasks share one PD, no reload.
            if new.directory != paging::cr3() {
                paging::load(new.directory);
                crate::tss::set_main_cr3(new.directory);
            }
            (old_esp, new.esp)
        };
        debug_assert!(!crate::heap::locked() && !frames::locked() && !paging::locked(),
                      "tasks: switching while the heap, frames or paging lock is held");
        // SAFETY: interrupts are off and the table is static, so `old_esp` stays valid without
        // the guard; `new_esp` is a stack left by `switch_stacks` or built by `spawn_with`. The
        // lock is free, so the other task can take it.
        unsafe { switch_stacks(old_esp, new_esp) };
    })
}

impl Scheduler {
    /// The next Ready task after the current one, round robin; `None` if there is none.
    fn next_ready(&self) -> Option<usize> {
        (1..MAX_TASKS)
            .map(|step| (self.current + step) % MAX_TASKS)
            .find(|&i| matches!(&self.tasks[i], Some(task) if task.state == State::Ready))
    }

    /// Free the stacks (and process PDs) of Exited tasks other than the running one, and empty
    /// their slots. The running task's PD is in CR3, so it is never freed here.
    fn reap(&mut self) {
        let kernel = self.tasks[0].as_ref().unwrap().directory;
        for index in 1..MAX_TASKS {
            if index != self.current && matches!(&self.tasks[index], Some(task) if task.state == State::Exited) {
                unmap_stack_above(index, stack_top(index) - STACK_SIZE);
                let directory = self.tasks[index].take().unwrap().directory;
                if directory != kernel {
                    paging::free_directory(directory);
                }
            }
        }
    }
}

/// Top of the running task's kernel stack (what `esp0` must be while it runs).
pub fn current_stack_top() -> u32 {
    without_interrupts(|| {
        let guard = SCHEDULER.lock();
        let scheduler = guard.as_ref().expect("tasks::init not called");
        scheduler.tasks[scheduler.current].as_ref().unwrap().stack_top
    })
}

/// The running task's name (a user program's name, step 13).
pub fn current_name() -> Name {
    without_interrupts(|| {
        let guard = SCHEDULER.lock();
        let scheduler = guard.as_ref().expect("tasks::init not called");
        scheduler.tasks[scheduler.current].as_ref().unwrap().name
    })
}

/// Tasks waiting for one thing (a key, a child's exit): a bitmask of task slots (`MAX_TASKS` is
/// 64). A slot may stay in it after its task ended; a wake then finds the slot not Blocked, or a
/// new task that checks its condition again and goes back to sleep.
pub struct WaitQueue(SpinLock<u64>);

const _: () = assert!(MAX_TASKS <= 64);

impl WaitQueue {
    pub const fn new() -> Self {
        Self(SpinLock::new(0))
    }
}

/// Block until `done()` is true; returns `true`. Returns `false` instead if the task's end was
/// requested ([`request_kill`]): the caller then gives up (`-EINTR`). `done` runs with interrupts
/// off, so a wake cannot slip in between the check and the block (no lost wakeup); it may take
/// what it waited for (a byte) in the same step. Task code only, never task 0, never with a lock
/// held.
pub fn wait_until(queue: &WaitQueue, mut done: impl FnMut() -> bool) -> bool {
    without_interrupts(|| {
        loop {
            if done() {
                return true;
            }
            if kill_requested() {
                return false;
            }
            let current = SCHEDULER.lock().as_ref().expect("tasks::init not called").current;
            *queue.0.lock() |= 1 << current;
            schedule(State::Blocked);
        }
    })
}

/// Ask task `id` to end (Ctrl+C, step 13): set its flag and, if it is Blocked, make it Ready so
/// its `wait_until` returns. Nothing if there is no such task.
pub fn request_kill(id: u32) {
    without_interrupts(|| {
        let mut guard = SCHEDULER.lock();
        let scheduler = guard.as_mut().expect("tasks::init not called");
        if let Some(task) = scheduler.tasks.iter_mut().flatten().find(|task| task.id == id) {
            task.kill_requested = true;
            if task.state == State::Blocked {
                task.state = State::Ready;
            }
        }
    })
}

/// Whether the running task's end was requested.
pub fn kill_requested() -> bool {
    without_interrupts(|| {
        let guard = SCHEDULER.lock();
        guard.as_ref().is_some_and(|scheduler| scheduler.tasks[scheduler.current].as_ref().unwrap().kill_requested)
    })
}

/// Make every task in `queue` Ready and empty it. Task code or an interrupt handler.
pub fn wake_all(queue: &WaitQueue) {
    without_interrupts(|| {
        let slots = core::mem::take(&mut *queue.0.lock());
        if slots == 0 {
            return;
        }
        let mut guard = SCHEDULER.lock();
        let scheduler = guard.as_mut().expect("tasks::init not called");
        for index in 0..MAX_TASKS {
            if slots & (1 << index) != 0 {
                if let Some(task) = scheduler.tasks[index].as_mut().filter(|task| task.state == State::Blocked) {
                    task.state = State::Ready;
                }
            }
        }
    })
}

/// The state of task `id`, if it has a slot.
#[cfg_attr(not(test), allow(dead_code))]
pub fn state_of(id: u32) -> Option<(State, u32)> {
    without_interrupts(|| SCHEDULER.lock().as_ref().expect("tasks::init not called")
        .tasks.iter().flatten().find(|task| task.id == id).map(|task| (task.state, task.ticks)))
}

/// The running task's id.
pub fn current_id() -> u32 {
    without_interrupts(|| {
        let guard = SCHEDULER.lock();
        let scheduler = guard.as_ref().expect("tasks::init not called");
        scheduler.tasks[scheduler.current].as_ref().unwrap().id
    })
}

/// Whether task `id` still has a slot (running, ready, or exited but not yet reaped).
#[cfg_attr(not(test), allow(dead_code))]
pub fn alive(id: u32) -> bool {
    without_interrupts(|| SCHEDULER.lock().as_ref().expect("tasks::init not called")
        .tasks.iter().flatten().any(|task| task.id == id))
}

/// Whether a task other than the running one is Ready (the idle loop then yields, not `hlt`).
pub fn others_ready() -> bool {
    without_interrupts(|| SCHEDULER.lock().as_ref().is_some_and(|s| s.next_ready().is_some()))
}

/// The `ps` command: one line per task.
pub fn report(out: &mut dyn Write) -> fmt::Result {
    // Copy first, print after: no lock held while writing (printing can take a while).
    let mut rows = [(0u32, State::Ready, 0u32, Name::EMPTY); MAX_TASKS];
    let count = without_interrupts(|| {
        let guard = SCHEDULER.lock();
        let mut count = 0;
        for task in guard.as_ref().expect("tasks::init not called").tasks.iter().flatten() {
            rows[count] = (task.id, task.state, task.ticks, task.name);
            count += 1;
        }
        count
    });
    writeln!(out, " id  state     ticks  name")?;
    for (id, state, ticks, name) in &rows[..count] {
        writeln!(out, "{id:>3}  {:<8} {ticks:>6}  {name}", state.name())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use core::arch::asm;
    use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use super::*;

    /// Tasks in the table, any state.
    fn count() -> usize {
        without_interrupts(|| SCHEDULER.lock().as_ref().unwrap().tasks.iter().flatten().count())
    }

    /// Slot index and saved ESP of task `id`.
    fn find(id: u32) -> Option<(usize, u32)> {
        without_interrupts(|| {
            let guard = SCHEDULER.lock();
            let scheduler = guard.as_ref().unwrap();
            (0..MAX_TASKS).find_map(|i| scheduler.tasks[i].as_ref().filter(|t| t.id == id).map(|t| (i, t.esp)))
        })
    }

    /// Yield until only task 0 is left (exited ones reaped); a bound against a hang.
    fn run_others_to_the_end() {
        for _ in 0..1000 {
            yield_now();
            if count() == 1 {
                return;
            }
        }
        panic!("tasks did not finish");
    }

    extern "C" fn nothing(_: usize) {}

    #[test_case]
    fn a_new_stack_frame_starts_in_task_entry() {
        let id = spawn_with("frame", nothing, 7, FLAGS_NO_IF).unwrap();
        let (index, esp) = find(id).unwrap();
        assert_eq!(esp, stack_top(index) - 24);
        // SAFETY: the task has not run; its stack is mapped.
        let words = unsafe { core::ptr::read(esp as usize as *const [u32; 6]) };
        assert_eq!(words, [0, 7, nothing as extern "C" fn(usize) as usize as u32, 0, task_entry as unsafe extern "C" fn() as usize as u32, FLAGS_NO_IF]);
        run_others_to_the_end();
    }

    static RAN: AtomicBool = AtomicBool::new(false);
    extern "C" fn set_ran(_: usize) {
        RAN.store(true, Ordering::Relaxed);
    }

    #[test_case]
    fn a_spawned_task_runs_and_exits() {
        RAN.store(false, Ordering::Relaxed);
        let id = spawn_with("runs", set_ran, 0, FLAGS_NO_IF).unwrap();
        yield_now(); // runs it to its end: it never yields
        assert!(RAN.load(Ordering::Relaxed));
        assert_eq!(find(id).map(|_| ()), Some(()), "exited, not reaped yet");
        yield_now(); // reaps it
        assert_eq!(find(id), None);
        assert_eq!(count(), 1);
    }

    static LOG: SpinLock<([u8; 8], usize)> = SpinLock::new(([0; 8], 0));
    fn log(letter: u8) {
        let mut log = LOG.lock();
        let (buffer, length) = &mut *log;
        buffer[*length] = letter;
        *length += 1;
    }
    extern "C" fn letter_a(_: usize) {
        for _ in 0..3 {
            log(b'a');
            yield_now();
        }
    }
    extern "C" fn letter_b(_: usize) {
        for _ in 0..3 {
            log(b'b');
            yield_now();
        }
    }

    #[test_case]
    fn yielding_tasks_take_turns() {
        *LOG.lock() = ([0; 8], 0);
        spawn_with("a", letter_a, 0, FLAGS_NO_IF).unwrap();
        spawn_with("b", letter_b, 0, FLAGS_NO_IF).unwrap();
        run_others_to_the_end();
        let log = LOG.lock();
        assert_eq!(&log.0[..log.1], b"ababab");
    }

    static SPINS: AtomicU32 = AtomicU32::new(0);
    static STOP: AtomicBool = AtomicBool::new(false);
    /// Deepest stack use seen in a preempted task, in bytes below its top.
    static DEPTH: AtomicU32 = AtomicU32::new(0);
    extern "C" fn spin(_: usize) {
        while !STOP.load(Ordering::Relaxed) {
            SPINS.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test_case]
    fn a_task_that_never_yields_is_preempted() {
        SPINS.store(0, Ordering::Relaxed);
        STOP.store(false, Ordering::Relaxed);
        let id = spawn("spin", spin, 0).unwrap(); // IF = 1: the timer can switch it out
        let (index, _) = find(id).unwrap();
        // SAFETY: the IDT handles every IRQ the PIC lets through; pending ones run now.
        unsafe { asm!("sti") };
        let mut waits = 0;
        while SPINS.load(Ordering::Relaxed) == 0 {
            // SAFETY: wait for the next interrupt; the timer then switches to the task.
            unsafe { asm!("hlt") };
            waits += 1;
            assert!(waits < 500, "the spinning task never ran");
        }
        // Task 0 runs again, so the task was switched out by the timer: its ESP shows how deep
        // the interrupt path went on its stack.
        if let Some((_, esp)) = find(id) {
            DEPTH.fetch_max(stack_top(index) - esp, Ordering::Relaxed);
        }
        STOP.store(true, Ordering::Relaxed);
        while count() > 1 {
            // SAFETY: as above; the next ticks let it finish and reap it.
            unsafe { asm!("hlt") };
        }
        // SAFETY: back to IF = 0, as the test harness expects.
        unsafe { asm!("cli") };
        crate::serial_println!("  (preempted task: {} bytes of its 16 KiB stack used)", DEPTH.load(Ordering::Relaxed));
        assert!(DEPTH.load(Ordering::Relaxed) < STACK_SIZE / 2);
    }

    #[test_case]
    fn an_exited_task_gives_its_stack_back() {
        yield_now(); // reap anything left
        let (free_before, _) = frames::counts();
        let id = spawn_with("gone", nothing, 0, FLAGS_NO_IF).unwrap();
        let (index, _) = find(id).unwrap();
        assert_eq!(frames::counts().0, free_before - (STACK_SIZE / PAGE_SIZE) as usize);
        run_others_to_the_end();
        assert_eq!(frames::counts().0, free_before);
        assert_eq!(paging::translate(stack_top(index) - PAGE_SIZE), None);
    }

    #[test_case]
    fn a_task_stack_has_a_guard_below_it() {
        let id = spawn_with("guarded", nothing, 0, FLAGS_NO_IF).unwrap();
        let (index, _) = find(id).unwrap();
        let bottom = stack_top(index) - STACK_SIZE;
        assert!(paging::translate(bottom).is_some(), "lowest stack page");
        assert_eq!(paging::translate(bottom - PAGE_SIZE), None, "guard");
        assert_eq!(paging::translate(stack_top(index) - SLOT), None, "whole guard half");
        run_others_to_the_end();
    }

    #[test_case]
    fn spawn_refuses_more_than_max_tasks() {
        yield_now(); // reap anything left
        let (free_before, _) = frames::counts();
        for _ in 1..MAX_TASKS {
            spawn_with("many", nothing, 0, FLAGS_NO_IF).unwrap();
        }
        assert_eq!(count(), MAX_TASKS);
        assert_eq!(spawn_with("one more", nothing, 0, FLAGS_NO_IF), Err(SpawnError::TooManyTasks));
        assert_eq!(count(), MAX_TASKS, "the refused spawn added nothing");
        run_others_to_the_end();
        assert_eq!(frames::counts().0, free_before, "every stack came back");
    }

    static ESP0_SEEN: AtomicU32 = AtomicU32::new(0);
    static ARG_SEEN: AtomicU32 = AtomicU32::new(0);
    extern "C" fn read_esp0(arg: usize) {
        // SAFETY: only read; this task runs with IF = 0, nothing writes the TSS meanwhile.
        ESP0_SEEN.store(unsafe { (*crate::tss::MAIN.get()).esp0 }, Ordering::Relaxed);
        ARG_SEEN.store(arg as u32, Ordering::Relaxed);
    }

    #[test_case]
    fn schedule_sets_esp0_and_passes_the_argument() {
        let id = spawn_with("esp0", read_esp0, 0x1234, FLAGS_NO_IF).unwrap();
        let (index, _) = find(id).unwrap();
        yield_now();
        assert_eq!(ESP0_SEEN.load(Ordering::Relaxed), stack_top(index), "its own kernel stack top");
        assert_eq!(ARG_SEEN.load(Ordering::Relaxed), 0x1234);
        // SAFETY: as above.
        assert_eq!(unsafe { (*crate::tss::MAIN.get()).esp0 }, crate::boot::stack_top(), "back on task 0");
        run_others_to_the_end();
    }

    static CR3_SEEN: AtomicU32 = AtomicU32::new(0);
    static MAIN_CR3_SEEN: AtomicU32 = AtomicU32::new(0);
    extern "C" fn read_cr3(_: usize) {
        CR3_SEEN.store(paging::cr3(), Ordering::Relaxed);
        // SAFETY: only read; IF = 0 in this task.
        MAIN_CR3_SEEN.store(unsafe { (*crate::tss::MAIN.get()).cr3 }, Ordering::Relaxed);
    }

    #[test_case]
    fn schedule_loads_the_tasks_cr3() {
        let before = frames::counts().0;
        let directory = paging::new_directory().unwrap();
        spawn_in("cr3", read_cr3, 0, FLAGS_NO_IF, directory).unwrap();
        yield_now();
        assert_eq!(CR3_SEEN.load(Ordering::Relaxed), directory, "its own PD");
        assert_eq!(MAIN_CR3_SEEN.load(Ordering::Relaxed), directory, "and in the main TSS");
        assert_eq!(paging::cr3(), paging::kernel_directory(), "back on task 0: the kernel PD");
        // SAFETY: as above.
        assert_eq!(unsafe { (*crate::tss::MAIN.get()).cr3 }, paging::kernel_directory());
        run_others_to_the_end();
        assert_eq!(frames::counts().0, before, "the reap freed the PD and the stack");
    }

    static QUEUE: WaitQueue = WaitQueue::new();
    static OPEN: AtomicBool = AtomicBool::new(false);
    static PASSED: AtomicU32 = AtomicU32::new(0);
    extern "C" fn wait_for_open(_: usize) {
        assert!(wait_until(&QUEUE, || OPEN.load(Ordering::Relaxed)));
        PASSED.fetch_add(1, Ordering::Relaxed);
    }

    #[test_case]
    fn a_wait_queue_wakes_its_tasks() {
        OPEN.store(false, Ordering::Relaxed);
        PASSED.store(0, Ordering::Relaxed);
        let a = spawn_with("wait-a", wait_for_open, 0, FLAGS_NO_IF).unwrap();
        let b = spawn_with("wait-b", wait_for_open, 0, FLAGS_NO_IF).unwrap();
        yield_now(); // both run and block
        assert_eq!(state_of(a).map(|s| s.0), Some(State::Blocked));
        assert_eq!(state_of(b).map(|s| s.0), Some(State::Blocked));
        assert!(!others_ready(), "a blocked task is never chosen");
        yield_now(); // nothing to switch to: back at once
        wake_all(&QUEUE); // condition still false: they wake, check, block again
        yield_now();
        assert_eq!(PASSED.load(Ordering::Relaxed), 0);
        assert_eq!(state_of(a).map(|s| s.0), Some(State::Blocked));
        OPEN.store(true, Ordering::Relaxed);
        wake_all(&QUEUE);
        run_others_to_the_end();
        assert_eq!(PASSED.load(Ordering::Relaxed), 2);
    }

    #[test_case]
    fn the_report_lists_kmain() {
        let mut text = crate::testing::Text::new();
        report(&mut text).unwrap();
        // Not the tick column: its width depends on how many ticks task 0 has had.
        assert!(text.as_str().lines().any(|line| line.starts_with("  0  running ") && line.ends_with("  kmain")),
                "{}", text.as_str());
    }
}
