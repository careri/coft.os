//! The Interrupt Descriptor Table (IDT, step 6).
//!
//! 256 gates of 8 bytes, one per interrupt vector. Vectors 0–31 are the CPU's exceptions, 32–47
//! the hardware interrupts (step 7, after the PIC is remapped). Each gate says where the handler
//! is and what the CPU does on the way in:
//!
//! - an **interrupt gate** (0x8E) pushes EFLAGS, CS, EIP (and an error code for some vectors) on the
//!   current stack, clears IF, and jumps to the handler;
//! - a **task gate** (0x85) switches to another task (TSS): new registers, new stack. Vector 8, the
//!   double fault, uses one.

use core::arch::asm;
use core::mem::size_of;

use crate::interrupts;
use crate::gdt::{DOUBLE_FAULT_TSS, KERNEL_CODE};
use crate::sync::CpuShared;

const VECTORS: usize = 256;
const LIMIT: u16 = (VECTORS * size_of::<u64>() - 1) as u16;

/// Gate types (the byte at bits 40–47): P (present) | DPL 0 | type.
pub const INTERRUPT_GATE: u8 = 0x8E;
pub const TASK_GATE: u8 = 0x85;
/// P | DPL 3 | 32-bit trap gate: ring 3 may use it (`int 0x80`), and IF stays as it was (step 12).
pub const USER_TRAP_GATE: u8 = 0xEF;
#[cfg(test)]
const PRESENT: u64 = 1 << 47;

/// Pack one gate. The handler's offset is split in two halves around the selector and type:
///
/// ```text
///  63          48 47     40 39    32 31        16 15          0
///  offset 31:16    type      0        selector     offset 15:0
/// ```
/// A task gate uses only the selector (of a TSS); its offset is ignored.
pub const fn gate(offset: u32, selector: u16, kind: u8) -> u64 {
    (offset as u64 & 0xFFFF)
        | (selector as u64) << 16
        | (kind as u64) << 40
        | (offset as u64 >> 16) << 48
}

/// Vectors without a handler stay 0: not present. Using one raises #NP (and, from an exception,
/// a double fault).
static IDT: CpuShared<[u64; VECTORS]> = CpuShared::new([0; VECTORS]);

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u32,
}

/// Fill the gates for vectors 0–47 and load the IDTR. Call once, after `gdt::init` (the gates name the
/// kernel code selector and the double-fault TSS), with interrupts off.
pub fn init() {
    // SAFETY: interrupts are off and the IDT is not loaded yet: nothing else reads it.
    let table = unsafe { &mut *IDT.get() };
    for (vector, &stub) in interrupts::stubs().iter().enumerate() {
        table[vector] = gate(stub, KERNEL_CODE, INTERRUPT_GATE);
    }
    // The double fault runs as its own task, on its own stack (see tss.rs).
    table[interrupts::DOUBLE_FAULT as usize] = gate(0, DOUBLE_FAULT_TSS, TASK_GATE);
    // The syscall (step 12).
    table[interrupts::SYSCALL as usize] = gate(interrupts::syscall_stub_address(), KERNEL_CODE, USER_TRAP_GATE);

    let pointer = Pointer { limit: LIMIT, base: IDT.get() as u32 };
    // SAFETY: the table holds valid gates for 0–31 and not-present ones above.
    unsafe { asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags)) };
}

/// Mark a gate present or not. For the double-fault test: a fault whose gate is not present
/// cannot be delivered, which is a double fault.
#[cfg(test)]
pub fn set_present(vector: usize, present: bool) {
    // SAFETY: one aligned 8-byte entry; no interrupt can come in between (IF = 0), and the
    // exception being changed is not running.
    unsafe {
        let entry = &mut (*IDT.get())[vector];
        *entry = if present { *entry | PRESENT } else { *entry & !PRESENT };
    }
}

/// The IDTR as the CPU has it (`sidt`): base and limit.
#[cfg(test)]
pub fn current() -> (u32, u16) {
    let mut pointer = Pointer { limit: 0, base: 0 };
    // SAFETY: `sidt` only stores the IDTR into the local.
    unsafe { asm!("sidt [{}]", in(reg) &mut pointer, options(nostack, preserves_flags)) };
    (pointer.base, pointer.limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(vector: usize) -> u64 {
        // SAFETY: a read of one entry.
        unsafe { (*IDT.get())[vector] }
    }

    #[test_case]
    fn idtr_points_at_our_table() {
        assert_eq!(current(), (IDT.get() as u32, 2047));
    }

    #[test_case]
    fn exception_gates_lead_to_their_stubs() {
        let stubs = interrupts::stubs();
        for vector in [0, 3, 6, 13, 14, 31] {
            assert_eq!(entry(vector), gate(stubs[vector], KERNEL_CODE, INTERRUPT_GATE), "vector {vector}");
        }
    }

    #[test_case]
    fn the_double_fault_is_a_task_gate() {
        assert_eq!(entry(8), (DOUBLE_FAULT_TSS as u64) << 16 | (TASK_GATE as u64) << 40);
    }

    #[test_case]
    fn hardware_interrupt_gates_lead_to_their_stubs() {
        let stubs = interrupts::stubs();
        for vector in 32..48 {
            assert_eq!(entry(vector), gate(stubs[vector], KERNEL_CODE, INTERRUPT_GATE), "vector {vector}");
        }
    }

    #[test_case]
    fn vectors_above_the_irqs_are_not_present() {
        for vector in [48, 0x7F, 0x81, 255] {
            assert_eq!(entry(vector) & PRESENT, 0, "vector {vector:#x}");
        }
    }

    #[test_case]
    fn the_syscall_gate_is_a_ring_3_trap_gate() {
        assert_eq!(entry(0x80), gate(interrupts::syscall_stub_address(), KERNEL_CODE, USER_TRAP_GATE));
        assert_eq!((entry(0x80) >> 45) & 3, 3, "DPL 3");
    }

    #[test_case]
    fn gate_splits_the_offset() {
        assert_eq!(gate(0x1234_5678, 0x08, INTERRUPT_GATE), 0x1234_8E00_0008_5678);
    }
}
