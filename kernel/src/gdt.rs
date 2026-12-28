//! The Global Descriptor Table (GDT): our own segments (step 5).
//!
//! In protected mode every segment register holds a *selector*, an index into the GDT. The CPU
//! looks up the descriptor there on each load and caches its base, limit and ring. The Multiboot
//! loader leaves flat segments loaded from its own GDT, in memory we do not own; `init` replaces
//! it with this table and reloads every segment register.
//!
//! This is a flat model: all segments have base 0 and limit 4 GiB, so addresses are unchanged.
//! Segments only carry the privilege level (ring 0 or 3); paging (step 9) does the protection.

use core::arch::asm;
use core::mem::size_of;

/// Kernel code: ring 0, execute/read.
pub const KERNEL_CODE: u16 = 0x08;
/// Kernel data and stack: ring 0, read/write.
pub const KERNEL_DATA: u16 = 0x10;
/// User code (step 12): index 3, requested privilege level 3.
#[allow(dead_code)]
pub const USER_CODE: u16 = 0x18 | 3;
/// User data (step 12): index 4, requested privilege level 3.
#[allow(dead_code)]
pub const USER_DATA: u16 = 0x20 | 3;

// Access byte: P (present) | DPL (2 bits) | S (1 = code/data) | type (4 bits). The type's lowest
// bit is "accessed": set here in advance, so the CPU never writes it into the table itself (at
// step 9 the table can be on a read-only page, and that write would fault).
const PRESENT: u8 = 1 << 7;
const RING_3: u8 = 3 << 5;
const CODE_OR_DATA: u8 = 1 << 4;
const EXECUTABLE: u8 = 1 << 3;
const READ_WRITE: u8 = 1 << 1; // code: readable; data: writable
const ACCESSED: u8 = 1 << 0;

const KERNEL_CODE_ACCESS: u8 = PRESENT | CODE_OR_DATA | EXECUTABLE | READ_WRITE | ACCESSED; // 0x9B
const KERNEL_DATA_ACCESS: u8 = PRESENT | CODE_OR_DATA | READ_WRITE | ACCESSED; // 0x93
const USER_CODE_ACCESS: u8 = KERNEL_CODE_ACCESS | RING_3; // 0xFB
const USER_DATA_ACCESS: u8 = KERNEL_DATA_ACCESS | RING_3; // 0xF3

/// Flags nibble: G (limit counts 4 KiB pages) | D (32-bit segment).
const FLAT_FLAGS: u8 = 0b1100;
/// 0xFFFFF pages of 4 KiB: 4 GiB.
const FLAT_LIMIT: u32 = 0xF_FFFF;

/// Pack one 8-byte segment descriptor. The fields are split across the 8 bytes for 286
/// compatibility:
///
/// ```text
///  63     56 55  52 51   48 47    40 39       16 15       0
///  base 31:24 flags lim 19:16 access  base 23:0   limit 15:0
/// ```
pub const fn descriptor(base: u32, limit: u32, access: u8, flags: u8) -> u64 {
    (limit as u64 & 0xFFFF)
        | (base as u64 & 0xFF_FFFF) << 16
        | (access as u64) << 40
        | (limit as u64 >> 16 & 0xF) << 48
        | (flags as u64 & 0xF) << 52
        | (base as u64 >> 24 & 0xFF) << 56
}

const ENTRIES: usize = 7;
/// The GDTR limit: the table's size in bytes minus one.
const LIMIT: u16 = (ENTRIES * size_of::<u64>() - 1) as u16;

/// Index 0 must be null. Slots 5 and 6 are for the two TSS descriptors of step 6; their base is
/// the address of a static, not known at compile time, so step 6 makes the table writable.
static GDT: [u64; ENTRIES] = [
    0,
    descriptor(0, FLAT_LIMIT, KERNEL_CODE_ACCESS, FLAT_FLAGS),
    descriptor(0, FLAT_LIMIT, KERNEL_DATA_ACCESS, FLAT_FLAGS),
    descriptor(0, FLAT_LIMIT, USER_CODE_ACCESS, FLAT_FLAGS),
    descriptor(0, FLAT_LIMIT, USER_DATA_ACCESS, FLAT_FLAGS),
    0, // main TSS (step 6)
    0, // double-fault TSS (step 6)
];

/// The operand of `lgdt` and `sgdt`: the table's size minus one, then its linear address.
#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u32,
}

/// Load the GDT and reload all six segment registers from it. Call once, with interrupts off.
pub fn init() {
    let pointer = Pointer { limit: LIMIT, base: GDT.as_ptr() as u32 };
    // SAFETY: GDT is a static with valid flat descriptors at the selectors used below, so every
    // address means the same before and after. Interrupts are off (Multiboot leaves IF = 0 and
    // `_start` clears EFLAGS), so nothing runs between the loads.
    unsafe {
        asm!(
            "lgdt ({pointer})",
            // CS can only be loaded by a far jump, call or return. A far jump to the next
            // instruction, with our code selector, touches no stack. (AT&T syntax: LLVM's Intel
            // syntax has no form for a far jump to a label.)
            "ljmp ${code}, $2f",
            "2:",
            "mov {data:x}, %ds",
            "mov {data:x}, %es",
            "mov {data:x}, %fs",
            "mov {data:x}, %gs",
            "mov {data:x}, %ss",
            pointer = in(reg) &pointer,
            code = const KERNEL_CODE,
            data = in(reg) KERNEL_DATA as u32,
            options(att_syntax, preserves_flags),
        );
    }
}

/// The segment registers and the GDTR as the CPU has them now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segments {
    pub cs: u16,
    pub ds: u16,
    pub es: u16,
    pub fs: u16,
    pub gs: u16,
    pub ss: u16,
    pub gdtr_base: u32,
    pub gdtr_limit: u16,
}

pub fn current() -> Segments {
    let (cs, ds, es, fs, gs, ss): (u16, u16, u16, u16, u16, u16);
    let mut pointer = Pointer { limit: 0, base: 0 };
    // SAFETY: reading segment registers and storing the GDTR into a local changes nothing else.
    unsafe {
        asm!(
            "mov {0:x}, cs", "mov {1:x}, ds", "mov {2:x}, es",
            out(reg) cs, out(reg) ds, out(reg) es,
            options(nomem, nostack, preserves_flags),
        );
        asm!(
            "mov {0:x}, fs", "mov {1:x}, gs", "mov {2:x}, ss",
            out(reg) fs, out(reg) gs, out(reg) ss,
            options(nomem, nostack, preserves_flags),
        );
        asm!("sgdt [{}]", in(reg) &mut pointer, options(nostack, preserves_flags));
    }
    Segments { cs, ds, es, fs, gs, ss, gdtr_base: pointer.base, gdtr_limit: pointer.limit }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn segment_registers_hold_our_selectors() {
        let now = current();
        assert_eq!((now.cs, now.ds, now.es, now.fs, now.gs, now.ss),
                   (KERNEL_CODE, KERNEL_DATA, KERNEL_DATA, KERNEL_DATA, KERNEL_DATA, KERNEL_DATA));
    }

    #[test_case]
    fn gdtr_points_at_our_table() {
        let now = current();
        assert_eq!((now.gdtr_base, now.gdtr_limit), (GDT.as_ptr() as u32, 55));
    }

    #[test_case]
    fn descriptors_pack_the_flat_segments() {
        assert_eq!(GDT[1], 0x00CF_9B00_0000_FFFF); // kernel code
        assert_eq!(GDT[2], 0x00CF_9300_0000_FFFF); // kernel data
        assert_eq!(GDT[3], 0x00CF_FB00_0000_FFFF); // user code
        assert_eq!(GDT[4], 0x00CF_F300_0000_FFFF); // user data
    }

    #[test_case]
    fn descriptor_splits_base_and_limit() {
        assert_eq!(descriptor(0x1234_5678, 0xA_BCDE, 0x89, 0x4), 0x124A_8934_5678_BCDE);
    }

    #[test_case]
    fn tss_slots_are_not_present_yet() {
        assert_eq!(GDT[5] & (PRESENT as u64) << 40, 0);
        assert_eq!(GDT[6] & (PRESENT as u64) << 40, 0);
    }
}
