//! Task State Segments (step 6).
//!
//! A TSS is a 104-byte block the CPU uses for two things:
//! - **stack switching**: when an interrupt arrives in ring 3, the CPU loads the ring 0 stack from
//!   `ss0:esp0` of the current TSS (step 12 sets `esp0`);
//! - **hardware task switching**: a task gate or a far jump to a TSS selector saves every register
//!   into the current TSS and loads them from the other one.
//!
//! This kernel has two. The **main** TSS is loaded into the task register (`ltr`) and receives the
//! interrupted state when the double fault switches away. The **double-fault** TSS describes a
//! small task with its own stack: IDT vector 8 is a task gate to it, so a double fault runs on a
//! good stack even when the kernel stack is broken (from step 9: a stack overflow into the guard
//! page).

#[cfg(test)]
use core::arch::asm;
use core::arch::global_asm;
use core::mem::size_of;

use crate::gdt::{KERNEL_CODE, KERNEL_DATA};
use crate::sync::CpuShared;

/// The 32-bit TSS layout (Intel SDM vol. 3, figure 8-2). Segment selectors are 16 bits wide,
/// each followed by 16 reserved bits.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tss {
    pub link: u16, // selector of the task to return to with `iret` (NT = 1)
    _r0: u16,
    pub esp0: u32, // ring 0 stack, loaded on an interrupt from ring 3 (step 12)
    pub ss0: u16,
    _r1: u16,
    pub esp1: u32,
    pub ss1: u16,
    _r2: u16,
    pub esp2: u32,
    pub ss2: u16,
    _r3: u16,
    pub cr3: u32,
    pub eip: u32,
    pub eflags: u32,
    pub eax: u32,
    pub ecx: u32,
    pub edx: u32,
    pub ebx: u32,
    pub esp: u32,
    pub ebp: u32,
    pub esi: u32,
    pub edi: u32,
    pub es: u16,
    _r4: u16,
    pub cs: u16,
    _r5: u16,
    pub ss: u16,
    _r6: u16,
    pub ds: u16,
    _r7: u16,
    pub fs: u16,
    _r8: u16,
    pub gs: u16,
    _r9: u16,
    pub ldt: u16, // 0: no LDT. Anything else must be a valid LDT selector, or the switch faults
    _r10: u16,
    pub trap: u16,
    pub iomap_base: u16,
}

/// The CPU needs at least 104 bytes; the descriptor's limit is this minus one.
pub const SIZE: usize = 104;
const _: () = assert!(size_of::<Tss>() == SIZE);

impl Tss {
    const fn empty() -> Self {
        Self {
            link: 0, _r0: 0, esp0: 0, ss0: 0, _r1: 0, esp1: 0, ss1: 0, _r2: 0, esp2: 0, ss2: 0,
            _r3: 0, cr3: 0, eip: 0, eflags: 0, eax: 0, ecx: 0, edx: 0, ebx: 0, esp: 0, ebp: 0,
            esi: 0, edi: 0, es: 0, _r4: 0, cs: 0, _r5: 0, ss: 0, _r6: 0, ds: 0, _r7: 0, fs: 0,
            _r8: 0, gs: 0, _r9: 0, ldt: 0, _r10: 0, trap: 0,
            // The I/O permission bitmap would start here, beyond the TSS's limit: there is none,
            // so ring 3 may use no I/O port (IOPL is 0).
            iomap_base: SIZE as u16,
        }
    }
}

/// Loaded with `ltr`: the CPU saves the interrupted state here when a double fault switches away.
pub static MAIN: CpuShared<Tss> = CpuShared::new(Tss::empty());
/// The double-fault task. Its EIP, ESP and CR3 are addresses known only at run time: `init`.
pub static DOUBLE_FAULT: CpuShared<Tss> = CpuShared::new(Tss::empty());

/// 16 KiB, as the boot stack: formatting the panic message in a debug build (`core` at opt-level 0)
/// measured 3288 bytes, too close to the 4 KiB first planned.
pub const DOUBLE_FAULT_STACK_SIZE: usize = 16 * 1024;
/// Written over the double-fault stack in `init`, so a test can see how deep the task went.
const STACK_FILL: u8 = 0xA5;

global_asm!(
    // The double-fault task starts here, on its own stack, each time. A task switch back to the
    // main task with `iret` saves this task's EIP (the `jmp` after the `iret`) and ESP into its TSS,
    // so the next double fault continues at the `jmp`: back to the top, with a fresh stack. The
    // `mov esp` also drops the error code (0) the CPU pushed.
    ".section .text.double_fault_entry, \"ax\"",
    ".global double_fault_entry",
    ".type double_fault_entry, @function",
    "double_fault_entry:",
    "    mov esp, offset double_fault_stack_top",
    "    call {handler}",
    "    iretd",
    "    jmp double_fault_entry",
    ".size double_fault_entry, . - double_fault_entry",

    ".section .bss.double_fault_stack, \"aw\", @nobits",
    ".balign 16",
    ".global double_fault_stack_bottom",
    "double_fault_stack_bottom:",
    ".skip {stack_size}",
    ".global double_fault_stack_top",
    "double_fault_stack_top:",

    handler = sym crate::interrupts::double_fault_task,
    stack_size = const DOUBLE_FAULT_STACK_SIZE,
);

unsafe extern "C" {
    fn double_fault_entry();
    static double_fault_stack_top: u8;
    static double_fault_stack_bottom: u8;
}

/// Bytes of the double-fault stack that have been written since `init`: from the top down to the
/// lowest byte that is no longer `STACK_FILL`.
#[cfg(test)]
pub fn double_fault_stack_used() -> usize {
    let bottom = &raw const double_fault_stack_bottom;
    // SAFETY: the stack is DOUBLE_FAULT_STACK_SIZE bytes from `bottom`; the task is not running.
    let stack = unsafe { core::slice::from_raw_parts(bottom, DOUBLE_FAULT_STACK_SIZE) };
    DOUBLE_FAULT_STACK_SIZE - stack.iter().take_while(|&&byte| byte == STACK_FILL).count()
}

/// Fill both TSSs. Call before their descriptors are loaded (`gdt::init` does both).
pub fn init() {
    // The boot page directory for now; `paging::init` calls `set_cr3` with the kernel's own.
    let cr3 = crate::paging::cr3();

    // SAFETY: interrupts are off and the TSSs are not loaded yet: nothing else uses them, nor the
    // double-fault stack.
    unsafe {
        core::ptr::write_bytes((&raw const double_fault_stack_bottom).cast_mut(), STACK_FILL,
                               DOUBLE_FAULT_STACK_SIZE);
        let main = &mut *MAIN.get();
        main.ss0 = KERNEL_DATA; // esp0: set per task by `tasks::schedule` (step 12)
        main.cr3 = cr3;

        let task = &mut *DOUBLE_FAULT.get();
        task.eip = double_fault_entry as *const () as usize as u32;
        task.esp = &raw const double_fault_stack_top as u32;
        task.cr3 = cr3;
        task.eflags = 0x2; // bit 1 is always 1; IF = 0, DF = 0
        task.cs = KERNEL_CODE;
        task.ss = KERNEL_DATA;
        task.ds = KERNEL_DATA;
        task.es = KERNEL_DATA;
        task.fs = KERNEL_DATA;
        task.gs = KERNEL_DATA;
    }
}

/// The ring 0 stack for an interrupt from ring 3: the running task's kernel stack top. Set by
/// `tasks::schedule` before each switch, with interrupts off (step 12).
pub fn set_esp0(esp0: u32) {
    // SAFETY: interrupts are off; the CPU reads `esp0` only on an interrupt from ring 3, which
    // cannot come before the switch completes.
    unsafe { (*MAIN.get()).esp0 = esp0 };
}

/// The current `esp0` (`user::enter_user` checks it).
pub fn esp0() -> u32 {
    // SAFETY: a plain read of a 32-bit value only `set_esp0` writes, with interrupts off.
    unsafe { (*MAIN.get()).esp0 }
}

/// The page directory both task switches load. A task switch loads CR3 from the TSS it switches
/// *to*, and the CPU never saves CR3 into the outgoing one: the double fault loads it from
/// `DOUBLE_FAULT`, its `iret` back from `MAIN`. Step 12: every CR3 change must update `MAIN` too.
pub fn set_cr3(cr3: u32) {
    // SAFETY: called with interrupts off (`paging::init`); no task switch runs meanwhile.
    unsafe {
        (*MAIN.get()).cr3 = cr3;
        (*DOUBLE_FAULT.get()).cr3 = cr3;
    }
}

/// The main TSS's CR3 only, at each task switch to another PD (step 13). The double-fault TSS
/// keeps the kernel PD: its handler uses only the kernel half, which every PD has. The CPU does
/// not save CR3 into the old TSS on a task switch, so `MAIN.cr3` is what the double fault's
/// `iret` would load.
pub fn set_main_cr3(cr3: u32) {
    // SAFETY: called with interrupts off (`tasks::schedule`).
    unsafe { (*MAIN.get()).cr3 = cr3 };
}

/// The selector in the task register (`str`).
#[cfg(test)]
pub fn task_register() -> u16 {
    let selector: u16;
    // SAFETY: `str` only reads the task register.
    unsafe { asm!("str {0:x}", out(reg) selector, options(nomem, nostack, preserves_flags)) };
    selector
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn the_main_tss_is_loaded() {
        assert_eq!(task_register(), crate::gdt::MAIN_TSS);
    }

    #[test_case]
    fn the_double_fault_task_has_its_own_stack_and_entry() {
        // SAFETY: only read; no double fault is running.
        let task = unsafe { *DOUBLE_FAULT.get() };
        // After a double fault that returned (the exceptions test), the CPU has saved the task's
        // own EIP (the `jmp` back to the top of the entry) and ESP: both stay in range.
        let entry = double_fault_entry as *const () as usize as u32;
        let top = &raw const double_fault_stack_top as u32;
        assert!((entry..entry + 16).contains(&task.eip), "EIP {:#x}, entry {entry:#x}", task.eip);
        assert!((top - DOUBLE_FAULT_STACK_SIZE as u32..=top).contains(&task.esp), "ESP {:#x}", task.esp);
        assert_eq!((task.cs, task.ss, task.ds, task.ldt), (KERNEL_CODE, KERNEL_DATA, KERNEL_DATA, 0));
        assert_eq!(task.eflags & 0x200, 0, "IF must stay off in the double-fault task");
    }

    #[test_case]
    fn no_io_bitmap() {
        // SAFETY: only read.
        let main = unsafe { *MAIN.get() };
        assert_eq!((main.iomap_base, main.ss0), (SIZE as u16, KERNEL_DATA));
    }
}
